//! toto 系の予想。過去の得点から計算したチームの強さで、試合の結果と得点の確率を出す。
//! 勝敗のくじでは、いまの投票の割合も合わせる。
//!
//! 強さは攻めと守りの 2 つで、得点はポアソン分布とみなす。アプリに入れた値から始め、
//! その後の回の結果を端末が読んで、1 試合ずつ反映する。

use crate::page::Played;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// 1 試合ごとに動かす幅、試合の少ないチームの増し分、0 へ戻す割合、全体の平均を動かす幅。
const STEP: f64 = 0.02;
const NEW_TEAM: f64 = 4.0;
const FADE: f64 = 0.003;
const COMMON: f64 = 0.0003;
/// 得点は 0〜10 点まで数える。
const GOALS: usize = 11;
/// これより試合の少ないチームは、強さがまだ分からないとみなす。
pub const FEW: u32 = 10;

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct Strength {
    /// 次に反映する回。
    pub next: u32,
    m: f64,
    h: f64,
    /// チームの名前 → (攻め, 守り, 試合の数)。
    teams: BTreeMap<String, (f64, f64, u32)>,
    /// 反映済みの試合(日付, ホーム, アウェイ)。同じ試合が別のくじにも出るので、二重に数えないために持つ。
    recent: Vec<(String, String, String)>,
}

impl Strength {
    pub fn bundled() -> Strength {
        serde_json::from_str(include_str!("../model/strength.json")).expect("strength.json")
    }

    /// 端末に残した値と、アプリに入っている値の、新しいほう。
    pub fn load() -> Strength {
        let b = Strength::bundled();
        let saved: Strength = crate::store::read("strength.json");
        if saved.next > b.next && !saved.teams.is_empty() { saved } else { b }
    }

    pub fn games(&self, team: &str) -> u32 {
        self.teams.get(team).map_or(0, |t| t.2)
    }

    /// 得点の平均(ホーム, アウェイ)。
    pub fn mean_goals(&self, home: &str, away: &str) -> (f64, f64) {
        let get = |t: &str| self.teams.get(t).copied().unwrap_or_default();
        let (a, b) = (get(home), get(away));
        ((self.m + self.h + a.0 - b.1).exp(), (self.m - self.h + b.0 - a.1).exp())
    }

    fn learn(&mut self, home: &str, away: &str, x: u32, y: u32) {
        let (lx, ly) = self.mean_goals(home, away);
        let (ex, ey) = (x.min(6) as f64 - lx, y.min(6) as f64 - ly);
        for (t, up, down) in [(home, ex, ey), (away, ey, ex)] {
            let s = self.teams.entry(t.to_string()).or_default();
            let k = STEP * (1.0 + NEW_TEAM * (-(s.2 as f64) / 10.0).exp());
            s.0 = s.0 * (1.0 - FADE) + k * up;
            s.1 = s.1 * (1.0 - FADE) - k * down;
            s.2 += 1;
        }
        self.m += COMMON * (ex + ey);
        self.h += COMMON * (ex - ey);
    }

    /// 1 回分の結果を、日付の順に反映する。
    pub fn add_round(&mut self, round: u32, mut games: Vec<Played>) {
        games.sort_by(|a, b| a.date.cmp(&b.date));
        let day = |d: &str| crate::jst_secs(d) / 86400;
        for g in games {
            if self.recent.iter().any(|r| r.1 == g.home && r.2 == g.away && (day(&r.0) - day(&g.date)).abs() <= 10) {
                continue;
            }
            self.learn(&g.home, &g.away, g.score.0, g.score.1);
            self.recent.push((g.date, g.home, g.away));
        }
        if let Some(last) = self.recent.iter().map(|r| day(&r.0)).max() {
            self.recent.retain(|r| last - day(&r.0) <= 30);
        }
        self.next = round + 1;
    }

    /// 得点の組ごとの確率 [ホームの得点][アウェイの得点]。
    fn scores(&self, home: &str, away: &str) -> [[f64; GOALS]; GOALS] {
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
mod tests {
    use super::*;

    fn played(date: &str, home: &str, away: &str, x: u32, y: u32) -> Played {
        Played { date: date.into(), home: home.into(), away: away.into(), score: (x, y) }
    }

    fn empty() -> Strength {
        Strength { next: 1, m: 1.2f64.ln(), h: 0.1, ..Default::default() }
    }

    /// 独立に作った計算との照合。
    #[test]
    fn matches_reference_values() {
        let mut s = empty();
        s.add_round(1, vec![played("20300108", "乙", "丙", 1, 1), played("20300101", "甲", "乙", 3, 0)]);
        s.add_round(2, vec![played("20300115", "丙", "甲", 0, 8), played("20300122", "甲", "丙", 2, 1)]);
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
        assert_eq!((b.games("甲"), b.games("丁")), (1, 0));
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

    #[test]
    fn the_bundled_values_can_be_read() {
        let s = Strength::bundled();
        assert!(s.next > 1600 && s.teams.len() > 100 && s.games("広島") > 100);
        assert!(s.recent.iter().all(|r| r.0.len() == 8 && r.0.bytes().all(|c| c.is_ascii_digit())), "日付は YYYYMMDD");
    }
}
