//! StudioZea desktop app: Tauri commands around studiozea-engine.
//!
//! Light-weight pipeline: the prepared image stays at source resolution, the print is
//! rendered band by band in a background thread into a 4-bit packed buffer (34 MB for
//! 30 x 40 cm at 600 dpi), the viewer pulls an overview and tiles at any zoom, and the
//! PNG is streamed from the packed buffer. A new job cancels the running one.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, RwLock};
use std::time::Instant;

use rayon::prelude::*;
use serde::Serialize;
use studiozea_engine::band::{tone_rgba, Overview, Packed, Plan};
use studiozea_engine::light::box_light;
use studiozea_engine::{distress, dtf, io, screen_info, Job, Prepared, ScreenInfo, Shirt};
use tauri::{Emitter, Manager};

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

#[tauri::command]
fn set_lang(lang: String) {
    EN.store(lang != "id", Ordering::Relaxed);
}

/// engine messages are Indonesian; in English the known phrases are translated
/// (longest first), the rest (numbers, names, OS errors) stays as it is
fn eng(msg: impl Into<String>) -> String {
    let mut m: String = msg.into();
    if !en() {
        return m;
    }
    const T: &[(&str, &str)] = &[
        ("tidak ada kartu grafis yang bisa dipakai", "no usable graphics card"),
        ("kartu grafis tidak bisa dipakai", "graphics card not usable"),
        ("hasil tes berbeda dari prosesor", "test result differs from the processor"),
        ("hasil tes tidak valid", "invalid test result"),
        ("terlalu terbatas untuk AI", "too limited for AI"),
        ("memori kartu grafis terlalu kecil", "not enough graphics memory"),
        ("memori kartu grafis penuh", "graphics memory full"),
        ("kartu grafis menolak perintah", "graphics card rejected a command"),
        ("kartu grafis tidak merespons", "graphics card not responding"),
        ("hasil kartu grafis tidak terbaca", "could not read the graphics card result"),
        ("hasil kartu grafis tidak valid", "invalid graphics card result"),
        ("kartu grafis terputus", "graphics card lost"),
        ("kesalahan di driver kartu grafis", "graphics driver error"),
        ("potongan gambar terlalu besar untuk kartu grafis", "tile too large for the graphics card"),
        ("shader ditolak", "shader rejected"),
        ("tidak bisa dibuka", "cannot be opened"),
        ("tanpa dukungan kartu grafis", "built without graphics card support"),
        ("terlalu besar (maks.", "too large (max."),
        ("Gambar ini sudah cukup besar; Perbesar AI untuk gambar kecil.", "This image is big enough already; AI Upscale is for small images."),
        ("Hasil ", "Result "), // whole word only: "Hasil 9000×9000 px terlalu besar" 
        ("gambar kosong", "empty image"),
        ("detektor teks tidak bisa dimuat", "text detector could not load"),
        ("deteksi teks gagal", "text detection failed"),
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
        ("terlalu banyak salinan", "too many copies"),
        ("maksimal", "max."),
        ("maks.", "max."),
        ("ukuran lembar atau desain tidak masuk akal", "sheet or design size makes no sense"),
        ("jarak atau margin lebih besar dari lebar film", "gap or margin larger than the film width"),
        ("lebar film terlalu kecil untuk marginnya", "film too narrow for its margins"),
        ("panjang maksimal terlalu kecil untuk marginnya", "max. length too small for its margins"),
        ("lebih besar dari lembar", "larger than the sheet"),
        ("desain", "design"),
        ("tidak transparan: bukan file hasil export (background masih ada)", "not transparent: not an exported file (background still there)"),
        ("piksel setengah transparan: pakai file hasil export StudioZea", "semi-transparent pixels: use a file exported by StudioZea"),
        ("dibatalkan", "cancelled"),
        ("uji", "test"),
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

const OVERVIEW_MAX: usize = 2048;
const TILE: usize = 512;
/// pixels per render band (~45 bytes of working memory per pixel)
const BAND_PX: usize = 4 << 20;

/// one rendered (or rendering) print
struct RenderJob {
    gen: u32,
    plan: Plan,
    dpi: f64,
    packed: RwLock<Packed>,
    /// per band: finished?
    bands: Vec<AtomicBool>,
    band_rows: usize,
    overview: Mutex<Overview>,
    source_overview: Arc<OverviewPx>,
    /// the prepared image (its "Lindungi teks" mask for the viewer's hatching)
    prep: Arc<studiozea_engine::Prepared>,
    /// overview of that mask, made when the viewer first asks
    text_overview: std::sync::OnceLock<(Vec<u8>, usize, usize)>,
    cancel: AtomicBool,
    done: Mutex<Option<io::Checks>>,
    done_cv: Condvar,
    rows_done: AtomicUsize,
    /// focus row (centre of the visible area) for band order
    focus: AtomicUsize,
}

impl RenderJob {
    fn complete(&self, y0: usize, y1: usize) -> bool {
        let b0 = y0 / self.band_rows;
        let b1 = (y1.max(y0 + 1) - 1) / self.band_rows;
        (b0..=b1.min(self.bands.len() - 1)).all(|b| self.bands[b].load(Ordering::Acquire))
    }
}

struct Source {
    /// increases with every opened image (part of the prepared-image cache key)
    id: u32,
    /// the opened image as 8-bit RGBA (4 bytes per pixel; floats only while preparing)
    img: io::Rgba8,
    name: String,
    overview: Vec<u8>,
    ov_wh: (usize, usize),
    /// "Lindungi teks": the text found in this image (detected on first use; None =
    /// the detector failed, then nothing is protected automatically)
    text: std::sync::OnceLock<Option<Arc<studiozea_engine::text::TextMap>>>,
}

impl Source {
    fn text(&self) -> Option<Arc<studiozea_engine::text::TextMap>> {
        self.text
            .get_or_init(|| {
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| studiozea_engine::text::detect(&self.img)))
                    .ok()
                    .and_then(|r| r.ok())
                    .map(Arc::new)
            })
            .clone()
    }
}

#[derive(Default)]
struct AppState {
    src: Option<Arc<Source>>,
    job: Option<Arc<RenderJob>>,
    /// sablon mode: the last separation
    sep: Option<Arc<SepJob>>,
}

/// prepared image (+ its overview) for one prep key
struct PrepEntry {
    key: String,
    prep: Arc<Prepared>,
    overview: Arc<OverviewPx>,
}

/// last prepared image; prepare_source runs one at a time (PREP_LOCK) so overlapping
/// requests never prepare in parallel, and a request that is already outdated stops
static PREP: Mutex<Option<PrepEntry>> = Mutex::new(None);
static PREP_LOCK: Mutex<()> = Mutex::new(());
/// 'source' tiles at zoom < 50 % resize a large window; one at a time bounds memory
static SOURCE_TILE_LOCK: Mutex<()> = Mutex::new(());
/// largest source image accepted (pixels): preparing needs ~50-70 bytes per source pixel
const MAX_SOURCE_PX: usize = 120_000_000;

type State<'a> = tauri::State<'a, Mutex<AppState>>;

static GEN: AtomicU32 = AtomicU32::new(0);
static SRC_ID: AtomicU32 = AtomicU32::new(0);
/// only one band render at a time (a cancelled job finishes its current band first)
static RENDER_LOCK: Mutex<()> = Mutex::new(());

/// raw IPC image: [u32 w][u32 h][u32 gen][u32 rows complete] + RGBA8
fn raw(w: usize, h: usize, gen: u32, complete: bool, rgba: &[u8]) -> tauri::ipc::Response {
    let mut v = Vec::with_capacity(16 + rgba.len());
    for x in [w as u32, h as u32, gen, if complete { h as u32 } else { 0 }] {
        v.extend_from_slice(&x.to_le_bytes());
    }
    v.extend_from_slice(rgba);
    tauri::ipc::Response::new(v)
}

fn empty() -> tauri::ipc::Response {
    tauri::ipc::Response::new(vec![0u8; 16])
}

/// an RGBA8 overview: pixels, width, height
type OverviewPx = (Vec<u8>, usize, usize);

/// continuous-tone RGBA8 overview of a float image (box average, no big buffers)
fn tone_overview(rgb: &[f32], a: &[f32], w: usize, h: usize, max: usize) -> OverviewPx {
    let f = w.max(h).div_ceil(max).max(1);
    if f == 1 {
        return (tone_rgba(rgb, a), w, h);
    }
    let (ow, oh) = (w.div_ceil(f), h.div_ceil(f));
    (box_tone(rgb, a, w, h, 0, 0, ow, oh, f), ow, oh)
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

#[tauri::command]
async fn open_image(path: String, state: State<'_>) -> Result<ImageInfo, String> {
    let pb = PathBuf::from(&path);
    let name = pb
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let src = tauri::async_runtime::spawn_blocking(move || -> Result<Source, String> {
        let img = io::load_rgba8(&pb).map_err(|e| tr!("Gagal membuka gambar: {e:#}", "Cannot open the image: {e:#}"))?;
        if img.w * img.h > MAX_SOURCE_PX {
            return Err(tr!(
                "Gambar terlalu besar: {}×{} px ({:.0} Mpx). Maksimal {} Mpx; kecilkan dulu (mis. ke resolusi cetak 300 DPI).",
                "Image too large: {}×{} px ({:.0} MP). Max. {} MP; make it smaller first (e.g. to 300 DPI print size).",
                img.w,
                img.h,
                (img.w * img.h) as f64 / 1e6,
                MAX_SOURCE_PX / 1_000_000
            ));
        }
        let f = img.w.max(img.h).div_ceil(OVERVIEW_MAX).max(1);
        let (ow, oh) = (img.w.div_ceil(f), img.h.div_ceil(f));
        let overview = box_rgba8(&img, 0, 0, ow, oh, f);
        Ok(Source {
            id: SRC_ID.fetch_add(1, Ordering::AcqRel) + 1,
            img,
            name,
            overview,
            ov_wh: (ow, oh),
            text: std::sync::OnceLock::new(),
        })
    })
    .await
    .map_err(|e| e.to_string())??;
    let info = ImageInfo {
        id: src.id,
        name: src.name.clone(),
        w: src.img.w,
        h: src.img.h,
        has_alpha: src.img.has_alpha,
        opaque: !src.img.has_alpha || src.img.px.chunks_exact(4).all(|p| p[3] == 255),
        background: studiozea_engine::bg::flat_background(&src.img).map(|c| c.map(|v| (v * 255.0).round() as u8)),
    };
    let mut st = state.lock().unwrap();
    if let Some(j) = &st.job {
        j.cancel.store(true, Ordering::Release);
    }
    st.src = Some(Arc::new(src));
    *PREP.lock().unwrap_or_else(|e| e.into_inner()) = None;
    st.job = None;
    st.sep = None;
    Ok(info)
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
    /// "Lindungi teks": words found (None = option off or the detector failed)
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

#[derive(Clone, Serialize)]
struct Progress {
    gen: u32,
    rows: usize,
    h: usize,
}

#[derive(Clone, Serialize)]
struct Done {
    gen: u32,
    h: usize,
    ms: u128,
    checks: io::Checks,
}

#[derive(Clone, Serialize)]
struct Failed {
    gen: u32,
    msg: String,
}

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


/// largest print the app accepts: 400 Mpx (e.g. 100 x 150 cm at 300 dpi = 209 Mpx,
/// 60 x 100 cm at 600 dpi = 335 Mpx); the packed result is 0.5 byte per pixel
const MAX_PRINT_PX: usize = 400_000_000;

/// settings the engine cannot work with (the UI should not send them; old projects might)
/// the Design tab settings for another image: automatic background, no crop / eraser /
/// turn (they belong to the open image)
fn any_image_job(mut job: Job) -> Result<Job, String> {
    job.crop = None;
    job.erase = Vec::new();
    job.bg_tolerance = None;
    job.bg_pockets = None;
    job.rotate = 0;
    job.mirror = false;
    check_job(&job)?;
    Ok(job)
}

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

/// the prepared image (source resolution) of `job` and its overview, from the cache
/// when nothing that matters changed; None when a newer request (`gen`) is waiting
fn prepared_for(src: &Arc<Source>, job: &Job, gen: u32) -> Option<(Arc<Prepared>, Arc<OverviewPx>)> {
    let key = prep_key(src.id, job);
    let _one = PREP_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(e) = PREP.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
        if e.key == key {
            return Some((e.prep.clone(), e.overview.clone()));
        }
    }
    // a newer request is waiting: do not spend memory and time on this one
    if GEN.load(Ordering::Acquire) != gen {
        return None;
    }
    // floats exist only while preparing; the prepared image is shared with the plan
    let text = if job.settings.protect_text { src.text() } else { None };
    let prep = Arc::new(studiozea_engine::prepare_source_text(&src.img.to_loaded(), job, text.as_deref()));
    let overview = Arc::new(tone_overview(&prep.rgb, &prep.alpha, prep.w, prep.h, OVERVIEW_MAX));
    *PREP.lock().unwrap_or_else(|e| e.into_inner()) = Some(PrepEntry {
        key,
        prep: prep.clone(),
        overview: overview.clone(),
    });
    Some((prep, overview))
}

#[tauri::command]
async fn process(job: Job, app: tauri::AppHandle, state: State<'_>) -> Result<Processed, String> {
    check_job(&job)?;
    let s = job.settings.clone();
    // generation of this request: newer requests always win
    let gen = GEN.fetch_add(1, Ordering::AcqRel) + 1;
    let src = {
        let st = state.lock().unwrap();
        // cancel the running render right away
        if let Some(j) = &st.job {
            j.cancel.store(true, Ordering::Release);
        }
        st.src.clone().ok_or_else(|| tr!("Belum ada gambar", "No image yet"))?
    };
    let t0 = Instant::now();
    let (job2, src2) = (job.clone(), src.clone());
    let prepared = tauri::async_runtime::spawn_blocking(move || prepared_for(&src2, &job2, gen))
        .await
        .map_err(|e| e.to_string())?;
    let Some((prep, source_ov)) = prepared else {
        return Err(tr!("Dibatalkan (pengaturan berubah)", "Cancelled (settings changed)"));
    };
    let (w, h) = studiozea_engine::print_size(&prep, &job);
    if w * h > MAX_PRINT_PX {
        return Err(tr!(
            "Ukuran cetak terlalu besar: {w}×{h} px ({:.0}×{:.0} cm). Kecilkan lebar, DPI, atau periksa crop.",
            "Print too large: {w}×{h} px ({:.0}×{:.0} cm). Lower the width or DPI, or check the crop.",
            w as f64 / s.dpi * 2.54,
            h as f64 / s.dpi * 2.54
        ));
    }
    let plan = Plan::from_arc(prep.clone(), w, h, s.clone());
    let band_rows = plan.band_rows(BAND_PX);
    let nb = h.div_ceil(band_rows);
    let rj = Arc::new(RenderJob {
        gen,
        dpi: s.dpi,
        packed: RwLock::new(Packed::for_settings(w, h, &s)),
        bands: (0..nb).map(|_| AtomicBool::new(false)).collect(),
        band_rows,
        overview: Mutex::new(Overview::new(w, h, OVERVIEW_MAX)),
        source_overview: source_ov,
        prep: prep.clone(),
        text_overview: std::sync::OnceLock::new(),
        cancel: AtomicBool::new(false),
        done: Mutex::new(None),
        done_cv: Condvar::new(),
        rows_done: AtomicUsize::new(0),
        focus: AtomicUsize::new(h / 2),
        plan,
    });
    let prep_ms = t0.elapsed().as_millis();
    {
        let mut st = state.lock().unwrap();
        // another image was opened while this one was being prepared
        if !st.src.as_ref().is_some_and(|x| Arc::ptr_eq(x, &src)) {
            return Err(tr!("Gambar sudah diganti", "The image was replaced"));
        }
        // an older process call finishing late must not replace a newer job
        if st.job.as_ref().is_some_and(|j| j.gen > gen) {
            return Err(tr!("Dibatalkan (pengaturan berubah)", "Cancelled (settings changed)"));
        }
        if let Some(j) = &st.job {
            j.cancel.store(true, Ordering::Release);
        }
        st.job = Some(rj.clone());
    }
    std::thread::spawn(move || run_job(rj, app, t0));

    // warnings as codes + numbers; the UI writes them in its language (so switching
    // the language needs no new render)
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
    Ok(Processed {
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
        text_words: if s.protect_text { src.text.get().and_then(|t| t.as_ref()).map(|t| t.words) } else { None },
    })
}

/// background render: bands nearest to the visible area first
fn run_job(rj: Arc<RenderJob>, app: tauri::AppHandle, t0: Instant) {
    let _guard = RENDER_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let (w, h) = (rj.plan.w, rj.plan.h);
    let nb = rj.bands.len();
    let mut checks = io::Checks {
        semi: 0,
        impure: 0,
        tiny: 0,
        hidden: 0,
    };
    for _ in 0..nb {
        if rj.cancel.load(Ordering::Acquire) {
            return;
        }
        let fb = (rj.focus.load(Ordering::Relaxed) / rj.band_rows).min(nb - 1);
        // nearest unfinished band to the focus
        let b = (0..nb)
            .filter(|&b| !rj.bands[b].load(Ordering::Acquire))
            .min_by_key(|&b| (b as isize - fb as isize).unsigned_abs())
            .unwrap();
        let y0 = b * rj.band_rows;
        let y1 = (y0 + rj.band_rows).min(h);
        let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| rj.plan.render(0, y0, w, y1)));
        let o = match res {
            Ok(o) => o,
            Err(_) => {
                // wake an export waiting for this render (it then reports the failure)
                rj.cancel.store(true, Ordering::Release);
                rj.done_cv.notify_all();
                let _ = app.emit("render-error", Failed { gen: rj.gen, msg: "Render gagal (kesalahan internal)".into() });
                return;
            }
        };
        let c = studiozea_engine::band::pixel_checks_for(&o, rj.plan.settings.pure_colours());
        checks.semi += c.semi;
        checks.impure += c.impure;
        checks.hidden += c.hidden;
        rj.packed.write().unwrap().put_rows(y0, &o);
        rj.overview.lock().unwrap().add_rows(y0, &o);
        rj.bands[b].store(true, Ordering::Release);
        let rows = rj.rows_done.fetch_add(y1 - y0, Ordering::AcqRel) + (y1 - y0);
        let _ = app.emit("render-progress", Progress { gen: rj.gen, rows, h });
    }
    checks.tiny = rj.packed.read().unwrap().tiny_islands(rj.dpi);
    *rj.done.lock().unwrap() = Some(checks);
    rj.done_cv.notify_all();
    let _ = app.emit(
        "render-done",
        Done {
            gen: rj.gen,
            h,
            ms: t0.elapsed().as_millis(),
            checks,
        },
    );
}

