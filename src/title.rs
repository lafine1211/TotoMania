//! 起動の画面。夜のスタジアムをボールが飛び、通ったあとに題が現れ、ゴールに入る。続けて版を出す。
use crate::bgm::Bgm;
use crate::spin::ball;
use crate::ui::*;
use ab_glyph::{point, Font, PxScale, ScaleFont};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

/// 画面を閉じるまでの秒。
pub const LEN: f32 = 3.8;
/// ボールがゴールに入る秒。曲の最後の和音と合わせる。
pub const GOAL: f32 = 1.8;
const NAME: &str = "TotoMania";
/// 題の左上と、絵の大きさ。
const LOGO: (i32, i32) = (14, 4);
const LW: usize = 296;
const LH: usize = 56;
/// 芝の始まり。
const TURF_TOP: usize = 114;
/// ゴールの手前と奥の柱: (x, 上, 下)。
const NEAR: (f32, f32, f32) = (262.0, 92.0, 156.0);
const FAR: (f32, f32, f32) = (286.0, 84.0, 134.0);

fn noise(a: i32, b: i32) -> f32 {
    let h = (a.wrapping_mul(374_761_393) ^ b.wrapping_mul(668_265_263)) as u32;
    let h = (h ^ (h >> 13)).wrapping_mul(1_274_126_177);
    ((h ^ (h >> 16)) & 0xffff) as f32 / 65535.0
}

fn mix(a: [f32; 3], b: [f32; 3], k: f32) -> [f32; 3] {
    std::array::from_fn(|i| a[i] + (b[i] - a[i]) * k)
}

fn color(c: [f32; 3]) -> u16 {
    rgb(c[0] as u8, c[1] as u8, c[2] as u8)
}

/// 題の絵。1 画素は、色と濃さ。
fn logo(t: &Text) -> &'static Vec<(u16, f32)> {
    static L: OnceLock<Vec<(u16, f32)>> = OnceLock::new();
    L.get_or_init(|| {
        // 3 倍の大きさで字の形を作り、太らせて右へ傾け、縮める
        const K: usize = 3;
        let (w, h) = (LW * K, LH * K);
        let mut ink = vec![0u8; w * h]; // 0 なし、1 前半の字、2 後半の字
        let size = PxScale::from(56.0 * K as f32);
        let sf = t.font.as_scaled(size);
        let base = 43.0 * K as f32;
        let full: f32 = NAME.chars().map(|c| sf.h_advance(t.font.glyph_id(c)) + 2.0 * K as f32).sum();
        let squeeze = ((LW as f32 - 24.0) * K as f32 / full).min(1.12);
        let mut x = (LW as f32 * K as f32 - full * squeeze) / 2.0 - 4.0 * K as f32;
        for (i, c) in NAME.chars().enumerate() {
            let id = t.font.glyph_id(c);
            if let Some(o) = t.font.outline_glyph(id.with_scale_and_position(size, point(0.0, base))) {
                let bb = o.px_bounds();
                o.draw(|gx, gy, a| {
                    if a < 0.5 {
                        return;
                    }
                    let (px, py) = (bb.min.x + gx as f32, bb.min.y + gy as f32);
                    let cx = x + px * squeeze + (base - py) * 0.22;
                    let r = 1.5 * K as f32;
                    let n = r.ceil() as i32;
                    for dy in -n..=n {
                        for dx in -n..=n {
                            let (qx, qy) = (cx as i32 + dx, py as i32 + dy);
                            if ((dx * dx + dy * dy) as f32) <= r * r && qx >= 0 && qy >= 0 && (qx as usize) < w && (qy as usize) < h {
                                ink[qy as usize * w + qx as usize] = if i < 4 { 1 } else { 2 };
                            }
                        }
                    }
                });
            }
            x += (sf.h_advance(id) + 2.0 * K as f32) * squeeze;
        }
        // 縮めながら色を付ける。まわりは濃い緑の縁
        let near = |x: usize, y: usize, r: i32| -> bool {
            (-r..=r).step_by(2).any(|dy| {
                (-r..=r).step_by(2).any(|dx| {
                    let (qx, qy) = (x as i32 + dx, y as i32 + dy);
                    dx * dx + dy * dy <= r * r && qx >= 0 && qy >= 0 && (qx as usize) < w && (qy as usize) < h && ink[qy as usize * w + qx as usize] > 0
                })
            })
        };
        let mut out = vec![(0u16, 0.0f32); LW * LH];
        for y in 0..LH {
            let v = ((y as f32 - 4.0) / 40.0).clamp(0.0, 1.0);
            for x in 0..LW {
                let (mut face, mut edge, mut kind) = (0, 0, 1);
                for s in 0..K * K {
                    let (sx, sy) = (x * K + s % K, y * K + s / K);
                    let k = ink[sy * w + sx];
                    if k > 0 {
                        (face, kind) = (face + 1, k);
                    } else if near(sx, sy, 2 * K as i32) {
                        edge += 1;
                    }
                }
                if face + edge == 0 {
                    continue;
                }
                let c = match (kind, v < 0.52) {
                    (1, true) => mix([255.0, 255.0, 255.0], [150.0, 245.0, 170.0], v / 0.52),
                    (1, false) => mix([10.0, 135.0, 70.0], [160.0, 250.0, 150.0], (v - 0.52) / 0.48),
                    (_, true) => mix([255.0, 252.0, 215.0], [255.0, 205.0, 40.0], v / 0.52),
                    (_, false) => mix([205.0, 90.0, 10.0], [255.0, 225.0, 90.0], (v - 0.52) / 0.48),
                };
                let all = (face + edge) as f32;
                out[y * LW + x] = (color(mix([2.0, 26.0, 16.0], c, face as f32 / all)), all / (K * K) as f32);
            }
        }
        out
    })
}

