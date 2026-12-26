//! WINNER(サッカー 1 試合予想)のオッズの読み取りと、選択肢ごとの期待払戻率。
//!
//! オッズは「当たったときに、代金の何倍が戻るか」。確率 × オッズが期待払戻率になる。

use crate::page::{lines, re, team};
use crate::predict::Strength;

/// 選択肢の数。並びは、ホーム勝ち 7 つ、アウェイ勝ち 7 つ、引き分け 4 つ。
pub const CHOICES: usize = 18;
/// 選択肢の得点。None は、勝った側が 4 点以上、または 3 点以上の引き分け。
pub const SCORES: [Option<(usize, usize)>; CHOICES] = [
    Some((1, 0)), Some((2, 0)), Some((2, 1)), Some((3, 0)), Some((3, 1)), Some((3, 2)), None,
    Some((0, 1)), Some((0, 2)), Some((1, 2)), Some((0, 3)), Some((1, 3)), Some((2, 3)), None,
    Some((0, 0)), Some((1, 1)), Some((2, 2)), None,
];
/// 期待払戻率がこれ以上の選択肢を「割安」とする。過去の試合での確かめも、この値で行った。
pub const CHEAP: f64 = 0.7;

/// 強さからの確率と投票の割合を合わせるときの、それぞれの重みと、選択肢ごとの定数。毎年 1 月に決め直す(2027 年の分)。
const BY_STRENGTH: f64 = 0.40828;
const BY_VOTES: f64 = 0.66277;
const BY_CHOICE: [f64; CHOICES] = [
    0.17126, -0.09025, 0.20396, -0.07044, -0.19455, 0.01944, 0.14008,
    0.17162, -0.28568, 0.05362, -0.24469, -0.10856, -0.0278, -0.08831,
    0.17708, 0.2957, 0.11155, 0.0,
];
/// オッズがまだない選択肢の、投票の割合とみなす値。
const LEAST: f64 = 0.0005;

/// 販売中の 1 試合。
#[derive(Clone, Debug, PartialEq)]
pub struct Match {
    pub home: String,
    pub away: String,
    /// ネット決済の締切(日本の日付 YYYYMMDD と、その日の 0 時からの秒)。
    pub deadline: (String, i64),
    /// 選択肢ごとのオッズ。まだ投票がなければ None。
    pub odds: [Option<f64>; CHOICES],
}

impl Match {
    pub fn left(&self, now: i64) -> i64 {
        crate::jst_secs(&self.deadline.0) + self.deadline.1 - now
    }

    /// 選択肢ごとの (確率, 期待払戻率)。
    pub fn outlook(&self, s: &Strength) -> [(f64, Option<f64>); CHOICES] {
        let p = probabilities(&choices(&s.scores(&self.home, &self.away)), &self.odds);
        std::array::from_fn(|i| (p[i], self.odds[i].map(|o| o * p[i])))
    }
}

/// 得点の組ごとの確率を、18 の選択肢にまとめる。
fn choices<const N: usize>(p: &[[f64; N]; N]) -> [f64; CHOICES] {
    let mut q = [0.0; CHOICES];
    for (h, row) in p.iter().enumerate() {
        for (a, v) in row.iter().enumerate() {
            let rest = if h > a { 6 } else if h < a { 13 } else { 17 };
            q[SCORES.iter().position(|s| *s == Some((h, a))).unwrap_or(rest)] += v;
        }
    }
    q
}

fn probabilities(q: &[f64; CHOICES], odds: &[Option<f64>; CHOICES]) -> [f64; CHOICES] {
    // オッズの逆数は、投票の割合に比例する
    let v = odds.map(|o| o.map_or(0.0, |o| 1.0 / o));
    let sum: f64 = v.iter().sum();
    let w: [f64; CHOICES] = std::array::from_fn(|i| {
        let share = if sum > 0.0 { (v[i] / sum).max(LEAST) } else { 1.0 };
        (BY_STRENGTH * q[i].max(1e-9).ln() + BY_VOTES * share.ln() + BY_CHOICE[i]).exp()
    });
    let s: f64 = w.iter().sum();
    w.map(|x| x / s)
}

