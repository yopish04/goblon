//! Flat / coloured background removal with local foreground matting.
//! Port of `remove_bg` in studiozea_ref.py.

use rayon::prelude::*;

use crate::filters::{dilate_cross, label, max_filter};

pub struct BgResult {
    pub rgb: Vec<f32>,
    pub alpha: Vec<f32>,
    pub bg: [f32; 3],
}

fn median(mut v: Vec<f32>) -> f32 {
    v.sort_by(|a, b| a.total_cmp(b));
    let n = v.len();
    if n % 2 == 1 {
        v[n / 2]
    } else {
        (v[n / 2 - 1] + v[n / 2]) / 2.0
    }
}

/// user controls: colour tolerance of the background flood and whether enclosed
/// areas of exactly the background colour inside the design are removed too
#[derive(Clone, Copy, Debug)]
pub struct BgParams {
    pub tolerance: f32,
    pub pockets: bool,
}

impl Default for BgParams {
    fn default() -> Self {
        BgParams {
            tolerance: 0.30,
            pockets: true,
        }
    }
}

/// median colour of the image border (the background colour used by remove_bg)
pub fn border_colour(img: &[f32], w: usize, h: usize) -> [f32; 3] {
    let mut border: Vec<usize> = Vec::with_capacity(2 * (w + h));
    border.extend(0..w);
    border.extend((h - 1) * w..h * w);
    border.extend((0..h).map(|y| y * w));
    border.extend((0..h).map(|y| y * w + w - 1));
    [0, 1, 2].map(|c| median(border.iter().map(|&p| img[p * 3 + c]).collect()))
}

/// fraction of border pixels within `tol` (RGB distance) of the border median
pub fn border_flatness(img: &[f32], w: usize, h: usize, tol: f32) -> f32 {
    let bc = border_colour(img, w, h);
    let mut n = 0usize;
    let mut ok = 0usize;
    let mut look = |p: usize| {
        let d = (0..3).map(|c| (img[p * 3 + c] - bc[c]).powi(2)).sum::<f32>().sqrt();
        n += 1;
        ok += (d < tol) as usize;
    };
    for x in 0..w {
        look(x);
        look((h - 1) * w + x);
    }
    for y in 0..h {
        look(y * w);
        look(y * w + w - 1);
    }
    ok as f32 / n.max(1) as f32
}

/// the image has a flat background: at least half of the border has one colour
/// (gradient designs like a yellow sky fading to black at the bottom still count)
pub fn has_flat_border(img: &[f32], w: usize, h: usize) -> bool {
    w > 2 && h > 2 && border_flatness(img, w, h, 0.10) >= 0.5
}

/// colour of a flat background of an 8-bit image (the shirt colour that suits the design):
/// None for images with transparency or a busy border. Same test as `has_flat_border`.
pub fn flat_background(img: &crate::io::Rgba8) -> Option<[f32; 3]> {
    let (w, h) = (img.w, img.h);
    if w <= 2 || h <= 2 || (img.has_alpha && img.px.chunks_exact(4).any(|p| p[3] < 255)) {
        return None;
    }
    let mut border: Vec<usize> = Vec::with_capacity(2 * (w + h));
    border.extend(0..w);
    border.extend((h - 1) * w..h * w);
    border.extend((0..h).map(|y| y * w));
    border.extend((0..h).map(|y| y * w + w - 1));
    let px = |p: usize, c: usize| img.px[p * 4 + c] as f32 / 255.0;
    let bc = [0, 1, 2].map(|c| median(border.iter().map(|&p| px(p, c)).collect()));
    let flat = border
        .iter()
        .filter(|&&p| (0..3).map(|c| (px(p, c) - bc[c]).powi(2)).sum::<f32>().sqrt() < 0.10)
        .count();
    (flat * 2 >= border.len()).then_some(bc)
}

/// near-white / near-black background (what a white / black shirt removes by itself)
pub fn is_white(c: [f32; 3]) -> bool {
    c.iter().all(|&v| v > 0.9)
}
pub fn is_black(c: [f32; 3]) -> bool {
    c.iter().all(|&v| v < 0.1)
}

impl BgParams {
    /// automatic choice: white or black backgrounds often have the same colour inside
    /// the design (highlights, linework) -> tight tolerance, keep enclosed areas;
    /// other flat colours -> standard tolerance, remove enclosed areas (letter holes)
    pub fn auto_for(bg: [f32; 3]) -> BgParams {
        let extreme = is_white(bg) || is_black(bg);
        if extreme {
            BgParams {
                tolerance: 0.06,
                pockets: false,
            }
        } else {
            BgParams::default()
        }
    }
}