fn current(state: &State<'_>) -> Result<Arc<RenderJob>, String> {
    state.lock().unwrap().job.clone().ok_or_else(|| tr!("Belum diproses", "Not processed yet"))
}

/// "Lindungi teks" mask as white with alpha = share of protected pixels (f x f mask
/// pixels each), for the viewer's hatching
fn box_mask(m: &[f32], w: usize, h: usize, tw: usize, th: usize, f: usize) -> Vec<u8> {
    let mut out = vec![0u8; tw * th * 4];
    out.par_chunks_mut(tw * 4).enumerate().for_each(|(ty, row)| {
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
    });
    out
}

/// overview image: kind = orig | source | result | text (the "Lindungi teks" areas)
#[tauri::command]
fn overview(kind: String, state: State<'_>) -> Result<tauri::ipc::Response, String> {
    if kind == "orig" {
        let src = state.lock().unwrap().src.clone().ok_or_else(|| tr!("Belum ada gambar", "No image yet"))?;
        let (w, h) = src.ov_wh;
        return Ok(raw(w, h, 0, true, &src.overview));
    }
    let Some(rj) = state.lock().unwrap().job.clone() else {
        return Ok(empty());
    };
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
            let f = w.max(h).div_ceil(OVERVIEW_MAX).max(1);
            let (ow, oh) = (w.div_ceil(f), h.div_ceil(f));
            (box_mask(m, w, h, ow, oh, f), ow, oh)
        });
        return Ok(raw(w, h, rj.gen, true, px));
    }
    let ov = rj.overview.lock().unwrap();
    let complete = rj.done.lock().unwrap().is_some();
    // the halftone mixed as light over the shirt colour (as the print looks from a distance)
    Ok(raw(ov.w, ov.h, rj.gen, complete, &ov.rgba(sablon::shirt_rgb(&rj.plan.settings.shirt))))
}

/// tile (TILE x TILE output pixels, each = 2^level x 2^level print / source pixels)
#[tauri::command]
async fn tile(kind: String, level: u32, tx: usize, ty: usize, state: State<'_>) -> Result<tauri::ipc::Response, String> {
    let level = level.min(8);
    let f = 1usize << level;
    if kind == "orig" {
        let src = state.lock().unwrap().src.clone().ok_or_else(|| tr!("Belum ada gambar", "No image yet"))?;
        return tauri::async_runtime::spawn_blocking(move || {
            let l = &src.img;
            let (x0, y0) = (tx * TILE * f, ty * TILE * f);
            if x0 >= l.w || y0 >= l.h {
                return empty();
            }
            let tw = (l.w - x0).div_ceil(f).min(TILE);
            let th = (l.h - y0).div_ceil(f).min(TILE);
            let rgba = box_rgba8(l, x0, y0, tw, th, f);
            raw(tw, th, 0, true, &rgba)
        })
        .await
        .map_err(|e| e.to_string());
    }
    let rj = current(&state)?;
    let (pw, ph) = (rj.plan.w, rj.plan.h);
    let (x0, y0) = (tx * TILE * f, ty * TILE * f);
    if x0 >= pw || y0 >= ph {
        return Ok(empty());
    }
    let tw = (pw - x0).div_ceil(f).min(TILE);
    let th = (ph - y0).div_ceil(f).min(TILE);
    let (x1, y1) = ((x0 + tw * f).min(pw), (y0 + th * f).min(ph));
    // the viewer is looking here: render these bands first
    rj.focus.store((y0 + y1) / 2, Ordering::Relaxed);
    tauri::async_runtime::spawn_blocking(move || {
        if kind == "source" {
            // zoomed-out source tiles resize (512 * 2^level)^2 print pixels: one at a time
            let _one = (level > 0).then(|| SOURCE_TILE_LOCK.lock().unwrap_or_else(|e| e.into_inner()));
            let (c, a) = rj.plan.prepared(x0, y0, x1, y1);
            let rgba = box_tone(&c, &a, x1 - x0, y1 - y0, 0, 0, tw, th, f);
            return raw(tw, th, rj.gen, true, &rgba);
        }
        if kind == "text" {
            let _one = (level > 0).then(|| SOURCE_TILE_LOCK.lock().unwrap_or_else(|e| e.into_inner()));
            let Some(m) = rj.plan.solid(x0, y0, x1, y1) else { return empty() };
            return raw(tw, th, rj.gen, true, &box_mask(&m, x1 - x0, y1 - y0, tw, th, f));
        }
        if !rj.complete(y0, y1) {
            return raw(tw, th, rj.gen, false, &vec![0u8; tw * th * 4]);
        }
        let rgba = rj.packed.read().unwrap().box_rgba(x0, y0, tw, th, level, sablon::shirt_rgb(&rj.plan.settings.shirt));
        raw(tw, th, rj.gen, true, &rgba)
    })
    .await
    .map_err(|e| e.to_string())
}

/// box-averaged straight-alpha RGBA8 of an 8-bit image region (f x f source pixels each)
fn box_rgba8(img: &io::Rgba8, x0: usize, y0: usize, tw: usize, th: usize, f: usize) -> Vec<u8> {
    let mut out = vec![0u8; tw * th * 4];
    out.par_chunks_mut(tw * 4).enumerate().for_each(|(ty, row)| {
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
    });
    out
}

/// box-averaged straight-alpha RGBA8 of a float image region
#[allow(clippy::too_many_arguments)]
fn box_tone(
    rgb: &[f32],
    a: &[f32],
    w: usize,
    h: usize,
    x0: usize,
    y0: usize,
    tw: usize,
    th: usize,
    f: usize,
) -> Vec<u8> {
    let mut out = vec![0u8; tw * th * 4];
    out.par_chunks_mut(tw * 4).enumerate().for_each(|(ty, row)| {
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
    });
    out
}

#[derive(Serialize)]
struct Exported {
    path: String,
    bytes: u64,
    w: usize,
    h: usize,
    checks: io::Checks,
    /// the plain print saved next to a vintage one (`plain_path`)
    plain: Option<PlainExported>,
    /// the print for the mockup saved with it (`mock_print`), when asked for
    mock: Option<u32>,
}

#[derive(Serialize)]
struct PlainExported {
    path: String,
    bytes: u64,
    checks: io::Checks,
    mock: Option<u32>,
}

// ---------------------------------------------------------------- prints for mockups
// An export can save a mockup too (made in the page from the print as it looks over
// the shirt, the overview): the overviews of what was saved wait here, each taken once
// by `mock_print`. A few at most: a batch waits for the page to take them.
struct MockPrint {
    id: u32,
    w: usize,
    h: usize,
    px: Vec<u8>,
}
static MOCK_PRINTS: Mutex<std::collections::VecDeque<MockPrint>> = Mutex::new(std::collections::VecDeque::new());
static MOCK_SEQ: AtomicU32 = AtomicU32::new(0);
const MOCK_KEEP: usize = 6;
const MOCK_WAIT_S: u64 = 60;
/// a wait for the page ran out (it takes no prints: reloaded, busy elsewhere): no more
/// waiting until it takes one again
static MOCK_UNTAKEN: AtomicBool = AtomicBool::new(false);

