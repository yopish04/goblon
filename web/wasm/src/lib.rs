//! StudioZea in the browser: the desktop app's engine commands (app/src-tauri/src/lib.rs)
//! for one Web Worker.
//!
//! The commands run on the worker's thread (the `threads` build spreads the engine's
//! work over the browser's cores with rayon). `process` only plans the print; the
//! worker then calls `render_step` (one band of rows, the band nearest the part the
//! viewer looks at) between its messages, so tiles and new settings are answered while
//! the print renders. Files come in and go out as bytes (no file system).
//!
//! Ported from the desktop backend: keep the messages, the info sheet and the file
//! names in step with it. Left out (the light version): AI upscale, automatic text
//! detection, batch export, gang sheet, projects and own textures.

use std::cell::OnceCell;
use std::io::Write as _;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use base64::Engine as _;
use serde::Serialize;
use studiozea_engine::band::{pixel_checks_for, tone_rgba, Overview, Packed, Plan};
use studiozea_engine::light::box_light;
use studiozea_engine::{distress, dtf, filmout, io, sablon, screen_info, Job, Prepared, ScreenInfo, Shirt};
use wasm_bindgen::prelude::*;
// `initThreadPool(n)` for the worker: rayon's pool on n Web Workers
#[cfg(all(target_arch = "wasm32", feature = "threads"))]
pub use wasm_bindgen_rayon::init_thread_pool;

// ---------------------------------------------------------------- language
/// interface language of the messages: English (default) or Indonesian; set by the UI
static EN: AtomicBool = AtomicBool::new(true);

fn en() -> bool {
    EN.load(Ordering::Relaxed)
}

/// the message in the interface language: tr!("Indonesia {x}", "English {x}")
macro_rules! tr {
    ($id:literal, $en:literal $(, $a:expr)* $(,)?) => {
        if en() { format!($en $(, $a)*) } else { format!($id $(, $a)*) }
    };
    // two ready strings (e.g. format! with named arguments)
    ($id:expr, $en:expr $(,)?) => {
        if en() { String::from($en) } else { String::from($id) }
    };
}

/// engine messages are Indonesian; in English the known phrases are translated
/// (longest first), the rest (numbers, names) stays as it is
fn eng(msg: impl Into<String>) -> String {
    let mut m: String = msg.into();
    if !en() {
        return m;
    }
    const T: &[(&str, &str)] = &[
        ("tidak bisa dibuka", "cannot be opened"),
        ("terlalu besar (maks.", "too large (max."),
        ("gambar kosong", "empty image"),
        ("belum memilih tekstur", "no texture chosen"),
        ("lapisan", "layer"),
        ("tekstur pustaka", "library texture"),
        ("tidak ada di versi ini", "is not in this version"),
        ("tidak bisa dibaca", "cannot be read"),
        ("format tidak dikenal (pakai PNG, JPG, TIFF, WebP atau BMP)", "unknown format (use PNG, JPG, TIFF, WebP or BMP)"),
        ("ukuran gambar tidak didukung", "image size not supported"),
        ("ukuran gambar 0", "image size 0"),
        ("file PNG terpotong", "PNG file is cut off"),
        ("tekstur", "texture"),
        ("ukuran kuas harus antara 1 dan", "brush size must be between 1 and"),
        ("coretan tidak valid", "invalid stroke"),
        ("terlalu banyak coretan", "too many strokes"),
        ("titik, maksimal", "points, max."),
        ("maksimal", "max."),
        ("maks.", "max."),
        ("dibatalkan", "cancelled"),
    ];
    for (a, b) in T {
        m = replace_words(&m, a, b);
    }
    m
}

/// part of a word or of a file path / name (never translated)
fn wordish(c: char) -> bool {
    c.is_alphanumeric() || "/\\_-.~".contains(c)
}

/// replace `a` by `b` where it stands on its own (not inside a word, path or file name;
/// a phrase ending in "(" or " " may touch what follows)
fn replace_words(m: &str, a: &str, b: &str) -> String {
    let mut out = String::with_capacity(m.len());
    let mut rest = m;
    while let Some(i) = rest.find(a) {
        let before = rest[..i].chars().next_back();
        let after = rest[i + a.len()..].chars().next();
        let open_end = a.ends_with(['(', ' ', '.']);
        let ok = !before.is_some_and(wordish) && (open_end || !after.is_some_and(|c| c.is_alphanumeric() || "/\\_-".contains(c)));
        out.push_str(&rest[..i]);
        out.push_str(if ok { b } else { a });
        rest = &rest[i + a.len()..];
    }
    out.push_str(rest);
    out
}

// ---------------------------------------------------------------- limits
const OVERVIEW_MAX: usize = 2048;
const TILE: usize = 512;
/// pixels per render band: half the desktop's, so the worker answers the viewer and new
/// settings between bands (a band takes well under a second)
const BAND_PX: usize = 2 << 20;
/// largest source image: a browser tab has at most 4 GB, and preparing needs about
/// 50-70 bytes per source pixel (the desktop takes 120 Mpx)
const MAX_SOURCE_PX: usize = 36_000_000;
/// largest print (the rendered print is kept as 0.5-1 byte per pixel)
const MAX_PRINT_PX: usize = 200_000_000;
/// largest separation: about 48 bytes per pixel while separating (the desktop: 125 Mpx)
const MAX_SEP_PX: usize = 40_000_000;

/// milliseconds since 1970 (the standard clock is not there in the browser)
fn now_ms() -> f64 {
    #[cfg(target_arch = "wasm32")]
    {
        js_sys::Date::now()
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64() * 1000.0)
    }
}

// ---------------------------------------------------------------- viewer images
/// image for the viewer: [u32 w][u32 h][u32 gen][u32 rows complete] + RGBA8
fn raw(w: usize, h: usize, gen: u32, complete: bool, rgba: &[u8]) -> Vec<u8> {
    let mut v = Vec::with_capacity(16 + rgba.len());
    for x in [w as u32, h as u32, gen, if complete { h as u32 } else { 0 }] {
        v.extend_from_slice(&x.to_le_bytes());
    }
    v.extend_from_slice(rgba);
    v
}

fn empty() -> Vec<u8> {
    vec![0u8; 16]
}

/// an RGBA8 overview: pixels, width, height
type OverviewPx = (Vec<u8>, usize, usize);

/// overview size of a w x h image: (box size, width, height)
fn overview_size(w: usize, h: usize) -> (usize, usize, usize) {
    let f = w.max(h).div_ceil(OVERVIEW_MAX).max(1);
    (f, w.div_ceil(f), h.div_ceil(f))
}

/// continuous-tone RGBA8 overview of a float image (box average, no big buffers)
fn tone_overview(rgb: &[f32], a: &[f32], w: usize, h: usize) -> OverviewPx {
    let (f, ow, oh) = overview_size(w, h);
    if f == 1 {
        return (tone_rgba(rgb, a), w, h);
    }
    (box_tone(rgb, a, w, h, 0, 0, ow, oh, f), ow, oh)
}

/// box-averaged straight-alpha RGBA8 of an 8-bit image region (f x f source pixels each)
fn box_rgba8(img: &io::Rgba8, x0: usize, y0: usize, tw: usize, th: usize, f: usize) -> Vec<u8> {
    let mut out = vec![0u8; tw * th * 4];
    for (ty, row) in out.chunks_mut(tw * 4).enumerate() {
        for tx in 0..tw {
            let (mut n, mut sa, mut s) = (0u64, 0u64, [0u64; 3]);
            for dy in 0..f {
                let y = y0 + ty * f + dy;
                if y >= img.h {
                    break;
                }
                for dx in 0..f {
                    let x = x0 + tx * f + dx;
                    if x >= img.w {
                        break;
                    }
                    let p = &img.px[(y * img.w + x) * 4..(y * img.w + x) * 4 + 4];
                    let a = if img.has_alpha { p[3] as u64 } else { 255 };
                    n += 1;
                    sa += a;
                    for c in 0..3 {
                        s[c] += p[c] as u64 * a;
                    }
                }
            }
            let o = &mut row[tx * 4..tx * 4 + 4];
            if n > 0 && sa > 0 {
                for c in 0..3 {
                    o[c] = ((s[c] + sa / 2) / sa) as u8;
                }
                o[3] = ((sa + n / 2) / n) as u8;
            }
        }
    }
    out
}

/// box-averaged straight-alpha RGBA8 of a float image region
#[allow(clippy::too_many_arguments)]
fn box_tone(rgb: &[f32], a: &[f32], w: usize, h: usize, x0: usize, y0: usize, tw: usize, th: usize, f: usize) -> Vec<u8> {
    let mut out = vec![0u8; tw * th * 4];
    for (ty, row) in out.chunks_mut(tw * 4).enumerate() {
        for tx in 0..tw {
            let (mut n, mut sa, mut s) = (0f32, 0f32, [0f32; 3]);
            for dy in 0..f {
                let y = y0 + ty * f + dy;
                if y >= h {
                    break;
                }
                for dx in 0..f {
                    let x = x0 + tx * f + dx;
                    if x >= w {
                        break;
                    }
                    let q = y * w + x;
                    n += 1.0;
                    sa += a[q];
                    for c in 0..3 {
                        s[c] += rgb[q * 3 + c] * a[q];
                    }
                }
            }
            let o = &mut row[tx * 4..tx * 4 + 4];
            if n > 0.0 && sa > 0.0 {
                for c in 0..3 {
                    o[c] = (s[c] / sa * 255.0).round().clamp(0.0, 255.0) as u8;
                }
                o[3] = (sa / n * 255.0).round().clamp(0.0, 255.0) as u8;
            }
        }
    }
    out
}

