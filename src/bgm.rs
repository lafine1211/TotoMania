//! 起動の画面の短い曲。録音は使わず、波形を計算して鳴らす。
//! 笛で始まり、9 つの音で駆け上がって、ボールがゴールに入る所で最後の和音と歓声を鳴らす。
use crate::title::GOAL;
use std::f32::consts::TAU;
use std::io::Write;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

const RATE: f32 = 22050.0;
/// 8 分音符の秒。
const STEP: f32 = GOAL / 9.0;
/// 曲の長さ(秒)。
const LEN: f32 = 4.2;

/// 音の高さ(MIDI の番号。69 が 440 Hz)。
fn hz(n: i32) -> f32 {
    440.0 * 2f32.powf((n - 69) as f32 / 12.0)
}

/// 金管に近い音を足す。`bright` は倍音の数。
fn tone(buf: &mut [f32], at: f32, dur: f32, note: i32, amp: f32, bright: i32) {
    let f = hz(note);
    let from = (at * RATE) as usize;
    for i in 0..(dur * RATE) as usize {
        let Some(out) = buf.get_mut(from + i) else { break };
        let t = i as f32 / RATE;
        let env = (t / 0.012).min(1.0) * (-1.7 * t / dur).exp() * ((dur - t) / 0.02).clamp(0.0, 1.0);
        let mut s = 0.0;
        for k in 1..=bright {
            let k = k as f32;
            if f * k > RATE * 0.42 {
                break;
            }
            // わずかにずらした 2 つを重ねて、厚みを出す
            s += ((TAU * f * k * 1.002 * t).sin() + (TAU * f * k * 0.998 * t + 0.7 * k).sin()) / k * 0.5;
        }
        *out += s * env * amp;
    }
}

struct Noise(u32);
impl Noise {
    fn next(&mut self) -> f32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 17;
        self.0 ^= self.0 << 5;
        self.0 as f32 / u32::MAX as f32 * 2.0 - 1.0
    }
}

/// 手拍子や小太鼓の、短い雑音。
fn clap(buf: &mut [f32], nz: &mut Noise, at: f32, decay: f32, amp: f32) {
    let from = (at * RATE) as usize;
    let mut low = 0.0;
    for i in 0..(decay * 6.0 * RATE) as usize {
        let Some(out) = buf.get_mut(from + i) else { break };
        let n = nz.next();
        low += (n - low) * 0.3;
        *out += (n - low) * (-(i as f32) / RATE / decay).exp() * amp;
    }
}

fn kick(buf: &mut [f32], at: f32, amp: f32) {
    let from = (at * RATE) as usize;
    let mut phase = 0.0;
    for i in 0..(0.22 * RATE) as usize {
        let Some(out) = buf.get_mut(from + i) else { break };
        let t = i as f32 / RATE;
        phase += (65.0 + 190.0 * (-t * 32.0).exp()) / RATE;
        *out += (TAU * phase).sin() * (-t * 15.0).exp() * amp;
    }
}

/// 曲の波形(-1〜1)。
fn song() -> Vec<f32> {
    let mut b = vec![0.0f32; (LEN * RATE) as usize];
    let mut nz = Noise(0x2545_f491);
    // 審判の笛: 高い音を細かく震わせる
    let mut phase = 0.0;
    for (i, v) in b.iter_mut().take((0.3 * RATE) as usize).enumerate() {
        let t = i as f32 / RATE;
        phase += (2350.0 + 90.0 * (TAU * 38.0 * t).sin()) / RATE;
        *v += (TAU * phase).sin() * (0.7 + 0.3 * (TAU * 38.0 * t).sin()) * (t / 0.01).min(1.0) * ((0.3 - t) / 0.05).min(1.0) * 0.28;
    }
    // ハ長調の旋律と和音の根音。最後の和音へ駆け上がる
    let lead = [67, 67, 72, 72, 76, 74, 76, 77, 79];
    let root = [48, 48, 48, 48, 53, 53, 55, 55, 55];
    for (i, (&m, &r)) in lead.iter().zip(&root).enumerate() {
        let at = i as f32 * STEP;
        tone(&mut b, at, STEP * 1.15, m, 0.30, 9);
        tone(&mut b, at, STEP * 1.1, m - 12, 0.16, 7);
        tone(&mut b, at, STEP * 0.9, r, 0.28, 7);
        if i % 2 == 0 {
            kick(&mut b, at, 0.5);
        } else {
            clap(&mut b, &mut nz, at, 0.035, 0.30);
        }
    }
    clap(&mut b, &mut nz, 8.5 * STEP, 0.035, 0.30);
    // ゴール: 明るい和音と、わき上がる歓声
    for (n, a) in [(36, 0.30), (48, 0.24), (60, 0.2), (64, 0.2), (67, 0.2), (72, 0.24), (84, 0.2)] {
        tone(&mut b, GOAL, LEN - GOAL, n, a, 9);
    }
    kick(&mut b, GOAL, 0.7);
    let (mut low, mut slow) = (0.0, 0.0);
    for (i, v) in b.iter_mut().enumerate().skip((GOAL * RATE) as usize) {
        let t = i as f32 / RATE - GOAL;
        low += (nz.next() - low) * 0.20;
        slow += (low - slow) * 0.03;
        *v += (low - slow) * (t / 0.18).min(1.0) * (-t * 1.1).exp() * (0.8 + 0.2 * (TAU * 5.0 * t).sin()) * 0.95;
    }
    let peak = b.iter().fold(0.0f32, |m, v| m.max(v.abs()));
    let n = b.len() as f32;
    for (i, v) in b.iter_mut().enumerate() {
        *v = *v / peak * ((n - i as f32) / (0.6 * RATE)).min(1.0);
    }
    b
}