/// keep a print for a mockup (RGBA8 over the shirt, w x h); its id. With `wait`, while
/// MOCK_KEEP are waiting already, wait for the page to take one (up to a minute, until
/// `stop`; not again once a wait ran out, until the page takes one), else the oldest goes.
fn stash_mock(w: usize, h: usize, px: Vec<u8>, wait: Option<&AtomicBool>) -> u32 {
    if let Some(stop) = wait {
        let t0 = Instant::now();
        while !MOCK_UNTAKEN.load(Ordering::Acquire) && !stop.load(Ordering::Acquire) && MOCK_PRINTS.lock().unwrap_or_else(|e| e.into_inner()).len() >= MOCK_KEEP {
            if t0.elapsed().as_secs() >= MOCK_WAIT_S {
                MOCK_UNTAKEN.store(true, Ordering::Release);
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
    }
    let id = MOCK_SEQ.fetch_add(1, Ordering::AcqRel) + 1;
    let mut q = MOCK_PRINTS.lock().unwrap_or_else(|e| e.into_inner());
    while q.len() >= MOCK_KEEP {
        q.pop_front();
    }
    q.push_back(MockPrint { id, w, h, px });
    id
}

/// the print kept for a mockup (`stash_mock`), as an overview image; taken out
#[tauri::command]
fn mock_print(id: u32) -> Result<tauri::ipc::Response, String> {
    MOCK_UNTAKEN.store(false, Ordering::Release);
    let mut q = MOCK_PRINTS.lock().unwrap_or_else(|e| e.into_inner());
    let i = q.iter().position(|m| m.id == id).ok_or_else(|| tr!("Gambar cetak untuk mockup sudah tidak ada", "The print for the mockup is gone"))?;
    let m = q.remove(i).ok_or("mock")?;
    Ok(raw(m.w, m.h, 0, true, &m.px))
}

/// the print as it looks over the shirt (sRGB 0..1) for a mockup, from its overview
fn mock_of(ov: &Overview, shirt: [f32; 3], wait: Option<&AtomicBool>) -> u32 {
    stash_mock(ov.w, ov.h, ov.rgba(shirt), wait)
}

/// the plain ("biasa") print of a vintage plan: the same design and size without the
/// texture layers, rendered band by band (each band also into `ov`, for a mockup);
/// None when `go` says stop
fn render_plain(plan: &Plan, mut ov: Option<&mut Overview>, mut go: impl FnMut(f64) -> bool) -> Option<(Packed, io::Checks)> {
    let plain = plan.with_settings(distress::plain(&plan.settings));
    let h = plain.h.max(1) as f64;
    studiozea_engine::band::render_packed(&plain, BAND_PX, |y0, y1, o| {
        if let Some(ov) = ov.as_deref_mut() {
            ov.add_rows(y0, o);
        }
        go(y1 as f64 / h)
    })
}

/// Save the finished print as PNG at `path`. With `plain_path` and a job with texture
/// layers (vintage), the same print without them is rendered and saved there too: one
/// export, a plain and a vintage file.
/// With `mock`, the prints saved are also kept for mockups (`Exported.mock`, `mock_print`).
#[tauri::command]
async fn export_png(path: String, margin_mm: Option<f64>, plain_path: Option<String>, mock: Option<bool>, state: State<'_>) -> Result<Exported, String> {
    let margin_mm = margin_mm.unwrap_or(0.0);
    if !(margin_mm.is_finite() && (0.0..=100.0).contains(&margin_mm)) {
        return Err(tr!("Margin harus 0 sampai 100 mm", "Margin must be 0–100 mm"));
    }
    let rj = current(&state)?;
    let plain_path = plain_path.filter(|_| distress::any_active(&rj.plan.settings));
    if plain_path.as_ref().is_some_and(|p| std::path::Path::new(p) == std::path::Path::new(&path)) {
        return Err(tr!("Nama file biasa dan vintage harus berbeda", "The plain and vintage files need different names"));
    }
    let mock = mock == Some(true);
    let pb = PathBuf::from(&path);
    let pb2 = pb.clone();
    let rj2 = rj.clone();
    let plain2 = plain_path.clone();
    type Done = (io::Checks, Option<u32>, Option<(io::Checks, Option<u32>)>);
    let (checks, main_mock, plain_done) = tauri::async_runtime::spawn_blocking(move || -> Result<Done, String> {
        // wait for the render to finish
        let mut g = rj2.done.lock().unwrap();
        while g.is_none() {
            if rj2.cancel.load(Ordering::Acquire) {
                return Err(tr!("Render dibatalkan (pengaturan berubah). Coba export lagi.", "Render cancelled (settings changed). Try the export again."));
            }
            g = rj2.done_cv.wait_timeout(g, std::time::Duration::from_millis(200)).unwrap().0;
        }
        let checks = g.unwrap();
        drop(g);
        let pad = io::margin_px(margin_mm, rj2.dpi);
        {
            let p = rj2.packed.read().unwrap();
            io::save_png_packed_margin(&p, &checks, rj2.dpi, &pb2, pad).map_err(|e| tr!("Gagal menyimpan: {e}", "Cannot save: {e}"))?;
        }
        let shirt = sablon::shirt_rgb(&rj2.plan.settings.shirt);
        let main_mock = mock.then(|| mock_of(&rj2.overview.lock().unwrap(), shirt, None));
        let Some(pp) = plain2 else { return Ok((checks, main_mock, None)) };
        // one render at a time with the viewer's (memory)
        let _one = RENDER_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut ov = mock.then(|| Overview::new(rj2.plan.w, rj2.plan.h, OVERVIEW_MAX));
        let (packed, pc) = render_plain(&rj2.plan, ov.as_mut(), |_| !rj2.cancel.load(Ordering::Acquire))
            .ok_or_else(|| tr!("Render dibatalkan (pengaturan berubah). Coba export lagi.", "Render cancelled (settings changed). Try the export again."))?;
        io::save_png_packed_margin(&packed, &pc, rj2.dpi, &PathBuf::from(&pp), pad).map_err(|e| tr!("Gagal menyimpan: {e}", "Cannot save: {e}"))?;
        Ok((checks, main_mock, Some((pc, ov.map(|o| mock_of(&o, shirt, None))))))
    })
    .await
    .map_err(|e| e.to_string())??;
    Ok(Exported {
        bytes: std::fs::metadata(&pb).map(|m| m.len()).unwrap_or(0),
        path,
        w: rj.plan.w + 2 * io::margin_px(margin_mm, rj.dpi),
        h: rj.plan.h + 2 * io::margin_px(margin_mm, rj.dpi),
        checks,
        plain: plain_path.zip(plain_done).map(|(p, (checks, mock))| PlainExported {
            bytes: std::fs::metadata(&p).map(|m| m.len()).unwrap_or(0),
            path: p,
            checks,
            mock,
        }),
        mock: main_mock,
    })
}

// ---------------------------------------------------------------- batch export
/// a batch is running / should stop
static BATCH_RUNNING: AtomicBool = AtomicBool::new(false);
static BATCH_CANCEL: AtomicBool = AtomicBool::new(false);

#[derive(Clone, Serialize)]
struct BatchItem {
    /// 0-based index, total
    i: usize,
    n: usize,
    name: String,
    /// "mulai" | "ai" (frac = part upscaled) | "render" (frac = part rendered) | "ok" | "gagal"
    state: &'static str,
    frac: f64,
    msg: String,
    /// "ok": the files saved (vintage first), the prints kept for their mockups (same
    /// order, `mock_print`) and the print size in cm
    files: Vec<String>,
    mock: Vec<u32>,
    cm: Option<[f64; 2]>,
}

/// what `batch_one` saved
struct BatchOut {
    files: Vec<PathBuf>,
    mock: Vec<u32>,
    cm: [f64; 2],
}

#[derive(Clone, Serialize)]
struct BatchDone {
    ok: usize,
    failed: usize,
    cancelled: bool,
}

/// `{dir}/{name}.png`, or `{name}-2.png`, `-3`... when that file exists already
fn free_path(dir: &std::path::Path, name: &str) -> PathBuf {
    free_path_ext(dir, name, "png")
}

/// `free_path` with another extension
fn free_path_ext(dir: &std::path::Path, name: &str, ext: &str) -> PathBuf {
    let mut p = dir.join(format!("{name}.{ext}"));
    let mut k = 2;
    while p.exists() {
        p = dir.join(format!("{name}-{k}.{ext}"));
        k += 1;
    }
    p
}

/// AI factor for a design `src_w` px wide printed `width_cm` wide at `dpi`: None when the
/// source is sharp enough (>= LOW_DPI effective), else 2 or 4 (4 when 2 is not enough)
fn ai_factor(src_w: usize, width_cm: f64, dpi: f64) -> Option<upscale::Scale> {
    let eff = src_w as f64 / (width_cm / 2.54);
    if !(eff.is_finite() && eff > 0.0) || eff >= LOW_DPI {
        return None;
    }
    Some(if eff * 2.0 >= dpi.min(300.0) { upscale::Scale::X2 } else { upscale::Scale::X4 })
}

/// one image of a batch: open, prepare (automatic background, no crop / eraser), size
/// (fixed width or fit in a box), optionally AI upscale a low-resolution source first,
/// render band by band, save. With `plain` and texture layers in the job, the print is
/// saved twice: `.._vintage` and, without the textures, `.._biasa`. With `mock` each
/// print saved is also kept for its mockup. Returns what was saved.
#[allow(clippy::too_many_arguments)]
fn batch_one(
    path: &std::path::Path,
    out_dir: &std::path::Path,
    job: &Job,
    fit_cm: Option<[f64; 2]>,
    margin_mm: f64,
    suffix: &str,
    plain: bool,
    mock: bool,
    ai: Option<(f32, &str)>,
    app: &tauri::AppHandle,
    cancel: &AtomicBool,
    mut on_frac: impl FnMut(&'static str, f64) + Send,
) -> Result<BatchOut, String> {
    let img = io::load_rgba8(path).map_err(|e| tr!("file rusak atau bukan gambar ({e:#})", "damaged file or not an image ({e:#})"))?;
    if img.w * img.h > MAX_SOURCE_PX {
        return Err(tr!("gambar terlalu besar ({:.0} Mpx, maksimal {})", "image too large ({:.0} MP, max. {})", (img.w * img.h) as f64 / 1e6, MAX_SOURCE_PX / 1_000_000));
    }
    // one prepare at a time with the interactive view (it needs ~50-70 bytes per source px);
    // the 8-bit image is kept only when the AI may need it again
    let prepare = |img: io::Rgba8, keep: bool| {
        // "Lindungi teks": the text of this image (a failed detection protects nothing)
        let text = if job.settings.protect_text { studiozea_engine::text::detect(&img).ok() } else { None };
        let _one = PREP_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let src = img.to_loaded();
        let img = keep.then_some(img);
        (studiozea_engine::prepare_source_text(&src, job, text.as_ref()), img)
    };
    let width_for = |prep: &Prepared| match fit_cm {
        // as large as possible inside bw x bh cm, same aspect ratio
        Some([bw, bh]) => bw.min(bh * prep.w as f64 / prep.h as f64),
        None => job.width_cm.unwrap_or(0.0),
    };
    let (mut prep, img) = prepare(img, ai.is_some());
    if let (Some((dn, device)), Some(img)) = (ai, img) {
        // the design as printed (after trim) decides: too few pixels -> AI first, again
        if let Some(scale) = ai_factor(prep.w, width_for(&prep), job.settings.dpi) {
            let (ow, oh) = upscale::out_size(img.w, img.h, scale);
            if ow * oh <= upscale::MAX_OUT_PX {
                drop(prep);
                let report = Mutex::new(&mut on_frac);
                let (up, _) = ai_run(&img, scale, dn, device, app, |d, t| {
                    (report.lock().unwrap_or_else(|e| e.into_inner()))("ai", d as f64 / t.max(1) as f64);
                    !cancel.load(Ordering::Acquire)
                })
                .map_err(|e| if cancel.load(Ordering::Acquire) { "dibatalkan".into() } else { tr!("Perbesar AI: {}", "AI Upscale: {}", eng(format!("{e:#}"))) })?;
                drop(img);
                prep = prepare(up, false).0;
            }
        }
    }
    let mut job = job.clone();
    job.width_cm = Some(width_for(&prep));
    let (w, h) = studiozea_engine::print_size(&prep, &job);
    if w * h > MAX_PRINT_PX {
        return Err(tr!("ukuran cetak terlalu besar ({w}×{h} px)", "print too large ({w}×{h} px)"));
    }
    let s = &job.settings;
    let plan = Plan::from_arc(Arc::new(prep), w, h, s.clone());
    let dual = plain && distress::any_active(&plan.settings);
    // with the plain print the render is the first half of the work
    let part = if dual { 0.5 } else { 1.0 };
    let shirt = sablon::shirt_rgb(&s.shirt);
    let new_ov = || mock.then(|| Overview::new(w, h, OVERVIEW_MAX));
    let mut ov = new_ov();
    let res = studiozea_engine::band::render_packed(&plan, BAND_PX, |y0, y1, o| {
        if let Some(ov) = ov.as_mut() {
            ov.add_rows(y0, o);
        }
        on_frac("render", part * y1 as f64 / h as f64);
        !cancel.load(Ordering::Acquire)
    });
    let Some((packed, checks)) = res else {
        return Err("dibatalkan".into());
    };
    let cm = [w as f64 / s.dpi * 2.54, h as f64 / s.dpi * 2.54];
    let base: String = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "desain".into()).chars().take(100).collect();
    let name = format!("{base}_{:.0}x{:.0}cm{suffix}", cm[0], cm[1]);
    let pad = io::margin_px(margin_mm, s.dpi);
    let save_err = |e: anyhow::Error| tr!("gagal menyimpan: {e}", "cannot save: {e}");
    let out = free_path(out_dir, &if dual { format!("{name}_vintage") } else { name.clone() });
    io::save_png_packed_margin(&packed, &checks, s.dpi, &out, pad).map_err(save_err)?;
    let mut mocks: Vec<u32> = ov.take().map(|o| mock_of(&o, shirt, Some(cancel))).into_iter().collect();
    if !dual {
        return Ok(BatchOut { files: vec![out], mock: mocks, cm });
    }
    drop(packed);
    let mut ov = new_ov();
    let (packed, checks) = render_plain(&plan, ov.as_mut(), |f| {
        on_frac("render", 0.5 + 0.5 * f);
        !cancel.load(Ordering::Acquire)
    })
    .ok_or_else(|| "dibatalkan".to_string())?;
    let out_plain = free_path(out_dir, &format!("{name}_biasa"));
    io::save_png_packed_margin(&packed, &checks, s.dpi, &out_plain, pad).map_err(save_err)?;
    mocks.extend(ov.map(|o| mock_of(&o, shirt, Some(cancel))));
    Ok(BatchOut { files: vec![out, out_plain], mock: mocks, cm })
}

/// export many images with the same settings, one after the other (events
/// "batch-item" per step and "batch-done" at the end; batch_cancel stops it)
#[allow(clippy::too_many_arguments)]
#[tauri::command]
fn batch_export(
    paths: Vec<String>,
    out_dir: String,
    job: Job,
    fit_cm: Option<[f64; 2]>,
    margin_mm: Option<f64>,
    suffix: String,
    plain: Option<bool>,
    mock: Option<bool>,
    ai: Option<f32>,
    ai_device: Option<String>,
    app: tauri::AppHandle,
) -> Result<(), String> {
    let plain = plain == Some(true);
    let mock = mock == Some(true);
    let ai_device = ai_device.unwrap_or_else(|| "otomatis".into());
    let margin_mm = margin_mm.unwrap_or(0.0);
    if ai.is_some_and(|d| !(d.is_finite() && (0.0..=1.0).contains(&d))) {
        return Err(tr!("Kehalusan AI harus 0..1", "AI smoothing must be 0..1"));
    }
    if !(margin_mm.is_finite() && (0.0..=100.0).contains(&margin_mm)) {
        return Err(tr!("Margin harus 0 sampai 100 mm", "Margin must be 0–100 mm"));
    }
    let job = any_image_job(job)?;
    if let Some([bw, bh]) = fit_cm {
        if !(bw.is_finite() && bh.is_finite() && (0.5..=300.0).contains(&bw) && (0.5..=300.0).contains(&bh)) {
            return Err(tr!("Kotak harus antara 0,5 dan 300 cm", "Box must be 0.5–300 cm"));
        }
    } else if job.width_cm.is_none() {
        return Err(tr!("Isi lebar cetak dulu", "Enter a print width first"));
    }
    if paths.is_empty() {
        return Err(tr!("Belum ada gambar dipilih", "No images chosen"));
    }
    let dir = PathBuf::from(&out_dir);
    if !dir.is_dir() {
        return Err(tr!("Folder hasil tidak ada: {out_dir}", "Output folder not found: {out_dir}"));
    }
    // keep the name safe for Windows file names
    let suffix: String = suffix.chars().filter(|c| c.is_ascii_alphanumeric() || "-_.".contains(*c)).take(80).collect();
    if BATCH_RUNNING.swap(true, Ordering::AcqRel) {
        return Err(tr!("Export banyak masih berjalan", "Batch export is still running"));
    }
    BATCH_CANCEL.store(false, Ordering::Release);
    std::thread::spawn(move || {
        let n = paths.len();
        let (mut ok, mut failed) = (0, 0);
        for (i, p) in paths.iter().enumerate() {
            if BATCH_CANCEL.load(Ordering::Acquire) {
                break;
            }
            let pb = PathBuf::from(p);
            let name = pb.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
            let item = |state: &'static str, frac: f64, msg: String| BatchItem { i, n, name: name.clone(), state, frac, msg, files: Vec::new(), mock: Vec::new(), cm: None };
            let _ = app.emit("batch-item", item("mulai", 0.0, String::new()));
            let mut last = 0.0;
            let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let mut phase = "";
                batch_one(&pb, &dir, &job, fit_cm, margin_mm, &suffix, plain, mock, ai.map(|d| (d, ai_device.as_str())), &app, &BATCH_CANCEL, |st, f| {
                    if st != phase || f - last >= 0.05 || f >= 1.0 {
                        (phase, last) = (st, f);
                        let _ = app.emit("batch-item", item(st, f, String::new()));
                    }
                })
            }))
            .unwrap_or_else(|_| Err(tr!("kesalahan internal", "internal error")));
            match r {
                Ok(out) => {
                    ok += 1;
                    // the files saved, " + " between the vintage and the plain one
                    let files: Vec<String> = out.files.iter().map(|p| p.to_string_lossy().into_owned()).collect();
                    let _ = app.emit("batch-item", BatchItem { files: files.clone(), mock: out.mock, cm: Some(out.cm), ..item("ok", 1.0, files.join(" + ")) });
                }
                Err(e) => {
                    if BATCH_CANCEL.load(Ordering::Acquire) {
                        break;
                    }
                    failed += 1;
                    let _ = app.emit("batch-item", item("gagal", 0.0, e));
                }
            }
        }
        let cancelled = BATCH_CANCEL.load(Ordering::Acquire);
        BATCH_RUNNING.store(false, Ordering::Release);
        let _ = app.emit("batch-done", BatchDone { ok, failed, cancelled });
    });
    Ok(())
}

#[tauri::command]
fn batch_cancel() {
    BATCH_CANCEL.store(true, Ordering::Release);
}

// ---------------------------------------------------------------- AI upscale
use studiozea_engine::upscale;

/// below this effective resolution the app suggests the AI upscale
const LOW_DPI: f64 = 150.0;
static AI_RUNNING: AtomicBool = AtomicBool::new(false);
static AI_CANCEL: AtomicBool = AtomicBool::new(false);

// The graphics card is chosen once per start, on the first AI use ("otomatis"): open
// it, compare it with the processor on a small image, and keep it only when both agree.
// A card that fails the test or breaks off while working is remembered in
// ai_gpu.json (app data folder) and not tried again until "coba lagi".
enum GpuState {
    Untested,
    Ready(Arc<upscale::Gpu>),
    Off(String),
}

static GPU: Mutex<GpuState> = Mutex::new(GpuState::Untested);

fn gpu_file(app: &tauri::AppHandle) -> Option<PathBuf> {
    app.path().app_data_dir().ok().map(|d| d.join("ai_gpu.json"))
}

/// remember a card that misbehaved (name + reason)
fn gpu_disable(app: &tauri::AppHandle, name: &str, reason: &str) {
    *GPU.lock().unwrap_or_else(|e| e.into_inner()) = GpuState::Off(format!("{name}: {reason}"));
    if let Some(f) = gpu_file(app) {
        let _ = std::fs::create_dir_all(f.parent().unwrap_or(std::path::Path::new(".")));
        let _ = write_atomic(&f, serde_json::json!({ "name": name, "reason": reason }).to_string());
    }
}

/// the graphics card for an AI run, None = processor ("cpu", no card, or a card that
/// failed before)
fn gpu_for(device: &str, app: &tauri::AppHandle) -> Option<Arc<upscale::Gpu>> {
    if device != "otomatis" {
        return None;
    }
    let mut st = GPU.lock().unwrap_or_else(|e| e.into_inner());
    if let GpuState::Untested = *st {
        let off: Option<(String, String)> = gpu_file(app)
            .and_then(|f| read_small(&f).ok())
            .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
            .and_then(|v| Some((v["name"].as_str()?.to_string(), v["reason"].as_str()?.to_string())));
        // STZ_GPU_SOFTWARE=1 also accepts software renderers (testing without a card)
        let soft = std::env::var("STZ_GPU_SOFTWARE").is_ok_and(|v| v == "1");
        let opened = std::panic::catch_unwind(|| upscale::Gpu::open(soft))
            .unwrap_or_else(|_| Err(anyhow::anyhow!("kesalahan di driver kartu grafis")));
        *st = match opened {
            Err(e) => GpuState::Off(format!("{e:#}")),
            Ok(g) => match off {
                Some((name, reason)) if name == g.name() => GpuState::Off(format!("{name}: {reason}")),
                _ => {
                    let test = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| g.self_test()))
                        .unwrap_or_else(|_| Err(anyhow::anyhow!("kesalahan di driver kartu grafis")));
                    match test {
                        Ok(()) => GpuState::Ready(Arc::new(g)),
                        Err(e) => {
                            let name = g.name().to_string();
                            drop(st);
                            gpu_disable(app, &name, &format!("{e:#}"));
                            return None;
                        }
                    }
                }
            },
        };
    }
    match &*st {
        GpuState::Ready(g) => Some(g.clone()),
        _ => None,
    }
}

/// AI upscale with the chosen device; a card that breaks off is remembered
fn ai_run(
    img: &io::Rgba8,
    scale: upscale::Scale,
    denoise: f32,
    device: &str,
    app: &tauri::AppHandle,
    progress: impl Fn(usize, usize) -> bool + Sync,
) -> anyhow::Result<(io::Rgba8, upscale::Report)> {
    let gpu = gpu_for(device, app);
    let r = upscale::upscale_on(img, scale, denoise, gpu.as_deref(), progress)?;
    if let (Some(name), Some(why)) = (&r.1.gpu, &r.1.fallback) {
        gpu_disable(app, name, why);
    }
    Ok(r)
}

#[derive(Serialize)]
struct AiDevice {
    /// "belum" (not tried yet) | "gpu" | "cpu"
    state: &'static str,
    name: String,
    reason: String,
}

/// what the AI runs on (no detection here: that happens on the first AI use)
#[tauri::command]
fn ai_device() -> AiDevice {
    // never wait (this runs on the UI thread) while a card is being opened and tested
    let st = match GPU.try_lock() {
        Ok(g) => g,
        Err(std::sync::TryLockError::Poisoned(e)) => e.into_inner(),
        Err(std::sync::TryLockError::WouldBlock) => return AiDevice { state: "belum", name: String::new(), reason: String::new() },
    };
    match &*st {
        GpuState::Untested => AiDevice { state: "belum", name: String::new(), reason: String::new() },
        GpuState::Ready(g) => AiDevice { state: "gpu", name: g.name().to_string(), reason: String::new() },
        GpuState::Off(r) => AiDevice { state: "cpu", name: String::new(), reason: eng(r.clone()) },
    }
}

/// forget a failed card: the next AI use tests it again (async: never waits on the UI
/// thread while a card is being tested)
#[tauri::command]
async fn ai_device_retry(app: tauri::AppHandle) {
    if let Some(f) = gpu_file(&app) {
        let _ = std::fs::remove_file(f);
    }
    let mut st = GPU.lock().unwrap_or_else(|e| e.into_inner());
    if !matches!(*st, GpuState::Ready(_)) {
        *st = GpuState::Untested;
    }
}

/// "kartu grafis X" / "prosesor" (+ why the card stopped)
fn ai_where(rep: &upscale::Report) -> String {
    match (&rep.gpu, &rep.fallback) {
        (Some(n), None) => tr!("kartu grafis {n}", "graphics card {n}"),
        (Some(n), Some(why)) => tr!("prosesor (kartu grafis {n} bermasalah: {})", "processor (graphics card {n} failed: {})", eng(why.clone())),
        (None, _) => tr!("prosesor", "processor"),
    }
}

#[derive(Clone, Serialize)]
struct AiProgress {
    done: usize,
    total: usize,
}

