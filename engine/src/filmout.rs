//! Screen-printing film output: the film sheet (the film with a border holding the
//! registration marks and its label), written as a PNG, as one PDF (an info page, then
//! one page per film at its real size) or as one PSD (a spot channel per film, the way
//! Photoshop separations are kept), plus the info page alone as a PDF.

use crate::sablon::{Bits, Film};
use anyhow::{bail, Context, Result};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};

// ---------------------------------------------------------------- registration marks

/// the symbol of a registration mark
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum MarkShape {
    /// a cross in a circle (the usual one)
    #[default]
    CrossCircle,
    /// a plain cross
    Cross,
    /// a cross in two circles (bullseye)
    Target,
    /// a cross in a square
    Square,
    /// a cross in a diamond
    Diamond,
}

/// the registration marks of every film: where, which symbol, how big and how thick.
/// The same on every film, so the films line up on a light table and on the press
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Marks {
    /// a mark at the middle of the top / bottom / left / right border
    pub top: bool,
    pub bottom: bool,
    pub left: bool,
    pub right: bool,
    /// corner marks: two short lines at each corner of the design, just outside it
    pub corners: bool,
    pub shape: MarkShape,
    /// overall width of a mark (mm)
    pub size_mm: f64,
    /// line thickness (mm)
    pub line_mm: f64,
}

impl Default for Marks {
    fn default() -> Marks {
        Marks { top: true, bottom: true, left: true, right: true, corners: false, shape: MarkShape::CrossCircle, size_mm: 10.0, line_mm: 0.25 }
    }
}

/// corner marks: the gap between the design and a corner line, and the longest line
const CORNER_GAP_MM: f64 = 1.5;
const CORNER_LEN_MM: f64 = 6.0;

impl Marks {
    pub fn validate(&self) -> Result<()> {
        if !(self.size_mm.is_finite() && (3.0..=30.0).contains(&self.size_mm)) {
            bail!("registration mark size must be 3–30 mm");
        }
        if !(self.line_mm.is_finite() && (0.05..=2.0).contains(&self.line_mm)) {
            bail!("registration mark line must be 0.05–2 mm");
        }
        if self.line_mm * 4.0 > self.size_mm {
            bail!("registration mark line too thick for its size");
        }
        Ok(())
    }
    fn sides(&self) -> bool {
        self.top || self.bottom || self.left || self.right
    }
    /// the film border (mm) the chosen marks need; 0 without marks
    pub fn min_margin_mm(&self) -> f64 {
        let side = if self.sides() { self.size_mm + self.line_mm + 1.0 } else { 0.0 };
        let corner = if self.corners { CORNER_GAP_MM + 2.0 + self.line_mm } else { 0.0 };
        side.max(corner)
    }
}

/// is (dx, dy) (pixels from the mark centre) on the mark? `half` = half its width,
/// `t` = half the line thickness
fn on_mark(shape: MarkShape, dx: f64, dy: f64, half: f64, t: f64) -> bool {
    let (ax, ay) = (dx.abs(), dy.abs());
    if (ax <= t && ay <= half) || (ay <= t && ax <= half) {
        return true;
    }
    let ring = |r: f64| ((dx * dx + dy * dy).sqrt() - r).abs() <= t;
    match shape {
        MarkShape::Cross => false,
        MarkShape::CrossCircle => ring(half * 0.75),
        MarkShape::Target => ring(half * 0.75) || ring(half * 0.42),
        MarkShape::Square => (ax.max(ay) - half * 0.7).abs() <= t,
        MarkShape::Diamond => ((ax + ay) - half * 0.85).abs() <= t * std::f64::consts::SQRT_2,
    }
}

// ---------------------------------------------------------------- film sheet

/// one film on its sheet: the design area `bits` in a border of `pad` pixels holding the
/// registration marks and the label. Rows come out as 8-bit gray, 0 = ink (black on the
/// film), 255 = clear
pub struct Sheet<'a> {
    bits: &'a Bits,
    pad: usize,
    /// sheet size (pixels)
    pub w: usize,
    pub h: usize,
    /// centre of each side mark (pixels, may be half way between two pixels)
    centres: Vec<(f64, f64)>,
    half: f64,
    t: f64,
    shape: MarkShape,
    /// corner lines: x0, y0, x1, y1 (end exclusive)
    rects: Vec<[usize; 4]>,
    label: Vec<[u8; 7]>,
    scale: usize,
    lx: usize,
    ly: usize,
}

