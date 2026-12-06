//! DTF-specific screening: FM clusters of the minimum printable size, the per-shape
//! safe AM tone zone, the hybrid channel screen, automatic tone calibration and the
//! final clean-up. Port of prototype/studiozea_ref.py.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

use rayon::prelude::*;

use crate::filters::{
    feature_transform, label, max_filter, min_filter, small_components, uniform_filter1d, UniformCols,
};
use crate::noise::blue_noise;
use crate::screen::{threshold_tile, Grid, Shape};

pub const MIN_DOT_MM: f64 = 0.15;

/// edge of the smallest FM cluster (300 dpi -> 2 px, 600 dpi -> 4 px)
pub fn mindot_px(dpi: f64) -> usize {
    ((MIN_DOT_MM * dpi / 25.4).ceil() as usize).max(1)
}

/// smallest island / hole kept (300 dpi -> 3 px, 600 dpi -> 10 px)
pub fn minarea_px(dpi: f64) -> u32 {
    let r = MIN_DOT_MM / 2.0 * dpi / 25.4;
    ((std::f64::consts::PI * (r * r)).round_ties_even() as u32).max(3)
}

/// FM: k x k clusters, blue-noise threshold on the k x k block means
pub fn fm_bits(t: &[f32], w: usize, h: usize, dpi: f64) -> Vec<bool> {
    fm_bits_at(t, w, h, dpi, 0, 0)
}

/// `fm_bits` for a window whose top-left pixel is (ox, oy) in the full print.
/// ox and oy must be multiples of `mindot_px(dpi)` so the k x k blocks line up.
pub fn fm_bits_at(t: &[f32], w: usize, h: usize, dpi: f64, ox: usize, oy: usize) -> Vec<bool> {
    let k = mindot_px(dpi);
    expand_blocks(&fm_blocks_at(t, w, h, dpi, ox, oy), w, h, k)
}

/// the k x k block bits of `fm_bits_at` (ceil(w/k) x ceil(h/k), row-major)
pub fn fm_blocks_at(t: &[f32], w: usize, h: usize, dpi: f64, ox: usize, oy: usize) -> Vec<bool> {
    let k = mindot_px(dpi);
    debug_assert!(ox.is_multiple_of(k) && oy.is_multiple_of(k), "window origin must be block aligned");
    let (obx, oby) = (ox / k, oy / k);
    let bw = w.div_ceil(k);
    let bn = blue_noise();
    let p = block_means(t, w, h, k);
    p.par_iter().enumerate().map(|(bi, &v)| v > bn.at(bi % bw + obx, bi / bw + oby)).collect()
}

/// k x k block means of a w x h plane (edge blocks repeat the edge pixels, like
/// numpy.pad(mode='edge') + mean), row-major, ceil(w/k) x ceil(h/k)
pub fn block_means(t: &[f32], w: usize, h: usize, k: usize) -> Vec<f32> {
    let bh = h.div_ceil(k);
    let bw = w.div_ceil(k);
    let kk = (k * k) as f32;
    (0..bh * bw)
        .into_par_iter()
        .map(|bi| {
            let by = bi / bw;
            let bx = bi % bw;
            let mut acc = 0f32;
            for i in 0..k {
                let y = (by * k + i).min(h - 1);
                let mut row = t[y * w + (bx * k).min(w - 1)];
                for j in 1..k {
                    let x = (bx * k + j).min(w - 1);
                    row += t[y * w + x];
                }
                acc += row;
            }
            acc / kk
        })
        .collect()
}

/// block bits -> pixel bits
fn expand_blocks(blocks: &[bool], w: usize, h: usize, k: usize) -> Vec<bool> {
    let bw = w.div_ceil(k);
    let mut out = vec![false; w * h];
    out.par_chunks_mut(w).enumerate().for_each(|(y, row)| {
        let by = y / k;
        for (x, o) in row.iter_mut().enumerate() {
            *o = blocks[by * bw + x / k];
        }
    });
    out
}

/// Bayer 8 x 8 threshold ((rank + 0.5) / 64), row-major
fn bayer8() -> &'static [f32; 64] {
    static B: OnceLock<[f32; 64]> = OnceLock::new();
    B.get_or_init(|| {
        let mut m = vec![0usize];
        let mut n = 1;
        while n < 8 {
            let mut next = vec![0usize; 4 * n * n];
            for y in 0..n {
                for x in 0..n {
                    let v = 4 * m[y * n + x];
                    next[y * 2 * n + x] = v;
                    next[y * 2 * n + x + n] = v + 2;
                    next[(y + n) * 2 * n + x] = v + 3;
                    next[(y + n) * 2 * n + x + n] = v + 1;
                }
            }
            m = next;
            n *= 2;
        }
        let mut out = [0f32; 64];
        for (o, &r) in out.iter_mut().zip(&m) {
            *o = ((r as f64 + 0.5) / 64.0) as f32;
        }
        out
    })
}

/// ordered dither (Bayer 8 x 8) on k x k blocks (port of `bayer_bits`)
pub fn bayer_bits_at(t: &[f32], w: usize, h: usize, dpi: f64, ox: usize, oy: usize) -> Vec<bool> {
    let k = mindot_px(dpi);
    let (obx, oby) = (ox / k, oy / k);
    let bw = w.div_ceil(k);
    let bm = bayer8();
    let p = block_means(t, w, h, k);
    let blocks: Vec<bool> = p
        .par_iter()
        .enumerate()
        .map(|(bi, &v)| v > bm[((bi / bw + oby) % 8) * 8 + (bi % bw + obx) % 8])
        .collect();
    expand_blocks(&blocks, w, h, k)
}

