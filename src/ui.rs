//! CardputerZero の部品。フレームバッファ、文字、キーボード、音、電池と Wi-Fi の状態、
//! バックライトの消灯、JST の時計。
#![allow(dead_code)]
use ab_glyph::{point, Font, FontRef, PxScale, ScaleFont};
use std::fs::{File, OpenOptions};
use std::io::Read;
use std::os::unix::fs::{FileExt, OpenOptionsExt};
use std::time::{SystemTime, UNIX_EPOCH};

pub const FONT_PATH: &str = "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc";
pub const SHM_DIR: &str = "/dev/shm";

// ---------- 時刻(JST) ----------

pub fn jst_now() -> (String, i64) {
    let secs = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0) + 9 * 3600;
    let days = secs.div_euclid(86400);
    let sod = secs.rem_euclid(86400);
    // 日数から暦の日付へ(Howard Hinnant の方法)
    let z = days + 719468;
    let era = z.div_euclid(146097);
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + if m <= 2 { 1 } else { 0 };
    (format!("{:04}{:02}{:02}", y, m, d), sod)
}

// ---------- フレームバッファ ----------

pub struct Fb {
    pub file: File,
    pub w: usize,
    pub h: usize,
    pub stride: usize, // 1 行のピクセル数
    pub buf: Vec<u16>,
}

pub fn sysfs(name: &str) -> Option<String> {
    std::fs::read_to_string(format!("/sys/class/graphics/fb0/{name}")).ok().map(|s| s.trim().to_string())
}

impl Fb {
    pub fn open() -> std::io::Result<Fb> {
        let file = OpenOptions::new().read(true).write(true).open("/dev/fb0")?;
        let (w, h) = sysfs("virtual_size")
            .and_then(|s| {
                let (a, b) = s.split_once(',')?;
                Some((a.parse().ok()?, b.parse().ok()?))
            })
            .unwrap_or((320, 170));
        let stride = sysfs("stride").and_then(|s| s.parse::<usize>().ok()).map(|b| b / 2).unwrap_or(w);
        Ok(Fb { file, w, h, stride, buf: vec![0; stride * h] })
    }
    pub fn clear(&mut self, c: u16) {
        self.buf.iter_mut().for_each(|p| *p = c);
    }
    pub fn rect(&mut self, x: i32, y: i32, w: i32, h: i32, c: u16) {
        for yy in y.max(0)..(y + h).min(self.h as i32) {
            for xx in x.max(0)..(x + w).min(self.w as i32) {
                self.buf[yy as usize * self.stride + xx as usize] = c;
            }
        }
    }
    pub fn blend(&mut self, x: i32, y: i32, c: u16, a: f32) {
        if x < 0 || y < 0 || x >= self.w as i32 || y >= self.h as i32 || a <= 0.0 {
            return;
        }
        let i = y as usize * self.stride + x as usize;
        let a = a.min(1.0);
        let (r1, g1, b1) = unpack(self.buf[i]);
        let (r2, g2, b2) = unpack(c);
        let mix = |p: f32, q: f32| p + (q - p) * a;
        self.buf[i] = rgb(mix(r1, r2) as u8, mix(g1, g2) as u8, mix(b1, b2) as u8);
    }
    pub fn flush(&self) {
        let mut bytes = Vec::with_capacity(self.buf.len() * 2);
        for p in &self.buf {
            bytes.extend_from_slice(&p.to_le_bytes());
        }
        let _ = self.file.write_all_at(&bytes, 0);
    }
}

pub const fn rgb(r: u8, g: u8, b: u8) -> u16 {
    ((r as u16 & 0xf8) << 8) | ((g as u16 & 0xfc) << 3) | (b as u16 >> 3)
}
pub fn unpack(c: u16) -> (f32, f32, f32) {
    (((c >> 11) & 0x1f) as f32 * 255.0 / 31.0, ((c >> 5) & 0x3f) as f32 * 255.0 / 63.0, (c & 0x1f) as f32 * 255.0 / 31.0)
}

