//! TotoMania: CardputerZero 向けの、選択式のサッカーくじの予想と、割安な買い方の表示。
//!
//! 端末が公式サイトの販売情報・投票の割合・オッズを読み、組や選択肢ごとの期待払戻率を計算する。
//! 公式のデータは再配布しない。購入の機能はない。

mod background;
mod cheap;
mod net;
mod notify;
mod page;
mod predict;
mod rank;
mod store;
mod ui;
mod wifi;
mod winner;

use rank::{Way, RANKS};
use page::{Game, Sale};
use std::collections::BTreeSet;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use store::{left, lock, Store};
use ui::*;

static STOP: AtomicBool = AtomicBool::new(false);
extern "C" fn on_signal(_: libc::c_int) {
    STOP.store(true, Ordering::SeqCst);
}

const KEY_N: u16 = 49;
const KEY_SPACE: u16 = 57;
const KEY_T: u16 = 20;
const KEY_O: u16 = 24;
const VOLUMES: [f32; 4] = [0.15, 0.35, 0.65, 1.0];

// ---------- 設定 ----------

/// 設定「画面を暗くするまで」の秒数。0 は暗くしない。
static SLEEP_SECS: AtomicU32 = AtomicU32::new(30);
const SLEEP_CHOICES: [u32; 6] = [15, 30, 60, 90, 120, 0];
/// 設定「締切の2時間前に知らせる」: 0 しない、1 mini toto と totoGOAL、2 WINNER も。
static REMIND: AtomicU32 = AtomicU32::new(REMIND_ALL);
pub const REMIND_ALL: u32 = 2;
/// 買う組の候補の数。1 組 100 円。
static PICKS: AtomicU32 = AtomicU32::new(10);
const PICK_CHOICES: [u32; 3] = [10, 20, 30];
/// 組の候補の、1 ページの数。
const PAGE_PICKS: usize = 10;
/// 締切のこの秒数前から知らせる。
pub const REMIND_AHEAD: i64 = 2 * 3600;

/// 音量(0〜3)と消音。閉じている間の確認も、同じ音量で鳴らす。
static VOLUME: AtomicU32 = AtomicU32::new(1);
static MUTED: AtomicBool = AtomicBool::new(false);
/// 閉じている間の確認が入っているか(systemd の状態を写したもの)。
static BACKGROUND: AtomicBool = AtomicBool::new(false);

pub fn remind() -> u32 {
    REMIND.load(Ordering::SeqCst)
}

/// 鳴らす音量。消音なら None。
pub fn volume() -> Option<f32> {
    (!MUTED.load(Ordering::SeqCst)).then(|| VOLUMES[VOLUME.load(Ordering::SeqCst) as usize % VOLUMES.len()])
}

fn next_sleep(cur: u32, dir: i32) -> u32 {
    let i = SLEEP_CHOICES.iter().position(|&s| s == cur).unwrap_or(1) as i32;
    SLEEP_CHOICES[(i + dir).rem_euclid(SLEEP_CHOICES.len() as i32) as usize]
}

pub fn home_dir() -> std::path::PathBuf {
    std::path::PathBuf::from(std::env::var("HOME").unwrap_or_else(|_| "/tmp".into()))
}

fn settings_path() -> std::path::PathBuf {
    home_dir().join(".config/totomania/settings.json")
}

fn load_settings() {
    let Some(v) = std::fs::read(settings_path()).ok().and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok()) else { return };
    let flag = |k: &str, d: bool| v.get(k).and_then(|x| x.as_bool()).unwrap_or(d);
    // 前の版の設定(remind: false)で切っていた人には、知らせない
    let level = v.get("remind_level").and_then(|x| x.as_u64()).filter(|x| *x <= REMIND_ALL as u64);
    REMIND.store(level.map_or(if flag("remind", true) { REMIND_ALL } else { 0 }, |x| x as u32), Ordering::SeqCst);
    wifi::ENABLED.store(flag("wifi_reset", false), Ordering::SeqCst);
    MUTED.store(flag("muted", false), Ordering::SeqCst);
    VOLUME.store(v.get("volume").and_then(|x| x.as_u64()).filter(|x| *x < VOLUMES.len() as u64).unwrap_or(1) as u32, Ordering::SeqCst);
    let n = v.get("picks").and_then(|x| x.as_u64()).unwrap_or(10) as u32;
    PICKS.store(if PICK_CHOICES.contains(&n) { n } else { 10 }, Ordering::SeqCst);
    let s = v.get("sleep_secs").and_then(|x| x.as_u64()).unwrap_or(30) as u32;
    SLEEP_SECS.store(if SLEEP_CHOICES.contains(&s) { s } else { 30 }, Ordering::SeqCst);
}

fn save_settings() -> std::io::Result<()> {
    let v = serde_json::json!({ "remind_level": REMIND.load(Ordering::SeqCst), "picks": PICKS.load(Ordering::SeqCst), "wifi_reset": wifi::ENABLED.load(Ordering::SeqCst), "sleep_secs": SLEEP_SECS.load(Ordering::SeqCst), "muted": MUTED.load(Ordering::SeqCst), "volume": VOLUME.load(Ordering::SeqCst) });
    store::write_to(&settings_path(), &v)
}

// ---------- 時刻と文字の形 ----------

pub fn now_secs() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

/// 1970-01-01 からの日数。
fn day_number(ymd: &str) -> i64 {
    let n = |a: usize, b: usize| ymd.get(a..b).and_then(|s| s.parse::<i64>().ok()).unwrap_or(1);
    let (y, m, d) = (n(0, 4), n(4, 6), n(6, 8));
    let (y, m) = if m <= 2 { (y - 1, m + 9) } else { (y, m - 3) };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    era * 146097 + yoe * 365 + yoe / 4 - yoe / 100 + (153 * m + 2) / 5 + d - 1 - 719468
}

/// 日本の日付 YYYYMMDD の 0 時を、1970 年からの秒にする。
pub fn jst_secs(ymd: &str) -> i64 {
    day_number(ymd) * 86400 - 9 * 3600
}

fn clock(sec: i64) -> String {
    format!("{}:{:02}", sec / 3600, sec / 60 % 60)
}

fn deadline_text(s: &Sale) -> String {
    let (d, t) = &s.deadline;
    let w = ["木", "金", "土", "日", "月", "火", "水"][day_number(d).rem_euclid(7) as usize];
    format!("{}/{}({w}) {}:{:02}", d[4..6].trim_start_matches('0'), d[6..8].trim_start_matches('0'), t / 3600, t / 60 % 60)
}

fn left_text(sec: i64) -> String {
    match sec {
        i64::MIN..=0 => "販売終了".into(),
        1..=3599 => format!("あと{}分", (sec + 59) / 60),
        3600..=172799 => format!("あと{}時間{}分", sec / 3600, sec / 60 % 60),
        _ => format!("あと{}日", sec / 86400),
    }
}

/// 金額を短くする(1 万円以上は万)。
fn yen(v: f64) -> String {
    if v >= 1e4 { format!("{}万", commas((v / 1e4).round() as u64)) } else { format!("{}円", commas(v as u64)) }
}

fn commas(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// 切り捨てで表す。99.9% を 100% と見せない。
fn percent(v: f64) -> String {
    format!("{}%", (v * 100.0 + 1e-9).floor() as i64)
}

// ---------- 画面の状態 ----------

#[derive(Clone, Copy, PartialEq, Debug)]
enum Screen {
    List,
    Detail,
    /// 割安な組と確率の高い組
    Picks,
    /// WINNER の試合の一覧と、1 試合の選択肢
    Winner,
    Match,
    /// くじと買い方の、おすすめの順位。
    Rank,
    Help,
    Settings,
    Notify,
    About,
}

/// 通知の設定の文字の入力(大文字は Tab、記号は ↑↓ で選んで Space)。
struct TextIn {
    field: usize,
    text: String,
    caps: bool,
    sym: usize,
}

const SYMBOLS: [char; 12] = [':', '_', '?', '=', '&', '%', '+', '#', '@', '~', '!', ';'];
const TEXT_IN_MAX: usize = 300;

struct App {
    screen: Screen,
    /// 説明・設定・アプリについてを開いた元の画面。
    back: Screen,
    sel: usize,
    game_sel: usize,
    /// 詳細に出す内容: 0 予想、1 投票の割合、2 日時
    view: usize,
    /// 組の画面で、割安な組の代わりに、確率の高い組を出す。
    likely: bool,
    /// 組の候補の、見ているページ。
    pick_page: usize,
    rank_sel: usize,
    /// WINNER の一覧で選んでいる試合(日付とチーム)。試合が減っても、別の試合に移らない。
    match_key: Option<(String, String, String)>,
    /// WINNER の詳細で、期待払戻率の代わりに確率を出す。
    chance: bool,
    page: usize,
    settings_sel: usize,
    notify_sel: usize,
    text_in: Option<TextIn>,
    ncfg: notify::Config,
    notifier: Option<notify::Notifier>,
    banner: Option<(String, Instant)>,
    /// 画面が暗い間に出た知らせは、次にキーを押すまで消さない。
    banner_hold: bool,
    alerted: BTreeSet<String>,
    /// 変えた設定を、保存する時刻。
    save_at: Option<Instant>,
    status: Status,
}

impl App {
    fn new() -> App {
        App {
            screen: Screen::List,
            back: Screen::List,
            sel: 0,
            game_sel: 0,
            view: 0,
            likely: false,
            pick_page: 0,
            rank_sel: 0,
            match_key: None,
            chance: false,
            page: 0,
            settings_sel: 0,
            notify_sel: 0,
            text_in: None,
            ncfg: notify::Config::default(),
            notifier: None,
            banner: None,
            banner_hold: false,
            alerted: BTreeSet::new(),
            save_at: None,
            status: Status::default(),
        }
    }
    fn say(&mut self, s: impl Into<String>) {
        self.banner = Some((s.into(), Instant::now()));
    }
}

/// 選んでいるくじの、対象試合。
fn games<'a>(app: &App, st: &'a Store) -> &'a [Game] {
    st.sales.get(app.sel).map_or(&[], |s| &s.games)
}

/// 詳細の画面の行の数。得点くじの予想と投票は、1 チームに 1 行。
fn row_count(app: &App, st: &Store) -> usize {
    let n = games(app, st).len();
    let goal = app.view < 2 && st.sales.get(app.sel).is_some_and(|s| s.name.contains("GOAL") && st.votes.contains_key(&s.name));
    if goal { n * 2 } else { n }
}

// ---------- 描画 ----------

/// 円の線、または塗りつぶし(`inner` が 0)。
fn ring(fb: &mut Fb, cx: f32, cy: f32, outer: f32, inner: f32, c: u16) {
    for y in (cy - outer) as i32 - 1..=(cy + outer) as i32 + 1 {
        for x in (cx - outer) as i32 - 1..=(cx + outer) as i32 + 1 {
            let d = ((x as f32 - cx).powi(2) + (y as f32 - cy).powi(2)).sqrt();
            let a = (outer - d + 0.5).clamp(0.0, 1.0) * if inner > 0.0 { (d - inner + 0.5).clamp(0.0, 1.0) } else { 1.0 };
            fb.blend(x, y, c, a);
        }
    }
}