/// error diffusion tile and warm-up in blocks (see `ed_bits_at`)
pub const ED_TILE: usize = 32;
pub const ED_WARM: usize = 16;
/// threshold 0.5 +- ED_JITTER / 2 by the blue-noise tile (no worms, no tile seams)
pub const ED_JITTER: f64 = 0.4;

/// Floyd-Steinberg error diffusion (serpentine, f64) on k x k blocks, per tile of
/// ED_TILE blocks of the absolute block grid after ED_WARM blocks of warm-up above and
/// on both sides: a window with (ED_TILE + ED_WARM + 2) blocks of halo gives the same
/// dots as the full print. Port of `ed_bits`.
pub fn ed_bits_at(t: &[f32], w: usize, h: usize, dpi: f64, ox: usize, oy: usize) -> Vec<bool> {
    let k = mindot_px(dpi);
    let (bx0, by0) = (ox / k, oy / k);
    let bw = w.div_ceil(k);
    let bh = h.div_ceil(k);
    let p = block_means(t, w, h, k);
    let bn = blue_noise();
    let (tt, m) = (ED_TILE, ED_WARM);
    let tiles: Vec<(usize, usize)> = (by0 / tt..=(by0 + bh - 1) / tt)
        .flat_map(|ty| (bx0 / tt..=(bx0 + bw - 1) / tt).map(move |tx| (ty, tx)))
        .collect();
    let parts: Vec<Vec<(usize, bool)>> = tiles
        .par_iter()
        .map(|&(ty, tx)| {
            let r0 = (ty * tt).saturating_sub(m).max(by0);
            let r1 = (ty * tt + tt).min(by0 + bh);
            let c0 = (tx * tt).saturating_sub(m).max(bx0);
            let c1 = (tx * tt + tt + m).min(bx0 + bw);
            let mut res = Vec::new();
            if r1 <= r0 || c1 <= c0 {
                return res;
            }
            let nw = c1 - c0;
            let mut v: Vec<Vec<f64>> = (r0..r1)
                .map(|r| (c0..c1).map(|c| p[(r - by0) * bw + (c - bx0)] as f64).collect())
                .collect();
            for i in 0..r1 - r0 {
                let r = r0 + i;
                let ltr = r % 2 == 0;
                let (cur, rest) = v.split_at_mut(i + 1);
                let row = &mut cur[i];
                let mut nxt = rest.first_mut();
                for s in 0..nw {
                    let j = if ltr { s } else { nw - 1 - s };
                    let c = c0 + j;
                    let old = row[j];
                    let on = old > 0.5 + ED_JITTER * (bn.at(c, r) as f64 - 0.5);
                    let e = old - if on { 1.0 } else { 0.0 };
                    if c >= tx * tt && c < tx * tt + tt && r >= ty * tt {
                        res.push(((r - by0) * bw + (c - bx0), on));
                    }
                    let fwd = if ltr { j + 1 } else { j.wrapping_sub(1) };
                    let back = if ltr { j.wrapping_sub(1) } else { j + 1 };
                    if fwd < nw {
                        row[fwd] += e * 0.4375;
                    }
                    if let Some(n) = nxt.as_deref_mut() {
                        if back < nw {
                            n[back] += e * 0.1875;
                        }
                        n[j] += e * 0.3125;
                        if fwd < nw {
                            n[fwd] += e * 0.0625;
                        }
                    }
                }
            }
            res
        })
        .collect();
    let mut blocks = vec![false; bw * bh];
    for part in parts {
        for (i, on) in part {
            blocks[i] = on;
        }
    }
    expand_blocks(&blocks, w, h, k)
}

/// halo (print px) that error diffusion needs around a window
pub fn ed_halo(dpi: f64) -> usize {
    (ED_TILE + ED_WARM + 2) * mindot_px(dpi)
}

/// interlock: outside the printable AM zone [lo, hi] the tone jumps to nothing / the
/// smallest printable dot, and to the smallest printable hole / solid (port of
/// `interlock_snap`), so no FM speckles: every dot keeps the same neat shape
pub fn interlock_snap(t: &[f32], lo: f64, hi: f64) -> Vec<f32> {
    // numpy compares a float32 array with a Python float in float32
    let (lo32, lo2, hi32, hi2) = (lo as f32, (lo / 2.0) as f32, hi as f32, ((1.0 + hi) / 2.0) as f32);
    t.iter()
        .map(|&v| {
            let v = if v < lo32 { if v < lo2 { 0.0 } else { lo32 } } else { v };
            if v > hi32 {
                if v > hi2 { 1.0 } else { hi32 }
            } else {
                v
            }
        })
        .collect()
}

/// numpy.linspace(start, stop, num) in f64 (endpoint included)
pub fn linspace(start: f64, stop: f64, num: usize) -> Vec<f64> {
    let div = (num - 1) as f64;
    let step = (stop - start) / div;
    let mut y: Vec<f64> = (0..num).map(|i| i as f64 * step + start).collect();
    if num > 1 {
        y[num - 1] = stop;
    }
    y
}