/// 芝の色。濃い緑 2 色のしまにして、文字の読みやすさを保つ。
pub const BG: u16 = rgb(0, 34, 18);
pub const TURF: u16 = rgb(0, 43, 23);
/// 芝に引いた線。文字のじゃまにならない明るさにする。
pub const LINE: u16 = rgb(24, 78, 50);
pub const HEAD: u16 = rgb(0, 96, 52);
pub const FG: u16 = rgb(245, 245, 245);
pub const DIM: u16 = rgb(150, 185, 165);
/// 画面下の操作の案内。小さい文字でも読めるよう、DIM より明るくする。
pub const FOOT: u16 = rgb(215, 230, 220);
pub const HI: u16 = rgb(255, 210, 0);
pub const SEL: u16 = rgb(0, 112, 62);
pub const BAR: u16 = rgb(0, 62, 36);
pub const RED: u16 = rgb(255, 90, 80);
pub const GREEN: u16 = rgb(60, 200, 90);
/// 注意を引く橙。
pub const ORANGE: u16 = rgb(240, 150, 40);
/// 補足の水色。操作の案内の白と見分けがつく。
pub const GUIDE_BLUE: u16 = rgb(110, 170, 255);
// ---------- 文字 ----------

pub struct Text {
    pub font: FontRef<'static>,
}

impl Text {
    pub fn load() -> Option<Text> {
        Self::load_from(FONT_PATH)
    }
    pub fn load_from(path: &str) -> Option<Text> {
        let data: &'static [u8] = Box::leak(std::fs::read(path).ok()?.into_boxed_slice());
        Some(Text { font: FontRef::try_from_slice_and_index(data, 0).ok()? })
    }
    pub fn width(&self, s: &str, size: f32) -> f32 {
        let sf = self.font.as_scaled(PxScale::from(size));
        s.chars().map(|c| sf.h_advance(self.font.glyph_id(c))).sum()
    }
    /// `s` を、上端が `y` になるように描き、文字のあとの x を返す。
    pub fn draw(&self, fb: &mut Fb, x: f32, y: f32, s: &str, size: f32, c: u16) -> f32 {
        let sf = self.font.as_scaled(PxScale::from(size));
        let base = y + sf.ascent();
        let mut cx = x;
        for ch in s.chars() {
            let gid = self.font.glyph_id(ch);
            let g = gid.with_scale_and_position(size, point(cx, base));
            if let Some(og) = self.font.outline_glyph(g) {
                let bb = og.px_bounds();
                og.draw(|gx, gy, a| fb.blend(bb.min.x as i32 + gx as i32, bb.min.y as i32 + gy as i32, c, a));
            }
            cx += sf.h_advance(gid);
        }
        cx
    }
    pub fn draw_right(&self, fb: &mut Fb, right: f32, y: f32, s: &str, size: f32, c: u16) {
        let w = self.width(s, size);
        self.draw(fb, right - w, y, s, size, c);
    }
}

// ---------- キーボード ----------

/// Ctrl を押しながら J(かな・英数字の切り替え)。キーボードの Ctrl の状態を覚えて、J の代わりにこの値を返す。
pub const KEY_CTRL_J: u16 = 0x1000 + 36;
const KEY_LEFTCTRL: u16 = 29;
const KEY_RIGHTCTRL: u16 = 97;
const KEY_J: u16 = 36;

pub struct Keys {
    pub file: Option<File>,
    /// Ctrl を押している間
    ctrl: bool,
    /// 押しっぱなしのキー(このドライバはリピートを出さないので、こちらで作る)
    held: Option<(u16, std::time::Instant, std::time::Instant)>,
    /// 前回の poll で押されたキーと、ドライバが記録した押した時刻(自動の繰り返しは含まない)
    pub pressed_at: Vec<(u16, std::time::Instant)>,
    /// 前回の poll で放されたキーと、その時刻
    pub released_at: Vec<(u16, std::time::Instant)>,
}

/// 入力の記録についている時刻(時計の秒とマイクロ秒)を、`Instant` に直す。
/// 時計が途中で合わせ直されて差がおかしいときは、いまの時刻にする。
fn event_instant(ev: &[u8; 24]) -> std::time::Instant {
    let n = |i: usize| u64::from_le_bytes(ev[i..i + 8].try_into().unwrap_or([0; 8]));
    let now = std::time::Instant::now();
    let at = UNIX_EPOCH + std::time::Duration::from_secs(n(0) & 0xffff_ffff_ffff) + std::time::Duration::from_micros(n(8) % 1_000_000);
    match SystemTime::now().duration_since(at) {
        Ok(d) if d.as_millis() < 1000 => now.checked_sub(d).unwrap_or(now),
        _ => now,
    }
}

/// リピートするキー(カーソルの役のキーと Backspace)。Enter・Esc・そのほかの文字は、
/// 押しっぱなしで繰り返すと誤操作になるので除く
fn repeats(code: u16) -> bool {
    matches!(code, KEY_UP | KEY_DOWN | KEY_LEFT | KEY_RIGHT | KEY_BACKSPACE | KEY_F | KEY_X | KEY_Z | KEY_C)
}
const REPEAT_DELAY_MS: u128 = 400;
const REPEAT_EVERY_MS: u128 = 70;

