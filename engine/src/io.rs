//! Load images as float colour + alpha, write the print PNG (RGBA8 + pHYs DPI) after
//! the mandatory checks.

use std::fs::File;
use std::io::BufWriter;
use std::path::Path;

use anyhow::{bail, Context, Result};
use rayon::prelude::*;
use serde::Serialize;

use crate::dtf::minarea_px;
use crate::filters::label;

pub struct Loaded {
    pub w: usize,
    pub h: usize,
    pub rgb: Vec<f32>,
    pub alpha: Vec<f32>,
    pub has_alpha: bool,
}

/// 8-bit RGBA image as decoded (4 bytes per pixel; the app keeps this, not floats)
pub struct Rgba8 {
    pub w: usize,
    pub h: usize,
    pub px: Vec<u8>,
    pub has_alpha: bool,
}

impl Rgba8 {
    /// the float image `decode` would give (value / 255 as f32, alpha 1 without alpha)
    pub fn to_loaded(&self) -> Loaded {
        let n = self.w * self.h;
        let mut rgb = Vec::with_capacity(n * 3);
        let mut alpha = Vec::with_capacity(n);
        for px in self.px.chunks_exact(4) {
            rgb.push(px[0] as f32 / 255.0);
            rgb.push(px[1] as f32 / 255.0);
            rgb.push(px[2] as f32 / 255.0);
            alpha.push(if self.has_alpha { px[3] as f32 / 255.0 } else { 1.0 });
        }
        Loaded {
            w: self.w,
            h: self.h,
            rgb,
            alpha,
            has_alpha: self.has_alpha,
        }
    }
}

impl Loaded {
    /// back to 8-bit RGBA (rounded)
    pub fn to_rgba8(&self) -> Rgba8 {
        let to8 = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
        let px = (0..self.w * self.h)
            .flat_map(|p| [to8(self.rgb[p * 3]), to8(self.rgb[p * 3 + 1]), to8(self.rgb[p * 3 + 2]), to8(self.alpha[p])])
            .collect();
        Rgba8 { w: self.w, h: self.h, px, has_alpha: self.has_alpha }
    }
}

fn open_image(bytes: &[u8]) -> Result<image::DynamicImage> {
    // the default 512 MiB decoder limit refuses 16-bit or very large print files
    let mut reader = image::ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .context("cannot read image")?;
    let mut limits = image::Limits::default();
    limits.max_alloc = Some(6 << 30);
    reader.limits(limits);
    reader.decode().context("cannot decode image")
}

/// decode to 8-bit RGBA (4 bytes per pixel)
pub fn load_rgba8(path: &Path) -> Result<Rgba8> {
    let bytes = std::fs::read(path).with_context(|| format!("cannot read {}", path.display()))?;
    let img = open_image(&bytes)?;
    drop(bytes);
    rgba8_of(img)
}

/// width and height of an encoded image, from its header (nothing decoded)
pub fn image_size(bytes: &[u8]) -> Result<(usize, usize)> {
    let reader = image::ImageReader::new(std::io::Cursor::new(bytes)).with_guessed_format().context("cannot read image")?;
    let (w, h) = reader.into_dimensions().context("cannot read the image size")?;
    Ok((w as usize, h as usize))
}

/// `load_rgba8` of a file already in memory (the browser version)
pub fn decode_rgba8(bytes: &[u8]) -> Result<Rgba8> {
    rgba8_of(open_image(bytes)?)
}

fn rgba8_of(img: image::DynamicImage) -> Result<Rgba8> {
    let has_alpha = img.color().has_alpha();
    let (w, h) = (img.width() as usize, img.height() as usize);
    let px = img.into_rgba8().into_raw();
    Ok(Rgba8 { w, h, px, has_alpha })
}