#[derive(Serialize)]
struct AiResult {
    path: String,
    w: usize,
    h: usize,
    ms: u128,
    /// where it ran, for the message
    device: String,
    /// taken from the cache (made before with the same image, scale and smoothing)
    cached: bool,
}

/// results kept, newest first (older ones are deleted); a result is a few to 160 MB
const AI_CACHE_KEEP: usize = 24;
const AI_CACHE_MAX_BYTES: u64 = 3 << 30;

/// the app's AI result cache: `{cache}/ai/{key}/{name}_ai4x.png`. Results stay here
/// (no new file next to the original on every click); saving a project copies the
/// result next to the project file (keep_ai_image)
fn ai_cache_dir(app: &tauri::AppHandle) -> Result<PathBuf, String> {
    app.path().app_cache_dir().map(|d| d.join("ai")).map_err(|e| e.to_string())
}

/// FNV-1a 64: a stable key across builds (DefaultHasher may change between Rust versions)
fn fnv64(parts: &[&[u8]]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for p in parts {
        for &b in p.iter().chain(&[0xff]) {
            h ^= b as u64;
            h = h.wrapping_mul(0x0100_0000_01b3);
        }
    }
    h
}

/// cache entry of `original` (identified by its full path, size and modified time, so an
/// edited file is upscaled again) at `scale` and `denoise`; the device does not matter
/// (the graphics card gives the same result as the processor)
fn ai_cache_path(cache: &std::path::Path, original: &std::path::Path, scale: upscale::Scale, denoise: f32) -> Result<PathBuf, String> {
    let meta = std::fs::metadata(original).map_err(|e| tr!("Gambar asli tidak bisa dibaca: {}", "Cannot read the original image: {}", e))?;
    let full = std::fs::canonicalize(original).unwrap_or_else(|_| original.to_path_buf());
    let mtime = meta.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_nanos()).unwrap_or(0);
    let key = fnv64(&[
        b"realesrgan-compact-1",
        full.to_string_lossy().as_bytes(),
        &meta.len().to_le_bytes(),
        &mtime.to_le_bytes(),
        &[scale.factor() as u8],
        &denoise.to_bits().to_le_bytes(),
    ]);
    let stem: String = original.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "gambar".into()).chars().take(100).collect();
    Ok(cache.join(format!("{key:016x}")).join(format!("{stem}_ai{}x.png", scale.factor())))
}

/// width and height of a PNG written by io::save_rgba8 (from its IHDR)
fn png_size(path: &std::path::Path) -> Option<(usize, usize)> {
    use std::io::Read;
    let mut b = [0u8; 24];
    std::fs::File::open(path).ok()?.read_exact(&mut b).ok()?;
    (b[..8] == *b"\x89PNG\r\n\x1a\n" && b[12..16] == *b"IHDR").then(|| {
        (u32::from_be_bytes(b[16..20].try_into().unwrap()) as usize, u32::from_be_bytes(b[20..24].try_into().unwrap()) as usize)
    })
}

/// keep the newest AI_CACHE_KEEP entries within AI_CACHE_MAX_BYTES; `keep` (the result
/// just made and the open image) is never deleted
fn prune_ai_cache(cache: &std::path::Path, keep: &[&std::path::Path]) {
    let Ok(rd) = std::fs::read_dir(cache) else { return };
    let mut entries: Vec<(std::time::SystemTime, u64, PathBuf)> = rd
        .flatten()
        .filter(|e| e.file_type().map(|t| t.is_dir()).unwrap_or(false))
        .map(|e| {
            let dir = e.path();
            let (mut newest, mut bytes) = (std::time::UNIX_EPOCH, 0);
            for f in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
                if let Ok(m) = f.metadata() {
                    bytes += m.len();
                    newest = newest.max(m.modified().unwrap_or(std::time::UNIX_EPOCH));
                }
            }
            (newest, bytes, dir)
        })
        .collect();
    entries.sort_by_key(|e| std::cmp::Reverse(e.0));
    let mut total = 0;
    for (i, (_, bytes, dir)) in entries.iter().enumerate() {
        total += bytes;
        let kept = keep.iter().any(|k| k.starts_with(dir));
        if !kept && (i >= AI_CACHE_KEEP || total > AI_CACHE_MAX_BYTES) {
            let _ = std::fs::remove_dir_all(dir);
        }
    }
}

/// AI upscale (Real-ESRGAN Compact) of the open image `id` (read from `path`) into the
/// app's cache (the same image, scale and smoothing again: the cached result at once);
/// events "ai-progress"; ai_cancel stops it
#[tauri::command]
async fn ai_upscale(id: u32, path: String, scale: u32, denoise: f32, device: String, app: tauri::AppHandle, state: State<'_>) -> Result<AiResult, String> {
    let scale = match scale {
        2 => upscale::Scale::X2,
        4 => upscale::Scale::X4,
        _ => return Err(tr!("Skala AI harus 2 atau 4", "AI scale must be 2 or 4")),
    };
    if !(denoise.is_finite() && (0.0..=1.0).contains(&denoise)) {
        return Err(tr!("Kehalusan AI harus 0..1", "AI smoothing must be 0..1"));
    }
    if device != "otomatis" && device != "cpu" {
        return Err(tr!("Perangkat AI harus otomatis atau cpu", "AI device must be auto or cpu"));
    }
    let src = state.lock().unwrap().src.clone().ok_or_else(|| tr!("Buka gambar dulu", "Open an image first"))?;
    if src.id != id {
        return Err(tr!("Gambar sudah berganti; coba lagi", "The image changed; try again"));
    }
    let cache = ai_cache_dir(&app)?;
    let out = ai_cache_path(&cache, std::path::Path::new(&path), scale, denoise)?;
    if let Some((w, h)) = png_size(&out) {
        // used again: now the newest entry
        let _ = std::fs::File::options().write(true).open(&out).and_then(|f| f.set_modified(std::time::SystemTime::now()));
        return Ok(AiResult { path: out.to_string_lossy().into_owned(), w, h, ms: 0, device: String::new(), cached: true });
    }
    if AI_RUNNING.swap(true, Ordering::AcqRel) {
        return Err(tr!("Perbesar AI masih berjalan", "AI Upscale is still running"));
    }
    AI_CANCEL.store(false, Ordering::Release);
    let t0 = Instant::now();
    let r = tauri::async_runtime::spawn_blocking(move || -> Result<AiResult, String> {
        let _ = app.emit("ai-progress", AiProgress { done: 0, total: 0 });
        let (up, rep) = ai_run(&src.img, scale, denoise, &device, &app, |done, total| {
            let _ = app.emit("ai-progress", AiProgress { done, total });
            !AI_CANCEL.load(Ordering::Acquire)
        })
        .map_err(|e| if AI_CANCEL.load(Ordering::Acquire) { "dibatalkan".to_string() } else { eng(format!("{e:#}")) })?;
        if AI_CANCEL.load(Ordering::Acquire) {
            return Err("dibatalkan".into());
        }
        let dir = out.parent().unwrap_or(&cache);
        std::fs::create_dir_all(dir)
            .map_err(|e| e.to_string())
            .and_then(|_| io::save_rgba8(&up, &out).map_err(|e| format!("{e:#}")))
            .map_err(|e| tr!("Gagal menyimpan hasil AI: {}", "Cannot save the AI result: {}", e))?;
        prune_ai_cache(&cache, &[&out, std::path::Path::new(&path)]);
        Ok(AiResult { path: out.to_string_lossy().into_owned(), w: up.w, h: up.h, ms: t0.elapsed().as_millis(), device: ai_where(&rep), cached: false })
    })
    .await;
    AI_RUNNING.store(false, Ordering::Release);
    r.map_err(|_| tr!("Perbesar AI gagal (kesalahan internal)", "AI Upscale failed (internal error)"))?
}

/// an image from the AI cache becomes a real file when its project is saved: copied next
/// to the project file (`{name}_ai4x.png`; the same picture there already is reused,
/// another file of that name gets `-2`...). Any other image path comes back as it is.
#[tauri::command]
fn keep_ai_image(path: String, project: String, app: tauri::AppHandle) -> Result<String, String> {
    let src = PathBuf::from(&path);
    let cache = ai_cache_dir(&app)?;
    let (Ok(full), Ok(cache)) = (std::fs::canonicalize(&src), std::fs::canonicalize(&cache)) else { return Ok(path) };
    if !full.starts_with(&cache) {
        return Ok(path);
    }
    let dir = PathBuf::from(&project).parent().map(|d| d.to_path_buf()).ok_or_else(|| tr!("Folder proyek tidak valid", "Invalid project folder"))?;
    let stem = full.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "gambar_ai".into());
    let same = |p: &std::path::Path| -> bool {
        match (std::fs::metadata(p), std::fs::metadata(&full)) {
            (Ok(a), Ok(b)) if a.len() == b.len() => std::fs::read(p).ok() == std::fs::read(&full).ok(),
            _ => false,
        }
    };
    let mut out = dir.join(format!("{stem}.png"));
    let mut k = 2;
    while out.exists() {
        if same(&out) {
            return Ok(out.to_string_lossy().into_owned());
        }
        out = dir.join(format!("{stem}-{k}.png"));
        k += 1;
    }
    let mut part = out.as_os_str().to_owned();
    part.push(".part");
    let part = PathBuf::from(part);
    std::fs::copy(&full, &part)
        .and_then(|_| std::fs::rename(&part, &out))
        .map_err(|e| {
            let _ = std::fs::remove_file(&part);
            tr!("Gagal menyalin hasil AI ke folder proyek: {}", "Cannot copy the AI result to the project folder: {}", e)
        })?;
    Ok(out.to_string_lossy().into_owned())
}

#[tauri::command]
fn ai_cancel() {
    AI_CANCEL.store(true, Ordering::Release);
}


// ---------------------------------------------------------------- sablon (screen printing)
use studiozea_engine::filmout;
use studiozea_engine::sablon;

/// largest print separated at once (all films and the simulated print stay in memory).
/// The separation peaks at about 48 bytes per pixel, so 125 Mpx is about 6 GB: e.g.
/// 40 x 53 cm at 600 dpi (118 Mpx) or 60 x 80 cm at 400 dpi (117 Mpx)
const MAX_SEP_PX: usize = 125_000_000;
/// one separation at a time
static SEP_LOCK: Mutex<()> = Mutex::new(());

/// the last separation: films, simulated print and the design at print size
struct SepJob {
    gen: u32,
    dpi: f64,
    plan: Plan,
    source_overview: Arc<OverviewPx>,
    films: Vec<sablon::Film>,
    preview: io::Rgba8,
    preview_overview: (Vec<u8>, usize, usize),
    lpi: f64,
    angle: f64,
    /// shirt colour (sRGB 0..1), for the print of some films only
    shirt: [f32; 3],
    /// the separation settings (the plain films of a vintage job are made with them)
    sep: sablon::SepSettings,
}

/// "sepv:1011..": the films shown (one digit per film), None for other kinds
fn visible_of(kind: &str, n: usize) -> Option<Vec<bool>> {
    let m = kind.strip_prefix("sepv:")?;
    Some((0..n).map(|i| m.as_bytes().get(i) != Some(&b'0')).collect())
}

/// the simulated print of the visible films, box-averaged f x f, simulated in bands
/// of rows (a whole 600 DPI print at once would need too much memory)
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
        let img = io::Rgba8 { w: xb - xa, h: yb - ya, px: sablon::simulate_visible(&sj.films, vis, sj.shirt, xa, ya, xb, yb), has_alpha: true };
        out[ty0 * tw * 4..ty1 * tw * 4].copy_from_slice(&box_light(&img.px, img.w, img.h, 0, 0, tw, ty1 - ty0, f, sj.shirt));
    }
    out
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

/// separate the open image into sablon films (Design settings `job` + separation `sep`)
#[tauri::command]
async fn sep_process(job: Job, sep: sablon::SepSettings, state: State<'_>) -> Result<SepResult, String> {
    check_job(&job)?;
    sep.check().map_err(eng)?;
    let gen = GEN.fetch_add(1, Ordering::AcqRel) + 1;
    let src = {
        let mut st = state.lock().unwrap();
        // the DTF render is not needed in this mode
        if let Some(j) = st.job.take() {
            j.cancel.store(true, Ordering::Release);
        }
        st.src.clone().ok_or_else(|| tr!("Belum ada gambar", "No image yet"))?
    };
    let t0 = Instant::now();
    let src2 = src.clone();
    let r = tauri::async_runtime::spawn_blocking(move || -> Result<Option<(SepBuilt, Arc<Prepared>)>, String> {
        let Some((prep, source_overview)) = prepared_for(&src2, &job, gen) else { return Ok(None) };
        Ok(sep_build(&prep, source_overview, &job, &sep, gen)?.map(|b| (b, prep)))
    })
    .await
    .map_err(|e| e.to_string())??;
    let Some((built, prep)) = r else {
        return Err(tr!("Dibatalkan (pengaturan berubah)", "Cancelled (settings changed)"));
    };
    let words = src.text.get().and_then(|t| t.as_ref()).map(|t| t.words);
    {
        let st = state.lock().unwrap();
        if !st.src.as_ref().is_some_and(|x| Arc::ptr_eq(x, &src)) {
            return Err(tr!("Gambar sudah diganti", "The image was replaced"));
        }
    }
    sep_keep(built, &prep, t0, words, &state)
}

/// a separation done: the job, film infos, inks, base_after, delta E, flat colours
type SepBuilt = (SepJob, Vec<FilmInfo>, Vec<sablon::Ink>, usize, f32, Vec<[u8; 3]>);

/// the simulated print's dots mixed as light over the shirt (as it looks from a
/// distance), at most OVERVIEW_MAX px
fn preview_overview_of(preview: &io::Rgba8, shirt: [f32; 3]) -> (Vec<u8>, usize, usize) {
    let (w, h) = (preview.w, preview.h);
    let f = w.max(h).div_ceil(OVERVIEW_MAX).max(1);
    let (ow, oh) = (w.div_ceil(f), h.div_ceil(f));
    (box_light(&preview.px, w, h, 0, 0, ow, oh, f, shirt), ow, oh)
}

/// separate a prepared design at print size (`job.width_cm`); None when a newer request
/// (`gen`) is waiting
fn sep_build(prep: &Arc<Prepared>, source_overview: Arc<OverviewPx>, job: &Job, sep: &sablon::SepSettings, gen: u32) -> Result<Option<SepBuilt>, String> {
    let (w, h) = studiozea_engine::print_size(prep, job);
    let dpi = job.settings.dpi;
    if w * h > MAX_SEP_PX {
        return Err(tr!(
            "Ukuran cetak terlalu besar untuk separasi: {:.0}×{:.0} cm. Kecilkan lebar atau DPI.",
            "Print too large to separate: {:.0}×{:.0} cm. Lower the width or DPI.",
            w as f64 / dpi * 2.54,
            h as f64 / dpi * 2.54
        ));
    }
    let _one = SEP_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    if GEN.load(Ordering::Acquire) != gen {
        return Ok(None);
    }
    let plan = Plan::from_arc(prep.clone(), w, h, job.settings.clone());
    let (rgb, alpha) = plan.prepared(0, 0, w, h);
    let full = Prepared { w, h, pre_w: prep.pre_w, src_box: prep.src_box, rgb, alpha, bg: prep.bg, bg_used: prep.bg_used, solid: plan.solid(0, 0, w, h), spot_edit: plan.spot_edit(0, 0, w, h) };
    let r = sablon::separate(&full, &plan.settings, sep);
    drop(full);
    let preview = io::Rgba8 { w, h, px: r.preview, has_alpha: true };
    let shirt = sablon::shirt_rgb(&job.settings.shirt);
    let preview_overview = preview_overview_of(&preview, shirt);
    let infos = r
        .films
        .iter()
        .map(|fm| FilmInfo { role: fm.role, rgb: fm.ink.rgb, opacity: fm.ink.opacity, coverage: fm.bits.coverage(), src: fm.src, angle: fm.angle, inverted: fm.inverted })
        .collect();
    let sj = SepJob { gen, dpi, plan, source_overview, films: r.films, preview, preview_overview, lpi: sep.lpi, angle: sep.angle, shirt, sep: sep.clone() };
    Ok(Some((sj, infos, r.inks, r.base_after, r.delta_e, r.flat_colors)))
}