/// 鳴らしている曲。
pub struct Bgm(Arc<State>);

#[derive(Default)]
struct State {
    stop: AtomicBool,
    /// 音が流れ始めた。
    flowing: AtomicBool,
}

impl Bgm {
    pub fn start(volume: f32) -> Bgm {
        let st = Arc::new(State::default());
        let s = st.clone();
        std::thread::spawn(move || {
            run(&s, volume);
            s.flowing.store(true, Ordering::Relaxed); // 鳴らせなかったときも、待たせない
        });
        Bgm(st)
    }
    /// 0.15 秒ほどで消す。
    pub fn stop(&self) {
        self.0.stop.store(true, Ordering::Relaxed);
    }
    pub fn flowing(&self) -> bool {
        self.0.flowing.load(Ordering::Relaxed)
    }
}

/// 再生プログラムと、波形を流し込む管。
fn open_player() -> Option<(Child, ChildStdin)> {
    let rate = (RATE as u32).to_string();
    let runtime = std::env::var("XDG_RUNTIME_DIR").unwrap_or_else(|_| format!("/run/user/{}", unsafe { libc::getuid() }));
    let spawn = |name: &str, args: &[&str]| Command::new(name).args(args).env("XDG_RUNTIME_DIR", &runtime).stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().ok();
    let mut child = spawn("pw-cat", &["-p", "--raw", "--latency", "30ms", "--rate", &rate, "--channels", "1", "--format", "s16", "-"])
        .or_else(|| spawn("aplay", &["-q", "-t", "raw", "-f", "S16_LE", "-r", &rate, "-c", "1", "--buffer-time", "60000", "-"]))?;
    let pipe = child.stdin.take()?;
    // 管にたまる量を小さくする(初めの大きさのままでは、1 秒以上遅れて聞こえる)
    #[cfg(target_os = "linux")]
    unsafe {
        use std::os::fd::AsRawFd;
        libc::fcntl(pipe.as_raw_fd(), libc::F_SETPIPE_SZ, 4096);
    }
    Some((child, pipe))
}

fn run(st: &State, volume: f32) {
    // 再生プログラムは起きるのに時間がかかるので、波形を作る前に起こす
    let Some((mut child, mut pipe)) = open_player() else { return };
    let (mut gain, mut buf) = (1.0f32, vec![]);
    for (i, part) in song().chunks(220).enumerate() {
        buf.clear();
        for v in part {
            if st.stop.load(Ordering::Relaxed) {
                gain = (gain - 1.0 / (0.15 * RATE)).max(0.0);
            }
            buf.extend_from_slice(&((v * gain * volume * 20000.0) as i16).to_le_bytes());
        }
        if pipe.write_all(&buf).is_err() || gain <= 0.0 {
            break;
        }
        // 管(4,096 バイト)に入りきらない量を書けたら、再生プログラムが読み始めている
        if (i + 1) * 440 > 4096 + 880 {
            st.flowing.store(true, Ordering::Relaxed);
        }
    }
    drop(pipe);
    let _ = child.wait();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_song_cheers_at_the_goal_and_fades_out() {
        let s = song();
        assert!(s.iter().all(|v| v.is_finite() && v.abs() <= 1.0));
        assert!(s[s.len() - 200..].iter().all(|v| v.abs() < 0.01), "終わりは無音");
        let loud = |from: f32| s[(from * RATE) as usize..][..4000].iter().map(|v| v * v).sum::<f32>();
        assert!(loud(GOAL + 0.05) > 2.0 * loud(LEN - 0.9));
    }
}