/// like `load` in studiozea_ref.py: 8-bit decode, value / 255 as f32
pub fn decode(bytes: &[u8]) -> Result<Loaded> {
    let img = open_image(bytes)?;
    let (w, h) = (img.width() as usize, img.height() as usize);
    let has_alpha = img.color().has_alpha();
    let mut rgb = Vec::with_capacity(w * h * 3);
    let mut alpha = Vec::with_capacity(w * h);
    if has_alpha {
        for px in img.to_rgba8().pixels() {
            rgb.push(px[0] as f32 / 255.0);
            rgb.push(px[1] as f32 / 255.0);
            rgb.push(px[2] as f32 / 255.0);
            alpha.push(px[3] as f32 / 255.0);
        }
    } else {
        for px in img.to_rgb8().pixels() {
            rgb.push(px[0] as f32 / 255.0);
            rgb.push(px[1] as f32 / 255.0);
            rgb.push(px[2] as f32 / 255.0);
        }
        alpha.resize(w * h, 1.0);
    }
    Ok(Loaded {
        w,
        h,
        rgb,
        alpha,
        has_alpha,
    })
}

pub fn load(path: &Path) -> Result<Loaded> {
    let bytes = std::fs::read(path).with_context(|| format!("cannot read {}", path.display()))?;
    decode(&bytes)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Checks {
    pub semi: usize,
    pub impure: usize,
    pub tiny: usize,
    pub hidden: usize,
}

impl Checks {
    pub fn ok(&self) -> bool {
        self.semi == 0 && self.impure == 0 && self.tiny == 0 && self.hidden == 0
    }
}

pub fn checks(o: &[u8], w: usize, h: usize, dpi: f64) -> Checks {
    checks_for(o, w, h, dpi, true)
}

/// `pure` = false for true-colour output (Settings::pure_colours): colours not counted
pub fn checks_for(o: &[u8], w: usize, h: usize, dpi: f64, pure: bool) -> Checks {
    let n = w * h;
    let op: Vec<bool> = (0..n).map(|p| o[p * 4 + 3] == 255).collect();
    let (_, sizes) = label(&op, w, h);
    let amin = minarea_px(dpi);
    let mut c = Checks {
        semi: 0,
        impure: 0,
        tiny: sizes.iter().skip(1).filter(|&&s| s < amin).count(),
        hidden: 0,
    };
    for p in 0..n {
        let a = o[p * 4 + 3];
        if a != 0 && a != 255 {
            c.semi += 1;
        }
        let rgb = &o[p * 4..p * 4 + 3];
        if pure && a == 255 && rgb.iter().any(|&v| v != 0 && v != 255) {
            c.impure += 1;
        }
        if a != 255 {
            c.hidden += rgb.iter().filter(|&&v| v != 0).count();
        }
    }
    c
}

/// write RGBA8 PNG with the DPI in pHYs; refuses files that fail the checks
pub fn save_png(o: &[u8], w: usize, h: usize, dpi: f64, path: &Path) -> Result<()> {
    save_png_for(o, w, h, dpi, path, true)
}

/// `save_png` for output that may be true colour (`pure` = Settings::pure_colours)
pub fn save_png_for(o: &[u8], w: usize, h: usize, dpi: f64, path: &Path, pure: bool) -> Result<()> {
    let ch = checks_for(o, w, h, dpi, pure);
    if ch.semi > 0 || ch.impure > 0 || ch.hidden > 0 {
        bail!("refusing to write {}: {:?}", path.display(), ch);
    }
    write_png_rows(w, h, dpi, path, |y0, y1| Ok(o[y0 * w * 4..y1 * w * 4].to_vec()))
}

/// write the print PNG from a packed result (streamed, no full RGBA buffer);
/// `checks` must be the checks of exactly these pixels
pub fn save_png_packed(p: &crate::band::Packed, checks: &Checks, dpi: f64, path: &Path) -> Result<()> {
    if checks.semi > 0 || checks.impure > 0 || checks.hidden > 0 {
        bail!("refusing to write {}: {:?}", path.display(), checks);
    }
    write_png_rows(p.w, p.h, dpi, path, |y0, y1| Ok(p.rows(y0, y1)))
}

/// margin in mm -> whole print pixels
pub fn margin_px(mm: f64, dpi: f64) -> usize {
    if mm > 0.0 {
        // at most 1 m (callers allow 100 mm)
        (mm.min(1000.0) / 25.4 * dpi).round() as usize
    } else {
        0
    }
}

/// `save_png_packed` with `pad` transparent pixels on every side
pub fn save_png_packed_margin(p: &crate::band::Packed, checks: &Checks, dpi: f64, path: &Path, pad: usize) -> Result<()> {
    if pad == 0 {
        return save_png_packed(p, checks, dpi, path);
    }
    if checks.semi > 0 || checks.impure > 0 || checks.hidden > 0 {
        bail!("refusing to write {}: {:?}", path.display(), checks);
    }
    let (w, h) = (p.w + 2 * pad, p.h + 2 * pad);
    write_png_rows(w, h, dpi, path, margin_rows(p, pad))
}

/// `save_png_packed_margin` into memory (the browser version)
pub fn png_packed_margin(p: &crate::band::Packed, checks: &Checks, dpi: f64, pad: usize) -> Result<Vec<u8>> {
    if checks.semi > 0 || checks.impure > 0 || checks.hidden > 0 {
        bail!("refusing to write the print: {:?}", checks);
    }
    let (w, h) = (p.w + 2 * pad, p.h + 2 * pad);
    png_rows_vec(w, h, dpi, margin_rows(p, pad))
}

/// rows y0..y1 of the packed print with `pad` transparent pixels on every side
fn margin_rows(p: &crate::band::Packed, pad: usize) -> impl FnMut(usize, usize) -> Result<Vec<u8>> + '_ {
    let w = p.w + 2 * pad;
    move |y0, y1| {
        if pad == 0 {
            return Ok(p.rows(y0, y1));
        }
        let mut out = vec![0u8; (y1 - y0) * w * 4];
        let (a, b) = (y0.max(pad), y1.min(pad + p.h));
        if a < b {
            let inner = p.rows(a - pad, b - pad);
            for y in a..b {
                let src = &inner[(y - a) * p.w * 4..(y - a + 1) * p.w * 4];
                let o = ((y - y0) * w + pad) * 4;
                out[o..o + p.w * 4].copy_from_slice(src);
            }
        }
        Ok(out)
    }
}