/// numpy.interp(x, xp, fp) (xp strictly increasing)
pub fn interp(x: f64, xp: &[f64], fp: &[f64]) -> f64 {
    let n = xp.len();
    if x > xp[n - 1] {
        return fp[n - 1];
    }
    if x < xp[0] {
        return fp[0];
    }
    let j = xp.partition_point(|&v| v <= x) - 1;
    if j == n - 1 || xp[j] == x {
        return fp[j];
    }
    let slope = (fp[j + 1] - fp[j]) / (xp[j + 1] - xp[j]);
    slope * (x - xp[j]) + fp[j]
}

type ZoneKey = (u64, u64, u64, Shape, Grid, bool);
fn zone_cache() -> &'static Mutex<HashMap<ZoneKey, (f64, f64)>> {
    static C: OnceLock<Mutex<HashMap<ZoneKey, (f64, f64)>>> = OnceLock::new();
    C.get_or_init(|| Mutex::new(HashMap::new()))
}

fn tiny_frac(m: &[bool], n: usize, amin: u32) -> f64 {
    let (lab, sizes) = label(m, n, n);
    if sizes.len() <= 1 {
        return 0.0;
    }
    let mut small_px = 0u64;
    for &l in &lab {
        if l != 0 && sizes[l as usize] < amin {
            small_px += 1;
        }
    }
    let total = m.iter().filter(|&&b| b).count() as u64;
    small_px as f64 / total.max(1) as f64
}

/// tone range in which the AM screen makes only printable islands/holes
pub fn safe_zone(dpi: f64, lpi: f64, deg: f64, shape: Shape, grid: Grid) -> (f64, f64) {
    tone_zone(dpi, lpi, deg, shape, grid, false)
}

/// `safe_zone` where a tone at which the screen prints no dot at all, or no hole, does
/// not count as printable either. With one cell per screen tile (35 LPI at 300 dpi) the
/// first tone tested has no dot yet, so `safe_zone` gives the whole range to AM and the
/// clean-up then removes every dot below the minimum area (the light end of a gradient
/// lost, up to ~4 % coverage). The zone of the precise tone (`render::Tone::Presisi`)
pub fn printable_zone(dpi: f64, lpi: f64, deg: f64, shape: Shape, grid: Grid) -> (f64, f64) {
    tone_zone(dpi, lpi, deg, shape, grid, true)
}

fn tone_zone(dpi: f64, lpi: f64, deg: f64, shape: Shape, grid: Grid, strict: bool) -> (f64, f64) {
    let key = (dpi.to_bits(), lpi.to_bits(), deg.to_bits(), shape, grid, strict);
    if let Some(z) = zone_cache().lock().unwrap().get(&key) {
        return *z;
    }
    let tile = threshold_tile(dpi, lpi, deg, shape, grid);
    let n = ((6.0 * dpi / lpi) as usize + 64).min(1024);
    let tt: Vec<f64> = (0..n * n).map(|p| tile.at(p % n, p / n) as f64).collect();
    let amin = minarea_px(dpi);
    let levels = linspace(0.005, 0.995, 100);
    let ok: Vec<bool> = levels
        .par_iter()
        .map(|&t| {
            let b: Vec<bool> = tt.iter().map(|&v| t > v).collect();
            let nb: Vec<bool> = b.iter().map(|&v| !v).collect();
            if strict && !(b.contains(&true) && nb.contains(&true)) {
                return false;
            }
            tiny_frac(&b, n, amin).max(tiny_frac(&nb, n, amin)) <= 0.02
        })
        .collect();
    let z = match (ok.iter().position(|&v| v), ok.iter().rposition(|&v| v)) {
        (Some(a), Some(b)) => (levels[a], levels[b]),
        _ => (0.5, 0.5),
    };
    let mut c = zone_cache().lock().unwrap();
    // bounded: experimenting with many LPI / angles must not grow it for ever
    if c.len() >= 256 {
        c.clear();
    }
    c.insert(key, z);
    z
}

/// one channel: ranked AM screen, FM outside the printable tone zone
pub fn channel(
    t: &[f32],
    w: usize,
    h: usize,
    dpi: f64,
    lpi: f64,
    deg: f64,
    shape: Shape,
    grid: Grid,
    hybrid: bool,
) -> Vec<bool> {
    channel_at(t, w, h, 0, 0, dpi, lpi, deg, shape, grid, hybrid)
}

/// `channel` for a window at (ox, oy) of the full print (block aligned, see fm_bits_at)
#[allow(clippy::too_many_arguments)]
pub fn channel_at(
    t: &[f32],
    w: usize,
    h: usize,
    ox: usize,
    oy: usize,
    dpi: f64,
    lpi: f64,
    deg: f64,
    shape: Shape,
    grid: Grid,
    hybrid: bool,
) -> Vec<bool> {
    let zone = hybrid.then(|| safe_zone(dpi, lpi, deg, shape, grid));
    channel_zone_at(t, w, h, ox, oy, dpi, lpi, deg, shape, grid, zone)
}

