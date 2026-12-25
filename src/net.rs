//! 公式サイトと、チームの強さの配信からの取得。続けて取るときは、2 秒以上あける。

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

const BASE: &str = "https://store.toto-dream.com/dcs/subos/screen/";
/// 計算済みのチームの強さ。
pub const STRENGTH_URL: &str = "https://raw.githubusercontent.com/lafine1211/TotoMania/data/strength.json";
const GAP: Duration = Duration::from_secs(2);
const USER_AGENT: &str = concat!("TotoMania/", env!("CARGO_PKG_VERSION"), " (CardputerZero)");

pub fn big_info_url() -> String {
    format!("{BASE}pi02/spin005/PGSPIN00501InitBIGLotInfo.form")
}
pub fn big_games_url(round: u32, code: &str) -> String {
    format!("{BASE}pi02/spin004/PGSPIN00401DispBIGLotAssignGameDetail.form?holdCntId={round}&commodityId={code}&popupDispDiv=0")
}
pub fn toto_info_url(round: u32) -> String {
    format!("{BASE}pi01/spin000/PGSPIN00001DisptotoLotInfo.form?holdCntId={round}")
}
pub fn vote_url(round: u32, code: &str) -> String {
    format!("{BASE}pi09/spin003/PGSPIN00301InitVoteRate.form?holdCntId={round}&commodityId={code}")
}
pub fn toto_result_url(round: u32) -> String {
    format!("{BASE}pi04/spin011/PGSPIN01101LnkHoldCntLotResultLsttoto.form?holdCntId={round:04}")
}
pub fn big_result_url(round: u32) -> String {
    format!("{BASE}pi05/spin014/PGSPIN01401LnkHoldCntLotResultLstBIG.form?holdCntId={round:04}")
}

/// 販売中の WINNER の、全部の選択肢のオッズ。
pub fn winner_odds_url() -> String {
    format!("{BASE}pl37/spsl023/PGSPSL02301InitGetWinnerOdds.form")
}

/// 続けて通信に失敗した回数(取得に成功すると 0)。
pub static FAILS: AtomicU32 = AtomicU32::new(0);

pub fn fetch(url: &str) -> Result<String, String> {
    static LAST: Mutex<Option<Instant>> = Mutex::new(None);
    let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(rest) = last.and_then(|t| GAP.checked_sub(t.elapsed())) {
        std::thread::sleep(rest);
    }
    let out = std::process::Command::new("curl")
        .args(["-sSfL", "--compressed", "--connect-timeout", "10", "--max-time", "45", "--max-filesize", "8388608", "-A", USER_AGENT, url])
        .output();
    *last = Some(Instant::now());
    let out = out.map_err(|e| format!("curlを使えません: {e}"))?;
    if !out.status.success() {
        if matches!(out.status.code(), Some(6 | 7 | 28 | 35 | 52 | 55 | 56)) {
            FAILS.fetch_add(1, Ordering::SeqCst);
        }
        return Err(match out.status.code() {
            Some(5..=7) => "ネットにつながっていません。Wi-Fiを確かめてください".into(),
            Some(28) => "応答がありません。Wi-Fiを確かめてください".into(),
            Some(35 | 60) => "安全な接続ができません。時刻を確かめてください".into(),
            Some(22) => "公式サイトが応答しません。あとでRで再取得を".into(),
            _ => String::from_utf8_lossy(&out.stderr).trim().chars().take(30).collect(),
        });
    }
    FAILS.store(0, Ordering::SeqCst);
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}