/// RGBA8 PNG with pHYs, rows produced in chunks by `rows(y0, y1)` (an error stops the
/// export). Written to `<path>.part` first and renamed at the end, so a failed or
/// cancelled export never leaves a broken file or destroys the file it would replace.
pub fn write_png_rows(
    w: usize,
    h: usize,
    dpi: f64,
    path: &Path,
    rows: impl FnMut(usize, usize) -> Result<Vec<u8>>,
) -> Result<()> {
    if w == 0 || h == 0 || w > u32::MAX as usize || h > u32::MAX as usize {
        bail!("cannot write a {w} x {h} PNG");
    }
    let mut part = path.as_os_str().to_owned();
    part.push(".part");
    let part = std::path::PathBuf::from(part);
    let r = write_png_file(w, h, dpi, png::ColorType::Rgba, &part, rows).and_then(|_| {
        std::fs::rename(&part, path).with_context(|| format!("cannot write {}", path.display()))
    });
    if r.is_err() {
        let _ = std::fs::remove_file(&part);
    }
    r
}

/// `write_png_rows` for an 8-bit grayscale image (films)
pub fn write_png_gray_rows(
    w: usize,
    h: usize,
    dpi: f64,
    path: &Path,
    rows: impl FnMut(usize, usize) -> Result<Vec<u8>>,
) -> Result<()> {
    if w == 0 || h == 0 || w > u32::MAX as usize || h > u32::MAX as usize {
        bail!("cannot write a {w} x {h} PNG");
    }
    let mut part = path.as_os_str().to_owned();
    part.push(".part");
    let part = std::path::PathBuf::from(part);
    let r = write_png_file(w, h, dpi, png::ColorType::Grayscale, &part, rows).and_then(|_| {
        std::fs::rename(&part, path).with_context(|| format!("cannot write {}", path.display()))
    });
    if r.is_err() {
        let _ = std::fs::remove_file(&part);
    }
    r
}