impl<'a> Sheet<'a> {
    /// `label`: film number, ink ... (drawn with the built-in 5 x 7 font: letters,
    /// digits and . , - % / : ( ) # + °). Marks that do not fit the border are left out
    /// (see `Marks::min_margin_mm`)
    pub fn new(film: &'a Film, dpi: f64, margin_mm: f64, marks: &Marks, label: &str) -> Sheet<'a> {
        let bits = &film.bits;
        let px = |mm: f64| mm / 25.4 * dpi;
        let pad = px(margin_mm.max(0.0)).round() as usize;
        let (w, h) = (bits.w + 2 * pad, bits.h + 2 * pad);
        let lw = px(marks.line_mm).round().max(1.0);
        let t = lw / 2.0;
        let half = (px(marks.size_mm) / 2.0).round();
        // an odd line width is centred on a pixel, an even one between two
        let off = if lw as usize % 2 == 1 { 0.5 } else { 0.0 };
        let mid = |n: usize| (n / 2) as f64 + off;
        let edge = (pad / 2) as f64 + off;
        let mut centres = Vec::new();
        // x of the top and bottom marks (the label keeps clear of them)
        let (mut top_x, mut bottom_x) = (None, None);
        if pad as f64 >= 2.0 * half + lw {
            if marks.top {
                centres.push((mid(w), edge));
                top_x = Some(mid(w));
            }
            if marks.bottom {
                centres.push((mid(w), (h - pad + pad / 2) as f64 + off));
                bottom_x = Some(mid(w));
            }
            if marks.left {
                centres.push((edge, mid(h)));
            }
            if marks.right {
                centres.push(((w - pad + pad / 2) as f64 + off, mid(h)));
            }
        }
        let mut rects = Vec::new();
        let gap = px(CORNER_GAP_MM).round() as usize;
        let len = (px(CORNER_LEN_MM).round() as usize).min(pad.saturating_sub(gap + px(0.5).round() as usize));
        let lwu = lw as usize;
        if marks.corners && len >= px(1.5).round() as usize && pad > gap + len {
            let (x0, y0, x1, y1) = (pad, pad, pad + bits.w, pad + bits.h);
            for &(cx, left) in &[(x0, true), (x1, false)] {
                for &(cy, top) in &[(y0, true), (y1, false)] {
                    // the line on the design edge (centred on it)
                    let ly0 = cy.saturating_sub(lwu / 2).min(h - lwu);
                    let lx0 = cx.saturating_sub(lwu / 2).min(w - lwu);
                    let hx = if left { [cx - gap - len, cx - gap] } else { [cx + gap, cx + gap + len] };
                    let vy = if top { [cy - gap - len, cy - gap] } else { [cy + gap, cy + gap + len] };
                    rects.push([hx[0], ly0, hx[1], ly0 + lwu]);
                    rects.push([lx0, vy[0], lx0 + lwu, vy[1]]);
                }
            }
        }
        // the label at the top left of the border (right of the corner lines), at the
        // bottom left when the top mark is in the way, else cut short
        let scale = ((dpi / 100.0).round() as usize).max(2);
        let mut label: Vec<[u8; 7]> = label.chars().map(crate::testsheet::glyph).collect();
        let lh = 7 * scale;
        let lx = if !rects.is_empty() { pad + px(2.0).round() as usize } else { pad.max(4) / 4 + 2 };
        let ly_top = pad.saturating_sub(lh) / 2;
        let ly_bottom = h - pad + pad.saturating_sub(lh) / 2;
        let room = |cy_mark: Option<f64>| -> usize {
            // characters that fit before the mark (or the sheet edge)
            let end = cy_mark.map_or(w as f64 - lx as f64 / 2.0, |cx| cx - half - lw - px(2.0));
            ((end - lx as f64).max(0.0) / (6 * scale) as f64) as usize
        };
        let (need, rt, rb) = (label.len(), room(top_x), room(bottom_x));
        let (ly, fit) = if rt >= need || rt >= rb { (ly_top, rt) } else { (ly_bottom, rb) };
        label.truncate(fit);
        if pad < lh + 2 {
            label.clear();
        }
        Sheet { bits, pad, w, h, centres, half, t, shape: marks.shape, rects, label, scale, lx, ly }
    }

    /// row `y` of the sheet into `out` (`w` bytes)
    pub fn row(&self, y: usize, out: &mut [u8]) {
        out.fill(255);
        let (pad, bw) = (self.pad, self.bits.w);
        if y >= pad && y < pad + self.bits.h {
            let base = (y - pad) * bw;
            for x in 0..bw {
                if self.bits.get(base + x) {
                    out[pad + x] = 0;
                }
            }
        }
        let yc = y as f64 + 0.5;
        let reach = self.half + self.t + 1.0;
        for &(cx, cy) in &self.centres {
            if (yc - cy).abs() > reach {
                continue;
            }
            let x0 = (cx - reach).max(0.0) as usize;
            let x1 = ((cx + reach) as usize + 1).min(self.w);
            for (x, o) in out.iter_mut().enumerate().take(x1).skip(x0) {
                if on_mark(self.shape, x as f64 + 0.5 - cx, yc - cy, self.half, self.t) {
                    *o = 0;
                }
            }
        }
        for r in &self.rects {
            if y >= r[1] && y < r[3] {
                out[r[0]..r[2]].fill(0);
            }
        }
        let s = self.scale;
        if !self.label.is_empty() && y >= self.ly && y < self.ly + 7 * s {
            let gy = (y - self.ly) / s;
            for (ci, g) in self.label.iter().enumerate() {
                for cx in 0..5 {
                    if g[gy] & (1 << (4 - cx)) != 0 {
                        let x = self.lx + (ci * 6 + cx) * s;
                        if x + s <= self.w {
                            out[x..x + s].fill(0);
                        }
                    }
                }
            }
        }
    }

    /// rows y0..y1 one after another, made in parallel
    fn rows(&self, y0: usize, y1: usize) -> Vec<u8> {
        let mut v = vec![0u8; (y1 - y0) * self.w];
        v.par_chunks_mut(self.w).enumerate().for_each(|(i, r)| self.row(y0 + i, r));
        v
    }

    /// the sheet as a grayscale PNG (black = ink)
    pub fn save_png(&self, dpi: f64, path: &Path) -> Result<()> {
        crate::io::write_png_gray_rows(self.w, self.h, dpi, path, |y0, y1| Ok(self.rows(y0, y1)))
    }

    /// `save_png` into memory (the browser version)
    pub fn png_bytes(&self, dpi: f64) -> Result<Vec<u8>> {
        crate::io::png_gray_rows_vec(self.w, self.h, dpi, |y0, y1| Ok(self.rows(y0, y1)))
    }
}

// ---------------------------------------------------------------- write via a .part file

/// where a file goes: to disk, or to memory (the browser version)
pub enum Dest<'a> {
    File(&'a Path),
    Memory(&'a mut Vec<u8>),
}

/// write to `dest`; a file goes through `path.part`, renamed when complete (no
/// half-written file)
fn write_atomic(dest: Dest, f: impl FnOnce(&mut Counter<&mut dyn Write>) -> Result<()>) -> Result<()> {
    let path = match dest {
        Dest::Memory(v) => return f(&mut Counter { inner: v as &mut dyn Write, n: 0 }),
        Dest::File(path) => path,
    };
    let mut part = path.as_os_str().to_owned();
    part.push(".part");
    let part = PathBuf::from(part);
    let r = (|| {
        let file = File::create(&part).with_context(|| format!("cannot create {}", path.display()))?;
        let mut buf = BufWriter::with_capacity(1 << 20, file);
        let mut w = Counter { inner: &mut buf as &mut dyn Write, n: 0 };
        f(&mut w)?;
        w.inner.flush()?;
        drop(buf); // closes the file before the rename (w only borrowed it)
        std::fs::rename(&part, path).with_context(|| format!("cannot write {}", path.display()))
    })();
    if r.is_err() {
        let _ = std::fs::remove_file(&part);
    }
    r
}

/// a writer that counts the bytes written (PDF object offsets)
struct Counter<W: Write> {
    inner: W,
    n: u64,
}

impl<W: Write> Write for Counter<W> {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        let k = self.inner.write(b)?;
        self.n += k as u64;
        Ok(k)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        self.inner.flush()
    }
}

// ---------------------------------------------------------------- info page

/// the info page: what the films are for, written by the app (its own language)
#[derive(Clone, Debug, Default)]
pub struct InfoSheet {
    pub title: String,
    /// small lines under the title
    pub lines: Vec<String>,
    /// key / value pairs next to the preview (size, DPI, LPI, shirt ...)
    pub meta: Vec<(String, String)>,
    /// the film table: column titles and widths (pt; together at most 515)
    pub columns: Vec<(String, f32)>,
    pub rows: Vec<InfoRow>,
    pub notes_title: String,
    pub notes: Vec<String>,
    /// small text at the bottom of every info page
    pub footer: String,
}

#[derive(Clone, Debug, Default)]
pub struct InfoRow {
    /// a colour square before the second cell (the ink)
    pub swatch: Option<[u8; 3]>,
    pub cells: Vec<String>,
}

/// the picture on the info page: the simulated print (RGBA, alpha 0 = no ink) on `bg`
pub struct Preview<'a> {
    pub rgba: &'a [u8],
    pub w: usize,
    pub h: usize,
    pub bg: [u8; 3],
}