/// 動かない背景: 夜空、照明、観客席、広告板、芝。
fn stadium() -> Vec<u16> {
    let mut out = vec![0; 320 * 170];
    let lamps = [(22.0f32, 72.0f32), (298.0, 72.0)];
    for y in 0..170usize {
        for x in 0..320usize {
            let (fx, fy) = (x as f32, y as f32);
            let mut c = if y < 82 {
                mix([6.0, 12.0, 38.0], [28.0, 62.0, 92.0], fy / 82.0)
            } else if y < 106 {
                // 観客席: 段ごとに、いろいろな色の服
                let n = noise(x as i32 / 2, y as i32 / 2 + 40);
                let k = 0.35 + 0.4 * noise(x as i32 / 2 + 900, y as i32 / 2);
                let who = if n < 0.42 { [70.0, 190.0, 110.0] } else if n < 0.7 { [225.0, 230.0, 225.0] } else if n < 0.86 { [240.0, 200.0, 60.0] } else { [70.0, 90.0, 120.0] };
                let c = mix([12.0, 20.0, 30.0], who, if y % 6 == 0 { 0.1 } else { k });
                // 通路
                if (x + 12) % 64 < 3 { mix(c, [90.0, 100.0, 110.0], 0.7) } else { c }
            } else if y < TURF_TOP {
                let boards = [[245.0, 245.0, 245.0], [0.0, 120.0, 66.0], [240.0, 190.0, 30.0], [30.0, 90.0, 170.0]];
                if y == 106 || x % 54 == 0 { [20.0, 26.0, 30.0] } else { boards[x / 54 % 4] }.map(|v| v * 0.8)
            } else {
                // 芝のしま。手前ほど広がる
                let depth = (fy - TURF_TOP as f32 + 16.0) / 16.0;
                let lane = ((fx - 160.0) / depth / 13.0 + 100.5).floor() as i32;
                let k = 0.7 + 0.3 * (fy - TURF_TOP as f32) / 56.0;
                (if lane % 2 == 0 { [18.0, 122.0, 58.0] } else { [26.0, 146.0, 70.0] }).map(|v| v * k)
            };
            // 屋根の縁
            if (79..82).contains(&y) {
                c = [120.0, 140.0, 150.0].map(|v| v * (1.0 - (fy - 79.0) * 0.25));
            }
            // 照明のまわりの光
            for (lx, ly) in lamps {
                let d = ((fx - lx).powi(2) + (fy - ly).powi(2)).sqrt();
                c = mix(c, [235.0, 245.0, 255.0], 0.75 * (-d / 15.0).exp());
            }
            // ゴールラインとペナルティエリアの線
            let line = |a: f32| (1.0 - ((fx - a - (156.0 - fy) * 0.42).abs() - 0.8).max(0.0)).clamp(0.0, 1.0);
            if y >= TURF_TOP {
                c = mix(c, [240.0, 250.0, 240.0], 0.8 * line(NEAR.0).max(line(176.0)));
            }
            out[y * 320 + x] = color(c);
        }
    }
    // 照明の灯
    for (lx, ly) in lamps {
        for (i, j) in (0..5).flat_map(|i| (0..2).map(move |j| (i, j))) {
            for (dx, dy) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                out[(ly as i32 + j * 4 - 3 + dy) as usize * 320 + (lx as i32 + i * 4 - 9 + dx) as usize] = rgb(255, 255, 255);
            }
        }
    }
    out
}