/// `write_png_rows` into memory (the browser version)
pub fn png_rows_vec(w: usize, h: usize, dpi: f64, rows: impl FnMut(usize, usize) -> Result<Vec<u8>>) -> Result<Vec<u8>> {
    png_vec(w, h, dpi, png::ColorType::Rgba, rows)
}

/// `write_png_gray_rows` into memory (the browser version)
pub fn png_gray_rows_vec(w: usize, h: usize, dpi: f64, rows: impl FnMut(usize, usize) -> Result<Vec<u8>>) -> Result<Vec<u8>> {
    png_vec(w, h, dpi, png::ColorType::Grayscale, rows)
}

fn png_vec(w: usize, h: usize, dpi: f64, color: png::ColorType, rows: impl FnMut(usize, usize) -> Result<Vec<u8>>) -> Result<Vec<u8>> {
    if w == 0 || h == 0 || w > u32::MAX as usize || h > u32::MAX as usize {
        bail!("cannot write a {w} x {h} PNG");
    }
    let mut out = Vec::new();
    png_pieces_to(&mut out, w, h, dpi, color, rows, PNG_CHUNK, PNG_PIECE)?;
    Ok(out)
}

/// rows asked from the caller at once (bytes, about)
const PNG_CHUNK: usize = 16 << 20;
/// filtered rows compressed as one piece (bytes, about): pieces run in parallel
const PNG_PIECE: usize = 1 << 20;
/// deflate level: on prints (flat colour, transparency) level 3 makes files half the
/// size of level 1 (what the png crate used by default), faster than level 1 on one
/// core once the pieces run in parallel; level 6 saves 13 % more at 2.5 x the time
const PNG_LEVEL: u32 = 3;

fn write_png_file(
    w: usize,
    h: usize,
    dpi: f64,
    color: png::ColorType,
    path: &Path,
    rows: impl FnMut(usize, usize) -> Result<Vec<u8>>,
) -> Result<()> {
    write_png_pieces(w, h, dpi, color, path, rows, PNG_CHUNK, PNG_PIECE)
}

/// `write_png_file` with the sizes of the row chunks and the parallel pieces (bytes)
#[allow(clippy::too_many_arguments)]
fn write_png_pieces(
    w: usize,
    h: usize,
    dpi: f64,
    color: png::ColorType,
    path: &Path,
    rows: impl FnMut(usize, usize) -> Result<Vec<u8>>,
    chunk_bytes: usize,
    piece_bytes: usize,
) -> Result<()> {
    let file = File::create(path).with_context(|| format!("cannot create {}", path.display()))?;
    png_pieces_to(BufWriter::new(file), w, h, dpi, color, rows, chunk_bytes, piece_bytes)
}

