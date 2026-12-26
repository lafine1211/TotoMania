//! くじと買い方の「おすすめ」の順位。過去の回に当てはめて計算した値(%)で、mini toto と totoGOAL3 は 2020〜2026 年、
//! WINNER は 2025〜2026 年。順位は、控えめに見た回収率(95% の幅の下限)が高い順。

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Way {
    /// 割安な組(組の数)。
    Cheap(u32),
    /// 確率の高い組(組の数)。
    Likely(u32),
    /// WINNER の、割安(黄色)な選択肢を全部。
    Yellow,
    /// WINNER の、確率がいちばん高い選択肢。
    Top,
    /// WINNER の、いちばん人気の選択肢。
    Popular,
}

pub struct Rank {
    pub kind: &'static str,
    pub way: Way,
    /// 回収率と、95% の幅。
    pub back: f64,
    pub low: f64,
    pub high: f64,
    /// 払戻の大きい 5 回(WINNER は 5 日)を除いた回収率。
    pub rest: f64,
    /// 払い戻しのあった回(日)の割合。
    pub paid: f64,
    /// 1 回(1 日)の代金の平均(円)。
    pub cost: f64,
}

impl Rank {
    pub fn label(&self) -> String {
        let way = match self.way {
            Way::Cheap(n) => format!("割安{n}組"),
            Way::Likely(n) => format!("確率順{n}組"),
            Way::Yellow => "黄色を全部".into(),
            Way::Top => "確率1位".into(),
            Way::Popular => "人気1位".into(),
        };
        format!("{} {way}", self.kind)
    }

    /// 控えめに見ても、ふつうに買う 50% より上か。
    pub fn good(&self) -> bool {
        self.low > 50.0
    }

    /// 選んだときに下に出す説明。
    pub fn notes(&self) -> [String; 2] {
        let day = if self.kind == "WINNER" { "日" } else { "回" };
        [
            format!("1{day}平均{:.0}円、払戻は{:.0}{day}に1{day}、幅{:.0}〜{:.0}%", self.cost, 100.0 / self.paid, self.low, self.high),
            if self.good() { "控えめに見ても50%より上。100%超えは未確認です。" } else { "50%より上とは言えません。おすすめしません。" }.into(),
        ]
    }
}

pub const RANKS: [Rank; 15] = [
    Rank { kind: "totoGOAL3", way: Way::Cheap(30), back: 114.5, low: 75.3, high: 159.7, rest: 78.5, paid: 25.0, cost: 3000.0 },
    Rank { kind: "mini toto", way: Way::Cheap(20), back: 86.1, low: 68.4, high: 105.1, rest: 76.2, paid: 11.0, cost: 1938.0 },
    Rank { kind: "totoGOAL3", way: Way::Cheap(20), back: 115.9, low: 68.4, high: 173.8, rest: 64.7, paid: 20.0, cost: 2000.0 },
    Rank { kind: "mini toto", way: Way::Cheap(30), back: 82.0, low: 66.8, high: 97.6, rest: 74.5, paid: 14.0, cost: 2748.0 },
    Rank { kind: "WINNER", way: Way::Top, back: 70.9, low: 60.9, high: 81.3, rest: 62.3, paid: 54.0, cost: 518.0 },
    Rank { kind: "WINNER", way: Way::Yellow, back: 70.3, low: 59.9, high: 80.9, rest: 60.0, paid: 52.0, cost: 821.0 },
    Rank { kind: "mini toto", way: Way::Cheap(10), back: 74.6, low: 53.2, high: 97.7, rest: 59.1, paid: 6.0, cost: 995.0 },
    Rank { kind: "totoGOAL3", way: Way::Likely(30), back: 64.5, low: 44.9, high: 86.7, rest: 46.8, paid: 24.0, cost: 3000.0 },
    Rank { kind: "totoGOAL3", way: Way::Cheap(10), back: 78.3, low: 44.3, high: 121.0, rest: 39.4, paid: 13.0, cost: 1000.0 },
    Rank { kind: "totoGOAL3", way: Way::Likely(20), back: 65.7, low: 44.0, high: 90.7, rest: 45.0, paid: 20.0, cost: 2000.0 },
    Rank { kind: "mini toto", way: Way::Likely(30), back: 49.9, low: 43.7, high: 56.7, rest: 45.5, paid: 36.0, cost: 3000.0 },
    Rank { kind: "mini toto", way: Way::Likely(20), back: 50.0, low: 43.0, high: 57.3, rest: 45.6, paid: 29.0, cost: 2000.0 },
    Rank { kind: "totoGOAL3", way: Way::Likely(10), back: 75.7, low: 42.9, high: 116.7, rest: 39.5, paid: 15.0, cost: 1000.0 },
    Rank { kind: "WINNER", way: Way::Popular, back: 50.2, low: 40.6, high: 60.5, rest: 41.7, paid: 43.0, cost: 518.0 },
    Rank { kind: "mini toto", way: Way::Likely(10), back: 50.2, low: 40.2, high: 61.8, rest: 42.1, paid: 19.0, cost: 1000.0 },
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranks_are_sorted_by_the_cautious_return() {
        assert!(RANKS.windows(2).all(|w| w[0].low >= w[1].low));
        assert!(RANKS.iter().all(|r| r.low < r.back && r.back < r.high && r.rest < r.back));
        assert_eq!(RANKS.iter().filter(|r| r.good()).count(), 7);
        assert_eq!(RANKS[0].label(), "totoGOAL3 割安30組");
    }
}