/// Helvetica widths (1/1000 em) of ' '..'~'
const HELV: [u16; 95] = [
    278, 278, 355, 556, 556, 889, 667, 191, 333, 333, 389, 584, 278, 333, 278, 278, 556, 556, 556, 556, 556, 556, 556, 556, 556, 556, 278, 278, 584, 584, 584, 556, 1015, 667, 667, 722, 722, 667, 611, 778, 722, 278, 500, 667, 556, 833, 722, 778, 667, 778, 722, 667, 611, 722, 667, 944, 667, 667, 611, 278, 278, 278, 469, 556, 333, 556, 556, 500, 556, 556, 278, 556, 556, 222, 222, 500, 222, 833, 556, 556, 556, 556, 333, 500, 278, 556, 500, 722, 500, 500, 500, 334, 260, 334, 584,
];

/// a character in WinAnsiEncoding (the PDF base fonts), '?' when it has none
fn win(c: char) -> u8 {
    match c {
        ' '..='~' => c as u8,
        '\u{a0}'..='\u{ff}' => c as u32 as u8,
        '€' => 0x80,
        '…' => 0x85,
        '•' => 0x95,
        '–' => 0x96,
        '—' => 0x97,
        '‘' => 0x91,
        '’' => 0x92,
        '“' => 0x93,
        '”' => 0x94,
        '™' => 0x99,
        _ => b'?',
    }
}

/// width of `s` in points at `size` (bold a little wider)
fn text_w(s: &str, size: f32, bold: bool) -> f32 {
    let em: u32 = s
        .chars()
        .map(|c| match win(c) {
            b @ 32..=126 => HELV[(b - 32) as usize] as u32,
            0xB7 | 0x95 => 350,
            0xB0 => 400,
            0xD7 => 584,
            _ => 556,
        })
        .sum();
    em as f32 / 1000.0 * size * if bold { 1.06 } else { 1.0 }
}