pub fn find_keyboard() -> Option<String> {
    let s = std::fs::read_to_string("/proc/bus/input/devices").ok()?;
    for block in s.split("\n\n") {
        if block.contains("tca8418") {
            for tok in block.split_whitespace() {
                if tok.starts_with("event") {
                    return Some(format!("/dev/input/{tok}"));
                }
            }
        }
    }
    Some("/dev/input/event3".into())
}

impl Keys {
    pub fn open() -> Keys {
        let file = find_keyboard()
            .and_then(|p| OpenOptions::new().read(true).custom_flags(libc::O_NONBLOCK).open(p).ok());
        Keys { file, ctrl: false, held: None, pressed_at: vec![], released_at: vec![] }
    }
    /// 前回の呼び出しから、押された(または自動で繰り返された)キーコード。
    pub fn poll(&mut self) -> Vec<u16> {
        let mut out = vec![];
        self.pressed_at.clear();
        self.released_at.clear();
        let Some(f) = self.file.as_mut() else { return out };
        let mut ev = [0u8; 24];
        while let Ok(24) = f.read(&mut ev) {
            let typ = u16::from_le_bytes([ev[16], ev[17]]);
            let code = u16::from_le_bytes([ev[18], ev[19]]);
            let val = i32::from_le_bytes([ev[20], ev[21], ev[22], ev[23]]);
            if typ == 1 && matches!(code, KEY_LEFTCTRL | KEY_RIGHTCTRL) {
                // Ctrl だけでは何も起きない。押している間の状態を覚える
                self.ctrl = val != 0;
                continue;
            }
            if typ == 1 && (val == 1 || val == 2) {
                out.push(if self.ctrl && code == KEY_J { KEY_CTRL_J } else { code });
            }
            if typ == 1 && val == 1 {
                self.pressed_at.push((code, event_instant(&ev)));
                let now = std::time::Instant::now();
                self.held = repeats(code).then_some((code, now, now));
            }
            if typ == 1 && val == 0 {
                self.released_at.push((code, event_instant(&ev)));
            }
            if typ == 1 && val == 0 && self.held.is_some_and(|h| h.0 == code) {
                self.held = None;
            }
        }
        if let Some((code, since, last)) = self.held.as_mut() {
            let now = std::time::Instant::now();
            if now.duration_since(*since).as_millis() >= REPEAT_DELAY_MS
                && now.duration_since(*last).as_millis() >= REPEAT_EVERY_MS
            {
                *last = now;
                out.push(*code);
            }
        }
        out
    }
}

pub const KEY_ESC: u16 = 1;
pub const KEY_BACKSPACE: u16 = 14;
pub const KEY_Q: u16 = 16;
pub const KEY_R: u16 = 19;
pub const KEY_ENTER: u16 = 28;
pub const KEY_A: u16 = 30;
pub const KEY_F: u16 = 33;
pub const KEY_Z: u16 = 44;
pub const KEY_X: u16 = 45;
pub const KEY_C: u16 = 46;
pub const KEY_V: u16 = 47;
pub const KEY_M: u16 = 50;
pub const KEY_UP: u16 = 103;
pub const KEY_LEFT: u16 = 105;
pub const KEY_RIGHT: u16 = 106;
pub const KEY_DOWN: u16 = 108;

// ---------- 音 ----------

pub fn tone_wav(freqs: &[(f32, u32)], volume: f32) -> Vec<u8> {
    let rate = 22050u32;
    let mut pcm: Vec<i16> = vec![];
    for &(f, ms) in freqs {
        let n = rate * ms / 1000;
        for i in 0..n {
            let t = i as f32 / rate as f32;
            let env = (i.min(n - i) as f32 / (rate as f32 * 0.01)).min(1.0);
            let v = if f > 0.0 { (t * f * std::f32::consts::TAU).sin() * env * volume } else { 0.0 };
            pcm.push((v * 20000.0) as i16);
        }
    }
    let data_len = (pcm.len() * 2) as u32;
    let mut w = Vec::with_capacity(44 + data_len as usize);
    w.extend_from_slice(b"RIFF");
    w.extend_from_slice(&(36 + data_len).to_le_bytes());
    w.extend_from_slice(b"WAVEfmt ");
    w.extend_from_slice(&16u32.to_le_bytes());
    w.extend_from_slice(&1u16.to_le_bytes());
    w.extend_from_slice(&1u16.to_le_bytes());
    w.extend_from_slice(&rate.to_le_bytes());
    w.extend_from_slice(&(rate * 2).to_le_bytes());
    w.extend_from_slice(&2u16.to_le_bytes());
    w.extend_from_slice(&16u16.to_le_bytes());
    w.extend_from_slice(b"data");
    w.extend_from_slice(&data_len.to_le_bytes());
    for s in pcm {
        w.extend_from_slice(&s.to_le_bytes());
    }
    w
}

