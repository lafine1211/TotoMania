//! アプリを閉じている間の確認。systemd の利用者ごとのタイマーが `totomania --check` を 30 分ごとに動かす。
//! 締切の 2 時間前に入ったときと、前に読んでから 6 時間たったときのほかは、公式サイトを読まずに終わる。

use crate::store::{self, Store};
use crate::{notify, ui};
use serde::{Deserialize, Serialize};
use std::fs::{File, OpenOptions};
use std::os::fd::AsRawFd;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};

const TIMER: &str = "totomania-check.timer";
/// 新しい販売を見つけるために、締切が遠くてもこの間隔で読む。
const LOOK_AGAIN: i64 = 6 * 3600;

/// 前に読んだときの締切と、読んだ時刻(1970 年からの秒)。
#[derive(Serialize, Deserialize, Default, Clone, Debug)]
struct Plan {
    deadlines: Vec<i64>,
    at: i64,
}

/// 裏で出したお知らせ。次にアプリを開いたときに画面に出す。
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Missed {
    pub title: String,
    /// この時刻を過ぎたら、もう出さない。
    pub until: i64,
}

/// いま公式サイトを読むか。
fn due(p: Option<Plan>, now: i64) -> bool {
    let Some(p) = p else { return true };
    let ago = now - p.at;
    let entered = |d: &i64| (d - crate::REMIND_AHEAD..*d).contains(&now) && p.at < d - crate::REMIND_AHEAD;
    !(0..LOOK_AGAIN).contains(&ago) || p.deadlines.iter().any(entered)
}