/// `write_png_pieces` to any writer
#[allow(clippy::too_many_arguments)]
fn png_pieces_to<W: std::io::Write>(
    out: W,
    w: usize,
    h: usize,
    dpi: f64,
    color: png::ColorType,
    mut rows: impl FnMut(usize, usize) -> Result<Vec<u8>>,
    chunk_bytes: usize,
    piece_bytes: usize,
) -> Result<()> {
    let mut enc = png::Encoder::new(out, w as u32, h as u32);
    enc.set_color(color);
    enc.set_depth(png::BitDepth::Eight);
    let ppm = (dpi / 0.0254 + 0.5) as u32;
    enc.set_pixel_dims(Some(png::PixelDimensions {
        xppu: ppm,
        yppu: ppm,
        unit: png::Unit::Meter,
    }));
    let mut writer = enc.write_header()?;
    // the image data as one zlib stream, made of pieces deflated in parallel (each ends
    // on a byte boundary with a sync flush, the last one finishes the stream; Adler-32
    // of the pieces combined). Lossless: a filter chosen per row like the png crate's
    // adaptive filter (prints are mostly flat colour and transparency: 28-42 % smaller
    // files than one fixed filter, same pixels), deflate level PNG_LEVEL
    let bpp = color.samples();
    let stride = w * bpp;
    let chunk = (chunk_bytes / stride.max(1)).max(1);
    let piece = (piece_bytes / stride.max(1)).max(1);
    let mut above = vec![0u8; stride];
    let mut adler = 1u32;
    let mut idat = zlib_header(PNG_LEVEL).to_vec();
    let mut y0 = 0;
    while y0 < h {
        let y1 = (y0 + chunk).min(h);
        let data = rows(y0, y1)?;
        let n = y1 - y0;
        if data.len() != n * stride {
            bail!("PNG rows {y0}..{y1}: {} bytes, expected {}", data.len(), n * stride);
        }
        let parts: Vec<(usize, usize)> = (0..n).step_by(piece).map(|a| (a, (a + piece).min(n))).collect();
        let last = parts.len() - 1;
        let done: Vec<(Vec<u8>, u32, usize)> = parts
            .par_iter()
            .enumerate()
            .map(|(k, &(a, b))| {
                let mut f = vec![0u8; (b - a) * (stride + 1)];
                let mut tmp = vec![0u8; stride];
                for r in a..b {
                    let prev = if r == 0 { &above[..] } else { &data[(r - 1) * stride..r * stride] };
                    let o = &mut f[(r - a) * (stride + 1)..(r - a + 1) * (stride + 1)];
                    filter_row(bpp, prev, &data[r * stride..(r + 1) * stride], o, &mut tmp);
                }
                let z = deflate_piece(&f, PNG_LEVEL, y1 == h && k == last)?;
                Ok((z, adler32(&f), f.len()))
            })
            .collect::<Result<_>>()?;
        for (z, a, len) in done {
            adler = adler32_combine(adler, a, len);
            idat.extend_from_slice(&z);
            if idat.len() >= 1 << 20 {
                writer.write_chunk(png::chunk::IDAT, &idat)?;
                idat.clear();
            }
        }
        above.copy_from_slice(&data[(n - 1) * stride..]);
        y0 = y1;
    }
    idat.extend_from_slice(&adler.to_be_bytes());
    writer.write_chunk(png::chunk::IDAT, &idat)?;
    writer.finish()?;
    Ok(())
}

/// one PNG row with the filter the png crate's adaptive mode picks (Sub, Up, Average,
/// Paeth: the smallest sum of the bytes taken as signed; the later one on a tie): the
/// filter type byte then the filtered bytes into `out` (1 + cur.len() bytes)
fn filter_row(bpp: usize, prev: &[u8], cur: &[u8], out: &mut [u8], tmp: &mut [u8]) {
    let sum = |b: &[u8]| -> u64 { b.chunks(1 << 20).map(|c| c.iter().map(|&v| (v as i8).unsigned_abs() as u32).sum::<u32>() as u64).sum() };
    let (mut best, mut min) = (1u8, u64::MAX);
    for t in 1..=4u8 {
        filter_with(t, bpp, prev, cur, tmp);
        let s = sum(tmp);
        if s <= min {
            (best, min) = (t, s);
        }
    }
    out[0] = best;
    if best == 4 {
        out[1..].copy_from_slice(tmp);
    } else {
        filter_with(best, bpp, prev, cur, &mut out[1..]);
    }
}

/// PNG filter `t` (1 Sub, 2 Up, 3 Average, 4 Paeth) of one row
fn filter_with(t: u8, bpp: usize, prev: &[u8], cur: &[u8], o: &mut [u8]) {
    let n = cur.len();
    // the first pixel has no left neighbour (0): Sub = the value, Average = up / 2,
    // Paeth = up
    let k = bpp.min(n);
    let (left, up_left) = (&cur[..n - k], &prev[..n - k]);
    match t {
        1 => {
            o[..k].copy_from_slice(&cur[..k]);
            for ((o, &c), &a) in o[k..].iter_mut().zip(&cur[k..]).zip(left) {
                *o = c.wrapping_sub(a);
            }
        }
        2 => {
            for ((o, &c), &b) in o.iter_mut().zip(cur).zip(prev) {
                *o = c.wrapping_sub(b);
            }
        }
        3 => {
            for i in 0..k {
                o[i] = cur[i].wrapping_sub(prev[i] / 2);
            }
            for (((o, &c), &a), &b) in o[k..].iter_mut().zip(&cur[k..]).zip(left).zip(&prev[k..]) {
                *o = c.wrapping_sub(((a as u16 + b as u16) / 2) as u8);
            }
        }
        _ => {
            for i in 0..k {
                o[i] = cur[i].wrapping_sub(prev[i]);
            }
            for ((((o, &x), &a), &b), &c) in o[k..].iter_mut().zip(&cur[k..]).zip(left).zip(&prev[k..]).zip(up_left) {
                let p = a as i16 + b as i16 - c as i16;
                let (pa, pb, pc) = ((p - a as i16).abs(), (p - b as i16).abs(), (p - c as i16).abs());
                let pred = if pa <= pb && pa <= pc {
                    a
                } else if pb <= pc {
                    b
                } else {
                    c
                };
                *o = x.wrapping_sub(pred);
            }
        }
    }
}

