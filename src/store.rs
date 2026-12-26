//! 取得した内容と、取得の係。画面は、ここに置かれた内容を読むだけにする。

use crate::lottery::{self, MAX_CANCEL, RULES};
use crate::page::{self, Game, Outcome, Sale, Vote};
use crate::predict::Strength;
use crate::{jst_secs, net, wifi, winner};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// 売上の見込みに使う、直前の回の数。
pub const HISTORY: usize = 10;
/// 配信されたチームの強さを確かめる間隔と、読めなかったときに試し直すまでの間。
const RECEIVE: Duration = Duration::from_secs(6 * 3600);
const RECEIVE_AGAIN: Duration = Duration::from_secs(3600);
/// 直前の回を探すときに、さかのぼる回の上限。
const LOOK_BACK: u32 = 24;

#[derive(Default)]
pub struct Store {
    pub big: Vec<Sale>,
    pub toto: Vec<Sale>,
    /// BIG 系の対象試合(くじの名前 → 試合)。
    pub games: HashMap<String, Vec<Game>>,
    /// 読んだ結果(回 → くじごとの結果)。空は、BIG 系の販売がなかった回。
    pub results: BTreeMap<u32, Vec<Outcome>>,
    /// 読んだ結果に、まだ保存していないものがある。
    pub results_unsaved: bool,
    /// toto 系の投票状況(くじの名前 → 試合)。
    pub votes: HashMap<String, Vec<Vote>>,
    pub strength: Strength,
    /// 起動してから、配信を確かめたか。
    pub received: bool,
    /// 画面から頼まれた、結果を読む回。
    pub want: Option<u32>,
    pub loading: bool,
    pub error: Option<String>,
    /// 結果を読めなかった理由。
    pub result_error: Option<String>,
    pub got: Option<Instant>,
    /// WINNER の画面を開いている間だけ、オッズを読む。
    pub winner_open: bool,
    /// 読んだオッズ: (公式の「何時何分時点」, 試合)。まだ読んでいなければ None。
    pub winner: Option<(String, Vec<winner::Match>)>,
    pub winner_error: Option<String>,
    /// 中止の印を付けた試合(回 → 試合の名前)。
    pub marks: BTreeMap<u32, BTreeSet<String>>,
}

/// 1 つのくじの、いまの見込み。
#[derive(Clone, Debug)]
pub struct Outlook {
    /// 公式の表示と、利用者の印を合わせた、中止の試合の数。
    pub cancel: usize,
    /// 中止が 0〜4 試合のときの期待払戻率。直前の回の売上がそろうまでは None。
    pub table: Option<[f64; MAX_CANCEL + 1]>,
}

impl Outlook {
    pub fn void(&self) -> bool {
        self.cancel > MAX_CANCEL
    }
    pub fn now(&self) -> Option<f64> {
        self.table.and_then(|t| t.get(self.cancel).copied())
    }
}

impl Store {
    pub fn round(&self) -> Option<u32> {
        page::common_round(&self.big)
    }

    /// チームの強さの配信が止まっていれば、最後に確かめた日。起動した直後は、配信を読むまで判断しない。
    pub fn stopped(&self) -> Option<String> {
        self.strength.stopped(crate::now_secs()).filter(|_| self.received)
    }

    pub fn is_off(&self, round: u32, g: &Game) -> bool {
        g.off || self.marks.get(&round).is_some_and(|m| m.contains(&g.key()))
    }

    /// 中止の印を付け外しする。公式の表示がある試合は、外せない。
    pub fn toggle(&mut self, round: u32, g: &Game) {
        if g.off {
            return;
        }
        let m = self.marks.entry(round).or_default();
        if !m.remove(&g.key()) {
            m.insert(g.key());
        }
        // 終わった回の印は残さない
        self.marks.retain(|r, m| *r + 3 >= round && !m.is_empty());
    }

    /// 直前の回の売上の中央値。
    pub fn median_sales(&self, name: &str, round: u32) -> Option<f64> {
        let v: Vec<f64> = self
            .results
            .range(..round)
            .rev()
            .flat_map(|(_, o)| o.iter().filter(|x| x.name == name && !x.void && x.sales > 0.0).map(|x| x.sales))
            .take(HISTORY)
            .collect();
        (v.len() == HISTORY).then(|| lottery::median(&v)).flatten()
    }

