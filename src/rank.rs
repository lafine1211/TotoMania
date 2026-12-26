//! くじと買い方の「おすすめ」の順位。mini toto と totoGOAL3 は 2020〜2026 年、WINNER は 2025〜2026 年の回で計算した。
//! 回収率は、当たり外れの運を除いて、確率と当せん金の見込みから求めた値(%)。順位は、95% の幅の低いほうが高い順。

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Way {
    /// 割安な組。WINNER は、割安(黄色)な選択肢を全部。
    Cheap,
    /// 確率の高い組。WINNER は、確率がいちばん高い選択肢。
    Likely,
}

pub struct Rank {
    pub kind: &'static str,
    pub way: Way,
    /// 回収率の見積もりと、95% の幅。
    pub back: f64,
    pub low: f64,
    pub high: f64,
    /// 当たり外れを含む、過去の実際の回収率。
    pub real: f64,
    /// 払い戻しのあった回(日)の割合。
    pub paid: f64,
    /// 1 回(1 日)の代金の平均(円)。
    pub cost: f64,
}

impl Rank {
    pub fn label(&self) -> String {
        let way = match (self.kind, self.way) {
            ("WINNER", Way::Cheap) => "黄色を全部",
            ("WINNER", Way::Likely) => "確率1位",
            (_, Way::Cheap) => "割安",
            (_, Way::Likely) => "確率順",
        };
        format!("{} {way}", self.kind)
    }

    /// 1 回の数え方。
    pub fn unit(&self) -> &'static str {
        if self.kind == "WINNER" { "日" } else { "回" }
    }

    /// 1 回(1 日)の平均の損(円)。10 円の単位にそろえる。
    pub fn loss(&self) -> f64 {
        (self.cost * (1.0 - self.back / 100.0) / 10.0).round() * 10.0
    }

    /// 選んだときに下に出す説明。
    pub fn notes(&self) -> [String; 2] {
        [
            format!("1{}平均{:.0}円を買ったとき。過去の実績は{:.0}%。", self.unit(), self.cost, self.real),
            "100%には届きません。当たりや利益は保証しません。".into(),
        ]
    }
}

pub const RANKS: [Rank; 5] = [
    Rank { kind: "mini toto", way: Way::Cheap, back: 76.8, low: 70.0, high: 84.7, real: 74.6, paid: 6.3, cost: 995.0 },
    Rank { kind: "WINNER", way: Way::Cheap, back: 75.4, low: 68.6, high: 82.5, real: 70.3, paid: 52.0, cost: 821.0 },
    Rank { kind: "totoGOAL3", way: Way::Cheap, back: 81.3, low: 67.9, high: 96.0, real: 78.3, paid: 13.0, cost: 1000.0 },
    Rank { kind: "WINNER", way: Way::Likely, back: 71.4, low: 64.0, high: 78.8, real: 70.9, paid: 54.0, cost: 518.0 },
    Rank { kind: "totoGOAL3", way: Way::Likely, back: 62.0, low: 52.1, high: 73.1, real: 75.7, paid: 15.0, cost: 1000.0 },
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranks_are_sorted_by_the_low_end() {
        assert!(RANKS.windows(2).all(|w| w[0].low >= w[1].low));
        assert!(RANKS.iter().all(|r| r.low > 50.0 && r.low < r.back && r.back < r.high && r.high < 100.0));
        assert_eq!((RANKS[0].label().as_str(), RANKS[0].loss()), ("mini toto 割安", 230.0));
    }
}