/// zlib header (RFC 1950): deflate, 32 KB window, the level class of `level`, no
/// dictionary
fn zlib_header(level: u32) -> [u8; 2] {
    let flevel: u16 = match level {
        0 | 1 => 0,
        2..=5 => 1,
        6 => 2,
        _ => 3,
    };
    let h = 0x7800 | flevel << 6;
    (h + 31 - h % 31).to_be_bytes()
}

/// zlib pieces deflated in parallel by `write_zlib` (bytes)
const ZLIB_PIECE: usize = 256 << 10;

/// a zlib stream of the bytes `next` hands over chunk after chunk (`None` at the end),
/// at deflate `level`, to `out`: each chunk deflated in parallel pieces like the PNG
/// image data (`write_png_pieces`), then an empty last block and the Adler-32
pub(crate) fn write_zlib(out: &mut impl std::io::Write, level: u32, mut next: impl FnMut() -> Result<Option<Vec<u8>>>) -> Result<()> {
    out.write_all(&zlib_header(level))?;
    let mut adler = 1u32;
    while let Some(data) = next()? {
        let done: Vec<(Vec<u8>, u32, usize)> = data
            .par_chunks(ZLIB_PIECE)
            .map(|p| Ok((deflate_piece(p, level, false)?, adler32(p), p.len())))
            .collect::<Result<_>>()?;
        for (z, a, len) in done {
            adler = adler32_combine(adler, a, len);
            out.write_all(&z)?;
        }
    }
    out.write_all(&deflate_piece(&[], level, true)?)?;
    out.write_all(&adler.to_be_bytes())?;
    Ok(())
}

/// raw deflate of one piece of a zlib stream: a sync flush at the end, or the end of
/// the stream when `last`
fn deflate_piece(data: &[u8], level: u32, last: bool) -> Result<Vec<u8>> {
    use flate2::{Compress, Compression, FlushCompress, Status};
    let mut c = Compress::new(Compression::new(level), false);
    let mut out = Vec::with_capacity(data.len() / 8 + 4096);
    let flush = if last { FlushCompress::Finish } else { FlushCompress::Sync };
    loop {
        let st = c.compress_vec(&data[c.total_in() as usize..], &mut out, flush)?;
        let all_in = c.total_in() as usize == data.len();
        if all_in && (st == Status::StreamEnd || (!last && out.len() < out.capacity())) {
            return Ok(out);
        }
        out.reserve(out.capacity().max(4096));
    }
}

const ADLER: u64 = 65521;

fn adler32(data: &[u8]) -> u32 {
    let (mut a, mut b) = (1u32, 0u32);
    for c in data.chunks(5552) {
        for &v in c {
            a += v as u32;
            b += a;
        }
        a %= ADLER as u32;
        b %= ADLER as u32;
    }
    (b << 16) | a
}

/// Adler-32 of two pieces joined (zlib's adler32_combine), `len2` = bytes of the second
fn adler32_combine(ad1: u32, ad2: u32, len2: usize) -> u32 {
    let rem = len2 as u64 % ADLER;
    let (a1, b1) = ((ad1 & 0xffff) as u64, (ad1 >> 16) as u64);
    let (a2, b2) = ((ad2 & 0xffff) as u64, (ad2 >> 16) as u64);
    let a = (a1 + a2 + ADLER - 1) % ADLER;
    let b = (rem * a1 % ADLER + b1 + b2 + ADLER - rem) % ADLER;
    ((b << 16) | a) as u32
}

