//! 回るサッカーボールと、読み込みを待っている間の絵。
use crate::ui::*;
use std::f32::consts::TAU;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;
use std::time::Instant;

/// 動く絵を出しているか(出している間は、細かく描き直す)。
pub static MOVING: AtomicBool = AtomicBool::new(false);

/// 待っている間の絵を進める秒。
pub fn secs() -> f32 {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_millis() as f32 / 1000.0
}

type V3 = [f32; 3];

fn dot(a: V3, b: V3) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

/// ボールの面の向き: 黒い五角形 12 枚と、白い六角形 20 枚。
fn faces() -> &'static (Vec<V3>, Vec<V3>) {
    static F: OnceLock<(Vec<V3>, Vec<V3>)> = OnceLock::new();
    F.get_or_init(|| {
        let g = (1.0 + 5f32.sqrt()) / 2.0;
        let unit = |v: V3| {
            let n = dot(v, v).sqrt();
            v.map(|x| x / n)
        };
        let (mut five, mut six) = (vec![], vec![]);
        for a in [-1.0, 1.0] {
            for b in [-1.0, 1.0] {
                for k in 0..3 {
                    // 座標を 1 つずつずらして、3 方向の分を作る
                    let turn = |v: V3| unit([v[k], v[(k + 1) % 3], v[(k + 2) % 3]]);
                    five.push(turn([0.0, a, b * g]));
                    six.push(turn([0.0, a * g, b / g]));
                }
                for c in [-1.0, 1.0] {
                    six.push(unit([a, b, c]));
                }
            }
        }
        (five, six)
    })
}

/// サッカーボール。`roll` は右へ転がった角度。
pub fn ball(fb: &mut Fb, cx: f32, cy: f32, r: f32, roll: f32) {
    let (five, six) = faces();
    let (s, c) = roll.sin_cos();
    // 転がる軸を少し傾けて、模様が単調にならないようにする
    let (ts, tc) = 0.45f32.sin_cos();
    for y in (cy - r) as i32 - 1..=(cy + r) as i32 + 1 {
        for x in (cx - r) as i32 - 1..=(cx + r) as i32 + 1 {
            let (dx, dy) = ((x as f32 - cx) / r, (y as f32 - cy) / r);
            let d = dx.hypot(dy);
            let edge = ((1.0 - d) * r + 0.5).clamp(0.0, 1.0);
            if edge <= 0.0 {
                continue;
            }
            let z = (1.0 - d * d).max(0.0).sqrt();
            let (qx, qy) = (dx * c + dy * s, dy * c - dx * s);
            let n = [qx, qy * tc + z * ts, z * tc - qy * ts];
            let near = five.iter().map(|f| dot(*f, n)).fold(-1.0, f32::max);
            let mut black = ((near - 0.935) * 22.0 * (r / 12.0).max(0.6) + 0.5).clamp(0.0, 1.0);
            if r >= 9.0 {
                // 白い面どうしの縫い目
                let (mut a, mut b) = (-1.0f32, -1.0f32);
                for f in six {
                    let v = dot(*f, n);
                    if v > a {
                        (a, b) = (v, a);
                    } else if v > b {
                        b = v;
                    }
                }
                black = black.max((1.0 - (a - b) * r * 1.3).clamp(0.0, 1.0) * 0.55);
            }
            // 左上から光を当てる
            let light = (0.62 + 0.42 * (-0.45 * dx - 0.6 * dy + 0.66 * z)).clamp(0.35, 1.0);
            let v = (250.0 * (1.0 - black) + 28.0 * black) * light;
            fb.blend(x, y, rgb(v as u8, v as u8, (v * 1.02).min(255.0) as u8), edge);
        }
    }
}

/// 待っている間の絵: ボールが、背景のセンターサークルに沿って回り続ける。下に `msg` を出す。
pub fn waiting(fb: &mut Fb, t: &Text, msg: &str, secs: f32) {
    const LAP: f32 = 1.8;
    let (cx, cy, r) = (fb.w as f32 / 2.0, ((fb.h as i32 - 1) / 2) as f32, 34.0);
    let now = (secs / LAP).fract() * TAU;
    let at = |a: f32| (cx + r * a.cos(), cy + r * a.sin());
    // 通ったあと: 後ろほど細く、薄い
    for i in (0..90).rev() {
        let k = i as f32 / 90.0;
        let (x, y) = at(now - 0.15 - 3.6 * k);
        let w = 2.4 * (1.0 - k);
        for dy in -3..=3 {
            for dx in -3..=3 {
                let (px, py) = (x as i32 + dx, y as i32 + dy);
                let d = (px as f32 - x).hypot(py as f32 - y);
                fb.blend(px, py, HI, (w - d + 0.5).clamp(0.0, 1.0) * (1.0 - k) * 0.4);
            }
        }
    }
    let (x, y) = at(now);
    ball(fb, x, y, 10.0, secs * 7.0);
    t.draw(fb, cx - t.width(msg, 13.0) / 2.0, 131.0, msg, 13.0, FG);
    MOVING.store(true, Ordering::Relaxed);
}

/// 内容を見せながら読み直している間の、小さな印。返り値は、続けて文字を書く位置。
pub fn small(fb: &mut Fb, x: f32, y: f32) -> f32 {
    ball(fb, x + 7.0, y + 9.0, 6.0, secs() * 7.0);
    MOVING.store(true, Ordering::Relaxed);
    x + 17.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_ball_has_twelve_black_and_twenty_white_faces() {
        let (five, six) = faces();
        assert_eq!((five.len(), six.len()), (12, 20));
        // 五角形の隣は、どれも六角形が 5 枚
        for f in five {
            assert_eq!(six.iter().filter(|s| dot(*f, **s) > 0.75).count(), 5);
        }
    }
}