/// "Lindungi teks" mask as white with alpha = share of protected pixels (f x f mask
/// pixels each), for the viewer's hatching
fn box_mask(m: &[f32], w: usize, h: usize, tw: usize, th: usize, f: usize) -> Vec<u8> {
    let mut out = vec![0u8; tw * th * 4];
    for (ty, row) in out.chunks_mut(tw * 4).enumerate() {
        for tx in 0..tw {
            let (mut n, mut k) = (0u32, 0u32);
            for y in ty * f..((ty + 1) * f).min(h) {
                for x in tx * f..((tx + 1) * f).min(w) {
                    n += 1;
                    k += (m[y * w + x] >= 0.5) as u32;
                }
            }
            if k > 0 {
                row[tx * 4..tx * 4 + 4].copy_from_slice(&[255, 255, 255, ((k * 255 + n / 2) / n) as u8]);
            }
        }
    }
    out
}

/// a film as an RGBA "film positive": black where the ink prints, white elsewhere,
/// box-averaged f x f
fn box_film(bits: &sablon::Bits, x0: usize, y0: usize, tw: usize, th: usize, f: usize) -> Vec<u8> {
    let mut out = vec![255u8; tw * th * 4];
    for (ty, row) in out.chunks_mut(tw * 4).enumerate() {
        for tx in 0..tw {
            let (mut n, mut k) = (0u32, 0u32);
            for y in y0 + ty * f..(y0 + (ty + 1) * f).min(bits.h) {
                for x in x0 + tx * f..(x0 + (tx + 1) * f).min(bits.w) {
                    n += 1;
                    k += bits.get(y * bits.w + x) as u32;
                }
            }
            let v = (k * 255 + n / 2).checked_div(n).map_or(255, |q| 255 - q as u8);
            row[tx * 4..tx * 4 + 3].fill(v);
        }
    }
    out
}

/// a tile's place: (x0, y0, x1, y1, tw, th) in print pixels, None outside the print
fn tile_box(pw: usize, ph: usize, level: u32, tx: u32, ty: u32) -> Option<(usize, usize, usize, usize, usize, usize)> {
    let f = 1usize << level;
    let (x0, y0) = (tx as usize * TILE * f, ty as usize * TILE * f);
    if x0 >= pw || y0 >= ph {
        return None;
    }
    let tw = (pw - x0).div_ceil(f).min(TILE);
    let th = (ph - y0).div_ceil(f).min(TILE);
    Some((x0, y0, (x0 + tw * f).min(pw), (y0 + th * f).min(ph), tw, th))
}

// ---------------------------------------------------------------- job checks
/// what `prepare_source` depends on: the image, background options, crop, trim and the
/// shirt TYPE (not its colour)
fn prep_key(src_id: u32, job: &Job) -> String {
    let shirt = match job.settings.shirt {
        Shirt::Hitam => "hitam",
        Shirt::Putih => "putih",
        Shirt::Warna(_) => "warna",
    };
    serde_json::to_string(&(
        src_id,
        &job.remove_bg,
        job.bg_tolerance,
        job.bg_pockets,
        job.bg_smart,
        &job.crop,
        job.auto_trim,
        shirt,
        &job.erase,
        job.rotate,
        job.mirror,
        job.settings.protect_text,
        job.text_ai,
    ))
    .unwrap()
}

/// settings the engine cannot work with (the UI should not send them; old settings might)
fn check_job(job: &Job) -> Result<(), String> {
    let s = &job.settings;
    if !(s.dpi.is_finite() && (100.0..=720.0).contains(&s.dpi)) {
        return Err(tr!("DPI harus antara 100 dan 720", "DPI must be 100–720"));
    }
    if !(s.lpi.is_finite() && (3.0..=150.0).contains(&s.lpi)) {
        return Err(tr!("Ukuran pola (LPI) harus antara 3 dan 150", "LPI must be 3–150"));
    }
    if s.angle.is_some_and(|a| !a.is_finite()) {
        return Err(tr!("Sudut pola tidak valid", "Invalid screen angle"));
    }
    if !(s.shirt_cut.is_finite() && (0.0..=1.0).contains(&s.shirt_cut)) {
        return Err(tr!("Ambang warna kaos harus antara 0 dan 100 %", "Shirt colour threshold must be 0–100 %"));
    }
    if s.halftone_area.is_some_and(|a| !(a.is_finite() && (0.0..=1.0).contains(&a))) {
        return Err(tr!("Area halftone harus antara 1 dan 100 %", "Halftone area must be 1–100 %"));
    }
    if let Some([x0, y0, x1, y1]) = job.crop {
        if x1 <= x0 || y1 <= y0 {
            return Err(tr!("Kotak crop tidak valid", "Invalid crop box"));
        }
    }
    if let Some(cm) = job.width_cm {
        if !(cm.is_finite() && (0.5..=300.0).contains(&cm)) {
            return Err(tr!("Lebar harus antara 0,5 dan 300 cm", "Width must be 0.5–300 cm"));
        }
    }
    studiozea_engine::distress::validate(s).map_err(|e| tr!("Tekstur: {}", "Texture: {}", eng(e)))?;
    studiozea_engine::erase::validate(&job.erase).map_err(|e| tr!("Penghapus: {}", "Eraser: {}", eng(e)))?;
    if ![0, 90, 180, 270].contains(&job.rotate) {
        return Err(tr!("Putar harus 0, 90, 180 atau 270°", "Rotation must be 0, 90, 180 or 270°"));
    }
    Ok(())
}

fn cancelled() -> String {
    tr!("Dibatalkan (pengaturan berubah)", "Cancelled (settings changed)")
}

fn json<T: Serialize>(v: &T) -> String {
    serde_json::to_string(v).unwrap_or_default()
}

// ---------------------------------------------------------------- state
struct Source {
    /// increases with every opened image (part of the prepared-image cache key)
    id: u32,
    /// the opened image as 8-bit RGBA (floats only while preparing)
    img: io::Rgba8,
    name: String,
    overview: Vec<u8>,
    ov_wh: (usize, usize),
}

/// prepared image (+ its overview) for one prep key
struct PrepEntry {
    key: String,
    prep: Arc<Prepared>,
    overview: Arc<OverviewPx>,
}

/// one rendered (or rendering) print
struct RenderJob {
    gen: u32,
    plan: Plan,
    dpi: f64,
    packed: Packed,
    /// per band: finished?
    bands: Vec<bool>,
    band_rows: usize,
    overview: Overview,
    source_overview: Arc<OverviewPx>,
    /// the prepared image (its "Lindungi teks" mask for the viewer's hatching)
    prep: Arc<Prepared>,
    /// overview of that mask, made when the viewer first asks
    text_overview: OnceCell<OverviewPx>,
    /// checks of the bands rendered so far
    checks: io::Checks,
    /// all bands rendered: the checks of the whole print
    done: Option<io::Checks>,
    rows_done: usize,
    /// focus row (centre of the visible area) for band order
    focus: usize,
    t0: f64,
}

impl RenderJob {
    fn complete(&self, y0: usize, y1: usize) -> bool {
        let b0 = y0 / self.band_rows;
        let b1 = (y1.max(y0 + 1) - 1) / self.band_rows;
        (b0..=b1.min(self.bands.len() - 1)).all(|b| self.bands[b])
    }
}

/// the last separation: films, simulated print and the design at print size
struct SepJob {
    gen: u32,
    dpi: f64,
    plan: Plan,
    source_overview: Arc<OverviewPx>,
    films: Vec<sablon::Film>,
    preview: io::Rgba8,
    preview_overview: OverviewPx,
    lpi: f64,
    angle: f64,
    /// shirt colour (sRGB 0..1), for the print of some films only
    shirt: [f32; 3],
    /// the separation settings (the plain films of a vintage job are made with them)
    sep: sablon::SepSettings,
}

#[derive(Serialize)]
struct ImageInfo {
    /// changes with every opened image (viewer cache key)
    id: u32,
    name: String,
    w: usize,
    h: usize,
    has_alpha: bool,
    /// fully opaque (no transparent pixel)
    opaque: bool,
    /// colour of a flat background (0..255), None for transparent / busy borders
    background: Option<[u8; 3]>,
}

#[derive(Serialize)]
struct Processed {
    gen: u32,
    w: usize,
    h: usize,
    width_cm: f64,
    height_cm: f64,
    dpi: f64,
    screen: ScreenInfo,
    bg: Option<[u8; 3]>,
    bg_used: Option<(f32, bool)>,
    /// part of the source image the print covers (x0, y0, x1, y1), after crop and trim
    src_box: [usize; 4],
    warnings: Vec<Warning>,
    effective_dpi: Option<f64>,
    prep_ms: u128,
    /// "Lindungi teks": words found (always None: no text detector in the browser)
    text_words: Option<usize>,
}

