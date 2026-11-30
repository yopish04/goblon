//! "Latar pintar": uneven backgrounds are removed, soft gradients of the design stay.
use studiozea_engine::bg::{has_flat_border, has_smooth_border, remove_bg_smart, remove_bg_with, BgParams};

const W: usize = 320;
const H: usize = 320;

/// a design on a paper-like background: the light falls off across the image (0.96 ->
/// 0.76) with a little grain; the design is a shaded disk (dark side close to nothing
/// like the paper) with a soft glow around it that fades out
fn photo() -> (Vec<f32>, Vec<f32>) {
    let mut img = vec![0f32; W * H * 3];
    let mut alpha = vec![0f32; W * H];
    let mut seed = 7u32;
    let mut rnd = || {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        (seed as f32 / u32::MAX as f32) - 0.5
    };
    for y in 0..H {
        for x in 0..W {
            let q = y * W + x;
            let light = 0.96 - 0.20 * (x as f32 / W as f32) - 0.05 * (y as f32 / H as f32);
            let paper = [light, light * 0.98, light * 0.93].map(|v| v + 0.012 * rnd());
            let r = ((x as f32 - 160.0).powi(2) + (y as f32 - 160.0).powi(2)).sqrt();
            // the design's own opacity: disk + glow fading over 30 px
            let (a, c) = if r <= 70.0 {
                let shade = (1.0 - ((x as f32 - 140.0).powi(2) + (y as f32 - 140.0).powi(2)).sqrt() / 120.0).clamp(0.0, 1.0);
                (1.0, [0.1 + 0.8 * shade, 0.1 + 0.5 * shade, 0.35 + 0.6 * shade])
            } else if r < 100.0 {
                (0.85 * (1.0 - (r - 70.0) / 30.0), [1.0, 0.85, 0.3])
            } else {
                (0.0, [0.0; 3])
            };
            alpha[q] = a;
            for k in 0..3 {
                img[q * 3 + k] = (c[k] * a + paper[k] * (1.0 - a)).clamp(0.0, 1.0);
            }
        }
    }
    (img, alpha)
}

#[test]
fn smart_removes_uneven_background_and_keeps_soft_gradients() {
    let (img, truth) = photo();
    // the old test does not even see a background here (not one colour)
    assert!(!has_flat_border(&img, W, H));
    assert!(has_smooth_border(&img, W, H));
    let r = remove_bg_smart(&img, W, H, None, true);
    let (mut bg_left, mut bg_n, mut core_lost, mut core_n, mut glow_kept, mut glow_n) = (0, 0, 0, 0, 0, 0);
    for y in 0..H {
        for x in 0..W {
            let q = y * W + x;
            let r2 = ((x as f32 - 160.0).powi(2) + (y as f32 - 160.0).powi(2)).sqrt();
            let kept = r.alpha[q] >= 0.5;
            if r2 > 106.0 {
                bg_n += 1;
                bg_left += kept as u32;
            } else if r2 < 66.0 {
                core_n += 1;
                core_lost += (!kept) as u32;
            } else if truth[q] >= 0.3 && r2 > 72.0 {
                glow_n += 1;
                glow_kept += kept as u32;
            }
        }
    }
    let pct = |a: u32, n: u32| a as f32 / n.max(1) as f32 * 100.0;
    // the glow keeps its fade: the output opacity follows the design's own (it is
    // printed as fading dots), per ring of 3 px
    let mut rows = Vec::new();
    for r0 in (70..100).step_by(3) {
        let (mut st, mut so, mut c) = (0f32, 0f32, 0f32);
        for y in 0..H {
            for x in 0..W {
                let rr = ((x as f32 - 160.0).powi(2) + (y as f32 - 160.0).powi(2)).sqrt();
                if rr >= r0 as f32 && rr < r0 as f32 + 3.0 {
                    let q = y * W + x;
                    st += truth[q];
                    so += r.alpha[q];
                    c += 1.0;
                }
            }
        }
        rows.push((r0, st / c, so / c));
    }
    println!("glow ring: true opacity -> output {:?}", rows.iter().map(|(r, t, o)| format!("{r}px {t:.2}->{o:.2}")).collect::<Vec<_>>());
    println!("background left {:.2} %, disk lost {:.2} %, glow kept {:.1} %", pct(bg_left, bg_n), pct(core_lost, core_n), pct(glow_kept, glow_n));
    assert!(pct(bg_left, bg_n) < 0.5, "background left");
    assert_eq!(core_lost, 0, "the shaded disk stays");
    // the glow keeps its fade: where it is clearly visible (true opacity >= 0.25) the
    // output does not fall away (a little more opaque near the disk is fine), and it
    // still fades out (not a hard rim at full opacity)
    for &(r0, t, o) in &rows {
        if t >= 0.25 {
            assert!(o >= 0.75 * t, "glow at {r0} px eaten: {t:.2} -> {o:.2}");
        }
    }
    assert!(rows.last().is_some_and(|r| r.2 < 0.1), "the glow fades out");
    let _ = glow_kept;
    // the classic one-colour removal leaves most of this background
    let old = remove_bg_with(&img, W, H, BgParams { tolerance: 0.3, pockets: true });
    let old_left = (0..W * H).filter(|&q| truth[q] == 0.0 && old.alpha[q] >= 0.5).count();
    assert!(old_left > W * H / 10, "classic leaves the gradient: {old_left}");
}

#[test]
fn smooth_border_needs_a_calm_border() {
    // a full-bleed busy image: the border runs through artwork
    let mut img = vec![0f32; W * H * 3];
    for (i, v) in img.iter_mut().enumerate() {
        *v = ((i * 2654435761) % 1000) as f32 / 1000.0;
    }
    assert!(!has_smooth_border(&img, W, H));
}