/// 背景のサッカー場: 芝のしま、中央の線と円、両側のペナルティエリア。
fn pitch(fb: &mut Fb) {
    let (w, h) = (fb.w as i32, fb.h as i32);
    fb.clear(BG);
    for i in (0..w / 32 + 1).step_by(2) {
        fb.rect(i * 32, 0, 32, h, TURF);
    }
    let cy = (16 + h - 17) / 2;
    fb.rect(w / 2, 16, 1, h - 33, LINE);
    ring(fb, w as f32 / 2.0, cy as f32, 34.5, 33.5, LINE);
    for x in [0, w - 36] {
        fb.rect(x, cy - 40, 36, 1, LINE);
        fb.rect(x, cy + 40, 36, 1, LINE);
        fb.rect(if x == 0 { 35 } else { x }, cy - 40, 1, 81, LINE);
    }
}

/// 見出しのサッカーボール。
fn ball(fb: &mut Fb, cx: f32, cy: f32) {
    ring(fb, cx, cy, 6.0, 0.0, FG);
    ring(fb, cx, cy, 1.7, 0.0, BG);
    for k in 0..5 {
        let a = (k as f32 + 0.5) * std::f32::consts::TAU / 5.0;
        ring(fb, cx + 5.0 * a.sin(), cy + 5.0 * a.cos(), 1.1, 0.0, BG);
    }
}

/// 選んでいる行。
fn select(fb: &mut Fb, y: i32, h: i32) {
    fb.rect(0, y, fb.w as i32, h, SEL);
    fb.rect(0, y, 2, h, HI);
}

/// くじの申込カードのようなマス目に、記号を 1 つずつ入れる。「-」は試合の区切り。返り値は右端。
fn marks(fb: &mut Fb, t: &Text, x: f32, y: f32, w: f32, s: &str, c: u16) -> f32 {
    let mut x = x;
    for ch in s.chars() {
        if ch == '-' {
            x += 4.0;
            continue;
        }
        let g = ch.to_string();
        let size = w.min(20.0);
        fb.rect(x as i32, y as i32, w as i32 - 1, size as i32 + 2, c);
        t.draw(fb, x + (w - 1.0 - t.width(&g, size)) / 2.0, y, &g, size, BG);
        x += w;
    }
    x
}

fn header(fb: &mut Fb, t: &Text, app: &App, title: &str) {
    let (_, sod) = jst_now();
    fb.rect(0, 0, fb.w as i32, 16, HEAD);
    fb.rect(0, 15, fb.w as i32, 1, FG);
    ball(fb, 47.5, 7.0);
    t.draw(fb, 2.0, 0.0, &format!("{:02}:{:02}", sod / 3600, sod / 60 % 60), 13.0, FG);
    t.draw(fb, 56.0, 0.0, title, 13.0, FG);
    let x = draw_status(fb, t, &app.status);
    let snd = if MUTED.load(Ordering::SeqCst) { "音×".to_string() } else { format!("音{}", VOLUME.load(Ordering::SeqCst) + 1) };
    t.draw_right(fb, x - 6.0, 1.0, &snd, 12.0, DIM);
}

/// 下の行が、横に流れているか(流れている間は、細かく描き直す)。
static FOOT_SCROLL: AtomicBool = AtomicBool::new(false);

/// 画面下の操作の案内。幅に収まらないときは、左へ流す。
fn footer(fb: &mut Fb, t: &Text, s: &str) {
    static START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    const GAP: f32 = 40.0;
    let size = 13.0;
    let w = t.width(s, size);
    let scroll = w > fb.w as f32 - 4.0;
    FOOT_SCROLL.store(scroll, Ordering::Relaxed);
    let y = fb.h as f32 - size - 3.0;
    fb.rect(0, fb.h as i32 - 17, fb.w as i32, 17, HEAD);
    if scroll {
        let ofs = START.get_or_init(Instant::now).elapsed().as_secs_f32() * 45.0 % (w + GAP);
        t.draw(fb, 2.0 - ofs, y, s, size, FOOT);
        t.draw(fb, 2.0 - ofs + w + GAP, y, s, size, FOOT);
    } else {
        t.draw(fb, 2.0, y, s, size, FOOT);
    }
}

/// 幅に収まるところまでの文字。切ったときは「…」を付ける。
fn fit(t: &Text, s: &str, size: f32, w: f32) -> String {
    if t.width(s, size) <= w {
        return s.to_string();
    }
    let mut c: Vec<char> = s.chars().collect();
    while !c.is_empty() && t.width(&c.iter().collect::<String>(), size) + t.width("…", size) > w {
        c.pop();
    }
    c.into_iter().collect::<String>() + "…"
}

/// まだ見せる内容がないときの文。
fn waiting(fb: &mut Fb, t: &Text, st: &Store) {
    let s = st.error.as_deref().unwrap_or("公式サイトから読み込んでいます…");
    let c = if st.error.is_some() { ORANGE } else { DIM };
    t.draw(fb, 6.0, 60.0, &fit(t, s, 13.0, fb.w as f32 - 12.0), 13.0, c);
}

fn stopped_text(day: &str) -> String {
    let last = if day.is_empty() { String::new() } else { format!("({day}から)") };
    format!("強さの更新が停止中{last}。予想は使えます")
}

fn draw_list(fb: &mut Fb, t: &Text, app: &App, st: &Store) {
    header(fb, t, app, "mini toto・GOAL");
    let list = &st.sales;
    let right = fb.w as f32 - 4.0;
    if let Some(s) = list.first() {
        t.draw(fb, 4.0, 17.0, &format!("第{}回 締切 {}", s.round, deadline_text(s)), 13.0, FG);
        t.draw_right(fb, right, 17.0, &left_text(left(s)), 13.0, HI);
        for (x, h) in [(230.0, "売上"), (right, "試合")] {
            t.draw_right(fb, x, 33.0, h, 12.0, DIM);
        }
        for (i, s) in list.iter().enumerate().take(5) {
            let y = 48 + i as i32 * 17;
            if i == app.sel {
                select(fb, y, 17);
            }
            let y = y as f32;
            t.draw(fb, 4.0, y, &s.name, 14.0, FG);
            t.draw_right(fb, 230.0, y, &yen(s.sales), 14.0, FG);
            t.draw_right(fb, right, y, &s.games.len().to_string(), 14.0, FG);
        }
        let (note, c) = match &st.error {
            Some(e) => (e.clone(), ORANGE),
            None if st.loading => ("読み込み中…".into(), DIM),
            None if st.stopped().is_some() => (stopped_text(&st.stopped().unwrap_or_default()), ORANGE),
            None => (format!("{}時点(公式)。締切はネット決済の時刻", s.as_of), DIM),
        };
        t.draw(fb, 4.0, 136.0, &fit(t, &note, 12.0, right - 4.0), 12.0, c);
    } else if st.round.is_some() && st.error.is_none() && !st.loading {
        t.draw(fb, 6.0, 60.0, "この回は、mini totoとtotoGOALの販売がありません。", 13.0, DIM);
    } else {
        waiting(fb, t, st);
    }
    footer(fb, t, "F↑X↓ 選ぶ  Enter 開く  Tab WINNER  O おすすめ  R 再取得  P 設定  H 説明  N アプリについて  Q 終了");
}

/// 対象試合の日時の表。
fn draw_games(fb: &mut Fb, t: &Text, app: &App, st: &Store, top: i32, rows: usize) {
    let g = games(app, st);
    let from = app.game_sel.saturating_sub(rows / 2).min(g.len().saturating_sub(rows));
    for (k, (i, x)) in g.iter().enumerate().skip(from).take(rows).enumerate() {
        let y = top + k as i32 * 15;
        if i == app.game_sel {
            select(fb, y, 15);
        }
        let y = y as f32;
        let off = x.off;
        t.draw_right(fb, 17.0, y, &(i + 1).to_string(), 12.0, DIM);
        t.draw(fb, 21.0, y, &format!("{} {}", x.date, x.time), 12.0, DIM);
        let c = if off { DIM } else { FG };
        t.draw(fb, 97.0, y, &fit(t, &x.home, 12.0, 87.0), 12.0, c);
        t.draw(fb, 186.0, y, "-", 12.0, DIM);
        t.draw(fb, 193.0, y, &fit(t, &x.away, 12.0, 92.0), 12.0, c);
        if off {
            // 赤いカードと「中止」
            fb.rect(fb.w as i32 - 40, y as i32 + 2, 7, 10, RED);
            t.draw_right(fb, fb.w as f32 - 4.0, y, "中止", 13.0, RED);
        }
    }
}

fn draw_detail(fb: &mut Fb, t: &Text, app: &App, st: &Store) {
    let Some(s) = st.sales.get(app.sel) else {
        header(fb, t, app, "くじ");
        waiting(fb, t, st);
        footer(fb, t, "Esc戻る");
        return;
    };
    header(fb, t, app, &format!("{} 第{}回", s.name, s.round));
    let right = fb.w as f32 - 4.0;
    t.draw(fb, 4.0, 18.0, &format!("売上 {}  締切 {}", yen(s.sales), deadline_text(s)), 12.0, FG);
    t.draw_right(fb, right, 18.0, &left_text(left(s)), 12.0, HI);
    draw_toto(fb, t, app, st, s);
}

const VIEWS: [&str; 3] = ["予想(%)", "投票の割合(%)", "日時"];

/// くじの試合ごとの予想。勝敗のくじは [1, 0, 2]、得点くじはホームとアウェイの [0, 1, 2, 3 以上] を続けた 8 つ。
fn forecast(st: &Store, v: &page::Vote) -> Vec<f64> {
    if v.share.len() == 3 {
        return predict::blend(st.strength.outcome(&v.home, &v.away), &v.share).to_vec();
    }
    let g = st.strength.goals(&v.home, &v.away);
    let home = g.iter().map(|r| r.iter().sum());
    home.chain((0..4).map(|j| g.iter().map(|r| r[j]).sum())).collect()
}