/// `channel_at` with the AM tone zone given: FM where the local mean is outside it
/// (None = AM everywhere)
#[allow(clippy::too_many_arguments)]
pub fn channel_zone_at(
    t: &[f32],
    w: usize,
    h: usize,
    ox: usize,
    oy: usize,
    dpi: f64,
    lpi: f64,
    deg: f64,
    shape: Shape,
    grid: Grid,
    zone: Option<(f64, f64)>,
) -> Vec<bool> {
    let tile = threshold_tile(dpi, lpi, deg, shape, grid);
    let mut am = vec![false; w * h];
    am.par_chunks_mut(w.max(1)).enumerate().for_each(|(y, row)| {
        let mut th = vec![0f32; w];
        tile.row(ox, y + oy, &mut th);
        for (x, o) in row.iter_mut().enumerate() {
            *o = t[y * w + x] > th[x];
        }
    });
    let Some((lo, hi)) = zone else {
        return am;
    };
    let (lo, hi) = (lo as f32, hi as f32);
    if w == 0 || h == 0 {
        return am;
    }
    // outside the printable tone zone (local mean over a cell) FM instead of AM; the
    // local mean row by row, never as a whole float image
    let cols = UniformCols::new(t, w, h, ((dpi / lpi) as usize).max(3));
    // the FM bits per k x k block (as `fm_bits_at`, not expanded to pixels)
    let k = mindot_px(dpi);
    let bw = w.div_ceil(k);
    let fm = fm_blocks_at(t, w, h, dpi, ox, oy);
    am.par_chunks_mut(w).enumerate().for_each_init(
        || (vec![0f32; w], Vec::new(), Vec::new()),
        |(ts, line, buf), (y, row)| {
            cols.row_with(y, ts, line, buf);
            let fb = &fm[(y / k) * bw..(y / k + 1) * bw];
            for (x, o) in row.iter_mut().enumerate() {
                if ts[x] < lo || ts[x] > hi {
                    *o = fb[x / k];
                }
            }
        },
    );
    am
}

/// the precise tone's cell screen: outside the printable AM zone [lo, hi] a halftone
/// cell holds the smallest printable dot or nothing (the smallest printable hole or
/// solid), chosen per cell by blue noise so the share of cells keeps the tone (instead
/// of `interlock_snap`'s rounding, or dots too small to hold). Every dot keeps the same
/// neat shape. In place; (ox, oy) = window origin in the print. Planes screened on the
/// same lattice (same angle, LPI, grid and origin) get the same choice per cell: a
/// lighter tone's dots are a subset of a darker one's, so dots stay nested (dot on dot)
/// as with plain AM
#[allow(clippy::too_many_arguments)]
pub fn cell_dither(t: &mut [f32], w: usize, ox: usize, oy: usize, dpi: f64, lpi: f64, deg: f64, grid: Grid, lo: f64, hi: f64) {
    let (p, q, n) = crate::screen::rational_grid(dpi, lpi, deg, grid);
    let s = p * p + q * q;
    let bn = blue_noise();
    let (lo, hi) = (lo as f32, hi as f32);
    t.par_chunks_mut(w.max(1)).enumerate().for_each(|(y, row)| {
        for (x, o) in row.iter_mut().enumerate() {
            let v = *o;
            if v < lo || v > hi {
                // the dot (light end) or hole (dark end) of this pixel, by its lattice
                // coordinates as the threshold tile has them: a dot in the middle of its
                // cell, a hole on the cell corner the four cells around it share
                let (xx, yy) = ((x + ox) as i64, (y + oy) as i64);
                let (ci, cj) = ((xx * p + yy * q) * n, (-xx * q + yy * p) * n);
                let (ci, cj) = if v < lo { (ci.div_euclid(s), cj.div_euclid(s)) } else { ((2 * ci + s).div_euclid(2 * s), (2 * cj + s).div_euclid(2 * s)) };
                let r = bn.at(ci.rem_euclid(1 << 20) as usize, cj.rem_euclid(1 << 20) as usize);
                *o = if v < lo {
                    if v / lo.max(1e-6) > r {
                        lo
                    } else {
                        0.0
                    }
                } else if (1.0 - v) / (1.0 - hi).max(1e-6) > r {
                    hi
                } else {
                    1.0
                };
            }
        }
    });
}

type CalKey = (u64, Shape, u64, [u64; 3], Grid, u8);
type Lut = Arc<(Vec<f64>, Vec<f64>)>;
fn cal_cache() -> &'static Mutex<HashMap<CalKey, Lut>> {
    static C: OnceLock<Mutex<HashMap<CalKey, Lut>>> = OnceLock::new();
    C.get_or_init(|| Mutex::new(HashMap::new()))
}

/// measured tone -> coverage curve (AM + FM zones, no clean-up), inverted.
/// Returns (lut_t, inv) both as f64 copies of the f32 values numpy holds.
pub fn calib_curve(lpi: f64, shape: Shape, dpi: f64, angles: [f64; 3], grid: Grid) -> Lut {
    calib_curve_with(lpi, shape, dpi, angles, grid, false)
}