fn line(fb: &mut Fb, a: (f32, f32), b: (f32, f32), w: f32, c: u16, k: f32) {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let len2 = (dx * dx + dy * dy).max(0.01);
    for y in (a.1.min(b.1) - w) as i32 - 1..=(a.1.max(b.1) + w) as i32 + 1 {
        for x in (a.0.min(b.0) - w) as i32 - 1..=(a.0.max(b.0) + w) as i32 + 1 {
            let (px, py) = (x as f32 - a.0, y as f32 - a.1);
            let u = ((px * dx + py * dy) / len2).clamp(0.0, 1.0);
            let d = (px - u * dx).hypot(py - u * dy);
            fb.blend(x, y, c, k * (w / 2.0 - d + 0.5).clamp(0.0, 1.0));
        }
    }
}

/// ゴールの網。ボールが入ると、奥へふくらんで揺れる。
fn net(fb: &mut Fb, secs: f32) {
    let hit = secs - GOAL;
    let push = if hit > 0.0 { 13.0 * (-hit * 2.6).exp() * (hit * 13.0).cos() } else { 0.0 };
    // 奥の面: u は手前から奥、v は上から下
    let back = |u: f32, v: f32| {
        let (x, top, end) = (NEAR.0 + (FAR.0 - NEAR.0) * u, NEAR.1 + (FAR.1 - NEAR.1) * u, NEAR.2 + (FAR.2 - NEAR.2) * u);
        let bulge = push * (-((u - 0.5).powi(2) + (v - 0.5).powi(2)) * 9.0).exp();
        (x + 14.0 + 14.0 * v + bulge, top + (end - top) * v)
    };
    const N: i32 = 8;
    let c = rgb(225, 235, 230);
    for i in 0..=N {
        for j in 0..N {
            let (a, b, b2) = (i as f32 / N as f32, j as f32 / N as f32, (j + 1) as f32 / N as f32);
            line(fb, back(a, b), back(a, b2), 0.7, c, 0.45);
            line(fb, back(b, a), back(b2, a), 0.7, c, 0.45);
        }
        // 天井と奥の側面
        let v = i as f32 / N as f32;
        let top = (NEAR.0 + (FAR.0 - NEAR.0) * v, NEAR.1 + (FAR.1 - NEAR.1) * v);
        line(fb, top, back(v, 0.0), 0.7, c, 0.45);
        line(fb, (FAR.0, FAR.1 + (FAR.2 - FAR.1) * v), back(1.0, v), 0.7, c, 0.45);
    }
}

/// ボールの位置と半径。2 度はずんでから、ゴールへ飛ぶ。入ったあとは網の中に落ちる。
fn flight(secs: f32) -> (f32, f32, f32) {
    let (goal_x, goal_y, ground) = (286.0, 122.0, 150.0);
    if secs < GOAL {
        let k = secs / GOAL;
        let x = -20.0 + (goal_x + 20.0) * k;
        let hop = |a: f32, b: f32, high: f32| {
            let u = (k - a) / (b - a);
            4.0 * high * u * (1.0 - u)
        };
        let y = if k < 0.24 {
            ground - hop(-0.1, 0.24, 34.0)
        } else if k < 0.5 {
            ground - hop(0.24, 0.5, 24.0)
        } else {
            let u = (k - 0.5) / 0.5;
            ground + (goal_y - ground) * u - hop(0.5, 1.0, 38.0)
        };
        return (x, y, 11.0 - 3.0 * k);
    }
    let d = secs - GOAL;
    let fall = 145.0 - goal_y;
    // 落ちて、小さく 1 度はずむ
    let y = if d < 0.32 {
        goal_y + fall * (d / 0.32).powi(2)
    } else {
        let u = ((d - 0.32) / 0.3).min(1.0);
        goal_y + fall - 4.0 * 6.0 * u * (1.0 - u)
    };
    (goal_x + 6.0 * (1.0 - (-d * 8.0).exp()), y, 8.0)
}

