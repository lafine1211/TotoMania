//! 取得した内容と、取得の係。画面は、ここに置かれた内容を読むだけにする。

use crate::page::{self, Sale, Vote};
use crate::predict::Strength;
use crate::{jst_secs, net, wifi, winner};
use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// 配信されたチームの強さを確かめる間隔と、読めなかったときに試し直すまでの間。
const RECEIVE: Duration = Duration::from_secs(6 * 3600);
const RECEIVE_AGAIN: Duration = Duration::from_secs(3600);
#[derive(Default)]
pub struct Store {
    /// 販売中の回。まだ読んでいなければ None。
    pub round: Option<u32>,
    /// 販売中の mini toto と totoGOAL。
    pub sales: Vec<Sale>,
    /// 投票状況(くじの名前 → 試合)。
    pub votes: HashMap<String, Vec<Vote>>,
    pub strength: Strength,
    /// 起動してから、配信を確かめたか。
    pub received: bool,
    pub loading: bool,
    pub error: Option<String>,
    pub got: Option<Instant>,
    /// WINNER の画面を開いている間だけ、オッズを読む。
    pub winner_open: bool,
    /// 読んだオッズ: (公式の「何時何分時点」, 試合)。まだ読んでいなければ None。
    pub winner: Option<(String, Vec<winner::Match>)>,
    pub winner_error: Option<String>,
    /// オッズを読んでいる途中か。
    pub winner_loading: bool,
}

impl Store {
    /// チームの強さの配信が止まっていれば、最後に確かめた日。起動した直後は、配信を読むまで判断しない。
    pub fn stopped(&self) -> Option<String> {
        self.strength.stopped(crate::now_secs()).filter(|_| self.received)
    }
}

/// 締切までの秒数(過ぎていれば負)。
pub fn left(s: &Sale) -> i64 {
    deadline(s) - crate::now_secs()
}

/// 締切(1970 年からの秒)。
pub fn deadline(s: &Sale) -> i64 {
    jst_secs(&s.deadline.0) + s.deadline.1
}

pub fn data_dir() -> PathBuf {
    crate::home_dir().join(".local/share/totomania")
}

pub fn write(name: &str, v: &impl serde::Serialize) -> std::io::Result<()> {
    write_to(&data_dir().join(name), v)
}

/// 別の名前で書いてから置き換える(途中で電源が切れても、前の内容が残る)。
/// SD カードを傷めないように、中身が同じなら書かない。
pub fn write_to(path: &Path, v: &impl serde::Serialize) -> std::io::Result<()> {
    let new = serde_json::to_vec(v)?;
    if std::fs::read(path).is_ok_and(|old| old == new) {
        return Ok(());
    }
    if let Some(d) = path.parent() {
        std::fs::create_dir_all(d)?;
    }
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, new)?;
    std::fs::rename(tmp, path)
}