/// `calib_curve`, or with `exact` (the precise tone) the screen with the printable zone
/// (`printable_zone`) and the coverage measured after the clean-up (islands and holes
/// below the minimum area), as it prints
pub fn calib_curve_with(lpi: f64, shape: Shape, dpi: f64, angles: [f64; 3], grid: Grid, exact: bool) -> Lut {
    let key = (
        lpi.to_bits(),
        shape,
        dpi.to_bits(),
        angles.map(f64::to_bits),
        grid,
        exact as u8,
    );
    if let Some(l) = cal_cache().lock().unwrap().get(&key) {
        return l.clone();
    }
    let k = ((dpi as usize) / 300).max(1);
    // enough cells for big dots (low LPI); unchanged for the usual sizes
    let cell = dpi / lpi;
    let (w, h) = ((2048 * k).max((64.0 * cell).ceil() as usize), (96 * k).max((4.0 * cell).ceil() as usize));
    let t32: Vec<f32> = linspace(0.0, 1.0, w).iter().map(|&v| v as f32).collect();
    let ramp: Vec<f32> = (0..w * h).map(|p| t32[p % w]).collect();
    let fsize = (31usize).max((4.0 * dpi / lpi) as usize);
    let covs: Vec<Vec<f32>> = (0..3)
        .map(|c| {
            let b = if exact {
                let zone = printable_zone(dpi, lpi, angles[c], shape, grid);
                let mut b = channel_zone_at(&ramp, w, h, 0, 0, dpi, lpi, angles[c], shape, grid, Some(zone));
                clean_bits(&mut b, w, h, dpi);
                b
            } else {
                channel(&ramp, w, h, dpi, lpi, angles[c], shape, grid, true)
            };
            let mean: Vec<f32> = (0..w)
                .map(|x| {
                    let cnt = (0..h).filter(|&y| b[y * w + x]).count();
                    (cnt as f64 / h as f64) as f32
                })
                .collect();
            uniform_filter1d(&mean, fsize)
        })
        .collect();
    let mut cov: Vec<f32> = (0..w)
        .map(|x| (covs[0][x] + covs[1][x] + covs[2][x]) / 3.0)
        .collect();
    for i in 1..w {
        if cov[i] < cov[i - 1] {
            cov[i] = cov[i - 1];
        }
    }
    cov[0] = 0.0;
    if cov[w - 1] < 1.0 {
        cov[w - 1] = 1.0;
    }
    let xp: Vec<f64> = (0..w).map(|i| cov[i] as f64 + i as f64 * 1e-7).collect();
    let fp: Vec<f64> = t32.iter().map(|&v| v as f64).collect();
    let lut_t: Vec<f64> = linspace(0.0, 1.0, 1025)
        .iter()
        .map(|&v| v as f32 as f64)
        .collect();
    let inv: Vec<f64> = lut_t
        .iter()
        .map(|&x| interp(x, &xp, &fp) as f32 as f64)
        .collect();
    let l = Arc::new((lut_t, inv));
    let mut c = cal_cache().lock().unwrap();
    // bounded (16 KB a curve): many LPI / angles tried must not grow it for ever
    if c.len() >= 64 {
        c.clear();
    }
    c.insert(key, l.clone());
    l
}

pub fn calibrate(
    t: &[f32],
    lpi: f64,
    shape: Shape,
    dpi: f64,
    angles: [f64; 3],
    grid: Grid,
) -> Vec<f32> {
    calibrate_with(t, lpi, shape, dpi, angles, grid, false)
}

/// `calibrate` through `calib_curve_with(.., exact)`
pub fn calibrate_with(t: &[f32], lpi: f64, shape: Shape, dpi: f64, angles: [f64; 3], grid: Grid, exact: bool) -> Vec<f32> {
    let l = calib_curve_with(lpi, shape, dpi, angles, grid, exact);
    let (xp, fp) = (&l.0, &l.1);
    t.par_iter()
        .map(|&v| interp_grid(v as f64, xp, fp) as f32)
        .collect()
}

/// the cell screen of the precise tone (`cell_dither` outside the printable zone, AM
/// inside, then `clean_bits`), measured and inverted: wanted coverage -> tone to screen.
/// In the zone the coverage is measured on a ramp after the clean-up; outside it is
/// linear (a share of the cells holds the zone's smallest dot / hole), so the curve has
/// no noise there. One angle (sablon films: every film of a screen on it)
pub fn calib_curve_cells(lpi: f64, shape: Shape, dpi: f64, deg: f64, grid: Grid) -> Lut {
    let key = (lpi.to_bits(), shape, dpi.to_bits(), [deg.to_bits(); 3], grid, 2u8);
    if let Some(l) = cal_cache().lock().unwrap().get(&key) {
        return l.clone();
    }
    let (lo, hi) = printable_zone(dpi, lpi, deg, shape, grid);
    // printed coverage per tone on a fine grid of 0..1
    const N: usize = 4097;
    let ts = linspace(0.0, 1.0, N);
    let cov: Vec<f64> = if hi - lo < 0.02 {
        // no usable AM zone: the dither alone (keeps the tone)
        ts.clone()
    } else {
        let k = ((dpi as usize) / 300).max(1);
        let cell = dpi / lpi;
        let (w, h) = ((2048 * k).max((64.0 * cell).ceil() as usize), (96 * k).max((4.0 * cell).ceil() as usize));
        let tz: Vec<f32> = linspace(lo, hi, w).iter().map(|&v| v as f32).collect();
        let ramp: Vec<f32> = (0..w * h).map(|p| tz[p % w]).collect();
        let mut b = channel_zone_at(&ramp, w, h, 0, 0, dpi, lpi, deg, shape, grid, None);
        clean_bits(&mut b, w, h, dpi);
        let mean: Vec<f32> = (0..w).map(|x| ((0..h).filter(|&y| b[y * w + x]).count() as f64 / h as f64) as f32).collect();
        let mut c = uniform_filter1d(&mean, (31usize).max((4.0 * cell) as usize));
        for i in 1..w {
            if c[i] < c[i - 1] {
                c[i] = c[i - 1];
            }
        }
        let tz: Vec<f64> = tz.iter().map(|&v| v as f64).collect();
        let cz: Vec<f64> = c.iter().map(|&v| v as f64).collect();
        let (clo, chi) = (cz[0], cz[w - 1]);
        ts.iter()
            .map(|&t| {
                if t < lo {
                    t / lo * clo
                } else if t > hi {
                    1.0 - (1.0 - t) / (1.0 - hi) * (1.0 - chi)
                } else {
                    interp(t, &tz, &cz)
                }
            })
            .collect()
    };
    // strictly increasing for the inversion
    let xp: Vec<f64> = cov.iter().enumerate().map(|(i, &c)| c + i as f64 * 1e-9).collect();
    let lut_t = linspace(0.0, 1.0, 1025);
    let inv: Vec<f64> = lut_t.iter().map(|&x| interp(x, &xp, &ts)).collect();
    let l = Arc::new((lut_t, inv));
    let mut c = cal_cache().lock().unwrap();
    if c.len() >= 64 {
        c.clear();
    }
    c.insert(key, l.clone());
    l
}