/// the plain ("biasa") films of a vintage separation: the same design, size, inks and
/// separation settings without the texture layers
fn sep_plain(sj: &SepJob) -> SepJob {
    let plan = sj.plan.with_settings(distress::plain(&sj.plan.settings));
    let (w, h) = (plan.w, plan.h);
    let _one = SEP_LOCK.lock().unwrap_or_else(|e| e.into_inner());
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

/// make a separation the current one (tiles, export) unless a newer one is there
fn sep_keep(built: SepBuilt, prep: &Prepared, t0: Instant, text_words: Option<usize>, state: &State<'_>) -> Result<SepResult, String> {
    let (sj, films, inks, base_after, delta_e, flat_colors) = built;
    let (gen, w, h, dpi) = (sj.gen, sj.plan.w, sj.plan.h, sj.dpi);
    {
        let mut st = state.lock().unwrap();
        if st.sep.as_ref().is_some_and(|j| j.gen > gen) {
            return Err(tr!("Dibatalkan (pengaturan berubah)", "Cancelled (settings changed)"));
        }
        st.sep = Some(Arc::new(sj));
    }
    let width_cm = w as f64 / dpi * 2.54;
    Ok(SepResult {
        gen,
        w,
        h,
        width_cm,
        height_cm: h as f64 / dpi * 2.54,
        dpi,
        films,
        inks,
        base_after,
        delta_e,
        flat_colors,
        ms: t0.elapsed().as_millis(),
        bg: prep.bg.map(|b| b.map(|v| (v * 255.0).round() as u8)),
        bg_used: prep.bg_used,
        src_box: prep.src_box,
        effective_dpi: Some(prep.w as f64 / (width_cm / 2.54)),
        text_words,
    })
}

/// sablon batch: separate the image file `path` with the same settings (any-image job:
/// no crop / eraser / rotation, automatic background, text found anew), at the print
/// width or as large as fits `fit_cm`. It becomes the current separation, so sep_export
/// (with this `gen`) writes it; the open image stays as it is
#[tauri::command]
async fn sep_batch_one(path: String, job: Job, sep: sablon::SepSettings, fit_cm: Option<[f64; 2]>, state: State<'_>) -> Result<SepResult, String> {
    let job = any_image_job(job)?;
    sep.check().map_err(eng)?;
    match fit_cm {
        Some([bw, bh]) if !(bw.is_finite() && bh.is_finite() && (0.5..=300.0).contains(&bw) && (0.5..=300.0).contains(&bh)) => {
            return Err(tr!("Kotak harus antara 0,5 dan 300 cm", "Box must be 0.5–300 cm"))
        }
        None if job.width_cm.is_none() => return Err(tr!("Isi lebar cetak dulu", "Enter a print width first")),
        _ => {}
    }
    let gen = GEN.fetch_add(1, Ordering::AcqRel) + 1;
    if let Some(j) = state.lock().unwrap().job.take() {
        j.cancel.store(true, Ordering::Release);
    }
    let t0 = Instant::now();
    let r = tauri::async_runtime::spawn_blocking(move || sep_from_file(&path, job, &sep, fit_cm, gen))
        .await
        .map_err(|e| e.to_string())??;
    let Some((built, prep, words)) = r else {
        return Err(tr!("Dibatalkan (pengaturan berubah)", "Cancelled (settings changed)"));
    };
    sep_keep(built, &prep, t0, words, &state)
}

/// a separation made from a file: the separation, the prepared design, the words found
/// ("Lindungi teks")
type SepFromFile = (SepBuilt, Arc<Prepared>, Option<usize>);

/// sep_batch_one without the app: open, prepare and separate one image file
fn sep_from_file(path: &str, mut job: Job, sep: &sablon::SepSettings, fit_cm: Option<[f64; 2]>, gen: u32) -> Result<Option<SepFromFile>, String> {
    let img = io::load_rgba8(std::path::Path::new(&path)).map_err(|e| tr!("file rusak atau bukan gambar ({e:#})", "damaged file or not an image ({e:#})"))?;
    if img.w * img.h > MAX_SOURCE_PX {
        return Err(tr!("gambar terlalu besar ({:.0} Mpx, maksimal {})", "image too large ({:.0} MP, max. {})", (img.w * img.h) as f64 / 1e6, MAX_SOURCE_PX / 1_000_000));
    }
    let text = if job.settings.protect_text { studiozea_engine::text::detect(&img).ok() } else { None };
    let words = text.as_ref().map(|t| t.words);
    let prep = {
        let _one = PREP_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let src = img.to_loaded();
        drop(img);
        studiozea_engine::prepare_source_text(&src, &job, text.as_ref())
    };
    job.width_cm = Some(match (fit_cm, job.width_cm) {
        (Some([bw, bh]), _) => bw.min(bh * prep.w as f64 / prep.h as f64),
        (None, cm) => cm.unwrap_or(0.0),
    });
    let source_overview = Arc::new(tone_overview(&prep.rgb, &prep.alpha, prep.w, prep.h, OVERVIEW_MAX));
    let prep = Arc::new(prep);
    Ok(sep_build(&prep, source_overview, &job, sep, gen)?.map(|b| (b, prep, words)))
}

/// a small preview of an image file (the batch list): longest side at most 256 px
#[tauri::command]
async fn file_thumb(path: String) -> Result<tauri::ipc::Response, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let img = io::load_rgba8(std::path::Path::new(&path)).map_err(|e| tr!("file rusak atau bukan gambar ({e:#})", "damaged file or not an image ({e:#})"))?;
        let f = img.w.max(img.h).div_ceil(256).max(1);
        let (tw, th) = (img.w.div_ceil(f), img.h.div_ceil(f));
        Ok(raw(tw, th, 0, true, &box_rgba8(&img, 0, 0, tw, th, f)))
    })
    .await
    .map_err(|e| e.to_string())?
}

fn sep_job(state: &State<'_>) -> Result<Arc<SepJob>, String> {
    state.lock().unwrap().sep.clone().ok_or_else(|| tr!("Belum diproses", "Not processed yet"))
}

/// film `i` of a separation as an RGBA "film positive": black where the ink prints,
/// white elsewhere, box-averaged f x f
fn box_film(bits: &sablon::Bits, x0: usize, y0: usize, tw: usize, th: usize, f: usize) -> Vec<u8> {
    let mut out = vec![255u8; tw * th * 4];
    out.par_chunks_mut(tw * 4).enumerate().for_each(|(ty, row)| {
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
    });
    out
}

/// overview of a separation: kind = sep (simulated print) | source | film0, film1, ...
#[tauri::command]
fn sep_overview(kind: String, state: State<'_>) -> Result<tauri::ipc::Response, String> {
    let Some(sj) = state.lock().unwrap().sep.clone() else { return Ok(empty()) };
    match kind.as_str() {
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
            let (w, h) = (sj.plan.w, sj.plan.h);
            let f = w.max(h).div_ceil(OVERVIEW_MAX).max(1);
            let (ow, oh) = (w.div_ceil(f), h.div_ceil(f));
            Ok(raw(ow, oh, sj.gen, true, &visible_box(&sj, &vis, 0, 0, ow, oh, f)))
        }
        k => {
            let i: usize = k.strip_prefix("film").and_then(|v| v.parse().ok()).ok_or("kind")?;
            let film = sj.films.get(i).ok_or("film")?;
            let (w, h) = (sj.plan.w, sj.plan.h);
            let f = w.max(h).div_ceil(OVERVIEW_MAX).max(1);
            let (ow, oh) = (w.div_ceil(f), h.div_ceil(f));
            Ok(raw(ow, oh, sj.gen, true, &box_film(&film.bits, 0, 0, ow, oh, f)))
        }
    }
}

/// tile of a separation (see `tile`): sep | source | filmN
#[tauri::command]
async fn sep_tile(kind: String, level: u32, tx: usize, ty: usize, state: State<'_>) -> Result<tauri::ipc::Response, String> {
    let level = level.min(8);
    let f = 1usize << level;
    let sj = sep_job(&state)?;
    let (pw, ph) = (sj.plan.w, sj.plan.h);
    let (x0, y0) = (tx * TILE * f, ty * TILE * f);
    if x0 >= pw || y0 >= ph {
        return Ok(empty());
    }
    let tw = (pw - x0).div_ceil(f).min(TILE);
    let th = (ph - y0).div_ceil(f).min(TILE);
    let (x1, y1) = ((x0 + tw * f).min(pw), (y0 + th * f).min(ph));
    tauri::async_runtime::spawn_blocking(move || match kind.as_str() {
        "sep" => raw(tw, th, sj.gen, true, &box_light(&sj.preview.px, sj.preview.w, sj.preview.h, x0, y0, tw, th, f, sj.shirt)),
        "source" => {
            let _one = (level > 0).then(|| SOURCE_TILE_LOCK.lock().unwrap_or_else(|e| e.into_inner()));
            let (c, a) = sj.plan.prepared(x0, y0, x1, y1);
            raw(tw, th, sj.gen, true, &box_tone(&c, &a, x1 - x0, y1 - y0, 0, 0, tw, th, f))
        }
        k if k.starts_with("sepv:") => {
            let vis = visible_of(k, sj.films.len()).unwrap_or_default();
            raw(tw, th, sj.gen, true, &visible_box(&sj, &vis, x0, y0, tw, th, f))
        }
        k => match k.strip_prefix("film").and_then(|v| v.parse::<usize>().ok()).and_then(|i| sj.films.get(i)) {
            Some(film) => raw(tw, th, sj.gen, true, &box_film(&film.bits, x0, y0, tw, th, f)),
            None => empty(),
        },
    })
    .await
    .map_err(|e| e.to_string())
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
    /// separate files: the simulated print, one PNG per film, the info page (PDF + text)
    #[default]
    Png,
    /// the same files in one ZIP
    Zip,
    /// one PDF: the info page, then one page per film at its real size
    Pdf,
    /// one PSD with a spot channel per film, and the info page (PDF)
    Psd,
}

impl FilmFormat {
    fn ext(self) -> &'static str {
        match self {
            FilmFormat::Png => "png",
            FilmFormat::Zip => "zip",
            FilmFormat::Pdf => "pdf",
            FilmFormat::Psd => "psd",
        }
    }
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

/// write the separation: the films with registration marks in a `margin_mm` border, the
/// simulated print and an info page (inks, sizes, print order, notes), as separate PNG
/// files, one ZIP, one PDF or one PSD (`out.format`) at `path` (its extension follows the
/// format). `names` = the ink names in the user's language, film order. With
/// `plain_path` and a separation with texture layers (vintage), the films without them
/// are made and written there too. With `mock` the simulated prints are kept for
/// mockups (`mock_print`), vintage first. Returns the files written.
#[tauri::command]
#[allow(clippy::too_many_arguments)]
async fn sep_export(
    path: String,
    names: Vec<String>,
    margin_mm: f64,
    gen: Option<u32>,
    unique: Option<bool>,
    out: Option<FilmOut>,
    plain_path: Option<String>,
    mock: Option<bool>,
    state: State<'_>,
) -> Result<SepExported, String> {
    let sj = sep_job(&state)?;
    if gen.is_some_and(|g| g != sj.gen) {
        return Err(tr!("Separasi sudah diganti, ulangi", "The separation was replaced, try again"));
    }
    if !(margin_mm.is_finite() && (0.0..=50.0).contains(&margin_mm)) {
        return Err(tr!("Margin film harus 0 sampai 50 mm", "Film margin must be 0–50 mm"));
    }
    let plain_path = plain_path.filter(|_| distress::any_active(&sj.plan.settings));
    if plain_path.as_ref().is_some_and(|p| p == &path) {
        return Err(tr!("Nama file biasa dan vintage harus berbeda", "The plain and vintage files need different names"));
    }
    let out = out.unwrap_or_default();
    let unique = unique == Some(true);
    let mock = mock == Some(true);
    tauri::async_runtime::spawn_blocking(move || {
        let mut files = write_sep(&sj, path, &names, margin_mm, unique, &out)?;
        let mut mocks = Vec::new();
        if mock {
            let (px, w, h) = sj.preview_overview.clone();
            mocks.push(stash_mock(w, h, px, None));
        }
        if let Some(pp) = plain_path {
            let plain = sep_plain(&sj);
            let plain_names = plain_names(&plain.films, &sj.films, &names);
            files.extend(write_sep(&plain, pp, &plain_names, margin_mm, unique, &out)?);
            if mock {
                let (px, w, h) = preview_overview_of(&plain.preview, plain.shirt);
                mocks.push(stash_mock(w, h, px, None));
            }
        }
        Ok(SepExported { files, mock: mocks })
    })
    .await
    .map_err(|e| e.to_string())?
}

#[derive(Serialize)]
struct SepExported {
    files: Vec<String>,
    /// the simulated prints kept for mockups (`mock_print`): vintage, then plain
    mock: Vec<u32>,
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
        footer: format!("StudioZea {} · {file}", env!("CARGO_PKG_VERSION")),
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

/// sep_export without the app: write separation `sj` (see there)
fn write_sep(sj: &SepJob, path: String, names: &[String], margin_mm: f64, unique: bool, out: &FilmOut) -> Result<Vec<String>, String> {
    out.marks.validate().map_err(|_| tr!("Ukuran tanda register 3–30 mm, garis 0,05–2 mm (paling tebal ¼ ukuran)", "Registration marks 3–30 mm, line 0.05–2 mm (at most ¼ of the size)"))?;
    let need = out.marks.min_margin_mm();
    if margin_mm + 1e-9 < need {
        return Err(tr!(
            format!("Tepi film {} mm terlalu kecil untuk tanda register ini: minimal {} mm (atau kecilkan tandanya)", fmt_num(margin_mm, 1), fmt_num(need.ceil(), 0)),
            format!("A {} mm film border is too small for these registration marks: at least {} mm (or make the marks smaller)", fmt_num(margin_mm, 1), fmt_num(need.ceil(), 0))
        ));
    }
    let fmt = out.format;
    let ext = fmt.ext();
    // the chosen name without a known extension, then the format's
    let base = {
        let l = path.to_lowercase();
        match [".png", ".zip", ".pdf", ".psd"].iter().find(|e| l.ends_with(*e)) {
            Some(e) => path[..path.len() - e.len()].to_string(),
            None => path,
        }
    };
    let main = PathBuf::from(format!("{base}.{ext}"));
    // batch: never overwrite (name-2.png, name-3.png ...)
    let main = match (unique, main.parent(), main.file_stem()) {
        (true, Some(dir), Some(stem)) => free_path_ext(dir, &stem.to_string_lossy(), ext),
        _ => main,
    };
    let file_name = main.file_name().map(|f| f.to_string_lossy().into_owned()).unwrap_or_default();
    let stem = main.with_extension("");
    let stem_name = stem.file_name().map(|f| f.to_string_lossy().into_owned()).unwrap_or_default();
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
    let film_file = |i: usize| format!("{stem_name}_{:02}_{}.png", i + 1, safe_name(names.get(i).map_or("film", |s| s.as_str())));
    // the separate files (PNG and ZIP) into `dir`
    let write_files = |dir: &std::path::Path| -> Result<Vec<PathBuf>, String> {
        let mut written = Vec::new();
        let sim = dir.join(format!("{stem_name}.png"));
        io::write_png_rows(w, h, sj.dpi, &sim, |y0, y1| Ok(sj.preview.px[y0 * w * 4..y1 * w * 4].to_vec())).map_err(save_err)?;
        written.push(sim);
        for (i, s) in sheets.iter().enumerate() {
            let p = dir.join(film_file(i));
            s.save_png(sj.dpi, &p).map_err(|e| tr!(format!("Gagal menyimpan film: {e}"), format!("Cannot save the film: {e}")))?;
            written.push(p);
        }
        let pdf = dir.join(format!("{stem_name}_info.pdf"));
        filmout::write_pdf(&pdf, &info, Some(preview()), &[], sj.dpi).map_err(save_err)?;
        written.push(pdf);
        let txt = dir.join(format!("{stem_name}_info.txt"));
        std::fs::write(&txt, info_text(&info)).map_err(|e| e.to_string())?;
        written.push(txt);
        Ok(written)
    };
    let dir = main.parent().map(|p| p.to_path_buf()).unwrap_or_default();
    let written: Vec<PathBuf> = match fmt {
        FilmFormat::Png => write_files(&dir)?,
        FilmFormat::Zip => {
            let tmp = std::env::temp_dir().join(format!("studiozea-zip-{}-{}", std::process::id(), GEN.load(Ordering::Relaxed)));
            let _ = std::fs::remove_dir_all(&tmp);
            std::fs::create_dir_all(&tmp).map_err(|e| e.to_string())?;
            let r = write_files(&tmp).and_then(|files| zip_files(&main, &files, out.notes.tz_min).map_err(save_err));
            let _ = std::fs::remove_dir_all(&tmp);
            r?;
            vec![main.clone()]
        }
        FilmFormat::Pdf => {
            filmout::write_pdf(&main, &info, Some(preview()), &sheets, sj.dpi).map_err(save_err)?;
            vec![main.clone()]
        }
        FilmFormat::Psd => {
            let spots: Vec<filmout::SpotChannel> = sj
                .films
                .iter()
                .enumerate()
                .map(|(i, f)| filmout::SpotChannel { name: format!("{} {}", i + 1, names.get(i).cloned().unwrap_or_default()), rgb: f.ink.rgb, solidity: f.ink.opacity })
                .collect();
            filmout::write_psd(&main, &sheets, &spots, preview().bg, sj.dpi).map_err(|e| {
                if e.to_string().contains("30000") {
                    tr!("PSD paling besar 30000 piksel per sisi: pilih PDF atau PNG, atau kecilkan DPI", "PSD is at most 30000 pixels a side: choose PDF or PNG, or lower the DPI")
                } else {
                    save_err(e)
                }
            })?;
            let pdf = dir.join(format!("{stem_name}_info.pdf"));
            filmout::write_pdf(&pdf, &info, Some(preview()), &[], sj.dpi).map_err(save_err)?;
            vec![main.clone(), pdf]
        }
    };
    Ok(written.into_iter().map(|p| p.to_string_lossy().into_owned()).collect())
}

/// now as a ZIP file time, `tz_min` minutes east of UTC
fn zip_now(tz_min: i32) -> zip::DateTime {
    let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64) + tz_min.clamp(-900, 900) as i64 * 60;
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

/// `files` into the ZIP `path` (stored: PNG and PDF are compressed already)
fn zip_files(path: &std::path::Path, files: &[PathBuf], tz_min: i32) -> anyhow::Result<()> {
    use std::io::Write as _;
    let mut part = path.as_os_str().to_owned();
    part.push(".part");
    let part = PathBuf::from(part);
    let r = (|| -> anyhow::Result<()> {
        let mut z = zip::ZipWriter::new(std::io::BufWriter::new(std::fs::File::create(&part)?));
        let opt = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored).large_file(true).last_modified_time(zip_now(tz_min));
        for f in files {
            let name = f.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            z.start_file(name, opt)?;
            std::io::copy(&mut std::fs::File::open(f)?, &mut z)?;
        }
        z.finish()?.flush()?;
        std::fs::rename(&part, path)?;
        Ok(())
    })();
    if r.is_err() {
        let _ = std::fs::remove_file(&part);
    }
    r
}