/// 音量を変えたときの確かめの音(短い)。
pub const SOUND_CHECK: u8 = 0;

/// 鳴らす音の並び(高さ Hz、長さ ms)。通知は、離れていても気づけるように 1.5 秒ほど鳴らす。
fn pattern(stage: u8) -> Vec<(f32, u32)> {
    match stage {
        SOUND_CHECK => vec![(660.0, 180), (0.0, 120), (660.0, 180)],
        // 低い音を 4 回
        5 => vec![(660.0, 280), (0.0, 130), (660.0, 280), (0.0, 130), (660.0, 280), (0.0, 130), (660.0, 280)],
        // 高い音 3 回を 2 度
        _ => {
            let three = [(1046.0, 170), (0.0, 90), (1046.0, 170), (0.0, 90), (1046.0, 170)];
            [&three[..], &[(0.0, 240)], &three[..]].concat()
        }
    }
}

/// 別のスレッドで鳴らす。鳴り終わるまで待つときは、返り値を使う。
pub fn play(stage: u8, volume: f32) -> Option<std::thread::JoinHandle<()>> {
    let path = format!("{SHM_DIR}/totomania-{}-{stage}.wav", std::process::id());
    if std::fs::write(&path, tone_wav(&pattern(stage), volume)).is_err() {
        return None;
    }
    Some(std::thread::spawn(move || {
        let runtime = std::env::var("XDG_RUNTIME_DIR").unwrap_or_else(|_| format!("/run/user/{}", unsafe { libc::getuid() }));
        let ok = std::process::Command::new("pw-play")
            .arg(&path)
            .env("XDG_RUNTIME_DIR", &runtime)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        if !ok {
            let _ = std::process::Command::new("aplay").arg("-q").arg(&path).status();
        }
        let _ = std::fs::remove_file(&path);
    }))
}

// ---------- 電池、Wi-Fi、バックライト ----------

#[derive(Default, Clone)]
pub struct Status {
    pub battery: Option<(u32, bool)>, // パーセント、充電中か
    pub wifi_dbm: Option<i32>,
}

pub fn read_status() -> Status {
    let mut st = Status::default();
    if let Ok(dir) = std::fs::read_dir("/sys/class/power_supply") {
        for e in dir.flatten() {
            let p = e.path();
            if std::fs::read_to_string(p.join("type")).map(|s| s.trim() == "Battery").unwrap_or(false) {
                let cap = std::fs::read_to_string(p.join("capacity")).ok().and_then(|s| s.trim().parse().ok());
                let chg = std::fs::read_to_string(p.join("status")).map(|s| s.trim() == "Charging" || s.trim() == "Full").unwrap_or(false);
                if let Some(c) = cap {
                    st.battery = Some((c, chg));
                }
            }
        }
    }
    if let Ok(w) = std::fs::read_to_string("/proc/net/wireless") {
        for line in w.lines().skip(2) {
            let f: Vec<&str> = line.split_whitespace().collect();
            if f.len() > 3 {
                st.wifi_dbm = f[3].trim_end_matches('.').parse::<f32>().ok().map(|v| v as i32);
            }
        }
    }
    st
}