/// a warning about the print: `code` (res | levels | dot-on-dot) and its numbers
#[derive(Serialize)]
struct Warning {
    code: &'static str,
    a: f64,
    b: f64,
    c: f64,
}

#[derive(Serialize)]
struct Progress {
    gen: u32,
    rows: usize,
    h: usize,
}

#[derive(Serialize)]
struct Done {
    gen: u32,
    h: usize,
    ms: u128,
    checks: io::Checks,
}

#[derive(Serialize)]
struct Exported {
    w: usize,
    h: usize,
    checks: io::Checks,
}

#[derive(Serialize)]
struct FilmInfo {
    role: sablon::Role,
    rgb: [u8; 3],
    opacity: f32,
    /// share of the print area that this film prints (0..1)
    coverage: f32,
    /// index into `SepResult::inks` (None = underbase)
    src: Option<usize>,
    /// halftone screen angle (simulated process)
    angle: Option<f64>,
    /// interlock: dots on the inverted screen
    inverted: bool,
}

#[derive(Serialize)]
struct SepResult {
    gen: u32,
    w: usize,
    h: usize,
    width_cm: f64,
    height_cm: f64,
    dpi: f64,
    films: Vec<FilmInfo>,
    /// the ink set in print order, dropped inks included
    inks: Vec<sablon::Ink>,
    /// how many of `inks` print before the underbase
    base_after: usize,
    /// colour difference design vs simulated print (about Delta E)
    delta_e: f32,
    /// flat colours of the design (spot layer suggestions)
    flat_colors: Vec<[u8; 3]>,
    ms: u128,
    bg: Option<[u8; 3]>,
    bg_used: Option<(f32, bool)>,
    src_box: [usize; 4],
    effective_dpi: Option<f64>,
    text_words: Option<usize>,
}

#[derive(Serialize)]
struct TextureInfo {
    /// value for the layer path (lib:<file>)
    path: String,
    name: String,
    w: u32,
    h: u32,
    /// small grey preview (worn = black) as a PNG data URL
    thumb: String,
    /// in the user's own texture library (never in the browser)
    own: bool,
}

#[derive(Serialize)]
struct Swatch {
    shape: &'static str,
    /// PNG data URL: white ink (transparent elsewhere), 10-90 % tone ramp
    thumb: String,
}

#[derive(Serialize)]
struct GrainSwatch {
    grain: &'static str,
    thumb: String,
}

fn data_url(png: &[u8]) -> String {
    format!("data:image/png;base64,{}", base64::engine::general_purpose::STANDARD.encode(png))
}

// ---------------------------------------------------------------- the session
/// the open image, its render or separation, and small caches: one per worker
#[wasm_bindgen]
#[derive(Default)]
pub struct Session {
    src: Option<Arc<Source>>,
    prep: Option<PrepEntry>,
    job: Option<RenderJob>,
    sep: Option<SepJob>,
    /// generation of the last process / sep_process request (the UI drops older ones)
    gen: u32,
    src_id: u32,
    /// pattern swatches by screen angle (its f64 bits; u64::MAX = the default angles)
    swatches: Vec<(u64, String)>,
    textures: OnceCell<String>,
    /// checks of the last plain print (`export_plain_png`): its render generation and checks
    plain_checks: Option<(u32, io::Checks)>,
    /// the last plain print as it looks over the shirt (overview "plain" / sep_overview
    /// "plain", for its mockup): generation, RGBA8, w, h
    plain_ov: Option<(u32, Vec<u8>, usize, usize)>,
    sep_plain_ov: Option<(u32, Vec<u8>, usize, usize)>,
}

#[cfg(target_arch = "wasm32")]
#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(js_namespace = console, js_name = error)]
    fn console_error(s: &str);
}

#[wasm_bindgen]
impl Session {
    #[wasm_bindgen(constructor)]
    pub fn new() -> Session {
        // a panic stops the WebAssembly instance (the worker starts a new one): its
        // message at least goes to the browser console
        #[cfg(target_arch = "wasm32")]
        std::panic::set_hook(Box::new(|p| console_error(&format!("StudioZea engine: {p}"))));
        Session::default()
    }

    pub fn set_lang(&self, lang: &str) {
        EN.store(lang != "id", Ordering::Relaxed);
    }

    /// open an image file (its bytes): ImageInfo as JSON
    pub fn open_image(&mut self, bytes: &[u8], name: &str) -> Result<String, String> {
        let cannot = |e: anyhow::Error| tr!("Gagal membuka gambar: {e:#}", "Cannot open the image: {e:#}");
        // the size from the header first: a huge image would fill the tab's memory
        let (w, h) = io::image_size(bytes).map_err(cannot)?;
        // u64: usize is 32 bits in WebAssembly
        if w as u64 * h as u64 > MAX_SOURCE_PX as u64 {
            return Err(tr!(
                "Gambar terlalu besar untuk versi web: {}×{} px ({:.0} Mpx). Maksimal {} Mpx; kecilkan dulu (mis. ke resolusi cetak 300 DPI) atau pakai aplikasi desktop.",
                "Image too large for the web version: {}×{} px ({:.0} MP). Max. {} MP; make it smaller first (e.g. to 300 DPI print size) or use the desktop app.",
                w,
                h,
                w as f64 * h as f64 / 1e6,
                MAX_SOURCE_PX / 1_000_000
            ));
        }
        let img = io::decode_rgba8(bytes).map_err(cannot)?;
        let (f, ow, oh) = overview_size(img.w, img.h);
        let overview = box_rgba8(&img, 0, 0, ow, oh, f);
        self.src_id += 1;
        let info = ImageInfo {
            id: self.src_id,
            name: name.to_string(),
            w: img.w,
            h: img.h,
            has_alpha: img.has_alpha,
            opaque: !img.has_alpha || img.px.chunks_exact(4).all(|p| p[3] == 255),
            background: studiozea_engine::bg::flat_background(&img).map(|c| c.map(|v| (v * 255.0).round() as u8)),
        };
        self.job = None;
        self.sep = None;
        self.prep = None;
        self.src = Some(Arc::new(Source { id: self.src_id, img, name: name.to_string(), overview, ov_wh: (ow, oh) }));
        Ok(json(&info))
    }

    /// the answer to a request that a newer one replaced (the worker runs the newest only)
    pub fn cancelled(&self) -> String {
        cancelled()
    }

    pub fn source_name(&self) -> String {
        self.src.as_ref().map(|s| s.name.clone()).unwrap_or_default()
    }

    /// smallest dot (px) and smallest island (px²) that stay on the shirt at `dpi`
    pub fn min_dot_info(&self, dpi: f64) -> String {
        json(&(dtf::mindot_px(dpi), dtf::minarea_px(dpi)))
    }

    fn source(&self) -> Result<Arc<Source>, String> {
        self.src.clone().ok_or_else(|| tr!("Belum ada gambar", "No image yet"))
    }

    /// the prepared image (source resolution) of `job` and its overview, from the cache
    /// when nothing that matters changed
    fn prepared_for(&mut self, src: &Source, job: &Job) -> (Arc<Prepared>, Arc<OverviewPx>) {
        let key = prep_key(src.id, job);
        if let Some(e) = self.prep.as_ref().filter(|e| e.key == key) {
            return (e.prep.clone(), e.overview.clone());
        }
        // the old one first: memory is scarce in a browser tab
        self.prep = None;
        // no text detector here: "Lindungi teks" keeps the areas marked by hand only
        let prep = Arc::new(studiozea_engine::prepare_source_text(&src.img.to_loaded(), job, None));
        let overview = Arc::new(tone_overview(&prep.rgb, &prep.alpha, prep.w, prep.h));
        self.prep = Some(PrepEntry { key, prep: prep.clone(), overview: overview.clone() });
        (prep, overview)
    }

