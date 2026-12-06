//! Exact ports of the scipy.ndimage pieces the engine uses:
//! uniform_filter (reflect), min/max filter (reflect), label (4-connected),
//! binary_dilation (cross), Euclidean feature transform (Maurer, as scipy).

use std::sync::atomic::{AtomicU8, Ordering::Relaxed};

use rayon::prelude::*;

/// scipy NI_ExtendLine, mode 'reflect' (d c b a | a b c d | d c b a)
fn extend_reflect(line: &[f64], before: usize, after: usize) -> Vec<f64> {
    let mut buf = Vec::new();
    extend_reflect_into(line, before, after, &mut buf);
    buf
}

/// `extend_reflect` into a reusable buffer
fn extend_reflect_into(line: &[f64], before: usize, after: usize, buf: &mut Vec<f64>) {
    let len = line.len();
    buf.clear();
    buf.resize(before + len + after, 0.0);
    buf[before..before + len].copy_from_slice(line);
    let first = before as isize;
    let last = (before + len) as isize;
    // before
    let mut src = first;
    let mut dst = first - 1;
    let mut sb = before;
    while sb > 0 && src < last {
        buf[dst as usize] = buf[src as usize];
        dst -= 1;
        src += 1;
        sb -= 1;
    }
    let mut src = last - 1;
    while sb > 0 {
        buf[dst as usize] = buf[src as usize];
        dst -= 1;
        src -= 1;
        sb -= 1;
    }
    // after
    let mut src = last - 1;
    let mut dst = last;
    let mut sa = after;
    while sa > 0 && src >= first {
        buf[dst as usize] = buf[src as usize];
        dst += 1;
        src -= 1;
        sa -= 1;
    }
    let mut src = first;
    while sa > 0 {
        buf[dst as usize] = buf[src as usize];
        dst += 1;
        src += 1;
        sa -= 1;
    }
}

/// scipy NI_UniformFilter1D on one line (origin 0)
fn uniform_line(line: &[f64], size: usize, out: &mut [f32]) {
    uniform_line_buf(line, size, out, &mut Vec::new());
}

/// `uniform_line` with the extended line in a reusable buffer
fn uniform_line_buf(line: &[f64], size: usize, out: &mut [f32], buf: &mut Vec<f64>) {
    let size1 = size / 2;
    let size2 = size - size1 - 1;
    extend_reflect_into(line, size1, size2, buf);
    let fs = size as f64;
    let mut tmp = 0.0f64;
    for v in buf.iter().take(size) {
        tmp += *v;
    }
    out[0] = (tmp / fs) as f32;
    for ll in 1..line.len() {
        tmp += buf[ll + size - 1] - buf[ll - 1];
        out[ll] = (tmp / fs) as f32;
    }
}

/// scipy.ndimage.uniform_filter1d(x, size) for a 1-D f32 array
pub fn uniform_filter1d(x: &[f32], size: usize) -> Vec<f32> {
    let line: Vec<f64> = x.iter().map(|&v| v as f64).collect();
    let mut out = vec![0f32; x.len()];
    uniform_line(&line, size, &mut out);
    out
}

/// scipy.ndimage.uniform_filter(img, size) for a 2-D f32 image (axis 0, then axis 1)
pub fn uniform_filter(img: &[f32], w: usize, h: usize, size: usize) -> Vec<f32> {
    if size <= 1 || w == 0 || h == 0 {
        return img.to_vec();
    }
    let cols = UniformCols::new(img, w, h, size);
    let mut out = vec![0f32; w * h];
    out.par_chunks_mut(w).enumerate().for_each(|(y, row)| cols.row(y, row));
    out
}

/// `uniform_filter` in two steps: the column pass (axis 0) over the whole image, then
/// any row of the result on demand (`row`), so a caller can use each filtered row
/// right away instead of keeping a second float image. The column pass runs down
/// stripes of columns at once (row by row, one running sum per column, in the same
/// order of operations as `uniform_line`): it reads the image in rows and needs no
/// transposition.
pub struct UniformCols {
    w: usize,
    h: usize,
    size: usize,
    stripes: Vec<Vec<f32>>,
}

