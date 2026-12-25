//! くじの決まりと、期待払戻率の計算。

/// 1 等の配分と上限が分かっていて、期待払戻率を計算できるくじ。
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Rule {
    pub name: &'static str,
    /// 対象試合のページで使う、くじの番号。
    pub code: &'static str,
    /// 1 口の値段(円)。
    pub price: f64,
    /// 1 試合の結果の選択肢の数。
    pub options: f64,
    pub matches: usize,
    /// 1 等の 1 口あたりの上限(円、繰越があるとき)。
    pub cap: f64,
    /// 払戻金のうち、1 等に回る割合。
    pub share: f64,
}

pub const RULES: [Rule; 3] = [
    Rule { name: "MEGA BIG", code: "14", price: 300.0, options: 4.0, matches: 12, cap: 12e8, share: 0.70 },
    Rule { name: "BIG", code: "09", price: 300.0, options: 3.0, matches: 14, cap: 6e8, share: 0.80 },
    Rule { name: "100円BIG", code: "13", price: 100.0, options: 3.0, matches: 14, cap: 2e8, share: 0.76 },
];

/// 中止がこの数を超えると、くじは不成立になり、代金が返る。
pub const MAX_CANCEL: usize = 4;

pub fn rule(name: &str) -> Option<&'static Rule> {
    RULES.iter().find(|r| r.name == name)
}

impl Rule {
    /// 1 口が 1 等になる確率の分母。中止の試合は、どの予想も当たりになる。
    pub fn odds(&self, cancel: usize) -> f64 {
        self.options.powi((self.matches - cancel.min(self.matches)) as i32)
    }

    /// 期待払戻率(1.0 が 100%)。1 等を分け合う口数は、平均 λ のポアソン分布とみなす。
    pub fn expected_return(&self, cancel: usize, carry: f64, sales: f64) -> f64 {
        let lower = 0.5 * (1.0 - self.share);
        if sales <= 0.0 {
            return lower;
        }
        let p = 1.0 / self.odds(cancel);
        let lambda = sales / self.price * p;
        let pool = carry + 0.5 * self.share * sales;
        let last = (lambda + 12.0 * lambda.sqrt() + 60.0) as usize;
        // ポアソンの確率は、対数のまま順に作る(λ が大きくても 0 につぶれない)
        let mut log_q = -lambda;
        let mut prize = 0.0;
        for k in 0..last {
            if k > 0 {
                log_q += lambda.ln() - (k as f64).ln();
            }
            prize += log_q.exp() * self.cap.min(pool / (k as f64 + 1.0));
        }
        p * prize / self.price + lower
    }

    /// 中止が 0〜4 試合のときの期待払戻率。
    pub fn table(&self, carry: f64, sales: f64) -> [f64; MAX_CANCEL + 1] {
        std::array::from_fn(|c| self.expected_return(c, carry, sales))
    }
}

/// 期待払戻率が 100% 以上になる、いちばん少ない中止の数。
pub fn cancels_needed(table: &[f64]) -> Option<usize> {
    table.iter().position(|v| *v >= 1.0)
}

/// 締切時の売上の見込み。いまの売上と、直前 10 回の中央値の 6 倍の、大きいほう。
/// 繰越に中止が重なると締切前に買いが集まり、1 等を分け合う口数が増えるため、多めに見積もる。
pub fn projected_sales(now: f64, median: f64) -> f64 {
    now.max(median * 6.0)
}

pub fn median(v: &[f64]) -> Option<f64> {
    let mut v = v.to_vec();
    v.sort_by(f64::total_cmp);
    let n = v.len();
    match n {
        0 => None,
        _ if n % 2 == 1 => Some(v[n / 2]),
        _ => Some((v[n / 2 - 1] + v[n / 2]) / 2.0),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn without_carryover_the_return_is_at_most_half() {
        for r in &RULES {
            let v = r.expected_return(0, 0.0, 5e8);
            assert!((0.0..=0.5).contains(&v), "{} {v}", r.name);
        }
    }

    #[test]
    fn more_cancelled_matches_raise_the_return_while_the_carryover_is_large() {
        let t = rule("MEGA BIG").unwrap().table(60e8, 10e8);
        assert!(t.windows(2).take(3).all(|w| w[0] < w[1]), "{t:?}");
        assert_eq!(cancels_needed(&[0.5, 0.9, 1.0, 2.0]), Some(2));
        assert_eq!(cancels_needed(&[0.5, 0.9]), None);
    }

    #[test]
    fn a_sure_winner_shares_the_whole_pool() {
        // 全試合が中止で口数が多ければ、1 等の配分と繰越を全員で分ける
        let r = Rule { cap: 1e18, ..RULES[1] };
        let (carry, sales) = (3e8, 3e8);
        let v = r.expected_return(14, carry, sales);
        assert!((v - (carry + 0.4 * sales) / sales - 0.1).abs() < 1e-6, "{v}");
    }

    #[test]
    fn median_and_projection() {
        assert_eq!(median(&[3.0, 1.0, 2.0]), Some(2.0));
        assert_eq!(median(&[4.0, 1.0, 2.0, 3.0]), Some(2.5));
        assert_eq!(median(&[]), None);
        assert_eq!(projected_sales(5.0, 1.0), 6.0);
        assert_eq!(projected_sales(9.0, 1.0), 9.0);
    }

    #[test]
    fn matches_reference_values() {
        // 独立に作った計算との照合
        let cases: &[(&str, usize, f64, f64, f64)] = &[
            ("MEGA BIG", 4, 5829659110.0, 4713264600.0, 1.736862261),
            ("MEGA BIG", 0, 11500018365.0, 2500000000.0, 0.388418579),
            ("MEGA BIG", 1, 11500018365.0, 2500000000.0, 1.103671017),
            ("BIG", 1, 5919543780.0, 4800000000.0, 1.314344640),
            ("BIG", 3, 5919543780.0, 4800000000.0, 1.733238288),
            ("100円BIG", 2, 381551580.0, 1900000000.0, 0.700816621),
            ("100円BIG", 4, 0.0, 1900000000.0, 0.500000000),
        ];
        for (name, cancel, carry, sales, want) in cases {
            let v = rule(name).unwrap().expected_return(*cancel, *carry, *sales);
            assert!((v - want).abs() < 1e-6, "{name} {cancel}: {v} {want}");
        }
    }
}