fn draw_toto(fb: &mut Fb, t: &Text, app: &App, st: &Store, s: &Sale) {
    let hint = "Enter 買う組の候補  B 予想/投票/日時  Z←C→ くじ  Esc戻る";
    let right = fb.w as f32 - 4.0;
    let votes = st.votes.get(&s.name).filter(|_| app.view < 2);
    let Some(v) = votes else {
        t.draw(fb, 4.0, 33.0, if app.view < 2 { "投票状況を読めないため、日時だけを出します" } else { VIEWS[2] }, 12.0, DIM);
        draw_games(fb, t, app, st, 48, 7);
        footer(fb, t, hint);
        return;
    };
    let x = t.draw(fb, 4.0, 33.0, VIEWS[app.view], 12.0, HI);
    if app.view == 0 && st.stopped().is_some() {
        t.draw(fb, x + 3.0, 33.0, "更新停止中", 12.0, ORANGE);
    }
    let goal = s.name.contains("GOAL");
    let heads: &[(f32, &str)] = if goal { &[(178.0, "0点"), (224.0, "1点"), (270.0, "2点"), (right, "3点〜")] } else { &[(150.0, "1 勝ち"), (188.0, "0 他"), (230.0, "2 負け")] };
    for (x, h) in heads {
        t.draw_right(fb, *x, 33.0, h, 12.0, DIM);
    }
    // 1 行分の割合。いちばん高いものを目立たせる
    let cells = |fb: &mut Fb, y: f32, p: &[f64]| {
        let max = p.iter().cloned().fold(0.0, f64::max);
        for ((x, _), v) in heads.iter().zip(p) {
            let p = format!("{:.0}", v * 100.0);
            if *v == max {
                fb.rect((*x - t.width(&p, 13.0)) as i32 - 3, y as i32 + 1, t.width(&p, 13.0) as i32 + 6, 13, HI);
            }
            t.draw_right(fb, *x, y, &p, 13.0, if *v == max { BG } else { FG });
        }
    };
    // 試合の少ないチームは、強さがまだ分からないので「?」を付ける
    let name = |n: &str, games: u32| if games < predict::FEW { format!("{n}?") } else { n.to_string() };
    let rows = 7;
    let n = if goal { v.len() * 2 } else { v.len() };
    let from = app.game_sel.saturating_sub(rows / 2).min(n.saturating_sub(rows));
    for (k, i) in (from..n.min(from + rows)).enumerate() {
        let y = 48 + k as i32 * 15;
        if i == app.game_sel {
            select(fb, y, 15);
        }
        let y = y as f32;
        t.draw_right(fb, 17.0, y, &(i + 1).to_string(), 12.0, DIM);
        let g = &v[if goal { i / 2 } else { i }];
        let p = if app.view == 0 { forecast(st, g) } else { g.share.clone() };
        let known = st.strength.games(&g.home, &g.away);
        if goal {
            let (team, side) = if i % 2 == 0 { (name(&g.home, known.0), "ホーム") } else { (name(&g.away, known.1), "アウェイ") };
            t.draw(fb, 21.0, y, &fit(t, &team, 12.0, 72.0), 12.0, FG);
            t.draw(fb, 96.0, y, side, 11.0, DIM);
            cells(fb, y, &p[i % 2 * 4..i % 2 * 4 + 4]);
        } else {
            t.draw(fb, 21.0, y, &fit(t, &name(&g.home, known.0), 12.0, 92.0), 12.0, FG);
            t.draw(fb, 238.0, y, &fit(t, &name(&g.away, known.1), 12.0, 78.0), 12.0, FG);
            cells(fb, y, &p);
        }
    }
    footer(fb, t, hint);
}


/// 確率の高い組: (記号, 確率, 買われる割合の見込み)。割合は、当せん金の見込みを出す mini toto だけ。
fn picks(st: &Store, v: &[page::Vote], most: usize) -> Vec<(String, f64, Option<f64>)> {
    let goal = v.iter().all(|g| g.share.len() == 8);
    // 試合ごとの (記号, 予想の確率)
    let sets: Vec<Vec<(String, f64)>> = v
        .iter()
        .map(|g| {
            if goal {
                let q = st.strength.goals(&g.home, &g.away);
                (0..16).map(|k| (format!("{}{}", k / 4, k % 4), q[k / 4][k % 4])).collect()
            } else {
                predict::SYMBOLS.iter().map(|x| x.to_string()).zip(forecast(st, g)).collect()
            }
        })
        .collect();
    let mini = v.len() == 5 && !goal && v.iter().all(|g| g.share.iter().sum::<f64>() > 0.5);
    let shares: Vec<Vec<f64>> = v.iter().map(|g| g.share.clone()).collect();
    let bought = |c: &[String]| {
        let c: Option<Vec<usize>> = c.iter().map(|x| predict::SYMBOLS.iter().position(|s| s == x)).collect();
        c.filter(|_| mini).map(|c| predict::popularity(&shares, &c))
    };
    predict::best(&sets, most).into_iter().map(|(c, p)| (c.join(if goal { "-" } else { "" }), p, bought(&c))).collect()
}

/// 割安な組と、投票がまだ少ないか。確かめていないくじは None。
fn cheap_picks(st: &Store, s: &Sale, v: &[page::Vote], most: usize) -> Option<(Vec<cheap::Pick>, bool)> {
    let rule = cheap::Rule::of(&s.name)?;
    let (mut strength, mut votes) = (vec![], vec![]);
    for g in v {
        if g.share.len() == 8 {
            // 得点くじは、1 チームずつ
            strength.extend(forecast(st, g).chunks(4).map(<[f64]>::to_vec));
            votes.extend(g.share.chunks(4).map(<[f64]>::to_vec));
        } else {
            strength.push(st.strength.outcome(&g.home, &g.away).to_vec());
            votes.push(g.share.clone());
        }
    }
    let tickets = s.sales / 100.0;
    Some((cheap::picks(rule, &strength, &votes, tickets, most), rule.early(tickets)))
}

/// 組の表し方。得点くじは、試合ごとに「-」で区切る。
fn symbols(name: &str, choice: &[usize]) -> String {
    if name.contains("GOAL") {
        choice.chunks(2).map(|c| c.iter().map(|x| x.to_string()).collect::<String>()).collect::<Vec<_>>().join("-")
    } else {
        choice.iter().map(|c| predict::SYMBOLS[*c]).collect()
    }
}

fn draw_picks(fb: &mut Fb, t: &Text, app: &App, st: &Store) {
    let Some(s) = st.sales.get(app.sel) else {
        header(fb, t, app, "買う組の候補");
        waiting(fb, t, st);
        footer(fb, t, "Esc戻る");
        return;
    };
    let goal = s.name.contains("GOAL");
    let most = PICKS.load(Ordering::SeqCst) as usize;
    let cheap = st.votes.get(&s.name).and_then(|v| cheap_picks(st, s, v, most)).filter(|_| !app.likely);
    let kind = if cheap.is_some() { "割安" } else { "確率順" };
    let Some(v) = st.votes.get(&s.name) else {
        header(fb, t, app, &s.name);
        t.draw(fb, 6.0, 60.0, "投票状況を読めないため、出せません。Rで再取得を", 13.0, ORANGE);
        footer(fb, t, "Esc戻る");
        return;
    };
    let early = cheap.as_ref().is_some_and(|c| c.1);
    let list: Vec<(String, f64, Option<f64>)> = match &cheap {
        Some((c, _)) => c.iter().map(|p| (symbols(&s.name, &p.choice), p.chance, Some(p.prize))).collect(),
        None => picks(st, v, most).into_iter().map(|(c, p, q)| (c, p, q.map(|q| 50.0 / q))).collect(),
    };
    let pages = list.len().div_ceil(PAGE_PICKS).max(1);
    let page = app.pick_page.min(pages - 1);
    header(fb, t, app, &format!("{} {kind}{}組 {}/{pages}", s.name, list.len(), page + 1));
    // 5 組ずつ 2 列
    let prize = list.iter().any(|x| x.2.is_some());
    let cols: &[(f32, &str)] = if !prize { &[(136.0, "確率")] } else if goal { &[(117.0, "確率"), (157.0, "当せん金")] } else { &[(98.0, "確率"), (156.0, "当せん金")] };
    for c in 0..2 {
        for (x, h) in cols {
            t.draw_right(fb, c as f32 * 160.0 + x, 17.0, h, if goal { 10.0 } else { 12.0 }, DIM);
        }
    }
    for (i, (c, p, pay)) in list.iter().skip(page * PAGE_PICKS).take(PAGE_PICKS).enumerate() {
        let (x0, y) = ((i / 5) as f32 * 160.0, 32.0 + (i % 5) as f32 * 16.0);
        marks(fb, t, x0 + 4.0, y + 1.0, if goal && prize { 11.0 } else { 12.0 }, c, if page == 0 && i == 0 { HI } else { FG });
        t.draw_right(fb, x0 + cols[0].0, y, &if goal { format!("{:.2}%", p * 100.0) } else { format!("{:.1}%", p * 100.0) }, 13.0, FG);
        if let Some(pay) = pay {
            let pay = if goal { format!("{:.1}万", pay / 1e4) } else { format!("{}円", commas(*pay as u64)) };
            t.draw_right(fb, x0 + cols[1].0, y, &pay, 13.0, FG);
        }
    }
    if list.is_empty() {
        t.draw(fb, 6.0, 60.0, "投票がそろっていないか、割安な組がありません。", 13.0, DIM);
    }
    let off = s.games.iter().any(|g| g.off);
    let note = if off {
        ["公式に「中止」の表示がある試合が含まれています。".into(), "候補は当てになりません。公式で確かめてください。".into()]
    } else if early {
        ["投票がまだ少なく、候補は締切までに大きく変わります。".into(), "締切が近づいてから、もう一度見てください。".into()]
    } else {
        record(&s.name, cheap.is_some(), most)
    };
    for (i, l) in note.iter().enumerate() {
        t.draw(fb, 6.0, 118.0 + i as f32 * 16.0, l, 12.0, if early || off { ORANGE } else { FG });
    }
    footer(fb, t, if cheap::Rule::of(&s.name).is_some() { "T 組数  B 割安/確率順  F↑X↓ 頁  Z←C→ くじ" } else { "T 組数  F↑X↓ 頁  Z←C→ くじ  Esc戻る" });
}

/// 2020〜2026 年の回に当てはめた成績の説明。`most` は `PICK_CHOICES` のどれか。
fn record(name: &str, cheap: bool, most: usize) -> [String; 2] {
    let at = |v: [[u32; 3]; 3]| v[PICK_CHOICES.iter().position(|n| *n as usize == most).unwrap_or(0)];
    let yen = commas(most as u64 * 100);
    if name.contains("mini toto") && cheap {
        let [back, once, rest] = at([[75, 16, 59], [86, 9, 76], [82, 7, 74]]);
        [format!("{yen}円まで: 回収率{back}%、当たりは{once}回に1回ほど。"), format!("大当たり5回を除くと{rest}%。(2020〜26年)")]
    } else if name.contains("mini toto") {
        let [back, hit, ..] = at([[50, 19, 0], [50, 29, 0], [50, 36, 0]]);
        [format!("{yen}円: 回収率{back}%、的中{hit}%。(2020〜26年)"), "人気の組は当せん金が安く、戻りが少なめです。".into()]
    } else if name.contains("GOAL3") && cheap {
        let [back, once, rest] = at([[78, 8, 39], [116, 5, 65], [114, 4, 78]]);
        [format!("{yen}円まで: 回収率{back}%、払戻は{once}回に1回ほど。"), format!("大当たり5回を除くと{rest}%。幅が広く、目安です。")]
    } else if name.contains("GOAL3") {
        let [back, low, high] = at([[76, 44, 118], [66, 44, 92], [65, 45, 86]]);
        [format!("{yen}円: 回収率{back}%。(2020〜26年)"), format!("95%の幅は{low}〜{high}%と広く、当てにできません。")]
    } else {
        ["このくじは販売が少なく、成績を確かめていません。".into(), String::new()]
    }
}

/// 締切前の WINNER の試合と、選んでいるものの番号。
fn matches_on_sale<'a>(app: &App, st: &'a Store) -> (Vec<&'a winner::Match>, usize) {
    let now = now_secs();
    let v: Vec<_> = st.winner.iter().flat_map(|w| &w.1).filter(|m| m.left(now) > 0).collect();
    let i = v.iter().position(|m| app.match_key.as_ref() == Some(&match_key(m))).unwrap_or(0);
    (v, i)
}

fn match_key(m: &winner::Match) -> (String, String, String) {
    (m.deadline.0.clone(), m.home.clone(), m.away.clone())
}

/// どちらかのチームの試合が少なく、強さがまだ分からない。
fn unsure(st: &Store, m: &winner::Match) -> bool {
    let (h, a) = st.strength.games(&m.home, &m.away);
    h.min(a) < predict::FEW
}

