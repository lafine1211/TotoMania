//! mini toto と totoGOAL の予想。過去の得点から計算したチームの強さで、試合の結果と得点の確率を出す。
//! 勝敗のくじでは、いまの投票の割合も合わせる。
//!
//! 強さは攻めと守りの 2 つで、得点はポアソン分布とみなす。アプリに入れた値か、配信された値から始め、
//! その後の回の結果を端末が読んで、1 試合ずつ反映する。

use crate::page::Played;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// 1 試合ごとに動かす幅と、全体の平均を動かす幅。
const STEP: f64 = 0.02;
const COMMON: f64 = 0.0003;
/// くじの全試合の強さだけに使う、試合の少ないチームの増し分と、0 へ戻す割合。
const NEW_TEAM: f64 = 4.0;
const FADE: f64 = 0.003;
/// 得点は 0〜10 点まで数える。
const GOALS: usize = 11;
/// これより試合の少ないチームは、強さがまだ分からないとみなす。
pub const FEW: u32 = 10;
/// 確かめた日がこの日数より古ければ、配信が止まっているとみなす。
const STOPPED: i64 = 7;
/// 読める形式の番号。
const FORMAT: u32 = 1;

/// 同じ基準で比べられるチームの集まり。
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
struct Pool {
    m: f64,
    h: f64,
    /// チームの名前 → (攻め, 守り, 試合の数)。
    teams: BTreeMap<String, (f64, f64, u32)>,
}

impl Pool {
    fn mean_goals(&self, home: &str, away: &str) -> (f64, f64) {
        let get = |t: &str| self.teams.get(t).copied().unwrap_or_default();
        let (a, b) = (get(home), get(away));
        ((self.m + self.h + a.0 - b.1).exp(), (self.m - self.h + b.0 - a.1).exp())
    }

    fn learn(&mut self, home: &str, away: &str, score: (u32, u32), new_team: f64, fade: f64) {
        let (lx, ly) = self.mean_goals(home, away);
        let (ex, ey) = (score.0.min(6) as f64 - lx, score.1.min(6) as f64 - ly);
        for (t, up, down) in [(home, ex, ey), (away, ey, ex)] {
            let s = self.teams.entry(t.to_string()).or_default();
            let k = STEP * (1.0 + new_team * (-(s.2 as f64) / 10.0).exp());
            s.0 = s.0 * (1.0 - fade) + k * up;
            s.1 = s.1 * (1.0 - fade) - k * down;
            s.2 += 1;
        }
        self.m += COMMON * (ex + ey);
        self.h += COMMON * (ex - ey);
    }