/// `s` cut (with "…") to fit `max` points
fn fit(s: &str, size: f32, bold: bool, max: f32) -> String {
    if text_w(s, size, bold) <= max {
        return s.to_string();
    }
    let mut out: String = s.to_string();
    while !out.is_empty() && text_w(&format!("{out}…"), size, bold) > max {
        out.pop();
    }
    format!("{}…", out.trim_end())
}

/// `s` broken into lines of at most `max` points
fn wrap(s: &str, size: f32, max: f32) -> Vec<String> {
    let mut lines = Vec::new();
    let mut cur = String::new();
    for word in s.split_whitespace() {
        let next = if cur.is_empty() { word.to_string() } else { format!("{cur} {word}") };
        if text_w(&next, size, false) > max && !cur.is_empty() {
            lines.push(std::mem::take(&mut cur));
            cur = fit(word, size, false, max);
        } else {
            cur = fit(&next, size, false, max);
        }
    }
    if !cur.is_empty() {
        lines.push(cur);
    }
    lines
}

/// a PDF literal string
fn pdf_str(s: &str) -> Vec<u8> {
    let mut v = vec![b'('];
    for c in s.chars() {
        let b = win(c);
        if matches!(b, b'(' | b')' | b'\\') {
            v.push(b'\\');
        }
        v.push(b);
    }
    v.push(b')');
    v
}

/// one page of PDF drawing operators
#[derive(Default)]
struct Ops(Vec<u8>);

impl Ops {
    fn raw(&mut self, s: &str) {
        self.0.extend_from_slice(s.as_bytes());
        self.0.push(b'\n');
    }
    /// text at (x, y) (baseline), gray level `g` (0 = black)
    fn text(&mut self, x: f32, y: f32, size: f32, bold: bool, g: f32, s: &str) {
        self.raw(&format!("BT /{} {size} Tf {g:.2} g {x:.2} {y:.2} Td", if bold { "F2" } else { "F1" }));
        self.0.extend(pdf_str(s));
        self.raw(" Tj ET");
    }
    fn rect_fill(&mut self, x: f32, y: f32, w: f32, h: f32, rgb: [f32; 3]) {
        self.raw(&format!("{:.3} {:.3} {:.3} rg {x:.2} {y:.2} {w:.2} {h:.2} re f", rgb[0], rgb[1], rgb[2]));
    }
    fn rect_stroke(&mut self, x: f32, y: f32, w: f32, h: f32, g: f32, lw: f32) {
        self.raw(&format!("{g:.2} G {lw:.2} w {x:.2} {y:.2} {w:.2} {h:.2} re S"));
    }
    fn hline(&mut self, x0: f32, x1: f32, y: f32, g: f32, lw: f32) {
        self.raw(&format!("{g:.2} G {lw:.2} w {x0:.2} {y:.2} m {x1:.2} {y:.2} l S"));
    }
}

const A4: (f32, f32) = (595.28, 841.89);
const MARGIN: f32 = 40.0;

