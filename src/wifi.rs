//! 通信の失敗が続いたときの、Wi-Fi のつなぎ直し(設定で「する」にしたときだけ)。

use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

pub static ENABLED: AtomicBool = AtomicBool::new(false);

/// 設定が「する」で、前のつなぎ直しから 10 分たっていれば、今回の分として記録して true。
pub fn take_turn() -> bool {
    static LAST: Mutex<Option<Instant>> = Mutex::new(None);
    if !ENABLED.load(Ordering::SeqCst) {
        return false;
    }
    let Ok(mut last) = LAST.lock() else { return false };
    let ok = last.is_none_or(|t| t.elapsed() >= Duration::from_secs(600));
    if ok {
        *last = Some(Instant::now());
    }
    ok
}

/// NetworkManager の切断と接続を試し、許可がなければ電波の入れ直しを試す。
pub fn reset() {
    let run = |args: &[&str]| Command::new("nmcli").args(args).stdout(Stdio::null()).stderr(Stdio::null()).status().is_ok_and(|s| s.success());
    let dev = Command::new("nmcli")
        .args(["-t", "-f", "DEVICE,TYPE", "device"])
        .output()
        .ok()
        .and_then(|o| String::from_utf8_lossy(&o.stdout).lines().find_map(|l| l.strip_suffix(":wifi").map(str::to_string)));
    let Some(dev) = dev else { return };
    let pause = || std::thread::sleep(Duration::from_secs(3));
    let ok = if run(&["device", "disconnect", &dev]) {
        pause();
        run(&["device", "connect", &dev])
    } else if run(&["radio", "wifi", "off"]) {
        pause();
        run(&["radio", "wifi", "on"])
    } else {
        false
    };
    if ok {
        // 接続し直して、アドレスをもらうまで待つ
        std::thread::sleep(Duration::from_secs(15));
    }
}