    fn sound(&self, least: usize) -> bool {
        let ok = |v: f64| v.is_finite() && v.abs() < 3.0;
        self.teams.len() >= least && ok(self.m) && ok(self.h) && self.teams.values().all(|t| ok(t.0) && ok(t.1))
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct Strength {
    format: u32,
    /// 次に反映する回。
    pub next: u32,
    /// くじの対象になった全試合から計算した強さ。
    all: Pool,
    /// 国内リーグの全試合から計算した強さ。両チームがそろっている試合では、`all` の代わりに使う。
    leagues: Vec<Pool>,
    /// `leagues` での名前の読み替え(くじの略称の、表記のゆれ)。
    same: BTreeMap<String, String>,
    /// 反映済みの試合(日付, ホーム, アウェイ)。同じ試合が別のくじにも出るので、二重に数えないために持つ。
    recent: Vec<(String, String, String)>,
    /// 配信の側で確かめた日(YYYYMMDD)。
    #[serde(default)]
    checked: String,
}

impl Strength {
    pub fn bundled() -> Strength {
        serde_json::from_str(include_str!("../model/strength.json")).expect("strength.json")
    }

    /// 端末に残した値と、アプリに入っている値の、新しいほう。
    pub fn load() -> Strength {
        let b = Strength::bundled();
        let saved: Strength = crate::store::read("strength.json");
        if saved.next >= b.next && saved.sound() { saved } else { b }
    }

    /// 配信された値を読む。形式や値がおかしければ使わない。
    pub fn parse(json: &str) -> Option<Strength> {
        serde_json::from_str(json).ok().filter(Strength::sound)
    }

    /// 配信された値に替える。端末の値のほうが先の回まで進んでいれば、確かめた日だけを写す。変わったら true。
    pub fn adopt(&mut self, got: Strength) -> bool {
        if got == *self {
            return false;
        }
        if got.next >= self.next {
            *self = got;
        } else {
            // 新しい結果を端末が先に読んだだけなので、配信は止まっていない
            self.checked = got.checked;
        }
        true
    }

    /// 配信が止まっていれば、最後に確かめた日(月/日。分からなければ空)。`now` は 1970 年からの秒。
    pub fn stopped(&self, now: i64) -> Option<String> {
        if self.checked.len() != 8 {
            return Some(String::new());
        }
        let old = now - crate::jst_secs(&self.checked) >= STOPPED * 86400;
        old.then(|| format!("{}/{}", self.checked[4..6].trim_start_matches('0'), self.checked[6..].trim_start_matches('0')))
    }

    fn sound(&self) -> bool {
        // 回の番号が大きすぎると、結果の反映が止まったままになる
        let latest = Strength::bundled().next + 1000;
        self.format == FORMAT
            && (1000..latest).contains(&self.next)
            && self.all.sound(100)
            && self.leagues.iter().all(|l| l.sound(10))
            && self.recent.iter().map(|r| &r.0).chain(Some(&self.checked).filter(|c| !c.is_empty())).all(|d| d.len() == 8 && d.bytes().all(|c| c.is_ascii_digit()))
    }

    /// 両チームがそろっているリーグの番号と、そこでの名前。
    fn league<'a>(&'a self, home: &'a str, away: &'a str) -> Option<(usize, &'a str, &'a str)> {
        let name = |t: &'a str| self.same.get(t).map_or(t, |s| s.as_str());
        let (h, a) = (name(home), name(away));
        self.leagues.iter().position(|l| l.teams.contains_key(h) && l.teams.contains_key(a)).map(|i| (i, h, a))
    }

    /// 予想に使う強さの、計算に入っている試合の数(ホーム, アウェイ)。
    pub fn games(&self, home: &str, away: &str) -> (u32, u32) {
        let (p, h, a) = self.league(home, away).map_or((&self.all, home, away), |(i, h, a)| (&self.leagues[i], h, a));
        let n = |t: &str| p.teams.get(t).map_or(0, |t| t.2);
        (n(h), n(a))
    }

    /// 得点の平均(ホーム, アウェイ)。
    pub fn mean_goals(&self, home: &str, away: &str) -> (f64, f64) {
        match self.league(home, away) {
            Some((i, h, a)) => self.leagues[i].mean_goals(h, a),
            None => self.all.mean_goals(home, away),
        }
    }

    fn learn(&mut self, home: &str, away: &str, score: (u32, u32)) {
        self.all.learn(home, away, score, NEW_TEAM, FADE);
        if let Some((i, h, a)) = self.league(home, away).map(|(i, h, a)| (i, h.to_string(), a.to_string())) {
            self.leagues[i].learn(&h, &a, score, 0.0, 0.0);
        }
    }

    /// 1 回分の結果を、日付の順に反映する。
    pub fn add_round(&mut self, round: u32, mut games: Vec<Played>) {
        games.sort_by(|a, b| a.date.cmp(&b.date));
        let day = |d: &str| crate::jst_secs(d) / 86400;
        for g in games {
            if self.recent.iter().any(|r| r.1 == g.home && r.2 == g.away && (day(&r.0) - day(&g.date)).abs() <= 10) {
                continue;
            }
            self.learn(&g.home, &g.away, g.score);
            self.recent.push((g.date, g.home, g.away));
        }
        if let Some(last) = self.recent.iter().map(|r| day(&r.0)).max() {
            self.recent.retain(|r| last - day(&r.0) <= 30);
        }
        self.next = round + 1;
    }

    /// 得点の組ごとの確率 [ホームの得点][アウェイの得点]。
    pub fn scores(&self, home: &str, away: &str) -> [[f64; GOALS]; GOALS] {
        let (lx, ly) = self.mean_goals(home, away);
        let row = |l: f64| {
            let l = l.clamp(0.05, 6.0);
            let mut v = [(-l).exp(); GOALS];
            for i in 1..GOALS {
                v[i] = v[i - 1] * l / i as f64;
            }
            let s: f64 = v.iter().sum();
            v.map(|x| x / s)
        };
        let (a, b) = (row(lx), row(ly));
        std::array::from_fn(|i| std::array::from_fn(|j| a[i] * b[j]))
    }

    /// くじの記号の順(1 = ホームの 90 分勝ち、0 = その他、2 = ホームの 90 分負け)の確率。
    pub fn outcome(&self, home: &str, away: &str) -> [f64; 3] {
        let mut q = [0.0; 3];
        for (i, r) in self.scores(home, away).iter().enumerate() {
            for (j, p) in r.iter().enumerate() {
                q[if i > j { 0 } else if i == j { 1 } else { 2 }] += p;
            }
        }
        q
    }

    /// 得点くじの確率 [ホーム 0・1・2・3 以上][アウェイ 0・1・2・3 以上]。
    pub fn goals(&self, home: &str, away: &str) -> [[f64; 4]; 4] {
        let mut q = [[0.0; 4]; 4];
        for (i, r) in self.scores(home, away).iter().enumerate() {
            for (j, p) in r.iter().enumerate() {
                q[i.min(3)][j.min(3)] += p;
            }
        }
        q
    }
}

/// 強さからの確率と投票の割合を合わせるときの、それぞれの重みと、記号ごとの定数。
const BY_STRENGTH: f64 = 0.42222;
const BY_VOTES: f64 = 0.41319;
const BY_SYMBOL: [f64; 3] = [0.06789, -0.01112, 0.0];
/// 投票の割合の下限。だれも投票していない記号の確率が 0 になるのを防ぐ。
const LEAST: f64 = 0.001;

/// 勝敗のくじの予想。強さからの確率 `q` と、投票の割合 `share` を合わせる。まだ投票がなければ `q` のまま。
pub fn blend(q: [f64; 3], share: &[f64]) -> [f64; 3] {
    if share.len() != 3 || share.iter().sum::<f64>() < 0.5 {
        return q;
    }
    let w: [f64; 3] = std::array::from_fn(|i| (BY_STRENGTH * q[i].ln() + BY_VOTES * share[i].max(LEAST).ln() + BY_SYMBOL[i]).exp());
    let s: f64 = w.iter().sum();
    w.map(|x| x / s)
}

/// mini toto の組が、全部の口数のうちどれだけ買われるかの見込み。`c` は試合ごとの記号の番号。
///
/// 試合ごとの割合を掛けるだけでは、本命ばかりの組も、だれも選ばなさそうな組も少なく見積もる。
/// 本命を固めて買う人と、広く散らして買う人が混ざっているとみて、2 つの積を足す。
pub fn popularity(share: &[Vec<f64>], c: &[usize]) -> f64 {
    const PEOPLE: [(f64, f64); 2] = [(0.6062, 1.4938), (0.3938, 0.45)];
    let one = |s: &[f64], c: usize, power: f64| {
        let w: Vec<f64> = s.iter().enumerate().map(|(i, v)| v.max(LEAST).powf(power) * if i == 1 { 0.0063f64.exp() } else { 1.0 }).collect();
        w[c] / w.iter().sum::<f64>()
    };
    PEOPLE.iter().map(|(n, power)| n * share.iter().zip(c).map(|(s, c)| one(s, *c, *power)).product::<f64>()).sum()
}

/// 確率の高い順の `n` 組。`sets` は、試合ごとの (記号, 確率)。
pub fn best(sets: &[Vec<(String, f64)>], n: usize) -> Vec<(Vec<String>, f64)> {
    let mut top: Vec<(Vec<String>, f64)> = vec![(vec![], 1.0)];
    for s in sets {
        // 途中の上位 n 組だけを残しても、最後の上位 n 組は変わらない
        let mut next: Vec<_> = top
            .iter()
            .flat_map(|(c, p)| {
                s.iter().map(move |(x, q)| {
                    let mut c = c.clone();
                    c.push(x.clone());
                    (c, p * q)
                })
            })
            .collect();
        next.sort_by(|a, b| b.1.total_cmp(&a.1));
        next.truncate(n);
        top = next;
    }
    top
}

pub const SYMBOLS: [&str; 3] = ["1", "0", "2"];

#[cfg(test)]
pub mod tests {
    use super::*;