pub fn read<T: serde::de::DeserializeOwned + Default>(name: &str) -> T {
    std::fs::read(data_dir().join(name)).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

/// 出した知らせ。開き直しても、同じ知らせを繰り返さない。
pub fn load_alerted() -> BTreeSet<String> {
    read("alerted.json")
}

pub fn save_alerted(a: &BTreeSet<String>) {
    let _ = write("alerted.json", a);
}

pub fn load() -> Store {
    // 前の版が残した、もう使わないファイルを片付ける
    for old in ["marks.json", "results.json"] {
        let _ = std::fs::remove_file(data_dir().join(old));
    }
    Store { strength: Strength::load(), ..Default::default() }
}

/// 販売情報を取り直す間隔。締切が近いときだけ短くする(公式の更新は 5 分ごと)。
fn interval(st: &Store) -> Duration {
    let near = st.sales.iter().any(|s| (0..3 * 3600).contains(&left(s)));
    Duration::from_secs(if near { 300 } else { 1800 })
}

fn refresh(store: &Mutex<Store>) -> Result<(), String> {
    let now = page::parse_sales(&net::fetch(&net::round_url())?).ok().and_then(|s| page::round(&s)).ok_or("公式ページを読めません。メンテナンス中かもしれません")?;
    let open = |s: &Sale| affordable(&s.name) && left(s) > 0;
    let mut html = net::fetch(&net::toto_info_url(now))?;
    let mut sales = page::parse_sales(&html)?;
    if !sales.iter().any(open) {
        // この回にないか、もう締め切っていれば、次の回を見る
        let next = net::fetch(&net::toto_info_url(now + 1))?;
        if let Ok(s) = page::parse_sales(&next) {
            if s.iter().any(open) {
                (html, sales) = (next, s);
            }
        }
    }
    let codes = page::vote_codes(&html);
    // 番号の数が合わないときは、別のくじの割合を見せないように、読まない
    let mut votes = HashMap::new();
    if codes.len() == sales.len() {
        for (s, code) in sales.iter().zip(codes).filter(|(s, _)| affordable(&s.name)) {
            // 読めなくても、ほかの内容は見せる(画面には「投票状況なし」と出る)
            if let Ok(got) = net::fetch(&net::vote_url(s.round, &code)).and_then(|h| page::parse_votes(&h, &s.name)) {
                votes.insert(s.name.clone(), got);
            }
        }
    }
    let mut st = lock(store);
    st.round = Some(now);
    st.sales = sales.into_iter().filter(|s| affordable(&s.name)).collect();
    st.votes = votes;
    Ok(())
}

fn refresh_winner(store: &Mutex<Store>) -> Result<(), String> {
    lock(store).winner_loading = true;
    let got = net::fetch(&net::winner_odds_url()).and_then(|h| winner::parse(&h));
    let mut st = lock(store);
    st.winner_loading = false;
    match got {
        Ok(w) => {
            (st.winner, st.winner_error) = (Some(w), None);
            Ok(())
        }
        Err(e) => {
            st.winner_error = Some(e.clone());
            Err(e)
        }
    }
}

/// このアプリで扱うくじか。
fn affordable(name: &str) -> bool {
    name.contains("mini toto") || name.contains("GOAL")
}

/// 配信されたチームの強さを読む。
fn receive_strength(store: &Mutex<Store>) -> Result<(), String> {
    let got = Strength::parse(&net::fetch(net::STRENGTH_URL)?).ok_or("配信された値を使えません")?;
    let mut st = lock(store);
    if st.strength.adopt(got) {
        let _ = write("strength.json", &st.strength);
    }
    Ok(())
}

/// 終わった回の得点を 1 回分読み、チームの強さに反映する。読む回がなければ false。
fn update_strength(store: &Mutex<Store>) -> Result<bool, String> {
    let (next, now) = {
        let st = lock(store);
        (st.strength.next, st.round)
    };
    let Some(now) = now.filter(|n| next < *n) else { return Ok(false) };
    let toto = page::parse_played(&net::fetch(&net::toto_result_url(next))?, next);
    let other = page::parse_played(&net::fetch(&net::other_result_url(next))?, next);
    let mut games = match (toto, other) {
        (Some(a), Some(b)) => [a, b].concat(),
        // 発表の途中。何回も前の回なのに読めないときは、とばして進む
        _ if now - next < 4 => return Ok(false),
        (a, b) => [a.unwrap_or_default(), b.unwrap_or_default()].concat(),
    };
    if games.is_empty() && now - next < 4 {
        return Ok(false);
    }
    games.dedup();
    let mut st = lock(store);
    st.strength.add_round(next, games);
    let _ = write("strength.json", &st.strength);
    Ok(true)
}

pub fn lock(s: &Mutex<Store>) -> std::sync::MutexGuard<'_, Store> {
    s.lock().unwrap_or_else(|e| e.into_inner())
}

/// 失敗が続くほど、次に試すまでの間を長くする。
fn retry_wait(failures: u32) -> Duration {
    const STEPS: [u64; 5] = [30, 60, 180, 600, 1800];
    Duration::from_secs(STEPS[(failures.saturating_sub(1) as usize).min(STEPS.len() - 1)])
}

/// WINNER に、知らせる時刻が近いか、知らせる時刻に入った試合があるか。
fn winner_near(st: &Store, now: i64) -> bool {
    st.winner.iter().flat_map(|w| &w.1).any(|m| (0..crate::REMIND_AHEAD + 1800).contains(&m.left(now)))
}

/// 知らせに要る内容を、1 度に読む(閉じている間の確認で使う)。
/// 片方を読めなくても、もう片方は読む。
pub fn refresh_all(store: &Mutex<Store>, winner: bool) -> Result<(), String> {
    let toto = refresh(store);
    if winner { toto.and(refresh_winner(store)) } else { toto }
}

