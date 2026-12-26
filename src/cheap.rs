//! mini toto と totoGOAL3 の割安な組: 全部の組の期待払戻率を計算し、高すぎる当せん金を狙う組を除いて選ぶ。
//!
//! 期待払戻率 = 確率 × 当せん金の見込み ÷ 100 円。totoGOAL3 は 2 等の分も足す。
//! 計算の値は 2026 年までの回で決めた。過去の成績は、毎年、前の年までの回だけで決め直して確かめたもの。

/// 期待払戻率がこれ以上の組を選ぶ。
const LEAST_RETURN: f64 = 0.7;
/// 選ぶ組の数。1 組 100 円で、1 回 1,000 円。
pub const PICKS: usize = 10;
/// 投票の割合の下限。だれも投票していない選択肢の確率が 0 になるのを防ぐ。
const LEAST: f64 = 0.001;

/// 強さからの確率と投票の割合の重み、選択肢ごとの定数。
struct Mix {
    strength: f64,
    votes: f64,
    by: &'static [f64],
}

pub struct Rule {
    /// 1 試合(得点くじは 1 チーム)の選択肢の数。
    choices: usize,
    /// 等級ごとの、払い戻しの配分。
    share: &'static [f64],
    /// 1 等の当せん金の見込みの上限(円)。これより高い組は、当たることがまれなので選ばない。
    most: f64,
    /// 締切のときの、ふつうの口数。
    usual: f64,
    mix: Mix,
    /// 口数の見積もりに使う、割安さの計算のもとの重み。
    base: Mix,
    /// 買い手の 2 つの集まり(人数の割合, 投票の割合の偏りの強さ)と、2 番目の選択肢の定数。
    people: [(f64, f64); 2],
    second: f64,
    /// 口数の直し: 等級ごとの定数、割安さ、人気。
    count: &'static [f64],
    by_cheap: f64,
    by_popular: f64,
}

const MINI: Rule = Rule {
    choices: 3,
    share: &[1.0],
    most: 30_000.0,
    usual: 108_570.0,
    mix: Mix { strength: 0.35374, votes: 0.48199, by: &[0.06828, -0.00104, 0.0] },
    base: Mix { strength: 0.42222, votes: 0.41319, by: &[0.06789, -0.01112, 0.0] },
    people: [(0.60625, 1.49375), (0.39375, 0.45)],
    second: 0.00625,
    count: &[0.0101],
    by_cheap: 0.08391,
    by_popular: -0.02561,
};

const GOAL3: Rule = Rule {
    choices: 4,
    share: &[0.6, 0.4],
    most: 200_000.0,
    usual: 203_504.0,
    mix: Mix { strength: 0.41432, votes: 0.49256, by: &[0.06953, 0.06136, -0.06013, 0.0] },
    base: Mix { strength: 0.37444, votes: 0.54871, by: &[0.03329, 0.02073, -0.10831, 0.0] },
    people: [(0.63125, 1.60625), (0.36875, 0.4375)],
    second: -0.04375,
    count: &[0.02628, 0.00722],
    by_cheap: 0.55317,
    by_popular: -0.01119,
};