/// the info pages' drawing operators (the preview image, if any, is /Pv on page 1)
fn info_pages(info: &InfoSheet, preview: Option<(usize, usize)>) -> Vec<Ops> {
    let (pw, ph) = A4;
    let full = pw - 2.0 * MARGIN;
    let mut pages = vec![Ops::default()];
    let mut y = ph - MARGIN;
    let mut p = &mut pages[0];
    y -= 18.0;
    p.text(MARGIN, y, 17.0, true, 0.0, &fit(&info.title, 17.0, true, full));
    for l in &info.lines {
        y -= 13.0;
        p.text(MARGIN, y, 9.0, false, 0.35, &fit(l, 9.0, false, full));
    }
    y -= 14.0;
    p.hline(MARGIN, pw - MARGIN, y, 0.8, 0.6);
    y -= 14.0;
    // preview (left) and the key / value list (right)
    let top = y;
    let (bw, bh) = (230.0f32, 230.0f32);
    let mut left_bottom = top;
    if let Some((iw, ih)) = preview {
        let s = (bw / iw as f32).min(bh / ih as f32);
        let (dw, dh) = (iw as f32 * s, ih as f32 * s);
        let (x, yb) = (MARGIN + (bw - dw) / 2.0, top - dh);
        p.raw(&format!("q {dw:.2} 0 0 {dh:.2} {x:.2} {yb:.2} cm /Pv Do Q"));
        p.rect_stroke(x, yb, dw, dh, 0.75, 0.5);
        left_bottom = yb;
    }
    let mx = if preview.is_some() { MARGIN + bw + 22.0 } else { MARGIN };
    let kw = 92.0;
    let vw = pw - MARGIN - mx - kw;
    let mut my = top - 9.0;
    for (k, v) in &info.meta {
        p.text(mx, my, 8.0, true, 0.4, &fit(k, 8.0, true, kw - 6.0));
        let lines = wrap(v, 9.0, vw);
        for (i, l) in lines.iter().enumerate() {
            p.text(mx + kw, my - i as f32 * 11.0, 9.0, false, 0.0, l);
        }
        my -= 11.0 * lines.len().max(1) as f32 + 4.0;
    }
    y = left_bottom.min(my + 4.0) - 22.0;
    // the film table
    let row_h = 17.0;
    let header = |p: &mut Ops, y: f32| {
        p.rect_fill(MARGIN, y - 5.0, full, row_h, [0.93, 0.93, 0.93]);
        let mut x = MARGIN + 4.0;
        for (c, w) in &info.columns {
            p.text(x, y, 8.0, true, 0.3, &fit(c, 8.0, true, w - 6.0));
            x += w;
        }
    };
    let new_page = |pages: &mut Vec<Ops>| -> f32 {
        pages.push(Ops::default());
        ph - MARGIN - 12.0
    };
    if !info.columns.is_empty() {
        header(p, y);
        y -= row_h;
        for r in &info.rows {
            if y < MARGIN + 30.0 {
                y = new_page(&mut pages);
                p = pages.last_mut().unwrap();
                header(p, y);
                y -= row_h;
            }
            let mut x = MARGIN + 4.0;
            for (i, (c, (_, w))) in r.cells.iter().zip(&info.columns).enumerate() {
                let mut tx = x;
                let mut room = w - 6.0;
                if i == 1 {
                    if let Some(rgb) = r.swatch {
                        p.rect_fill(x, y - 2.0, 10.0, 10.0, rgb.map(|v| v as f32 / 255.0));
                        p.rect_stroke(x, y - 2.0, 10.0, 10.0, 0.55, 0.5);
                        tx += 15.0;
                        room -= 15.0;
                    }
                }
                p.text(tx, y, 9.0, i == 0, 0.0, &fit(c, 9.0, i == 0, room));
                x += w;
            }
            p.hline(MARGIN, pw - MARGIN, y - 5.5, 0.85, 0.4);
            y -= row_h;
        }
        y -= 10.0;
    }
    // notes
    if !info.notes.is_empty() {
        if y < MARGIN + 50.0 {
            y = new_page(&mut pages);
            p = pages.last_mut().unwrap();
        }
        y -= 4.0;
        p.text(MARGIN, y, 10.0, true, 0.0, &info.notes_title);
        y -= 15.0;
        for n in &info.notes {
            let lines = wrap(n, 9.0, full - 12.0);
            if y - 12.0 * (lines.len() as f32) < MARGIN + 14.0 {
                y = new_page(&mut pages);
                p = pages.last_mut().unwrap();
            }
            p.text(MARGIN, y, 9.0, false, 0.35, "•");
            for l in lines {
                p.text(MARGIN + 12.0, y, 9.0, false, 0.0, &l);
                y -= 12.0;
            }
            y -= 3.0;
        }
    }
    let n = pages.len();
    for (i, p) in pages.iter_mut().enumerate() {
        let num = format!("{}/{n}", i + 1);
        p.text(MARGIN, MARGIN - 18.0, 7.5, false, 0.5, &fit(&info.footer, 7.5, false, full - 40.0));
        p.text(pw - MARGIN - text_w(&num, 7.5, false), MARGIN - 18.0, 7.5, false, 0.5, &num);
    }
    pages
}

/// the preview at most `max` pixels across, on its background, as RGB
fn preview_rgb(pv: &Preview, max: usize) -> (Vec<u8>, usize, usize) {
    let f = pv.w.max(pv.h).div_ceil(max).max(1);
    let (w, h) = (pv.w.div_ceil(f), pv.h.div_ceil(f));
    let bg = pv.bg.map(|v| v as f32);
    let mut out = vec![0u8; w * h * 3];
    out.par_chunks_mut(w * 3).enumerate().for_each(|(y, row)| {
        for x in 0..w {
            let (mut s, mut n) = ([0f32; 3], 0f32);
            for yy in y * f..((y + 1) * f).min(pv.h) {
                for xx in x * f..((x + 1) * f).min(pv.w) {
                    let q = (yy * pv.w + xx) * 4;
                    let a = pv.rgba[q + 3] as f32 / 255.0;
                    for c in 0..3 {
                        s[c] += pv.rgba[q + c] as f32 * a + bg[c] * (1.0 - a);
                    }
                    n += 1.0;
                }
            }
            for c in 0..3 {
                row[x * 3 + c] = (s[c] / n.max(1.0)).round() as u8;
            }
        }
    });
    (out, w, h)
}

/// a PDF being written: object offsets by id (1-based)
struct Pdf<'w, W: Write> {
    w: &'w mut Counter<W>,
    offsets: Vec<u64>,
}

impl<W: Write> Pdf<'_, W> {
    fn alloc(&mut self) -> usize {
        self.offsets.push(0);
        self.offsets.len()
    }
    fn begin(&mut self, id: usize) -> Result<()> {
        self.offsets[id - 1] = self.w.n;
        writeln!(self.w, "{id} 0 obj")?;
        Ok(())
    }
    fn obj(&mut self, id: usize, body: &str) -> Result<()> {
        self.begin(id)?;
        write!(self.w, "{body}\nendobj\n")?;
        Ok(())
    }
    fn stream(&mut self, id: usize, dict: &str, data: &[u8]) -> Result<()> {
        self.begin(id)?;
        write!(self.w, "<< {dict} /Length {} >>\nstream\n", data.len())?;
        self.w.write_all(data)?;
        write!(self.w, "\nendstream\nendobj\n")?;
        Ok(())
    }
    /// a Flate stream of the bytes `next` hands over chunk after chunk (`None` at the
    /// end; deflated on all cores), its length as object `len_id`
    fn deflate_stream(&mut self, id: usize, dict: &str, next: impl FnMut() -> Result<Option<Vec<u8>>>) -> Result<()> {
        let len_id = self.alloc();
        self.begin(id)?;
        write!(self.w, "<< {dict} /Filter /FlateDecode /Length {len_id} 0 R >>\nstream\n")?;
        let start = self.w.n;
        crate::io::write_zlib(&mut *self.w, 6, next)?;
        let len = self.w.n - start;
        write!(self.w, "\nendstream\nendobj\n")?;
        self.obj(len_id, &len.to_string())
    }
}