/// 取得の係。
pub fn loader(store: Arc<Mutex<Store>>, again: Arc<AtomicBool>) {
    let mut next = Instant::now();
    let mut last_manual: Option<Instant> = None;
    let mut fails = 0;
    let mut strength_at: Option<Instant> = None;
    let mut receive_at = Instant::now();
    // WINNER を最後に読んだ時刻と、読めたか
    let mut winner_at: Option<(Instant, bool)> = None;
    // 販売の情報を 1 度でも読みに行ったか。WINNER は時間がかかるので、その画面を開いていなければ後に回す
    let mut tried = false;
    loop {
        // R を続けて押しても、30 秒に 1 回までにする
        let manual = again.swap(false, Ordering::SeqCst) && last_manual.is_none_or(|t| t.elapsed() >= Duration::from_secs(30));
        if manual {
            last_manual = Some(Instant::now());
            winner_at = None;
        }
        // 公式の更新は 5 分ごと。画面を開いたときは、ほかの取得より先に読む。閉じていても、知らせのために 30 分ごと、締切が近い試合があれば 5 分ごとに読む
        let open = {
            let st = lock(&store);
            st.winner_open || (crate::remind() >= crate::REMIND_ALL && winner_near(&st, crate::now_secs()))
        };
        let wait = |ok: bool| Duration::from_secs(if !open { 1800 } else if ok { 300 } else { 60 });
        if (open || (tried && crate::remind() >= crate::REMIND_ALL)) && winner_at.is_none_or(|(t, ok)| t.elapsed() >= wait(ok)) {
            let ok = refresh_winner(&store).is_ok();
            winner_at = Some((Instant::now(), ok));
        }
        if manual || Instant::now() >= next {
            lock(&store).loading = true;
            if net::FAILS.load(Ordering::SeqCst) >= 3 && wifi::take_turn() {
                wifi::reset();
                net::FAILS.store(0, Ordering::SeqCst);
            }
            let r = refresh(&store);
            tried = true;
            let mut st = lock(&store);
            st.loading = false;
            match r {
                Ok(()) => {
                    fails = 0;
                    st.error = None;
                    st.got = Some(Instant::now());
                    next = Instant::now() + interval(&st);
                }
                Err(e) => {
                    fails += 1;
                    st.error = Some(e);
                    next = Instant::now() + retry_wait(fails);
                }
            }
        }
        // 配信は 1 日 1 回。読めなくても、端末の値で予想できる
        if fails == 0 && Instant::now() >= receive_at {
            receive_at = Instant::now() + if receive_strength(&store).is_ok() { RECEIVE } else { RECEIVE_AGAIN };
            lock(&store).received = true;
        }
        // 読む回がなくなったら、1 時間は確かめない
        if fails == 0 && strength_at.is_none_or(|t| t.elapsed() >= Duration::from_secs(3600)) {
            if update_strength(&store) == Ok(true) {
                continue;
            }
            strength_at = Some(Instant::now());
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::page::Game;

    #[test]
    fn winner_is_read_often_only_near_a_deadline() {
        let m = crate::winner::tests::sample("広島", "柏");
        let end = crate::jst_secs(&m.deadline.0) + m.deadline.1;
        let st = Store { winner: Some(("12:00".into(), vec![m])), ..Default::default() };
        assert!(!winner_near(&st, end - 5400) && winner_near(&st, end - 5399) && winner_near(&st, end - 60) && !winner_near(&st, end + 1));
        assert!(!winner_near(&Store::default(), end));
    }

    #[test]
    fn the_same_content_is_not_written_again() {
        use std::os::unix::fs::MetadataExt;
        let p = std::env::temp_dir().join(format!("totomania-write-{}.json", std::process::id()));
        // 書けば別のファイルに置き換わるので、番号で分かる。消したばかりの番号は再び使われるため、開いたままにする
        let write = |v: &Strength| {
            write_to(&p, v).unwrap();
            std::fs::File::open(&p).unwrap()
        };
        let mut v = Strength::bundled();
        let ino = |f: &std::fs::File| f.metadata().unwrap().ino();
        let (a, b) = (write(&v), write(&Strength::bundled()));
        assert_eq!(ino(&a), ino(&b));
        v.next += 1;
        assert_ne!(ino(&a), ino(&write(&v)));
        let _ = std::fs::remove_file(p);
    }

    /// 作り物の 1 回分。
    pub fn sample() -> Store {
        let mut st = Store { round: Some(9001), strength: Strength::bundled(), ..Default::default() };
        let pairs = [("広島", "柏"), ("鹿島", "甲府"), ("横浜FM", "神戸"), ("札幌", "新チーム"), ("名古屋", "浦和")];
        for (name, goal) in [("mini toto-A組", false), ("totoGOAL3", true)] {
            let share = if goal { [0.3, 0.4, 0.2, 0.1].repeat(2) } else { vec![0.5, 0.3, 0.2] };
            let v: Vec<Vote> = pairs.iter().take(if goal { 3 } else { 5 }).map(|(h, a)| Vote { date: "05/11".into(), home: h.to_string(), away: a.to_string(), share: share.clone() }).collect();
            let games = v.iter().map(|x| Game { date: x.date.clone(), time: "14:00".into(), home: x.home.clone(), away: x.away.clone(), off: false }).collect();
            st.sales.push(Sale { round: 9001, name: name.into(), sales: 7e6, deadline: ("20310510".into(), 68400), as_of: "20:54".into(), games });
            st.votes.insert(name.into(), v);
        }
        st
    }

    #[test]
    fn only_lotteries_with_few_combinations_are_listed() {
        let kept: Vec<_> = ["toto", "mini toto-A組", "mini toto-B組", "totoGOAL3", "totoGOAL2"].into_iter().filter(|n| affordable(n)).collect();
        assert_eq!(kept, ["mini toto-A組", "mini toto-B組", "totoGOAL3", "totoGOAL2"]);
    }
}