    /// DTF: plan the print of the open image (`job` JSON); the worker then renders it
    /// with `render_step`. Processed as JSON
    pub fn process(&mut self, job: &str) -> Result<String, String> {
        let job: Job = serde_json::from_str(job).map_err(|e| e.to_string())?;
        check_job(&job)?;
        self.gen += 1;
        let gen = self.gen;
        // the running render and the separation are not needed any more
        self.job = None;
        self.sep = None;
        let src = self.source()?;
        let s = job.settings.clone();
        let t0 = now_ms();
        let (prep, source_ov) = self.prepared_for(&src, &job);
        let (w, h) = studiozea_engine::print_size(&prep, &job);
        if w as u64 * h as u64 > MAX_PRINT_PX as u64 {
            return Err(tr!(
                "Ukuran cetak terlalu besar untuk versi web: {w}×{h} px ({:.0}×{:.0} cm). Kecilkan lebar atau DPI, atau pakai aplikasi desktop.",
                "Print too large for the web version: {w}×{h} px ({:.0}×{:.0} cm). Lower the width or DPI, or use the desktop app.",
                w as f64 / s.dpi * 2.54,
                h as f64 / s.dpi * 2.54
            ));
        }
        let plan = Plan::from_arc(prep.clone(), w, h, s.clone());
        let band_rows = plan.band_rows(BAND_PX);
        let nb = h.div_ceil(band_rows);
        let prep_ms = (now_ms() - t0).max(0.0) as u128;
        self.job = Some(RenderJob {
            gen,
            dpi: s.dpi,
            packed: Packed::for_settings(w, h, &s),
            bands: vec![false; nb],
            band_rows,
            overview: Overview::new(w, h, OVERVIEW_MAX),
            source_overview: source_ov,
            prep: prep.clone(),
            text_overview: OnceCell::new(),
            checks: io::Checks { semi: 0, impure: 0, tiny: 0, hidden: 0 },
            done: None,
            rows_done: 0,
            focus: h / 2,
            t0,
            plan,
        });

        // warnings as codes + numbers; the UI writes them in its language
        let mut warnings = Vec::new();
        let effective_dpi = job.width_cm.map(|cm| prep.w as f64 / (cm / 2.54));
        if let Some(e) = effective_dpi {
            if e < 150.0 {
                warnings.push(Warning { code: "res", a: e, b: 0.0, c: 0.0 });
            }
        }
        let levels = (s.dpi / s.lpi).powi(2);
        if levels < 30.0 {
            warnings.push(Warning { code: "levels", a: s.lpi, b: s.dpi, c: levels });
        }
        if s.lpi >= 55.0 && s.shirt != Shirt::Hitam && s.angles.is_none() && s.rosette.is_none() {
            warnings.push(Warning { code: "dot-on-dot", a: s.lpi, b: 0.0, c: 0.0 });
        }
        Ok(json(&Processed {
            gen,
            w,
            h,
            width_cm: w as f64 / s.dpi * 2.54,
            height_cm: h as f64 / s.dpi * 2.54,
            dpi: s.dpi,
            screen: screen_info(s.dpi, s.lpi, s.angles()[0], s.grid()),
            bg: prep.bg.map(|b| b.map(|v| (v * 255.0).round() as u8)),
            bg_used: prep.bg_used,
            src_box: prep.src_box,
            warnings,
            effective_dpi,
            prep_ms,
            text_words: None,
        }))
    }

    /// a print is being rendered (`render_step` has work)
    pub fn rendering(&self) -> bool {
        self.job.as_ref().is_some_and(|j| j.done.is_none())
    }

    /// render the band nearest the viewer's focus: the events for the UI as a JSON list
    /// of {event, payload} (render-progress, then render-done after the last band);
    /// "" when there is nothing to render
    pub fn render_step(&mut self) -> String {
        let Some(rj) = self.job.as_mut().filter(|j| j.done.is_none()) else { return String::new() };
        let (w, h) = (rj.plan.w, rj.plan.h);
        let nb = rj.bands.len();
        let fb = (rj.focus / rj.band_rows).min(nb - 1);
        // nearest unfinished band to the focus
        let Some(b) = (0..nb).filter(|&b| !rj.bands[b]).min_by_key(|&b| (b as isize - fb as isize).unsigned_abs()) else {
            return String::new();
        };
        let y0 = b * rj.band_rows;
        let y1 = (y0 + rj.band_rows).min(h);
        let o = rj.plan.render(0, y0, w, y1);
        let c = pixel_checks_for(&o, rj.plan.settings.pure_colours());
        rj.checks.semi += c.semi;
        rj.checks.impure += c.impure;
        rj.checks.hidden += c.hidden;
        rj.packed.put_rows(y0, &o);
        rj.overview.add_rows(y0, &o);
        drop(o);
        rj.bands[b] = true;
        rj.rows_done += y1 - y0;
        let mut events = vec![serde_json::json!({ "event": "render-progress", "payload": Progress { gen: rj.gen, rows: rj.rows_done, h } })];
        if rj.bands.iter().all(|&d| d) {
            rj.checks.tiny = rj.packed.tiny_islands(rj.dpi);
            rj.done = Some(rj.checks);
            let ms = (now_ms() - rj.t0).max(0.0) as u128;
            events.push(serde_json::json!({ "event": "render-done", "payload": Done { gen: rj.gen, h, ms, checks: rj.checks } }));
        }
        serde_json::Value::Array(events).to_string()
    }

    /// overview image: kind = orig | source | result | text (the "Lindungi teks" areas) |
    /// plain (the last plain print, `export_plain_png`)
    pub fn overview(&self, kind: &str) -> Result<Vec<u8>, String> {
        if kind == "plain" {
            return Ok(match (&self.plain_ov, &self.job) {
                (Some((g, px, w, h)), Some(rj)) if *g == rj.gen => raw(*w, *h, *g, true, px),
                _ => empty(),
            });
        }
        if kind == "orig" {
            let src = self.source()?;
            let (w, h) = src.ov_wh;
            return Ok(raw(w, h, 0, true, &src.overview));
        }
        let Some(rj) = self.job.as_ref() else { return Ok(empty()) };
        if kind == "source" {
            let (ref px, w, h) = *rj.source_overview;
            return Ok(raw(w, h, rj.gen, true, px));
        }
        if kind == "text" {
            let Some(m) = rj.prep.solid.as_ref().filter(|_| rj.plan.settings.protect_text) else {
                return Ok(empty());
            };
            let (ref px, w, h) = *rj.text_overview.get_or_init(|| {
                let (w, h) = (rj.prep.w, rj.prep.h);
                let (f, ow, oh) = overview_size(w, h);
                (box_mask(m, w, h, ow, oh, f), ow, oh)
            });
            return Ok(raw(w, h, rj.gen, true, px));
        }
        // the halftone mixed as light over the shirt colour (as the print looks from a distance)
        let ov = &rj.overview;
        Ok(raw(ov.w, ov.h, rj.gen, rj.done.is_some(), &ov.rgba(sablon::shirt_rgb(&rj.plan.settings.shirt))))
    }

    /// tile (TILE x TILE output pixels, each = 2^level x 2^level print / source pixels)
    pub fn tile(&mut self, kind: &str, level: u32, tx: u32, ty: u32) -> Result<Vec<u8>, String> {
        let level = level.min(8);
        let f = 1usize << level;
        if kind == "orig" {
            let src = self.source()?;
            let l = &src.img;
            let Some((x0, y0, _, _, tw, th)) = tile_box(l.w, l.h, level, tx, ty) else { return Ok(empty()) };
            return Ok(raw(tw, th, 0, true, &box_rgba8(l, x0, y0, tw, th, f)));
        }
        let rj = self.job.as_mut().ok_or_else(|| tr!("Belum diproses", "Not processed yet"))?;
        let Some((x0, y0, x1, y1, tw, th)) = tile_box(rj.plan.w, rj.plan.h, level, tx, ty) else { return Ok(empty()) };
        // the viewer is looking here: render these bands first
        rj.focus = (y0 + y1) / 2;
        if kind == "source" {
            let (c, a) = rj.plan.prepared(x0, y0, x1, y1);
            return Ok(raw(tw, th, rj.gen, true, &box_tone(&c, &a, x1 - x0, y1 - y0, 0, 0, tw, th, f)));
        }
        if kind == "text" {
            let Some(m) = rj.plan.solid(x0, y0, x1, y1) else { return Ok(empty()) };
            return Ok(raw(tw, th, rj.gen, true, &box_mask(&m, x1 - x0, y1 - y0, tw, th, f)));
        }
        if !rj.complete(y0, y1) {
            return Ok(raw(tw, th, rj.gen, false, &vec![0u8; tw * th * 4]));
        }
        let rgba = rj.packed.box_rgba(x0, y0, tw, th, level, sablon::shirt_rgb(&rj.plan.settings.shirt));
        Ok(raw(tw, th, rj.gen, true, &rgba))
    }

    fn rendered(&self) -> Result<(&RenderJob, io::Checks), String> {
        let rj = self.job.as_ref().ok_or_else(|| tr!("Belum diproses", "Not processed yet"))?;
        let checks = rj.done.ok_or_else(|| tr!("Render belum selesai", "The render is not finished yet"))?;
        Ok((rj, checks))
    }

    /// the print PNG with `margin_mm` of transparent border (the render must be done)
    pub fn export_png(&self, margin_mm: f64) -> Result<Vec<u8>, String> {
        if !(margin_mm.is_finite() && (0.0..=100.0).contains(&margin_mm)) {
            return Err(tr!("Margin harus 0 sampai 100 mm", "Margin must be 0–100 mm"));
        }
        let (rj, checks) = self.rendered()?;
        io::png_packed_margin(&rj.packed, &checks, rj.dpi, io::margin_px(margin_mm, rj.dpi)).map_err(|e| tr!("Gagal menyimpan: {e}", "Cannot save: {e}"))
    }

    /// size and checks of that PNG (JSON)
    pub fn export_info(&self, margin_mm: f64) -> Result<String, String> {
        let (rj, checks) = self.rendered()?;
        let pad = io::margin_px(margin_mm.clamp(0.0, 100.0), rj.dpi);
        Ok(json(&Exported { w: rj.plan.w + 2 * pad, h: rj.plan.h + 2 * pad, checks }))
    }

    /// the print has texture layers (vintage): a plain print can be exported too
    pub fn has_texture(&self) -> bool {
        self.job.as_ref().is_some_and(|rj| distress::any_active(&rj.plan.settings))
    }