fn choice_name(i: usize) -> String {
    match winner::SCORES[i] {
        Some((h, a)) => format!("{h}-{a}"),
        None if i == 17 => "3-3〜".into(),
        None => "4〜".into(),
    }
}

/// 1 行で見せるときの選択肢。「4〜」は、どちらが勝つかも書く。
fn choice_text(i: usize) -> String {
    format!("{}{}", ["", "ホーム", "アウェイ"][match i { 6 => 1, 13 => 2, _ => 0 }], choice_name(i))
}

/// 期待払戻率がいちばん高い選択肢。
fn best_choice(st: &Store, m: &winner::Match) -> Option<(usize, f64)> {
    let o = m.outlook(&st.strength);
    (0..o.len()).filter_map(|i| Some((i, o[i].1?))).max_by(|a, b| a.1.total_cmp(&b.1))
}

fn date_text(ymd: &str, sec: i64) -> String {
    format!("{}/{} {}:{:02}", ymd[4..6].trim_start_matches('0'), ymd[6..8].trim_start_matches('0'), sec / 3600, sec / 60 % 60)
}

/// WINNER の画面で、まだ見せる試合がないときの文。
fn no_match(fb: &mut Fb, t: &Text, st: &Store) {
    let (s, c) = match (&st.winner_error, &st.winner) {
        (Some(e), _) => (e.clone(), ORANGE),
        (None, None) => ("オッズを読み込んでいます…(10秒ほど)".into(), DIM),
        (None, Some(_)) => ("いま販売中のサッカーの試合はありません".into(), DIM),
    };
    t.draw(fb, 6.0, 60.0, &fit(t, &s, 13.0, fb.w as f32 - 12.0), 13.0, c);
}

fn draw_winner(fb: &mut Fb, t: &Text, app: &App, st: &Store) {
    header(fb, t, app, "WINNER");
    let hint = "F↑X↓ 選ぶ  Enter 開く  Tab mini・GOAL  O おすすめ  R 再取得  H 説明  Q 終了";
    let right = fb.w as f32 - 4.0;
    let (list, sel) = matches_on_sale(app, st);
    if list.is_empty() {
        no_match(fb, t, st);
        return footer(fb, t, hint);
    }
    t.draw(fb, 4.0, 17.0, "締切", 12.0, DIM);
    t.draw(fb, 84.0, 17.0, "試合", 12.0, DIM);
    t.draw_right(fb, right, 17.0, "いちばん割安", 12.0, DIM);
    let rows = 6;
    let from = sel.saturating_sub(rows / 2).min(list.len().saturating_sub(rows));
    for (k, m) in list[from..].iter().take(rows).enumerate() {
        let y = 32 + k as i32 * 17;
        if from + k == sel {
            select(fb, y, 17);
        }
        let y = y as f32;
        let (s, c) = match best_choice(st, m) {
            _ if unsure(st, m) => ("データ不足".into(), DIM),
            None => ("—".into(), DIM),
            Some((i, ev)) => (format!("{} {}", choice_text(i), percent(ev)), if ev >= winner::CHEAP { HI } else { FG }),
        };
        t.draw_right(fb, right, y, &s, 13.0, c);
        t.draw(fb, 4.0, y + 1.0, &date_text(&m.deadline.0, m.deadline.1), 12.0, FG);
        t.draw(fb, 84.0, y, &fit(t, &format!("{}-{}", m.home, m.away), 13.0, right - t.width(&s, 13.0) - 90.0), 13.0, FG);
    }
    let at = st.winner.as_ref().map_or("", |w| &w.0);
    let (note, c) = match &st.winner_error {
        Some(e) => (format!("{e}({at}の値)"), ORANGE),
        None => (format!("{at}時点(公式)。%は期待払戻率。100%未満は損"), DIM),
    };
    t.draw(fb, 4.0, 136.0, &fit(t, &note, 12.0, right - 4.0), 12.0, c);
    footer(fb, t, hint);
}

fn draw_match(fb: &mut Fb, t: &Text, app: &App, st: &Store) {
    let (list, sel) = matches_on_sale(app, st);
    let Some(m) = list.get(sel) else {
        header(fb, t, app, "WINNER");
        no_match(fb, t, st);
        return footer(fb, t, "Esc戻る");
    };
    header(fb, t, app, &fit(t, &format!("{}-{}", m.home, m.away), 14.0, 170.0));
    t.draw(fb, 4.0, 17.0, &format!("締切{} オッズ {}", date_text(&m.deadline.0, m.deadline.1), if app.chance { "確率" } else { "期待払戻率" }), 12.0, FG);
    t.draw_right(fb, fb.w as f32 - 4.0, 17.0, &left_text(m.left(now_secs())), 12.0, HI);
    let (o, unsure) = (m.outlook(&st.strength), unsure(st, m));
    let heads = [format!("{} 勝ち", m.home), "引き分け".into(), format!("{} 勝ち", m.away)];
    for (c, (head, range)) in heads.iter().zip([0..7, 14..18, 7..14]).enumerate() {
        let x = c as f32 * 107.0;
        t.draw(fb, x + 4.0, 32.0, &fit(t, head, 12.0, 98.0), 12.0, DIM);
        for (k, i) in range.enumerate() {
            let y = 46.0 + k as f32 * 15.0;
            let (p, ev) = o[i];
            let cheap = !unsure && ev.is_some_and(|e| e >= winner::CHEAP);
            if cheap {
                fb.rect(x as i32 + 2, y as i32 + 1, 102, 14, HI);
            }
            let ink = if cheap { BG } else { FG };
            t.draw(fb, x + 4.0, y, &choice_name(i), 13.0, ink);
            t.draw_right(fb, x + 68.0, y, &m.odds[i].map_or("—".into(), |v| if v < 100.0 { format!("{v:.1}") } else { format!("{v:.0}") }), 12.0, ink);
            let s = if app.chance { format!("{:.1}", p * 100.0) } else { ev.map_or("—".into(), percent) };
            t.draw_right(fb, x + 102.0, y, &s, 13.0, ink);
        }
    }
    // 引き分けの列は 4 つしかないので、下に説明を入れる
    let note: [&str; 3] = if unsure { ["過去の試合が", "少ないチーム。", "当てにならない"] } else { ["黄色=70%以上", "過去の回収率は", "約70%(損)"] };
    for (i, l) in note.iter().enumerate() {
        t.draw(fb, 111.0, 108.0 + i as f32 * 14.0, l, 11.0, if unsure { ORANGE } else { DIM });
    }
    footer(fb, t, "F↑X↓ 前/次の試合  B 期待払戻率/確率  R 再取得  Esc戻る");
}

const HELP: [&[&str]; 7] = [
    &[
        "Oで、くじと買い方のおすすめ順が見られます。",
        "順位は「控えめ」の高い順です。控えめは、",
        "回収率の95%の幅の下限です。",
        "「大当除く」は、払戻の大きい5回を除いた回収率。",
        "mini・GOALは2020〜26年、WINNERは2025〜26年。",
        "7位までは、控えめに見ても50%より上でした。",
        "近い順位の差は、誤差の範囲です。",
    ],
    &[
        "割安な組は、期待払戻率(確率×当せん金の見込み)が",
        "70%以上で、当せん金が高すぎない組です。",
        "当たりやすい順に出します。Tで10・20・30組。",
        "上限はmini totoが3万円、totoGOAL3が20万円。",
        "割合は締切まで動くので、締切の近くで見ます。",
        "Bで、確率の高い組に切り替わります。こちらは",
        "人気の組が多く、当たっても配当は低めです。",
    ],
    &[
        "期待払戻率は、100円あたり平均で戻る割合です。",
        "ふつうに買うと、約50%です。",
        "口数を増やしても、回収率は上がりません。",
        "当たる回数と費用が、同じ割合で増えるだけです。",
        "13試合のtotoとBIG系は、1等の確率が159万分の1",
        "より低く、現実的な口数では狙えないので、",
        "このアプリでは扱いません。",
    ],
    &[
        "mini totoの予想は、過去の得点から出した",
        "チームの強さと、いまの投票の割合を合わせます。",
        "totoGOALは強さだけです。けがや天気は見ません。",
        "割安な組は、どちらも投票の割合を合わせます。",
        "「?」は、過去の試合が10より少ないチームです。",
        "1はホームの90分勝ち、2は90分負け、0はその他。",
        "強さは、配信と新しい結果で自動で変わります。",
    ],
    &[
        "WINNERは、1試合の得点を当てるくじです。",
        "期待払戻率=予想の確率×公式のオッズ。",
        "70%以上は黄色。2025〜26年の937試合では、",
        "黄色だけの回収率は70%(95%の幅60〜81%)、",
        "全部買うと46%でした。どちらも損をします。",
        "オッズは締切まで動きます。得点は90分間の",
        "もの。「4〜」は、勝った側が4点以上です。",
    ],
    &[
        "締切の2時間前に知らせます。WINNERは、黄色の",
        "選択肢がある試合だけをまとめて知らせます。",
        "設定(P)で、アプリを閉じている間も知らせます。",
        "Telegram・LINE・Webhook にも送れます。",
        "締切はネット決済の時刻です。コンビニや売り場は",
        "もっと早く締め切ります。公式で確かめてください。",
    ],
    &[
        "このアプリに購入の機能はありません。",
        "19歳未満の人は、購入も譲り受けもできません。",
        "100%を超えると確かめられた買い方はありません。",
        "なくなっても困らない金額までにしてください。",
        "のめり込みが心配なときは、公的な相談窓口へ。",
        "このアプリは公式のものではありません。",
    ],
];

const ABOUT: [&[&str]; 2] = [
    &["選択式のサッカーくじの予想と、割安な買い方", "販売情報・投票の割合・オッズは、この端末が", "公式サイトから読みます。", "チームの強さは、計算した値の配信を受け取ります。", "MITライセンス  github.com/lafine1211"],
    &[
        "予想は2019年までの試合で決め、2020年からの",
        "5,049試合で確かめました(締切時の投票の割合)。",
        "いちばん確率の高い結果の的中 48.0%",
        "mini totoの10組: 割安な組は回収率75%、",
        "確率の高い組は50%(人気で配当が低め)。",
        "100%を超えると確かめた買い方はありません。",
    ],
];

fn draw_text_page(fb: &mut Fb, t: &Text, app: &App, title: &str, pages: &[&[&str]]) {
    let p = app.page.min(pages.len() - 1);
    header(fb, t, app, &format!("{title} {}/{}", p + 1, pages.len()));
    let mut y = 20.0;
    if app.screen == Screen::About && p == 0 {
        t.draw(fb, 6.0, y, &format!("TotoMania Ver. {}", env!("CARGO_PKG_VERSION")), 19.0, HI);
        y += 30.0;
    }
    for l in pages[p] {
        t.draw(fb, 6.0, y, l, 13.0, FG);
        y += 18.0;
    }
    footer(fb, t, "Z←C→ ページ  Esc戻る");
}