/// `calib_curve_cells` applied in place
pub fn calibrate_cells(t: &mut [f32], lpi: f64, shape: Shape, dpi: f64, deg: f64, grid: Grid) {
    let l = calib_curve_cells(lpi, shape, dpi, deg, grid);
    let (xp, fp) = (&l.0, &l.1);
    t.par_iter_mut().for_each(|v| *v = interp_grid(*v as f64, xp, fp) as f32);
}

/// one bit plane: ink islands and holes smaller than the printable minimum (0.15 mm)
/// removed / filled
pub fn clean_bits(b: &mut [bool], w: usize, h: usize, dpi: f64) {
    let amin = minarea_px(dpi);
    let tiny = small_components(b, w, h, amin);
    b.par_iter_mut().zip(tiny.par_iter()).for_each(|(v, &t)| {
        if t {
            *v = false;
        }
    });
    drop(tiny);
    let holes: Vec<bool> = b.par_iter().map(|v| !v).collect();
    let fill = small_components(&holes, w, h, amin);
    b.par_iter_mut().zip(fill.par_iter()).for_each(|(v, &f)| {
        if f {
            *v = true;
        }
    });
}

/// `interp` for the calibration table, whose xp is linspace(0, 1, 1025) (exactly
/// k / 1024): the interval found by index instead of a binary search, then the same
/// arithmetic. Any other table goes through `interp`.
pub(crate) fn interp_grid(x: f64, xp: &[f64], fp: &[f64]) -> f64 {
    const N: usize = 1024;
    if xp.len() != N + 1 || !(0.0..=1.0).contains(&x) {
        return interp(x, xp, fp);
    }
    let j = ((x * N as f64) as usize).min(N);
    debug_assert!(xp[j] <= x && (j == N || xp[j + 1] > x));
    if j == N || xp[j] == x {
        return fp[j];
    }
    let slope = (fp[j + 1] - fp[j]) / (xp[j + 1] - xp[j]);
    slope * (x - xp[j]) + fp[j]
}

/// RGBA image: remove ink islands < min area, fill holes < min area with the nearest
/// ink colour, RGB = 0 under transparency. Alpha stays 0/255.
pub fn clean(o: &mut [u8], w: usize, h: usize, dpi: f64) {
    let amin = minarea_px(dpi);
    let op: Vec<bool> = o.par_chunks(4).map(|px| px[3] == 255).collect();
    let tiny = small_components(&op, w, h, amin);
    let op2: Vec<bool> = op.par_iter().zip(tiny.par_iter()).map(|(&a, &t)| a && !t).collect();
    drop((op, tiny));
    let holes: Vec<bool> = op2.par_iter().map(|&v| !v).collect();
    let fill = small_components(&holes, w, h, amin);
    if !op2.par_iter().any(|&v| v) {
        // no ink at all (only an image smaller than the minimum area can have a hole to
        // fill then): the whole-image transform, as scipy
        if fill.iter().any(|&f| f) {
            let src = o.to_vec();
            let ft = feature_transform(&holes, w, h);
            for p in 0..w * h {
                if fill[p] {
                    // numpy indexing: -1 wraps to the last row / column
                    let fy = ft[p][0].rem_euclid(h as i64) as usize;
                    let fx = ft[p][1].rem_euclid(w as i64) as usize;
                    let q = fy * w + fx;
                    o[p * 4..p * 4 + 3].copy_from_slice(&src[q * 4..q * 4 + 3]);
                }
            }
        }
    } else {
        for (p, q) in fill_sources(&holes, &fill, w, h, amin as usize) {
            o.copy_within(q * 4..q * 4 + 3, p * 4);
        }
    }
    o.par_chunks_mut(4).zip(op2.par_iter().zip(fill.par_iter())).for_each(|(px, (&ink, &f))| {
        if ink || f {
            px[3] = 255;
        } else {
            px.fill(0);
        }
    });
}

