//! Full render: tone -> noise clip -> calibration -> per-channel screen -> 8 pure
//! colours + binary alpha -> DTF clean-up. Port of `render` in studiozea_ref.py.

use rayon::prelude::*;
use serde::{Deserialize, Serialize};

use crate::distress;
use crate::light;
use crate::dtf::{bayer_bits_at, calib_curve_with, calibrate_cells, calibrate_with, cell_dither, channel_at, channel_zone_at, clean, ed_bits_at, fm_bits_at, interlock_snap, interp_grid, printable_zone, safe_zone, sharp_edges};
use crate::noise::{green_noise, Grain};
use crate::screen::{choose_grid, threshold_tile, Grid, Shape};

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", tag = "type", content = "rgb")]
pub enum Shirt {
    /// black shirt: R, G, B screened, no ink = black = transparent
    Hitam,
    /// white shirt: C, M, Y screened, no ink = white = transparent
    Putih,
    /// coloured shirt (0..1 RGB): opacity screen (FM) + CMY on white underbase
    Warna([f32; 3]),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Pattern {
    Am,
    Fm,
    Grain(Grain),
    /// ordered dither (Bayer 8 x 8) on blocks of the minimum dot
    Bayer,
    /// Floyd-Steinberg error diffusion on blocks of the minimum dot
    Difusi,
    /// neat AM: Euclidean dots, dot-on-dot at one angle (default 45), integer grid, no
    /// FM at the tone ends
    Interlock,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum KMode {
    Off,
    Garis,
    Gcr,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum GridChoice {
    Auto,
    Rapi,
    Presisi,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub shirt: Shirt,
    pub lpi: f64,
    pub shape: Shape,
    pub dpi: f64,
    pub grid: GridChoice,
    pub pattern: Pattern,
    /// per-channel angles; None = from `angle` and `rosette`
    pub angles: Option<[f64; 3]>,
    /// base screen angle in degrees (None = 22.5 like the reference)
    pub angle: Option<f64>,
    /// rosette (C/Y angle, M angle + 45) or dot-on-dot (all the same angle);
    /// None = rosette except on black shirts and from 55 LPI
    pub rosette: Option<bool>,
    /// "halftone only on fades": Some(area) prints the design in its true colours and
    /// screens only where it fades into the shirt colour (normalised distance from the
    /// shirt colour below `area`, 0..1). Some(0) = no halftone at all: every pixel at
    /// least half opaque prints in its own full colour, the rest not at all. None = everything screened into the
    /// 8 pure colours (the reference look)
    pub halftone_area: Option<f32>,
    /// no-halftone mode: colours closer to the shirt colour than this (normalised
    /// distance, 0..1) are not printed (near-black shadows / JPEG noise on a black shirt)
    pub shirt_cut: f32,
    /// filter for scaling the image to the print size
    pub resample: crate::resize::Resample,
    pub k: KMode,
    pub gcr: f32,
    /// coloured shirt only: knock out design colours close to the shirt colour
    pub knockout: f32,
    pub edges: bool,
    pub hybrid: bool,
    pub calibrate: bool,
    pub clip: f32,
    /// "Lindungi teks": lettering (the `solid` mask of the prepared image, see text.rs)
    /// prints solid in its own colours instead of screened
    #[serde(default)]
    pub protect_text: bool,
    /// how protected lettering prints: solid, or fine dots (the same screen at a higher
    /// LPI, see `text_lpi`; AM and interlock only, the other patterns are already fine)
    #[serde(default)]
    pub text_style: TextStyle,
    /// vintage texture layers (empty = no texture, render unchanged)
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub distress: Vec<distress::Layer>,
    /// "titik warna asli" (true-colour dots): the whole design through ONE screen, every
    /// dot in the design's own colour (no split into pure inks), very light parts solid.
    /// None = off (render unchanged). Ignored when `halftone_area` is Some(0) (no halftone)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub true_dots: Option<TrueDots>,
    /// how the design's tones become dot sizes (`Tone`). Jobs saved without it keep the
    /// reference look
    #[serde(default)]
    pub tone: Tone,
}

/// how the design's tones become dot sizes
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Tone {
    /// dot size = the design value (the reference look, port of studiozea_ref.py). The
    /// eye mixes the dots and the shirt between them by light, so seen from a little
    /// distance this prints lighter than the design: mid grey on a black shirt like sRGB
    /// 188 instead of 128, dark colours and shadows most
    #[default]
    Klasik,
    /// dot sizes from light (Murray-Davies): seen from a little distance the dots and the
    /// bare shirt between them mix to the design colour over the shirt as the screen
    /// shows it (soft edges and glows included). Sablon: the films aim at the same colour
    /// and keep light tones in sparse dots of the smallest printable size (no step where
    /// a gradient fades out)
    Presisi,
}

/// settings of the true-colour dots look (`Settings::true_dots`)
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TrueDots {
    /// dot size where the design is fully there, 0..1 (smaller only where it fades into
    /// the shirt colour; the dot keeps the design colour)
    pub size: f32,
    /// colours whose luminance is at least this far from the shirt colour (0..1: white,
    /// pale highlights on a black shirt) print solid; 1 = never solid
    pub solid: f32,
    /// "naik warna" (colour lift), 0..1: every dot colour is pushed to full strength away
    /// from black (dark shirts) or white (light shirts), hue and saturation kept, and its
    /// dot shrinks by the same
    /// factor, so seen from a distance the colour stays the original while each dot is
    /// vivid (dark red -> smaller dots of bright red). 0 = the design colour as it is
    pub lift: f32,
}

impl Default for TrueDots {
    fn default() -> Self {
        TrueDots { size: 1.0, solid: 0.92, lift: 1.0 }
    }
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            shirt: Shirt::Hitam,
            lpi: 35.0,
            shape: Shape::Bulat,
            dpi: 300.0,
            grid: GridChoice::Auto,
            pattern: Pattern::Am,
            angles: None,
            angle: None,
            rosette: None,
            halftone_area: None,
            shirt_cut: 0.12,
            resample: crate::resize::Resample::Lanczos,
            k: KMode::Off,
            gcr: 1.0,
            knockout: 0.0,
            edges: false,
            hybrid: true,
            calibrate: true,
            clip: 0.02,
            protect_text: false,
            text_style: TextStyle::Padat,
            distress: Vec::new(),
            true_dots: None,
            tone: Tone::Klasik,
        }
    }
}

impl Settings {
    pub fn grid(&self) -> Grid {
        if self.pattern == Pattern::Interlock {
            return Grid::Rapi;
        }
        match self.grid {
            GridChoice::Rapi => Grid::Rapi,
            GridChoice::Presisi => Grid::Presisi,
            GridChoice::Auto => choose_grid(self.dpi, self.lpi, self.angles()[0]),
        }
    }