    fn played(date: &str, home: &str, away: &str, x: u32, y: u32) -> Played {
        Played { date: date.into(), home: home.into(), away: away.into(), score: (x, y) }
    }

    fn empty() -> Strength {
        Strength { next: 1, all: Pool { m: 1.2f64.ln(), h: 0.1, ..Default::default() }, ..Default::default() }
    }

    /// 照合に使う、作り物の 4 試合を反映した強さ。
    pub fn reference() -> Strength {
        let mut s = empty();
        s.add_round(1, vec![played("20300108", "乙", "丙", 1, 1), played("20300101", "甲", "乙", 3, 0)]);
        s.add_round(2, vec![played("20300115", "丙", "甲", 0, 8), played("20300122", "甲", "丙", 2, 1)]);
        s
    }

    /// 独立に作った計算との照合。
    #[test]
    fn matches_reference_values() {
        let s = reference();
        assert_eq!(s.next, 3);
        let near = |a: f64, b: f64| assert!((a - b).abs() < 1e-9, "{a} {b}");
        let (a, b) = s.mean_goals("甲", "乙");
        near(a, 2.4123838305640644);
        near(b, 0.7897828455401451);
        for (v, w) in s.outcome("甲", "乙").iter().zip([0.7326371465339421, 0.16390697880682903, 0.1034558746592289]) {
            near(*v, w);
        }
        for (v, w) in s.outcome("乙", "丙").iter().zip([0.46933633269429487, 0.2542287490067433, 0.2764349182989619]) {
            near(*v, w);
        }
        near(s.goals("甲", "乙").iter().flatten().sum(), 1.0);
    }