    /// the plain ("biasa") print of a vintage job as PNG: the same design and size without
    /// the texture layers, rendered now (the print itself must be done)
    pub fn export_plain_png(&mut self, margin_mm: f64) -> Result<Vec<u8>, String> {
        if !(margin_mm.is_finite() && (0.0..=100.0).contains(&margin_mm)) {
            return Err(tr!("Margin harus 0 sampai 100 mm", "Margin must be 0–100 mm"));
        }
        let (rj, _) = self.rendered()?;
        if !distress::any_active(&rj.plan.settings) {
            return Err(tr!("Tidak ada tekstur: hasilnya sudah biasa", "No texture: the print is already plain"));
        }
        let plan = rj.plan.with_settings(distress::plain(&rj.plan.settings));
        let (gen, dpi) = (rj.gen, rj.dpi);
        // its overview too, for a mockup of the plain print
        let mut ov = Overview::new(plan.w, plan.h, OVERVIEW_MAX);
        let (packed, checks) = studiozea_engine::band::render_packed(&plan, BAND_PX, |y0, _, o| {
            ov.add_rows(y0, o);
            true
        })
        .ok_or_else(cancelled)?;
        let png = io::png_packed_margin(&packed, &checks, dpi, io::margin_px(margin_mm, dpi)).map_err(|e| tr!("Gagal menyimpan: {e}", "Cannot save: {e}"))?;
        self.plain_checks = Some((gen, checks));
        self.plain_ov = Some((gen, ov.rgba(sablon::shirt_rgb(&plan.settings.shirt)), ov.w, ov.h));
        Ok(png)
    }

    /// size and checks of the last plain PNG (JSON)
    pub fn export_plain_info(&self, margin_mm: f64) -> Result<String, String> {
        let (rj, _) = self.rendered()?;
        let checks = match self.plain_checks {
            Some((g, c)) if g == rj.gen => c,
            _ => return Err(tr!("Belum diproses", "Not processed yet")),
        };
        let pad = io::margin_px(margin_mm.clamp(0.0, 100.0), rj.dpi);
        Ok(json(&Exported { w: rj.plan.w + 2 * pad, h: rj.plan.h + 2 * pad, checks }))
    }

    // ------------------------------------------------------------ sablon
    /// separate the open image into sablon films (Design settings `job` + separation
    /// `sep`, both JSON): SepResult as JSON
    pub fn sep_process(&mut self, job: &str, sep: &str) -> Result<String, String> {
        let job: Job = serde_json::from_str(job).map_err(|e| e.to_string())?;
        let sep: sablon::SepSettings = serde_json::from_str(sep).map_err(|e| e.to_string())?;
        check_job(&job)?;
        sep.check().map_err(eng)?;
        self.gen += 1;
        let gen = self.gen;
        // the DTF render and the old separation are not needed in this mode
        self.job = None;
        self.sep = None;
        let src = self.source()?;
        let t0 = now_ms();
        let (prep, source_overview) = self.prepared_for(&src, &job);
        let (w, h) = studiozea_engine::print_size(&prep, &job);
        let dpi = job.settings.dpi;
        if w as u64 * h as u64 > MAX_SEP_PX as u64 {
            return Err(tr!(
                "Ukuran cetak terlalu besar untuk separasi di versi web: {:.0}×{:.0} cm. Kecilkan lebar atau DPI, atau pakai aplikasi desktop.",
                "Print too large to separate in the web version: {:.0}×{:.0} cm. Lower the width or DPI, or use the desktop app.",
                w as f64 / dpi * 2.54,
                h as f64 / dpi * 2.54
            ));
        }
        let plan = Plan::from_arc(prep.clone(), w, h, job.settings.clone());
        let (rgb, alpha) = plan.prepared(0, 0, w, h);
        let full = Prepared { w, h, pre_w: prep.pre_w, src_box: prep.src_box, rgb, alpha, bg: prep.bg, bg_used: prep.bg_used, solid: plan.solid(0, 0, w, h), spot_edit: plan.spot_edit(0, 0, w, h) };
        let r = sablon::separate(&full, &plan.settings, &sep);
        drop(full);
        let preview = io::Rgba8 { w, h, px: r.preview, has_alpha: true };
        let (f, ow, oh) = overview_size(w, h);
        let shirt = sablon::shirt_rgb(&job.settings.shirt);
        // the simulated print's dots mixed as light over the shirt (as it looks from a distance)
        let preview_overview = (box_light(&preview.px, w, h, 0, 0, ow, oh, f, shirt), ow, oh);
        let films = r
            .films
            .iter()
            .map(|fm| FilmInfo { role: fm.role, rgb: fm.ink.rgb, opacity: fm.ink.opacity, coverage: fm.bits.coverage(), src: fm.src, angle: fm.angle, inverted: fm.inverted })
            .collect();
        self.sep = Some(SepJob { gen, dpi, plan, source_overview, films: r.films, preview, preview_overview, lpi: sep.lpi, angle: sep.angle, shirt, sep });
        let width_cm = w as f64 / dpi * 2.54;
        Ok(json(&SepResult {
            gen,
            w,
            h,
            width_cm,
            height_cm: h as f64 / dpi * 2.54,
            dpi,
            films,
            inks: r.inks,
            base_after: r.base_after,
            delta_e: r.delta_e,
            flat_colors: r.flat_colors,
            ms: (now_ms() - t0).max(0.0) as u128,
            bg: prep.bg.map(|b| b.map(|v| (v * 255.0).round() as u8)),
            bg_used: prep.bg_used,
            src_box: prep.src_box,
            effective_dpi: Some(prep.w as f64 / (width_cm / 2.54)),
            text_words: None,
        }))
    }

    fn sep_job(&self) -> Result<&SepJob, String> {
        self.sep.as_ref().ok_or_else(|| tr!("Belum diproses", "Not processed yet"))
    }

    /// overview of a separation: kind = sep (simulated print) | source | sepv:1011.. (the
    /// print of some films) | film0, film1, ... | plain (the simulated print of the last
    /// plain films, `sep_export_plain`)
    pub fn sep_overview(&self, kind: &str) -> Result<Vec<u8>, String> {
        let Some(sj) = self.sep.as_ref() else { return Ok(empty()) };
        let (f, ow, oh) = overview_size(sj.plan.w, sj.plan.h);
        match kind {
            "plain" => Ok(match &self.sep_plain_ov {
                Some((g, px, w, h)) if *g == sj.gen => raw(*w, *h, *g, true, px),
                _ => empty(),
            }),
            "sep" => {
                let (ref px, w, h) = sj.preview_overview;
                Ok(raw(w, h, sj.gen, true, px))
            }
            "source" => {
                let (ref px, w, h) = *sj.source_overview;
                Ok(raw(w, h, sj.gen, true, px))
            }
            k if k.starts_with("sepv:") => {
                let vis = visible_of(k, sj.films.len()).unwrap_or_default();
                Ok(raw(ow, oh, sj.gen, true, &visible_box(sj, &vis, 0, 0, ow, oh, f)))
            }
            k => {
                let i: usize = k.strip_prefix("film").and_then(|v| v.parse().ok()).ok_or("kind")?;
                let film = sj.films.get(i).ok_or("film")?;
                Ok(raw(ow, oh, sj.gen, true, &box_film(&film.bits, 0, 0, ow, oh, f)))
            }
        }
    }

    /// tile of a separation (see `tile`): sep | source | sepv:.. | filmN
    pub fn sep_tile(&self, kind: &str, level: u32, tx: u32, ty: u32) -> Result<Vec<u8>, String> {
        let level = level.min(8);
        let f = 1usize << level;
        let sj = self.sep_job()?;
        let Some((x0, y0, x1, y1, tw, th)) = tile_box(sj.plan.w, sj.plan.h, level, tx, ty) else { return Ok(empty()) };
        Ok(match kind {
            "sep" => raw(tw, th, sj.gen, true, &box_light(&sj.preview.px, sj.preview.w, sj.preview.h, x0, y0, tw, th, f, sj.shirt)),
            "source" => {
                let (c, a) = sj.plan.prepared(x0, y0, x1, y1);
                raw(tw, th, sj.gen, true, &box_tone(&c, &a, x1 - x0, y1 - y0, 0, 0, tw, th, f))
            }
            k if k.starts_with("sepv:") => {
                let vis = visible_of(k, sj.films.len()).unwrap_or_default();
                raw(tw, th, sj.gen, true, &visible_box(sj, &vis, x0, y0, tw, th, f))
            }
            k => match k.strip_prefix("film").and_then(|v| v.parse::<usize>().ok()).and_then(|i| sj.films.get(i)) {
                Some(film) => raw(tw, th, sj.gen, true, &box_film(&film.bits, x0, y0, tw, th, f)),
                None => empty(),
            },
        })
    }

    /// the films with registration marks in a `margin_mm` border, the simulated print and
    /// the info page, named after `base` (no extension); `names` = the ink names in the
    /// user's language, film order (JSON); `out` = FilmOut (JSON). The browser saves
    /// downloads, so separate files come as one ZIP. Returns the files as
    /// [u32 count] then per file [u32 name bytes][name][u32 data bytes][data]
    pub fn sep_export(&self, base: &str, names: &str, margin_mm: f64, out: &str) -> Result<Vec<u8>, String> {
        Ok(self.sep_export_of(false, base, names, margin_mm, out)?.0)
    }