/// 画面のアプリと裏の確認が、同時に動かないようにする。持っている間だけ有効。
pub struct Lock(#[allow(dead_code)] File);

fn whole_file() -> libc::flock {
    let mut l: libc::flock = unsafe { std::mem::zeroed() };
    l.l_type = libc::F_WRLCK as _;
    l.l_whence = libc::SEEK_SET as _;
    l
}

/// ファイルには何も書かない(持ち主は OS が覚えている)。同じファイルを閉じると外れるので、1 つのプロセスで 2 度開かない。
fn try_lock(f: &File) -> bool {
    unsafe { libc::fcntl(f.as_raw_fd(), libc::F_SETLK, &whole_file()) == 0 }
}

/// いま持っているプロセスの番号。
fn holder(f: &File) -> Option<i32> {
    let mut l = whole_file();
    let ok = unsafe { libc::fcntl(f.as_raw_fd(), libc::F_GETLK, &mut l) == 0 };
    (ok && l.l_type != libc::F_UNLCK as libc::c_short && l.l_pid > 0).then_some(l.l_pid)
}

fn is_check(pid: i32) -> bool {
    std::fs::read(format!("/proc/{pid}/cmdline")).is_ok_and(|b| b.split(|c| *c == 0).any(|a| a == b"--check"))
}

/// 前に読んだ時刻の置き場所。30 分ごとに変わるので、メモリ上のフォルダに置く(再起動で消えたら、読み直すだけ)。
fn plan_path() -> PathBuf {
    let dir = PathBuf::from(format!("/run/user/{}", unsafe { libc::getuid() }));
    if dir.is_dir() { dir.join("totomania-check.json") } else { store::data_dir().join("check.json") }
}

fn lock_file() -> Option<File> {
    let p = store::data_dir().join("lock");
    std::fs::create_dir_all(p.parent()?).ok()?;
    OpenOptions::new().read(true).write(true).create(true).truncate(false).open(p).ok()
}

/// 画面のアプリが使う。裏の確認が動いていれば、止めて代わる(送りかけの通知は、あとで送り直される)。
pub fn take_over() -> Option<Lock> {
    let f = lock_file()?;
    if !try_lock(&f) {
        // 調べる間に終わっていれば、持ち主はいない
        if let Some(pid) = holder(&f) {
            if !is_check(pid) {
                return None;
            }
            unsafe { libc::kill(pid, libc::SIGTERM) };
        }
        let t = Instant::now();
        while !try_lock(&f) {
            if t.elapsed() > Duration::from_secs(3) {
                return None;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }
    Some(Lock(f))
}

fn systemctl(args: &[&str]) -> Result<bool, String> {
    let mut c = Command::new("systemctl");
    c.arg("--user").args(args).stdout(Stdio::null()).stderr(Stdio::null());
    if std::env::var_os("XDG_RUNTIME_DIR").is_none() {
        c.env("XDG_RUNTIME_DIR", format!("/run/user/{}", unsafe { libc::getuid() }));
    }
    c.status().map(|s| s.success()).map_err(|e| e.to_string())
}

pub fn enabled() -> bool {
    systemctl(&["is-enabled", TIMER]).unwrap_or(false)
}

/// 裏での確認を入れる・切る。
pub fn set(on: bool) -> bool {
    if on {
        let _ = systemctl(&["daemon-reload"]);
    }
    systemctl(&[if on { "enable" } else { "disable" }, "--now", TIMER]) == Ok(true)
}

/// 前に閉じている間に出たお知らせのうち、まだ締切前のもの。読んだら消す。
pub fn take_missed(now: i64) -> Vec<Missed> {
    let v: Vec<Missed> = store::read("missed.json");
    if !v.is_empty() {
        let _ = store::write("missed.json", &Vec::<Missed>::new());
    }
    v.into_iter().filter(|m| m.until > now).collect()
}

/// `totomania --check` の中身。終了コードを返す。
pub fn run() -> i32 {
    let Some(f) = lock_file() else { return 1 };
    if !try_lock(&f) {
        return 0; // 画面のアプリが開いている間は、そちらに任せる
    }
    let _lock = Lock(f);
    notify::retry_now();
    let now = crate::now_secs();
    let plan: Option<Plan> = std::fs::read(plan_path()).ok().and_then(|b| serde_json::from_slice(&b).ok());
    if !due(plan, now) {
        return 0;
    }
    let level = crate::remind();
    if level == 0 {
        return 0;
    }
    let st = Mutex::new(store::load());
    let done = store::refresh_all(&st, level >= crate::REMIND_ALL);
    let st: Store = st.into_inner().unwrap_or_else(|e| e.into_inner());
    let mut seen = store::load_alerted();
    let list = crate::alerts(&st, &seen, level, now);
    if !list.is_empty() {
        // 先に「出した」と記録し、途中で止められても同じお知らせを繰り返さない
        let mut missed: Vec<Missed> = store::read("missed.json");
        missed.retain(|m| m.until > now);
        for a in &list {
            seen.extend(a.keys.iter().cloned());
            missed.push(Missed { title: a.title.clone(), until: a.until });
        }
        let _ = store::write("missed.json", &missed);
        store::save_alerted(&seen);
        let sound = crate::volume().and_then(|v| ui::play(3, v));
        for a in &list {
            notify::send_now(&crate::alert_title(a), &a.body);
        }
        if let Some(h) = sound {
            let _ = h.join();
        }
    }
    if let Err(e) = done {
        // 読めた分は知らせた。読んだ時刻を残さず、次の開始で読み直す
        eprintln!("totomania: {e}");
        return 1;
    }
    let winner = st.winner.iter().flat_map(|w| &w.1).map(|m| now + m.left(now));
    let deadlines = st.sales.iter().map(store::deadline).chain(winner).filter(|d| *d > now).collect();
    let _ = store::write_to(&plan_path(), &Plan { deadlines, at: now });
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_site_is_read_only_near_the_deadline() {
        let now = 1_000_000_000;
        let h = 3600;
        let p = |left: &[i64], ago: i64| Some(Plan { deadlines: left.iter().map(|x| now + x).collect(), at: now - ago });
        assert!(due(None, now));
        assert!(!due(p(&[27 * h], 5 * h), now), "締切まで遠いときは読まない");
        assert!(due(p(&[27 * h], 6 * h), now), "新しい販売を見つけるために、6 時間ごとには読む");
        assert!(due(p(&[27 * h, 2 * h - 60], h), now), "2 時間前に入ったら読む");
        assert!(!due(p(&[2 * h - 600], 300), now), "入ったあとに読んでいれば、もう読まない");
        assert!(!due(p(&[-60], h), now));
        assert!(due(p(&[27 * h], -100), now), "時計が戻ったときは読み直す");
    }

    #[test]
    fn the_lock_is_exclusive() {
        let p = std::env::temp_dir().join(format!("totomania-lock-{}", std::process::id()));
        let open = || OpenOptions::new().read(true).write(true).create(true).truncate(false).open(&p).unwrap();
        let f = open();
        // 別のプロセスに持たせる。分かれたあとの子は、OS の呼び出しだけを使う
        let (mut ready, fd) = ([0i32; 2], f.as_raw_fd());
        let l = whole_file();
        let child = unsafe {
            assert_eq!(libc::pipe(ready.as_mut_ptr()), 0);
            let pid = libc::fork();
            if pid == 0 {
                let ok = [u8::from(libc::fcntl(fd, libc::F_SETLK, &l) == 0)];
                libc::write(ready[1], ok.as_ptr().cast(), 1);
                loop {
                    libc::pause();
                }
            }
            pid
        };
        assert!(child > 0);
        let mut got = [0u8];
        unsafe { libc::read(ready[0], got.as_mut_ptr().cast(), 1) };
        let (free, who) = (try_lock(&f), holder(&f));
        unsafe {
            libc::kill(child, libc::SIGKILL);
            libc::waitpid(child, std::ptr::null_mut(), 0);
            libc::close(ready[0]);
            libc::close(ready[1]);
        }
        assert_eq!((got[0], free, who), (1, false, Some(child)));
        assert!(holder(&f).is_none() && try_lock(&f), "持っていたプロセスが終われば取れる");
        assert_eq!(f.metadata().unwrap().len(), 0, "ファイルには書かない");
        let _ = std::fs::remove_file(p);
    }
}