fn fmt_cm(v: f64) -> String {
    let s = format!("{v:.1}");
    if en() {
        s
    } else {
        s.replace('.', ",")
    }
}

// ---------------------------------------------------------------- gang sheet
use studiozea_engine::gang;

static GANG_RUNNING: AtomicBool = AtomicBool::new(false);
static GANG_CANCEL: AtomicBool = AtomicBool::new(false);
/// thumbnails of added designs (path -> w, h, rgba)
type Thumbs = std::collections::HashMap<String, (usize, usize, Vec<u8>)>;

fn gang_thumbs() -> &'static Mutex<Thumbs> {
    static C: std::sync::OnceLock<Mutex<Thumbs>> = std::sync::OnceLock::new();
    C.get_or_init(|| Mutex::new(std::collections::HashMap::new()))
}
const GANG_THUMB: usize = 384;
/// all designs of one gang sheet together in memory (8-bit RGBA)
const GANG_MAX_BYTES: usize = 3 << 30;

#[derive(Serialize)]
struct GangInfo {
    path: String,
    name: String,
    w: usize,
    h: usize,
    dpi: Option<f64>,
    /// the raw image this print file was made from (None = added as it is)
    from: Option<String>,
}

/// add a design to the gang sheet and remember its thumbnail. A print file (transparent
/// PNG, alpha only 0 / 255) is used as it is; any other image is first made print-ready
/// with the Design tab settings (`job`; its print width) into the app cache, like one
/// image of a batch export
#[tauri::command]
async fn gang_add(path: String, job: Option<Job>, app: tauri::AppHandle) -> Result<GangInfo, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let src = PathBuf::from(&path);
        let name = src.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        let (pb, d, from) = match gang::load_design(&src) {
            Ok(d) => (src, d, None),
            Err(e) => {
                // only now the Design tab settings matter (a missing texture must not stop
                // print files from being added)
                let Some(job) = job else { return Err(eng(format!("{e:#}"))) };
                if job.width_cm.is_none() {
                    return Err(tr!("gambar mentah: isi dulu lebar cetak di tab Desain (Ukuran)", "raw image: enter a print width in the Design tab (Size) first"));
                }
                let job = &any_image_job(job)?;
                let dir = app.path().app_cache_dir().map_err(|e| e.to_string())?.join("gang");
                std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
                let none = AtomicBool::new(false);
                let out = batch_one(&src, &dir, job, None, 0.0, &format!("_{:.0}dpi", job.settings.dpi), false, false, None, &app, &none, |_, _| {})?.files.swap_remove(0);
                let d = gang::load_design(&out).map_err(|e| eng(format!("{e:#}")))?;
                (out, d, Some(path.clone()))
            }
        };
        let dpi = gang::png_dpi(&pb);
        let f = d.w.max(d.h).div_ceil(GANG_THUMB).max(1);
        let img = io::Rgba8 { w: d.w, h: d.h, px: d.px, has_alpha: true };
        let (tw, th) = (d.w.div_ceil(f), d.h.div_ceil(f));
        let thumb = box_rgba8(&img, 0, 0, tw, th, f);
        let path = pb.to_string_lossy().into_owned();
        gang_thumbs().lock().unwrap().insert(path.clone(), (tw, th, thumb));
        Ok(GangInfo { name, path, w: img.w, h: img.h, dpi, from })
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
fn gang_thumb(path: String) -> Result<tauri::ipc::Response, String> {
    let c = gang_thumbs().lock().unwrap();
    let (w, h, px) = c.get(&path).ok_or_else(|| tr!("belum ditambahkan", "not added yet"))?;
    Ok(raw(*w, *h, 0, true, px))
}

/// drop the thumbnail of a design removed from the gang sheet
#[tauri::command]
fn gang_forget(path: String) {
    gang_thumbs().lock().unwrap_or_else(|e| e.into_inner()).remove(&path);
}

#[tauri::command]
fn gang_layout(pieces: Vec<gang::Piece>, opts: gang::Opts, pins: Option<Vec<gang::Pin>>) -> Result<Vec<gang::Sheet>, String> {
    gang::pack_with(&pieces, &opts, &pins.unwrap_or_default()).map_err(eng)
}

#[derive(Clone, Serialize, serde::Deserialize)]
struct GangItem {
    path: String,
    count: usize,
}

#[derive(Clone, Serialize)]
struct GangProgress {
    sheet: usize,
    sheets: usize,
    frac: f64,
}

#[derive(Clone, Serialize)]
struct GangDone {
    paths: Vec<String>,
    error: Option<String>,
    cancelled: bool,
}

/// the chosen file for one sheet; with more sheets `{stem}_1.png`, `{stem}_2.png`… next
/// to it, never replacing an existing file (only the chosen name was confirmed)
fn sheet_path(out: &std::path::Path, i: usize, n: usize) -> PathBuf {
    if n == 1 {
        return out.to_path_buf();
    }
    let stem = out.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "gangsheet".into());
    let dir = out.parent().map(|d| d.to_path_buf()).unwrap_or_default();
    free_path(&dir, &format!("{stem}_{}", i + 1))
}

fn same_file(a: &std::path::Path, b: &std::path::Path) -> bool {
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(x), Ok(y)) => x == y,
        _ => a == b,
    }
}

/// writes the sheets; `paths` = files written so far (also when it fails later)
fn gang_run(items: &[GangItem], opts: &gang::Opts, pins: &[gang::Pin], dpi: f64, out: &std::path::Path, app: &tauri::AppHandle, paths: &mut Vec<String>) -> Result<(), String> {
    let mut designs = Vec::new();
    let mut bytes = 0usize;
    for it in items {
        let pb = PathBuf::from(&it.path);
        let name = pb.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        let d = gang::load_design(&pb).map_err(|e| eng(format!("{name}: {e:#}")))?;
        if let Some(f) = gang::png_dpi(&pb) {
            if (f - dpi).abs() > dpi * 0.005 {
                return Err(tr!("{name}: {f:.0} DPI, lembar {dpi:.0} DPI (export ulang dengan DPI yang sama)", "{name}: {f:.0} DPI, sheet {dpi:.0} DPI (export again at the same DPI)"));
            }
        }
        bytes += d.px.len();
        if bytes > GANG_MAX_BYTES {
            return Err(tr!("desain terlalu banyak/besar untuk satu gang sheet (maksimal 3 GB gambar); bagi jadi beberapa", "too many/large designs for one gang sheet (max. 3 GB of images); split it up"));
        }
        if GANG_CANCEL.load(Ordering::Acquire) {
            return Err("dibatalkan".into());
        }
        designs.push(d);
    }
    let pieces: Vec<gang::Piece> = designs.iter().zip(items).map(|(d, it)| gang::Piece { w: d.w, h: d.h, count: it.count }).collect();
    let sheets = gang::pack_with(&pieces, opts, pins).map_err(eng)?;
    if sheets.iter().any(|sh| sh.h as f64 > 5000.0 / 2.54 * dpi) {
        return Err(tr!("lembar lebih panjang dari 50 m: pakai panjang maksimal", "sheet longer than 50 m: set a max. length"));
    }
    let refs: Vec<&gang::Design> = designs.iter().collect();
    for (i, sh) in sheets.iter().enumerate() {
        let p = sheet_path(out, i, sheets.len());
        if items.iter().any(|it| same_file(&p, std::path::Path::new(&it.path))) {
            return Err(tr!("{} adalah salah satu file desain; pilih nama lain", "{} is one of the design files; choose another name", p.display()));
        }
        let mut last = 0.0;
        gang::save_sheet(sh, &refs, dpi, &p, |rows| {
            let f = rows as f64 / sh.h as f64;
            if f - last >= 0.02 || rows >= sh.h {
                last = f;
                let _ = app.emit("gang-progress", GangProgress { sheet: i, sheets: sheets.len(), frac: f });
            }
            !GANG_CANCEL.load(Ordering::Acquire)
        })
        .map_err(|e| eng(format!("{e:#}")))?;
        paths.push(p.to_string_lossy().into_owned());
    }
    Ok(())
}

/// write the gang sheet(s) in a background thread ("gang-progress", "gang-done")
#[tauri::command]
fn gang_export(items: Vec<GangItem>, opts: gang::Opts, pins: Option<Vec<gang::Pin>>, dpi: f64, path: String, app: tauri::AppHandle) -> Result<(), String> {
    let pins = pins.unwrap_or_default();
    if !(dpi.is_finite() && (100.0..=720.0).contains(&dpi)) {
        return Err(tr!("DPI lembar tidak valid", "Invalid sheet DPI"));
    }
    if items.iter().all(|i| i.count == 0) {
        return Err(tr!("Belum ada desain", "No designs yet"));
    }
    // a 300 cm wide or 50 m long sheet is surely a typo
    if opts.width as f64 > 300.0 / 2.54 * dpi || opts.max_len.is_some_and(|l| l as f64 > 5000.0 / 2.54 * dpi) {
        return Err(tr!("Ukuran lembar tidak masuk akal", "Sheet size makes no sense"));
    }
    if GANG_RUNNING.swap(true, Ordering::AcqRel) {
        return Err(tr!("Gang sheet masih dibuat", "The gang sheet is still being made"));
    }
    GANG_CANCEL.store(false, Ordering::Release);
    std::thread::spawn(move || {
        let out = PathBuf::from(if path.to_lowercase().ends_with(".png") { path } else { format!("{path}.png") });
        let mut paths = Vec::new();
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| gang_run(&items, &opts, &pins, dpi, &out, &app, &mut paths)))
            .unwrap_or_else(|_| Err(tr!("kesalahan internal", "internal error")));
        let cancelled = GANG_CANCEL.load(Ordering::Acquire);
        GANG_RUNNING.store(false, Ordering::Release);
        let done = match r {
            Ok(()) => GangDone { paths, error: None, cancelled: false },
            Err(e) => GangDone { paths, error: (!cancelled).then_some(e), cancelled },
        };
        let _ = app.emit("gang-done", done);
    });
    Ok(())
}

#[tauri::command]
fn gang_cancel() {
    GANG_CANCEL.store(true, Ordering::Release);
}

/// a file in the app cache for "add the current design" (exported there first)
#[tauri::command]
fn gang_temp_path(name: String, app: tauri::AppHandle) -> Result<String, String> {
    let dir = app.path().app_cache_dir().map_err(|e| e.to_string())?.join("gang");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let safe: String = name.chars().filter(|c| c.is_ascii_alphanumeric() || "-_.".contains(*c)).take(60).collect();
    let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0);
    Ok(dir.join(format!("{}_{stamp}.png", if safe.is_empty() { "desain".into() } else { safe })).to_string_lossy().into_owned())
}

/// print calibration sheet (220 x 300 mm) for a black or white shirt
#[tauri::command]
async fn test_sheet(kaos: String, dpi: f64, path: String) -> Result<Exported, String> {
    let shirt = if kaos == "putih" {
        Shirt::Putih
    } else {
        Shirt::Hitam
    };
    let pb = PathBuf::from(&path);
    let pb2 = pb.clone();
    let (w, h, checks) = tauri::async_runtime::spawn_blocking(move || {
        let (w, h, px) = studiozea_engine::testsheet::test_sheet(shirt, dpi);
        io::save_png(&px, w, h, dpi, &pb2).map(|_| (w, h, io::checks(&px, w, h, dpi)))
    })
    .await
    .map_err(|e| e.to_string())?
    .map_err(|e| tr!("Gagal membuat lembar uji: {e}", "Cannot make the test sheet: {e}"))?;
    Ok(Exported {
        bytes: std::fs::metadata(&pb).map(|m| m.len()).unwrap_or(0),
        path,
        w,
        h,
        checks,
        plain: None,
        mock: None,
    })
}

#[derive(Serialize)]
struct TextureInfo {
    /// value for the layer path (lib:<file> or the file path)
    path: String,
    name: String,
    w: u32,
    h: u32,
    /// small grey preview (worn = black) as a PNG data URL
    thumb: String,
    /// in the user's own texture library (can be removed)
    own: bool,
}

fn texture_info(path: String, name: String) -> Option<TextureInfo> {
    let (w, h) = studiozea_engine::distress::texture_size(&path).ok()?;
    let (tw, th, px) = studiozea_engine::distress::thumbnail(&path, 160)?;
    let png = io::encode_png(&px, tw, th, 72.0).ok()?;
    use base64::Engine as _;
    Some(TextureInfo {
        thumb: format!("data:image/png;base64,{}", base64::engine::general_purpose::STANDARD.encode(png)),
        path,
        name,
        w,
        h,
        own: false,
    })
}

// ---------------------------------------------------------------- own texture library
const TEX_EXT: [&str; 7] = ["png", "jpg", "jpeg", "tif", "tiff", "webp", "bmp"];
/// largest texture file accepted for the library
const TEX_MAX_BYTES: u64 = 300 << 20;

/// the user's texture library: <app data>/tekstur (files are copied there, so the
/// originals can be moved or deleted)
fn own_tex_dir(app: &tauri::AppHandle) -> Result<PathBuf, String> {
    let d = app.path().app_data_dir().map_err(|e| e.to_string())?.join("tekstur");
    std::fs::create_dir_all(&d).map_err(|e| tr!("Folder tekstur tidak bisa dibuat: {e}", "Cannot create the texture folder: {e}"))?;
    Ok(d)
}

fn is_texture_file(p: &std::path::Path) -> bool {
    p.is_file() && p.extension().is_some_and(|e| TEX_EXT.contains(&e.to_string_lossy().to_lowercase().as_str()))
}

/// thumbnail of an own texture, cached next to it in .thumbs (keyed by size + mtime)
fn own_texture_info(p: &std::path::Path) -> Option<TextureInfo> {
    let meta = std::fs::metadata(p).ok()?;
    let stamp = format!(
        "{}-{}",
        meta.len(),
        meta.modified().ok().and_then(|m| m.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_secs()).unwrap_or(0)
    );
    let file = p.file_name()?.to_string_lossy().into_owned();
    let cache = p.parent()?.join(".thumbs").join(format!("{file}.json"));
    let path = p.to_string_lossy().into_owned();
    let name = studiozea_engine::library::title(&file);
    if let Ok(text) = std::fs::read_to_string(&cache) {
        if let Ok(v) = serde_json::from_str::<serde_json::Value>(&text) {
            if v["stamp"] == stamp.as_str() {
                return Some(TextureInfo {
                    path,
                    name,
                    w: v["w"].as_u64()? as u32,
                    h: v["h"].as_u64()? as u32,
                    thumb: v["thumb"].as_str()?.to_string(),
                    own: true,
                });
            }
        }
    }
    let mut info = texture_info(path, name)?;
    info.own = true;
    let _ = std::fs::create_dir_all(cache.parent()?);
    let _ = std::fs::write(&cache, serde_json::json!({ "stamp": stamp, "w": info.w, "h": info.h, "thumb": info.thumb }).to_string());
    Some(info)
}

fn own_textures(app: &tauri::AppHandle) -> Vec<TextureInfo> {
    let Ok(dir) = own_tex_dir(app) else { return Vec::new() };
    let mut files: Vec<PathBuf> = std::fs::read_dir(&dir)
        .map(|rd| rd.filter_map(|e| e.ok().map(|e| e.path())).filter(|p| is_texture_file(p)).collect())
        .unwrap_or_default();
    files.sort_by_key(|p| p.file_name().map(|s| s.to_string_lossy().to_lowercase()));
    files.par_iter().filter_map(|p| own_texture_info(p)).collect()
}

#[derive(Serialize)]
struct AddedTextures {
    added: Vec<TextureInfo>,
    failed: Vec<String>,
}