    pub fn outlook(&self, s: &Sale) -> Option<Outlook> {
        let rule = lottery::rule(&s.name)?;
        let cancel = self.games.get(&s.name).map_or(0, |g| g.iter().filter(|x| self.is_off(s.round, x)).count());
        let table = self.median_sales(&s.name, s.round).zip(s.carry).map(|(m, c)| rule.table(c, lottery::projected_sales(s.sales, m)));
        Some(Outlook { cancel, table })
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

pub fn save_marks(m: &BTreeMap<u32, BTreeSet<String>>) -> std::io::Result<()> {
    write("marks.json", m)
}

/// 出した知らせ。開き直しても、同じ知らせを繰り返さない。
pub fn load_alerted() -> BTreeSet<String> {
    read("alerted.json")
}

pub fn save_alerted(a: &BTreeSet<String>) {
    let _ = write("alerted.json", a);
}

pub fn load() -> Store {
    Store { marks: read("marks.json"), results: read("results.json"), strength: Strength::load(), ..Default::default() }
}

/// 販売情報を取り直す間隔。締切が近いときだけ短くする(公式の更新は 5 分ごと)。
fn interval(st: &Store) -> Duration {
    let near = st.big.iter().chain(&st.toto).any(|s| (0..3 * 3600).contains(&left(s)));
    Duration::from_secs(if near { 300 } else { 1800 })
}

fn refresh(store: &Mutex<Store>, games_at: &mut Option<(u32, Instant)>, votes: bool) -> Result<(), String> {
    let big = page::parse_sales(&net::fetch(&net::big_info_url())?)?;
    let round = page::common_round(&big).ok_or("公式ページを読めません。メンテナンス中かもしれません")?;
    lock(store).big = big;
    // 対象試合は、回が変わったときと、1 時間ごとに読む(中止の表示を見るため)
    if games_at.is_none_or(|(r, t)| r != round || t.elapsed() >= Duration::from_secs(3600)) {
        let mut games = HashMap::new();
        for r in &RULES {
            games.insert(r.name.to_string(), page::parse_games(&net::fetch(&net::big_games_url(round, r.code))?, r)?);
        }
        lock(store).games = games;
        *games_at = Some((round, Instant::now()));
    }
    let html = net::fetch(&net::toto_info_url(round))?;
    let toto = page::parse_sales(&html)?;
    let codes = page::vote_codes(&html);
    let names: Vec<String> = toto.iter().map(|s| s.name.clone()).collect();
    lock(store).toto = toto.into_iter().filter(|s| affordable(&s.name)).collect();
    if votes {
        // 番号の数が合わないときは、別のくじの割合を見せないように、読まない
        let mut v = HashMap::new();
        if codes.len() == names.len() {
            for (name, code) in names.into_iter().zip(codes).filter(|(n, _)| affordable(n)) {
                // 読めなくても、ほかの内容は見せる(画面には「投票状況なし」と出る)
                if let Ok(got) = net::fetch(&net::vote_url(round, &code)).and_then(|h| page::parse_votes(&h, &name)) {
                    v.insert(name, got);
                }
            }
        }
        lock(store).votes = v;
    }
    Ok(())
}

/// 現実的な組数で当たりを狙えるくじか。13 試合の toto は約 159 万通りあるので扱わない。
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
        (st.strength.next, st.round())
    };
    let Some(now) = now.filter(|n| next < *n) else { return Ok(false) };
    let toto = page::parse_played(&net::fetch(&net::toto_result_url(next))?, next);
    let big = page::parse_played(&net::fetch(&net::big_result_url(next))?, next);
    let mut games = match (toto, big) {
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

/// 1 回分の結果を読む。まだ発表されていなければ false。
fn load_result(store: &Mutex<Store>, round: u32) -> Result<bool, String> {
    let r = page::parse_results(&net::fetch(&net::big_result_url(round))?, round);
    let mut st = lock(store);
    // より新しい回の結果が出ているのに空なら、BIG 系の販売がなかった回
    let skipped = r.is_empty() && st.results.iter().any(|(n, o)| *n > round && !o.is_empty());
    if r.is_empty() && !skipped {
        return Ok(false);
    }
    st.results.insert(round, r);
    while st.results.len() > 60 {
        st.results.pop_first();
    }
    st.results_unsaved = true;
    Ok(true)
}

/// 読んだ結果を保存する。何回分も続けて読むので、1 回分ごとには書かない。
pub fn save_results(st: &mut Store) {
    if std::mem::take(&mut st.results_unsaved) {
        let _ = write("results.json", &st.results);
    }
}

/// 売上の見込みに足りない、いちばん新しい回。
fn missing_result(st: &Store, tried: &HashMap<u32, Instant>) -> Option<u32> {
    let round = st.round()?;
    let enough = |r: u32| RULES.iter().all(|x| st.results.range(r..round).flat_map(|(_, o)| o).filter(|o| o.name == x.name && !o.void && o.sales > 0.0).count() >= HISTORY);
    (round.saturating_sub(LOOK_BACK)..round)
        .rev()
        .take_while(|r| !enough(r + 1))
        .find(|r| !st.results.contains_key(r) && tried.get(r).is_none_or(|t| t.elapsed() >= Duration::from_secs(1800)))
}

pub fn lock(s: &Mutex<Store>) -> std::sync::MutexGuard<'_, Store> {
    s.lock().unwrap_or_else(|e| e.into_inner())
}

/// 失敗が続くほど、次に試すまでの間を長くする。
fn retry_wait(failures: u32) -> Duration {
    const STEPS: [u64; 5] = [30, 60, 180, 600, 1800];
    Duration::from_secs(STEPS[(failures.saturating_sub(1) as usize).min(STEPS.len() - 1)])
}

/// 販売情報と、売上の見込みに使う結果を、1 度に読む(閉じている間の確認で使う)。
pub fn refresh_all(store: &Mutex<Store>) -> Result<(), String> {
    refresh(store, &mut None, false)?;
    let mut tried = HashMap::new();
    loop {
        let miss = missing_result(&lock(store), &tried);
        let got = miss.map(|r| {
            tried.insert(r, Instant::now());
            load_result(store, r)
        });
        if !matches!(got, Some(Ok(_))) {
            save_results(&mut lock(store));
            return got.map_or(Ok(()), |r| r.map(|_| ()));
        }
    }
}

/// 取得の係。販売情報、画面から頼まれた結果、売上の見込みに使う結果の順に読む。
pub fn loader(store: Arc<Mutex<Store>>, again: Arc<AtomicBool>) {
    let mut games_at = None;
    let mut next = Instant::now();
    let mut last_manual: Option<Instant> = None;
    let mut fails = 0;
    let mut tried: HashMap<u32, Instant> = HashMap::new();
    let mut strength_at: Option<Instant> = None;
    let mut receive_at = Instant::now();
    let mut winner_at = Instant::now();
    loop {
        // R を続けて押しても、30 秒に 1 回までにする
        let manual = again.swap(false, Ordering::SeqCst) && last_manual.is_none_or(|t| t.elapsed() >= Duration::from_secs(30));
        if manual {
            last_manual = Some(Instant::now());
            games_at = None;
            tried.clear();
            winner_at = Instant::now();
        }
        // 公式の更新は 5 分ごと。画面を開いたときは、ほかの取得より先に読む
        if lock(&store).winner_open && Instant::now() >= winner_at {
            let got = net::fetch(&net::winner_odds_url()).and_then(|h| winner::parse(&h));
            let mut st = lock(&store);
            winner_at = Instant::now() + Duration::from_secs(if got.is_ok() { 300 } else { 60 });
            match got {
                Ok(w) => (st.winner, st.winner_error) = (Some(w), None),
                Err(e) => st.winner_error = Some(e),
            }
        }
        if manual || Instant::now() >= next {
            lock(&store).loading = true;
            if net::FAILS.load(Ordering::SeqCst) >= 3 && wifi::take_turn() {
                wifi::reset();
                net::FAILS.store(0, Ordering::SeqCst);
            }
            let r = refresh(&store, &mut games_at, true);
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
        let want = lock(&store).want.take();
        if let Some(r) = want {
            let known = lock(&store).results.contains_key(&r);
            if !known {
                let got = load_result(&store, r);
                lock(&store).result_error = match got {
                    Ok(true) => None,
                    Ok(false) => Some("まだ結果が発表されていません".into()),
                    Err(e) => Some(e),
                };
            }
            continue;
        }
        let miss = if fails == 0 { missing_result(&lock(&store), &tried) } else { None };
        if let Some(r) = miss {
            tried.insert(r, Instant::now());
            let _ = load_result(&store, r);
            continue;
        }
        save_results(&mut lock(&store));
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
    use crate::page::Grade;

    pub fn game(i: usize) -> Game {
        Game { date: "05/11".into(), time: "14:00".into(), home: format!("ホーム{i}"), away: format!("アウェイ{i}"), off: false }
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

    /// 作り物の 1 回分と、直前 10 回の結果。
    pub fn sample() -> Store {
        let mut st = Store { strength: Strength::bundled(), ..Default::default() };
        let pairs = [("広島", "柏"), ("鹿島", "甲府"), ("横浜FM", "神戸"), ("札幌", "新チーム"), ("名古屋", "浦和")];
        for (name, goal) in [("mini toto-A組", false), ("totoGOAL3", true)] {
            let share = if goal { [0.3, 0.4, 0.2, 0.1].repeat(2) } else { vec![0.5, 0.3, 0.2] };
            let v: Vec<Vote> = pairs.iter().take(if goal { 3 } else { 5 }).map(|(h, a)| Vote { date: "05/11".into(), home: h.to_string(), away: a.to_string(), share: share.clone() }).collect();
            let games = v.iter().map(|x| Game { date: x.date.clone(), time: "14:00".into(), home: x.home.clone(), away: x.away.clone(), off: false }).collect();
            st.toto.push(Sale { round: 9001, name: name.into(), carry: None, sales: 7e6, deadline: ("20310510".into(), 68400), as_of: "20:54".into(), games });
            st.votes.insert(name.into(), v);
        }
        for (r, carry) in RULES.iter().zip([115e8, 59e8, 3.8e8]) {
            st.big.push(Sale { round: 9001, name: r.name.into(), carry: Some(carry), sales: 5e8, deadline: ("20310510".into(), 68400), as_of: "20:54".into(), games: vec![] });
            st.games.insert(r.name.into(), (0..r.matches).map(game).collect());
        }
        for n in 8990..9001 {
            // 1 回だけ、販売がなかった回をはさむ
            let o = |r: &lottery::Rule| Outcome {
                round: n,
                name: r.name.into(),
                void: false,
                grades: vec![Grade { pay: 0.0, count: 0.0, carry: 59e8 }, Grade { pay: 2_000_000.0, count: 12.0, carry: 0.0 }],
                sales: 4e8,
                announce: "2031年05月05日(月)".into(),
                cancel: 0,
            };
            st.results.insert(n, if n == 8995 { vec![] } else { RULES.iter().map(o).collect() });
        }
        st
    }

    #[test]
    fn marking_a_match_raises_the_return_of_every_lottery_that_has_it() {
        let mut st = sample();
        let now = |st: &Store, i: usize| st.outlook(&st.big[i]).unwrap().now().unwrap();
        let before = (now(&st, 0), now(&st, 1));
        assert!(before.0 < 1.0);
        st.toggle(9001, &game(2));
        assert!(now(&st, 0) > 1.0 && now(&st, 1) > before.1);
        st.toggle(9001, &game(2));
        assert_eq!((now(&st, 0), now(&st, 1)), before);
        assert!(st.marks.is_empty());
    }

    #[test]
    fn only_lotteries_with_few_combinations_are_listed() {
        let kept: Vec<_> = ["toto", "mini toto-A組", "mini toto-B組", "totoGOAL3", "totoGOAL2"].into_iter().filter(|n| affordable(n)).collect();
        assert_eq!(kept, ["mini toto-A組", "mini toto-B組", "totoGOAL3", "totoGOAL2"]);
    }

    #[test]
    fn five_cancelled_matches_void_the_lottery() {
        let mut st = sample();
        (0..5).for_each(|i| st.toggle(9001, &game(i)));
        let o = st.outlook(&st.big[0]).unwrap();
        assert!(o.void() && o.now().is_none());
    }

    #[test]
    fn no_estimate_until_ten_past_rounds_are_known() {
        let mut st = sample();
        assert!(st.median_sales("BIG", 9001).is_some());
        assert_eq!(missing_result(&st, &HashMap::new()), None);
        st.results.remove(&9000);
        assert!(st.median_sales("BIG", 9001).is_none());
        assert!(st.outlook(&st.big[0]).unwrap().table.is_none());
        assert_eq!(missing_result(&st, &HashMap::new()), Some(9000));
        assert_eq!(missing_result(&st, &HashMap::from([(9000, Instant::now())])), Some(8989));
    }

    #[test]
    fn an_official_cancellation_cannot_be_removed() {
        let mut st = sample();
        let mut g = game(1);
        g.off = true;
        st.toggle(9001, &g);
        assert!(st.marks.is_empty() && st.is_off(9001, &g));
    }
}