/// オッズの一覧のページから、(「何時何分時点」の表示, サッカーの試合)を読む。
///
/// ページの作りが変わって選択肢がそろわない試合があれば、推測せずにエラーにする。
pub fn parse(html: &str) -> Result<(String, Vec<Match>), String> {
    let l = lines(html);
    let bad = || "WINNERのオッズを読めませんでした".to_string();
    let stamp = l.iter().find_map(|x| re!(r"(\d{4})年(\d{1,2})月\d{1,2}日.*?(\d{1,2})時(\d{2})分時点").captures(x)).ok_or_else(bad)?;
    let (year, month): (u32, u32) = (stamp[1].parse().map_err(|_| bad())?, stamp[2].parse().map_err(|_| bad())?);
    let mut out = vec![];
    for b in l.split(|x| x == "この試合を購入する") {
        // バスケットボールは「1~3点差」の形なので、引き分けの欄がない
        let Some(h) = b.iter().position(|x| x == "(ホーム)").filter(|_| b.iter().any(|x| x == "引き分け")) else { continue };
        let a = b.iter().position(|x| x == "(アウェイ)").ok_or_else(bad)?;
        let (home, away) = (b.get(h.wrapping_sub(1)).ok_or_else(bad)?, b.get(a.wrapping_sub(1)).ok_or_else(bad)?);
        let k = b.iter().position(|x| x.contains("ネット決済")).ok_or_else(bad)?;
        let c = re!(r"(\d{1,2})/(\d{1,2}) (\d{1,2}):(\d{2})").captures(b.get(k + 1).ok_or_else(bad)?).ok_or_else(bad)?;
        let n = |i: usize| c[i].parse::<u32>().unwrap_or(0);
        // 年末に、年明けの試合が並ぶ
        let y = if n(1) < month { year + 1 } else { year };
        let mut odds = [None; CHOICES];
        let mut seen = [false; CHOICES];
        for x in &b[k..] {
            let Some((name, rate)) = x.rsplit_once(' ') else { continue };
            let i = if let Some(c) = re!(r"^(\d) ?- ?(\d)$").captures(name) {
                let s = (c[1].parse().unwrap_or(9), c[2].parse().unwrap_or(9));
                SCORES.iter().position(|v| *v == Some(s))
            } else if name.contains("両チーム3点以上") {
                Some(17)
            } else if let Some(t) = name.strip_suffix("4点以上") {
                if t == home { Some(6) } else if t == away { Some(13) } else { None }
            } else {
                continue;
            };
            let i = i.ok_or_else(bad)?;
            odds[i] = rate.replace(',', "").parse::<f64>().ok().filter(|o| o.is_finite() && *o >= 1.0);
            seen[i] = true;
        }
        if seen.contains(&false) {
            return Err(bad());
        }
        out.push(Match { home: team(home), away: team(away), deadline: (format!("{y:04}{:02}{:02}", n(1), n(2)), (n(3) * 3600 + n(4) * 60) as i64), odds });
    }
    Ok((format!("{}:{}", &stamp[3], &stamp[4]), out))
}

#[cfg(test)]
pub mod tests {
    use super::*;

    pub const ODDS: [f64; CHOICES] = [6.2, 6.1, 5.6, 9.3, 9.1, 12.4, 9.8, 5.5, 9.4, 6.9, 19.6, 15.6, 15.1, 16.2, 7.8, 7.3, 8.7, 20.5];

    pub fn sample(home: &str, away: &str) -> Match {
        Match { home: home.into(), away: away.into(), deadline: ("20310510".into(), 50400), odds: ODDS.map(Some) }
    }