/// one PDF: the info page(s), then each sheet on its own page at its real size (1-bit,
/// black = ink). Without sheets it is the info page alone
pub fn write_pdf(path: &Path, info: &InfoSheet, preview: Option<Preview>, sheets: &[Sheet], dpi: f64) -> Result<()> {
    pdf_to(Dest::File(path), info, preview, sheets, dpi)
}

/// `write_pdf` into memory (the browser version)
pub fn pdf_bytes(info: &InfoSheet, preview: Option<Preview>, sheets: &[Sheet], dpi: f64) -> Result<Vec<u8>> {
    let mut v = Vec::new();
    pdf_to(Dest::Memory(&mut v), info, preview, sheets, dpi)?;
    Ok(v)
}

/// `write_pdf` to `dest`
pub fn pdf_to(dest: Dest, info: &InfoSheet, preview: Option<Preview>, sheets: &[Sheet], dpi: f64) -> Result<()> {
    let pv = preview.map(|p| preview_rgb(&p, 1400));
    let pages_ops = info_pages(info, pv.as_ref().map(|p| (p.1, p.2)));
    write_atomic(dest, |w| {
        w.write_all(b"%PDF-1.4\n%\xE2\xE3\xCF\xD3\n")?;
        let mut pdf = Pdf { w, offsets: Vec::new() };
        let (catalog, pages, f1, f2) = (pdf.alloc(), pdf.alloc(), pdf.alloc(), pdf.alloc());
        pdf.obj(f1, "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>")?;
        pdf.obj(f2, "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica-Bold /Encoding /WinAnsiEncoding >>")?;
        let mut kids = Vec::new();
        let pv_id = match pv {
            Some((rgb, iw, ih)) => {
                let id = pdf.alloc();
                let mut once = Some(rgb);
                pdf.deflate_stream(id, &format!("/Type /XObject /Subtype /Image /Width {iw} /Height {ih} /ColorSpace /DeviceRGB /BitsPerComponent 8"), || Ok(once.take()))?;
                Some(id)
            }
            None => None,
        };
        for (i, ops) in pages_ops.iter().enumerate() {
            let (page, content) = (pdf.alloc(), pdf.alloc());
            pdf.stream(content, "", &ops.0)?;
            let xo = match (i, pv_id) {
                (0, Some(id)) => format!(" /XObject << /Pv {id} 0 R >>"),
                _ => String::new(),
            };
            pdf.obj(
                page,
                &format!(
                    "<< /Type /Page /Parent {pages} 0 R /MediaBox [0 0 {:.2} {:.2}] /Resources << /Font << /F1 {f1} 0 R /F2 {f2} 0 R >>{xo} >> /Contents {content} 0 R >>",
                    A4.0, A4.1
                ),
            )?;
            kids.push(page);
        }
        for s in sheets {
            let (img, page, content) = (pdf.alloc(), pdf.alloc(), pdf.alloc());
            let (sw, sh) = (s.w, s.h);
            // 1 bit per pixel, 1 = white, rows padded to a byte; about 4 MB of rows at once
            let rb = sw.div_ceil(8);
            let step = ((4 << 20) / rb).max(1);
            let mut y0 = 0;
            pdf.deflate_stream(img, &format!("/Type /XObject /Subtype /Image /Width {sw} /Height {sh} /ColorSpace /DeviceGray /BitsPerComponent 1"), || {
                if y0 >= sh {
                    return Ok(None);
                }
                let y1 = (y0 + step).min(sh);
                let mut packed = vec![0u8; (y1 - y0) * rb];
                packed.par_chunks_mut(rb).enumerate().for_each_init(
                    || vec![0u8; sw],
                    |g, (i, o)| {
                        s.row(y0 + i, g);
                        for (x, &v) in g.iter().enumerate() {
                            if v != 0 {
                                o[x >> 3] |= 0x80 >> (x & 7);
                            }
                        }
                    },
                );
                y0 = y1;
                Ok(Some(packed))
            })?;
            let (pw, ph) = (sw as f64 / dpi * 72.0, sh as f64 / dpi * 72.0);
            pdf.stream(content, "", format!("q {pw:.3} 0 0 {ph:.3} 0 0 cm /Im Do Q").as_bytes())?;
            pdf.obj(page, &format!("<< /Type /Page /Parent {pages} 0 R /MediaBox [0 0 {pw:.3} {ph:.3}] /Resources << /XObject << /Im {img} 0 R >> >> /Contents {content} 0 R >>"))?;
            kids.push(page);
        }
        let k: Vec<String> = kids.iter().map(|k| format!("{k} 0 R")).collect();
        pdf.obj(pages, &format!("<< /Type /Pages /Kids [{}] /Count {} >>", k.join(" "), kids.len()))?;
        pdf.obj(catalog, &format!("<< /Type /Catalog /Pages {pages} 0 R >>"))?;
        let xref = pdf.w.n;
        let n = pdf.offsets.len();
        write!(pdf.w, "xref\n0 {}\n0000000000 65535 f \n", n + 1)?;
        for o in &pdf.offsets {
            writeln!(pdf.w, "{o:010} 00000 n ")?;
        }
        write!(pdf.w, "trailer\n<< /Size {} /Root {catalog} 0 R >>\nstartxref\n{xref}\n%%EOF\n", n + 1)?;
        Ok(())
    })
}