/// save a decoded / upscaled image as PNG: RGB when it has no alpha channel, RGBA
/// otherwise (no DPI: a source image, not a print). Written to `<path>.part` first.
pub fn save_rgba8(img: &Rgba8, path: &Path) -> Result<()> {
    let (w, h) = (img.w, img.h);
    if w == 0 || h == 0 || w > u32::MAX as usize || h > u32::MAX as usize {
        bail!("cannot write a {w} x {h} PNG");
    }
    let color = if img.has_alpha { png::ColorType::Rgba } else { png::ColorType::Rgb };
    let mut part = path.as_os_str().to_owned();
    part.push(".part");
    let part = std::path::PathBuf::from(part);
    let rows = |y0: usize, y1: usize| -> Result<Vec<u8>> {
        let px = &img.px[y0 * w * 4..y1 * w * 4];
        Ok(if img.has_alpha { px.to_vec() } else { px.chunks_exact(4).flat_map(|p| [p[0], p[1], p[2]]).collect() })
    };
    let r = write_png_file(w, h, 72.0, color, &part, rows).and_then(|_| {
        std::fs::rename(&part, path).with_context(|| format!("cannot write {}", path.display()))
    });
    if r.is_err() {
        let _ = std::fs::remove_file(&part);
    }
    r
}