    /// 独立に作った計算との照合と、投票がないときの扱い。
    #[test]
    fn blends_strength_and_votes() {
        let q = [0.5, 0.3, 0.2];
        for (v, w) in blend(q, &[0.7, 0.2, 0.1]).iter().zip([0.5787630790531575, 0.2568708111405132, 0.16436610980632924]) {
            assert!((v - w).abs() < 1e-9, "{v} {w}");
        }
        assert_eq!(blend(q, &[0.0; 3]), q);
        assert_eq!(blend(q, &[]), q);
        let one = blend(q, &[1.0, 0.0, 0.0]);
        assert!(one.iter().all(|p| *p > 0.0) && (one.iter().sum::<f64>() - 1.0).abs() < 1e-12);
    }

    /// 独立に作った計算との照合。
    #[test]
    fn popularity_matches_reference_values() {
        let v = [[0.7, 0.2, 0.1], [0.2, 0.3, 0.5], [0.4, 0.3, 0.3], [0.6, 0.25, 0.15], [0.1, 0.2, 0.7]].map(|x| x.to_vec());
        assert!((popularity(&v, &[0, 2, 0, 0, 2]) - 0.08118544643690317).abs() < 1e-9);
        assert!((popularity(&v, &[2, 1, 1, 2, 0]) - 0.00044307244803812665).abs() < 1e-9);
    }

    #[test]
    fn the_same_match_in_two_lotteries_counts_once() {
        let (mut a, mut b) = (empty(), empty());
        a.add_round(1, vec![played("20300101", "甲", "乙", 3, 0)]);
        b.add_round(1, vec![played("20300101", "甲", "乙", 3, 0), played("20300102", "甲", "乙", 3, 0)]);
        assert_eq!(a.mean_goals("甲", "乙"), b.mean_goals("甲", "乙"));
        assert_eq!(b.games("甲", "丁"), (1, 0));
    }

    #[test]
    fn best_combinations_equal_a_full_search() {
        let s: Vec<Vec<(String, f64)>> = (0..5).map(|i| SYMBOLS.iter().zip([0.5 - 0.03 * i as f64, 0.2, 0.3 + 0.03 * i as f64]).map(|(a, p)| (a.to_string(), p)).collect()).collect();
        let full = best(&s, 243);
        assert_eq!(full.len(), 243);
        assert!((full.iter().map(|x| x.1).sum::<f64>() - 1.0).abs() < 1e-12);
        for (a, b) in best(&s, 10).iter().zip(&full) {
            assert!((a.1 - b.1).abs() < 1e-12);
        }
        assert_eq!(full[0].0.join(""), "11112".to_string());
    }