impl UniformCols {
    const SW: usize = 64;

    /// size >= 2, w, h >= 1
    pub fn new(img: &[f32], w: usize, h: usize, size: usize) -> UniformCols {
        // the source row of every position of the extended column (scipy reflect)
        let rows: Vec<f64> = (0..h).map(|y| y as f64).collect();
        let src: Vec<usize> = extend_reflect(&rows, size / 2, size - size / 2 - 1).iter().map(|&v| v as usize).collect();
        let fs = size as f64;
        let stripes = (0..w.div_ceil(Self::SW))
            .into_par_iter()
            .map(|s| {
                let (x0, x1) = (s * Self::SW, ((s + 1) * Self::SW).min(w));
                let sw = x1 - x0;
                let mut out = vec![0f32; sw * h];
                let mut acc = vec![0f64; sw];
                for &r in &src[..size] {
                    for (a, &v) in acc.iter_mut().zip(&img[r * w + x0..r * w + x1]) {
                        *a += v as f64;
                    }
                }
                for (o, a) in out[..sw].iter_mut().zip(&acc) {
                    *o = (a / fs) as f32;
                }
                for ll in 1..h {
                    let (add, sub) = (&img[src[ll + size - 1] * w + x0..][..sw], &img[src[ll - 1] * w + x0..][..sw]);
                    for (((o, a), &p), &m) in out[ll * sw..(ll + 1) * sw].iter_mut().zip(acc.iter_mut()).zip(add).zip(sub) {
                        *a += p as f64 - m as f64;
                        *o = (*a / fs) as f32;
                    }
                }
                out
            })
            .collect();
        UniformCols { w, h, size, stripes }
    }

    /// row y of the filtered image (axis 1 on the column pass) into `out` (w values)
    pub fn row(&self, y: usize, out: &mut [f32]) {
        let mut line = Vec::with_capacity(self.w);
        let mut buf = Vec::new();
        self.row_with(y, out, &mut line, &mut buf);
    }

    /// `row` with scratch buffers (kept between rows by the caller)
    pub fn row_with(&self, y: usize, out: &mut [f32], line: &mut Vec<f64>, buf: &mut Vec<f64>) {
        line.clear();
        for st in &self.stripes {
            let sw = st.len() / self.h;
            line.extend(st[y * sw..(y + 1) * sw].iter().map(|&v| v as f64));
        }
        debug_assert_eq!(line.len(), self.w);
        uniform_line_buf(line, self.size, out, buf);
    }
}

#[inline]
fn reflect_idx(i: isize, len: isize) -> usize {
    // half-sample symmetric for small overshoot (filters here are much shorter than lines)
    let mut i = i;
    if len <= 1 {
        return 0;
    }
    loop {
        if i < 0 {
            i = -i - 1;
        } else if i >= len {
            i = 2 * len - i - 1;
        } else {
            return i as usize;
        }
    }
}

fn minmax_1d<T: Copy + PartialOrd + Send + Sync>(
    img: &[T],
    w: usize,
    h: usize,
    size: usize,
    axis: usize,
    want_max: bool,
) -> Vec<T> {
    let size1 = (size / 2) as isize;
    let size2 = (size - size / 2 - 1) as isize;
    let mut out = img.to_vec();
    let pick = |a: T, b: T| -> T {
        if want_max {
            if b > a {
                b
            } else {
                a
            }
        } else if b < a {
            b
        } else {
            a
        }
    };
    if axis == 1 {
        out.par_chunks_mut(w).enumerate().for_each(|(y, row)| {
            let src = &img[y * w..(y + 1) * w];
            for x in 0..w as isize {
                let mut m = src[reflect_idx(x - size1, w as isize)];
                for k in (x - size1 + 1)..=(x + size2) {
                    m = pick(m, src[reflect_idx(k, w as isize)]);
                }
                row[x as usize] = m;
            }
        });
    } else {
        out.par_chunks_mut(w).enumerate().for_each(|(y, row)| {
            for (x, o) in row.iter_mut().enumerate() {
                let yy = y as isize;
                let mut m = img[reflect_idx(yy - size1, h as isize) * w + x];
                for k in (yy - size1 + 1)..=(yy + size2) {
                    m = pick(m, img[reflect_idx(k, h as isize) * w + x]);
                }
                *o = m;
            }
        });
    }
    out
}