fn draw_rank(fb: &mut Fb, t: &Text, app: &App) {
    header(fb, t, app, "おすすめ(過去の成績順)");
    const ROWS: usize = 6;
    const COLS: [f32; 4] = [186.0, 230.0, 276.0, 316.0];
    for (x, h) in COLS.iter().zip(["控えめ", "回収率", "大当除く", "払戻"]) {
        t.draw_right(fb, *x, 17.0, h, 11.0, DIM);
    }
    let sel = app.rank_sel.min(RANKS.len() - 1);
    let from = sel.saturating_sub(ROWS / 2).min(RANKS.len() - ROWS);
    for (i, k) in RANKS.iter().enumerate().skip(from).take(ROWS) {
        let y = 31 + (i - from) as i32 * 15;
        if i == sel {
            select(fb, y, 15);
        }
        let (y, c) = (y as f32, if k.good() { FG } else { DIM });
        t.draw_right(fb, 17.0, y, &(i + 1).to_string(), 12.0, if k.good() { HI } else { DIM });
        t.draw(fb, 21.0, y, &k.label(), 12.0, c);
        for (x, v) in COLS.iter().zip([k.low, k.back, k.rest, k.paid]) {
            t.draw_right(fb, *x, y, &format!("{v:.0}%"), 12.0, c);
        }
    }
    for (i, l) in RANKS[sel].notes().iter().enumerate() {
        t.draw(fb, 6.0, 122.0 + i as f32 * 15.0, l, 12.0, FG);
    }
    footer(fb, t, "F↑X↓ 選ぶ  Enter 候補を見る  Esc戻る");
}

fn draw_settings(fb: &mut Fb, t: &Text, app: &App) {
    header(fb, t, app, "設定");
    let yes = |b: bool| if b { "する".to_string() } else { "しない".to_string() };
    let sleep = SLEEP_SECS.load(Ordering::SeqCst);
    let n = app.ncfg.channels().len();
    let rows = [
        ("締切の2時間前に知らせる", ["しない", "mini・GOALだけ", "WINNERも"][REMIND.load(Ordering::SeqCst).min(REMIND_ALL) as usize].into()),
        ("アプリを閉じている間も知らせる", yes(BACKGROUND.load(Ordering::SeqCst))),
        ("通信が続けて失敗したらWi-Fiをつなぎ直す", yes(wifi::ENABLED.load(Ordering::SeqCst))),
        ("画面を暗くするまで", if sleep == 0 { "しない".into() } else { format!("{sleep}秒") }),
        ("通知の送り先(Telegram・LINE・Webhook)", if n == 0 { "なし".into() } else { format!("{n}件") }),
    ];
    for (i, (name, val)) in rows.iter().enumerate() {
        let y = 17 + i as i32 * 15;
        if i == app.settings_sel {
            select(fb, y, 15);
        }
        t.draw(fb, 4.0, y as f32, name, 13.0, FG);
        t.draw_right(fb, fb.w as f32 - 4.0, y as f32, val, 13.0, HI);
    }
    let lines: [&str; 4] = match app.settings_sel {
        0 => ["締切が近づくと投票がそろい、割安な組を選びやすく", "なります。mini totoとtotoGOALは、回ごとに1度。", "WINNERは、割安な選択肢がある試合だけを、", "まとめて知らせます。"],
        1 => ["締切の2時間前と、6時間ごとに公式サイトを読みます。", "お知らせは音と、通知の送り先に出します。", "画面には、次に開いたときに出ます。", "電池と通信を少し使います。電源が切れると動きません。"],
        2 => ["通信の失敗が3回続いたら、Wi-Fiを切って", "つなぎ直します(10分に1回まで)。", "その間は、ほかのアプリの通信も途切れます。", ""],
        3 => ["Z←C→ で選びます。暗い間もお知らせは鳴ります。", "長くすると、電池の減りが早くなります。", "", ""],
        _ => ["お知らせを、スマートフォンなどにも送ります。", "Enterで、送り先を入れる画面を開きます。", "届かなかった通知は、間隔をあけて再送します", "(24時間まで)。"],
    };
    for (i, l) in lines.iter().enumerate() {
        t.draw(fb, 6.0, 94.0 + i as f32 * 14.5, l, 12.0, FG);
    }
    footer(fb, t, "F↑X↓ 選ぶ  Enter Z←C→ 切替  Esc戻る");
}

/// 通知の送り先の画面の項目: (名前, 送り先)。最後は、試験の送信。
const NOTIFY_ROWS: [(&str, &str); 6] = [
    ("Telegram のトークン", "telegram"),
    ("Telegram の chat id", "telegram"),
    ("LINE のトークン", "line"),
    ("LINE の user id", "line"),
    ("Webhook の URL", "webhook"),
    ("試験の通知を送る", ""),
];

fn notify_field(c: &mut notify::Config, i: usize) -> &mut String {
    match i {
        0 => &mut c.telegram_token,
        1 => &mut c.telegram_chat_id,
        2 => &mut c.line_token,
        3 => &mut c.line_user_id,
        _ => &mut c.webhook_url,
    }
}

fn draw_notify(fb: &mut Fb, t: &Text, app: &App) {
    header(fb, t, app, "通知の送り先");
    let mut cfg = app.ncfg.clone();
    for (i, (name, _)) in NOTIFY_ROWS.iter().enumerate() {
        let y = 18 + i as i32 * 15;
        if i == app.notify_sel {
            select(fb, y, 15);
        }
        let v = match i {
            0..=3 => notify::masked(notify_field(&mut cfg, i)),
            4 => notify::url_host(&cfg.webhook_url),
            _ => "Enter".into(),
        };
        t.draw(fb, 4.0, y as f32, name, 13.0, FG);
        t.draw_right(fb, fb.w as f32 - 4.0, y as f32, &v, 13.0, HI);
    }
    if let Some(ti) = &app.text_in {
        let y = fb.h as i32 - 42;
        fb.rect(0, y, fb.w as i32, 42, BG);
        fb.rect(0, y, fb.w as i32, 1, DIM);
        let y = y as f32 + 1.0;
        let caps = if ti.caps { "A" } else { "a" };
        t.draw(fb, 4.0, y, &format!("{} [{caps}] 記号[{}] {}字", NOTIFY_ROWS[ti.field].0, SYMBOLS[ti.sym], ti.text.chars().count()), 11.0, HI);
        // 長いときは、いま打っている末尾を見せる
        let mut c: Vec<char> = ti.text.chars().collect();
        while c.len() > 1 && t.width(&c.iter().collect::<String>(), 13.0) > fb.w as f32 - 18.0 {
            c.remove(0);
        }
        t.draw(fb, 4.0, y + 13.0, &format!("{}_", c.iter().collect::<String>()), 13.0, FG);
        t.draw(fb, 2.0, fb.h as f32 - 13.0, "Tab 大文字 ↑↓ 記号 Space 記号を入れる Enter 決める Esc やめる", 10.0, FOOT);
        return;
    }
    let on: Vec<&str> = app.ncfg.channels().iter().map(|c| notify::label(c.name())).collect();
    let used = if on.is_empty() { "トークンと宛先の両方を入れると、送るようになります".into() } else { format!("使う送り先: {}", on.join("・")) };
    t.draw(fb, 6.0, 112.0, &used, 12.0, FG);
    let name = NOTIFY_ROWS[app.notify_sel].1;
    let last = match &app.notifier {
        Some(n) if !name.is_empty() => format!("{}: {}", notify::label(name), n.last_line(name)),
        _ => "使う送り先すべてへ、試験の通知を送ります。".into(),
    };
    t.draw(fb, 6.0, 128.0, &fit(t, &last, 12.0, fb.w as f32 - 12.0), 12.0, DIM);
    footer(fb, t, "F↑X↓ 選ぶ  Enter 入力・送信  Esc戻る");
}

fn draw(fb: &mut Fb, t: &Text, app: &App, st: &Store) {
    pitch(fb);
    match app.screen {
        Screen::List => draw_list(fb, t, app, st),
        Screen::Detail => draw_detail(fb, t, app, st),
        Screen::Picks => draw_picks(fb, t, app, st),
        Screen::Winner => draw_winner(fb, t, app, st),
        Screen::Match => draw_match(fb, t, app, st),
        Screen::Rank => draw_rank(fb, t, app),
        Screen::Help => draw_text_page(fb, t, app, "説明", &HELP),
        Screen::About => draw_text_page(fb, t, app, "アプリについて", &ABOUT),
        Screen::Settings => draw_settings(fb, t, app),
        Screen::Notify => draw_notify(fb, t, app),
    }
    if let Some((msg, at)) = &app.banner {
        if app.banner_hold || at.elapsed() < Duration::from_secs(10) {
            let y = fb.h as i32 - 24;
            fb.rect(0, y, fb.w as i32, 24, HI);
            t.draw(fb, 4.0, y as f32 + 3.0, &fit(t, msg, 14.0, fb.w as f32 - 8.0), 14.0, BG);
        }
    }
}

// ---------- お知らせ ----------

pub struct Alert {
    pub keys: Vec<String>,
    pub title: String,
    pub body: String,
    /// 締切(1970 年からの秒)。これを過ぎたら、もう出さない。
    pub until: i64,
}

/// 送り先に出す題名。
pub fn alert_title(a: &Alert) -> String {
    format!("【TotoMania】{}", a.title)
}

/// いま出すお知らせ。締切の 2 時間前から 1 度だけ出し、出したことのあるものは除く。
/// 目印は締切の日時で始める(古いものから順に消せるように)。
pub fn alerts(st: &Store, seen: &BTreeSet<String>, level: u32, now: i64) -> Vec<Alert> {
    let mut out = vec![];
    if level == 0 {
        return out;
    }
    let near = |left: i64, ahead: i64| left > 0 && left <= ahead;
    let open: Vec<&Sale> = st.sales.iter().filter(|s| near(store::deadline(s) - now, REMIND_AHEAD)).collect();
    if let Some(first) = open.first() {
        let key = format!("{}-{:05}-{}", first.deadline.0, first.deadline.1, first.round);
        if !seen.contains(&key) {
            let mut body = vec![];
            for s in &open {
                if s.games.iter().any(|g| g.off) {
                    body.push(format!("{}: 公式に「中止」の表示がある試合があります。", s.name));
                    continue;
                }
                let Some((picks, _)) = st.votes.get(&s.name).and_then(|v| cheap_picks(st, s, v, 3)) else { continue };
                let top: Vec<String> = picks.iter().map(|p| symbols(&s.name, &p.choice)).collect();
                if !top.is_empty() {
                    body.push(format!("{}: 割安な組 {} ほか", s.name, top.join("、")));
                }
            }
            body.push(format!("締切 {}(ネット決済)。候補は締切まで変わります。平均では損をするくじです。", deadline_text(first)));
            out.push(Alert { keys: vec![key], title: format!("mini toto・GOALの割安な組。締切{}", clock(first.deadline.1)), body: body.join("\n"), until: store::deadline(first) });
        }
    }
    if level >= REMIND_ALL {
        let key = |m: &winner::Match| format!("{}-{:05}-{}-{}", m.deadline.0, m.deadline.1, m.home, m.away);
        // 近い時刻の試合は、1 つにまとめる
        let list: Vec<(&winner::Match, usize, f64)> = st
            .winner
            .iter()
            .flat_map(|w| &w.1)
            .filter(|m| near(m.left(now), REMIND_AHEAD + 3600) && !unsure(st, m) && !seen.contains(&key(m)))
            .filter_map(|m| best_choice(st, m).filter(|b| b.1 >= winner::CHEAP).map(|(i, ev)| (m, i, ev)))
            .collect();
        if list.iter().any(|x| near(x.0.left(now), REMIND_AHEAD)) {
            let first = list.iter().map(|x| x.0).min_by_key(|m| m.left(now)).expect("空ではない");
            let more = if list.len() > 1 { format!("ほか{}試合", list.len() - 1) } else { String::new() };
            let mut body: Vec<String> = list.iter().map(|(m, i, ev)| format!("{}-{}: {} 期待払戻率{} 締切{}", m.home, m.away, choice_text(*i), percent(*ev), clock(m.deadline.1))).collect();
            body.push("オッズは締切まで動きます。平均では損をするくじです。".into());
            out.push(Alert {
                keys: list.iter().map(|x| key(x.0)).collect(),
                title: format!("WINNER割安 {}-{}{more} 締切{}", first.home, first.away, clock(first.deadline.1)),
                body: body.join("\n"),
                until: now + list.iter().map(|x| x.0.left(now)).max().unwrap_or(0),
            });
        }
    }
    out
}