    /// the separation has texture layers (vintage): plain films can be exported too
    pub fn sep_has_texture(&self) -> bool {
        self.sep.as_ref().is_some_and(|sj| distress::any_active(&sj.plan.settings))
    }

    /// `sep_export` of the plain ("biasa") films of a vintage separation: the same
    /// design, size, inks and separation settings without the texture layers, made now
    pub fn sep_export_plain(&mut self, base: &str, names: &str, margin_mm: f64, out: &str) -> Result<Vec<u8>, String> {
        let (files, ov) = self.sep_export_of(true, base, names, margin_mm, out)?;
        self.sep_plain_ov = ov;
        Ok(files)
    }
}

impl Session {
    /// the files (see `sep_export`) and, for the plain films, their simulated print as it
    /// looks over the shirt (for a mockup)
    #[allow(clippy::type_complexity)]
    fn sep_export_of(&self, plain: bool, base: &str, names: &str, margin_mm: f64, out: &str) -> Result<(Vec<u8>, Option<(u32, Vec<u8>, usize, usize)>), String> {
        let sj = self.sep_job()?;
        if !(margin_mm.is_finite() && (0.0..=50.0).contains(&margin_mm)) {
            return Err(tr!("Margin film harus 0 sampai 50 mm", "Film margin must be 0–50 mm"));
        }
        let names: Vec<String> = serde_json::from_str(names).map_err(|e| e.to_string())?;
        let out: FilmOut = if out.trim().is_empty() { FilmOut::default() } else { serde_json::from_str(out).map_err(|e| e.to_string())? };
        let mut ov = None;
        let files = if plain {
            if !distress::any_active(&sj.plan.settings) {
                return Err(tr!("Tidak ada tekstur: filmnya sudah biasa", "No texture: the films are already plain"));
            }
            let p = sep_plain(sj);
            let names = plain_names(&p.films, &sj.films, &names);
            let (f, ow, oh) = overview_size(p.plan.w, p.plan.h);
            ov = Some((sj.gen, box_light(&p.preview.px, p.preview.w, p.preview.h, 0, 0, ow, oh, f, p.shirt), ow, oh));
            write_sep(&p, base, &names, margin_mm, &out, now_ms())?
        } else {
            write_sep(sj, base, &names, margin_mm, &out, now_ms())?
        };
        let mut v = Vec::with_capacity(4 + files.iter().map(|(n, d)| 8 + n.len() + d.len()).sum::<usize>());
        v.extend_from_slice(&(files.len() as u32).to_le_bytes());
        for (name, data) in &files {
            v.extend_from_slice(&(name.len() as u32).to_le_bytes());
            v.extend_from_slice(name.as_bytes());
            v.extend_from_slice(&(data.len() as u32).to_le_bytes());
            v.extend_from_slice(data);
        }
        Ok((v, ov))
    }
}

#[wasm_bindgen]
impl Session {
    // ------------------------------------------------------------ small tools
    /// print calibration sheet (220 x 300 mm) for a black or white shirt: the PNG
    pub fn test_sheet(&self, kaos: &str, dpi: f64) -> Result<Vec<u8>, String> {
        if !(dpi.is_finite() && (100.0..=720.0).contains(&dpi)) {
            return Err(tr!("DPI harus antara 100 dan 720", "DPI must be 100–720"));
        }
        let shirt = if kaos == "putih" { Shirt::Putih } else { Shirt::Hitam };
        let (w, h, px) = studiozea_engine::testsheet::test_sheet(shirt, dpi);
        // the same checks as every print file: nothing semi-transparent
        let c = io::checks(&px, w, h, dpi);
        let r = if c.semi > 0 || c.impure > 0 || c.hidden > 0 {
            Err(anyhow::anyhow!("refusing to write the test sheet: {c:?}"))
        } else {
            io::png_rows_vec(w, h, dpi, |y0, y1| Ok(px[y0 * w * 4..y1 * w * 4].to_vec()))
        };
        r.map_err(|e| tr!("Gagal membuat lembar uji: {e}", "Cannot make the test sheet: {e}"))
    }

    /// previews of every halftone pattern at the given screen angle (None = automatic),
    /// rendered by the real engine (JSON list of {shape, thumb})
    pub fn pattern_swatches(&mut self, angle: Option<f64>) -> Result<String, String> {
        use studiozea_engine::{render, Settings, Shape};
        let key = angle.filter(|a| a.is_finite()).map_or(u64::MAX, f64::to_bits);
        if let Some((_, v)) = self.swatches.iter().find(|(k, _)| *k == key) {
            return Ok(v.clone());
        }
        let (w, h) = (168usize, 84usize);
        let mut rgb = vec![0f32; w * h * 3];
        for (p, px) in rgb.chunks_exact_mut(3).enumerate() {
            px.fill(0.1 + 0.8 * (p % w) as f32 / (w - 1) as f32);
        }
        let alpha = vec![1f32; w * h];
        let list = Shape::ALL
            .iter()
            .map(|&shape| {
                let s = Settings { shirt: Shirt::Hitam, dpi: 300.0, lpi: 300.0 / 28.0, shape, angle, ..Settings::default() };
                let png = io::encode_png(&render(&rgb, &alpha, w, h, &s), w, h, 72.0).map_err(|e| e.to_string())?;
                Ok(Swatch { shape: shape.name(), thumb: data_url(&png) })
            })
            .collect::<Result<Vec<_>, String>>()?;
        let v = json(&list);
        if self.swatches.len() >= 16 {
            self.swatches.remove(0);
        }
        self.swatches.push((key, v.clone()));
        Ok(v)
    }

    /// previews of the vintage grain sizes at `strength` (the share worn, 0..1), made by
    /// the engine (JSON list of {grain, thumb}: white ink, the worn specks transparent,
    /// 20 x 20 mm of the print)
    pub fn grain_swatches(&self, strength: Option<f64>) -> Result<String, String> {
        const PX: usize = 120;
        let k = strength.filter(|v| v.is_finite()).unwrap_or(0.2).clamp(0.0, 1.0);
        let list = studiozea_engine::noise::Grain::ALL
            .iter()
            .map(|&g| {
                let mut px = distress::grain_preview(g, k, 20.0, PX);
                for p in px.chunks_exact_mut(4) {
                    if p[0] == 0 {
                        p[3] = 0;
                    }
                }
                let png = io::encode_png(&px, PX, PX, 72.0).map_err(|e| e.to_string())?;
                Ok(GrainSwatch { grain: g.name(), thumb: data_url(&png) })
            })
            .collect::<Result<Vec<_>, String>>()?;
        Ok(json(&list))
    }

    /// the built-in vintage textures (JSON list of TextureInfo); own texture files are
    /// a desktop feature
    pub fn textures(&self) -> String {
        self.textures
            .get_or_init(|| {
                let all: Vec<TextureInfo> = studiozea_engine::library::names()
                    .into_iter()
                    .filter_map(|n| texture_info(format!("{}{n}", studiozea_engine::distress::LIB_PREFIX), studiozea_engine::library::title(n)))
                    .collect();
                json(&all)
            })
            .clone()
    }

    /// preview + size of a texture (JSON TextureInfo): built-in ones only
    pub fn texture_file(&self, path: &str) -> Result<String, String> {
        if !path.starts_with(studiozea_engine::distress::LIB_PREFIX) {
            return Err(tr!("Tekstur sendiri hanya di aplikasi desktop", "Own textures are in the desktop app only"));
        }
        studiozea_engine::distress::texture_size(path).map_err(|e| tr!("Tekstur tidak bisa dibuka: {}", "Cannot open the texture: {}", eng(e)))?;
        let name = path.trim_start_matches(studiozea_engine::distress::LIB_PREFIX).to_string();
        texture_info(path.to_string(), name).map(|t| json(&t)).ok_or_else(|| tr!("Tekstur tidak bisa dibaca", "Cannot read the texture"))
    }
}

fn texture_info(path: String, name: String) -> Option<TextureInfo> {
    let (w, h) = studiozea_engine::distress::texture_size(&path).ok()?;
    let (tw, th, px) = studiozea_engine::distress::thumbnail(&path, 160)?;
    let png = io::encode_png(&px, tw, th, 72.0).ok()?;
    Some(TextureInfo { thumb: data_url(&png), path, name, w, h, own: false })
}

// ---------------------------------------------------------------- sablon films
/// "sepv:1011..": the films shown (one digit per film), None for other kinds
fn visible_of(kind: &str, n: usize) -> Option<Vec<bool>> {
    let m = kind.strip_prefix("sepv:")?;
    Some((0..n).map(|i| m.as_bytes().get(i) != Some(&b'0')).collect())
}

/// the simulated print of the visible films, box-averaged f x f, simulated in bands
/// of rows (a whole print at once would need too much memory)
fn visible_box(sj: &SepJob, vis: &[bool], x0: usize, y0: usize, tw: usize, th: usize, f: usize) -> Vec<u8> {
    let (pw, ph) = (sj.plan.w, sj.plan.h);
    let mut out = vec![0u8; tw * th * 4];
    for ty0 in (0..th).step_by(64) {
        let ty1 = (ty0 + 64).min(th);
        let (ya, yb) = (y0 + ty0 * f, (y0 + ty1 * f).min(ph));
        let (xa, xb) = (x0, (x0 + tw * f).min(pw));
        if yb <= ya || xb <= xa {
            continue;
        }
        let px = sablon::simulate_visible(&sj.films, vis, sj.shirt, xa, ya, xb, yb);
        out[ty0 * tw * 4..ty1 * tw * 4].copy_from_slice(&box_light(&px, xb - xa, yb - ya, 0, 0, tw, ty1 - ty0, f, sj.shirt));
    }
    out
}