    /// 公式のページと同じ作りの、作った例。引き分けは、ページでは真ん中に並ぶ。
    fn page(rate: impl Fn(usize) -> String) -> String {
        let one = |i: usize, name: &str| format!("<li><div><span>{name}</span> <span>{}</span></div></li>", rate(i));
        let score = |i: usize| one(i, &SCORES[i].map_or(String::new(), |(a, b)| format!("{a} - {b}")));
        let part = |r: std::ops::Range<usize>, last: &str| (r.start..r.end - 1).map(score).collect::<String>() + &one(r.end - 1, last);
        format!(
            "<p>2030年12月30日(月) 03時59分時点</p>
            <p>甲<br><span>(ホーム)</span></p><p>乙<br>(アウェイ)</p><p>販売締切</p><p>当サイト(ネット決済)</p><p>12/30 12:55</p><p>甲のホーム勝利</p><li>1~3点差 6.7</li><a>この試合を購入する</a><p></p>
            <p>F東京<br><span>（ホーム）</span></p><p>Ｇ大阪<br><span>（アウェイ）</span></p><p>販売締切</p><p>当サイト(ネット決済)</p><p>1/2 13:00</p><p>くじ売り場</p><p>1/2 12:10</p>
            <p>F東京のホーム勝利</p>{}<p>引き分け</p>{}<p>Ｇ大阪のアウェイ勝利</p>{}<p>この試合を購入する</p>",
            part(0..7, "F東京4点以上"),
            part(14..18, "両チーム3点以上"),
            part(7..14, "Ｇ大阪4点以上")
        )
    }

    #[test]
    fn reads_only_football_matches_with_all_choices() {
        let (at, m) = parse(&page(|i| ODDS[i].to_string())).unwrap();
        assert_eq!((at.as_str(), m.len()), ("03:59", 1));
        assert_eq!((m[0].home.as_str(), m[0].away.as_str()), ("FC東京", "G大阪"));
        assert_eq!(m[0].deadline, ("20310102".into(), 13 * 3600), "年明けの試合");
        assert_eq!(m[0].odds, ODDS.map(Some));
        let (_, m) = parse(&page(|i| if i == 3 { "-".into() } else { "1,234.5".into() })).unwrap();
        assert_eq!((m[0].odds[3], m[0].odds[4]), (None, Some(1234.5)));
    }

    #[test]
    fn an_unknown_layout_is_an_error() {
        assert!(parse("<p>メンテナンス中</p>").is_err());
        assert!(parse(&page(|i| ODDS[i].to_string()).replace("2 - 2", "2 : 2")).is_err());
        assert!(parse(&page(|i| ODDS[i].to_string()).replace("両チーム3点以上", "その他")).is_err());
    }

    /// 独立に作った計算との照合。
    #[test]
    fn matches_reference_values() {
        let want = [
            0.105760624934, 0.0888531311726, 0.114608659998, 0.0626951398475, 0.0510206056665, 0.0352262955872, 0.105750675898, 0.0726060544801, 0.0220470312903,
            0.0544311351659, 0.0081846218142, 0.0156302423113, 0.0186920384219, 0.0146258240736, 0.0637714486516, 0.0976137515233, 0.0533980749989, 0.015084644166,
        ];
        let got = sample("甲", "乙").outlook(&crate::predict::tests::reference());
        for ((p, ev), (w, o)) in got.iter().zip(want.iter().zip(ODDS)) {
            assert!((p - w).abs() < 1e-9 && (ev.unwrap() - w * o).abs() < 1e-8, "{p} {w}");
        }
    }

    #[test]
    fn missing_odds_never_look_cheap() {
        let mut m = sample("広島", "柏");
        m.odds[0] = None;
        let s = Strength::bundled();
        let o = m.outlook(&s);
        assert!(o[0].1.is_none() && (o.iter().map(|x| x.0).sum::<f64>() - 1.0).abs() < 1e-9);
        m.odds = [None; CHOICES];
        assert!(m.outlook(&s).iter().all(|x| x.1.is_none() && x.0.is_finite()));
    }
}