pub fn remove_bg(img: &[f32], w: usize, h: usize) -> BgResult {
    remove_bg_with(img, w, h, BgParams::default())
}

pub fn remove_bg_with(img: &[f32], w: usize, h: usize, prm: BgParams) -> BgResult {
    let (t_core, t1, band, win, min_pocket) = (0.04f32, prm.tolerance, 3usize, 7usize, 4u32);
    let n = w * h;
    // border pixels (top row, bottom row, left column, right column)
    let mut border: Vec<usize> = Vec::with_capacity(2 * (w + h));
    border.extend(0..w);
    border.extend((h - 1) * w..h * w);
    border.extend((0..h).map(|y| y * w));
    border.extend((0..h).map(|y| y * w + w - 1));
    let bc = [0, 1, 2].map(|c| median(border.iter().map(|&p| img[p * 3 + c]).collect()));
    let d: Vec<f32> = (0..n)
        .map(|p| {
            let x = img[p * 3] - bc[0];
            let y = img[p * 3 + 1] - bc[1];
            let z = img[p * 3 + 2] - bc[2];
            (x * x + y * y + z * z).sqrt()
        })
        .collect();
    let cand: Vec<bool> = d.iter().map(|&v| v < t1).collect();
    let (lb, _) = label(&cand, w, h);
    let mut on_border = vec![false; lb.iter().copied().max().unwrap_or(0) as usize + 1];
    for &p in &border {
        on_border[lb[p] as usize] = true;
    }
    on_border[0] = false;
    let mut zone: Vec<bool> = lb.iter().map(|&l| on_border[l as usize]).collect();
    if prm.pockets {
        let core: Vec<bool> = d.iter().map(|&v| v < t_core).collect();
        let (lc, sc) = label(&core, w, h);
        for p in 0..n {
            if lc[p] != 0 && sc[lc[p] as usize] >= min_pocket {
                zone[p] = true;
            }
        }
    }
    let zone = dilate_cross(&zone, w, h, band);
    // most foreground-like neighbour: max of (round(d*4096) << 32) + index (index fits 32 bits)
    let key: Vec<i64> = (0..n)
        .map(|p| (d[p] * 4096.0).round_ties_even() as i64 * (1i64 << 32) + p as i64)
        .collect();
    let best = max_filter(&key, w, h, win);
    let mut alpha = vec![0f32; n];
    let mut rgb = vec![0f32; n * 3];
    alpha
        .par_iter_mut()
        .zip(rgb.par_chunks_mut(3))
        .enumerate()
        .for_each(|(p, (al, px))| {
            let q = (best[p] % (1i64 << 32)) as usize;
            let fb = [
                img[q * 3] - bc[0],
                img[q * 3 + 1] - bc[1],
                img[q * 3 + 2] - bc[2],
            ];
            let pb = [
                img[p * 3] - bc[0],
                img[p * 3 + 1] - bc[1],
                img[p * 3 + 2] - bc[2],
            ];
            let num = pb[0] * fb[0] + pb[1] * fb[1] + pb[2] * fb[2];
            let den = (fb[0] * fb[0] + fb[1] * fb[1] + fb[2] * fb[2]).max(1e-6);
            let mut a = (num / den).clamp(0.0, 1.0);
            // minimum alpha that keeps the un-mixed colour inside [0,1] (colour-to-alpha):
            // a pixel that is not a mix of bg and F (black outline on navy) stays opaque
            let mut am = f32::NEG_INFINITY;
            for c in 0..3 {
                let up = (img[p * 3 + c] - bc[c]) / (1.0 - bc[c]).max(1e-6);
                let dn = (bc[c] - img[p * 3 + c]) / bc[c].max(1e-6);
                am = am.max(up.max(dn));
            }
            a = a.max(am.clamp(0.0, 1.0));
            if d[p] < t_core {
                a = 0.0;
            }
            if !zone[p] {
                a = 1.0;
            }
            if a < 0.04 {
                a = 0.0;
            }
            *al = a;
            for c in 0..3 {
                let v = (img[p * 3 + c] - (1.0 - a) * bc[c]) / a.max(1e-3);
                px[c] = v.clamp(0.0, 1.0);
            }
        });
    BgResult { rgb, alpha, bg: bc }
}