/// `secs` はボールが飛び始めてからの秒、`sway` は観客席の光を動かす秒。
pub fn draw(fb: &mut Fb, t: &Text, secs: f32, sway: f32) {
    static BACK: OnceLock<Vec<u16>> = OnceLock::new();
    let back = BACK.get_or_init(stadium);
    for y in 0..fb.h.min(170) {
        for x in 0..fb.w.min(320) {
            fb.buf[y * fb.stride + x] = back[y * 320 + x];
        }
    }
    // 観客席のカメラの光。ゴールのあとは増える
    let beat = (sway * 9.0) as i32;
    for i in 0..if secs > GOAL { 26 } else { 7 } {
        let (x, y) = ((noise(i, beat) * 320.0) as i32, 83 + (noise(i + 50, beat) * 21.0) as i32);
        for (dx, dy, a) in [(0, 0, 1.0), (1, 0, 0.5), (-1, 0, 0.5), (0, 1, 0.5), (0, -1, 0.5)] {
            fb.blend(x + dx, y + dy, rgb(255, 255, 255), a);
        }
    }
    // 題は、ボールの通った所まで現れる
    let shown = -10.0 + secs * 306.0 / GOAL;
    for (i, &(c, a)) in logo(t).iter().enumerate().filter(|(_, p)| p.1 > 0.0) {
        let (x, y) = (LOGO.0 + (i % LW) as i32, LOGO.1 + (i / LW) as i32);
        let k = ((shown - x as f32) / 26.0).clamp(0.0, 1.0);
        if k <= 0.0 {
            continue;
        }
        fb.blend(x, y, c, a * k);
        // 現れる境目と、ゴールのあとに 1 度走る光
        let glint = 1.0 - ((x + y) as f32 - (secs - GOAL - 0.15) * 620.0).abs() / 16.0;
        let flash = (1.0 - k).max(glint * 0.8);
        if flash > 0.0 {
            fb.blend(x, y, rgb(255, 255, 255), a * k * flash);
        }
    }
    // 版
    let k = ((secs - GOAL - 0.1) / 0.35).clamp(0.0, 1.0);
    if k > 0.0 {
        let ver = concat!("Ver. ", env!("CARGO_PKG_VERSION"));
        let w = t.width(ver, 14.0);
        let x = (fb.w as f32 - w) / 2.0 + (1.0 - k) * (1.0 - k) * 24.0;
        for y in 60..77 {
            for dx in 0..w as i32 + 16 {
                fb.blend(x as i32 - 8 + dx, y, rgb(2, 26, 16), 0.7 * k);
            }
        }
        t.draw(fb, x, 58.0, ver, 14.0, FG);
    }
    // ゴールとボール。手前の柱は、ボールの手前に描く
    let white = rgb(250, 252, 250);
    net(fb, secs);
    line(fb, (FAR.0, FAR.1), (FAR.0, FAR.2), 2.6, white, 1.0);
    let (x, y, r) = flight(secs);
    let high = ((150.0 - y) / 60.0).clamp(0.0, 1.0);
    for dy in -3..=3i32 {
        for dx in -(r as i32) - 2..=r as i32 + 2 {
            let d = (dx as f32 / (r + 2.0)).hypot(dy as f32 / 3.5);
            fb.blend(x as i32 + dx, 150 + r as i32 - 2 + dy, rgb(0, 30, 14), (1.0 - d).clamp(0.0, 1.0) * 0.8 * (1.0 - high));
        }
    }
    // 飛んだあとの筋
    if secs < GOAL + 0.25 {
        for i in 1..14 {
            let at = secs - i as f32 * 0.014;
            if at > 0.0 && at < GOAL {
                let p = flight(at);
                line(fb, (p.0, p.1), (p.0 - 2.0, p.1), p.2 * (1.5 - i as f32 * 0.09), white, 0.10);
            }
        }
    }
    ball(fb, x, y, r, secs.min(GOAL + 0.6) * 11.0);
    line(fb, (NEAR.0, NEAR.1), (FAR.0, FAR.1), 2.6, white, 1.0);
    line(fb, (NEAR.0, NEAR.1), (NEAR.0, NEAR.2), 3.2, white, 1.0);
    // 紙吹雪
    let d = secs - GOAL;
    if d > 0.0 {
        let paper = [HI, rgb(255, 255, 255), GREEN, RED, GUIDE_BLUE];
        for i in 0..90 {
            let (r1, r2, r3) = (noise(i, 1), noise(i, 2), noise(i, 3));
            let y = -30.0 * r2 - 6.0 + d * (60.0 + 60.0 * r3);
            let x = r1 * 320.0 + 7.0 * (d * (3.0 + 3.0 * r2) + r3 * 6.0).sin();
            let w = 1 + (2.0 * (d * 7.0 + r1 * 6.0).sin().abs()) as i32;
            fb.rect(x as i32, y as i32, w, 2, paper[i as usize % paper.len()]);
        }
    }
}