/// お知らせを、画面・音・送り先に出す。出したら true。
fn check_alerts(app: &mut App, st: &Store) -> bool {
    let list = alerts(st, &app.alerted, remind(), now_secs());
    if list.is_empty() {
        return false;
    }
    for a in list {
        if let Some(n) = app.notifier.as_ref() {
            n.send(&alert_title(&a), &a.body);
        }
        app.say(a.title);
        app.alerted.extend(a.keys);
    }
    while app.alerted.len() > 200 {
        app.alerted.pop_first();
    }
    store::save_alerted(&app.alerted);
    if let Some(v) = volume() {
        play(3, v);
    }
    true
}

// ---------- キー操作 ----------

fn key_char(k: u16) -> Option<char> {
    let row = |s: &str, from: u16| s.chars().nth((k - from) as usize);
    match k {
        2..=12 => row("1234567890-", 2),
        16..=25 => row("qwertyuiop", 16),
        30..=38 => row("asdfghjkl", 30),
        44..=50 => row("zxcvbnm", 44),
        51..=53 => row(",./", 51),
        _ => None,
    }
}

fn text_key(app: &mut App, k: u16) {
    let Some(ti) = app.text_in.as_mut() else { return };
    let add = |ti: &mut TextIn, c: char| {
        if ti.text.chars().count() < TEXT_IN_MAX {
            ti.text.push(if ti.caps { c.to_ascii_uppercase() } else { c });
        }
    };
    match k {
        KEY_ESC => app.text_in = None,
        KEY_BACKSPACE => {
            ti.text.pop();
        }
        KEY_TAB => ti.caps = !ti.caps,
        KEY_UP => ti.sym = (ti.sym + SYMBOLS.len() - 1) % SYMBOLS.len(),
        KEY_DOWN => ti.sym = (ti.sym + 1) % SYMBOLS.len(),
        KEY_SPACE => add(ti, SYMBOLS[ti.sym]),
        KEY_ENTER => {
            let (field, text) = (ti.field, ti.text.trim().to_string());
            app.text_in = None;
            *notify_field(&mut app.ncfg, field) = text;
            match app.ncfg.save() {
                Ok(()) => app.say("通知の設定を保存しました"),
                Err(e) => app.say(format!("通知の設定を保存できません: {e}")),
            }
            if let Some(n) = app.notifier.as_ref() {
                n.set_config(&app.ncfg);
            }
        }
        _ => {
            if let Some(c) = key_char(k) {
                add(ti, c);
            }
        }
    }
}

fn open_over(app: &mut App, to: Screen) {
    if !matches!(app.screen, Screen::Rank | Screen::Help | Screen::Settings | Screen::Notify | Screen::About) {
        app.back = app.screen;
    }
    app.page = 0;
    app.screen = to;
}

/// 選んだ買い方の画面を開く。
fn open_rank(app: &mut App, st: &Store) {
    let k = &RANKS[app.rank_sel.min(RANKS.len() - 1)];
    let (n, likely) = match k.way {
        Way::Cheap(n) => (n, false),
        Way::Likely(n) => (n, true),
        _ => {
            app.screen = Screen::Winner;
            return;
        }
    };
    let Some(i) = st.sales.iter().position(|s| s.name.contains(k.kind)) else {
        app.say(format!("いまは{}の販売がありません", k.kind));
        return;
    };
    if PICKS.swap(n, Ordering::SeqCst) != n {
        app.save_at = Some(Instant::now() + Duration::from_secs(3));
    }
    (app.sel, app.game_sel, app.pick_page, app.likely, app.screen) = (i, 0, 0, likely, Screen::Picks);
}

fn change_setting(app: &mut App, k: u16) {
    match app.settings_sel {
        0 => {
            let step = if matches!(k, KEY_LEFT | KEY_Z) { REMIND_ALL } else { 1 };
            REMIND.store((remind() + step) % (REMIND_ALL + 1), Ordering::SeqCst);
        }
        1 => {
            let on = !BACKGROUND.load(Ordering::SeqCst);
            if background::set(on) {
                BACKGROUND.store(on, Ordering::SeqCst);
                app.say(if on { "閉じている間も、締切の前に知らせます" } else { "閉じている間のお知らせをやめました" });
            } else {
                app.say("変えられません。端末を再起動して、もう一度試してください");
            }
            return;
        }
        2 => {
            wifi::ENABLED.fetch_xor(true, Ordering::SeqCst);
        }
        3 => {
            let dir = if matches!(k, KEY_LEFT | KEY_Z) { -1 } else { 1 };
            SLEEP_SECS.store(next_sleep(SLEEP_SECS.load(Ordering::SeqCst), dir), Ordering::SeqCst);
        }
        _ => {
            app.notify_sel = 0;
            app.screen = Screen::Notify;
            return;
        }
    }
    keep(app);
}

/// 続けて変えることが多いので、最後に変えてから 3 秒後か、アプリを閉じるときに、まとめて保存する。
fn keep(app: &mut App) {
    app.save_at = Some(Instant::now() + Duration::from_secs(3));
}

fn save_changes(app: &mut App) {
    app.save_at = None;
    if let Err(e) = save_settings() {
        app.say(format!("設定を保存できません: {e}"));
    }
}

fn handle(app: &mut App, st: &mut Store, k: u16, again: &AtomicBool) {
    if app.text_in.is_some() {
        return text_key(app, k);
    }
    // 上下左右の役のキーをまとめる
    let k = match k {
        KEY_F => KEY_UP,
        KEY_X => KEY_DOWN,
        KEY_Z => KEY_LEFT,
        KEY_C => KEY_RIGHT,
        KEY_BACKSPACE => KEY_ESC,
        k => k,
    };
    let step = |v: usize, n: usize| match k {
        KEY_UP => v.saturating_sub(1),
        _ => (v + 1).min(n.saturating_sub(1)),
    };
    let turn = |v: usize, n: usize| if n == 0 { 0 } else { (v + if k == KEY_LEFT { n - 1 } else { 1 }) % n };
    match (app.screen, k) {
        (_, KEY_Q) => STOP.store(true, Ordering::SeqCst),
        (_, KEY_M) => {
            MUTED.fetch_xor(true, Ordering::SeqCst);
            keep(app);
        }
        (_, KEY_V) => {
            VOLUME.store((VOLUME.load(Ordering::SeqCst) + 1) % VOLUMES.len() as u32, Ordering::SeqCst);
            if let Some(v) = volume() {
                play(SOUND_CHECK, v);
            }
            keep(app);
        }
        (_, KEY_R) => {
            again.store(true, Ordering::SeqCst);
        }
        (Screen::Help, KEY_H) | (Screen::Settings, KEY_P) | (Screen::About, KEY_N) | (Screen::Rank, KEY_O) => app.screen = app.back,
        (Screen::Rank | Screen::Help | Screen::Settings | Screen::About, KEY_ESC) => app.screen = app.back,
        (Screen::Notify, KEY_ESC) => app.screen = Screen::Settings,
        (_, KEY_H) => open_over(app, Screen::Help),
        (_, KEY_P) => open_over(app, Screen::Settings),
        (_, KEY_N) => open_over(app, Screen::About),
        (_, KEY_O) => open_over(app, Screen::Rank),
        (Screen::Rank, KEY_UP | KEY_DOWN) => app.rank_sel = step(app.rank_sel, RANKS.len()),
        (Screen::Rank, KEY_ENTER) => open_rank(app, st),
        (Screen::Help | Screen::About, KEY_LEFT) => app.page = app.page.saturating_sub(1),
        (Screen::Help, KEY_RIGHT) => app.page = (app.page + 1).min(HELP.len() - 1),
        (Screen::About, KEY_RIGHT) => app.page = (app.page + 1).min(ABOUT.len() - 1),
        (Screen::Settings, KEY_UP | KEY_DOWN) => app.settings_sel = step(app.settings_sel, 5),
        (Screen::Settings, KEY_ENTER | KEY_LEFT | KEY_RIGHT) => change_setting(app, k),
        (Screen::Notify, KEY_UP | KEY_DOWN) => app.notify_sel = step(app.notify_sel, NOTIFY_ROWS.len()),
        (Screen::Notify, KEY_ENTER | KEY_RIGHT) => {
            if app.notify_sel < NOTIFY_ROWS.len() - 1 {
                let text = notify_field(&mut app.ncfg, app.notify_sel).clone();
                app.text_in = Some(TextIn { field: app.notify_sel, text, caps: false, sym: 0 });
            } else if app.notifier.as_ref().is_some_and(|n| n.has_channels()) {
                if let Some(n) = &app.notifier {
                    n.test();
                }
                app.say("試験の通知を送りました。結果は各行の下に出ます");
            } else {
                app.say("先に、トークンと宛先の両方を入れてください");
            }
        }
        (Screen::List | Screen::Winner, KEY_TAB) => {
            app.screen = if app.screen == Screen::List { Screen::Winner } else { Screen::List };
            app.sel = 0;
        }
        (Screen::Winner | Screen::Match, KEY_UP | KEY_DOWN) => {
            let (v, i) = matches_on_sale(app, st);
            app.match_key = v.get(step(i, v.len())).map(|m| match_key(m));
        }
        (Screen::Winner, KEY_ENTER) => {
            let (v, i) = matches_on_sale(app, st);
            if let Some(m) = v.get(i) {
                app.match_key = Some(match_key(m));
                app.screen = Screen::Match;
            }
        }
        (Screen::Match, KEY_ESC | KEY_ENTER) => app.screen = Screen::Winner,
        (Screen::Match, KEY_B) => app.chance = !app.chance,
        (Screen::List, KEY_UP | KEY_DOWN) => app.sel = step(app.sel, st.sales.len()),
        (Screen::List, KEY_ENTER) => {
            app.game_sel = 0;
            app.screen = Screen::Detail;
        }
        (Screen::List | Screen::Winner, KEY_ESC) => STOP.store(true, Ordering::SeqCst),
        (Screen::Detail, KEY_ESC) => app.screen = Screen::List,
        (Screen::Picks, KEY_B) => (app.likely, app.pick_page) = (!app.likely, 0),
        (Screen::Picks, KEY_T) => {
            let i = PICK_CHOICES.iter().position(|n| *n == PICKS.load(Ordering::SeqCst)).unwrap_or(0);
            PICKS.store(PICK_CHOICES[(i + 1) % PICK_CHOICES.len()], Ordering::SeqCst);
            app.pick_page = 0;
            app.save_at = Some(Instant::now() + Duration::from_secs(3));
        }
        (Screen::Picks, KEY_UP | KEY_DOWN) => {
            // 割安な組は、選んだ数より少ないことがある
            let n = st.sales.get(app.sel).and_then(|s| Some((s, st.votes.get(&s.name)?))).map_or(0, |(s, v)| {
                let most = PICKS.load(Ordering::SeqCst) as usize;
                cheap_picks(st, s, v, most).filter(|_| !app.likely).map_or(most, |c| c.0.len())
            });
            app.pick_page = step(app.pick_page, n.div_ceil(PAGE_PICKS).max(1));
        }
        (Screen::Picks, KEY_ESC | KEY_ENTER) => app.screen = Screen::Detail,
        (Screen::Detail, KEY_ENTER) => (app.screen, app.pick_page) = (Screen::Picks, 0),
        (Screen::Detail, KEY_B) => app.view = (app.view + 1) % VIEWS.len(),
        (Screen::Detail | Screen::Picks, KEY_LEFT | KEY_RIGHT) => {
            app.sel = turn(app.sel, st.sales.len());
            (app.game_sel, app.pick_page) = (0, 0);
        }
        (Screen::Detail, KEY_UP | KEY_DOWN) => app.game_sel = step(app.game_sel, row_count(app, st)),
        _ => {}
    }
}