/// (fill pixel, the ink pixel whose colour it takes) for every pixel of `fill` (holes
/// of fewer than `amin` pixels in `holes`): the nearest ink pixel as scipy's feature
/// transform of `holes` picks it (ties included), computed in a small window around
/// each hole instead of over the whole image. A hole of fewer than `amin` pixels has
/// ink within `amin` pixels of every pixel, and every site the transform compares for
/// that distance lies inside the hole's bounding box grown by `amin`, so the window
/// gives the same pixel (`fill_sources_equal_whole_image_transform` checks it).
/// The image must have some ink.
fn fill_sources(holes: &[bool], fill: &[bool], w: usize, h: usize, amin: usize) -> Vec<(usize, usize)> {
    const ROWS: usize = 32;
    let parts: Vec<Vec<(usize, usize)>> = (0..h.div_ceil(ROWS))
        .into_par_iter()
        .map(|c| {
            let mut out = Vec::new();
            let mut comp: Vec<usize> = Vec::new();
            for p in c * ROWS * w..((c + 1) * ROWS).min(h) * w {
                if !fill[p] {
                    continue;
                }
                // the hole of p (4-connected, fewer than amin pixels), done once: by the
                // pixel that comes first in it
                comp.clear();
                comp.push(p);
                let mut i = 0;
                let mut first = true;
                while i < comp.len() {
                    let q = comp[i];
                    i += 1;
                    let (x, y) = (q % w, q / w);
                    for r in [(x > 0).then(|| q - 1), (x + 1 < w).then(|| q + 1), (y > 0).then(|| q - w), (y + 1 < h).then(|| q + w)].into_iter().flatten() {
                        if fill[r] && !comp.contains(&r) {
                            if r < p {
                                first = false;
                            }
                            comp.push(r);
                        }
                    }
                }
                if !first {
                    continue;
                }
                let (mut x0, mut y0, mut x1, mut y1) = (w, h, 0, 0);
                for &q in &comp {
                    let (x, y) = (q % w, q / w);
                    x0 = x0.min(x);
                    y0 = y0.min(y);
                    x1 = x1.max(x + 1);
                    y1 = y1.max(y + 1);
                }
                let (wx0, wy0) = (x0.saturating_sub(amin), y0.saturating_sub(amin));
                let (wx1, wy1) = ((x1 + amin).min(w), (y1 + amin).min(h));
                let ww = wx1 - wx0;
                let win: Vec<bool> = (wy0..wy1).flat_map(|y| holes[y * w + wx0..y * w + wx1].iter().copied()).collect();
                let ft = feature_transform(&win, ww, wy1 - wy0);
                for &q in &comp {
                    let [fy, fx] = ft[(q / w - wy0) * ww + q % w - wx0];
                    assert!(fy >= 0 && fx >= 0, "hole without ink nearby");
                    out.push((q, (wy0 + fy as usize) * w + wx0 + fx as usize));
                }
            }
            out
        })
        .collect();
    parts.concat()
}

/// solid ring on hard edges, stray specks just outside removed (per channel bits)
pub fn sharp_edges(tone: &[f32], bits: &mut [bool], w: usize, h: usize, dpi: f64) {
    let band = 2.2f64.max(MIN_DOT_MM * dpi / 25.4 + 0.4);
    let ink: Vec<f32> = tone.par_chunks(3).map(|t| t[0].max(t[1]).max(t[2])).collect();
    let s: Vec<bool> = ink.par_iter().map(|&v| v > 0.5).collect();
    let mx = max_filter(&ink, w, h, 5);
    let mn = min_filter(&ink, w, h, 5);
    // only the distances up to `band` / 3 px matter, and only on hard edges: look for
    // the nearest pixel of the other kind in that disc instead of two whole-image
    // distance transforms (same test as `edt(..) <= r`, see `near_other`)
    let (any_s, any_ns) = (s.par_iter().any(|&v| v), s.par_iter().any(|&v| !v));
    let ring = disc(band);
    let out = disc(3.0);
    bits.par_chunks_mut(3 * w.max(1)).enumerate().for_each(|(y, row)| {
        for x in 0..w {
            let p = y * w + x;
            if mx[p] - mn[p] <= 0.45f32 {
                continue;
            }
            if s[p] {
                if near_other(&s, w, h, x, y, true, any_ns, &ring, band) {
                    for c in 0..3 {
                        row[x * 3 + c] = tone[p * 3 + c] > 0.5;
                    }
                }
            } else if near_other(&s, w, h, x, y, false, any_s, &out, 3.0) {
                row[x * 3..x * 3 + 3].fill(false);
            }
        }
    });
}

/// the offsets (dy, dx) within Euclidean distance `r` (as `edt` measures it), nearest
/// first
fn disc(r: f64) -> Vec<(i64, i64)> {
    let k = r.floor() as i64;
    let mut v: Vec<(i64, i64)> = (-k..=k).flat_map(|dy| (-k..=k).map(move |dx| (dy, dx))).filter(|&(dy, dx)| ((dy as f64) * (dy as f64) + (dx as f64) * (dx as f64)).sqrt() <= r).collect();
    v.sort_by_key(|&(dy, dx)| dy * dy + dx * dx);
    v
}