// ---------------------------------------------------------------- PSD

/// a spot channel of the PSD: its name, ink colour and solidity (0..1, how opaque
/// Photoshop shows it)
pub struct SpotChannel {
    pub name: String,
    pub rgb: [u8; 3],
    pub solidity: f32,
}

/// PackBits (the PSD RLE) of one row
fn packbits(src: &[u8], out: &mut Vec<u8>) {
    let n = src.len();
    let mut i = 0;
    while i < n {
        let mut r = 1;
        while i + r < n && r < 128 && src[i + r] == src[i] {
            r += 1;
        }
        if r >= 2 {
            out.push((257 - r) as u8);
            out.push(src[i]);
            i += r;
        } else {
            let start = i;
            i += 1;
            while i < n && i - start < 128 && !(i + 2 < n && src[i] == src[i + 1] && src[i] == src[i + 2]) {
                i += 1;
            }
            out.push((i - start - 1) as u8);
            out.extend_from_slice(&src[start..i]);
        }
    }
}

/// PackBits back (tests)
pub fn unpackbits(src: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < src.len() {
        let h = src[i] as i8;
        i += 1;
        if h >= 0 {
            let k = h as usize + 1;
            out.extend_from_slice(&src[i..i + k]);
            i += k;
        } else if h != -128 {
            out.extend(std::iter::repeat_n(src[i], (1 - h as isize) as usize));
            i += 1;
        }
    }
    out
}

/// one PSD (RGB, 8 bit): the composite is the shirt colour `bg`, and each sheet is a
/// spot channel (in print order, black = ink, as Photoshop shows a spot channel), with
/// its name, ink colour and the resolution. All sheets the same size, at most 30000 px
pub fn write_psd(path: &Path, sheets: &[Sheet], spots: &[SpotChannel], bg: [u8; 3], dpi: f64) -> Result<()> {
    psd_to(Dest::File(path), sheets, spots, bg, dpi)
}

/// `write_psd` into memory (the browser version)
pub fn psd_bytes(sheets: &[Sheet], spots: &[SpotChannel], bg: [u8; 3], dpi: f64) -> Result<Vec<u8>> {
    let mut v = Vec::new();
    psd_to(Dest::Memory(&mut v), sheets, spots, bg, dpi)?;
    Ok(v)
}