fn main() {
    load_settings();
    match std::env::args().nth(1).as_deref() {
        Some("--check") => std::process::exit(background::run()),
        Some("--version") => return println!("totomania {}", env!("CARGO_PKG_VERSION")),
        _ => {}
    }
    let _lock = background::take_over();
    BACKGROUND.store(background::enabled(), Ordering::SeqCst);
    unsafe {
        let h = on_signal as extern "C" fn(libc::c_int) as libc::sighandler_t;
        libc::signal(libc::SIGTERM, h);
        libc::signal(libc::SIGINT, h);
        libc::signal(libc::SIGHUP, h);
    }
    let mut fb = Fb::open().unwrap_or_else(|e| {
        eprintln!("totomania: /dev/fb0: {e}");
        std::process::exit(1);
    });
    let Some(text) = Text::load() else {
        eprintln!("totomania: font not found: {FONT_PATH}");
        std::process::exit(1);
    };
    let mut keys = Keys::open();
    let store = Arc::new(Mutex::new(store::load()));
    let again = Arc::new(AtomicBool::new(false));
    {
        let (s, a) = (store.clone(), again.clone());
        std::thread::spawn(move || store::loader(s, a));
    }
    let mut app = App { ncfg: notify::Config::load(), notifier: Some(notify::Notifier::start()), alerted: store::load_alerted(), status: read_status(), ..App::new() };
    let mut missed = background::take_missed(now_secs());
    if let Some(m) = missed.pop() {
        let more = if missed.is_empty() { String::new() } else { format!("(ほか{}件)", missed.len()) };
        app.say(format!("{}{more}", m.title));
        app.banner_hold = true;
    }
    let mut backlight = Backlight::new();
    let mut asleep = false;
    let mut last_input = Instant::now();
    let mut status_at = Instant::now();
    let mut last_draw: Option<Instant> = None;
    while !STOP.load(Ordering::SeqCst) {
        let mut pressed = keys.poll();
        let mut dirty = !pressed.is_empty();
        if dirty {
            last_input = Instant::now();
            if asleep {
                // 画面を点けるだけにして、押したキーは使わない
                asleep = false;
                backlight.on();
                pressed.clear();
            } else {
                app.banner_hold = false;
            }
        }
        let mut st = lock(&store);
        for k in pressed {
            handle(&mut app, &mut st, k, &again);
        }
        app.sel = app.sel.min(st.sales.len().saturating_sub(1));
        app.game_sel = app.game_sel.min(row_count(&app, &st).saturating_sub(1));
        st.winner_open = !asleep && matches!(app.screen, Screen::Winner | Screen::Match);
        if check_alerts(&mut app, &st) {
            last_input = Instant::now();
            app.banner_hold |= asleep;
            asleep = false;
            backlight.on();
            dirty = true;
        }
        if app.save_at.is_some_and(|t| Instant::now() >= t) {
            save_changes(&mut app);
        }
        if status_at.elapsed() >= Duration::from_secs(10) {
            app.status = read_status();
            status_at = Instant::now();
        }
        let sleep = SLEEP_SECS.load(Ordering::SeqCst) as u64;
        if !asleep && sleep > 0 && last_input.elapsed() >= Duration::from_secs(sleep) {
            asleep = true;
            backlight.off();
        }
        let every = Duration::from_millis(if FOOT_SCROLL.load(Ordering::Relaxed) { 100 } else { 500 });
        if !asleep && (dirty || last_draw.is_none_or(|t| t.elapsed() >= every)) {
            draw(&mut fb, &text, &app, &st);
            drop(st);
            fb.flush();
            last_draw = Some(Instant::now());
        } else {
            drop(st);
        }
        std::thread::sleep(Duration::from_millis(40));
    }
    if app.save_at.is_some() {
        save_changes(&mut app);
    }
    // ランチャーの画面が戻るまで数秒かかるので、終了していることを出しておく
    backlight.on();
    fb.clear(BG);
    let msg = "終了しています…";
    let (x, y) = ((fb.w as f32 - text.width(msg, 16.0)) / 2.0, fb.h as f32 / 2.0 - 10.0);
    text.draw(&mut fb, x, y, msg, 16.0, DIM);
    fb.flush();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::tests::sample;

    fn press(app: &mut App, st: &mut Store, keys: &[u16]) {
        for k in keys {
            handle(app, st, *k, &AtomicBool::new(false));
        }
    }

    #[test]
    fn dates_and_amounts() {
        assert_eq!(jst_secs("19700102"), 86400 - 32400);
        assert_eq!(deadline_text(&sample().sales[0]), "5/10(土) 19:00");
        assert_eq!((yen(12_490_000.0), yen(5_501_079.0), yen(900.0)), ("1,249万".into(), "550万".into(), "900円".into()));
        assert_eq!((percent(0.9999), percent(1.0), commas(1234567)), ("99%".into(), "100%".into(), "1,234,567".into()));
        assert_eq!((left_text(-5), left_text(61), left_text(7260), left_text(260000)), ("販売終了".into(), "あと2分".into(), "あと2時間1分".into(), "あと3日".into()));
    }

    #[test]
    fn typed_text_keeps_spaces_and_enter_ends_it() {
        let mut app = App::new();
        app.text_in = Some(TextIn { field: 0, text: String::new(), caps: false, sym: 0 });
        for k in [KEY_B, KEY_SPACE, KEY_C, KEY_BACKSPACE, KEY_T] {
            text_key(&mut app, k);
        }
        assert_eq!(app.text_in.as_ref().map(|t| t.text.clone()), Some(format!("b{}t", SYMBOLS[0])));
        text_key(&mut app, KEY_ESC);
        assert!(app.text_in.is_none());
    }

    #[test]
    fn a_reminder_comes_once_two_hours_before_the_deadline() {
        let st = sample();
        let end = store::deadline(&st.sales[0]);
        let mut seen = BTreeSet::new();
        assert!(alerts(&st, &seen, 2, end - 7201).is_empty());
        assert!(alerts(&st, &seen, 0, end - 3600).is_empty(), "設定が「しない」");
        let a = alerts(&st, &seen, 1, end - 7200);
        assert_eq!((a.len(), a[0].title.as_str(), a[0].until), (1, "mini toto・GOALの割安な組。締切19:00", end));
        assert!(a[0].body.contains("mini toto-A組: 割安な組 ") && a[0].body.contains("totoGOAL3: 割安な組 "), "{}", a[0].body);
        seen.extend(a[0].keys.clone());
        assert!(alerts(&st, &seen, 2, end - 60).is_empty());
        assert!(alerts(&st, &BTreeSet::new(), 2, end).is_empty(), "締切のあとは知らせない");
        let blind = Store { votes: Default::default(), ..sample() };
        assert_eq!(alerts(&blind, &BTreeSet::new(), 1, end - 60).len(), 1, "投票を読めなくても、締切は知らせる");
    }

    #[test]
    fn winner_matches_with_a_cheap_choice_are_announced_together() {
        let mut st = Store { sales: vec![], ..sample() };
        let mut v: Vec<_> = [("広島", "柏"), ("鹿島", "甲府"), ("名古屋", "浦和"), ("札幌", "新チーム"), ("町田", "神戸")].map(|(h, a)| winner::tests::sample(h, a)).into();
        for (m, sec) in v.iter_mut().zip([50400, 52200, 50400, 50400, 72000]) {
            m.deadline.1 = sec;
            m.odds[0] = Some(30.0);
        }
        // 3 試合目は、どの選択肢も割安でない
        v[2].odds = v[2].odds.map(|_| Some(1.0));
        let end = jst_secs(&v[0].deadline.0) + 50400;
        st.winner = Some(("12:00".into(), v));
        let mut seen = BTreeSet::new();
        assert!(alerts(&st, &seen, 1, end - 3600).is_empty(), "mini・GOALだけの設定");
        assert!(alerts(&st, &seen, 2, end - 7260).is_empty());
        let a = alerts(&st, &seen, 2, end - 7200);
        assert_eq!((a.len(), a[0].title.as_str(), a[0].keys.len()), (1, "WINNER割安 広島-柏ほか1試合 締切14:00", 2));
        assert!(!a[0].body.contains("名古屋") && !a[0].body.contains("新チーム"), "{}", a[0].body);
        seen.extend(a[0].keys.clone());
        assert!(alerts(&st, &seen, 2, end - 1800).is_empty(), "まとめて知らせた試合は、もう知らせない");
        assert_eq!(alerts(&st, &seen, 2, end + 21600 - 3600)[0].title, "WINNER割安 町田-神戸 締切20:00");
    }

    /// 組の数の設定は全体で 1 つなので、並行に動かさず、キーの試験から呼ぶ。
    fn a_ranked_way_opens_its_picks() {
        let (mut app, mut st) = (App::new(), sample());
        press(&mut app, &mut st, &[KEY_O, KEY_ENTER]);
        assert_eq!((app.screen, app.sel, app.likely), (Screen::Picks, 1, false));
        press(&mut app, &mut st, &[KEY_O, KEY_X, KEY_ENTER]);
        assert_eq!((app.screen, app.sel), (Screen::Picks, 0));
        press(&mut app, &mut st, &[KEY_O, KEY_X, KEY_X, KEY_X, KEY_ENTER]);
        assert_eq!(app.screen, Screen::Winner);
        st.sales.clear();
        press(&mut app, &mut st, &[KEY_O, KEY_F, KEY_ENTER, KEY_O]);
        assert!(app.banner.is_some() && app.screen == Screen::Winner, "販売がなければ、知らせるだけ");
    }

    #[test]
    fn keys_move_between_the_screens() {
        a_ranked_way_opens_its_picks();
        PICKS.store(10, Ordering::SeqCst);
        let (mut app, mut st) = (App::new(), sample());
        press(&mut app, &mut st, &[KEY_X, KEY_X, KEY_X, KEY_ENTER]);
        assert_eq!((app.screen, app.sel), (Screen::Detail, 1));
        press(&mut app, &mut st, &[KEY_C, KEY_H, KEY_P, KEY_ESC]);
        assert_eq!((app.screen, app.sel), (Screen::Detail, 0));
        press(&mut app, &mut st, &[KEY_ENTER, KEY_C]);
        assert_eq!((app.screen, app.sel), (Screen::Picks, 1));
        press(&mut app, &mut st, &[KEY_X]);
        assert_eq!(app.pick_page, 0, "10組は1ページ");
        press(&mut app, &mut st, &[KEY_T, KEY_T, KEY_X, KEY_X]);
        assert_eq!((PICKS.load(Ordering::SeqCst), app.pick_page), (30, 2));
        press(&mut app, &mut st, &[KEY_T]);
        assert_eq!((PICKS.load(Ordering::SeqCst), app.pick_page), (10, 0));
        press(&mut app, &mut st, &[KEY_B]);
        assert!(app.likely && app.view == 0);
        press(&mut app, &mut st, &[KEY_ESC, KEY_X, KEY_X, KEY_X, KEY_X, KEY_X, KEY_X, KEY_X]);
        assert_eq!((app.screen, app.game_sel), (Screen::Detail, 5), "得点くじは 1 チームに 1 行");
        press(&mut app, &mut st, &[KEY_B, KEY_B, KEY_B]);
        assert_eq!(app.view, 0);
    }

    #[test]
    fn tab_goes_around_and_the_selected_match_stays() {
        let (mut app, mut st) = (App::new(), sample());
        press(&mut app, &mut st, &[KEY_TAB]);
        assert_eq!(app.screen, Screen::Winner);
        press(&mut app, &mut st, &[KEY_ENTER, KEY_X]);
        assert_eq!(app.screen, Screen::Winner, "読み込む前は開かない");
        st.winner = Some(("20:54".into(), [("広島", "柏"), ("鹿島", "甲府"), ("札幌", "新チーム")].map(|(h, a)| winner::tests::sample(h, a)).into()));
        press(&mut app, &mut st, &[KEY_X, KEY_ENTER, KEY_B]);
        assert_eq!((app.screen, matches_on_sale(&app, &st).1, app.chance), (Screen::Match, 1, true));
        st.winner.as_mut().unwrap().1[0].deadline.0 = "20200101".into();
        let (v, i) = matches_on_sale(&app, &st);
        assert_eq!((v.len(), v[i].home.as_str()), (2, "鹿島"), "締切を過ぎた試合が消えても、選んだ試合のまま");
        assert!(!unsure(&st, v[0]) && unsure(&st, v[1]));
        press(&mut app, &mut st, &[KEY_H, KEY_ESC, KEY_ESC, KEY_TAB]);
        assert_eq!(app.screen, Screen::List);
    }

    #[test]
    fn picks_are_sorted_and_carry_the_expected_popularity() {
        let st = sample();
        let p = picks(&st, &st.votes["mini toto-A組"], 30);
        assert_eq!(p.len(), 30);
        assert!(p.windows(2).all(|w| w[0].1 >= w[1].1));
        for (c, prob, share) in &p {
            let ix: Vec<usize> = c.chars().map(|x| match x { '1' => 0, '0' => 1, _ => 2 }).collect();
            let want = predict::popularity(&vec![vec![0.5, 0.3, 0.2]; 5], &ix);
            assert!((share.unwrap() - want).abs() < 1e-12 && *prob > 0.0, "{c}");
        }
        let g = picks(&st, &st.votes["totoGOAL3"], 10);
        assert!(g[0].0.len() == 8 && g[0].2.is_none(), "{}", g[0].0);
        for i in 0..2 {
            let s = &st.sales[i];
            let (c, early) = cheap_picks(&st, s, &st.votes[&s.name], 10).unwrap();
            assert!(c.len() == 10 && c.iter().all(|p| p.choice.len() == [5, 6][i]) && !early, "{}", s.name);
        }
        let f = forecast(&st, &st.votes["totoGOAL3"][0]);
        assert!((f.iter().sum::<f64>() - 2.0).abs() < 1e-9);
    }

    fn font() -> Option<Text> {
        Text::load().or_else(|| Text::load_from(&std::env::var("TOTOMANIA_FONT").ok()?))
    }

    /// 説明の文は、画面の幅に収まる。
    #[test]
    fn help_lines_fit_the_screen() {
        let Some(t) = font() else { return };
        for k in &RANKS {
            assert!(t.width(&k.label(), 12.0) <= 137.0 && k.notes().iter().all(|l| t.width(l, 12.0) <= 312.0), "{}", k.label());
        }
        for (name, cheap, n) in ["mini toto-A組", "totoGOAL3", "totoGOAL2"].iter().flat_map(|x| [true, false].map(|c| (x, c))).flat_map(|(x, c)| [10, 20, 30].map(|n| (x, c, n))) {
            for l in record(name, cheap, n) {
                assert!(t.width(&l, 12.0) <= 312.0, "{l}");
            }
        }
        assert!(t.width(&stopped_text("12/31"), 12.0) <= 312.0);
        for l in HELP.iter().chain(&ABOUT).flat_map(|p| p.iter()) {
            assert!(t.width(l, 13.0) <= 312.0, "{l} {}", t.width(l, 13.0));
        }
    }

    fn png(fb: &Fb, path: &std::path::Path) {
        use std::io::Write;
        let mut raw = vec![];
        for y in 0..fb.h {
            raw.push(0u8);
            for x in 0..fb.w {
                let (r, g, b) = unpack(fb.buf[y * fb.stride + x]);
                raw.extend([r as u8, g as u8, b as u8]);
            }
        }
        let mut z = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
        z.write_all(&raw).unwrap();
        let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
        let mut chunk = |k: &[u8; 4], d: &[u8]| {
            let mut c = flate2::Crc::new();
            c.update(k);
            c.update(d);
            out.extend((d.len() as u32).to_be_bytes());
            out.extend(k);
            out.extend(d);
            out.extend(c.sum().to_be_bytes());
        };
        let mut head = [(fb.w as u32).to_be_bytes(), (fb.h as u32).to_be_bytes()].concat();
        head.extend([8u8, 2, 0, 0, 0]);
        chunk(b"IHDR", &head);
        chunk(b"IDAT", &z.finish().unwrap());
        chunk(b"IEND", &[]);
        std::fs::write(path, out).unwrap();
    }

    /// 画面を PNG に書き出す: TOTOMANIA_PREVIEW_DIR=<フォルダ> cargo test -- --ignored preview
    #[test]
    #[ignore = "画面の PNG を書き出すときだけ動かす"]
    fn preview() {
        let out = std::path::PathBuf::from(std::env::var("TOTOMANIA_PREVIEW_DIR").expect("TOTOMANIA_PREVIEW_DIR"));
        let t = font().expect("font");
        let mut fb = Fb { file: std::fs::OpenOptions::new().write(true).open("/dev/null").unwrap(), w: 320, h: 170, stride: 320, buf: vec![0; 320 * 170] };
        let (mut app, mut st) = (App::new(), sample());
        // TOTOMANIA_LIVE があれば、公式サイトから読んだ内容で描く
        if std::env::var("TOTOMANIA_LIVE").is_ok() {
            let s = Arc::new(Mutex::new(Store { winner_open: true, strength: predict::Strength::bundled(), ..Default::default() }));
            let s2 = s.clone();
            std::thread::spawn(move || store::loader(s2, Arc::new(AtomicBool::new(false))));
            let t0 = Instant::now();
            loop {
                std::thread::sleep(Duration::from_millis(500));
                let g = lock(&s);
                assert!(g.error.is_none(), "{:?}", g.error);
                if g.winner.is_some() && !g.votes.is_empty() {
                    break;
                }
                assert!(t0.elapsed() < Duration::from_secs(150), "時間切れ");
            }
            st = std::mem::take(&mut *lock(&s));
        }
        let mut shot = |app: &App, st: &Store, name: &str| {
            draw(&mut fb, &t, app, st);
            png(&fb, &out.join(format!("{name}.png")));
        };
        app.say("mini toto・GOALの割安な組。締切19:00");
        shot(&app, &st, "04_banner");
        app.banner = None;
        shot(&app, &st, "06_toto");
        press(&mut app, &mut st, &[KEY_ENTER]);
        shot(&app, &st, "07_toto_1");
        press(&mut app, &mut st, &[KEY_ENTER]);
        shot(&app, &st, "07_toto_2");
        press(&mut app, &mut st, &[KEY_ESC, KEY_B]);
        shot(&app, &st, "07_toto_3");
        press(&mut app, &mut st, &[KEY_B, KEY_B]);
        app.sel = st.sales.len() - 1;
        shot(&app, &st, "07_toto_4");
        press(&mut app, &mut st, &[KEY_ENTER]);
        shot(&app, &st, "07_toto_5");
        press(&mut app, &mut st, &[KEY_T, KEY_T, KEY_X, KEY_X]);
        shot(&app, &st, "07_toto_9");
        app.sel = 0;
        shot(&app, &st, "07_toto_a");
        app.sel = st.sales.len() - 1;
        press(&mut app, &mut st, &[KEY_B]);
        shot(&app, &st, "07_toto_6");
        app.sel = 0;
        shot(&app, &st, "07_toto_7");
        st.sales[0].sales = 1e5;
        app.likely = false;
        shot(&app, &st, "07_toto_8");
        press(&mut app, &mut st, &[KEY_O]);
        shot(&app, &st, "07_rank_a");
        app.rank_sel = 8;
        shot(&app, &st, "07_rank_b");
        press(&mut app, &mut st, &[KEY_H]);
        for p in 0..HELP.len() {
            app.page = p;
            shot(&app, &st, &format!("08_help{p}"));
        }
        press(&mut app, &mut st, &[KEY_N]);
        shot(&app, &st, "09_about0");
        app.page = 1;
        shot(&app, &st, "09_about1");
        let mut a = App::new();
        press(&mut a, &mut st, &[KEY_TAB]);
        if st.winner.is_none() {
            let mut v: Vec<_> = [("広島", "柏"), ("鹿島", "甲府"), ("横浜FM", "G大阪"), ("札幌", "新チーム"), ("名古屋", "浦和"), ("町田", "神戸"), ("京都", "福岡")].map(|(h, a)| winner::tests::sample(h, a)).into();
            v[2].odds[6] = Some(1234.5);
            v[2].odds[17] = None;
            st.winner = Some(("20:54".into(), v));
        }
        shot(&a, &st, "14_winner_list");
        press(&mut a, &mut st, &[KEY_ENTER]);
        shot(&a, &st, "14_winner_match1");
        press(&mut a, &mut st, &[KEY_X, KEY_X, KEY_B]);
        shot(&a, &st, "14_winner_match3");
        press(&mut a, &mut st, &[KEY_X, KEY_B]);
        shot(&a, &st, "14_winner_match4");
        let mut old = Store { strength: predict::Strength::default(), received: true, ..sample() };
        let mut a = App::new();
        shot(&a, &old, "13_stopped");
        press(&mut a, &mut old, &[KEY_ENTER]);
        shot(&a, &old, "13_stopped_mini");
        a.sel = 1;
        shot(&a, &old, "13_stopped_goal");
        press(&mut app, &mut st, &[KEY_P]);
        app.settings_sel = 1;
        shot(&app, &st, "10_settings");
        app.screen = Screen::Notify;
        shot(&app, &st, "11_notify");
        app.text_in = Some(TextIn { field: 0, text: "123456:abcdef".into(), caps: false, sym: 0 });
        shot(&app, &st, "12_input");
    }
}