/// `edt(mask, ..)[p] <= r` for pixel (x, y) of the `this` kind in `s` (mask = pixels
/// equal to `this`): is a pixel of the other kind within `r`? With no pixel of the
/// other kind in the image scipy's transform points at (-1, 0), and so does this
fn near_other(s: &[bool], w: usize, h: usize, x: usize, y: usize, this: bool, any_other: bool, disc: &[(i64, i64)], r: f64) -> bool {
    if !any_other {
        let (dy, dx) = ((-1 - y as i64) as f64, -(x as i64) as f64);
        return (dy * dy + dx * dx).sqrt() <= r;
    }
    disc.iter().any(|&(dy, dx)| {
        let (yy, xx) = (y as i64 + dy, x as i64 + dx);
        yy >= 0 && xx >= 0 && (yy as usize) < h && (xx as usize) < w && s[yy as usize * w + xx as usize] != this
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::filters::edt;

    fn noise(n: usize, seed: u64) -> Vec<f32> {
        let mut s = seed | 1;
        (0..n)
            .map(|_| {
                s ^= s << 13;
                s ^= s >> 7;
                s ^= s << 17;
                (s >> 40) as f32 / (1u64 << 24) as f32
            })
            .collect()
    }

    /// the fill sources of `clean` equal the whole-image feature transform, ties
    /// included (random masks and regular patterns full of equal distances)
    #[test]
    fn fill_sources_equal_whole_image_transform() {
        let mut masks: Vec<(Vec<bool>, usize, usize)> = Vec::new();
        for &(w, h) in &[(5, 4), (40, 30), (128, 96), (301, 17), (17, 301)] {
            for (i, d) in [0.2f32, 0.45, 0.6, 0.75].iter().enumerate() {
                masks.push((noise(w * h, (w * 7 + h + i) as u64).iter().map(|&v| v < *d).collect(), w, h));
            }
            // single holes, 2 px holes and L shapes on a grid: every hole pixel has
            // several equally near ink pixels
            for step in [2usize, 3, 4] {
                masks.push(((0..w * h).map(|p| (p % w) % step == 1 && (p / w) % step == 1).collect(), w, h));
                masks.push(((0..w * h).map(|p| (p % w) % step != 0 && (p / w) % (step + 1) == 2).collect(), w, h));
            }
        }
        for (holes, w, h) in masks {
            for amin in [3u32, 4, 10, 39] {
                let fill = small_components(&holes, w, h, amin);
                if !holes.iter().any(|&v| !v) || !fill.iter().any(|&v| v) {
                    continue;
                }
                let ft = feature_transform(&holes, w, h);
                let mut got = fill_sources(&holes, &fill, w, h, amin as usize);
                got.sort();
                let want: Vec<(usize, usize)> = (0..w * h).filter(|&p| fill[p]).map(|p| (p, ft[p][0] as usize * w + ft[p][1] as usize)).collect();
                assert_eq!(got, want, "{w}x{h} amin {amin}");
            }
        }
    }

    #[test]
    fn interp_grid_equals_interp() {
        let l = calib_curve(35.0, Shape::Bulat, 300.0, [22.5, 67.5, 22.5], Grid::Presisi);
        let (xp, fp) = (&l.0, &l.1);
        assert!(xp.iter().enumerate().all(|(k, &v)| v == k as f64 / 1024.0));
        let mut xs: Vec<f64> = noise(200_000, 5).iter().map(|&v| v as f64).collect();
        xs.extend((0..=4096).map(|k| k as f64 / 4096.0));
        xs.extend([0.0, 1.0, -0.0, 1e-300, 1.0 - 1e-16, 0.5 + 1e-17, f32::EPSILON as f64]);
        for x in xs {
            assert_eq!(interp_grid(x, xp, fp).to_bits(), interp(x, xp, fp).to_bits(), "{x}");
        }
    }

    /// `sharp_edges` with the disc search equals the two whole-image distance
    /// transforms it replaces
    #[test]
    fn sharp_edges_equal_distance_transforms() {
        for &(w, h) in &[(1, 1), (6, 5), (90, 70), (200, 41)] {
            for (i, mode) in ["noise", "blobs", "solid", "empty"].iter().enumerate() {
                let n = w * h;
                let r = noise(n * 3, (n + i) as u64);
                let tone: Vec<f32> = (0..n * 3)
                    .map(|k| {
                        let (x, y) = ((k / 3) % w, (k / 3) / w);
                        match *mode {
                            "noise" => r[k],
                            "blobs" => if ((x / 7 + y / 5) % 3 == 0) ^ (r[k] < 0.1) { 0.9 } else { 0.05 + 0.4 * r[k] },
                            "solid" => 0.6 + 0.4 * r[k],
                            _ => 0.5 * r[k],
                        }
                    })
                    .collect();
                for dpi in [300.0, 600.0] {
                    let bits0: Vec<bool> = noise(n * 3, n as u64 + 99).iter().map(|&v| v < 0.5).collect();
                    let mut a = bits0.clone();
                    sharp_edges(&tone, &mut a, w, h, dpi);
                    // the whole-image version
                    let mut b = bits0.clone();
                    let band = 2.2f64.max(MIN_DOT_MM * dpi / 25.4 + 0.4);
                    let ink: Vec<f32> = (0..n).map(|p| tone[p * 3].max(tone[p * 3 + 1]).max(tone[p * 3 + 2])).collect();
                    let s: Vec<bool> = ink.iter().map(|&v| v > 0.5).collect();
                    let mx = max_filter(&ink, w, h, 5);
                    let mn = min_filter(&ink, w, h, 5);
                    let d_in = edt(&s, w, h);
                    let ns: Vec<bool> = s.iter().map(|&v| !v).collect();
                    let d_out = edt(&ns, w, h);
                    for p in 0..n {
                        let hard = mx[p] - mn[p] > 0.45f32;
                        if hard && s[p] && d_in[p] <= band {
                            for c in 0..3 {
                                b[p * 3 + c] = tone[p * 3 + c] > 0.5;
                            }
                        } else if hard && !s[p] && d_out[p] <= 3.0 {
                            for c in 0..3 {
                                b[p * 3 + c] = false;
                            }
                        }
                    }
                    assert_eq!(a, b, "{w}x{h} {mode} {dpi}");
                }
            }
        }
    }
}