/// copy texture files into the own library (several at once); the same file (name and
/// size) is not copied twice
#[tauri::command]
async fn add_textures(paths: Vec<String>, app: tauri::AppHandle) -> Result<AddedTextures, String> {
    let dir = own_tex_dir(&app)?;
    tauri::async_runtime::spawn_blocking(move || {
        let mut added = Vec::new();
        let mut failed = Vec::new();
        for p in paths {
            let src = PathBuf::from(&p);
            let file = src.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
            let res = (|| -> Result<TextureInfo, String> {
                if !is_texture_file(&src) {
                    return Err(tr!("bukan file gambar (PNG/JPG/TIFF/WebP/BMP)", "not an image file (PNG/JPG/TIFF/WebP/BMP)"));
                }
                let len = std::fs::metadata(&src).map_err(|e| e.to_string())?.len();
                if len > TEX_MAX_BYTES {
                    return Err(tr!("terlalu besar ({} MB, maksimal {} MB)", "too large ({} MB, max. {} MB)", len >> 20, TEX_MAX_BYTES >> 20));
                }
                studiozea_engine::distress::texture_size(&src.to_string_lossy())?;
                let (stem, ext) = match file.rsplit_once('.') {
                    Some((s, e)) => (s.to_string(), e.to_lowercase()),
                    None => (file.clone(), "png".into()),
                };
                // same name and size already in the library: use it
                let mut dst = dir.join(format!("{stem}.{ext}"));
                let mut k = 2;
                while dst.exists() {
                    if std::fs::metadata(&dst).map(|m| m.len()).ok() == Some(len) {
                        return own_texture_info(&dst).ok_or_else(|| tr!("tidak bisa dibaca", "cannot be read"));
                    }
                    dst = dir.join(format!("{stem}-{k}.{ext}"));
                    k += 1;
                }
                std::fs::copy(&src, &dst).map_err(|e| tr!("tidak bisa disalin: {e}", "cannot be copied: {e}"))?;
                own_texture_info(&dst).ok_or_else(|| {
                    let _ = std::fs::remove_file(&dst);
                    "tidak bisa dibaca".to_string()
                })
            })();
            match res {
                Ok(i) => added.push(i),
                Err(e) => failed.push(format!("{file}: {e}")),
            }
        }
        AddedTextures { added, failed }
    })
    .await
    .map_err(|e| e.to_string())
}

/// remove a texture from the own library (only files inside it)
#[tauri::command]
fn remove_texture(path: String, app: tauri::AppHandle) -> Result<(), String> {
    let dir = std::fs::canonicalize(own_tex_dir(&app)?).map_err(|e| e.to_string())?;
    let p = std::fs::canonicalize(&path).map_err(|_| tr!("Tekstur tidak ditemukan", "Texture not found"))?;
    if p.parent() != Some(dir.as_path()) || !is_texture_file(&p) {
        return Err(tr!("Hanya tekstur di pustaka sendiri yang bisa dihapus", "Only textures in your own library can be removed"));
    }
    std::fs::remove_file(&p).map_err(|e| tr!("Tidak bisa dihapus: {e}", "Cannot remove: {e}"))?;
    if let Some(f) = p.file_name() {
        let _ = std::fs::remove_file(dir.join(".thumbs").join(format!("{}.json", f.to_string_lossy())));
    }
    Ok(())
}

/// built-in vintage textures (repository folder textures/), then the own library
#[tauri::command]
async fn textures(app: tauri::AppHandle) -> Result<Vec<TextureInfo>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        // decoding large textures for the thumbnails: in parallel, order kept
        let mut all: Vec<TextureInfo> = studiozea_engine::library::names()
            .into_par_iter()
            .filter_map(|n| {
                texture_info(
                    format!("{}{n}", studiozea_engine::distress::LIB_PREFIX),
                    studiozea_engine::library::title(n),
                )
            })
            .collect();
        all.extend(own_textures(&app));
        all
    })
    .await
    .map_err(|e| e.to_string())
}

/// preview + size of a texture file the user picked
#[tauri::command]
async fn texture_file(path: String) -> Result<TextureInfo, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let name = PathBuf::from(&path)
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        studiozea_engine::distress::texture_size(&path).map_err(|e| tr!("Tekstur tidak bisa dibuka: {}", "Cannot open the texture: {}", eng(e)))?;
        texture_info(path, name).ok_or_else(|| tr!("Tekstur tidak bisa dibaca", "Cannot read the texture"))
    })
    .await
    .map_err(|e| e.to_string())?
}

#[derive(Serialize, Clone)]
struct Swatch {
    shape: &'static str,
    /// PNG data URL: white ink (transparent elsewhere), 10-90 % tone ramp, ~6 cells wide
    thumb: String,
}

#[derive(Serialize)]
struct GrainSwatch {
    grain: &'static str,
    /// PNG data URL: white ink with the worn specks transparent, 20 x 20 mm of the print
    thumb: String,
}

/// previews of the vintage grain sizes at `strength` (the share worn, 0..1), made by
/// the engine
#[tauri::command]
async fn grain_swatches(strength: Option<f64>) -> Result<Vec<GrainSwatch>, String> {
    let k = strength.filter(|v| v.is_finite()).unwrap_or(0.2).clamp(0.0, 1.0);
    tauri::async_runtime::spawn_blocking(move || grain_swatch_list(k)).await.map_err(|e| e.to_string())?
}

fn grain_swatch_list(k: f64) -> Result<Vec<GrainSwatch>, String> {
    use base64::Engine as _;
    const PX: usize = 120;
    studiozea_engine::noise::Grain::ALL
        .iter()
        .map(|&g| {
            let mut px = distress::grain_preview(g, k, 20.0, PX);
            // worn = black: transparent, the shirt shows there
            for p in px.chunks_exact_mut(4) {
                if p[0] == 0 {
                    p[3] = 0;
                }
            }
            let png = io::encode_png(&px, PX, PX, 72.0).map_err(|e| e.to_string())?;
            Ok(GrainSwatch { grain: g.name(), thumb: format!("data:image/png;base64,{}", base64::engine::general_purpose::STANDARD.encode(png)) })
        })
        .collect()
}

/// pattern swatches by screen angle (its f64 bits; u64::MAX = the default angles)
type SwatchCache = Vec<(u64, Vec<Swatch>)>;

fn swatch_cache() -> &'static Mutex<SwatchCache> {
    static C: std::sync::OnceLock<Mutex<SwatchCache>> = std::sync::OnceLock::new();
    C.get_or_init(|| Mutex::new(Vec::new()))
}

/// previews of every halftone pattern at the given screen angle (None = automatic),
/// rendered by the real engine; the pattern size is fixed so the shape stays readable
#[tauri::command]
async fn pattern_swatches(angle: Option<f64>) -> Result<Vec<Swatch>, String> {
    let key = angle.filter(|a| a.is_finite()).map_or(u64::MAX, f64::to_bits);
    if let Some((_, v)) = swatch_cache().lock().unwrap().iter().find(|(k, _)| *k == key) {
        return Ok(v.clone());
    }
    let v = tauri::async_runtime::spawn_blocking(move || {
        use studiozea_engine::{render, Settings, Shape};
        let (w, h) = (168usize, 84usize);
        let mut rgb = vec![0f32; w * h * 3];
        for (p, px) in rgb.chunks_exact_mut(3).enumerate() {
            let t = 0.1 + 0.8 * (p % w) as f32 / (w - 1) as f32;
            px.fill(t);
        }
        let alpha = vec![1f32; w * h];
        Shape::ALL
            .par_iter()
            .map(|&shape| {
                let s = Settings {
                    shirt: Shirt::Hitam,
                    dpi: 300.0,
                    lpi: 300.0 / 28.0,
                    shape,
                    angle,
                    ..Settings::default()
                };
                let o = render(&rgb, &alpha, w, h, &s);
                let png = io::encode_png(&o, w, h, 72.0).map_err(|e| e.to_string())?;
                use base64::Engine as _;
                Ok(Swatch {
                    shape: shape.name(),
                    thumb: format!("data:image/png;base64,{}", base64::engine::general_purpose::STANDARD.encode(png)),
                })
            })
            .collect::<Result<Vec<_>, String>>()
    })
    .await
    .map_err(|e| e.to_string())??;
    let mut c = swatch_cache().lock().unwrap();
    if c.len() >= 16 {
        c.remove(0);
    }
    c.push((key, v.clone()));
    Ok(v)
}

// ------------------------------------------------------------------ settings, presets, projects

fn config_file(app: &tauri::AppHandle) -> Result<PathBuf, String> {
    let dir = app.path().app_config_dir().map_err(|e| e.to_string())?;
    std::fs::create_dir_all(&dir).map_err(|e| tr!("Folder pengaturan tidak bisa dibuat: {e}", "Cannot create the settings folder: {e}"))?;
    Ok(dir.join("studiozea.json"))
}

/// write via a temporary file + rename, so a crash never leaves a half-written file
fn write_atomic(path: &std::path::Path, data: impl AsRef<[u8]>) -> Result<(), String> {
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, data).map_err(|e| tr!("Gagal menyimpan: {e}", "Cannot save: {e}"))?;
    std::fs::rename(&tmp, path).map_err(|e| tr!("Gagal menyimpan: {e}", "Cannot save: {e}"))
}

const TEXT_MAX: u64 = 8 << 20;

fn read_small(path: &std::path::Path) -> Result<String, String> {
    let len = std::fs::metadata(path).map_err(|e| tr!("Tidak bisa dibuka: {e}", "Cannot open: {e}"))?.len();
    if len > TEXT_MAX {
        return Err(tr!("File terlalu besar", "File too large"));
    }
    std::fs::read_to_string(path).map_err(|e| tr!("Tidak bisa dibaca: {e}", "Cannot read: {e}"))
}

/// saved settings and own presets (JSON text, None on the first start)
#[tauri::command]
fn load_config(app: tauri::AppHandle) -> Result<Option<String>, String> {
    let p = config_file(&app)?;
    if !p.exists() {
        return Ok(None);
    }
    let text = read_small(&p)?;
    if serde_json::from_str::<serde_json::Value>(&text).is_err() {
        // damaged: keep a copy (own presets may be recovered by hand), start with defaults
        let _ = std::fs::rename(&p, p.with_extension("json.rusak"));
        return Ok(None);
    }
    Ok(Some(text))
}

#[tauri::command]
fn save_config(app: tauri::AppHandle, text: String) -> Result<(), String> {
    if text.len() as u64 > TEXT_MAX {
        return Err(tr!("Pengaturan terlalu besar", "Settings too large"));
    }
    write_atomic(&config_file(&app)?, &text)
}

fn project_path(path: &str) -> Result<PathBuf, String> {
    let p = PathBuf::from(path);
    match p.extension().and_then(|e| e.to_str()) {
        Some(e) if e.eq_ignore_ascii_case("szproj") => Ok(p),
        _ => Err(tr!("File proyek harus berakhiran .szproj", "The project file must end in .szproj")),
    }
}

#[tauri::command]
fn save_project(path: String, text: String) -> Result<(), String> {
    if text.len() as u64 > TEXT_MAX {
        return Err(tr!("Proyek terlalu besar", "Project too large"));
    }
    write_atomic(&project_path(&path)?, &text)
}

/// base64 (standard alphabet, padding and line breaks allowed) -> bytes; None if broken
fn b64_decode(s: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(s.len() / 4 * 3);
    let (mut acc, mut bits, mut end) = (0u32, 0u32, false);
    for c in s.bytes() {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            b'=' => {
                end = true;
                continue;
            }
            b'\n' | b'\r' | b' ' | b'\t' => continue,
            _ => return None,
        };
        if end {
            return None; // data after the padding
        }
        acc = (acc << 6) | v as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
            acc &= (1 << bits) - 1;
        }
    }
    Some(out)
}

const IMAGE_MAX: usize = 200 << 20;

/// a picture made in the app (the mockup studio), sent as base64: PNG or JPG only, and
/// the bytes must be one; returns the path
#[tauri::command]
fn save_image(path: String, b64: String) -> Result<String, String> {
    let p = PathBuf::from(&path);
    let ext = p.extension().and_then(|e| e.to_str()).map(|e| e.to_ascii_lowercase());
    if !matches!(ext.as_deref(), Some("png" | "jpg" | "jpeg")) {
        return Err(tr!("Gambar harus berakhiran .png atau .jpg", "The picture must end in .png or .jpg"));
    }
    if b64.len() / 4 * 3 > IMAGE_MAX {
        return Err(tr!("Gambar terlalu besar", "Picture too large"));
    }
    let bytes = b64_decode(&b64).ok_or_else(|| tr!("Data gambar rusak", "Broken picture data"))?;
    let png = bytes.starts_with(&[0x89, b'P', b'N', b'G']);
    let jpg = bytes.starts_with(&[0xFF, 0xD8, 0xFF]);
    if !(png || jpg) {
        return Err(tr!("Data gambar rusak", "Broken picture data"));
    }
    write_atomic(&p, &bytes)?;
    Ok(path)
}

#[tauri::command]
fn load_project(path: String) -> Result<String, String> {
    read_small(&project_path(&path)?)
}

/// the image of a project: the saved path, else a file of the same name next to the project
#[tauri::command]
fn find_project_image(project: String, image: String) -> Option<String> {
    let p = PathBuf::from(&image);
    if p.is_file() {
        return Some(image);
    }
    let name = p.file_name()?;
    let near = PathBuf::from(&project).parent()?.join(name);
    near.is_file().then(|| near.to_string_lossy().into_owned())
}

#[tauri::command]
fn source_name(state: State<'_>) -> String {
    state
        .lock()
        .unwrap()
        .src
        .as_ref()
        .map(|s| s.name.clone())
        .unwrap_or_default()
}