/// encode to PNG bytes (preview / tests)
pub fn encode_png(o: &[u8], w: usize, h: usize, dpi: f64) -> Result<Vec<u8>> {
    let mut buf = Vec::new();
    {
        let mut enc = png::Encoder::new(&mut buf, w as u32, h as u32);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        enc.set_compression(png::Compression::Fast);
        let ppm = (dpi / 0.0254 + 0.5) as u32;
        enc.set_pixel_dims(Some(png::PixelDimensions {
            xppu: ppm,
            yppu: ppm,
            unit: png::Unit::Meter,
        }));
        let mut wr = enc.write_header()?;
        wr.write_image_data(o)?;
    }
    Ok(buf)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn noise(n: usize, seed: u64) -> Vec<u8> {
        let mut x = seed;
        (0..n)
            .map(|_| {
                x = x.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                (x >> 56) as u8
            })
            .collect()
    }

    /// pixels like a print: flat runs, transparency, some noise
    fn print_like(w: usize, h: usize, bpp: usize, seed: u64) -> Vec<u8> {
        let r = noise(w * h, seed);
        let mut out = vec![0u8; w * h * bpp];
        for y in 0..h {
            for x in 0..w {
                let p = y * w + x;
                let v = match (x / 7 + y / 5) % 4 {
                    0 => [0, 0, 0, 0],
                    1 => [255, 255, 255, 255],
                    2 => [200, 30, 60, 255],
                    _ => [r[p], r[p] / 3, 255 - r[p], 255],
                };
                out[p * bpp..(p + 1) * bpp].copy_from_slice(&v[..bpp]);
            }
        }
        out
    }

    /// (IHDR size, decoded pixels, zlib-inflated IDAT = filter bytes + filtered rows)
    fn read(path: &Path) -> (u32, u32, Vec<u8>, Vec<u8>) {
        let bytes = std::fs::read(path).unwrap();
        let mut idat = Vec::new();
        let mut i = 8;
        while i < bytes.len() {
            let len = u32::from_be_bytes(bytes[i..i + 4].try_into().unwrap()) as usize;
            if &bytes[i + 4..i + 8] == b"IDAT" {
                idat.extend_from_slice(&bytes[i + 8..i + 8 + len]);
            }
            i += 12 + len;
        }
        let mut raw = Vec::new();
        std::io::Read::read_to_end(&mut flate2::read::ZlibDecoder::new(&idat[..]), &mut raw).unwrap();
        let mut dec = png::Decoder::new(std::io::BufReader::new(File::open(path).unwrap())).read_info().unwrap();
        let mut px = vec![0u8; dec.output_buffer_size()];
        let info = dec.next_frame(&mut px).unwrap();
        px.truncate(info.buffer_size());
        (info.width, info.height, px, raw)
    }

    #[test]
    fn adler_pieces_combine() {
        let d = noise(200_000, 7);
        for cut in [0usize, 1, 5551, 5552, 65521, 100_000, 199_999, 200_000] {
            let (a, b) = d.split_at(cut);
            assert_eq!(adler32_combine(adler32(a), adler32(b), b.len()), adler32(&d), "cut {cut}");
        }
        assert_eq!(adler32(b"Wikipedia"), 0x11E6_0398);
    }

    /// the parallel zlib stream inflates back to the bytes, for any chunks and level
    #[test]
    fn zlib_pieces_round_trip() {
        assert_eq!([zlib_header(1), zlib_header(3), zlib_header(6), zlib_header(9)], [[0x78, 0x01], [0x78, 0x5e], [0x78, 0x9c], [0x78, 0xda]]);
        for level in [1u32, 3, 6, 9] {
            for sizes in [vec![], vec![0], vec![1], vec![ZLIB_PIECE], vec![ZLIB_PIECE * 2 + 17, 0, 5, 300_000]] {
                let chunks: Vec<Vec<u8>> = sizes.iter().enumerate().map(|(i, &n)| print_like(n, 1, 1, i as u64 + 3)).collect();
                let want = chunks.concat();
                let mut it = chunks.into_iter();
                let mut z = Vec::new();
                write_zlib(&mut z, level, || Ok(it.next())).unwrap();
                let mut got = Vec::new();
                std::io::Read::read_to_end(&mut flate2::read::ZlibDecoder::new(&z[..]), &mut got).unwrap();
                assert_eq!(got, want, "level {level} sizes {sizes:?}");
                assert_eq!(z[z.len() - 4..], adler32(&want).to_be_bytes());
            }
        }
    }

    /// the parallel writer gives the pixels back exactly, with the same filtered rows
    /// as the png crate's adaptive filter (so the same file size, about), for any row
    /// chunk and piece size
    #[test]
    fn png_pieces_round_trip() {
        let dir = std::env::temp_dir().join(format!("sz-png-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for (color, bpp) in [(png::ColorType::Rgba, 4usize), (png::ColorType::Rgb, 3), (png::ColorType::Grayscale, 1)] {
            for &(w, h) in &[(1usize, 1usize), (1, 37), (3, 2), (57, 41), (300, 23)] {
                let px = print_like(w, h, bpp, (w * 31 + h) as u64);
                // the png crate itself (reference filtered rows)
                let refp = dir.join("ref.png");
                {
                    let mut enc = png::Encoder::new(BufWriter::new(File::create(&refp).unwrap()), w as u32, h as u32);
                    enc.set_color(color);
                    enc.set_depth(png::BitDepth::Eight);
                    enc.set_adaptive_filter(png::AdaptiveFilterType::Adaptive);
                    // not Fast: on tiny images it falls back to stored rows, unfiltered
                    enc.set_compression(png::Compression::Default);
                    enc.write_header().unwrap().write_image_data(&px).unwrap();
                }
                let (_, _, _, want_raw) = read(&refp);
                for (chunk, piece) in [(1usize, 1usize), (w * bpp * 3, w * bpp), (w * bpp * 5, w * bpp * 2), (1 << 24, 1 << 20)] {
                    let p = dir.join("t.png");
                    write_png_pieces(w, h, 300.0, color, &p, |y0, y1| Ok(px[y0 * w * bpp..y1 * w * bpp].to_vec()), chunk, piece).unwrap();
                    let (ow, oh, got, raw) = read(&p);
                    assert_eq!((ow as usize, oh as usize), (w, h));
                    assert_eq!(got, px, "{color:?} {w}x{h} chunk {chunk} piece {piece}");
                    assert_eq!(raw, want_raw, "{color:?} {w}x{h}: filtered rows");
                }
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