    /// output limited to the 8 pure colours (false: true colours, see `halftone_area`)
    pub fn pure_colours(&self) -> bool {
        self.fades_area().is_none() && self.true_dots().is_none() && !(self.protect_text && self.text_fine_lpi().is_none())
    }

    /// the valid true-colour dots settings, if that look is on (never with halftone off)
    pub fn true_dots(&self) -> Option<TrueDots> {
        if self.fades_area() == Some(0.0) {
            return None;
        }
        self.true_dots
            .filter(|t| t.size.is_finite() && t.solid.is_finite() && t.lift.is_finite())
            .map(|t| TrueDots { size: t.size.clamp(0.0, 1.0), solid: t.solid.clamp(0.01, 1.0), lift: t.lift.clamp(0.0, 1.0) })
    }

    /// "Lindungi teks" with fine dots: the LPI the lettering is screened at (twice the
    /// screen, at least 45 and at most 75 LPI or dpi / 4, never coarser than the screen).
    /// None = lettering prints solid
    pub fn text_fine_lpi(&self) -> Option<f64> {
        let screened = matches!(self.pattern, Pattern::Am | Pattern::Interlock);
        (self.protect_text && self.text_style == TextStyle::Halus && screened).then(|| (self.lpi * 2.0).max(45.0).min(75.0f64.min(self.dpi / 4.0)).max(self.lpi))
    }

    /// the valid `halftone_area` (0 <= area <= 1; 0 = no halftone), if that mode is on
    pub fn fades_area(&self) -> Option<f32> {
        self.halftone_area.filter(|a| a.is_finite() && *a >= 0.0).map(|a| a.min(1.0))
    }

    /// the precise tone (`Tone::Presisi`)
    pub fn exact(&self) -> bool {
        self.tone == Tone::Presisi
    }

    /// the AM tone zone of a screen angle: the reference `safe_zone`, with the precise
    /// tone `printable_zone` (FM where AM dots would be too small to print)
    pub fn am_zone(&self, deg: f64, grid: Grid) -> (f64, f64) {
        if self.exact() {
            printable_zone(self.dpi, self.lpi, deg, self.shape, grid)
        } else {
            safe_zone(self.dpi, self.lpi, deg, self.shape, grid)
        }
    }