// ---------------------------------------------------------------- "pintar" (smart)

/// the image border is a smooth background (a photo of a print on paper, a lighting
/// gradient, a vignette, two colours fading into each other): neighbouring border
/// pixels differ little, even where the colour drifts along the border. A border that
/// runs through artwork (a full-bleed design) is not
pub fn has_smooth_border(img: &[f32], w: usize, h: usize) -> bool {
    if w < 8 || h < 8 {
        return false;
    }
    let ring: Vec<usize> = (0..w)
        .chain((1..h).map(|y| y * w + w - 1))
        .chain((0..w - 1).rev().map(|x| (h - 1) * w + x))
        .chain((1..h - 1).rev().map(|y| y * w))
        .collect();
    // compare pixels 3 apart along the ring (JPEG / grain noise is not an edge)
    let steps = ring.len().saturating_sub(3);
    let calm = (0..steps)
        .filter(|&i| {
            let (p, q) = (ring[i], ring[i + 3]);
            (0..3).map(|c| (img[p * 3 + c] - img[q * 3 + c]).powi(2)).sum::<f32>().sqrt() < 0.06
        })
        .count();
    calm as f32 >= 0.92 * steps.max(1) as f32
}

/// background removal for uneven backgrounds: lighting gradients, vignettes, shadows,
/// paper / fabric texture, JPEG noise, two colours. Instead of one background colour it
/// keeps a smooth map of the local background colour (per cell, filled in from the
/// pixels found to be background, refined in a few passes); a pixel is background when
/// it is close to the background around it and connected to the border. Only pixels that
/// are clearly background update the map, so a soft gradient of the design (a glow, a
/// shaded sphere) does not drag the map into the design. The tolerance follows the
/// noise of the background. Small specks left in the background are removed, enclosed
/// background areas (letter holes) with `pockets`, and the edges are unmixed against
/// the local background colour (no halo of the old background).
pub fn remove_bg_smart(img: &[f32], w: usize, h: usize, tolerance: Option<f32>, pockets: bool) -> BgResult {
    use crate::sablon::{lin, oklab};
    let n = w * h;
    let lab: Vec<[f32; 3]> = (0..n).into_par_iter().map(|p| oklab([img[p * 3], img[p * 3 + 1], img[p * 3 + 2]].map(lin))).collect();
    let dist = |a: [f32; 3], b: [f32; 3]| ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt();
    let border: Vec<usize> = (0..w).chain((h - 1) * w..n).chain((0..h).map(|y| y * w)).chain((0..h).map(|y| y * w + w - 1)).collect();
    let bc = [0, 1, 2].map(|c| median(border.iter().map(|&p| img[p * 3 + c]).collect()));
    // the background decision looks at a lightly smoothed image (5 x 5 mean): paper /
    // fabric grain and JPEG noise do not stop the flood; the edges are matted on the
    // full image below
    let labs: Vec<[f32; 3]> = {
        let r = 2usize;
        let mut hz = vec![[0f32; 3]; n];
        hz.par_chunks_mut(w).enumerate().for_each(|(y, row)| {
            for (x, o) in row.iter_mut().enumerate() {
                let (a, b) = (x.saturating_sub(r), (x + r).min(w - 1));
                let mut acc = [0f32; 3];
                for xx in a..=b {
                    let c = lab[y * w + xx];
                    for k in 0..3 {
                        acc[k] += c[k];
                    }
                }
                *o = acc.map(|v| v / (b - a + 1) as f32);
            }
        });
        (0..n)
            .into_par_iter()
            .map(|p| {
                let (x, y) = (p % w, p / w);
                let (a, b) = (y.saturating_sub(r), (y + r).min(h - 1));
                let mut acc = [0f32; 3];
                for yy in a..=b {
                    let c = hz[yy * w + x];
                    for k in 0..3 {
                        acc[k] += c[k];
                    }
                }
                acc.map(|v| v / (b - a + 1) as f32)
            })
            .collect()
    };
    // texture of the background: how far border pixels lie from the smoothed border
    let noise = median(border.iter().map(|&p| dist(lab[p], labs[p])).collect());
    // tolerance (OKLab): from the noise of the background (the map already follows
    // gradients, so no wide tolerance is needed); a tolerance set by hand (RGB distance,
    // about 2.5x OKLab) when given
    let tol = match tolerance {
        Some(t) => (t * 0.4).clamp(0.01, 0.15),
        None => (2.5 * noise).clamp(0.035, 0.09),
    };
    let sure = 0.5 * tol;
    // cells of the background map
    let cs = (w.min(h) / 40).clamp(8, 48);
    let (gw, gh) = (w.div_ceil(cs), h.div_ceil(cs));
    let mut bgm = vec![false; n];
    for &p in &border {
        bgm[p] = true;
    }
    // first the cells: a cell is background when it is uniform (no edge of the design in
    // it) and close to a neighbouring background cell, starting from the border cells.
    // A slow lighting gradient is crossed cell by cell in one go; a design gradient (a
    // glow) changes far more from cell to cell and stops it
    {
        let mut stat = vec![([0f64; 3], 0u32); gw * gh];
        for p in 0..n {
            let i = (p / w / cs) * gw + (p % w) / cs;
            for k in 0..3 {
                stat[i].0[k] += labs[p][k] as f64;
            }
            stat[i].1 += 1;
        }
        let mean: Vec<[f32; 3]> = stat.iter().map(|s| s.0.map(|v| (v / s.1.max(1) as f64) as f32)).collect();
        let mut dev = vec![(0f64, 0u32); gw * gh];
        for p in 0..n {
            let i = (p / w / cs) * gw + (p % w) / cs;
            dev[i].0 += dist(labs[p], mean[i]) as f64;
            dev[i].1 += 1;
        }
        let uniform: Vec<bool> = dev.iter().map(|d| (d.0 / d.1.max(1) as f64) as f32 <= (0.35 * tol).max(1.5 * noise)).collect();
        let step = 0.6 * tol;
        let mut ok = vec![false; gw * gh];
        let mut stack: Vec<usize> = Vec::new();
        for cy in 0..gh {
            for cx in 0..gw {
                let i = cy * gw + cx;
                if (cx == 0 || cy == 0 || cx == gw - 1 || cy == gh - 1) && uniform[i] {
                    ok[i] = true;
                    stack.push(i);
                }
            }
        }
        while let Some(i) = stack.pop() {
            let (cx, cy) = (i % gw, i / gw);
            for (dx, dy) in [(-1i64, 0i64), (1, 0), (0, -1), (0, 1)] {
                let (nx, ny) = (cx as i64 + dx, cy as i64 + dy);
                if nx < 0 || ny < 0 || nx >= gw as i64 || ny >= gh as i64 {
                    continue;
                }
                let j = ny as usize * gw + nx as usize;
                if !ok[j] && uniform[j] && dist(mean[i], mean[j]) < step {
                    ok[j] = true;
                    stack.push(j);
                }
            }
        }
        for p in 0..n {
            let i = (p / w / cs) * gw + (p % w) / cs;
            if ok[i] && dist(labs[p], mean[i]) < tol {
                bgm[p] = true;
            }
        }
    }
    let mut field_rgb = vec![[0f32; 3]; gw * gh];
    let mut field_lab = vec![[0f32; 3]; gw * gh];
    let mut known = vec![false; gw * gh];
    // the map at a pixel: bilinear between cell centres
    let at = |f: &[[f32; 3]], x: usize, y: usize| -> [f32; 3] {
        let fx = ((x as f32 + 0.5) / cs as f32 - 0.5).clamp(0.0, (gw - 1) as f32);
        let fy = ((y as f32 + 0.5) / cs as f32 - 0.5).clamp(0.0, (gh - 1) as f32);
        let (x0, y0) = (fx.floor() as usize, fy.floor() as usize);
        let (x1, y1) = ((x0 + 1).min(gw - 1), (y0 + 1).min(gh - 1));
        let (tx, ty) = (fx - x0 as f32, fy - y0 as f32);
        let g = |cx: usize, cy: usize| f[cy * gw + cx];
        let (a, b, c, d) = (g(x0, y0), g(x1, y0), g(x0, y1), g(x1, y1));
        [0, 1, 2].map(|k| (a[k] * (1.0 - tx) + b[k] * tx) * (1.0 - ty) + (c[k] * (1.0 - tx) + d[k] * tx) * ty)
    };
    let mut zone = vec![false; n];
    let mut last = 0usize;
    let mut d: Vec<f32>;
    // passes until the background stops growing (the map follows a gradient a little
    // further each time)
    for pass in 0..12 {
        // 1. the map from the confident background pixels found so far (first pass: the
        //    border); cells without any: filled in from their neighbours
        let mut sum = vec![([0f64; 3], 0u32); gw * gh];
        // only background well away from the design (6 px) updates the map: the faint
        // tail of a glow next to it must not pull the map towards the design colour
        let inner: Vec<u8> = if pass > 0 {
            let m: Vec<u8> = bgm.iter().map(|&b| b as u8).collect();
            crate::filters::min_filter(&m, w, h, 13)
        } else {
            Vec::new()
        };
        for p in 0..n {
            if !bgm[p] || (pass > 0 && inner[p] == 0) {
                continue;
            }
            let (x, y) = (p % w, p / w);
            if pass > 0 {
                let fl = at(&field_lab, x, y);
                if dist(labs[p], fl) > sure {
                    continue;
                }
            }
            let s = &mut sum[(y / cs) * gw + x / cs];
            for k in 0..3 {
                s.0[k] += img[p * 3 + k] as f64;
            }
            s.1 += 1;
        }
        let mut have: Vec<bool> = sum.iter().map(|s| s.1 >= 4).collect();
        for (i, s) in sum.iter().enumerate() {
            if have[i] {
                field_rgb[i] = s.0.map(|v| (v / s.1 as f64) as f32);
            } else if pass > 0 && known[i] {
                have[i] = true; // keep the previous estimate
            }
        }
        // fill the unknown cells: repeatedly the mean of known neighbours
        let mut todo: Vec<usize> = (0..gw * gh).filter(|&i| !have[i]).collect();
        while !todo.is_empty() {
            let mut next = Vec::new();
            let mut set = Vec::new();
            for &i in &todo {
                let (cx, cy) = (i % gw, i / gw);
                let mut acc = ([0f32; 3], 0f32);
                for (dx, dy) in [(-1i64, 0i64), (1, 0), (0, -1), (0, 1), (-1, -1), (1, 1), (-1, 1), (1, -1)] {
                    let (nx, ny) = (cx as i64 + dx, cy as i64 + dy);
                    if nx < 0 || ny < 0 || nx >= gw as i64 || ny >= gh as i64 {
                        continue;
                    }
                    let j = ny as usize * gw + nx as usize;
                    if have[j] {
                        for k in 0..3 {
                            acc.0[k] += field_rgb[j][k];
                        }
                        acc.1 += 1.0;
                    }
                }
                if acc.1 > 0.0 {
                    set.push((i, acc.0.map(|v| v / acc.1)));
                } else {
                    next.push(i);
                }
            }
            if set.is_empty() {
                break;
            }
            for (i, c) in set {
                field_rgb[i] = c;
                have[i] = true;
            }
            todo = next;
        }
        known = have;
        // a little smoothing of the map (the background changes slowly)
        let raw = field_rgb.clone();
        for cy in 0..gh {
            for cx in 0..gw {
                let mut acc = ([0f32; 3], 0f32);
                for (dx, dy, wt) in [(0i64, 0i64, 4.0f32), (-1, 0, 1.0), (1, 0, 1.0), (0, -1, 1.0), (0, 1, 1.0)] {
                    let (nx, ny) = (cx as i64 + dx, cy as i64 + dy);
                    if nx < 0 || ny < 0 || nx >= gw as i64 || ny >= gh as i64 {
                        continue;
                    }
                    let c = raw[ny as usize * gw + nx as usize];
                    for k in 0..3 {
                        acc.0[k] += wt * c[k];
                    }
                    acc.1 += wt;
                }
                field_rgb[cy * gw + cx] = acc.0.map(|v| v / acc.1);
            }
        }
        for i in 0..gw * gh {
            field_lab[i] = oklab(field_rgb[i].map(lin));
        }
        // 2. flood from the border: close to the local background, connected
        d = (0..n).into_par_iter().map(|p| dist(labs[p], at(&field_lab, p % w, p / w))).collect();
        let mut seen = vec![false; n];
        let mut stack: Vec<usize> = border.iter().copied().filter(|&p| d[p] < tol).collect();
        for &p in &stack {
            seen[p] = true;
        }
        while let Some(p) = stack.pop() {
            let (x, y) = (p % w, p / w);
            let mut go = |q: usize| {
                if !seen[q] && d[q] < tol {
                    seen[q] = true;
                    stack.push(q);
                }
            };
            if x > 0 {
                go(p - 1);
            }
            if x + 1 < w {
                go(p + 1);
            }
            if y > 0 {
                go(p - w);
            }
            if y + 1 < h {
                go(p + w);
            }
        }
        bgm = seen;
        let count = bgm.iter().filter(|&&b| b).count();
        let done = pass > 0 && count <= last + n / 2000;
        last = count;
        if done || pass == 11 {
            zone = bgm.clone();
            // enclosed background areas (inside a ring, letter holes): close to the map
            // there (guessed from around them; a stricter test than the flood, so a soft
            // gradient of the design next to them stays)
            if pockets {
                let core: Vec<bool> = d.iter().map(|&v| v < 0.8 * tol).collect();
                let (lc, sc) = label(&core, w, h);
                let min_pocket = (n / 20_000).max(16) as u32;
                for p in 0..n {
                    if lc[p] != 0 && sc[lc[p] as usize] >= min_pocket {
                        zone[p] = true;
                    }
                }
            }
            // specks left in the background: small parts not clearly unlike it
            let fg: Vec<bool> = zone.iter().map(|&z| !z).collect();
            let (lf, sf) = label(&fg, w, h);
            let small = (n / 50_000).max(12) as u32;
            let mut strong = vec![false; sf.len()];
            for p in 0..n {
                if lf[p] != 0 && d[p] > 2.5 * tol {
                    strong[lf[p] as usize] = true;
                }
            }
            for p in 0..n {
                let l = lf[p] as usize;
                if l != 0 && sf[l] < small && !strong[l] {
                    zone[p] = true;
                }
            }
            break;
        }
    }
    // 3. edges: unmix against the local background (as remove_bg_with, with the map)
    let fbg: Vec<[f32; 3]> = (0..n).into_par_iter().map(|p| at(&field_rgb, p % w, p / w)).collect();
    let dl: Vec<f32> = (0..n).into_par_iter().map(|p| dist(lab[p], oklab(fbg[p].map(lin)))).collect();
    // the edge band and how far to look for the design colour: far enough to see the
    // full fade of a soft glow (its tail is close to the background colour)
    let (band, win) = (3usize, 15usize);
    let zone_band = dilate_cross(&zone, w, h, band);
    let key: Vec<i64> = (0..n).map(|p| (dl[p] * 4096.0).round_ties_even() as i64 * (1i64 << 32) + p as i64).collect();
    let best = max_filter(&key, w, h, win);
    let mut alpha = vec![0f32; n];
    let mut rgb = vec![0f32; n * 3];
    // smoothed distance to the map (noise / grain is not a fade)
    let ds: Vec<f32> = (0..n).into_par_iter().map(|p| dist(labs[p], oklab(fbg[p].map(lin)))).collect();
    alpha.par_iter_mut().zip(rgb.par_chunks_mut(3)).enumerate().for_each(|(p, (al, px))| {
        let b = fbg[p];
        if !zone_band[p] {
            *al = 1.0;
            px.copy_from_slice(&img[p * 3..p * 3 + 3]);
            return;
        }
        let q = (best[p] % (1i64 << 32)) as usize;
        let fb = [img[q * 3] - b[0], img[q * 3 + 1] - b[1], img[q * 3 + 2] - b[2]];
        let pb = [img[p * 3] - b[0], img[p * 3 + 1] - b[1], img[p * 3 + 2] - b[2]];
        let num = pb[0] * fb[0] + pb[1] * fb[1] + pb[2] * fb[2];
        let den = (fb[0] * fb[0] + fb[1] * fb[1] + fb[2] * fb[2]).max(1e-6);
        let mut a = (num / den).clamp(0.0, 1.0);
        let mut am = f32::NEG_INFINITY;
        for c in 0..3 {
            let up = (img[p * 3 + c] - b[c]) / (1.0 - b[c]).max(1e-6);
            let dn = (b[c] - img[p * 3 + c]) / b[c].max(1e-6);
            am = am.max(up.max(dn));
        }
        a = a.max(am.clamp(0.0, 1.0));
        // no design colour nearby (only background around): nothing; the colour of the
        // background itself (within half the tolerance, smoothed): nothing. Otherwise the
        // unmixed opacity, so the tail of a glow keeps its fade
        if dl[q] < tol || ds[p] < sure {
            a = 0.0;
        }
        if !zone[p] {
            // inside the design: a pixel unlike the background stays opaque
            if ds[p] >= tol {
                a = 1.0;
            }
        }
        if a < 0.04 {
            a = 0.0;
        }
        *al = a;
        for c in 0..3 {
            px[c] = ((img[p * 3 + c] - (1.0 - a) * b[c]) / a.max(1e-3)).clamp(0.0, 1.0);
        }
    });
    BgResult { rgb, alpha, bg: bc }
}