#[tauri::command]
fn min_dot_info(dpi: f64) -> (usize, u32) {
    (dtf::mindot_px(dpi), dtf::minarea_px(dpi))
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let builder = tauri::Builder::default().plugin(tauri_plugin_dialog::init());
    // update check + install (signed updates from the public studiozea-update releases)
    #[cfg(desktop)]
    let builder = builder
        .plugin(tauri_plugin_updater::Builder::new().build())
        .plugin(tauri_plugin_process::init());
    builder
        .setup(|app| {
            // designs exported for the gang sheet ("Desain sekarang") only live for one run
            if let Ok(d) = app.path().app_cache_dir() {
                let _ = std::fs::remove_dir_all(d.join("gang"));
            }
            Ok(())
        })
        .manage(Mutex::new(AppState::default()))
        .invoke_handler(tauri::generate_handler![
            open_image,
            process,
            sep_process,
            sep_overview,
            sep_tile,
            sep_export,
            overview,
            tile,
            export_png,
            mock_print,
            test_sheet,
            source_name,
            textures,
            texture_file,
            add_textures,
            remove_texture,
            pattern_swatches,
            grain_swatches,
            load_config,
            save_config,
            save_project,
            save_image,
            load_project,
            find_project_image,
            batch_export,
            sep_batch_one,
            file_thumb,
            batch_cancel,
            ai_upscale,
            keep_ai_image,
            ai_cancel,
            ai_device,
            ai_device_retry,
            set_lang,
            gang_add,
            gang_thumb,
            gang_forget,
            gang_layout,
            gang_export,
            gang_cancel,
            gang_temp_path,
            min_dot_info
        ])
        .run(tauri::generate_context!())
        .expect("error while running StudioZea");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_decodes_and_refuses_junk() {
        assert_eq!(b64_decode("aGVsbG8=").unwrap(), b"hello");
        assert_eq!(b64_decode("aGVs\nbG8h").unwrap(), b"hello!");
        assert_eq!(b64_decode("").unwrap(), b"");
        assert_eq!(b64_decode("/+8=").unwrap(), [0xff, 0xef]);
        assert!(b64_decode("aGVsbG8=x").is_none());
        assert!(b64_decode("aGV*bG8=").is_none());
    }

    #[test]
    fn engine_messages_translate_words_not_paths() {
        EN.store(true, Ordering::Relaxed);
        assert_eq!(
            eng("lapisan 1: tekstur C:\\Users\\a\\tekstur\\desain_uji.png: tidak bisa dibaca (os error 2)"),
            "layer 1: texture C:\\Users\\a\\tekstur\\desain_uji.png: cannot be read (os error 2)"
        );
        assert_eq!(eng("desain 2 (900 × 400 px) lebih besar dari lembar"), "design 2 (900 × 400 px) larger than the sheet");
        assert_eq!(eng("/home/Hasil cetak/desain.png: dibatalkan"), "/home/Hasil cetak/desain.png: cancelled");
        assert!(eng("Hasil 9000×9000 px terlalu besar (maks. 40 Mpx). Gambar ini sudah cukup besar; Perbesar AI untuk gambar kecil.").starts_with("Result 9000×9000 px too large (max. 40"));
        assert_eq!(eng("RTX 4070 (Dx12): hasil tes berbeda dari prosesor (maks. 3.0/255)"), "RTX 4070 (Dx12): test result differs from the processor (max. 3.0/255)");
        EN.store(false, Ordering::Relaxed);
        assert_eq!(eng("desain 2"), "desain 2");
        EN.store(true, Ordering::Relaxed);
    }

    #[test]
    fn ai_cache_key_follows_file_scale_and_smoothing() {
        let dir = std::env::temp_dir().join(format!("sz_aicache_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let src = dir.join("logo kecil.png");
        let img = io::Rgba8 { w: 3, h: 2, px: vec![200; 24], has_alpha: true };
        io::save_rgba8(&img, &src).unwrap();
        assert_eq!(png_size(&src), Some((3, 2)));
        let cache = dir.join("cache");
        let a = ai_cache_path(&cache, &src, upscale::Scale::X4, 0.5).unwrap();
        assert_eq!(a, ai_cache_path(&cache, &src, upscale::Scale::X4, 0.5).unwrap());
        assert_eq!(a.file_name().unwrap(), "logo kecil_ai4x.png");
        assert!(a.starts_with(&cache));
        assert_ne!(a, ai_cache_path(&cache, &src, upscale::Scale::X2, 0.5).unwrap());
        assert_ne!(a, ai_cache_path(&cache, &src, upscale::Scale::X4, 0.2).unwrap());
        // the file changed (other length): a new entry
        let len = std::fs::metadata(&src).unwrap().len() as usize;
        std::fs::write(&src, vec![7u8; len + 10]).unwrap();
        assert_ne!(a, ai_cache_path(&cache, &src, upscale::Scale::X4, 0.5).unwrap());
        assert!(png_size(&dir.join("tidak ada.png")).is_none());

        // pruning keeps the newest AI_CACHE_KEEP entries and the protected one
        let t0 = std::time::SystemTime::now() - std::time::Duration::from_secs(3600);
        let mut files = Vec::new();
        for i in 0..AI_CACHE_KEEP + 3 {
            let d = cache.join(format!("{i:016x}"));
            std::fs::create_dir_all(&d).unwrap();
            let f = d.join("x_ai2x.png");
            std::fs::write(&f, b"x").unwrap();
            std::fs::File::options().write(true).open(&f).unwrap().set_modified(t0 + std::time::Duration::from_secs(i as u64)).unwrap();
            files.push(f);
        }
        prune_ai_cache(&cache, &[&files[0]]);
        assert!(files[0].exists(), "protected entry kept");
        assert!(!files[1].exists() && !files[2].exists(), "oldest deleted");
        assert!(files[3..].iter().all(|f| f.exists()), "newest kept");
        let _ = std::fs::remove_dir_all(&dir);
    }
    /// sablon batch with real image files: each image separated and written with its
    /// films and print order, no file overwritten, a damaged file reported, fit-in-box
    #[test]
    fn sablon_batch_real_files() {
        let dir = std::env::temp_dir().join(format!("sz_sepbatch_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let data = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../engine/tests/data");
        std::fs::copy(data.join("text_sample.jpg"), dir.join("teks.jpg")).unwrap();
        std::fs::copy(data.join("muted_photo_colours.png"), dir.join("foto.png")).unwrap();
        // a logo: red disk and blue bar on a transparent background
        let (w, h) = (400, 300);
        let mut px = vec![0u8; w * h * 4];
        for y in 0..h {
            for x in 0..w {
                let q = (y * w + x) * 4;
                let disk = (x as f32 - 140.0).powi(2) + (y as f32 - 150.0).powi(2) < 90.0f32.powi(2);
                let bar = (250..370).contains(&x) && (60..240).contains(&y);
                if disk || bar {
                    px[q..q + 4].copy_from_slice(&if disk { [220, 30, 40, 255] } else { [20, 70, 200, 255] });
                }
            }
        }
        io::save_rgba8(&io::Rgba8 { w, h, px, has_alpha: true }, &dir.join("logo.png")).unwrap();
        std::fs::write(dir.join("rusak.png"), b"bukan gambar").unwrap();
        let out = dir.join("hasil");
        std::fs::create_dir_all(&out).unwrap();

        let mut job = Job { width_cm: Some(20.0), ..Job::default() };
        job.settings.dpi = 150.0;
        let sep = sablon::SepSettings::default();
        let mut films_total = 0;
        for (name, fit) in [("teks.jpg", None), ("foto.png", None), ("logo.png", Some([10.0, 10.0]))] {
            let (built, _prep, _) = sep_from_file(dir.join(name).to_str().unwrap(), job.clone(), &sep, fit, GEN.load(Ordering::Acquire)).unwrap().expect("not cancelled");
            let (sj, infos, _, _, delta_e, _) = built;
            let cm = (sj.plan.w as f64 / sj.dpi * 2.54, sj.plan.h as f64 / sj.dpi * 2.54);
            match fit {
                None => assert!((cm.0 - 20.0).abs() < 0.1, "{name}: width {cm:?}"),
                Some([bw, bh]) => assert!(cm.0 <= bw + 0.1 && cm.1 <= bh + 0.1 && (cm.0 > bw - 0.1 || cm.1 > bh - 0.1), "{name}: box {cm:?}"),
            }
            assert!(!infos.is_empty(), "{name}: films");
            let names: Vec<String> = (0..infos.len()).map(|i| format!("tinta {}", i + 1)).collect();
            let stem = name.split('.').next().unwrap();
            let p = out.join(format!("{stem}_sablon.png")).to_string_lossy().into_owned();
            let png = FilmOut::default();
            let written = write_sep(&sj, p.clone(), &names, 12.0, true, &png).unwrap();
            assert_eq!(written.len(), infos.len() + 3, "{name}: print + films + info PDF + info text");
            for f in &written {
                assert!(std::fs::metadata(f).unwrap().len() > 0, "{f}");
            }
            films_total += infos.len();
            println!("{name}: {:.1} x {:.1} cm, {} films, delta E {delta_e:.2}", cm.0, cm.1, infos.len());
            // the same name again: a second set next to it, nothing overwritten
            if name == "logo.png" {
                let again = write_sep(&sj, p.clone(), &names, 12.0, true, &png).unwrap();
                assert!(again[0].ends_with("logo_sablon-2.png"), "{}", again[0]);
                assert!(written.iter().all(|f| !again.contains(f)));
                // marks too big for the border: refused, with the border needed
                let big = FilmOut { marks: filmout::Marks { size_mm: 20.0, ..Default::default() }, ..Default::default() };
                let Err(e) = write_sep(&sj, p.clone(), &names, 12.0, true, &big) else { panic!("marks larger than the border") };
                assert!(e.contains("22"), "{e}");
            }
            // the other formats: one ZIP (all the files), one PDF, one PSD + info PDF
            let notes = FilmNotes { design: name.into(), date: "05-12-2026 10:00".into(), extra: vec![("Kaos".into(), "Hitam #1A1A1A".into())], tz_min: 420 };
            for (format, files) in [(FilmFormat::Zip, 1), (FilmFormat::Pdf, 1), (FilmFormat::Psd, 2)] {
                let marks = filmout::Marks { left: false, right: false, corners: true, shape: filmout::MarkShape::Target, ..Default::default() };
                let o = FilmOut { format, marks, notes: notes.clone() };
                let w = write_sep(&sj, p.clone(), &names, 12.0, true, &o).unwrap();
                assert_eq!(w.len(), files, "{name} {format:?}");
                assert!(w[0].ends_with(&format!(".{}", format.ext())), "{}", w[0]);
                let b = std::fs::read(&w[0]).unwrap();
                match format {
                    FilmFormat::Zip => {
                        let mut z = zip::ZipArchive::new(std::io::Cursor::new(&b)).unwrap();
                        assert_eq!(z.len(), infos.len() + 3, "{name}: zip entries");
                        assert!(z.by_index(0).unwrap().last_modified().unwrap().year() >= 2026, "zip file time");
                        let names_in: Vec<&str> = z.file_names().collect();
                        assert!(names_in.iter().any(|n| n.ends_with("_info.pdf")) && names_in.iter().any(|n| n.ends_with("_01_tinta-1.png")), "{names_in:?}");
                    }
                    FilmFormat::Pdf => assert!(b.starts_with(b"%PDF") && b.ends_with(b"%%EOF\n")),
                    FilmFormat::Psd => assert!(b.starts_with(b"8BPS")),
                    FilmFormat::Png => {}
                }
                if let Ok(keep) = std::env::var("SZ_KEEP") {
                    for f in &w {
                        let _ = std::fs::copy(f, PathBuf::from(&keep).join(PathBuf::from(f).file_name().unwrap()));
                    }
                }
            }
            if let Ok(keep) = std::env::var("SZ_KEEP") {
                for f in &written {
                    let _ = std::fs::copy(f, PathBuf::from(&keep).join(PathBuf::from(f).file_name().unwrap()));
                }
            }
        }
        assert!(films_total >= 6);
        let Err(e) = sep_from_file(dir.join("rusak.png").to_str().unwrap(), job.clone(), &sep, None, GEN.load(Ordering::Acquire)) else { panic!("damaged file accepted") };
        // (the message language is a global other tests switch)
        assert!(e.contains("rusak") || e.contains("damaged"), "{e}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// prints kept for mockups: taken once, the oldest goes when too many wait, a batch
    /// waits for room (until told to stop)
    #[test]
    fn mock_prints_taken_once() {
        let ids: Vec<u32> = (0..MOCK_KEEP as u8 + 1).map(|v| stash_mock(1, 1, vec![v, 0, 0, 255], None)).collect();
        let held = |id: u32| MOCK_PRINTS.lock().unwrap().iter().any(|m| m.id == id);
        assert!(!held(ids[0]), "the oldest goes");
        assert!(ids[1..].iter().all(|&id| held(id)));
        assert!(mock_print(ids[1]).is_ok());
        assert!(mock_print(ids[1]).is_err(), "taken once");
        assert!(mock_print(ids[0]).is_err());
        // full again: a batch item waits for room, a stopped batch does not wait
        stash_mock(1, 1, vec![0; 4], None);
        let stop = AtomicBool::new(true);
        let t0 = Instant::now();
        let id = stash_mock(1, 1, vec![9, 9, 9, 255], Some(&stop));
        assert!(t0.elapsed().as_secs() < 5 && held(id));
        let stop = std::sync::Arc::new(AtomicBool::new(false));
        let taker = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(300));
            let first = MOCK_PRINTS.lock().unwrap().front().map(|m| m.id).unwrap();
            mock_print(first).is_ok()
        });
        let t0 = Instant::now();
        let id2 = stash_mock(1, 1, vec![1; 4], Some(&stop));
        assert!(taker.join().unwrap());
        assert!(t0.elapsed().as_millis() >= 250, "waited for the page to take one");
        assert!(held(id) && held(id2), "nothing waiting was dropped");
        // a wait that ran out: no more waiting until the page takes a print again
        while MOCK_PRINTS.lock().unwrap().len() < MOCK_KEEP {
            stash_mock(1, 1, vec![0; 4], None);
        }
        MOCK_UNTAKEN.store(true, Ordering::Release);
        let go = AtomicBool::new(false);
        let t0 = Instant::now();
        let id3 = stash_mock(1, 1, vec![2; 4], Some(&go));
        assert!(t0.elapsed().as_millis() < 1000 && held(id3), "no wait once the page took none");
        assert!(mock_print(id3).is_ok());
        assert!(!MOCK_UNTAKEN.load(Ordering::Acquire), "a print taken: batches wait for room again");
        let rest: Vec<u32> = MOCK_PRINTS.lock().unwrap().iter().map(|m| m.id).collect();
        for id in rest {
            let _ = mock_print(id);
        }
    }

    /// one export, vintage + plain: the plain print and films are those of the job
    /// without its texture layers, bit for bit, with the same ink names
    #[test]
    fn plain_print_and_films_of_a_vintage_job() {
        use studiozea_engine::distress::{Layer, Mode};
        use studiozea_engine::noise::Grain;
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../engine/tests/data/muted_photo_colours.png");
        let mut job = Job { width_cm: Some(12.0), ..Job::default() };
        job.settings.dpi = 150.0;
        let mut vj = job.clone();
        let mut l = Layer::grain(Grain::Sedang);
        l.mode = Some(Mode::Lubang);
        l.threshold = Some(0.25);
        l.amount = Some(0.25);
        vj.settings.distress = vec![l];

        // DTF: the plain render = a render of the job without the grain
        let img = io::load_rgba8(&path).unwrap();
        let prep = Arc::new(studiozea_engine::prepare_source_text(&img.to_loaded(), &vj, None));
        let (w, h) = studiozea_engine::print_size(&prep, &vj);
        let worn = Plan::from_arc(prep.clone(), w, h, vj.settings.clone());
        assert!(distress::any_active(&worn.settings));
        let png = |(p, c): (Packed, io::Checks)| io::png_packed_margin(&p, &c, 150.0, 0).unwrap();
        let (mut seen, mut last) = (0, 0.0);
        let mut ov = Overview::new(w, h, OVERVIEW_MAX);
        let plain = png(render_plain(&worn, Some(&mut ov), |f| {
            assert!(f >= last && f <= 1.0, "progress {last} -> {f}");
            (seen, last) = (seen + 1, f);
            true
        })
        .unwrap());
        assert!(seen > 0 && (last - 1.0).abs() < 1e-9, "progress to the end");
        let mut ov_alone = Overview::new(w, h, OVERVIEW_MAX);
        let alone = png(studiozea_engine::band::render_packed(&Plan::from_arc(prep.clone(), w, h, job.settings.clone()), BAND_PX, |y0, _, o| {
            ov_alone.add_rows(y0, o);
            true
        })
        .unwrap());
        assert!(plain == alone, "the plain print differs from the job without texture");
        // its mockup print: the overview of the job without texture, as seen over the shirt
        let shirt = sablon::shirt_rgb(&job.settings.shirt);
        assert!(ov.rgba(shirt) == ov_alone.rgba(shirt), "the plain mockup print differs");
        let mut ov_worn = Overview::new(w, h, OVERVIEW_MAX);
        let vintage = png(studiozea_engine::band::render_packed(&worn, BAND_PX, |y0, _, o| {
            ov_worn.add_rows(y0, o);
            true
        })
        .unwrap());
        assert!(vintage != plain, "the grain changes the print");
        assert!(ov_worn.rgba(shirt) != ov.rgba(shirt), "the vintage mockup print shows the grain");
        assert!(render_plain(&worn, None, |_| false).is_none(), "stops when asked");
        assert!(!distress::any_active(&Plan::from_arc(prep, w, h, distress::plain(&vj.settings)).settings));

        // sablon: the plain films = a separation without the grain, the same names
        let sep = sablon::SepSettings::default();
        let gen = GEN.load(Ordering::Acquire);
        let p = path.to_str().unwrap();
        let ((sj, ..), _, _) = sep_from_file(p, vj.clone(), &sep, None, gen).unwrap().unwrap();
        let ((sa, ..), _, _) = sep_from_file(p, job.clone(), &sep, None, gen).unwrap().unwrap();
        let pl = sep_plain(&sj);
        assert_eq!(pl.films.len(), sa.films.len());
        let n = sa.plan.w * sa.plan.h;
        for (i, (a, b)) in pl.films.iter().zip(&sa.films).enumerate() {
            assert_eq!((a.role, a.ink.rgb, a.angle), (b.role, b.ink.rgb, b.angle), "film {i}");
            assert!((0..n).all(|q| a.bits.get(q) == b.bits.get(q)), "film {i}: plain differs from the separation without texture");
        }
        assert!(pl.preview.px == sa.preview.px, "the simulated print too");
        // the plain mockup print = the simulated print without texture, over the shirt
        assert!(preview_overview_of(&pl.preview, pl.shirt) == sa.preview_overview, "the plain simulated print for the mockup");
        // the vintage films: the same inks, fewer dots
        let cov = |f: &[sablon::Film]| f.iter().map(|x| x.bits.coverage()).sum::<f32>();
        assert!(cov(&sj.films) < cov(&pl.films), "{} vs {}", cov(&sj.films), cov(&pl.films));
        let names: Vec<String> = (0..sj.films.len()).map(|i| format!("tinta {}", i + 1)).collect();
        assert_eq!(plain_names(&pl.films, &sj.films, &names), names);
        // a film only one of them has is named by its colour, the others keep theirs
        assert_eq!(plain_names(&pl.films, &sj.films[1..], &names[1..])[0], format!("#{:02X}{:02X}{:02X}", pl.films[0].ink.rgb[0], pl.films[0].ink.rgb[1], pl.films[0].ink.rgb[2]));
        let dir = std::env::temp_dir().join(format!("sz_plain_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let out = FilmOut::default();
        let v = write_sep(&sj, dir.join("foto_vintage.zip").to_string_lossy().into_owned(), &names, 12.0, false, &out).unwrap();
        let b = write_sep(&pl, dir.join("foto_biasa.zip").to_string_lossy().into_owned(), &names, 12.0, false, &out).unwrap();
        // (FilmOut default: separate PNG files) two full sets side by side, nothing shared
        assert!(v[0].ends_with("foto_vintage.png") && b[0].ends_with("foto_biasa.png"), "{v:?} {b:?}");
        assert_eq!(v.len(), b.len());
        assert!(b.iter().all(|f| f.contains("foto_biasa") && !v.contains(f)), "{b:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