/// file name part of a film label: letters, digits and - only
fn safe_name(s: &str) -> String {
    let t: String = s.chars().map(|c| if c.is_alphanumeric() { c.to_ascii_lowercase() } else { '-' }).collect();
    t.split('-').filter(|p| !p.is_empty()).collect::<Vec<_>>().join("-").chars().take(40).collect()
}

/// how the films are saved
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
enum FilmFormat {
    /// separate files: the simulated print, one PNG per film, the info page (PDF + text);
    /// in the browser one ZIP like `Zip`
    #[default]
    Png,
    /// the same files in one ZIP
    Zip,
    /// one PDF: the info page, then one page per film at its real size
    Pdf,
    /// one PSD with a spot channel per film, and the info page (PDF)
    Psd,
}

/// what the app knows about the job for the info page (in the user's language)
#[derive(Clone, Debug, Default, serde::Deserialize)]
#[serde(default)]
struct FilmNotes {
    /// the design's file name
    design: String,
    /// date and time of the export
    date: String,
    /// more key / value lines (shirt, mode, ink catalogue ...)
    extra: Vec<(String, String)>,
    /// the user's time zone, minutes east of UTC (file times in the ZIP)
    tz_min: i32,
}

/// the film output options of sep_export
#[derive(Clone, Debug, Default, serde::Deserialize)]
#[serde(default)]
struct FilmOut {
    format: FilmFormat,
    marks: filmout::Marks,
    notes: FilmNotes,
}

/// the registration marks in words
fn marks_text(m: &filmout::Marks) -> String {
    use filmout::MarkShape::*;
    let shape = match m.shape {
        CrossCircle => tr!("lingkaran + silang", "cross in a circle"),
        Cross => tr!("silang", "cross"),
        Target => tr!("target (2 lingkaran)", "target (2 circles)"),
        Square => tr!("kotak + silang", "cross in a square"),
        Diamond => tr!("berlian + silang", "cross in a diamond"),
    };
    let mut at = Vec::new();
    for (on, id, en_word) in [(m.top, "atas", "top"), (m.bottom, "bawah", "bottom"), (m.left, "kiri", "left"), (m.right, "kanan", "right")] {
        if on {
            at.push(if en() { en_word } else { id });
        }
    }
    let mut parts = Vec::new();
    if !at.is_empty() {
        parts.push(format!("{shape} {} mm, {} {} mm · {}", fmt_num(m.size_mm, 1), tr!("garis", "line"), fmt_num(m.line_mm, 2), at.join(", ")));
    }
    if m.corners {
        parts.push(tr!("tanda sudut", "corner marks"));
    }
    if parts.is_empty() {
        tr!("tidak ada", "none")
    } else {
        parts.join(" · ")
    }
}

/// `v` with up to `d` decimals, the user's decimal mark
fn fmt_num(v: f64, d: usize) -> String {
    let s = format!("{v:.d$}");
    let s = if s.contains('.') { s.trim_end_matches('0').trim_end_matches('.').to_string() } else { s };
    if en() {
        s
    } else {
        s.replace('.', ",")
    }
}

fn fmt_cm(v: f64) -> String {
    let s = format!("{v:.1}");
    if en() {
        s
    } else {
        s.replace('.', ",")
    }
}

/// the info page of a separation
fn film_info(sj: &SepJob, names: &[String], margin_mm: f64, out: &FilmOut, file: &str) -> filmout::InfoSheet {
    let (w, h) = (sj.plan.w, sj.plan.h);
    let cm = |px: usize| px as f64 / sj.dpi * 2.54;
    let n = sj.films.len();
    let screened = sj.films.iter().any(|f| f.angle.is_some());
    let mut meta = vec![
        (tr!("Ukuran desain", "Design size"), format!("{} × {} cm", fmt_cm(cm(w)), fmt_cm(cm(h)))),
        (
            tr!("Ukuran film", "Film size"),
            format!("{} × {} cm ({} {} mm)", fmt_cm(cm(w) + margin_mm / 5.0), fmt_cm(cm(h) + margin_mm / 5.0), tr!("tepi", "border"), fmt_num(margin_mm, 1)),
        ),
        (tr!("Resolusi", "Resolution"), format!("{:.0} DPI", sj.dpi)),
        (tr!("Film", "Films"), format!("{n} {}", tr!("film / screen", "films / screens"))),
    ];
    if screened {
        meta.push((tr!("Halftone", "Halftone"), format!("{:.0} LPI · {}°", sj.lpi, fmt_num(sj.angle, 1))));
        let mesh = (sj.lpi * 4.0).round();
        meta.push((tr!("Mesh (saran)", "Mesh (guide)"), tr!("min. {} mesh/inch (± {}T)", "at least {} mesh/inch (about {}T)", mesh, (mesh / 2.54).round())));
    }
    meta.push((tr!("Tanda register", "Registration"), marks_text(&out.marks)));
    meta.extend(out.notes.extra.iter().cloned());
    let rows = sj
        .films
        .iter()
        .enumerate()
        .map(|(i, f)| {
            let name = names.get(i).cloned().unwrap_or_else(|| format!("{:?}", f.role));
            let role = match f.role {
                sablon::Role::Underbase => format!(" · {}", tr!("underbase", "underbase")),
                sablon::Role::Highlight => format!(" · {}", tr!("highlight", "highlight")),
                sablon::Role::Spot => format!(" · {}", tr!("spot", "spot")),
                sablon::Role::Ink => String::new(),
            };
            let dots = match f.angle {
                Some(a) if f.inverted => format!("{}° · {}", fmt_num(a, 1), tr!("titik dibalik", "inverted dots")),
                Some(a) => format!("{}° · {:.0} LPI", fmt_num(a, 1), sj.lpi),
                None => tr!("padat (tanpa titik)", "solid (no dots)"),
            };
            filmout::InfoRow {
                swatch: Some(f.ink.rgb),
                cells: vec![
                    (i + 1).to_string(),
                    format!("{name}{role}"),
                    format!("#{:02X}{:02X}{:02X}", f.ink.rgb[0], f.ink.rgb[1], f.ink.rgb[2]),
                    format!("{:.0} %", f.bits.coverage() * 100.0),
                    dots,
                ],
            }
        })
        .collect();
    let mut notes = vec![tr!(
        format!("Urutan cetak dari atas ke bawah: film 1 dicetak pertama, film {n} terakhir."),
        format!("Print from top to bottom: film 1 first, film {n} last.")
    )];
    if sj.films.first().is_some_and(|f| f.role == sablon::Role::Underbase) {
        notes.push(tr!("Underbase putih (film 1) biasanya di-flash (dikeringkan sebentar) sebelum warna di atasnya.", "The white underbase (film 1) is usually flashed before the colours on top of it."));
    }
    notes.push(tr!("Cetak film pada ukuran 100 % (tanpa skala), hitam pekat di film transparan.", "Print the films at 100 % (no scaling), solid black on clear film."));
    if out.marks.top || out.marks.bottom || out.marks.left || out.marks.right || out.marks.corners {
        notes.push(tr!(
            "Tanda register ada di posisi yang sama di setiap film: tumpuk film di meja lampu, samakan tandanya, lalu tempel ke screen.",
            "The registration marks are in the same place on every film: stack the films on a light table, line up the marks, then tape them to the screens."
        ));
    }
    if screened {
        notes.push(tr!("Mesh: kira-kira minimal 4 × LPI supaya titik halftone tidak hilang di screen.", "Mesh: roughly at least 4 × the LPI so the halftone dots hold on the screen."));
    }
    notes.push(tr!("Cakupan = bagian desain yang kena tinta itu (perkiraan pemakaian tinta).", "Coverage = the part of the design that ink covers (a guide to ink use)."));
    let mut lines = Vec::new();
    let head: Vec<&str> = [out.notes.design.as_str(), out.notes.date.as_str()].into_iter().filter(|s| !s.is_empty()).collect();
    if !head.is_empty() {
        lines.push(head.join(" · "));
    }
    filmout::InfoSheet {
        title: tr!("Lembar info film sablon", "Screen print film sheet"),
        lines,
        meta,
        columns: vec![
            ("#".into(), 24.0),
            (tr!("Tinta", "Ink"), 240.0),
            ("Hex".into(), 66.0),
            (tr!("Cakupan", "Coverage"), 60.0),
            (tr!("Titik / sudut", "Dots / angle"), 125.0),
        ],
        rows,
        notes_title: tr!("Catatan", "Notes"),
        notes,
        footer: format!("StudioZea Web {} · {file}", env!("CARGO_PKG_VERSION")),
    }
}