    pub fn angles(&self) -> [f64; 3] {
        if let Some(a) = self.angles {
            return a;
        }
        if self.pattern == Pattern::Interlock {
            return [self.angle.filter(|a| a.is_finite()).map_or(45.0, |a| a.rem_euclid(360.0)); 3];
        }
        let a = self.angle.filter(|a| a.is_finite()).map_or(22.5, |a| a.rem_euclid(360.0));
        let rosette = self
            .rosette
            .unwrap_or(!(self.shirt == Shirt::Hitam || self.lpi >= 55.0));
        if rosette {
            [a, (a + 45.0).rem_euclid(360.0), a]
        } else {
            [a; 3]
        }
    }
}

/// one channel of the dither / interlock patterns (port of `_screen1`)
#[allow(clippy::too_many_arguments)]
fn screen1(t: &[f32], w: usize, h: usize, ox: usize, oy: usize, s: &Settings, ang: f64, angs: [f64; 3]) -> Vec<bool> {
    match s.pattern {
        Pattern::Bayer => bayer_bits_at(t, w, h, s.dpi, ox, oy),
        Pattern::Difusi => ed_bits_at(t, w, h, s.dpi, ox, oy),
        _ => {
            let grid = s.grid();
            let (lo, hi) = s.am_zone(ang, grid);
            if s.exact() {
                // the precise tone: this very screen (AM in the printable zone, past it
                // the smallest dot / hole in a share of the cells) measured as it prints
                // and inverted, so every tone prints its coverage
                let mut t = t.to_vec();
                if s.calibrate {
                    calibrate_cells(&mut t, s.lpi, s.shape, s.dpi, ang, grid);
                }
                cell_dither(&mut t, w, ox, oy, s.dpi, s.lpi, ang, grid, lo, hi);
                return channel_at(&t, w, h, ox, oy, s.dpi, s.lpi, ang, s.shape, grid, false);
            }
            let t = if s.calibrate { calibrate_with(t, s.lpi, s.shape, s.dpi, angs, grid, false) } else { t.to_vec() };
            channel_at(&interlock_snap(&t, lo, hi), w, h, ox, oy, s.dpi, s.lpi, ang, s.shape, grid, false)
        }
    }
}

fn plane(rgb: &[f32], c: usize) -> Vec<f32> {
    rgb.par_chunks(3).map(|px| px[c]).collect()
}

/// screen 3 interleaved channels -> interleaved bits ((ox, oy) = window origin)
fn screen3(
    tone: &[f32],
    w: usize,
    h: usize,
    ox: usize,
    oy: usize,
    s: &Settings,
    ang: [f64; 3],
) -> Vec<bool> {
    let grid = s.grid();
    // the shared tables first (computed once and cached), so the channels running in
    // parallel below do not all build the same table on the first band
    if matches!(s.pattern, Pattern::Am | Pattern::Interlock) {
        if s.calibrate {
            calib_curve_with(s.lpi, s.shape, s.dpi, ang, grid, s.exact());
        }
        for c in 0..3 {
            if !ang[..c].contains(&ang[c]) {
                threshold_tile(s.dpi, s.lpi, ang[c], s.shape, grid);
                if s.hybrid || s.pattern == Pattern::Interlock {
                    s.am_zone(ang[c], grid);
                }
            }
        }
    }
    let planes: Vec<Vec<bool>> = (0..3)
        .into_par_iter()
        .map(|c| match s.pattern {
            Pattern::Am => {
                // the channel's tone, calibrated on the way (as `calibrate`)
                let t: Vec<f32> = if s.calibrate {
                    let l = calib_curve_with(s.lpi, s.shape, s.dpi, ang, grid, s.exact());
                    tone.par_chunks(3).map(|px| interp_grid(px[c] as f64, &l.0, &l.1) as f32).collect()
                } else {
                    plane(tone, c)
                };
                let zone = s.hybrid.then(|| s.am_zone(ang[c], grid));
                channel_zone_at(&t, w, h, ox, oy, s.dpi, s.lpi, ang[c], s.shape, grid, zone)
            }
            Pattern::Fm => fm_bits_at(&plane(tone, c), w, h, s.dpi, ox, oy),
            Pattern::Grain(g) => {
                let tile = green_noise(g);
                (0..w * h)
                    .into_par_iter()
                    .map(|p| tone[p * 3 + c] > tile.at(p % w + ox, p / w + oy))
                    .collect()
            }
            Pattern::Bayer | Pattern::Difusi | Pattern::Interlock => screen1(&plane(tone, c), w, h, ox, oy, s, ang[c], ang),
        })
        .collect();
    let mut out = vec![false; w * h * 3];
    out.par_chunks_mut(3).enumerate().for_each(|(p, o)| {
        for c in 0..3 {
            o[c] = planes[c][p];
        }
    });
    out
}

/// "Lindungi teks": how the lettering prints
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum TextStyle {
    /// solid in its own colours (like a spot colour)
    #[default]
    Padat,
    /// the same screen with finer dots (`Settings::text_fine_lpi`)
    Halus,
}

/// c: interleaved RGB 0..1 (background already un-mixed), a: alpha 0..1.
/// Returns RGBA8 with alpha only 0/255 and colours only 0/255.
pub fn render(c: &[f32], a: &[f32], w: usize, h: usize, s: &Settings) -> Vec<u8> {
    render_masked(c, a, None, w, h, s)
}

/// `render` with the "Lindungi teks" mask (`solid`, 0..1 per pixel, used when
/// `s.protect_text`)
pub fn render_masked(c: &[f32], a: &[f32], solid: Option<&[f32]>, w: usize, h: usize, s: &Settings) -> Vec<u8> {
    if distress::needs_print_size(s) {
        return render_at_masked(c, a, solid, w, h, 0, 0, &distress::with_print_size(s, w, h));
    }
    render_at_masked(c, a, solid, w, h, 0, 0, s)
}

/// `render` for a window whose top-left pixel is (ox, oy) in the full print. Only the
/// position-dependent parts (threshold tiles, noise, FM blocks) use the origin, so a
/// window with enough halo reproduces the full render exactly (see crate::band).
/// ox and oy must be multiples of `dtf::mindot_px(s.dpi)`.
///
/// Texture layers (`s.distress`): pudar layers scale the opacity before screening
/// (= tone on a black shirt, ink on a white shirt, opacity on a coloured shirt), lubang
/// layers knock holes into the final alpha (dot-aware) before `dtf::clean`, which
/// stays the last step. A gambar layer without a size uses the texture's native
/// pixel size here; `render` and `band::Plan` resolve it to the print width first.
pub fn render_at(
    c: &[f32],
    a: &[f32],
    w: usize,
    h: usize,
    ox: usize,
    oy: usize,
    s: &Settings,
) -> Vec<u8> {
    render_at_masked(c, a, None, w, h, ox, oy, s)
}

/// `render_at` with the "Lindungi teks" mask: pixels with `solid` >= 0.5 print solid
/// in their own colour (like `render_solid`) after screening, before the texture holes
/// and the clean-up (so vintage textures still wear the lettering)
pub fn render_at_masked(
    c: &[f32],
    a: &[f32],
    solid: Option<&[f32]>,
    w: usize,
    h: usize,
    ox: usize,
    oy: usize,
    s: &Settings,
) -> Vec<u8> {
    let interlock;
    let s = if s.pattern == Pattern::Interlock && s.shape != Shape::Bulat {
        interlock = Settings { shape: Shape::Bulat, ..s.clone() };
        &interlock
    } else {
        s
    };
    let n = w * h;
    let mut o = vec![0u8; n * 4];
    // pudar layers: faded opacity (tone / ink / opacity are all proportional to it)
    let faded: Vec<f32>;
    let a: &[f32] = match distress::fade(s, w, h, ox, oy) {
        Some(f) => {
            faded = a.iter().zip(&f).map(|(x, y)| x * y).collect();
            &faded
        }
        None => a,
    };
    let screen = |s: &Settings, o: &mut [u8]| {
        if let Some(td) = s.true_dots() {
            render_true_dots(c, a, w, h, ox, oy, s, td, o);
        } else if let Some(area) = s.fades_area() {
            render_fades(c, a, w, h, ox, oy, s, area, o);
        } else {
            render_pure(c, a, w, h, ox, oy, s, s.angles(), o);
        }
    };
    screen(s, &mut o);
    if let Some(m) = solid.filter(|_| s.protect_text) {
        match s.text_fine_lpi() {
            // the lettering from a second, finer screen of the same window
            Some(lpi) if m.iter().any(|&v| v >= 0.5) => {
                let fine = Settings { lpi, ..s.clone() };
                let mut f = vec![0u8; n * 4];
                screen(&fine, &mut f);
                o.par_chunks_mut(4).zip(f.par_chunks(4)).zip(m.par_iter()).for_each(|((px, fp), &v)| {
                    if v >= 0.5 {
                        px.copy_from_slice(fp);
                    }
                });
            }
            Some(_) => {}
            None => keep_solid(c, a, m, s, &mut o),
        }
    }
    // lubang layers: holes in the printed ink (removes the white underbase too)
    if let Some(m) = distress::holes(s, w, h, ox, oy) {
        distress::knock_out(&mut o, w, h, &m, s);
    }
    clean(&mut o, w, h, s.dpi);
    o
}

/// one coverage plane (0..1) through the single screen of `s` (first angle), with the
/// sharp-edges option: true = ink. Shared by the true-colour looks (fades, true dots)
fn screen_cov(cov: &[f32], w: usize, h: usize, ox: usize, oy: usize, s: &Settings) -> Vec<bool> {
    let n = w * h;
    let ang = s.angles()[0];
    let grid = s.grid();
    let mut b: Vec<bool> = match s.pattern {
        Pattern::Am => {
            let t = if s.calibrate {
                calibrate_with(cov, s.lpi, s.shape, s.dpi, [ang; 3], grid, s.exact())
            } else {
                cov.to_vec()
            };
            let zone = s.hybrid.then(|| s.am_zone(ang, grid));
            channel_zone_at(&t, w, h, ox, oy, s.dpi, s.lpi, ang, s.shape, grid, zone)
        }
        Pattern::Fm => fm_bits_at(cov, w, h, s.dpi, ox, oy),
        Pattern::Grain(g) => {
            let tile = green_noise(g);
            (0..n).into_par_iter().map(|p| cov[p] > tile.at(p % w + ox, p / w + oy)).collect()
        }
        Pattern::Bayer | Pattern::Difusi | Pattern::Interlock => screen1(cov, w, h, ox, oy, s, ang, [ang; 3]),
    };
    if s.edges {
        let tone3: Vec<f32> = cov.par_iter().flat_map_iter(|&v| [v; 3]).collect();
        let mut b3: Vec<bool> = b.par_iter().flat_map_iter(|&v| [v; 3]).collect();
        sharp_edges(&tone3, &mut b3, w, h, s.dpi);
        b = b3.par_chunks_exact(3).map(|x| x[0] || x[1] || x[2]).collect();
    }
    b
}

/// "titik warna asli" (true-colour dots, the look of screen-printed band shirts made in
/// one colour-halftone pass): ONE screen over the whole design, every dot printed in the
/// design's own colour (never split into pure inks, never semi-transparent). Where the
/// design is fully there the dot has exactly the original pixel colour and `size`;
/// where it fades into the shirt (alpha from the background removal) the dot keeps the
/// design colour and gets smaller, so seen from a distance the print keeps the colours
/// of the original instead of fading (no darker / greyer dots). Colours whose luminance
/// is at least `solid` away from the shirt print solid. Every value depends only on the
/// pixel and the absolute screen position, so bands equal the full render.
#[allow(clippy::too_many_arguments)]
fn render_true_dots(c: &[f32], a: &[f32], w: usize, h: usize, ox: usize, oy: usize, s: &Settings, td: TrueDots, o: &mut [u8]) {
    let n = w * h;
    let sh: [f32; 3] = match s.shirt {
        Shirt::Hitam => [0.0; 3],
        Shirt::Putih => [1.0; 3],
        Shirt::Warna(rgb) => rgb,
    };
    let coloured = matches!(s.shirt, Shirt::Warna(_));
    let lum = |v: [f32; 3]| 0.2126 * v[0] + 0.7152 * v[1] + 0.0722 * v[2];
    let lsh = lum(sh);
    let lrange = lsh.max(1.0 - lsh).max(1e-6);
    let anchor = if lsh < 0.5 { 0.0f32 } else { 1.0 };
    let exact = s.tone == Tone::Presisi;
    let lt = light::light();
    let sl = sh.map(|v| lt.lin(v));
    let mut cov = vec![0f32; n];
    let mut dot_rgb = vec![0f32; n * 3];
    cov.par_iter_mut().zip(dot_rgb.par_chunks_mut(3)).enumerate().for_each(|(p, (cv, col))| {
        let mut al = a[p];
        if coloured && s.knockout > 0.0 {
            let dr = c[p * 3] - sh[0];
            let dg = c[p * 3 + 1] - sh[1];
            let db = c[p * 3 + 2] - sh[2];
            let d = (dr * dr + dg * dg + db * db).sqrt();
            al *= ((d - s.knockout + 0.06) / 0.06).clamp(0.0, 1.0);
        }
        let mut seen = [0f32; 3];
        let mut dist = 0f32;
        for ch in 0..3 {
            let v = al * c[p * 3 + ch] + (1.0 - al) * sh[ch];
            seen[ch] = v;
            dist = dist.max((v - sh[ch]).abs() / sh[ch].max(1.0 - sh[ch]));
        }
        let light = ((lum(seen) - lsh).abs() / lrange).min(1.0);
        // the dot carries the colour, so its size does not shrink for dark or muted
        // colours (that faded whole paintings): it follows how much of the design is
        // there (alpha, i.e. fades into the shirt) and only ramps down for colours
        // within ~15 % of the shirt colour (deep shadows, JPEG noise of a background)
        let there = al * ((dist - s.clip) / 0.15).clamp(0.0, 1.0);
        // colour lift: the design colour pushed to full strength away from black (dark
        // shirts) or white (light shirts), so hue and saturation stay; the dot smaller
        // by the same factor k (on a black / white shirt the average is unchanged).
        // A neutral anchor, not the shirt colour: pushing away from e.g. navy would
        // tint greys yellow
        let mut own = 0f32;
        for ch in 0..3 {
            own = own.max((c[p * 3 + ch] - anchor).abs());
        }
        let k = if own > 1e-4 { 1.0 + td.lift * (own.min(1.0) - 1.0) } else { 1.0 };
        for ch in 0..3 {
            col[ch] = (anchor + (c[p * 3 + ch] - anchor) / k).clamp(0.0, 1.0);
        }
        *cv = if dist < s.clip {
            0.0
        } else if td.solid < 1.0 && light >= td.solid {
            // solid: the design colour itself (the lift is for smaller dots only)
            col.copy_from_slice(&[c[p * 3].clamp(0.0, 1.0), c[p * 3 + 1].clamp(0.0, 1.0), c[p * 3 + 2].clamp(0.0, 1.0)]);
            1.0
        } else if exact {
            // presisi: the dot keeps its colour, its size comes from light: the share of
            // dots that, mixed by light with the shirt between them, comes nearest
            // (luminance weighted) to the part of the design shown there
            let q = td.size * there;
            let mut t = [0f32; 3];
            let (mut num, mut den) = (0f32, 0f32);
            for ch in 0..3 {
                t[ch] = lt.lin(sh[ch] + q * (c[p * 3 + ch].clamp(0.0, 1.0) - sh[ch]));
                let x = lt.lin(col[ch]) - sl[ch];
                num += LUMA[ch] * (t[ch] - sl[ch]) * x;
                den += LUMA[ch] * x * x;
            }
            let kk = if den > 1e-9 { (num / den).clamp(0.0, 1.0) } else { 0.0 };
            // at least the share of dots that can reach the colour at all (a colour
            // darker than a coloured shirt in some channel needs the shirt covered), and
            // the dot colour that mixes to it exactly at that size (on black / white
            // shirts the lifted colour itself)
            let kk = kk.max(light::reach(t, sl));
            if kk > 0.0 {
                for ch in 0..3 {
                    col[ch] = lt.srgb((sl[ch] + (t[ch] - sl[ch]) / kk).clamp(0.0, 1.0));
                }
            }
            kk
        } else {
            (td.size * there * k).min(1.0)
        };
    });
    let b = screen_cov(&cov, w, h, ox, oy, s);
    o.par_chunks_mut(4).enumerate().for_each(|(p, px)| {
        if b[p] && cov[p] > 0.0 {
            for ch in 0..3 {
                px[ch] = (dot_rgb[p * 3 + ch] * 255.0).round_ties_even() as u8;
            }
            px[3] = 255;
        }
    });
}

/// luminance weights of linear sRGB (Rec. 709)
const LUMA: [f32; 3] = [0.2126, 0.7152, 0.0722];

/// "halftone only on fades" (port of `render_fades` in studiozea_ref.py): true colours,
/// screened only where the design fades into the shirt colour; the dots get the colour
/// that keeps the average, so the border between solid and dots has no seam
#[allow(clippy::too_many_arguments)]
fn render_fades(c: &[f32], a: &[f32], w: usize, h: usize, ox: usize, oy: usize, s: &Settings, area: f32, o: &mut [u8]) {
    let n = w * h;
    let sh: [f32; 3] = match s.shirt {
        Shirt::Hitam => [0.0; 3],
        Shirt::Putih => [1.0; 3],
        Shirt::Warna(rgb) => rgb,
    };
    let coloured = matches!(s.shirt, Shirt::Warna(_));
    if area == 0.0 {
        render_solid(c, a, w, h, s, sh, coloured, o);
        return;
    }
    let exact = s.tone == Tone::Presisi;
    let lt = light::light();
    let sl = sh.map(|v| lt.lin(v));
    // per pixel: the colour of its dot (sRGB) and the share of dots
    let mut dot = vec![0f32; n * 3];
    let mut cov = vec![0f32; n];
    dot.par_chunks_mut(3)
        .zip(cov.par_iter_mut())
        .enumerate()
        .for_each(|(p, (dp, cv))| {
            let mut al = a[p];
            if coloured && s.knockout > 0.0 {
                let dr = c[p * 3] - sh[0];
                let dg = c[p * 3 + 1] - sh[1];
                let db = c[p * 3 + 2] - sh[2];
                let d = (dr * dr + dg * dg + db * db).sqrt();
                al *= ((d - s.knockout + 0.06) / 0.06).clamp(0.0, 1.0);
            }
            let mut seen = [0f32; 3];
            let mut dist = 0f32;
            for ch in 0..3 {
                let v = al * c[p * 3 + ch] + (1.0 - al) * sh[ch];
                seen[ch] = v;
                dist = dist.max((v - sh[ch]).abs() / sh[ch].max(1.0 - sh[ch]));
            }
            if dist < s.clip {
                dist = 0.0;
            }
            let k = (dist / area).min(1.0);
            if exact && k > 0.0 {
                // presisi: the same dots, coloured so that dots and shirt mix by light to
                // the design colour; more dots only where no dot colour could reach it
                let t = seen.map(|v| lt.lin(v));
                let k = k.max(light::reach(t, sl));
                *cv = k;
                for ch in 0..3 {
                    dp[ch] = lt.srgb((sl[ch] + (t[ch] - sl[ch]) / k).clamp(0.0, 1.0));
                }
            } else {
                *cv = k;
                // the colour that keeps the average
                let k = k.max(1e-6);
                for ch in 0..3 {
                    dp[ch] = (sh[ch] + (seen[ch] - sh[ch]) / k).clamp(0.0, 1.0);
                }
            }
        });
    let b = screen_cov(&cov, w, h, ox, oy, s);
    o.par_chunks_mut(4).enumerate().for_each(|(p, px)| {
        if b[p] {
            for ch in 0..3 {
                px[ch] = (dot[p * 3 + ch] * 255.0).round_ties_even() as u8;
            }
            px[3] = 255;
        }
    });
}

/// "Lindungi teks": masked pixels print like `render_solid` (own colour when at least
/// half opaque and not the shirt colour, else nothing), whatever the screen did there
fn keep_solid(c: &[f32], a: &[f32], m: &[f32], s: &Settings, o: &mut [u8]) {
    let sh: [f32; 3] = match s.shirt {
        Shirt::Hitam => [0.0; 3],
        Shirt::Putih => [1.0; 3],
        Shirt::Warna(rgb) => rgb,
    };
    let coloured = matches!(s.shirt, Shirt::Warna(_));
    o.par_chunks_mut(4).enumerate().for_each(|(p, px)| {
        if m[p] < 0.5 {
            return;
        }
        let mut al = a[p];
        if coloured && s.knockout > 0.0 {
            let dr = c[p * 3] - sh[0];
            let dg = c[p * 3 + 1] - sh[1];
            let db = c[p * 3 + 2] - sh[2];
            let d = (dr * dr + dg * dg + db * db).sqrt();
            al *= ((d - s.knockout + 0.06) / 0.06).clamp(0.0, 1.0);
        }
        let mut own = 0f32;
        for ch in 0..3 {
            own = own.max((c[p * 3 + ch] - sh[ch]).abs() / sh[ch].max(1.0 - sh[ch]));
        }
        if al >= 0.5 && own >= s.clip.max(s.shirt_cut) {
            for ch in 0..3 {
                px[ch] = (c[p * 3 + ch].clamp(0.0, 1.0) * 255.0).round_ties_even() as u8;
            }
            px[3] = 255;
        } else {
            px.fill(0);
        }
    });
}

/// no halftone and nothing half-way: a pixel at least half opaque (and not the shirt
/// colour) prints in its own full colour, every other pixel not at all
#[allow(clippy::too_many_arguments)]
fn render_solid(c: &[f32], a: &[f32], w: usize, h: usize, s: &Settings, sh: [f32; 3], coloured: bool, o: &mut [u8]) {
    let _ = (w, h);
    o.par_chunks_mut(4).enumerate().for_each(|(p, px)| {
        let mut al = a[p];
        if coloured && s.knockout > 0.0 {
            let dr = c[p * 3] - sh[0];
            let dg = c[p * 3 + 1] - sh[1];
            let db = c[p * 3 + 2] - sh[2];
            let d = (dr * dr + dg * dg + db * db).sqrt();
            al *= ((d - s.knockout + 0.06) / 0.06).clamp(0.0, 1.0);
        }
        let mut own = 0f32;
        for ch in 0..3 {
            own = own.max((c[p * 3 + ch] - sh[ch]).abs() / sh[ch].max(1.0 - sh[ch]));
        }
        if al >= 0.5 && own >= s.clip.max(s.shirt_cut) {
            for ch in 0..3 {
                px[ch] = (c[p * 3 + ch].clamp(0.0, 1.0) * 255.0).round_ties_even() as u8;
            }
            px[3] = 255;
        }
    });
}

/// the reference look: every channel screened, output limited to the 8 pure colours.
/// `Tone::Presisi`: each channel's dots cover the share of light that the design colour
/// over the shirt has in that channel (the pure colours are the full-light primaries),
/// so dots and shirt mix by light to the design
#[allow(clippy::too_many_arguments)]
fn render_pure(c: &[f32], a: &[f32], w: usize, h: usize, ox: usize, oy: usize, s: &Settings, ang: [f64; 3], o: &mut [u8]) {
    let n = w * h;
    let exact = s.tone == Tone::Presisi;
    let lt = light::light();
    match s.shirt {
        Shirt::Hitam => {
            let mut tone = vec![0f32; n * 3];
            tone.par_chunks_mut(3).enumerate().for_each(|(p, t)| {
                for ch in 0..3 {
                    t[ch] = c[p * 3 + ch] * a[p];
                }
                if t[0].max(t[1]).max(t[2]) < s.clip {
                    t.fill(0.0);
                }
            });
            // presisi: the light of the design over black; hard edges still found on the
            // design values (where the eye puts the edge)
            let edge_tone = (exact && s.edges).then(|| tone.clone());
            if exact {
                tone.par_iter_mut().for_each(|v| *v = lt.lin(*v));
            }
            let mut b = screen3(&tone, w, h, ox, oy, s, ang);
            if s.edges {
                sharp_edges(edge_tone.as_deref().unwrap_or(&tone), &mut b, w, h, s.dpi);
            }
            o.par_chunks_mut(4).enumerate().for_each(|(p, px)| {
                let al = b[p * 3] || b[p * 3 + 1] || b[p * 3 + 2];
                for ch in 0..3 {
                    px[ch] = if b[p * 3 + ch] && al { 255 } else { 0 };
                }
                px[3] = if al { 255 } else { 0 };
            });
        }
        Shirt::Putih | Shirt::Warna(_) => {
            let coloured = matches!(s.shirt, Shirt::Warna(_));
            let sh = match s.shirt {
                Shirt::Warna(rgb) => rgb,
                _ => [1.0; 3],
            };
            let sl = sh.map(|v| lt.lin(v));
            // coloured shirt: the design's opacity, shirt-like colours knocked out
            let opacity = |p: usize| -> f32 {
                if s.knockout > 0.0 {
                    let dr = c[p * 3] - sh[0];
                    let dg = c[p * 3 + 1] - sh[1];
                    let db = c[p * 3 + 2] - sh[2];
                    let d = (dr * dr + dg * dg + db * db).sqrt();
                    a[p] * ((d - s.knockout + 0.06) / 0.06).clamp(0.0, 1.0)
                } else {
                    a[p]
                }
            };
            // ink per channel (clipped) of the reference look
            let classic = |p: usize| -> [f32; 3] {
                let mut ink = [0f32; 3];
                for ch in 0..3 {
                    let i = p * 3 + ch;
                    ink[ch] = if coloured { (1.0 - c[i]) * 1.0 } else { (1.0 - c[i]) * a[p] };
                }
                if ink[0].max(ink[1]).max(ink[2]) < s.clip {
                    ink = [0.0; 3];
                }
                ink
            };
            // presisi, coloured shirt: the light of the design over the shirt (as the
            // screen blends it) and the share of opacity dots that can reach it (the
            // design's opacity, more where the shirt between the dots keeps the mix from
            // the colour, e.g. a dark fade on a light shirt)
            let target = |p: usize, op: f32| -> [f32; 3] { [0, 1, 2].map(|ch| lt.lin(op * c[p * 3 + ch] + (1.0 - op) * sh[ch])) };
            let op2: Vec<f32> = if exact && coloured {
                (0..n)
                    .into_par_iter()
                    .map(|p| {
                        let op = opacity(p);
                        op.max(light::reach(target(p, op), sl))
                    })
                    .collect()
            } else {
                Vec::new()
            };
            // presisi: the ink whose dots over white (white shirt / white underbase) mix
            // by light to the colour wanted inside the opacity dots
            let precise = |p: usize| -> [f32; 3] {
                if !coloured {
                    return classic(p).map(|v| 1.0 - lt.lin(1.0 - v));
                }
                let o2 = op2[p];
                if o2 <= 0.0 {
                    return [0.0; 3];
                }
                let t = target(p, opacity(p));
                let mut ink = [0f32; 3];
                for ch in 0..3 {
                    ink[ch] = 1.0 - ((t[ch] - (1.0 - o2) * sl[ch]) / o2).clamp(0.0, 1.0);
                }
                // nearly white dots print white (the reference clip, on the dot colour)
                if ink.iter().fold(0f32, |m, &v| m.max(1.0 - lt.srgb(1.0 - v))) < s.clip {
                    ink = [0.0; 3];
                }
                ink
            };
            // the K share and what is left for C, M, Y
            let split = |ink: [f32; 3]| -> ([f32; 3], f32) {
                let m = ink[0].min(ink[1]).min(ink[2]);
                let k = match s.k {
                    KMode::Off => 0.0,
                    KMode::Gcr => s.gcr * m,
                    KMode::Garis => {
                        if m > 0.9 {
                            m
                        } else {
                            0.0
                        }
                    }
                };
                let mut ip = [0f32; 3];
                for ch in 0..3 {
                    let v = (ink[ch] - k) / (1.0 - k).max(1e-3);
                    ip[ch] = v.clamp(0.0, 1.0);
                }
                (ip, k)
            };
            let mut kk = vec![0f32; n];
            let mut inkp = vec![0f32; n * 3];
            inkp.par_chunks_mut(3).zip(kk.par_iter_mut()).enumerate().for_each(|(p, (ip, kp))| {
                let (v, k) = split(if exact { precise(p) } else { classic(p) });
                ip.copy_from_slice(&v);
                *kp = k;
            });
            let (mut b, kb) = rayon::join(
                || screen3(&inkp, w, h, ox, oy, s, ang),
                || -> Vec<bool> {
                    if s.k != KMode::Off {
                        let grid = s.grid();
                        let kt = if s.calibrate {
                            calibrate_with(&kk, s.lpi, s.shape, s.dpi, [45.0; 3], grid, exact)
                        } else {
                            kk.clone()
                        };
                        let zone = s.hybrid.then(|| s.am_zone(45.0, grid));
                        channel_zone_at(&kt, w, h, ox, oy, s.dpi, s.lpi, 45.0, s.shape, grid, zone)
                    } else {
                        vec![false; n]
                    }
                },
            );
            if s.edges {
                // hard edges found on the design values (where the eye puts the edge)
                if exact {
                    let mut ek = vec![0f32; n * 3];
                    ek.par_chunks_mut(3).enumerate().for_each(|(p, ip)| ip.copy_from_slice(&split(classic(p)).0));
                    sharp_edges(&ek, &mut b, w, h, s.dpi);
                } else {
                    sharp_edges(&inkp, &mut b, w, h, s.dpi);
                }
            }
            let alpha: Vec<bool> = if coloured {
                if exact {
                    // the opacity dots on another part of the blue noise than FM colour
                    // dots (Pattern::Fm), so the two fall independently: on the same
                    // noise the colour dots would gather inside the opacity dots
                    let k = crate::dtf::mindot_px(s.dpi);
                    fm_bits_at(&op2, w, h, s.dpi, ox + 64 * k, oy + 37 * k)
                } else {
                    let op: Vec<f32> = if s.knockout > 0.0 { (0..n).into_par_iter().map(opacity).collect() } else { a.to_vec() };
                    fm_bits_at(&op, w, h, s.dpi, ox, oy)
                }
            } else {
                (0..n).into_par_iter().map(|p| b[p * 3] || b[p * 3 + 1] || b[p * 3 + 2] || kb[p]).collect()
            };
            o.par_chunks_mut(4).enumerate().for_each(|(p, px)| {
                for ch in 0..3 {
                    let on = !b[p * 3 + ch] && !kb[p];
                    px[ch] = if on && alpha[p] { 255 } else { 0 };
                }
                px[3] = if alpha[p] { 255 } else { 0 };
            });
        }
    }
}