impl Rule {
    /// くじの名前から。確かめていないくじは None。
    pub fn of(name: &str) -> Option<&'static Rule> {
        if name.contains("mini toto") {
            Some(&MINI)
        } else if name.contains("GOAL3") {
            Some(&GOAL3)
        } else {
            None
        }
    }

    /// 投票がまだ少なく、割合が締切までに大きく変わりうる。
    pub fn early(&self, tickets: f64) -> bool {
        tickets < self.usual / 5.0
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Pick {
    /// 試合(チーム)ごとの選択肢の番号。
    pub choice: Vec<usize>,
    pub chance: f64,
    /// 1 等の当せん金の見込み(円)。
    pub prize: f64,
}

fn normal(w: Vec<f64>) -> Vec<f64> {
    let s: f64 = w.iter().sum();
    w.into_iter().map(|x| x / s).collect()
}

impl Mix {
    fn apply(&self, q: &[f64], v: &[f64]) -> Vec<f64> {
        normal((0..q.len()).map(|i| (self.strength * q[i].max(1e-9).ln() + self.votes * v[i].ln() + self.by[i]).exp()).collect())
    }
}

/// 全部の組の、確率の積。並びは、最後の試合の選択肢がいちばん早く変わる順。
fn grid(q: &[Vec<f64>]) -> Vec<f64> {
    q.iter().fold(vec![1.0], |a, x| a.iter().flat_map(|p| x.iter().map(move |q| p * q)).collect())
}

/// 組ごとの、1 つだけ違う組の値の合計。
fn one_off(a: &[f64], choices: usize) -> Vec<f64> {
    let mut out = vec![0.0; a.len()];
    let mut step = 1;
    while step < a.len() {
        for (i, o) in out.iter_mut().enumerate() {
            let own = i / step % choices;
            let first = i - own * step;
            *o += (0..choices).filter(|c| *c != own).map(|c| a[first + c * step]).sum::<f64>();
        }
        step *= choices;
    }
    out
}

/// 割安な組を、当たりやすい順に。`strength` と `votes` は、試合(チーム)ごとの選択肢の確率と投票の割合。
/// `tickets` は今の口数。投票がまだない試合があれば、選べないので空。
pub fn picks(rule: &Rule, strength: &[Vec<f64>], votes: &[Vec<f64>], tickets: f64) -> Vec<Pick> {
    let whole = |v: &Vec<f64>| v.len() == rule.choices;
    if strength.is_empty() || strength.len() != votes.len() || !strength.iter().all(whole) || !votes.iter().all(|v| whole(v) && v.iter().sum::<f64>() > 0.5) {
        return vec![];
    }
    let votes: Vec<Vec<f64>> = votes.iter().map(|v| normal(v.iter().map(|x| x.max(LEAST)).collect())).collect();
    let mixed = |m: &Mix| grid(&strength.iter().zip(&votes).map(|(q, v)| m.apply(q, v)).collect::<Vec<_>>());
    let (chance, base, popular) = (mixed(&rule.mix), mixed(&rule.base), grid(&votes));
    let size = chance.len() as f64;
    // 買われる割合の見込み: 本命を固めて買う集まりと、広く散らして買う集まりの和
    let mut bought = vec![0.0; chance.len()];
    for (n, power) in rule.people {
        let u: Vec<Vec<f64>> = votes.iter().map(|v| normal(v.iter().enumerate().map(|(i, x)| x.powf(power) * if i == 1 { rule.second.exp() } else { 1.0 }).collect())).collect();
        for (b, x) in bought.iter_mut().zip(grid(&u)) {
            *b += n * x;
        }
    }
    // 締切までに口数は増えるので、ふつうの口数より少なければ、ふつうの口数とみなす
    let tickets = tickets.max(rule.usual);
    let mut back = vec![0.0; chance.len()];
    let mut first = vec![];
    for (j, (share, count)) in rule.share.iter().zip(rule.count).enumerate() {
        let near = if j == 0 { bought.clone() } else { one_off(&bought, rule.choices) };
        let pay: Vec<f64> = (0..chance.len())
            .map(|i| {
                let fix = (rule.by_cheap * (base[i] / popular[i]).ln() / 3.0 + rule.by_popular * (popular[i] * size).ln() / 3.0).clamp(-3.0, 3.0);
                let m = tickets * near[i] * (fix + count).exp();
                tickets * 50.0 * share * -(-m).exp_m1() / m.max(1e-9)
            })
            .collect();
        let value: Vec<f64> = chance.iter().zip(&pay).map(|(p, x)| p * x / 100.0).collect();
        let value = if j == 0 { value } else { one_off(&value, rule.choices) };
        back.iter_mut().zip(value).for_each(|(b, v)| *b += v);
        if j == 0 {
            first = pay;
        }
    }
    let mut k: Vec<usize> = (0..chance.len()).filter(|&i| back[i] >= LEAST_RETURN && first[i] <= rule.most).collect();
    k.sort_by(|a, b| chance[*b].total_cmp(&chance[*a]));
    k.truncate(PICKS);
    let digits = |mut i: usize| {
        let mut c = vec![0; votes.len()];
        for x in c.iter_mut().rev() {
            *x = i % rule.choices;
            i /= rule.choices;
        }
        c
    };
    k.into_iter().map(|i| Pick { choice: digits(i), chance: chance[i], prize: first[i] }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rows<const N: usize, const M: usize>(x: [[f64; N]; M]) -> Vec<Vec<f64>> {
        x.map(|r| r.to_vec()).to_vec()
    }

    fn check(got: &[Pick], at: usize, choice: &str, chance: f64, prize: f64) {
        let p = &got[at];
        let c: String = p.choice.iter().map(|x| x.to_string()).collect();
        assert_eq!(c, choice);
        assert!((p.chance - chance).abs() < 1e-9 && (p.prize - prize).abs() < 1e-3, "{p:?}");
    }

    /// 独立に作った計算との照合。
    #[test]
    fn mini_toto_matches_reference_values() {
        let q = rows([[0.5, 0.3, 0.2], [0.25, 0.3, 0.45], [0.4, 0.3, 0.3], [0.6, 0.25, 0.15], [0.2, 0.2, 0.6]]);
        let v = rows([[0.7, 0.2, 0.1], [0.2, 0.3, 0.5], [0.4, 0.3, 0.3], [0.6, 0.25, 0.15], [0.1, 0.2, 0.7]]);
        let got = picks(&MINI, &q, &v, 200_000.0);
        assert_eq!(got.len(), PICKS);
        check(&got, 0, "02000", 0.0105709588, 7240.617789);
        check(&got, 1, "22002", 0.0098359588, 7252.535806);
        check(&got, 2, "10002", 0.0088572608, 9051.532627);
    }

    /// 独立に作った計算との照合。2 等の分も期待払戻率に入る。
    #[test]
    fn goal3_matches_reference_values() {
        let q = rows([[0.2, 0.35, 0.25, 0.2], [0.3, 0.4, 0.2, 0.1], [0.25, 0.35, 0.25, 0.15], [0.35, 0.4, 0.15, 0.1], [0.15, 0.3, 0.3, 0.25], [0.4, 0.35, 0.15, 0.1]]);
        let v = rows([[0.15, 0.4, 0.3, 0.15], [0.35, 0.45, 0.15, 0.05], [0.2, 0.4, 0.3, 0.1], [0.3, 0.45, 0.2, 0.05], [0.1, 0.3, 0.35, 0.25], [0.45, 0.35, 0.15, 0.05]]);
        let got = picks(&GOAL3, &q, &v, 210_000.0);
        assert_eq!(got.len(), PICKS);
        assert!(got.windows(2).all(|w| w[0].chance >= w[1].chance) && got.iter().all(|p| p.prize <= GOAL3.most));
        check(&got, 0, "011011", 0.0011145221, 40970.767049);
        check(&got, 1, "100011", 0.0011137908, 37609.404593);
        check(&got, 2, "010110", 0.0010724275, 41067.805669);
    }

    #[test]
    fn nothing_is_chosen_before_votes_come_in() {
        let q = vec![vec![0.4, 0.3, 0.3]; 5];
        assert!(picks(&MINI, &q, &vec![vec![0.0; 3]; 5], 0.0).is_empty());
        assert!(picks(&MINI, &q, &vec![vec![0.4, 0.3, 0.3]; 4], 0.0).is_empty());
        let one_sided = picks(&MINI, &q, &vec![vec![1.0, 0.0, 0.0]; 5], 10.0);
        assert!(one_sided.iter().all(|p| p.chance.is_finite() && p.prize.is_finite() && p.prize <= MINI.most));
        assert!(MINI.early(100.0) && !MINI.early(60_000.0));
        assert!(Rule::of("mini toto-A組").is_some() && Rule::of("totoGOAL3").is_some() && Rule::of("toto").is_none() && Rule::of("totoGOAL2").is_none());
    }
}