/// scipy maximum_filter / minimum_filter with a square `size`, mode reflect (separable)
pub fn max_filter<T: Copy + PartialOrd + Send + Sync>(
    img: &[T],
    w: usize,
    h: usize,
    size: usize,
) -> Vec<T> {
    let a = minmax_1d(img, w, h, size, 0, true);
    minmax_1d(&a, w, h, size, 1, true)
}

pub fn min_filter<T: Copy + PartialOrd + Send + Sync>(
    img: &[T],
    w: usize,
    h: usize,
    size: usize,
) -> Vec<T> {
    let a = minmax_1d(img, w, h, size, 0, false);
    minmax_1d(&a, w, h, size, 1, false)
}

/// 4-connected components of `mask`. Returns (label per pixel, 0 = background,
/// size per label with sizes[0] = number of background pixels).
pub fn label(mask: &[bool], w: usize, h: usize) -> (Vec<u32>, Vec<u32>) {
    let mut lab = vec![0u32; w * h];
    let mut sizes = vec![0u32];
    let mut stack: Vec<usize> = Vec::new();
    let mut next = 1u32;
    for start in 0..w * h {
        if !mask[start] || lab[start] != 0 {
            continue;
        }
        let mut count = 0u32;
        lab[start] = next;
        stack.push(start);
        while let Some(p) = stack.pop() {
            count += 1;
            let x = p % w;
            let y = p / w;
            if x > 0 && mask[p - 1] && lab[p - 1] == 0 {
                lab[p - 1] = next;
                stack.push(p - 1);
            }
            if x + 1 < w && mask[p + 1] && lab[p + 1] == 0 {
                lab[p + 1] = next;
                stack.push(p + 1);
            }
            if y > 0 && mask[p - w] && lab[p - w] == 0 {
                lab[p - w] = next;
                stack.push(p - w);
            }
            if y + 1 < h && mask[p + w] && lab[p + w] == 0 {
                lab[p + w] = next;
                stack.push(p + w);
            }
        }
        sizes.push(count);
        next += 1;
    }
    sizes[0] = mask.iter().filter(|&&m| !m).count() as u32;
    (lab, sizes)
}

/// pixels of `mask` in a 4-connected component of fewer than `min` pixels: the same
/// as `label` and `sizes[l] < min`, but without labelling the image: bounded flood
/// fills (at most `min` pixels each) in parallel over bands of rows. Threads that
/// meet the same component reach the same answer, so the races are harmless.
pub fn small_components(mask: &[bool], w: usize, h: usize, min: u32) -> Vec<bool> {
    let n = w * h;
    let min = min as usize;
    if min <= 1 || n == 0 {
        return vec![false; n];
    }
    if min > 256 {
        let (lab, sizes) = label(mask, w, h);
        return lab.par_iter().map(|&l| l != 0 && (sizes[l as usize] as usize) < min).collect();
    }
    // 0 = not decided yet, 1 = in a component of at least `min` pixels, 2 = smaller
    let state: Vec<AtomicU8> = (0..n).into_par_iter().map(|_| AtomicU8::new(0)).collect();
    const ROWS: usize = 32;
    (0..h.div_ceil(ROWS)).into_par_iter().for_each_init(
        || (Vec::with_capacity(min), Vec::with_capacity(min)),
        |(seen, stack): &mut (Vec<usize>, Vec<usize>), c| {
            for p in c * ROWS * w..((c + 1) * ROWS).min(h) * w {
                if !mask[p] || state[p].load(Relaxed) != 0 {
                    continue;
                }
                seen.clear();
                stack.clear();
                seen.push(p);
                stack.push(p);
                let mut big = false;
                'fill: while let Some(q) = stack.pop() {
                    let (x, y) = (q % w, q / w);
                    for r in [(x > 0).then(|| q - 1), (x + 1 < w).then(|| q + 1), (y > 0).then(|| q - w), (y + 1 < h).then(|| q + w)].into_iter().flatten() {
                        if !mask[r] || seen.contains(&r) {
                            continue;
                        }
                        if seen.len() + 1 >= min || state[r].load(Relaxed) == 1 {
                            big = true;
                            break 'fill;
                        }
                        seen.push(r);
                        stack.push(r);
                    }
                }
                let v = if big { 1 } else { 2 };
                for &q in seen.iter() {
                    state[q].store(v, Relaxed);
                }
            }
        },
    );
    state.into_par_iter().map(|s| s.into_inner() == 2).collect()
}