    /// 独立に作った計算との照合。リーグの強さは、両チームがそろっている試合だけに使う。
    #[test]
    fn a_league_is_used_only_when_it_has_both_teams() {
        let mut s = empty();
        let teams = [("甲", (0.2, 0.1, 50)), ("乙", (-0.1, 0.0, 3))].map(|(t, v)| (t.to_string(), v)).into();
        s.leagues = vec![Pool::default(), Pool { m: 0.3, h: 0.1, teams }];
        s.same.insert("乙の別名".into(), "乙".into());
        let other = s.mean_goals("甲", "丙");
        s.add_round(1, vec![played("20300101", "甲", "乙の別名", 3, 0), played("20300201", "乙", "甲", 1, 8)]);
        let near = |a: (f64, f64), b: (f64, f64)| assert!((a.0 - b.0).abs() < 1e-9 && (a.1 - b.1).abs() < 1e-9, "{a:?} {b:?}");
        near(s.mean_goals("甲", "乙"), (2.282344289041451, 0.9560822494623377));
        near(s.mean_goals("乙の別名", "甲"), (1.1660576202024697, 1.8713559468316643));
        assert_eq!((s.games("甲", "乙の別名"), s.games("甲", "丙")), ((52, 5), (2, 0)));
        assert_ne!(s.mean_goals("甲", "丙"), other, "くじの全試合の強さも、同じ結果で動く");
        assert_eq!(s.leagues[0], Pool::default());
    }

    #[test]
    fn a_delivery_never_goes_back_to_an_older_round() {
        let mut mine = empty();
        mine.next = 10;
        let with = |next, m, day: &str| Strength { next, all: Pool { m, ..Default::default() }, checked: day.into(), ..Default::default() };
        assert!(mine.adopt(with(9, 0.5, "20300101")));
        assert_eq!((mine.next, mine.all.m, mine.checked.as_str()), (10, 1.2f64.ln(), "20300101"), "確かめた日だけを写す");
        assert!(mine.adopt(with(10, 0.5, "20300102")), "同じ回でも、計算し直した値に替える");
        assert!(!mine.adopt(with(10, 0.5, "20300102")), "同じ値なら、何もしない");
        assert!(mine.adopt(with(12, 0.1, "20300103")) && mine.next == 12);
    }

    #[test]
    fn a_delivery_checked_long_ago_counts_as_stopped() {
        let mut s = empty();
        assert_eq!(s.stopped(0), Some(String::new()), "確かめた日が分からない");
        s.checked = "20300105".into();
        assert_eq!(s.stopped(crate::jst_secs("20300112") - 1), None);
        assert_eq!(s.stopped(crate::jst_secs("20300112")), Some("1/5".into()));
        assert_eq!(s.stopped(crate::jst_secs("20291231")), None, "端末の時計が遅れている");
    }

    #[test]
    fn broken_deliveries_are_not_used() {
        let good = Strength::bundled();
        let text = |s: &Strength| serde_json::to_string(s).unwrap();
        assert_eq!(Strength::parse(&text(&good)), Some(good.clone()));
        let changes: [fn(&mut Strength); 7] = [
            |s| s.format = 2,
            |s| s.next = 0,
            |s| s.checked = "きのう".into(),
            |s| s.next += 5000,
            |s| s.all.teams.clear(),
            |s| s.leagues[0].m = 50.0,
            |s| s.recent.push(("昨日".into(), "甲".into(), "乙".into())),
        ];
        for (i, f) in changes.iter().enumerate() {
            let mut s = good.clone();
            f(&mut s);
            assert_eq!(Strength::parse(&text(&s)), None, "{i}");
        }
        assert_eq!(Strength::parse("<html>404</html>"), None);
        assert_eq!(Strength::parse(text(&good).trim_end_matches('}')), None);
    }

    #[test]
    fn the_bundled_values_can_be_read() {
        let s = Strength::bundled();
        assert!(s.sound() && s.leagues.len() == 2);
        assert!(s.games("広島", "柏").0 > 100 && s.games("アーセナル", "チェルシー").0 > 400);
        assert_eq!(s.games("ハンブルカ", "ドルト"), s.games("ハンブル", "ドルト"));
    }
}
