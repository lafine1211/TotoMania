//! 公式サイトのページの読み取り。ページの作りが変わって読めないときは、推測せずにエラーにする。

use crate::lottery::{Rule, RULES};
use serde::{Deserialize, Serialize};
use unicode_normalization::UnicodeNormalization;

macro_rules! re {
    ($s:expr) => {{
        static R: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
        R.get_or_init(|| regex::Regex::new($s).expect("regex"))
    }};
}
pub(crate) use re;

/// 販売中のくじ 1 つ。
#[derive(Clone, Debug, PartialEq)]
pub struct Sale {
    pub round: u32,
    pub name: String,
    /// 前の回からの繰越金(円)。繰越の欄がないくじは None。
    pub carry: Option<f64>,
    pub sales: f64,
    /// ネット決済の締切(JST の日付 YYYYMMDD と、その日の 0 時からの秒)。
    pub deadline: (String, i64),
    /// 公式の「何時何分時点」の表示(HH:MM)。
    pub as_of: String,
    pub games: Vec<Game>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Game {
    /// 開催日(MM/DD)。
    pub date: String,
    pub time: String,
    pub home: String,
    pub away: String,
    /// 公式のページで、この試合に「中止」の表示がある。
    pub off: bool,
}

impl Game {
    /// 同じ試合を、くじをまたいで見分けるための名前。
    pub fn key(&self) -> String {
        format!("{} {} vs {}", self.date, self.home, self.away)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Grade {
    pub pay: f64,
    pub count: f64,
    pub carry: f64,
}

/// 終わった回の結果。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Outcome {
    pub round: u32,
    pub name: String,
    pub void: bool,
    pub grades: Vec<Grade>,
    pub sales: f64,
    pub announce: String,
    pub cancel: usize,
}

impl Outcome {
    /// 実際に払い戻された割合(当せん金の合計 ÷ 売上)。
    pub fn paid(&self) -> Option<f64> {
        (self.sales > 0.0).then(|| self.grades.iter().map(|g| g.pay * g.count).sum::<f64>() / self.sales)
    }
}

/// ページを、欄ごとに 1 行の文字にする。全角の英数字と半角のカナは、ふつうの幅にそろえる。
pub fn lines(html: &str) -> Vec<String> {
    let s = re!(r"(?is)<!--.*?-->|<script.*?</script>|<style.*?</style>").replace_all(html, "");
    let s = re!(r"\s+").replace_all(&s, " ");
    let s = re!(r"(?i)</?(td|th|tr|table|div|p|h\d|li|ul|br|dt|dd|option)\b[^>]*>").replace_all(&s, "\n");
    let s = re!(r"<[^>]+>").replace_all(&s, " ");
    let s = s.replace("&nbsp;", " ").replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&#39;", "'").replace("&amp;", "&");
    s.split('\n')
        .map(|x| x.nfkc().collect::<String>().split_whitespace().collect::<Vec<_>>().join(" "))
        .filter(|x| !x.is_empty())
        .collect()
}

fn amount(s: &str) -> Option<f64> {
    re!(r"^([\d,]+) ?(円|口|枚)$").captures(s)?[1].replace(',', "").parse().ok()
}

/// `key` で始まる欄の次の金額。見出しが 2 行に分かれることがあるので、続く 2 行までを見る。
fn amount_after(b: &[String], key: &str) -> Option<f64> {
    let k = b.iter().position(|x| x.starts_with(key))?;
    b[k + 1..].iter().take(2).find_map(|x| amount(x))
}

/// 見出しごとに、次の見出しの前までを切り出す: (回, くじの名前, 行)。
fn sections<'a>(l: &'a [String], tail: &str) -> Vec<(u32, String, &'a [String])> {
    let heads: Vec<(usize, u32, String)> = l
        .iter()
        .enumerate()
        .filter_map(|(i, x)| {
            let c = re!(r"^第(\d+)回 ?(.+?) ?くじ(情報|結果)$").captures(x)?;
            (&c[3] == tail).then(|| (i, c[1].parse().unwrap_or(0), c[2].to_string()))
        })
        .collect();
    heads
        .iter()
        .enumerate()
        .map(|(j, (i, n, name))| (*n, name.clone(), &l[*i..heads.get(j + 1).map_or(l.len(), |h| h.0)]))
        .collect()
}

fn games(b: &[String]) -> Vec<Game> {
    let day = re!(r"^\d{1,2}/\d{1,2}$");
    let time = re!(r"^\d{1,2}:\d{2}$");
    let vs: Vec<usize> = (1..b.len().saturating_sub(1)).filter(|&i| b[i].eq_ignore_ascii_case("vs")).collect();
    let mut from = 0;
    let mut out = vec![];
    for (n, &i) in vs.iter().enumerate() {
        let head = &b[from..i];
        // 日付から次の試合の日付の前までを、この試合の欄とみなす
        let start = head.iter().rposition(|x| day.is_match(x)).unwrap_or(0);
        let next = vs.get(n + 1).copied().unwrap_or(b.len());
        let end = b[i..next].iter().position(|x| day.is_match(x)).map_or(next, |k| i + k);
        out.push(Game {
            date: head.iter().rfind(|x| day.is_match(x)).cloned().unwrap_or_default(),
            time: head[start..].iter().find(|x| time.is_match(x)).cloned().unwrap_or_default(),
            home: b[i - 1].clone(),
            away: b[i + 1].clone(),
            off: b[from + start..end].iter().any(|x| x.contains("中止") && x.chars().count() <= 8),
        });
        from = i + 2;
    }
    out
}

/// 販売情報のページから、くじごとの繰越、売上、締切を読む。toto 系のページは、対象試合も読む。
pub fn parse_sales(html: &str) -> Result<Vec<Sale>, String> {
    let l = lines(html);
    let mut out = vec![];
    for (round, name, b) in sections(&l, "情報") {
        let bad = |what: &str| format!("{name}の{what}を読めませんでした");
        let k = b.iter().position(|x| x == "販売終了日").ok_or_else(|| bad("締切"))?;
        let text = b[k..].iter().take(3).cloned().collect::<Vec<_>>().join(" ");
        let c = re!(r"(\d{4})年(\d{1,2})月(\d{1,2})日.*?ネット決済\) ?(\d{1,2}):(\d{2})").captures(&text).ok_or_else(|| bad("締切"))?;
        let n = |i: usize| c[i].parse::<i64>().unwrap_or(0);
        let deadline = (format!("{:04}{:02}{:02}", n(1), n(2), n(3)), n(4) * 3600 + n(5) * 60);
        let has_carry = b.iter().any(|x| x.starts_with("前開催回からの繰越金"));
        let carry = amount_after(b, "前開催回からの繰越金");
        if has_carry && carry.is_none() {
            return Err(bad("繰越金"));
        }
        let as_of = b.iter().find_map(|x| re!(r"(\d{1,2})時(\d{2})分時点").captures(x)).map(|c| format!("{}:{}", &c[1], &c[2])).unwrap_or_default();
        out.push(Sale { round, sales: amount_after(b, "売上金額").ok_or_else(|| bad("売上"))?, carry, deadline, as_of, games: games(b), name });
    }
    Ok(out)
}

/// BIG 系の対象試合のページ。試合数が決まりと違えばエラーにする。
pub fn parse_games(html: &str, rule: &Rule) -> Result<Vec<Game>, String> {
    let l = lines(html);
    let start = l.iter().position(|x| x.starts_with("指定試合(")).ok_or_else(|| format!("{}の対象試合を読めませんでした", rule.name))?;
    let g = games(&l[start..]);
    if g.len() != rule.matches {
        return Err(format!("{}の対象試合が{}試合しか読めません", rule.name, g.len()));
    }
    Ok(g)
}

/// 結果のページ。発表前や、販売のない回は空になる。
pub fn parse_results(html: &str, round: u32) -> Vec<Outcome> {
    let l = lines(html);
    sections(&l, "結果")
        .into_iter()
        .filter(|(n, _, _)| *n == round)
        .filter_map(|(round, name, b)| {
            let void = b.iter().any(|x| x.contains("くじは中止"));
            let k = b.iter().position(|x| x == "当せん金");
            if k.is_none() && !void {
                return None;
            }
            let mut grades = vec![];
            if let Some(k) = k {
                let end = b[k..].iter().position(|x| x.starts_with("(当せん条件") || x.starts_with("このくじの") || x == "販売期間").map_or(b.len(), |e| k + e);
                let v: Vec<f64> = b[k..end].iter().filter_map(|x| amount(x)).collect();
                grades = v.as_chunks::<3>().0.iter().map(|c| Grade { pay: c[0], count: c[1], carry: c[2] }).collect();
            }
            let sales = b.iter().position(|x| x == "投票枚数").and_then(|i| b.get(i + 1)).and_then(|x| amount(x)).unwrap_or(0.0);
            let dates: Vec<&String> = b.iter().filter(|x| re!(r"^\d{4}年\d{1,2}月\d{1,2}日").is_match(x)).collect();
            let table = b.iter().position(|x| x == "試合No").unwrap_or(b.len());
            let cancel = b[table..].iter().filter(|x| x.as_str() == "中止").count();
            Some(Outcome { round, name, void, grades, sales, announce: dates.get(2).map(|x| x.to_string()).unwrap_or_default(), cancel })
        })
        .collect()
}

/// 終わった試合の得点(予想の強さの計算に使う)。日付は YYYYMMDD。
#[derive(Clone, Debug, PartialEq)]
pub struct Played {
    pub date: String,
    pub home: String,
    pub away: String,
    pub score: (u32, u32),
}

/// くじの結果に出る略称のうち、時期によって表記の違うものをそろえる。
pub fn team(s: &str) -> String {
    let s: String = s.split_whitespace().collect();
    match s.as_str() {
        "F東京" => "FC東京".into(),
        "横浜M" => "横浜FM".into(),
        "横浜C" => "横浜FC".into(),
        "川崎" => "川崎F".into(),
        _ => s,
    }
}

/// 月日に年を補う。`near`(YYYYMMDD)にいちばん近い年を選ぶ。
fn full_date(md: &str, near: &str) -> Option<String> {
    let (m, d) = md.split_once('/')?;
    let (m, d): (u32, u32) = (m.parse().ok()?, d.parse().ok()?);
    let y: i64 = near.get(..4)?.parse().ok()?;
    (y - 1..=y + 1).map(|y| format!("{y:04}{m:02}{d:02}")).min_by_key(|x| (crate::jst_secs(x) - crate::jst_secs(near)).abs())
}

/// 結果のページ(toto 系と BIG 系)から、終わった試合の得点を読む。くじの欄があるのに結果がまだなら None。
pub fn parse_played(html: &str, round: u32) -> Option<Vec<Played>> {
    let l = lines(html);
    let score = re!(r"^(\d+)-(\d+)$");
    let md = re!(r"^\d{2}/\d{2}$");
    let ymd = re!(r"^(\d{4})年(\d{2})月(\d{2})日");
    let mut out = vec![];
    for (n, name, b) in sections(&l, "結果") {
        if n != round {
            continue;
        }
        let k = b.iter().position(|x| x == "結果発表日")?;
        let dates: Vec<String> = b[k..].iter().filter_map(|x| ymd.captures(x)).map(|c| format!("{}{}{}", &c[1], &c[2], &c[3])).take(3).collect();
        let [_, end, announce] = dates.as_slice() else { return None };
        if !b.iter().any(|x| x == "当せん金" || x.contains("くじは中止")) {
            return None;
        }
        if name.contains("GOAL") {
            // 「番号、チーム、得点、くじ結果」が 1 チームずつ並ぶ。開催日は 2 チームに 1 つ
            let rows: Vec<(String, u32)> = b
                .windows(4)
                .filter(|w| matches!(w[0].as_str(), "1" | "2" | "3" | "4" | "5" | "6") && w[1].parse::<u32>().is_err() && matches!(w[3].as_str(), "0" | "1" | "2" | "3"))
                .filter_map(|w| Some((team(&w[1]), w[2].parse().ok()?)))
                .collect();
            let days: Vec<&String> = b.iter().filter(|x| md.is_match(x)).collect();
            if days.len() * 2 != rows.len() {
                continue;
            }
            for (r, d) in rows.chunks(2).zip(days) {
                out.push(Played { date: full_date(d, end)?, home: r[0].0.clone(), away: r[1].0.clone(), score: (r[0].1, r[1].1) });
            }
            continue;
        }
        let mut day = None;
        for i in 1..b.len().saturating_sub(1) {
            if md.is_match(&b[i]) {
                day = full_date(&b[i], end);
            }
            if let Some(c) = score.captures(&b[i]) {
                // BIG 系には開催日がないので、発表日とみなす
                out.push(Played { date: day.clone().unwrap_or(announce.clone()), home: team(&b[i - 1]), away: team(&b[i + 1]), score: (c[1].parse().ok()?, c[2].parse().ok()?) });
            }
        }
    }
    Some(out)
}

/// 投票状況のページの 1 試合。
#[derive(Clone, Debug, PartialEq)]
pub struct Vote {
    pub date: String,
    pub home: String,
    pub away: String,
    /// 投票の割合。勝敗のくじは [1, 0, 2]、得点くじはホームとアウェイの [0, 1, 2, 3 以上] を続けた 8 つ。
    pub share: Vec<f64>,
}

/// toto 系の販売情報のページにある、投票状況のページの番号(くじの並びの順)。
pub fn vote_codes(html: &str) -> Vec<String> {
    re!(r"InitVoteRate\.form\?holdCntId=\d+&(?:amp;)?commodityId=(\d+)").captures_iter(html).map(|c| c[1].to_string()).collect()
}

pub fn parse_votes(html: &str, name: &str) -> Result<Vec<Vote>, String> {
    let l = lines(html);
    let bad = || format!("{name}の投票状況を読めませんでした");
    if !l.iter().any(|x| x.contains(name) && x.ends_with("投票状況")) {
        return Err(bad());
    }
    let share = re!(r"^[\d,]+ ?\(([\d.]+)%\)$");
    let md = re!(r"^\d{2}/\d{2}$");
    let goal = name.contains("GOAL");
    let (mut day, mut out, mut i) = (String::new(), Vec::<Vote>::new(), 1);
    let mut half: Option<(String, Vec<f64>)> = None;
    while i < l.len() {
        if md.is_match(&l[i]) {
            day = l[i].clone();
        }
        let v: Vec<f64> = l[i..].iter().map_while(|x| share.captures(x)?[1].parse::<f64>().ok()).map(|x| x / 100.0).collect();
        if v.is_empty() {
            i += 1;
            continue;
        }
        if goal {
            // 「番号、チーム、ホーム/アウェイ、割合 4 つ」が 1 チームずつ並ぶ
            if v.len() != 4 || i < 2 {
                return Err(bad());
            }
            let t = team(&l[i - 2]);
            match half.take() {
                None => half = Some((t, v.clone())),
                Some((home, mut s)) => {
                    s.extend(&v);
                    out.push(Vote { date: day.clone(), home, away: t, share: s });
                }
            }
        } else {
            let away = l.get(i + 3).ok_or_else(bad)?;
            if v.len() != 3 {
                return Err(bad());
            }
            out.push(Vote { date: day.clone(), home: team(&l[i - 1]), away: team(away), share: v.clone() });
        }
        i += v.len();
    }
    if out.is_empty() || half.is_some() { Err(bad()) } else { Ok(out) }
}

/// 期待払戻率を計算する 3 つのくじが、同じ回でそろっているか。そろっていれば、その回。
pub fn common_round(sales: &[Sale]) -> Option<u32> {
    let n = sales.iter().find(|s| s.name == RULES[0].name)?.round;
    RULES.iter().all(|r| sales.iter().any(|s| s.name == r.name && s.round == n && s.carry.is_some())).then_some(n)
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// 公式のページと同じ作りの、作った例(金額とチームは作り物)。
    pub fn info(carry: &str) -> String {
        ["BIG", "MEGA BIG", "100円BIG"]
            .iter()
            .map(|n| {
                format!(
                    "<h2>第9001回 {n} くじ情報</h2><table><tr><th>販売開始日</th><td>2031年05月03日（土） （当サイト(ネット決済) 8:00）</td></tr>\
                     <tr><th>販売終了日</th><td>2031年05月10日（土） （当サイト(ネット決済) 19:00／当サイト(コンビニ決済) 17:10）</td></tr></table>\
                     <p>(2031年05月09日（金）20時54分時点)</p>\
                     <table><tr><th>前開催回からの繰越金<br>（キャリーオーバー）</th><td>{carry}</td></tr><tr><th>売上金額</th><td>600,000,000円</td></tr></table>"
                )
            })
            .collect()
    }

    pub fn games_page(n: usize, off: Option<usize>) -> String {
        let rows: String = (0..n)
            .map(|i| {
                let t = if off == Some(i) { "中止" } else { "14:00" };
                format!("<tr><td>{}</td><td>05/11</td><td>{t}</td><td>-</td><td>ホーム{i}</td><td>ＶＳ</td><td>アウェイ{i}</td></tr>", i + 1)
            })
            .collect();
        format!("<table><tr><th>指定試合（ホームvsアウェイ）</th></tr>{rows}</table>")
    }

    #[test]
    fn reads_carryover_sales_and_deadline() {
        let s = parse_sales(&info("1,234,567,890円")).unwrap();
        assert_eq!(s.len(), 3);
        assert_eq!((s[1].name.as_str(), s[1].round, s[1].carry, s[1].sales), ("MEGA BIG", 9001, Some(1234567890.0), 6e8));
        assert_eq!(s[0].deadline, ("20310510".to_string(), 19 * 3600));
        assert_eq!(s[0].as_of, "20:54");
        assert_eq!(common_round(&s), Some(9001));
        assert_eq!(common_round(&s[..2]), None);
    }

    #[test]
    fn an_unreadable_carryover_is_an_error_not_zero() {
        assert!(parse_sales(&info("集計中")).is_err());
        assert!(parse_sales("<html>ただいまメンテナンス中です</html>").unwrap().is_empty());
    }

    #[test]
    fn reads_the_matches_and_which_one_is_cancelled() {
        let g = parse_games(&games_page(12, Some(3)), &RULES[0]).unwrap();
        assert_eq!((g[0].date.as_str(), g[0].time.as_str(), g[0].home.as_str(), g[0].away.as_str()), ("05/11", "14:00", "ホーム0", "アウェイ0"));
        assert_eq!(g.iter().map(|x| x.off).collect::<Vec<_>>(), (0..12).map(|i| i == 3).collect::<Vec<_>>());
        assert!(parse_games(&games_page(11, None), &RULES[0]).is_err());
    }

    #[test]
    fn reads_a_result() {
        let html = "<h2>第9001回 BIG くじ結果</h2><table><tr><th>当せん金</th><th>当せん口数</th><th>次回への繰越金</th></tr>\
            <tr><td>1等</td><td>0円</td><td>0口</td><td>1,000円</td></tr><tr><td>2等</td><td>200円</td><td>3口</td><td>0円</td></tr></table>\
            <p>（当せん条件）</p><table><tr><th>売上金額</th><th>投票口数</th><th>投票枚数</th></tr><tr><td>3,000円</td><td>10口</td><td>5枚</td></tr></table>\
            <table><tr><td>2031年05月03日(土)</td><td>2031年05月10日(土)</td><td>2031年05月12日(月)</td></tr></table>\
            <table><tr><th>試合No</th></tr><tr><td>1</td><td>ﾎｰﾑ</td><td>中止</td><td>ｱｳｪｲ</td></tr></table>";
        let r = parse_results(html, 9001);
        assert_eq!(r.len(), 1);
        assert_eq!((r[0].grades.len(), r[0].sales, r[0].cancel, r[0].grades[0].carry), (2, 3000.0, 1, 1000.0));
        assert_eq!(r[0].paid(), Some(0.2));
        assert_eq!(r[0].announce, "2031年05月12日(月)");
        assert!(parse_results(html, 9002).is_empty());
        let p = parse_played(&html.replace("販売期間", "").replace("<table><tr><td>2031", "<p>結果発表日</p><table><tr><td>2031").replace("中止", "2-1"), 9001).unwrap();
        assert_eq!(p, [Played { date: "20310512".into(), home: "ホーム".into(), away: "アウェイ".into(), score: (2, 1) }]);
    }

    #[test]
    fn reads_the_scores_of_a_toto_round() {
        let dates = "<p>結果発表日</p><p>2031年12月27日(土)</p><p>2032年01月03日(土)</p><p>2032年01月04日(日)</p>";
        let row = |d: &str, h: &str, s: &str, a: &str| format!("<tr><td>{d}</td><td>会場</td><td>1</td><td>{h}</td><td>{s}</td><td>{a}</td><td>1</td></tr>");
        let toto = format!("<h2>第9001回 mini toto-A組 くじ結果</h2><table>{}{}{}</table><p>当せん金</p>{dates}", row("12/31", "Ｆ東京", "2-1", "甲"), row("01/03", "乙", "0-0", "丙"), row("01/03", "丁", "中止", "戊"));
        let goal = format!("<h2>第9001回 totoGOAL3 くじ結果</h2><table><tr><td>01/03</td><td>会場</td><td>1</td><td>乙</td><td>4</td><td>3</td></tr><tr><td>2</td><td>己</td><td>0</td><td>0</td></tr></table><p>当せん金</p>{dates}");
        let p = parse_played(&(toto.clone() + &goal), 9001).unwrap();
        let g = |d: &str, h: &str, a: &str, x, y| Played { date: d.into(), home: h.into(), away: a.into(), score: (x, y) };
        assert_eq!(p, [g("20311231", "FC東京", "甲", 2, 1), g("20320103", "乙", "丙", 0, 0), g("20320103", "乙", "己", 4, 0)]);
        assert!(parse_played(&toto.replace("当せん金", ""), 9001).is_none(), "結果がまだの回は待つ");
        assert_eq!(parse_played(&toto, 9002), Some(vec![]));
    }

    #[test]
    fn reads_the_votes() {
        let td = |v: &[&str]| v.iter().map(|x| format!("<td>{x}</td>")).collect::<String>();
        let html = format!("<p>第9001回 mini toto-A組 投票状況</p><tr>{}</tr><tr>{}</tr>", td(&["05/11", "14:00", "1", "ﾎｰﾑ", "1,234（50.00%）", "10（20.00%）", "20（30.00%）", "ｱｳｪｲ", "データ"]), td(&["05/12", "14:00", "2", "甲", "1（10.00%）", "1（20.00%）", "7（70.00%）", "乙", "データ"]));
        let v = parse_votes(&html, "mini toto-A組").unwrap();
        assert_eq!((v.len(), v[0].home.as_str(), v[0].away.as_str(), v[1].date.as_str()), (2, "ホーム", "アウェイ", "05/12"));
        assert_eq!(v[1].share, [0.1, 0.2, 0.7]);
        assert!(parse_votes(&html, "totoGOAL3").is_err());
        let row = |n: &str, t: &str, s: &str| td(&[n, t, s, "1（10.00%）", "2（20.00%）", "3（30.00%）", "4（40.00%）"]);
        let html = format!("<p>第9001回 totoGOAL3 投票状況</p><tr><td>05/11</td>{}</tr><tr>{}</tr>", row("1", "甲", "ホーム"), row("2", "乙", "アウェイ"));
        let v = parse_votes(&html, "totoGOAL3").unwrap();
        assert_eq!((v.len(), v[0].home.as_str(), v[0].away.as_str(), v[0].share.len()), (1, "甲", "乙", 8));
        assert_eq!(vote_codes("a InitVoteRate.form?holdCntId=1&amp;commodityId=06 b InitVoteRate.form?holdCntId=1&commodityId=02"), ["06", "02"]);
    }
}