/// 起動の画面を出す。どれかのキーを押すと、すぐに終わる。
/// 曲があれば、流れ始めるまで待ち(長くても `WAIT` 秒)、曲に合わせてボールを飛ばす。余韻は、次の画面まで残る。
pub fn play(fb: &mut Fb, t: &Text, keys: &mut Keys, music: Option<Bgm>, stop: impl Fn() -> bool) {
    const WAIT: f32 = 1.5;
    let open = Instant::now();
    let mut start = None;
    loop {
        if stop() || !keys.poll().is_empty() {
            if let Some(m) = &music {
                m.stop();
            }
            return;
        }
        let at = Instant::now();
        if start.is_none() && (open.elapsed().as_secs_f32() > WAIT || music.as_ref().is_none_or(|m| m.flowing())) {
            start = Some(at);
        }
        let secs = start.map_or(0.0, |s| s.elapsed().as_secs_f32());
        if secs >= LEN {
            return;
        }
        draw(fb, t, secs, open.elapsed().as_secs_f32());
        fb.flush();
        std::thread::sleep(Duration::from_millis(33).saturating_sub(at.elapsed()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_ball_flies_smoothly_into_the_goal() {
        for i in 0..380 {
            let (a, b) = (flight(i as f32 / 100.0), flight((i + 1) as f32 / 100.0));
            assert!((a.0 - b.0).abs() < 4.0 && (a.1 - b.1).abs() < 4.0, "{i}: {a:?} {b:?}");
        }
        let (x, y, r) = flight(LEN);
        assert!(x - r > NEAR.0 && y + r < NEAR.2, "最後は、ゴールの中で止まる");
        assert!((0..180).all(|i| flight(i as f32 / 100.0).1 > 60.0 + 14.0), "題には重ならない");
    }

    #[test]
    fn the_whole_name_fits_in_the_picture() {
        let Some(t) = crate::tests::font() else { return };
        let ink: Vec<usize> = logo(&t).iter().enumerate().filter(|(_, p)| p.1 > 0.9).map(|(i, _)| i).collect();
        assert!(ink.len() > 3000);
        assert!(ink.iter().all(|i| (1..LW - 1).contains(&(i % LW)) && i / LW < LH - 1));
    }

    #[test]
    #[ignore = "端末で、1 枚を描く時間を測るときだけ動かす"]
    fn frame_time() {
        let t = Text::load().expect("font");
        let mut fb = Fb { file: std::fs::OpenOptions::new().write(true).open("/dev/null").unwrap(), w: 320, h: 170, stride: 320, buf: vec![0; 320 * 170] };
        let first = Instant::now();
        draw(&mut fb, &t, 0.0, 0.0);
        println!("最初の 1 枚 {:?}", first.elapsed());
        let mut worst = Duration::ZERO;
        let all = Instant::now();
        for i in 1..=38 {
            let at = Instant::now();
            draw(&mut fb, &t, i as f32 / 10.0, i as f32 / 10.0);
            worst = worst.max(at.elapsed());
        }
        println!("平均 {:?} 最大 {worst:?}", all.elapsed() / 38);
        let at = Instant::now();
        crate::spin::waiting(&mut fb, &t, "読み込んでいます", 1.0);
        println!("待ちの絵 {:?}", at.elapsed());
    }
}