/// Wi-Fi と電池を見出しの右に描き、それらが始まる x を返す。
pub fn draw_status(fb: &mut Fb, t: &Text, st: &Status) -> f32 {
    let right = fb.w as f32 - 2.0;
    // 電池は "98%" を描き、その左にアイコンを置く
    let (pct, chg) = st.battery.unwrap_or((0, false));
    let txt = if st.battery.is_some() { format!("{pct}%") } else { "--%".into() };
    let w = t.width(&txt, 12.0);
    t.draw(fb, right - w, 1.0, &txt, 12.0, FG);
    let bx = (right - w - 24.0) as i32;
    let by = 4;
    fb.rect(bx, by, 19, 1, FG);
    fb.rect(bx, by + 8, 19, 1, FG);
    fb.rect(bx, by, 1, 9, FG);
    fb.rect(bx + 18, by, 1, 9, FG);
    fb.rect(bx + 19, by + 3, 2, 3, FG);
    let fill = (16 * pct.min(100) / 100) as i32;
    fb.rect(bx + 2, by + 2, fill, 5, if pct <= 20 { RED } else { GREEN });
    if chg {
        t.draw(fb, bx as f32 + 5.0, -1.0, "+", 12.0, HI);
    }
    // Wi-Fi は 4 本の棒だけ(数字なし)。つながっていないときは全部の棒を暗くする
    let wx = bx as f32 - 4.0;
    let bars = match st.wifi_dbm {
        Some(d) if d >= -55 => 4,
        Some(d) if d >= -65 => 3,
        Some(d) if d >= -75 => 2,
        Some(d) if d >= -85 => 1,
        _ => 0,
    };
    let ix = wx as i32 - 16;
    for i in 0..4 {
        let h = 3 + i * 3;
        fb.rect(ix + i * 4, 13 - h, 3, h, if i < bars { FG } else { BAR });
    }
    ix as f32
}

pub struct Backlight {
    pub path: Option<std::path::PathBuf>,
    pub saved: Option<String>,
}

impl Backlight {
    pub fn new() -> Backlight {
        let path = std::fs::read_dir("/sys/class/backlight").ok().and_then(|mut d| d.next()).and_then(|e| e.ok()).map(|e| e.path().join("brightness"));
        Backlight { path, saved: None }
    }
    pub fn off(&mut self) {
        if let Some(p) = &self.path {
            if self.saved.is_none() {
                self.saved = std::fs::read_to_string(p).ok().map(|s| s.trim().to_string());
            }
            let _ = std::fs::write(p, "0");
        }
    }
    /// 画面を点ける。暗くする前の明るさに戻す。その値が 0 か分からず、いまも消えているときは、最大の 4 割にする
    /// (ほかの原因で消えていても、通知のときに必ず見えるようにする)。
    pub fn on(&mut self) {
        let Some(p) = &self.path else { return };
        let read = |p: &std::path::Path| std::fs::read_to_string(p).ok().and_then(|s| s.trim().parse::<u32>().ok());
        let value = match self.saved.take().and_then(|v| v.parse::<u32>().ok()).filter(|v| *v > 0) {
            Some(v) => v,
            None if read(p) == Some(0) => (read(&p.with_file_name("max_brightness")).unwrap_or(100) * 2 / 5).max(1),
            None => return,
        };
        let _ = std::fs::write(p, value.to_string());
    }
}


pub const KEY_T: u16 = 20;
pub const KEY_TAB: u16 = 15;
pub const KEY_Y: u16 = 21;
pub const KEY_P: u16 = 25;
pub const KEY_S: u16 = 31;
pub const KEY_H: u16 = 35;
pub const KEY_B: u16 = 48;

#[cfg(test)]
mod backlight_tests {
    use super::*;

    #[test]
    fn waking_always_leaves_the_screen_lit() {
        let d = std::env::temp_dir().join(format!("totomania-backlight-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let p = d.join("brightness");
        std::fs::write(d.join("max_brightness"), "100\n").unwrap();
        let get = || std::fs::read_to_string(&p).unwrap().trim().to_string();
        let mut b = Backlight { path: Some(p.clone()), saved: None };
        // ふつうの消灯と点灯: 元の明るさに戻る
        std::fs::write(&p, "70\n").unwrap();
        b.off();
        assert_eq!(get(), "0");
        b.on();
        assert_eq!(get(), "70");
        // 点いているときに呼んでも、変えない
        b.on();
        assert_eq!(get(), "70");
        // ほかの原因で消えていたあとに暗くした・こちらは暗くしていないのに消えている: 見える明るさにする
        std::fs::write(&p, "0\n").unwrap();
        b.off();
        b.on();
        assert_eq!(get(), "40");
        std::fs::write(&p, "0\n").unwrap();
        b.on();
        assert_eq!(get(), "40");
        let _ = std::fs::remove_dir_all(&d);
    }
}

#[cfg(test)]
mod sound_tests {
    use super::*;

    #[test]
    fn alerts_ring_longer_than_the_volume_check() {
        let ms = |s: u8| pattern(s).iter().map(|x| x.1).sum::<u32>();
        assert_eq!(ms(SOUND_CHECK), 480);
        for s in [5, 1] {
            assert!((1400..=1800).contains(&ms(s)), "{s}: {}", ms(s));
        }
    }
}