/// binary_dilation with the cross structure, border value 0
pub fn dilate_cross(mask: &[bool], w: usize, h: usize, iterations: usize) -> Vec<bool> {
    let mut cur = mask.to_vec();
    for _ in 0..iterations {
        let prev = cur.clone();
        cur.par_chunks_mut(w).enumerate().for_each(|(y, row)| {
            for x in 0..w {
                let p = y * w + x;
                row[x] = prev[p]
                    || (x > 0 && prev[p - 1])
                    || (x + 1 < w && prev[p + 1])
                    || (y > 0 && prev[p - w])
                    || (y + 1 < h && prev[p + w]);
            }
        });
    }
    cur
}

/// scipy _VoronoiFT for one line. `f` holds (dim0, dim1) per element; `d` = axis.
fn voronoi_line(f: &mut [[i64; 2]], d: usize, coor: [i64; 2]) {
    let len = f.len();
    let src: Vec<[i64; 2]> = f.to_vec();
    let mut g: Vec<usize> = vec![0; len];
    let mut l: isize = -1;
    for ii in 0..len {
        if src[ii][0] >= 0 {
            let fd = src[ii][d] as f64;
            let mut wr = 0.0f64;
            for jj in 0..2 {
                if jj != d {
                    let tw = (src[ii][jj] - coor[jj]) as f64;
                    wr += tw * tw;
                }
            }
            while l >= 1 {
                let idx1 = g[l as usize];
                let f1 = src[idx1][d] as f64;
                let idx2 = g[(l - 1) as usize];
                let a = f1 - src[idx2][d] as f64;
                let b = fd - f1;
                let c = a + b;
                let mut ur = 0.0f64;
                let mut vr = 0.0f64;
                for jj in 0..2 {
                    if jj != d {
                        let cc = coor[jj] as f64;
                        let tu = src[idx2][jj] as f64 - cc;
                        let tv = src[idx1][jj] as f64 - cc;
                        ur += tu * tu;
                        vr += tv * tv;
                    }
                }
                if c * vr - b * ur - a * wr - a * b * c <= 0.0 {
                    break;
                }
                l -= 1;
            }
            l += 1;
            g[l as usize] = ii;
        }
    }
    let maxl = l;
    if maxl >= 0 {
        let mut l: isize = 0;
        for ii in 0..len {
            let delta = |site: usize| -> f64 {
                let mut s = 0.0f64;
                for jj in 0..2 {
                    let t = if jj == d {
                        (src[site][jj] - ii as i64) as f64
                    } else {
                        (src[site][jj] - coor[jj]) as f64
                    };
                    s += t * t;
                }
                s
            };
            let mut delta1 = delta(g[l as usize]);
            while l < maxl {
                let delta2 = delta(g[(l + 1) as usize]);
                if delta1 <= delta2 {
                    break;
                }
                delta1 = delta2;
                l += 1;
            }
            f[ii] = src[g[l as usize]];
        }
    }
}