/// the info page as text (Windows line ends)
fn info_text(info: &filmout::InfoSheet) -> String {
    let mut t = format!("{}\r\n", info.title);
    for l in &info.lines {
        t.push_str(&format!("{l}\r\n"));
    }
    t.push_str("\r\n");
    for (k, v) in &info.meta {
        t.push_str(&format!("{k}: {v}\r\n"));
    }
    t.push_str("\r\n");
    for r in &info.rows {
        t.push_str(&format!("{:>2}. {}  {}  ({})  {}\r\n", r.cells[0], r.cells[1], r.cells[2], r.cells[3], r.cells[4]));
    }
    t.push_str(&format!("\r\n{}\r\n", info.notes_title));
    for nt in &info.notes {
        t.push_str(&format!("- {nt}\r\n"));
    }
    t
}

/// `now` (ms since 1970) as a ZIP file time, `tz_min` minutes east of UTC
fn zip_time(now: f64, tz_min: i32) -> zip::DateTime {
    let secs = (now / 1000.0) as i64 + tz_min.clamp(-900, 900) as i64 * 60;
    let (days, rem) = (secs.div_euclid(86400), secs.rem_euclid(86400));
    // days since 1970-01-01 to a civil date (H. Hinnant)
    let z = days + 719468;
    let era = z.div_euclid(146097);
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + (m <= 2) as i64;
    zip::DateTime::from_date_and_time(y as u16, m as u8, d as u8, (rem / 3600) as u8, (rem / 60 % 60) as u8, (rem % 60) as u8).unwrap_or_default()
}

/// sep_export's files: (name, bytes), `now` = ms since 1970 (the ZIP's file times)
/// the plain ("biasa") films of a vintage separation: the same design, size, inks and
/// separation settings without the texture layers (as the desktop app)
fn sep_plain(sj: &SepJob) -> SepJob {
    let plan = sj.plan.with_settings(distress::plain(&sj.plan.settings));
    let (w, h) = (plan.w, plan.h);
    let src = plan.source();
    let (rgb, alpha) = plan.prepared(0, 0, w, h);
    let full = Prepared { w, h, pre_w: src.pre_w, src_box: src.src_box, rgb, alpha, bg: src.bg, bg_used: src.bg_used, solid: plan.solid(0, 0, w, h), spot_edit: plan.spot_edit(0, 0, w, h) };
    let r = sablon::separate(&full, &plan.settings, &sj.sep);
    drop(full);
    SepJob {
        gen: sj.gen,
        dpi: sj.dpi,
        plan,
        source_overview: sj.source_overview.clone(),
        films: r.films,
        preview: io::Rgba8 { w, h, px: r.preview, has_alpha: true },
        preview_overview: (Vec::new(), 0, 0),
        lpi: sj.lpi,
        angle: sj.angle,
        shirt: sj.shirt,
        sep: sj.sep.clone(),
    }
}

/// the ink names (`names`, in the order of the vintage films `of`) for the plain films:
/// the same role and ink; a film only the plain print has is named by its colour
fn plain_names(plain: &[sablon::Film], of: &[sablon::Film], names: &[String]) -> Vec<String> {
    let mut used = vec![false; of.len()];
    plain
        .iter()
        .map(|f| {
            let same = (0..of.len()).find(|&i| !used[i] && of[i].role == f.role && of[i].ink.rgb == f.ink.rgb);
            match same.and_then(|i| names.get(i).map(|n| (i, n))) {
                Some((i, n)) => {
                    used[i] = true;
                    n.clone()
                }
                None => format!("#{:02X}{:02X}{:02X}", f.ink.rgb[0], f.ink.rgb[1], f.ink.rgb[2]),
            }
        })
        .collect()
}

fn write_sep(sj: &SepJob, base: &str, names: &[String], margin_mm: f64, out: &FilmOut, now: f64) -> Result<Vec<(String, Vec<u8>)>, String> {
    out.marks.validate().map_err(|_| tr!("Ukuran tanda register 3–30 mm, garis 0,05–2 mm (paling tebal ¼ ukuran)", "Registration marks 3–30 mm, line 0.05–2 mm (at most ¼ of the size)"))?;
    let need = out.marks.min_margin_mm();
    if margin_mm + 1e-9 < need {
        return Err(tr!(
            format!("Tepi film {} mm terlalu kecil untuk tanda register ini: minimal {} mm (atau kecilkan tandanya)", fmt_num(margin_mm, 1), fmt_num(need.ceil(), 0)),
            format!("A {} mm film border is too small for these registration marks: at least {} mm (or make the marks smaller)", fmt_num(margin_mm, 1), fmt_num(need.ceil(), 0))
        ));
    }
    // the chosen name without a known extension
    let stem = {
        let l = base.to_lowercase();
        match [".png", ".zip", ".pdf", ".psd"].iter().find(|e| l.ends_with(*e)) {
            Some(e) => &base[..base.len() - e.len()],
            None => base,
        }
    };
    let stem = if stem.trim().is_empty() { "sablon" } else { stem };
    let ext = match out.format {
        FilmFormat::Png | FilmFormat::Zip => "zip",
        FilmFormat::Pdf => "pdf",
        FilmFormat::Psd => "psd",
    };
    let file_name = format!("{stem}.{ext}");
    let info = film_info(sj, names, margin_mm, out, &file_name);
    let (w, h) = (sj.plan.w, sj.plan.h);
    let n = sj.films.len();
    let sheets: Vec<filmout::Sheet> = sj
        .films
        .iter()
        .enumerate()
        .map(|(i, film)| {
            let name = names.get(i).cloned().unwrap_or_else(|| format!("{:?}", film.role));
            let hex = format!("{:02X}{:02X}{:02X}", film.ink.rgb[0], film.ink.rgb[1], film.ink.rgb[2]);
            let dots = match film.angle {
                Some(a) => format!(" {:.0} LPI {}°", sj.lpi, fmt_num(a, 1).replace(',', ".")),
                None => String::new(),
            };
            let label: String = format!("{}/{n} {} #{hex}{dots}", i + 1, name).chars().filter(|c| c.is_ascii() || *c == '°').collect();
            filmout::Sheet::new(film, sj.dpi, margin_mm, &out.marks, &label)
        })
        .collect();
    let preview = || filmout::Preview { rgba: &sj.preview.px, w, h, bg: sj.shirt.map(|v| (v.clamp(0.0, 1.0) * 255.0).round() as u8) };
    let save_err = |e: anyhow::Error| tr!(format!("Gagal menyimpan: {e}"), format!("Cannot save: {e}"));
    let info_pdf = || filmout::pdf_bytes(&info, Some(preview()), &[], sj.dpi).map_err(save_err);
    Ok(match out.format {
        FilmFormat::Png | FilmFormat::Zip => {
            // stored: PNG and PDF are compressed already; each file goes in as it is made
            let zip_err = |e: zip::result::ZipError| save_err(e.into());
            let io_err = |e: std::io::Error| save_err(e.into());
            let mut z = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
            let opt = zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Stored)
                .large_file(true)
                .last_modified_time(zip_time(now, out.notes.tz_min));
            let sim = io::png_rows_vec(w, h, sj.dpi, |y0, y1| Ok(sj.preview.px[y0 * w * 4..y1 * w * 4].to_vec())).map_err(save_err)?;
            z.start_file(format!("{stem}.png"), opt).map_err(zip_err)?;
            z.write_all(&sim).map_err(io_err)?;
            drop(sim);
            for (i, s) in sheets.iter().enumerate() {
                let png = s.png_bytes(sj.dpi).map_err(|e| tr!(format!("Gagal menyimpan film: {e}"), format!("Cannot save the film: {e}")))?;
                z.start_file(format!("{stem}_{:02}_{}.png", i + 1, safe_name(names.get(i).map_or("film", |s| s.as_str()))), opt).map_err(zip_err)?;
                z.write_all(&png).map_err(io_err)?;
            }
            z.start_file(format!("{stem}_info.pdf"), opt).map_err(zip_err)?;
            z.write_all(&info_pdf()?).map_err(io_err)?;
            z.start_file(format!("{stem}_info.txt"), opt).map_err(zip_err)?;
            z.write_all(info_text(&info).as_bytes()).map_err(io_err)?;
            vec![(file_name, z.finish().map_err(zip_err)?.into_inner())]
        }
        FilmFormat::Pdf => vec![(file_name, filmout::pdf_bytes(&info, Some(preview()), &sheets, sj.dpi).map_err(save_err)?)],
        FilmFormat::Psd => {
            let spots: Vec<filmout::SpotChannel> = sj
                .films
                .iter()
                .enumerate()
                .map(|(i, f)| filmout::SpotChannel { name: format!("{} {}", i + 1, names.get(i).cloned().unwrap_or_default()), rgb: f.ink.rgb, solidity: f.ink.opacity })
                .collect();
            let psd = filmout::psd_bytes(&sheets, &spots, preview().bg, sj.dpi).map_err(|e| {
                if e.to_string().contains("30000") {
                    tr!("PSD paling besar 30000 piksel per sisi: pilih PDF atau PNG, atau kecilkan DPI", "PSD is at most 30000 pixels a side: choose PDF or PNG, or lower the DPI")
                } else {
                    save_err(e)
                }
            })?;
            vec![(file_name, psd), (format!("{stem}_info.pdf"), info_pdf()?)]
        }
    })
}
