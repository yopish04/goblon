//! Eraser / restore brush. Port of `apply_strokes` in studiozea_ref.py.
//!
//! A stroke is a polyline in source pixels with a radius; it covers every pixel whose
//! centre lies within `r` of the polyline (round caps, hard edge: DTF prints no
//! semi-transparency anyway). A `fill` stroke is a closed area instead (lasso /
//! polygon): every pixel whose centre lies inside the polygon. Strokes apply in order
//! after background removal and
//! before crop / trim, so they stay on the same spot of the design whatever the crop,
//! trim or print size.

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum BrushMode {
    /// no ink under the brush
    Hapus,
    /// the original pixels (before background removal) come back
    Kembalikan,
    /// "Lindungi teks": mark as lettering (printed solid); the image is not changed
    Teks,
    /// "Lindungi teks": not lettering (screened as usual)
    BukanTeks,
    /// sablon: into spot layer `Stroke::layer` (printed solid in that spot ink)
    SpotTambah,
    /// sablon: out of every spot layer (screened as usual)
    SpotHapus,
}

/// a spot brush mode (the image is not changed)
pub fn is_spot(m: BrushMode) -> bool {
    matches!(m, BrushMode::SpotTambah | BrushMode::SpotHapus)
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Stroke {
    pub mode: BrushMode,
    /// radius in source pixels
    pub r: f64,
    /// polyline in source pixels (x, y); one point = a dot
    pub pts: Vec<[f64; 2]>,
    /// spot brush: which spot layer (0..)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub layer: Option<u8>,
    /// a closed area (lasso / polygon): `pts` are its corners, `r` is not used
    #[serde(default, skip_serializing_if = "is_false")]
    pub fill: bool,
}

fn is_false(b: &bool) -> bool {
    !*b
}

/// largest brush radius (source pixels) and total number of points accepted
pub const MAX_R: f64 = 5000.0;
pub const MAX_POINTS: usize = 200_000;

pub fn validate(strokes: &[Stroke]) -> Result<(), String> {
    let mut n = 0;
    for s in strokes {
        if !(s.r.is_finite() && (0.5..=MAX_R).contains(&s.r)) {
            return Err(format!("ukuran kuas harus antara 1 dan {} px", 2.0 * MAX_R));
        }
        if s.pts.is_empty() || s.pts.iter().any(|p| !(p[0].is_finite() && p[1].is_finite())) || (s.fill && s.pts.len() < 3) {
            return Err("coretan tidak valid".into());
        }
        n += s.pts.len();
    }
    if n > MAX_POINTS {
        return Err(format!("terlalu banyak coretan ({n} titik, maksimal {MAX_POINTS})"));
    }
    Ok(())
}

/// call `f` for every pixel (index) under one stroke
fn cover(s: &Stroke, w: usize, h: usize, mut f: impl FnMut(usize)) {
    if s.fill {
        return fill(&s.pts, w, h, f);
    }
    let segs: Vec<([f64; 2], [f64; 2])> = if s.pts.len() == 1 {
        vec![(s.pts[0], s.pts[0])]
    } else {
        s.pts.windows(2).map(|p| (p[0], p[1])).collect()
    };
    let r2 = s.r * s.r;
    for (a, b) in segs {
        let (ax, ay, bx, by) = (a[0], a[1], b[0], b[1]);
        let x0 = (ax.min(bx) - s.r).floor().max(0.0);
        let y0 = (ay.min(by) - s.r).floor().max(0.0);
        let x1 = ((ax.max(bx) + s.r).ceil() + 1.0).min(w as f64);
        let y1 = ((ay.max(by) + s.r).ceil() + 1.0).min(h as f64);
        if x1 <= x0 || y1 <= y0 {
            continue;
        }
        let (dx, dy) = (bx - ax, by - ay);
        let l2 = dx * dx + dy * dy;
        for y in y0 as usize..y1 as usize {
            let py = y as f64 + 0.5;
            for x in x0 as usize..x1 as usize {
                let px = x as f64 + 0.5;
                let t = if l2 > 0.0 {
                    (((px - ax) * dx + (py - ay) * dy) / l2).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                let qx = ax + t * dx - px;
                let qy = ay + t * dy - py;
                if qx * qx + qy * qy <= r2 {
                    f(y * w + x);
                }
            }
        }
    }
}

/// every pixel whose centre lies inside the closed polygon `pts` (even-odd rule), row by
/// row: the crossings of the row centre with the edges, sorted, taken in pairs
fn fill(pts: &[[f64; 2]], w: usize, h: usize, mut f: impl FnMut(usize)) {
    if pts.len() < 3 || w == 0 || h == 0 {
        return;
    }
    let (y_lo, y_hi) = pts.iter().fold((f64::MAX, f64::MIN), |(a, b), p| (a.min(p[1]), b.max(p[1])));
    let y0 = (y_lo - 0.5).ceil().max(0.0) as usize;
    let y1 = ((y_hi - 0.5).floor() + 1.0).clamp(0.0, h as f64) as usize;
    let mut xs = Vec::new();
    for y in y0..y1 {
        let py = y as f64 + 0.5;
        xs.clear();
        for k in 0..pts.len() {
            let (a, b) = (pts[k], pts[(k + 1) % pts.len()]);
            if (a[1] <= py) != (b[1] <= py) {
                xs.push(a[0] + (py - a[1]) / (b[1] - a[1]) * (b[0] - a[0]));
            }
        }
        xs.sort_by(|a, b| a.total_cmp(b));
        for pair in xs.chunks_exact(2) {
            // pixel centres x + 0.5 in [pair[0], pair[1])
            let xa = (pair[0] - 0.5).ceil().max(0.0) as usize;
            let xb = ((pair[1] - 0.5).ceil()).clamp(0.0, w as f64) as usize;
            for x in xa..xb {
                f(y * w + x);
            }
        }
    }
}

/// the pixels of one stroke as a box (x0, y0, bw, bh) and a mask over it
fn area(s: &Stroke, w: usize, h: usize) -> Option<(usize, usize, usize, usize, Vec<bool>)> {
    let mut idx = Vec::new();
    cover(s, w, h, |q| idx.push(q));
    if idx.is_empty() {
        return None;
    }
    let (mut x0, mut y0, mut x1, mut y1) = (usize::MAX, usize::MAX, 0, 0);
    for &q in &idx {
        let (x, y) = (q % w, q / w);
        (x0, y0, x1, y1) = (x0.min(x), y0.min(y), x1.max(x + 1), y1.max(y + 1));
    }
    let (bw, bh) = (x1 - x0, y1 - y0);
    let mut m = vec![false; bw * bh];
    for &q in &idx {
        m[(q / w - y0) * bw + q % w - x0] = true;
    }
    Some((x0, y0, bw, bh, m))
}

/// apply the strokes to `rgb`/`alpha` (w x h); `orig_*` = the image before background
/// removal (used by Kembalikan). Text strokes are skipped here (see `apply_text`).
pub fn apply(
    rgb: &mut [f32],
    alpha: &mut [f32],
    orig_rgb: &[f32],
    orig_alpha: &[f32],
    w: usize,
    h: usize,
    strokes: &[Stroke],
) {
    for s in strokes {
        match s.mode {
            BrushMode::Hapus => cover(s, w, h, |q| alpha[q] = 0.0),
            BrushMode::Kembalikan => cover(s, w, h, |q| {
                alpha[q] = orig_alpha[q];
                rgb[q * 3..q * 3 + 3].copy_from_slice(&orig_rgb[q * 3..q * 3 + 3]);
            }),
            BrushMode::Teks | BrushMode::BukanTeks | BrushMode::SpotTambah | BrushMode::SpotHapus => {}
        }
    }
}

/// apply the text strokes (Teks = 1, BukanTeks = 0) to the "Lindungi teks" mask. A Teks
/// area (lasso / polygon) drawn around lettering takes only the letters in it, told
/// from their background like a detected word (`text::area_letters`); a brush stroke
/// takes exactly what it covers. `rgb` / `alpha` = the prepared image (w x h).
pub fn apply_text(mask: &mut [f32], w: usize, h: usize, strokes: &[Stroke], rgb: &[f32], alpha: &[f32]) {
    for s in strokes {
        match s.mode {
            BrushMode::Teks if s.fill => {
                if let Some((x0, y0, bw, bh, inside)) = area(s, w, h) {
                    for q in crate::text::area_letters(rgb, alpha, w, x0, y0, bw, bh, &inside) {
                        mask[q] = 1.0;
                    }
                }
            }
            BrushMode::Teks => cover(s, w, h, |q| mask[q] = 1.0),
            BrushMode::BukanTeks => cover(s, w, h, |q| mask[q] = 0.0),
            _ => {}
        }
    }
}

/// apply the spot strokes to the spot mask (SpotTambah = layer + 1, SpotHapus = 255)
pub fn apply_spot(mask: &mut [u8], w: usize, h: usize, strokes: &[Stroke]) {
    for s in strokes {
        match s.mode {
            BrushMode::SpotTambah => {
                let v = s.layer.unwrap_or(0).min(249) + 1;
                cover(s, w, h, |q| mask[q] = v)
            }
            BrushMode::SpotHapus => cover(s, w, h, |q| mask[q] = 255),
            _ => {}
        }
    }
}