/// `write_psd` to `dest`
pub fn psd_to(dest: Dest, sheets: &[Sheet], spots: &[SpotChannel], bg: [u8; 3], dpi: f64) -> Result<()> {
    let Some(first) = sheets.first() else { bail!("no films") };
    let (w, h) = (first.w, first.h);
    if sheets.iter().any(|s| s.w != w || s.h != h) || spots.len() != sheets.len() {
        bail!("films of different sizes");
    }
    if w > 30000 || h > 30000 {
        bail!("PSD at most 30000 x 30000 pixels ({w} x {h}); use PDF or PNG");
    }
    if 3 + sheets.len() > 56 {
        bail!("PSD at most 53 spot channels");
    }
    // the composite rows (all the same) and each film's row lengths first
    let mut solid = Vec::new();
    let flat: Vec<Vec<u8>> = bg
        .iter()
        .map(|&v| {
            solid.clear();
            packbits(&vec![v; w], &mut solid);
            solid.clone()
        })
        .collect();
    let lens: Vec<Vec<u16>> = sheets
        .iter()
        .map(|s| {
            (0..h)
                .into_par_iter()
                .map_init(
                    || (vec![0u8; w], Vec::new()),
                    |(row, out), y| {
                        s.row(y, row);
                        out.clear();
                        packbits(row, out);
                        out.len() as u16
                    },
                )
                .collect()
        })
        .collect();
    write_atomic(dest, |f| {
        let u16b = |v: usize| (v as u16).to_be_bytes();
        let u32b = |v: usize| (v as u32).to_be_bytes();
        f.write_all(b"8BPS")?;
        f.write_all(&1u16.to_be_bytes())?;
        f.write_all(&[0; 6])?;
        f.write_all(&u16b(3 + sheets.len()))?;
        f.write_all(&u32b(h))?;
        f.write_all(&u32b(w))?;
        f.write_all(&8u16.to_be_bytes())?;
        f.write_all(&3u16.to_be_bytes())?; // RGB
        f.write_all(&0u32.to_be_bytes())?; // no colour mode data
        // image resources
        let mut res = Vec::new();
        let mut block = |id: u16, data: &[u8]| {
            res.extend_from_slice(b"8BIM");
            res.extend_from_slice(&id.to_be_bytes());
            res.extend_from_slice(&[0, 0]); // empty name, padded
            res.extend_from_slice(&(data.len() as u32).to_be_bytes());
            res.extend_from_slice(data);
            if data.len() % 2 == 1 {
                res.push(0);
            }
        };
        // 1005 resolution: pixels per inch, sizes shown in cm
        let fixed = ((dpi * 65536.0).round() as u32).to_be_bytes();
        let mut r = Vec::new();
        for _ in 0..2 {
            r.extend_from_slice(&fixed);
            r.extend_from_slice(&1u16.to_be_bytes());
            r.extend_from_slice(&2u16.to_be_bytes());
        }
        block(1005, &r);
        // 1006 channel names (Pascal, Latin), 1045 the same in Unicode
        let mut pas = Vec::new();
        let mut uni = Vec::new();
        for s in spots {
            let b: Vec<u8> = s.name.chars().map(win).take(255).collect();
            pas.push(b.len() as u8);
            pas.extend_from_slice(&b);
            let u: Vec<u16> = s.name.encode_utf16().collect();
            uni.extend_from_slice(&((u.len() + 1) as u32).to_be_bytes());
            for c in u {
                uni.extend_from_slice(&c.to_be_bytes());
            }
            uni.extend_from_slice(&[0, 0]);
        }
        block(1006, &pas);
        block(1045, &uni);
        // 1053 an id per channel, numbered 3, 4, 5, ... as Photoshop numbers them: readers
        // take a channel with id 0, or a file with no ids, as the composite's transparency
        let ids: Vec<u8> = (0..spots.len()).flat_map(|i| (3 + i as u32).to_be_bytes()).collect();
        block(1053, &ids);
        // 1077 display info: each channel a spot colour (RGB), its solidity
        let mut di = 1u32.to_be_bytes().to_vec();
        for s in spots {
            di.extend_from_slice(&0u16.to_be_bytes());
            for c in s.rgb {
                di.extend_from_slice(&(c as u16 * 257).to_be_bytes());
            }
            di.extend_from_slice(&0u16.to_be_bytes());
            di.extend_from_slice(&((s.solidity.clamp(0.0, 1.0) * 100.0).round() as u16).to_be_bytes());
            di.push(2);
        }
        block(1077, &di);
        f.write_all(&u32b(res.len()))?;
        f.write_all(&res)?;
        f.write_all(&0u32.to_be_bytes())?; // no layers
        // image data: RLE, every row's length, then the rows
        f.write_all(&1u16.to_be_bytes())?;
        for c in &flat {
            let l = (c.len() as u16).to_be_bytes();
            for _ in 0..h {
                f.write_all(&l)?;
            }
        }
        for l in &lens {
            let b: Vec<u8> = l.iter().flat_map(|v| v.to_be_bytes()).collect();
            f.write_all(&b)?;
        }
        for c in &flat {
            for _ in 0..h {
                f.write_all(c)?;
            }
        }
        for (s, l) in sheets.iter().zip(&lens) {
            for y0 in (0..h).step_by(256) {
                let y1 = (y0 + 256).min(h);
                let parts: Vec<Vec<u8>> = (y0..y1)
                    .into_par_iter()
                    .map_init(
                        || vec![0u8; w],
                        |row, y| {
                            s.row(y, row);
                            let mut out = Vec::new();
                            packbits(row, &mut out);
                            out
                        },
                    )
                    .collect();
                for (y, p) in (y0..y1).zip(parts) {
                    if p.len() != l[y] as usize {
                        bail!("film row changed while writing");
                    }
                    f.write_all(&p)?;
                }
            }
        }
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packbits_round_trip() {
        let mut rows: Vec<Vec<u8>> = vec![vec![], vec![7], vec![0; 1000], vec![1, 2], vec![1, 1], vec![1, 2, 2, 2, 3]];
        let mut x = 12345u32;
        rows.push(
            (0..3000)
                .map(|_| {
                    x = x.wrapping_mul(1103515245).wrapping_add(12345);
                    if x >> 28 < 6 {
                        0
                    } else {
                        (x >> 24) as u8
                    }
                })
                .collect(),
        );
        for r in rows {
            let mut p = Vec::new();
            packbits(&r, &mut p);
            assert_eq!(unpackbits(&p), r);
        }
    }

    #[test]
    fn marks_shapes_hit_their_centre_and_not_far_away() {
        for s in [MarkShape::CrossCircle, MarkShape::Cross, MarkShape::Target, MarkShape::Square, MarkShape::Diamond] {
            assert!(on_mark(s, 0.0, 0.0, 50.0, 1.0));
            assert!(!on_mark(s, 30.0, 30.0, 50.0, 1.0));
            assert!(!on_mark(s, 60.0, 0.5, 50.0, 1.0));
        }
        assert!(on_mark(MarkShape::CrossCircle, 37.5, 0.0, 50.0, 1.0));
        assert!(on_mark(MarkShape::CrossCircle, 26.5, 26.5, 50.0, 1.0));
        assert!(!on_mark(MarkShape::Cross, 26.5, 26.5, 50.0, 1.0));
        assert!(on_mark(MarkShape::Square, 35.0, 20.0, 50.0, 1.0));
        assert!(on_mark(MarkShape::Diamond, 21.25, 21.25, 50.0, 1.0));
    }
}