/// scipy distance_transform_edt(input, return_indices=True) feature transform:
/// for every `true` pixel the coordinates (y, x) of the nearest `false` pixel.
pub fn feature_transform(input: &[bool], w: usize, h: usize) -> Vec<[i64; 2]> {
    let mut ft = vec![[0i64; 2]; w * h];
    // pass 1 (d = 0): per column
    let cols: Vec<Vec<[i64; 2]>> = (0..w)
        .into_par_iter()
        .map(|x| {
            let mut f: Vec<[i64; 2]> = (0..h)
                .map(|y| {
                    if input[y * w + x] {
                        [-1, 0]
                    } else {
                        [y as i64, x as i64]
                    }
                })
                .collect();
            voronoi_line(&mut f, 0, [0, x as i64]);
            f
        })
        .collect();
    for (x, col) in cols.iter().enumerate() {
        for y in 0..h {
            ft[y * w + x] = col[y];
        }
    }
    // pass 2 (d = 1): per row
    ft.par_chunks_mut(w).enumerate().for_each(|(y, row)| {
        voronoi_line(row, 1, [y as i64, 0]);
    });
    ft
}

/// Euclidean distance of every `true` pixel to the nearest `false` pixel (0 for false)
pub fn edt(input: &[bool], w: usize, h: usize) -> Vec<f64> {
    let ft = feature_transform(input, w, h);
    (0..w * h)
        .map(|p| {
            let dy = (ft[p][0] - (p / w) as i64) as f64;
            let dx = (ft[p][1] - (p % w) as i64) as f64;
            (dy * dy + dx * dx).sqrt()
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// the straightforward version: every column as a line, then every row
    fn uniform_filter_lines(img: &[f32], w: usize, h: usize, size: usize) -> Vec<f32> {
        let mut tmp = vec![0f32; w * h];
        for x in 0..w {
            let line: Vec<f64> = (0..h).map(|y| img[y * w + x] as f64).collect();
            let mut out = vec![0f32; h];
            uniform_line(&line, size, &mut out);
            for y in 0..h {
                tmp[y * w + x] = out[y];
            }
        }
        let mut out = vec![0f32; w * h];
        for y in 0..h {
            let line: Vec<f64> = tmp[y * w..(y + 1) * w].iter().map(|&v| v as f64).collect();
            uniform_line(&line, size, &mut out[y * w..(y + 1) * w]);
        }
        out
    }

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

    #[test]
    fn uniform_filter_equals_line_by_line() {
        for &(w, h) in &[(1, 1), (1, 9), (9, 1), (3, 2), (70, 5), (130, 77), (257, 64)] {
            let img = noise(w * h, (w * 31 + h) as u64);
            for size in [2, 3, 4, 8, 9, 17, 40, 300] {
                let a = uniform_filter(&img, w, h, size);
                let b = uniform_filter_lines(&img, w, h, size);
                assert!(a.iter().zip(&b).all(|(x, y)| x.to_bits() == y.to_bits()), "{w}x{h} size {size}");
            }
        }
    }

    /// `label` and the component sizes, the reference for `small_components`
    fn small_by_label(m: &[bool], w: usize, h: usize, min: u32) -> Vec<bool> {
        let (lab, sizes) = label(m, w, h);
        lab.iter().map(|&l| l != 0 && sizes[l as usize] < min).collect()
    }

    #[test]
    fn small_components_equal_labels() {
        for &(w, h) in &[(1, 1), (2, 1), (1, 5), (7, 3), (64, 64), (300, 101), (33, 400)] {
            for (i, density) in [0.05f32, 0.3, 0.5, 0.62, 0.8, 0.97].iter().enumerate() {
                let m: Vec<bool> = noise(w * h, (w * h + i) as u64).iter().map(|&v| v < *density).collect();
                for min in [0u32, 1, 2, 3, 4, 10, 39, 300] {
                    assert_eq!(small_components(&m, w, h, min), small_by_label(&m, w, h, min), "{w}x{h} density {density} min {min}");
                }
            }
        }
    }
}
