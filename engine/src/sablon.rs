//! Sablon (screen printing): colour separation of a prepared design into one film per
//! ink, the way garment separation software works (simulated process / index / spot),
//! with the white underbase and highlight white for dark shirts.
//!
//! The separation is computed from a print model instead of from colour channels:
//!
//! 1. `auto_inks`: the ink set. K-means in OKLab on the design colours (colours close to
//!    the shirt are left out: no ink there shows the shirt), each ink taken from the
//!    more saturated members of its cluster (an average of a cluster is duller than the
//!    colours it stands for, the main reason separations "lose colour"), a highlight
//!    white on dark shirts, print order light to dark, black next to last, highlight
//!    white last (as in Fresener / Separation Studio).
//! 2. `Model`: what a print looks like. Shirt, then the white underbase, then every ink in
//!    print order; a layer with coverage `c` and opacity `a` turns colour `C` into
//!    `(1 - c) C + c (a I + (1 - a) I C)`: the opaque part of the ink plus the light that
//!    comes through it from below (so a red without base on a black shirt is dark, on the
//!    base it is red). All in linear light.
//! 3. `solve`: for every colour of a 21^3 grid the coverages (underbase + inks) whose
//!    print is closest to that colour in OKLab (coordinate descent, a tiny ink cost
//!    keeps it from using inks that change nothing). Pixels interpolate the grid.
//!    This is what makes the base dense under saturated colours and decides where the
//!    highlight white goes: the model says where it is needed to reach the colour.
//! 4. Films: simulated process = every coverage screened as AM halftone, all films at
//!    one angle and LPI (elliptical dot by default, 55 LPI / 25 deg like common sim
//!    process setups); index = every pixel block gets exactly one ink by error
//!    diffusion; spot = the nearest ink, solid. The underbase is choked (`choke_mm`)
//!    so it never peeks out. Specks below the printable size are cleaned.
//! 5. `preview`: the print simulated from the real film bits with the same model, so the
//!    preview shows what the films will print, and `delta_e` measures how close that is
//!    to the design.
//!
//! Instead of `auto_inks` an ink set (`InkSet`: the basic colours + grey, a cheap set,
//! a dark / fire set) can be used, fitted to the shirt (`preset_inks`); inks that end
//! up printing almost nothing are dropped and the rest solved again (`drop_below`, one
//! screen less). Dot styles: one angle (dot on dot), rosette (an angle per film, dots
//! independent) and interlock (half of the colours on the inverted screen: their dots
//! sit between the others instead of on them).

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;

use rayon::prelude::*;
use serde::{Deserialize, Serialize};

use crate::dtf::{calibrate_cells, cell_dither, channel_at, clean_bits, minarea_px, mindot_px, printable_zone};
use crate::filters::{label, max_filter, min_filter};
use crate::render::{Settings, Shirt};
use crate::screen::{choose_grid, Shape};
use crate::Prepared;

/// how the inks are put on the films
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Method {
    /// simulated process: halftone films (photo-like designs)
    #[default]
    Simulasi,
    /// index: square pixels, one ink per pixel by error diffusion
    Index,
    /// spot: flat colours, every pixel the nearest ink (vector-like designs)
    Spot,
}

/// which inks when they are not given one by one
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum InkSet {
    /// chosen from the design colours (`auto_inks`)
    #[default]
    Auto,
    /// yellow, red, magenta, blue, cyan, green; grey on dark shirts, black on others
    Dasar,
    /// as `Dasar`, the grey printed before the underbase
    DasarAbuDulu,
    /// yellow, red, blue (black on light / coloured shirts)
    Hemat,
    /// gold, orange, red, maroon, grey: dark, fire, vintage designs
    Gelap,
    /// chosen from a catalogue of real inks (`SepSettings::palette`: a brand's colour
    /// chart, the standard Pantone screen-printing colours): the best `colors` of them
    /// for the design. With `Method::Spot`: each design colour gets one catalogue ink
    Katalog,
    /// four-colour process: yellow, magenta, cyan, black (transparent inks) at the
    /// standard angles (C 15, M 75, Y 0, K 45); underbase + highlight white on dark shirts
    Cmyk,
    /// lightness only: 1 ink (white on dark shirts, black on light ones) or up to 4
    /// greys (`colors`), the hue of the design is not matched
    Grayscale,
}

/// how the halftone films of simulated process are screened
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum DotStyle {
    /// every film at the same angle: dot on dot
    #[default]
    SatuSudut,
    /// a different angle per film (rosette): dots fall independently
    Roset,
    /// one angle, half of the colours (alternating by hue) on the inverted screen, so
    /// neighbouring colours print side by side instead of on top of each other
    Interlock,
}

/// one ink: colour (sRGB) and opacity over what is below. Plain plastisol on a black
/// shirt without underbase looks dark and dull: about 0.6 (black 0.9, white 0.85)
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Ink {
    pub rgb: [u8; 3],
    #[serde(default = "default_opacity")]
    pub opacity: f32,
    /// simulated process: this ink's halftone made this much denser (0.2 = +20 %),
    /// like "Boost Red" by hand
    #[serde(default)]
    pub boost: f32,
}

impl Ink {
    pub const fn new(rgb: [u8; 3], opacity: f32) -> Ink {
        Ink { rgb, opacity, boost: 0.0 }
    }
}

fn default_opacity() -> f32 {
    0.6
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct SepSettings {
    pub method: Method,
    /// number of inks when they are chosen automatically (highlight white included)
    pub colors: usize,
    /// the inks in print order (empty = `ink_set`)
    pub inks: Vec<Ink>,
    /// the ink set when `inks` is empty
    pub ink_set: InkSet,
    /// with `inks`: how many of them print before the underbase (e.g. a grey first)
    pub base_after: usize,
    /// white underbase: None = automatic (dark and coloured shirts)
    pub underbase: Option<bool>,
    /// the underbase is this much smaller than the inks on it (mm)
    pub choke_mm: f64,
    /// a highlight white ink (printed last) on dark shirts
    pub highlight: bool,
    pub lpi: f64,
    pub angle: f64,
    pub shape: Shape,
    pub dot_style: DotStyle,
    /// opacity of the (flashed) underbase white
    pub base_opacity: f32,
    /// the colour films (not the underbase, not the highlight white) grow this many
    /// pixels, so a slightly shifted screen leaves no gap or bare base at the edges
    pub expand_px: usize,
    /// inks printing on less than this share of the design (percent of its area) get
    /// no film: the others are solved again without them. 0 = keep all
    pub drop_below: f32,
    /// colours aimed at this much more saturated than the design (0.15 = +15 %
    /// chroma): prints often look calmer than the screen
    pub boost: f32,
    /// "hemat tinta" 0..1: every ink and the underbase get a price, so the solver
    /// leaves out ink that changes the colour only a little (less ink, softer print,
    /// cheaper), the way a hand separation keeps the base thin. 0 = colour first
    pub ink_saver: f32,
    /// "titik maksimum" 0.5..1: in a gradient no film prints more than this (a light
    /// gradient whose colour the inks cannot quite reach otherwise turns into a flat
    /// solid patch, base / ink at 100 %). Colours that are flat in the design (solid
    /// lettering, blocks) still print solid. 1 = off. Hand separations keep ~90 %
    pub max_dot: f32,
    /// on dark shirts the automatic inks are strong colours only (no pastel / cream ink):
    /// the white base and highlight make the light tones, the inks the hue, as in hand
    /// separations (a cream ink at ~100 % made flat patches in light skin and skulls)
    pub strong_inks: bool,
    /// the catalogue the inks are chosen from with `InkSet::Katalog` (sRGB). Metallic and
    /// fluorescent inks are left out by the caller (their screen colour is only a hint)
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub palette: Vec<[u8; 3]>,
    /// with `InkSet::Katalog`: colours used only where `palette` (a brand) has nothing
    /// close enough (the standard Pantone screen-print colours, bought or mixed). Each
    /// one must make the match clearly better (`EXTRA_COST`) than a brand ink
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub palette_extra: Vec<[u8; 3]>,
    /// spot colours printed solid on their own films (simulated / index method)
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub spots: Vec<SpotLayer>,
    /// angle of the white films (underbase and highlight white) when they should not
    /// share the colours' screen (e.g. 15 deg away, as in hand-made film separations:
    /// a shifted white screen gives no moire with the colours). None = the colour angle
    pub white_angle: Option<f64>,
}

impl Default for SepSettings {
    fn default() -> Self {
        SepSettings {
            method: Method::Simulasi,
            colors: 6,
            inks: Vec::new(),
            ink_set: InkSet::Auto,
            base_after: 0,
            underbase: None,
            choke_mm: 0.1,
            highlight: true,
            lpi: 55.0,
            angle: 25.0,
            shape: Shape::Elips,
            dot_style: DotStyle::SatuSudut,
            base_opacity: 0.85,
            expand_px: 0,
            drop_below: 0.3,
            boost: 0.0,
            ink_saver: 0.0,
            max_dot: 1.0,
            strong_inks: false,
            palette: Vec::new(),
            palette_extra: Vec::new(),
            spots: Vec::new(),
            white_angle: None,
        }
    }
}

impl SepSettings {
    /// errors in the settings (shown to the user)
    pub fn check(&self) -> Result<(), String> {
        if !(1..=MAX_INKS).contains(&self.colors) && self.inks.is_empty() {
            return Err(format!("jumlah warna harus 1 sampai {MAX_INKS}"));
        }
        if self.inks.len() > MAX_INKS {
            return Err(format!("maksimal {MAX_INKS} tinta"));
        }
        if self.inks.iter().any(|i| !(i.opacity.is_finite() && (0.05..=1.0).contains(&i.opacity))) {
            return Err("opasitas tinta harus 5 sampai 100 %".into());
        }
        if !(self.lpi.is_finite() && (10.0..=100.0).contains(&self.lpi)) {
            return Err("LPI film harus 10 sampai 100".into());
        }
        if !self.angle.is_finite() {
            return Err("sudut film tidak valid".into());
        }
        if !(self.choke_mm.is_finite() && (0.0..=2.0).contains(&self.choke_mm)) {
            return Err("choke underbase harus 0 sampai 2 mm".into());
        }
        if !(self.base_opacity.is_finite() && (0.3..=1.0).contains(&self.base_opacity)) {
            return Err("opasitas underbase harus 30 sampai 100 %".into());
        }
        if self.inks.iter().any(|i| !(i.boost.is_finite() && (0.0..=1.0).contains(&i.boost))) {
            return Err("boost tinta harus 0 sampai 100 %".into());
        }
        if self.base_after > self.inks.len() {
            return Err("posisi underbase tidak valid".into());
        }
        if self.expand_px > 20 {
            return Err("expand warna maksimal 20 px".into());
        }
        if !(self.drop_below.is_finite() && (0.0..=10.0).contains(&self.drop_below)) {
            return Err("batas film kosong harus 0 sampai 10 %".into());
        }
        if !(self.boost.is_finite() && (0.0..=0.5).contains(&self.boost)) {
            return Err("boost warna harus 0 sampai 50 %".into());
        }
        if !(self.ink_saver.is_finite() && (0.0..=1.0).contains(&self.ink_saver)) {
            return Err("hemat tinta harus 0 sampai 100 %".into());
        }
        if !(self.max_dot.is_finite() && (0.5..=1.0).contains(&self.max_dot)) {
            return Err("titik maksimum harus 50 sampai 100 %".into());
        }
        if self.white_angle.is_some_and(|a| !a.is_finite()) {
            return Err("sudut film putih tidak valid".into());
        }
        Ok(())
    }
}

/// most inks on one design (screens on a big automatic press, base excluded)
pub const MAX_INKS: usize = 12;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Role {
    Underbase,
    Ink,
    /// highlight white, printed last
    Highlight,
    /// a spot colour (`SepSettings::spots`): solid, on its own film
    Spot,
}

/// a spot colour in a simulated / index separation: the design pixels close to `rgb`
/// (or to one of `samples`, within `tol`, ΔE) print solid in `ink` (default `rgb`) on
/// their own film, on a solid underbase, and the other films leave them out. For logos
/// and lettering that must not be screened. `area`: only inside the "Lindungi teks"
/// mask. `range`: colour range only (every matching pixel, like Select > Color Range),
/// else only areas with a sharp edge. The spot brush (`Prepared::spot_edit`) adds and
/// removes pixels by hand
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SpotLayer {
    pub rgb: [u8; 3],
    /// more sample colours of the same spot (shift-click in a colour range)
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub samples: Vec<[u8; 3]>,
    #[serde(default)]
    pub range: bool,
    #[serde(default)]
    pub ink: Option<[u8; 3]>,
    #[serde(default = "default_spot_tol")]
    pub tol: f32,
    #[serde(default)]
    pub area: bool,
}

fn default_spot_tol() -> f32 {
    10.0
}

/// a film: which ink, and where it prints (packed bits, row major)
#[derive(Clone, Debug)]
pub struct Film {
    pub role: Role,
    pub ink: Ink,
    /// index into `Separation::inks` (None = the underbase)
    pub src: Option<usize>,
    /// screen angle of a halftone film (simulated process)
    pub angle: Option<f64>,
    /// interlock: dots on the inverted screen (between the others)
    pub inverted: bool,
    pub bits: Bits,
}

#[derive(Clone, Debug)]
pub struct Bits {
    pub w: usize,
    pub h: usize,
    data: Vec<u64>,
}

impl Bits {
    pub fn new(w: usize, h: usize) -> Bits {
        Bits { w, h, data: vec![0; (w * h).div_ceil(64)] }
    }
    #[inline]
    pub fn get(&self, p: usize) -> bool {
        self.data[p >> 6] >> (p & 63) & 1 == 1
    }
    #[inline]
    fn set(&mut self, p: usize, v: bool) {
        if v {
            self.data[p >> 6] |= 1 << (p & 63);
        } else {
            self.data[p >> 6] &= !(1 << (p & 63));
        }
    }
    /// share of the pixels that print
    pub fn coverage(&self) -> f32 {
        let n: u64 = self.data.iter().map(|x| x.count_ones() as u64).sum();
        n as f32 / (self.w * self.h).max(1) as f32
    }
    fn from_bools(v: &[bool], w: usize, h: usize) -> Bits {
        let mut b = Bits::new(w, h);
        for (p, &x) in v.iter().enumerate() {
            if x {
                b.set(p, true);
            }
        }
        b
    }
}

pub struct Separation {
    pub w: usize,
    pub h: usize,
    /// the ink set in print order, dropped inks included (`Film::src` points here)
    pub inks: Vec<Ink>,
    /// how many of `inks` print before the underbase
    pub base_after: usize,
    /// in print order: the underbase (usually first), the inks, highlight white last;
    /// dropped inks have no film
    pub films: Vec<Film>,
    /// the print simulated from the films (RGBA8, alpha 255 where anything prints)
    pub preview: Vec<u8>,
    /// mean colour difference (OKLab x 100, about Delta E) between the design and the
    /// simulated print, both averaged over one halftone cell, where the design prints
    pub delta_e: f32,
    /// flat colours of the design (logos, blocks): suggestions for spot layers
    pub flat_colors: Vec<[u8; 3]>,
}

// ---------------------------------------------------------------- colour

#[inline]
pub(crate) fn lin(c: f32) -> f32 {
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

#[inline]
fn gam(c: f32) -> f32 {
    let c = c.clamp(0.0, 1.0);
    if c <= 0.0031308 {
        c * 12.92
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    }
}

/// linear sRGB -> OKLab
#[inline]
pub(crate) fn oklab(c: [f32; 3]) -> [f32; 3] {
    let l = 0.412_221_46 * c[0] + 0.536_332_55 * c[1] + 0.051_445_995 * c[2];
    let m = 0.211_903_5 * c[0] + 0.680_699_5 * c[1] + 0.107_396_96 * c[2];
    let s = 0.088_302_46 * c[0] + 0.281_718_85 * c[1] + 0.629_978_7 * c[2];
    let (l, m, s) = (l.max(0.0).cbrt(), m.max(0.0).cbrt(), s.max(0.0).cbrt());
    [
        0.210_454_26 * l + 0.793_617_8 * m - 0.004_072_047 * s,
        1.977_998_5 * l - 2.428_592_2 * m + 0.450_593_7 * s,
        0.025_904_037 * l + 0.782_771_77 * m - 0.808_675_77 * s,
    ]
}

/// OKLab -> linear sRGB (may be out of gamut)
fn oklab_inv(c: [f32; 3]) -> [f32; 3] {
    let l = c[0] + 0.396_337_78 * c[1] + 0.215_803_76 * c[2];
    let m = c[0] - 0.105_561_346 * c[1] - 0.063_854_17 * c[2];
    let s = c[0] - 0.089_484_18 * c[1] - 1.291_485_5 * c[2];
    let (l, m, s) = (l * l * l, m * m * m, s * s * s);
    [
        4.076_741_7 * l - 3.307_711_6 * m + 0.230_969_94 * s,
        -1.268_438 * l + 2.609_757_4 * m - 0.341_319_38 * s,
        -0.004_196_086_3 * l - 0.703_418_6 * m + 1.707_614_7 * s,
    ]
}

/// `f32::total_cmp`'s order as an integer (and back)
#[inline]
fn order_key(v: f32) -> i32 {
    let b = v.to_bits() as i32;
    b ^ (((b >> 31) as u32) >> 1) as i32
}

#[inline]
fn from_order_key(k: i32) -> f32 {
    f32::from_bits((k ^ (((k >> 31) as u32) >> 1) as i32) as u32)
}

#[inline]
fn dist2(a: [f32; 3], b: [f32; 3]) -> f32 {
    (a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)
}

fn chroma(c: [f32; 3]) -> f32 {
    (c[1] * c[1] + c[2] * c[2]).sqrt()
}

/// sRGB 0..1 of an OKLab colour, chroma reduced until it is inside the gamut
fn to_srgb_in_gamut(c: [f32; 3]) -> [f32; 3] {
    let mut k = 1.0f32;
    for _ in 0..40 {
        let l = oklab_inv([c[0], c[1] * k, c[2] * k]);
        if l.iter().all(|&v| (-0.001..=1.001).contains(&v)) {
            return l.map(gam);
        }
        k *= 0.92;
    }
    oklab_inv([c[0], 0.0, 0.0]).map(gam)
}

fn u8c(v: f32) -> u8 {
    (v.clamp(0.0, 1.0) * 255.0).round() as u8
}

/// shirt colour (sRGB 0..1)
pub fn shirt_rgb(s: &Shirt) -> [f32; 3] {
    match s {
        Shirt::Hitam => [0.0; 3],
        Shirt::Putih => [1.0; 3],
        Shirt::Warna(c) => *c,
    }
}

/// does this shirt need a white underbase (dark and coloured shirts)?
pub fn needs_underbase(shirt: [f32; 3]) -> bool {
    oklab(shirt.map(lin))[0] < 0.85
}

// ---------------------------------------------------------------- print model

#[derive(Clone)]
struct Model {
    shirt: [f32; 3],
    base: Option<f32>,
    /// how many inks print before the base
    base_after: usize,
    inks: Vec<([f32; 3], f32)>,
    /// every film on the same screen (see `mix_dot`)
    dot_on_dot: bool,
    /// per ink: on the inverted screen (interlock)
    inv: Vec<bool>,
    /// chroma boost of the targets
    boost: f32,
    /// price per unit of ink coverage in the solver (see `cost`)
    ink_cost: f32,
    /// the white films (underbase, highlight `hl`) on their own screen: their dots fall
    /// independently of the colours' (which stay dot on dot among themselves)
    white_free: bool,
    /// index of the highlight white ink, if any
    hl: Option<usize>,
    /// with `white_free`: the two white films share their screen, so the highlight's
    /// dots sit on the base's (the precise tone; else the highlight counts as falling
    /// independently of the base, as the films never print it)
    whites_nested: bool,
    /// smallest coverage that prints (smaller dots are cleaned from the film): the
    /// model counts less as nothing, so the solver picks mixes that really print
    cmin: f32,
    /// the precise tone: largest coverage that prints with holes; more counts as solid
    /// (1 = off). A hole smaller than the smallest printable one fills with ink on the
    /// press, and the precise tone's films would print it as the smallest hole in a
    /// share of the cells: pinholes of base or bare shirt in a flat colour, for a
    /// shade of difference. A flat colour prints solid, as in a hand separation (see
    /// `round_holes`)
    cmax: f32,
    /// grayscale: only the lightness is matched
    gray: bool,
    /// the printed colour (linear) of every layer on or off, as `mix_dot` reads it (bit
    /// 0 the base, bit 1 + k ink k): built on first use, it depends only on the shirt,
    /// the base and the inks
    dots: OnceLock<Vec<[f32; 3]>>,
}

impl Model {
    fn new(shirt: [f32; 3], base: Option<f32>, inks: &[Ink], base_after: usize) -> Model {
        Model {
            shirt: shirt.map(lin),
            base,
            base_after: base_after.min(inks.len()),
            inks: inks.iter().map(|i| (i.rgb.map(|v| lin(v as f32 / 255.0)), i.opacity)).collect(),
            dot_on_dot: false,
            inv: vec![false; inks.len()],
            boost: 0.0,
            ink_cost: 2e-5,
            white_free: false,
            hl: None,
            whites_nested: false,
            cmin: 0.0,
            cmax: 1.0,
            gray: false,
            dots: OnceLock::new(),
        }
    }

    /// `print` with every layer on or off, for each of the combinations (see `dots`)
    fn dots(&self) -> &[[f32; 3]] {
        self.dots.get_or_init(|| (0..1usize << (1 + self.inks.len())).map(|p| self.print(|k| ((p >> k.map_or(0, |k| 1 + k)) & 1) as f32)).collect())
    }

    /// what the solver aims at for a design colour (sRGB 0..1): its OKLab, boosted
    #[inline]
    fn target(&self, c: [f32; 3]) -> [f32; 3] {
        let t = oklab(c.map(lin));
        let k = 1.0 + self.boost;
        [t[0], t[1] * k, t[2] * k]
    }

    /// the difference the solver minimises (grayscale: lightness only)
    #[inline]
    fn diff2(&self, p: [f32; 3], t: [f32; 3]) -> f32 {
        if self.gray {
            (p[0] - t[0]) * (p[0] - t[0])
        } else {
            dist2(p, t)
        }
    }

    #[inline]
    fn layer(col: &mut [f32; 3], ink: [f32; 3], cov: f32, op: f32) {
        if cov <= 0.0 {
            return;
        }
        for ch in 0..3 {
            let top = op * ink[ch] + (1.0 - op) * ink[ch] * col[ch];
            col[ch] = (1.0 - cov) * col[ch] + cov * top;
        }
    }

    /// every layer in print order (the base after `base_after` inks), `on(None)` = the
    /// base's coverage, `on(Some(k))` = ink k's
    #[inline]
    fn print(&self, on: impl Fn(Option<usize>) -> f32) -> [f32; 3] {
        let mut col = self.shirt;
        for (k, &(ink, op)) in self.inks.iter().enumerate() {
            if k == self.base_after {
                if let Some(a) = self.base {
                    Model::layer(&mut col, [1.0; 3], on(None), a);
                }
            }
            Model::layer(&mut col, ink, on(Some(k)), op);
        }
        if self.base_after >= self.inks.len() {
            if let Some(a) = self.base {
                Model::layer(&mut col, [1.0; 3], on(None), a);
            }
        }
        col
    }

    /// the average printed colour (linear) of one halftone cell when every film uses
    /// the same screen (one angle, LPI and dot shape, as in simulated process): a
    /// pixel prints every film whose coverage is above the screen's threshold there,
    /// so the dots of all films are centred on each other (dot on dot) and, over a
    /// cell, the thresholds are spread evenly over 0..1. Exact for that screen, where
    /// `mix` (dots falling independently) would be wrong as soon as inks are mixed.
    /// An inverted film (interlock) prints where the threshold is above 1 - coverage.
    fn mix_dot(&self, u: f32, c: &[f32]) -> [f32; 3] {
        let mut acc = [0f32; 3];
        let dots = self.dots();
        self.dot_parts(self.base.is_some().then(|| self.eff(u)), c, None, |w, on| {
            let col = dots[on];
            for ch in 0..3 {
                acc[ch] += w * col[ch];
            }
        });
        acc
    }

    /// `mix_dot` with the base not on the screen but fixed off ([0]) and on ([1]), one
    /// ink (`skip`, the highlight white on its own screen) left out: both in one pass
    fn mix_dot_pair(&self, c: &[f32], skip: Option<usize>) -> [[f32; 3]; 2] {
        let mut acc = [[0f32; 3]; 2];
        let dots = self.dots();
        self.dot_parts(None, c, skip, |w, on| {
            for (b, acc) in acc.iter_mut().enumerate() {
                let col = dots[on | b];
                for ch in 0..3 {
                    acc[ch] += w * col[ch];
                }
            }
        });
        acc
    }

    /// the screen's thresholds 0..1 in parts where the same layers print: `part(width,
    /// layers on)` in rising order (layers as `dots` numbers them; bit 0 the base, on
    /// the screen at coverage `u` if given, else left for the caller)
    #[inline]
    fn dot_parts(&self, u: Option<f32>, c: &[f32], skip: Option<usize>, mut part: impl FnMut(f32, usize)) {
        let n = c.len();
        assert!(n <= MAX_INKS);
        // each film's threshold (an inverted film prints where the screen is above
        // 1 - coverage), sorted in `f32::total_cmp` order as integers
        let mut thr = [0f32; MAX_INKS];
        let mut inv = 0usize;
        let mut keys = [0i32; MAX_INKS + 2];
        let mut nb = 0;
        if let Some(u) = u {
            keys[nb] = order_key(u);
            nb += 1;
        }
        for k in 0..n {
            let v = self.eff(c[k]);
            thr[k] = if self.inv[k] {
                inv |= 1 << k;
                1.0 - v
            } else {
                v
            };
            if Some(k) != skip {
                keys[nb] = order_key(thr[k]);
                nb += 1;
            }
        }
        keys[nb] = order_key(1.0);
        nb += 1;
        for i in 1..nb {
            let x = keys[i];
            let mut j = i;
            while j > 0 && keys[j - 1] > x {
                keys[j] = keys[j - 1];
                j -= 1;
            }
            keys[j] = x;
        }
        let keep = !skip.map_or(0, |k| 2usize << k);
        let mut a = 0f32;
        for &key in &keys[..nb] {
            let b = from_order_key(key);
            if b <= a {
                continue;
            }
            // thresholds in (a, b]: the same layers print over the whole interval
            let t = 0.5 * (a + b);
            let mut on = u.is_some_and(|u| u > t) as usize;
            for (k, &v) in thr[..n].iter().enumerate() {
                let up = if inv >> k & 1 == 1 { v < t } else { v > t };
                on |= (up as usize) << (1 + k);
            }
            part(b - a, on & keep);
            a = b;
        }
    }

    /// coverage as it prints: below the smallest printable dot nothing, past the
    /// smallest printable hole solid
    #[inline]
    fn eff(&self, v: f32) -> f32 {
        let v = v.clamp(0.0, 1.0);
        if v < self.cmin {
            0.0
        } else if v > self.cmax {
            1.0
        } else {
            v
        }
    }

    /// the average printed colour the solver aims at: `mix_dot` for one screen,
    /// else `mix`
    #[inline]
    fn avg(&self, u: f32, c: &[f32]) -> [f32; 3] {
        if self.white_free && self.whites_nested {
            return self.avg_whites(u, c);
        }
        if self.dot_on_dot && self.white_free {
            // white films on their own screen: the base dots fall independently of
            // the colour stack (exact average over base on / off); the highlight is
            // the last layer and a layer is linear in what is below, so it applies to
            // the average
            let [off, on] = self.mix_dot_pair(c, self.hl);
            let (a, b) = if self.base.is_some() { (on, off) } else { (off, off) };
            let uu = if self.base.is_some() { self.eff(u) } else { 0.0 };
            let mut col = [0f32; 3];
            for ch in 0..3 {
                col[ch] = uu * a[ch] + (1.0 - uu) * b[ch];
            }
            if let Some(h) = self.hl {
                let (ink, op) = self.inks[h];
                Model::layer(&mut col, ink, self.eff(c[h]), op);
            }
            col
        } else if self.dot_on_dot {
            self.mix_dot(u, c)
        } else {
            self.mix(u, c)
        }
    }

    /// `avg` with the white films (underbase, highlight white) on a screen of their own,
    /// dot on dot with each other and independent of the colours: over the white
    /// screen's thresholds base and highlight are on or off, and in each part the colours
    /// print as they do among themselves (one screen: `mix_dot`, else independent). The
    /// highlight is the last layer, and a layer is affine in what is below, so it applies
    /// to the colours' average of that part exactly
    fn avg_whites(&self, u: f32, c: &[f32]) -> [f32; 3] {
        let uu = if self.base.is_some() { self.eff(u) } else { 0.0 };
        let hh = self.hl.map_or(0.0, |k| self.eff(c[k]));
        let mut bp = [uu, hh, 1.0];
        bp.sort_by(|a, b| a.total_cmp(b));
        let mut acc = [0f32; 3];
        let mut a = 0f32;
        let stacks = self.dot_on_dot.then(|| self.mix_dot_pair(c, self.hl));
        for b in bp {
            if b <= a {
                continue;
            }
            let t = 0.5 * (a + b);
            let (base_on, hl_on) = (uu > t, hh > t);
            let mut col = if let Some(st) = &stacks {
                st[base_on as usize]
            } else {
                self.print(|k| match k {
                    None => base_on as u8 as f32,
                    Some(k) if Some(k) == self.hl => 0.0,
                    Some(k) => self.eff(c[k]),
                })
            };
            if let (true, Some(k)) = (hl_on, self.hl) {
                let (ink, op) = self.inks[k];
                Model::layer(&mut col, ink, 1.0, op);
            }
            for ch in 0..3 {
                acc[ch] += (b - a) * col[ch];
            }
            a = b;
        }
        acc
    }

    /// printed colour (linear) for underbase coverage `u` and ink coverages `c`, the
    /// dots of different films falling independently of each other
    #[inline]
    fn mix(&self, u: f32, c: &[f32]) -> [f32; 3] {
        if self.cmax < 1.0 {
            // the precise tone: a hole too small to print counts as solid here too
            let top = |v: f32| if v > self.cmax { 1.0 } else { v };
            return self.print(|k| match k {
                None => top(u),
                Some(k) => top(c[k]),
            });
        }
        self.print(|k| match k {
            None => u,
            Some(k) => c[k],
        })
    }
}

// ---------------------------------------------------------------- inks

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn unit(&mut self) -> f32 {
        (self.next() >> 40) as f32 / (1u64 << 24) as f32
    }
}

/// design colours this close to the shirt colour (OKLab) need no ink: the shirt shows
const NEAR_SHIRT: f32 = 0.12;

/// design colours at least this saturated (OKLab chroma) are accent candidates
const ACCENT_CHROMA: f32 = 0.06;

/// shirts darker than this (OKLab L: black, charcoal, very dark navy) are "the black"
const BLACK_SHIRT_L: f32 = 0.35;

/// on a dark shirt no automatic ink this close to the shirt colour (OKLab)
const NEAR_DARK_INK: f32 = 0.24;

/// the ink set for a design on `shirt` (sRGB 0..1): `n` inks in print order. Light
/// to dark, black next to last, the highlight white last (dark shirts, `highlight`).
pub fn auto_inks(p: &Prepared, shirt: [f32; 3], n: usize, highlight: bool) -> Vec<Ink> {
    auto_inks_with(p, shirt, n, highlight, false)
}

/// `auto_inks`; `strong`: on a dark shirt no pastel / cream inks (see
/// `SepSettings::strong_inks`)
pub fn auto_inks_with(p: &Prepared, shirt: [f32; 3], n: usize, highlight: bool, strong: bool) -> Vec<Ink> {
    let n = n.clamp(1, MAX_INKS);
    let sh = oklab(shirt.map(lin));
    let dark = needs_underbase(shirt);
    // design colours (OKLab), at most ~150k samples, not the shirt colour itself
    let px = p.w * p.h;
    let step = (px / 150_000).max(1);
    let mut s: Vec<[f32; 3]> = (0..px)
        .step_by(step)
        .filter(|&q| p.alpha[q] >= 0.5)
        .map(|q| oklab([p.rgb[q * 3], p.rgb[q * 3 + 1], p.rgb[q * 3 + 2]].map(lin)))
        .filter(|c| dist2(*c, sh) > NEAR_SHIRT * NEAR_SHIRT)
        .collect();
    if s.is_empty() {
        return Vec::new();
    }
    // highlight white: when the design has real whites on a dark shirt
    let whiteish = |c: &[f32; 3]| c[0] > 0.86 && chroma(*c) < 0.06;
    let use_white = dark && highlight && n >= 2 && s.iter().filter(|c| whiteish(c)).count() * 200 > s.len();
    if use_white {
        s.retain(|c| !whiteish(c));
        if s.is_empty() {
            // only white in the design (a white logo): the highlight white is the ink
            return vec![Ink::new([255, 255, 255], 0.85)];
        }
    }
    let k = if use_white { n - 1 } else { n }.min(s.len());
    // candidates: many clusters (purified), then the k inks that reach the design
    // colours best (alone, mixed with the shirt / white, or two inks mixed)
    let mut cand = kmeans_inks(&s, (k * 4).clamp(k, 32));
    // accent colours: the clusters above follow the bulk of a design, so a small but
    // saturated part (red lips in a muted green photo, little colour squares) is
    // averaged away into a grey-brown cluster. The saturated pixels are clustered on
    // their own and added as candidates (with their real share) when the clusters
    // have no saturated colour at all (a muted design); colourful designs keep theirs
    let muted = cand.iter().all(|(c, _)| chroma(*c) < ACCENT_CHROMA);
    let sat: Vec<[f32; 3]> = if muted { s.iter().copied().filter(|c| chroma(*c) >= ACCENT_CHROMA).collect() } else { Vec::new() };
    if sat.len() * 200 >= s.len() && sat.len() >= 20 {
        let share = sat.len() as f32 / s.len() as f32;
        for (c, w) in kmeans_inks(&sat, (k * 2).clamp(2, 12)) {
            if cand.iter().all(|(o, _)| dist2(*o, c) >= 0.04 * 0.04) {
                cand.push((c, w * share));
            }
        }
    }
    // on a black / very dark shirt the shirt itself is the black: a near-black ink only
    // darkens what the base made light, a screen and ink for almost nothing (hand
    // separations leave the base out there instead). On a coloured shirt (red, grey,
    // a mid blue) black lettering needs its black ink, so the rule does not apply
    if sh[0] < BLACK_SHIRT_L {
        let keep: Vec<([f32; 3], f32)> = cand
            .iter()
            .copied()
            .filter(|(c, _)| !blackish(*c) && dist2(*c, sh) > NEAR_DARK_INK * NEAR_DARK_INK)
            .filter(|(c, _)| !strong || !(c[0] > 0.82 && chroma(*c) < 0.13))
            .collect();
        if !keep.is_empty() {
            cand = keep;
        }
    }
    let mut inks: Vec<[f32; 3]> = if k == 0 { Vec::new() } else { pick_inks(&cand, k, sh, dark || sh[0] > 0.9) };
    // two inks that came out (almost) the same: one is enough; an ink (almost) the
    // shirt colour prints nothing new
    let mut i = 0;
    while i < inks.len() {
        if dist2(inks[i], sh) < NEAR_SHIRT * NEAR_SHIRT || inks[..i].iter().any(|o| dist2(*o, inks[i]) < 0.06 * 0.06) {
            inks.remove(i);
        } else {
            i += 1;
        }
    }
    let mut out: Vec<Ink> = inks
        .iter()
        .map(|c| {
            let rgb = to_srgb_in_gamut(*c);
            Ink::new(rgb.map(u8c), if blackish(*c) { 0.9 } else { default_opacity() })
        })
        .collect();
    print_order(&mut out);
    if use_white {
        out.push(Ink::new([255, 255, 255], 0.85));
    }
    out
}

/// the inks of a catalogue (`palette`, sRGB) for a design on `shirt`: `n` inks in print
/// order (the highlight white included, last). The design colours are clustered as for
/// `auto_inks` (with the accent colours of a muted design); the inks are the `n`
/// catalogue colours that reach those clusters best: for a simulated process alone, as
/// tints towards the shirt / white base or two of them mixed, for spot colours (`spot`)
/// each cluster by one ink printed solid. The ink colours are the catalogue's exactly,
/// so the films carry the name of a tin of ink that exists.
/// spot on a black shirt: muted inks darker than this (OKLab L) are not offered
const SPOT_DARK_L: f32 = 0.4;

/// an extra (non-brand) ink is chosen only when it makes the match this much better
/// (relative) than the best brand ink in its place, or than leaving the place as is
const EXTRA_MARGIN: f32 = 0.1;
/// an extra ink is offered only for a colour the brand does not have: no brand ink
/// closer than this (OKLab, about ΔE 8)
const EXTRA_GAP: f32 = 0.08;

pub fn catalog_inks(p: &Prepared, shirt: [f32; 3], n: usize, highlight: bool, palette: &[[u8; 3]], extra: &[[u8; 3]], spot: bool) -> Vec<Ink> {
    let n = n.clamp(1, MAX_INKS);
    let sh = oklab(shirt.map(lin));
    let dark = needs_underbase(shirt);
    let px = p.w * p.h;
    let step = (px / 150_000).max(1);
    let mut s: Vec<[f32; 3]> = (0..px)
        .step_by(step)
        .filter(|&q| p.alpha[q] >= 0.5)
        .map(|q| oklab([p.rgb[q * 3], p.rgb[q * 3 + 1], p.rgb[q * 3 + 2]].map(lin)))
        .filter(|c| dist2(*c, sh) > NEAR_SHIRT * NEAR_SHIRT)
        .collect();
    let lab_of = |c: [u8; 3]| oklab(c.map(|v| lin(v as f32 / 255.0)));
    let whiteish = |c: &[f32; 3]| c[0] > 0.86 && chroma(*c) < 0.06;
    // the white of the catalogue (its brightest neutral) for the highlight
    let white = palette.iter().copied().filter(|&c| whiteish(&lab_of(c))).max_by(|a, b| lab_of(*a)[0].total_cmp(&lab_of(*b)[0])).unwrap_or([255, 255, 255]);
    if s.is_empty() {
        return Vec::new();
    }
    let use_white = dark && highlight && n >= 2 && s.iter().filter(|c| whiteish(c)).count() * 200 > s.len();
    if use_white {
        s.retain(|c| !whiteish(c));
        if s.is_empty() {
            return vec![Ink::new(white, 0.85)];
        }
    }
    let k = if use_white { n - 1 } else { n };
    let targets = design_clusters(&s, k);
    // candidates: the catalogue without whites (the base / highlight make white),
    // without colours of (about) the shirt, and on a black shirt without near-blacks
    // (rgb, OKLab, extra): the brand first, so a colour in both stays a brand ink
    let mut cand: Vec<([u8; 3], [f32; 3], bool)> = palette
        .iter()
        .map(|&c| (c, lab_of(c), false))
        .chain(extra.iter().map(|&c| (c, lab_of(c), true)).filter(|(_, l, _)| palette.iter().all(|&b| dist2(lab_of(b), *l) > EXTRA_GAP * EXTRA_GAP)))
        .filter(|(_, l, _)| !whiteish(l) && dist2(*l, sh) > NEAR_SHIRT * NEAR_SHIRT)
        .filter(|(_, l, _)| !(sh[0] < BLACK_SHIRT_L && blackish(*l)))
        // spot on a black shirt: a solid dark, muted ink (navy, dark brown) only looks
        // like a stain next to the shirt; those design areas are left to the shirt.
        // Dark but strong inks (286 C blue, Reflex Blue) stay
        .filter(|(_, l, _)| !(spot && sh[0] < BLACK_SHIRT_L && l[0] < SPOT_DARK_L && chroma(*l) < 0.1))
        .collect();
    // one entry per colour, the brand one kept (stable sort: brand before extra)
    cand.sort_by(|a, b| a.0.cmp(&b.0).then(a.2.cmp(&b.2)));
    cand.dedup_by(|a, b| a.0 == b.0);
    let base_white = dark || sh[0] > 0.9;
    let err = |t: [f32; 3], set: &[[f32; 3]]| -> f32 {
        if spot {
            // one ink printed solid (on the base), or nothing (the shirt)
            set.iter().map(|&a| dist2(t, a)).fold(dist2(t, sh), f32::min).sqrt()
        } else {
            reach(t, set, sh, base_white)
        }
    };
    let total = |set: &[[f32; 3]]| -> f32 { targets.iter().map(|(t, w)| w.powf(0.6) * err(*t, set)).sum() };
    let score = |pick: &[usize]| -> f32 { total(&pick.iter().map(|&i| cand[i].1).collect::<Vec<_>>()) };
    // the best candidate for a place (`with(i)` = the pick with candidate i there): the
    // best brand ink, unless an extra ink is clearly better than it and than `now`
    let choose = |with: &dyn Fn(usize) -> Vec<usize>, pick: &[usize], now: f32| -> Option<(f32, usize)> {
        let best = |extra: bool| {
            (0..cand.len())
                .filter(|&i| cand[i].2 == extra && !pick.contains(&i))
                .map(|i| (score(&with(i)), i))
                .min_by(|a, b| a.0.total_cmp(&b.0))
        };
        let b = best(false);
        match (b, best(true)) {
            (b, Some(e)) if e.0 < b.map_or(now, |b| b.0.min(now)) * (1.0 - EXTRA_MARGIN) => Some(e),
            (Some(b), _) => Some(b),
            (None, e) => e.filter(|e| e.0 < now * (1.0 - EXTRA_MARGIN)),
        }
    };
    let k = k.min(cand.len());
    let mut pick: Vec<usize> = Vec::new();
    while pick.len() < k {
        let now = score(&pick);
        let best = choose(&|i| [pick.as_slice(), &[i]].concat(), &pick, if pick.is_empty() { f32::INFINITY } else { now });
        match best {
            // an ink that changes (almost) nothing (under 1 % better) is not worth a screen
            Some((v, i)) if pick.is_empty() || v < now * 0.99 - 1e-4 => pick.push(i),
            _ => break,
        }
    }
    for _ in 0..3 {
        let mut better = false;
        for j in 0..pick.len() {
            let now = score(&pick);
            let alt = choose(
                &|i| {
                    let mut p2 = pick.clone();
                    p2[j] = i;
                    p2
                },
                &pick,
                now,
            );
            if let Some((v, i)) = alt {
                if v < now - 1e-6 {
                    pick[j] = i;
                    better = true;
                }
            }
        }
        if !better {
            break;
        }
    }
    let mut out: Vec<Ink> = pick.iter().map(|&i| Ink::new(cand[i].0, if blackish(cand[i].1) { 0.9 } else { default_opacity() })).collect();
    print_order(&mut out);
    if use_white {
        out.push(Ink::new(white, 0.85));
    }
    out
}

/// the design colours as weighted clusters (OKLab, share): `k * 4` k-means clusters
/// following the bulk, plus the accent colours of a muted design (see `auto_inks`)
fn design_clusters(s: &[[f32; 3]], k: usize) -> Vec<([f32; 3], f32)> {
    let mut cand = kmeans_inks(s, (k * 4).clamp(k.max(1), 32));
    let muted = cand.iter().all(|(c, _)| chroma(*c) < ACCENT_CHROMA);
    let sat: Vec<[f32; 3]> = if muted { s.iter().copied().filter(|c| chroma(*c) >= ACCENT_CHROMA).collect() } else { Vec::new() };
    if sat.len() * 200 >= s.len() && sat.len() >= 20 {
        let share = sat.len() as f32 / s.len() as f32;
        for (c, w) in kmeans_inks(&sat, (k * 2).clamp(2, 12)) {
            if cand.iter().all(|(o, _)| dist2(*o, c) >= 0.04 * 0.04) {
                cand.push((c, w * share));
            }
        }
    }
    cand
}

/// a near-black ink (OKLab)
fn blackish(c: [f32; 3]) -> bool {
    c[0] < 0.3 && chroma(c) < 0.05
}

fn ink_lab(i: &Ink) -> [f32; 3] {
    oklab(i.rgb.map(|v| lin(v as f32 / 255.0)))
}

/// light to dark, black last
fn print_order(inks: &mut [Ink]) {
    inks.sort_by(|a, b| {
        let (a, b) = (ink_lab(a), ink_lab(b));
        (blackish(a), -a[0]).partial_cmp(&(blackish(b), -b[0])).unwrap_or(std::cmp::Ordering::Equal)
    });
}

const KUNING: [u8; 3] = [255, 212, 0];
const MERAH: [u8; 3] = [226, 30, 38];
const MAGENTA: [u8; 3] = [214, 22, 128];
const BIRU: [u8; 3] = [30, 70, 180];
const CYAN: [u8; 3] = [0, 160, 222];
const HIJAU: [u8; 3] = [20, 150, 70];
const ABU: [u8; 3] = [140, 140, 140];
const HITAM: [u8; 3] = [20, 20, 20];
const EMAS: [u8; 3] = [240, 175, 30];
const ORANYE: [u8; 3] = [235, 100, 25];
const MERAH_API: [u8; 3] = [205, 30, 30];
const MARUN: [u8; 3] = [110, 20, 25];

/// the inks of a fixed set for `shirt` (sRGB 0..1), in print order, and how many of
/// them print before the underbase. Fitted to the shirt: grey on dark shirts, black on
/// light and coloured ones, the highlight white only with an underbase, no ink of
/// (about) the shirt colour.
pub fn preset_inks(set: InkSet, shirt: [f32; 3], highlight: bool) -> (Vec<Ink>, usize) {
    let sh = oklab(shirt.map(lin));
    let base = needs_underbase(shirt);
    let dark = sh[0] < 0.45;
    let mut rgb: Vec<[u8; 3]> = match set {
        InkSet::Auto | InkSet::Katalog | InkSet::Cmyk | InkSet::Grayscale => return (Vec::new(), 0),
        InkSet::Dasar | InkSet::DasarAbuDulu => vec![KUNING, MERAH, MAGENTA, BIRU, CYAN, HIJAU],
        InkSet::Hemat => vec![KUNING, MERAH, BIRU],
        InkSet::Gelap => vec![EMAS, ORANYE, MERAH_API, MARUN],
    };
    if dark && set != InkSet::Hemat {
        rgb.push(ABU);
    }
    if !dark {
        rgb.push(HITAM);
    }
    let mut inks: Vec<Ink> = rgb
        .into_iter()
        .map(|c| Ink::new(c, if c == HITAM { 0.9 } else { default_opacity() }))
        .filter(|i| dist2(ink_lab(i), sh) > NEAR_SHIRT * NEAR_SHIRT)
        .collect();
    print_order(&mut inks);
    let mut base_after = 0;
    if set == InkSet::DasarAbuDulu && base {
        if let Some(g) = inks.iter().position(|i| i.rgb == ABU) {
            let g = inks.remove(g);
            inks.insert(0, g);
            base_after = 1;
        }
    }
    if base && highlight {
        inks.push(Ink::new([255, 255, 255], 0.85));
    }
    (inks, base_after)
}

/// distance from `p` to the segment a-b (OKLab)
fn seg_dist(p: [f32; 3], a: [f32; 3], b: [f32; 3]) -> f32 {
    let ab = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
    let l2 = ab[0] * ab[0] + ab[1] * ab[1] + ab[2] * ab[2];
    let t = if l2 > 0.0 { (((p[0] - a[0]) * ab[0] + (p[1] - a[1]) * ab[1] + (p[2] - a[2]) * ab[2]) / l2).clamp(0.0, 1.0) } else { 0.0 };
    dist2(p, [a[0] + t * ab[0], a[1] + t * ab[1], a[2] + t * ab[2]]).sqrt()
}

/// how far colour `c` is from what inks `set` can print: one ink alone, its tints
/// towards the shirt and (with a white underbase / white shirt) towards white, or two
/// inks mixed
fn reach(c: [f32; 3], set: &[[f32; 3]], shirt: [f32; 3], white: bool) -> f32 {
    let wt = [1.0, 0.0, 0.0];
    let mut d = dist2(c, shirt).sqrt();
    for (i, &a) in set.iter().enumerate() {
        d = d.min(seg_dist(c, shirt, a));
        if white {
            d = d.min(seg_dist(c, a, wt));
        }
        for &b in &set[i + 1..] {
            d = d.min(seg_dist(c, a, b));
        }
    }
    d
}

/// `k` of the weighted candidates (colour, share) that reach all of them best: greedy,
/// then swaps while that helps. Small shares count more than their size (a small blue
/// part of a design still needs its ink).
fn pick_inks(cand: &[([f32; 3], f32)], k: usize, shirt: [f32; 3], white: bool) -> Vec<[f32; 3]> {
    let total = |set: &[[f32; 3]]| -> f32 { cand.iter().map(|(c, w)| w.powf(0.6) * reach(*c, set, shirt, white)).sum() };
    let mut set: Vec<[f32; 3]> = Vec::new();
    let k = k.min(cand.len());
    while set.len() < k {
        let best = cand
            .iter()
            .filter(|(c, _)| set.iter().all(|o| dist2(*o, *c) >= 0.06 * 0.06))
            .map(|(c, _)| {
                let mut s2 = set.clone();
                s2.push(*c);
                (total(&s2), *c)
            })
            .min_by(|a, b| a.0.total_cmp(&b.0));
        match best {
            Some((_, c)) => set.push(c),
            None => break,
        }
    }
    for _ in 0..3 {
        let mut better = false;
        for i in 0..set.len() {
            let now = total(&set);
            let alt = cand
                .iter()
                .filter(|(c, _)| !set.contains(c))
                .map(|(c, _)| {
                    let mut s2 = set.clone();
                    s2[i] = *c;
                    (total(&s2), *c)
                })
                .min_by(|a, b| a.0.total_cmp(&b.0));
            if let Some((v, c)) = alt {
                if v < now - 1e-6 {
                    set[i] = c;
                    better = true;
                }
            }
        }
        if !better {
            break;
        }
    }
    set
}

/// k cluster colours with their share of the samples: k-means (deterministic
/// k-means++ start), each cluster represented by its more saturated members (the
/// ink, not the average of its tints)
fn kmeans_inks(s: &[[f32; 3]], k: usize) -> Vec<([f32; 3], f32)> {
    let mut rng = Rng(0x9e37_79b9_7f4a_7c15);
    let mut cent = vec![s[(rng.next() % s.len() as u64) as usize]];
    let mut d: Vec<f32> = s.iter().map(|c| dist2(*c, cent[0])).collect();
    while cent.len() < k {
        let tot: f32 = d.iter().sum();
        if tot <= 0.0 {
            break;
        }
        let mut r = rng.unit() * tot;
        let mut pick = s.len() - 1;
        for (i, &v) in d.iter().enumerate() {
            r -= v;
            if r <= 0.0 {
                pick = i;
                break;
            }
        }
        cent.push(s[pick]);
        for (i, c) in s.iter().enumerate() {
            d[i] = d[i].min(dist2(*c, s[pick]));
        }
    }
    let mut asg = vec![0usize; s.len()];
    for _ in 0..20 {
        asg.par_iter_mut().zip(s.par_iter()).for_each(|(a, c)| {
            *a = (0..cent.len()).min_by(|&i, &j| dist2(*c, cent[i]).total_cmp(&dist2(*c, cent[j]))).unwrap_or(0);
        });
        let mut sum = vec![[0f64; 4]; cent.len()];
        for (c, &a) in s.iter().zip(&asg) {
            for ch in 0..3 {
                sum[a][ch] += c[ch] as f64;
            }
            sum[a][3] += 1.0;
        }
        let mut moved = 0f32;
        for (i, t) in sum.iter().enumerate() {
            if t[3] > 0.0 {
                let c = [(t[0] / t[3]) as f32, (t[1] / t[3]) as f32, (t[2] / t[3]) as f32];
                moved = moved.max(dist2(c, cent[i]));
                cent[i] = c;
            }
        }
        if moved < 1e-8 {
            break;
        }
    }
    // the ink of a cluster: the mean of its most saturated fifth (neutral clusters:
    // their mean)
    (0..cent.len())
        .map(|i| {
            let mut m: Vec<[f32; 3]> = s.iter().zip(&asg).filter(|(_, &a)| a == i).map(|(c, _)| *c).collect();
            let share = m.len() as f32 / s.len() as f32;
            if m.len() < 5 || chroma(cent[i]) < 0.04 {
                return (cent[i], share);
            }
            m.sort_by(|a, b| chroma(*b).total_cmp(&chroma(*a)));
            let top = &m[..(m.len() / 5).max(1)];
            let mut c = [0f32; 3];
            for t in top {
                for ch in 0..3 {
                    c[ch] += t[ch] / top.len() as f32;
                }
            }
            // keep the cluster's lightness: only the colour gets purer
            ([cent[i][0], c[1], c[2]], share)
        })
        .filter(|(_, share)| *share > 0.0)
        .collect()
}

// ---------------------------------------------------------------- solving

const GRID: usize = 21;

/// coverages (underbase first, then the inks) for every colour of a GRID^3 sRGB grid
struct Lut {
    vars: usize,
    v: Vec<f32>,
}

impl Lut {
    fn build(m: &Model) -> Lut {
        let vars = 1 + m.inks.len();
        let g = GRID;
        let slabs: Vec<Vec<f32>> = (0..g)
            .into_par_iter()
            .map(|i| {
                let mut out = Vec::with_capacity(g * g * vars);
                let mut warm = vec![0f32; vars];
                for j in 0..g {
                    for k in 0..g {
                        let srgb = [i, j, k].map(|t| t as f32 / (g - 1) as f32);
                        let x = solve(m, m.target(srgb), &warm);
                        out.extend_from_slice(&x);
                        warm = x;
                    }
                }
                out
            })
            .collect();
        Lut { vars, v: slabs.concat() }
    }

    /// coverages for an sRGB colour (trilinear)
    fn at(&self, c: [f32; 3], out: &mut [f32]) {
        let g = (GRID - 1) as f32;
        let f = c.map(|v| (v.clamp(0.0, 1.0) * g).min(g - 1e-4));
        let i = f.map(|v| v.floor() as usize);
        let t = [f[0] - i[0] as f32, f[1] - i[1] as f32, f[2] - i[2] as f32];
        out.iter_mut().for_each(|o| *o = 0.0);
        for corner in 0..8 {
            let (a, b, d) = (corner & 1, corner >> 1 & 1, corner >> 2 & 1);
            let wgt = (if a == 1 { t[0] } else { 1.0 - t[0] }) * (if b == 1 { t[1] } else { 1.0 - t[1] }) * (if d == 1 { t[2] } else { 1.0 - t[2] });
            if wgt == 0.0 {
                continue;
            }
            let q = (((i[0] + a) * GRID + i[1] + b) * GRID + i[2] + d) * self.vars;
            for (o, v) in out.iter_mut().zip(&self.v[q..q + self.vars]) {
                *o += wgt * v;
            }
        }
    }
}

/// coverages for the colours that are really in the design, 7 bits per channel (steps
/// of 2/255, finer than the ~30 tone levels of a 55 LPI cell): the coarse grid value
/// refined for each of those colours, used as it is. Interpolating solutions is not
/// safe with one screen: the order of the coverages decides which ink shows (dot on
/// dot), so between two good solutions that order differently an interpolated one can
/// open a ring of bare underbase (a light band in a gradient).
struct Exact {
    vars: usize,
    /// per 7-bit colour: index into `v` + 1 (0 = not in the design)
    slot: Vec<u32>,
    v: Vec<f32>,
}

impl Exact {
    fn key(c: [f32; 3]) -> usize {
        let q = |v: f32| ((v.clamp(0.0, 1.0) * 127.0).round() as usize).min(127);
        (q(c[0]) << 14) | (q(c[1]) << 7) | q(c[2])
    }

    fn build(p: &Prepared, alpha: &[f32], m: &Model, lut: &Lut) -> Exact {
        let vars = lut.vars;
        let used: Vec<AtomicBool> = (0..1usize << 21).into_par_iter().map(|_| AtomicBool::new(false)).collect();
        (0..p.w * p.h).into_par_iter().for_each(|q| {
            if alpha[q] > 0.0 {
                used[Exact::key([p.rgb[q * 3], p.rgb[q * 3 + 1], p.rgb[q * 3 + 2]])].store(true, Ordering::Relaxed);
            }
        });
        let keys: Vec<usize> = (0..1usize << 21).into_par_iter().filter(|&k| used[k].load(Ordering::Relaxed)).collect();
        // the precise tone: solved as if every hole printed, then rounded
        let mc = Model { cmax: 1.0, ..m.clone() };
        let sols: Vec<Vec<f32>> = keys
            .par_iter()
            .map(|&k| {
                let c = [(k >> 14) & 127, (k >> 7) & 127, k & 127].map(|v| v as f32 / 127.0);
                let mut x = vec![0f32; vars];
                lut.at(c, &mut x);
                let x = refine(&mc, m.target(c), x);
                if m.cmax < 1.0 {
                    round_holes(m, m.target(c), x)
                } else {
                    x
                }
            })
            .collect();
        let mut slot = vec![0u32; 1 << 21];
        for (i, &k) in keys.iter().enumerate() {
            slot[k] = i as u32 + 1;
        }
        Exact { vars, slot, v: sols.concat() }
    }

    fn at(&self, c: [f32; 3], out: &mut [f32]) {
        let s = self.slot[Exact::key(c)] as usize;
        if s == 0 {
            out.iter_mut().for_each(|o| *o = 0.0);
        } else {
            out.copy_from_slice(&self.v[(s - 1) * self.vars..s * self.vars]);
        }
    }
}

/// golden-section minimum of `f` on [0, 1] (the ends included)
fn golden01(mut f: impl FnMut(f32) -> f32) -> f32 {
    const R: f32 = 0.618_034;
    let (mut lo, mut hi) = (0f32, 1f32);
    let (mut c1, mut c2) = (hi - R * (hi - lo), lo + R * (hi - lo));
    let (mut f1, mut f2) = (f(c1), f(c2));
    for _ in 0..18 {
        if f1 < f2 {
            hi = c2;
            c2 = c1;
            f2 = f1;
            c1 = hi - R * (hi - lo);
            f1 = f(c1);
        } else {
            lo = c1;
            c1 = c2;
            f1 = f2;
            c2 = lo + R * (hi - lo);
            f2 = f(c2);
        }
    }
    let mid = 0.5 * (lo + hi);
    let mut best = (f(mid), mid);
    for q in [0.0, 1.0] {
        let v = f(q);
        if v < best.0 {
            best = (v, q);
        }
    }
    best.1
}

/// the precise tone's coverage scales of a design colour `c` (sRGB) at opacity `a`, for
/// the white films (underbase, highlight white) and for the colour inks, given the
/// colour's coverages `x` (underbase first). The print should be the design over the
/// shirt as the screen shows it, blended on sRGB values like the design program and the
/// source image: 50 % white on a black shirt is sRGB 128, i.e. ~21 % white dots, while
/// 50 % dots look like sRGB 188 (a fade or soft edge printed much lighter than
/// designed). One screen (dot on dot): the coverages times q print the light mix of q of
/// the colour and 1 - q bare shirt, so one scale is exact. Otherwise (rosette, white
/// films on their own angle) the white dots fall independently of the colours' and would
/// peek out as white specks in a fade on a dark shirt: the whites get their own scale
/// (they fall off faster, as in hand separations), both found with the print model
fn fade_scales(m: &Model, sh: [f32; 3], c: [f32; 3], a: f32, x: &[f32]) -> [f32; 2] {
    if a >= 1.0 {
        return [1.0; 2];
    }
    if a <= 0.0 {
        return [0.0; 2];
    }
    let t = m.target([0, 1, 2].map(|ch| a * c[ch] + (1.0 - a) * sh[ch]));
    let s = m.shirt;
    let pr = m.avg(x[0], &x[1..]);
    let d = [pr[0] - s[0], pr[1] - s[1], pr[2] - s[2]];
    let q = golden01(|q| m.diff2(oklab([s[0] + q * d[0], s[1] + q * d[1], s[2] + q * d[2]]), t));
    if m.dot_on_dot && !m.white_free {
        return [q; 2];
    }
    let mut y = x.to_vec();
    let e = |y: &mut Vec<f32>, qw: f32, qi: f32| {
        y[0] = qw * x[0];
        for k in 0..x.len() - 1 {
            y[1 + k] = if Some(k) == m.hl { qw } else { qi } * x[1 + k];
        }
        m.diff2(oklab(m.avg(y[0], &y[1..])), t)
    };
    let (mut qw, mut qi) = (q, q);
    for _ in 0..3 {
        qw = golden01(|v| e(&mut y, v, qi));
        qi = golden01(|v| e(&mut y, qw, v));
    }
    // never worse than the one scale
    if e(&mut y, qw, qi) <= e(&mut y, q, q) {
        [qw, qi]
    } else {
        [q; 2]
    }
}

/// `fade_scales` for every (colour, opacity) of the design's semi-transparent pixels:
/// colour as the `Exact` key (7 bits a channel), opacity in steps of 1/255
struct FadeScales {
    /// sorted codes: key << 8 | opacity
    codes: Vec<u32>,
    scales: Vec<[f32; 2]>,
}

impl FadeScales {
    fn code(c: [f32; 3], a: f32) -> Option<u32> {
        let a8 = (a.clamp(0.0, 1.0) * 255.0).round() as u32;
        (a8 > 0 && a8 < 255).then(|| (Exact::key(c) as u32) << 8 | a8)
    }

    fn build(p: &Prepared, alpha: &[f32], m: &Model, exact: &Exact, sh: [f32; 3]) -> FadeScales {
        // the distinct codes, deduplicated as they are gathered (a big soft-edged print
        // has millions of semi-transparent pixels but few distinct codes)
        let tidy = |mut v: Vec<u32>| {
            v.sort_unstable();
            v.dedup();
            v
        };
        let codes: Vec<u32> = (0..p.h)
            .into_par_iter()
            .fold(Vec::new, |mut acc, y| {
                for q in y * p.w..(y + 1) * p.w {
                    let a = alpha[q];
                    if a > 0.0 && a < 1.0 {
                        if let Some(k) = FadeScales::code([p.rgb[q * 3], p.rgb[q * 3 + 1], p.rgb[q * 3 + 2]], a) {
                            acc.push(k);
                        }
                    }
                }
                if acc.len() > 1 << 16 {
                    acc = tidy(acc);
                }
                acc
            })
            .map(tidy)
            .reduce(Vec::new, |mut a, b| {
                a.extend(b);
                tidy(a)
            });
        // the films print every coverage (the smallest dot in a share of the cells),
        // so a fade is judged without the smallest-dot and smallest-hole limits
        let mf = Model { cmin: 0.0, cmax: 1.0, ..m.clone() };
        let scales = codes
            .par_iter()
            .map_init(
                || vec![0f32; exact.vars],
                |x, &k| {
                    let key = (k >> 8) as usize;
                    let c = [(key >> 14) & 127, (key >> 7) & 127, key & 127].map(|v| v as f32 / 127.0);
                    exact.at(c, x);
                    fade_scales(&mf, sh, c, (k & 255) as f32 / 255.0, x)
                },
            )
            .collect();
        FadeScales { codes, scales }
    }

    /// the coverage scales (white films, colour inks) of colour `c` at opacity `a`
    fn at(&self, c: [f32; 3], a: f32) -> [f32; 2] {
        if a >= 1.0 {
            return [1.0; 2];
        }
        match FadeScales::code(c, a) {
            Some(k) => self.codes.binary_search(&k).map_or([a; 2], |i| self.scales[i]),
            None => [(a >= 0.5) as u8 as f32; 2],
        }
    }
}

/// the precise tone: a coverage past the smallest printable hole prints solid
/// (`Model::cmax`). The mix is found as if such holes printed; each coverage between
/// then goes up to solid, or down to the smallest hole where that prints closer, the
/// other coverages are refined to make up for it, and all are kept as they print.
/// Solved with the step from the start, coordinate descent stalled just below it: a
/// flat blue printed as 87 % blue over 90 % base (black and white specks in every
/// cell) instead of solid. Without the refining, the dark shading of photos on a
/// white shirt printed further off than with every hole printed; with it, closer
fn round_holes(m: &Model, t: [f32; 3], mut x: Vec<f32>) -> Vec<f32> {
    let zone: Vec<usize> = (0..x.len()).filter(|&v| x[v] > m.cmax && x[v] < 1.0).collect();
    if zone.is_empty() {
        return x;
    }
    for &v in &zone {
        x[v] = 1.0;
    }
    let mut f = cost(m, &x, t);
    for &v in &zone {
        x[v] = m.cmax;
        let g = cost(m, &x, t);
        if g < f {
            f = g;
        } else {
            x[v] = 1.0;
        }
    }
    let mut x = refine(m, t, x);
    for v in x.iter_mut() {
        if *v > m.cmax {
            *v = 1.0;
        }
    }
    x
}

/// a few coordinate-descent sweeps from `x` (see `solve`)
fn refine(m: &Model, t: [f32; 3], mut x: Vec<f32>) -> Vec<f32> {
    let has_base = m.base.is_some();
    if !has_base {
        x[0] = 0.0;
    }
    let mut f = cost(m, &x, t);
    for _ in 0..4 {
        let f0 = f;
        for v in 0..x.len() {
            if v == 0 && !has_base {
                continue;
            }
            let old = x[v];
            let mut eval = |val: f32| {
                x[v] = val;
                let c = cost(m, &x, t);
                x[v] = old;
                c
            };
            let (mut a, mut b) = (0f32, 1f32);
            const R: f32 = 0.618_034;
            let (mut c1, mut c2) = (b - R * (b - a), a + R * (b - a));
            let (mut f1, mut f2) = (eval(c1), eval(c2));
            for _ in 0..12 {
                if f1 < f2 {
                    b = c2;
                    c2 = c1;
                    f2 = f1;
                    c1 = b - R * (b - a);
                    f1 = eval(c1);
                } else {
                    a = c1;
                    c1 = c2;
                    f1 = f2;
                    c2 = a + R * (b - a);
                    f2 = eval(c2);
                }
            }
            let mid = 0.5 * (a + b);
            let mut best = (f, old);
            for cand in [mid, 0.0, 1.0] {
                let c = eval(cand);
                if c < best.0 {
                    best = (c, cand);
                }
            }
            x[v] = best.1;
            f = best.0;
        }
        if f0 - f < 1e-7 {
            break;
        }
    }
    x
}

/// cost of coverages `x` (underbase, inks) for target `t` (OKLab)
#[inline]
fn cost(m: &Model, x: &[f32], t: [f32; 3]) -> f32 {
    let p = oklab(m.avg(x[0], &x[1..]));
    // a tiny price for ink keeps unneeded inks (and base) at zero
    let ink: f32 = x[1..].iter().sum::<f32>() + 0.5 * x[0];
    m.diff2(p, t) + m.ink_cost * ink
}

/// coverages whose print is closest to `t`: coordinate descent with golden section
/// line searches, from several starts (nothing, the previous grid colour, the best
/// single ink on full base)
fn solve(m: &Model, t: [f32; 3], warm: &[f32]) -> Vec<f32> {
    let vars = 1 + m.inks.len();
    let has_base = m.base.is_some();
    let mut starts = vec![vec![0f32; vars], warm.to_vec()];
    for k in 0..m.inks.len() {
        let mut x = vec![0f32; vars];
        x[0] = if has_base { 1.0 } else { 0.0 };
        x[1 + k] = 1.0;
        starts.push(x);
    }
    // keep the three most promising starts
    starts.sort_by(|a, b| cost(m, a, t).total_cmp(&cost(m, b, t)));
    starts.truncate(3);
    let mut best: Option<(f32, Vec<f32>)> = None;
    for mut x in starts {
        if !has_base {
            x[0] = 0.0;
        }
        let mut f = cost(m, &x, t);
        for _ in 0..10 {
            let f0 = f;
            for v in 0..vars {
                if v == 0 && !has_base {
                    continue;
                }
                let line = |val: f32, x: &mut Vec<f32>| {
                    let old = x[v];
                    x[v] = val;
                    let c = cost(m, x, t);
                    x[v] = old;
                    c
                };
                // golden section on [0, 1], then the ends
                let (mut a, mut b) = (0f32, 1f32);
                const R: f32 = 0.618_034;
                let mut c1 = b - R * (b - a);
                let mut c2 = a + R * (b - a);
                let mut f1 = line(c1, &mut x);
                let mut f2 = line(c2, &mut x);
                for _ in 0..16 {
                    if f1 < f2 {
                        b = c2;
                        c2 = c1;
                        f2 = f1;
                        c1 = b - R * (b - a);
                        f1 = line(c1, &mut x);
                    } else {
                        a = c1;
                        c1 = c2;
                        f1 = f2;
                        c2 = a + R * (b - a);
                        f2 = line(c2, &mut x);
                    }
                }
                let mid = 0.5 * (a + b);
                let mut cand = [(line(mid, &mut x), mid), (line(0.0, &mut x), 0.0), (line(1.0, &mut x), 1.0), (f, x[v])];
                cand.sort_by(|p, q| p.0.total_cmp(&q.0));
                x[v] = cand[0].1;
                f = cand[0].0;
            }
            if f0 - f < 1e-7 {
                break;
            }
        }
        if best.as_ref().is_none_or(|(bf, _)| f < *bf) {
            best = Some((f, x));
        }
    }
    best.map(|b| b.1).unwrap_or_else(|| vec![0.0; vars])
}

// ---------------------------------------------------------------- separation

/// rosette: screen angle of ink film k relative to the underbase (none on the base's
/// angle; 30 / 60 / 15 / 45 / 75 first, as in four-colour rosettes)
const ROSET: [f64; 12] = [30.0, 60.0, 15.0, 45.0, 75.0, 22.5, 52.5, 7.5, 37.5, 67.5, 82.5, 0.0];

/// separate the prepared design (at print size) into films. `s` gives the shirt, DPI,
/// textures (pudar / lubang layers act on every film) and "Lindungi teks" (the
/// lettering prints in the nearest ink, solid).
pub fn separate(p: &Prepared, s: &Settings, sep: &SepSettings) -> Separation {
    let (w, h) = (p.w, p.h);
    let dpi = s.dpi;
    let shirt = shirt_rgb(&s.shirt);
    // the precise tone (`Tone::Presisi`): films calibrated to print every coverage as
    // the model counts it, fades aimed at the design as the screen shows it
    let exact = s.exact();
    // CMYK is screened as a rosette: every film on its own angle, dots independent
    let cmyk = sep.ink_set == InkSet::Cmyk;
    let sep_owned;
    let sep = if cmyk && sep.dot_style != DotStyle::Roset {
        sep_owned = SepSettings { dot_style: DotStyle::Roset, ..sep.clone() };
        &sep_owned
    } else {
        sep
    };
    let gray = sep.ink_set == InkSet::Grayscale;
    // spot layers: the pixels that print solid in a spot ink (j + 1; 0 = none); the
    // other inks are chosen and solved without them
    let spot_px = if matches!(sep.method, Method::Simulasi | Method::Index) { spot_map(p, &sep.spots) } else { None };
    let sample = spot_px.as_ref().map(|m| without_spots(p, m));
    let pi = sample.as_ref().unwrap_or(p);
    let (inks, base_after) = if !sep.inks.is_empty() {
        (sep.inks.clone(), sep.base_after.min(sep.inks.len()))
    } else if cmyk {
        (cmyk_inks(shirt, sep.highlight), 0)
    } else if gray {
        (gray_inks(shirt, sep.colors), 0)
    } else if sep.ink_set == InkSet::Katalog && !sep.palette.is_empty() {
        let spot = sep.method == Method::Spot;
        let brand = catalog_inks(pi, shirt, sep.colors, sep.highlight, &sep.palette, &[], spot);
        let mixed = if sep.palette_extra.is_empty() { Vec::new() } else { catalog_inks(pi, shirt, sep.colors, sep.highlight, &sep.palette, &sep.palette_extra, spot) };
        // extra (non-brand) inks only when the print model says they really help: the
        // quick choice above can trade a brand ink for a helper colour (cream, light
        // grey) that prints no better
        let same = mixed.is_empty() || mixed.iter().map(|i| i.rgb).eq(brand.iter().map(|i| i.rgb));
        let inks = if same {
            brand
        } else {
            let base = sep.underbase.unwrap_or_else(|| needs_underbase(shirt)).then_some(sep.base_opacity);
            let (eb, em) = (ink_set_error(pi, shirt, base, &brand, sep, s.dpi, exact), ink_set_error(pi, shirt, base, &mixed, sep, s.dpi, exact));
            if em < eb * (1.0 - EXTRA_GAIN) {
                mixed
            } else {
                brand
            }
        };
        (inks, 0)
    } else if sep.ink_set == InkSet::Auto || sep.ink_set == InkSet::Katalog {
        (auto_inks_with(pi, shirt, sep.colors, sep.highlight, sep.strong_inks), 0)
    } else {
        preset_inks(sep.ink_set, shirt, sep.highlight)
    };
    // grayscale with one white ink: the white is the print, no base under it
    let one_white = gray && inks.len() == 1 && inks[0].rgb == [255, 255, 255];
    let base = (!one_white && sep.underbase.unwrap_or_else(|| needs_underbase(shirt))).then_some(sep.base_opacity);
    // design opacity, with the texture fade
    let mut alpha: Vec<f32> = match crate::distress::fade(s, w, h, 0, 0) {
        Some(f) => p.alpha.iter().zip(&f).map(|(a, b)| a * b).collect(),
        None => p.alpha.clone(),
    };
    // the inks' films leave the spot areas out: their opacity is set aside (only the
    // spot pixels' values, not a second copy of the whole plane) and put back below
    let spot_alpha: Vec<f32> = match &spot_px {
        Some(sp) => sp
            .iter()
            .zip(alpha.iter_mut())
            .filter(|(v, _)| **v > 0)
            .map(|(_, a)| std::mem::replace(a, 0.0))
            .collect(),
        None => Vec::new(),
    };
    let alpha_ink: &[f32] = &alpha;
    let solid = p.solid.as_ref().filter(|_| s.protect_text);
    let k = mindot_px(dpi).max(1);
    // coverage per film (underbase first, then the inks used), 0..1 as u8; inks that
    // print (almost) nothing are dropped and the others solved again without them
    let mut keep: Vec<usize> = (0..inks.len()).collect();
    let (m, mut cov) = loop {
        let used: Vec<Ink> = keep.iter().map(|&i| inks[i]).collect();
        let m = model_of(shirt, base, &used, keep.iter().filter(|&&i| i < base_after).count(), sep, dpi, exact);
        let cov = coverages(p, alpha_ink, solid, &m, &used, sep, dpi, k, exact.then_some(shirt));
        if sep.drop_below > 0.0 && keep.len() == inks.len() && keep.len() > 1 {
            // dots smaller than the printable minimum are cleaned from the film anyway
            // (the precise tone prints them, as the smallest dot in a share of the cells)
            let min_cov = if sep.method == Method::Simulasi && !exact { (minarea_px(dpi) as f64 / (dpi / sep.lpi).powi(2) * 255.0).min(128.0) as u8 } else { 0 };
            let area = alpha_ink.par_iter().map(|&a| a as f64).sum::<f64>().max(1.0);
            let share: Vec<f64> = cov[1..].par_iter().map(|c| c.iter().filter(|&&v| v >= min_cov).map(|&v| v as u64).sum::<u64>() as f64 / 255.0 / area).collect();
            let kept: Vec<usize> = keep.iter().zip(&share).filter(|(_, &u)| u * 100.0 >= sep.drop_below as f64).map(|(&i, _)| i).collect();
            if !kept.is_empty() && kept.len() < keep.len() {
                keep = kept;
                continue;
            }
        }
        break (m, cov);
    };
    let used: Vec<Ink> = keep.iter().map(|&i| inks[i]).collect();
    let ni = used.len();
    // lettering that prints solid: in the text mask and close enough to one ink (as in
    // `coverages`), the rest of the mask keeps its dots
    let flat: Option<Vec<bool>> = solid.map(|sm| {
        (0..w * h)
            .into_par_iter()
            .map_init(
                || vec![0f32; 1 + ni],
                |x, q| sm[q] >= 0.5 && nearest(&m, [p.rgb[q * 3], p.rgb[q * 3 + 1], p.rgb[q * 3 + 2]], x) <= SOLID_TEXT_MAX,
            )
            .collect()
    });
    let is_hl = |i: usize| base.is_some() && i + 1 == ni && used[i].rgb == [255, 255, 255];
    if sep.method == Method::Simulasi && sep.max_dot < 1.0 {
        // the white films only (underbase and highlight): a hole in the base under an
        // ink just darkens that spot a little, while a hole in an ink over the base shows
        // a white speck (a red logo with texture would get white dots)
        cap_gradients(&mut cov, p, alpha_ink, flat.as_deref(), w, h, dpi, sep, |f| (f == 0 || is_hl(f - 1)).then_some(sep.max_dot));
    }
    if let Some(sp) = &spot_px {
        let mut back = spot_alpha.into_iter();
        sp.iter().zip(alpha.iter_mut()).filter(|(v, _)| **v > 0).for_each(|(_, a)| *a = back.next().unwrap_or(1.0));
    }
    // spot layers: their own solid films after the colour inks (before the highlight
    // white), the base solid under them
    let hl_old = ni > 0 && is_hl(ni - 1);
    let mut src: Vec<Option<usize>> = keep.iter().map(|&i| Some(i)).collect();
    let (used, m, ni) = match &spot_px {
        Some(sp) => {
            let active: Vec<usize> = (0..sep.spots.len()).filter(|&j| sp.par_iter().any(|&v| v as usize == j + 1)).collect();
            if active.is_empty() {
                (used, m, ni)
            } else {
                let pos = if hl_old { ni - 1 } else { ni };
                let mut used2 = used.clone();
                let mut inv = m.inv.clone();
                for (k, &j) in active.iter().enumerate() {
                    let sl = &sep.spots[j];
                    used2.insert(pos + k, Ink::new(sl.ink.unwrap_or(sl.rgb), 0.9));
                    src.insert(pos + k, None);
                    inv.insert(pos + k, false);
                    cov.insert(1 + pos + k, sp.par_iter().map(|&v| if v as usize == j + 1 { 255 } else { 0 }).collect());
                }
                if base.is_some() {
                    cov[0].par_iter_mut().zip(sp.par_iter()).for_each(|(c, &v)| {
                        if v > 0 {
                            *c = 255;
                        }
                    });
                }
                let mut m2 = model_of(shirt, base, &used2, m.base_after, sep, dpi, exact);
                m2.inv = inv;
                let n2 = used2.len();
                (used2, m2, n2)
            }
        }
        None => (used, m, ni),
    };
    let is_spot = |i: usize| src[i].is_none();
    let is_hl = |i: usize| base.is_some() && i + 1 == ni && used[i].rgb == [255, 255, 255] && !is_spot(i);
    // expand: the colour films a little wider (trapping); never the highlight white,
    // never halftone films (wider dots would only darken the print). Spot films always
    // spread at least 1 px over the screened colours around them (no gap at the edge)
    cov[1..].par_iter_mut().enumerate().filter(|(i, _)| !is_hl(*i)).for_each(|(i, c)| {
        let px = if is_spot(i) { sep.expand_px.max(1) } else if sep.method == Method::Simulasi { 0 } else { sep.expand_px };
        if px > 0 {
            *c = max_filter(c, w, h, 2 * px + 1);
            if is_spot(i) {
                // a spot spreads over the colours around it (trap), not onto bare shirt
                c.iter_mut().zip(&alpha).for_each(|(v, &a)| {
                    if a < 0.5 {
                        *v = 0;
                    }
                });
            }
        }
    });
    // underbase choke: never wider than the inks on it
    let r = choke_px(sep, dpi);
    if base.is_some() && r > 0 {
        cov[0] = min_filter(&cov[0], w, h, 2 * r + 1);
    }
    // films in print order: the inks before the base, the base, the rest
    let holes = crate::distress::holes(s, w, h, 0, 0);
    let ba = m.base_after;
    let order: Vec<usize> = (1..=ba).chain(base.map(|_| 0)).chain(ba + 1..=ni).collect();
    let films: Vec<Film> = order
        .into_iter()
        .map(|f| {
            let c = &cov[f];
            let spot_f = f > 0 && is_spot(f - 1);
            let inverted = f > 0 && m.inv[f - 1];
            let white = f == 0 || is_hl(f - 1);
            let angle = if cmyk && white {
                // the white films between the process angles (15 deg from C and K)
                sep.white_angle.unwrap_or(30.0).rem_euclid(180.0)
            } else if let Some(a) = (cmyk && f > 0).then(|| cmyk_angle(used[f - 1].rgb)).flatten() {
                a
            } else if f > 0 && sep.dot_style == DotStyle::Roset {
                (sep.angle + ROSET[(f - 1) % ROSET.len()]).rem_euclid(180.0)
            } else if white && m.white_free {
                sep.white_angle.unwrap_or(sep.angle).rem_euclid(180.0)
            } else {
                sep.angle
            };
            let mut bits: Vec<bool> = match sep.method {
                Method::Simulasi if !spot_f => {
                    // an inverted film prints where the threshold is above 1 - coverage
                    let mut t: Vec<f32> = c.iter().map(|&v| if inverted { 1.0 - v as f32 / 255.0 } else { v as f32 / 255.0 }).collect();
                    let grid = choose_grid(dpi, sep.lpi, angle);
                    if exact {
                        // the precise tone: the screen measured and inverted, so the film
                        // prints the coverage the model counts; past the printable AM zone
                        // a share of the cells holds the smallest printable dot (hole),
                        // instead of dots too small to hold that the clean-up removes (a
                        // light gradient ending in a step, highlights lost). The same
                        // choice per cell for every film on this screen: dot on dot stays
                        let (lo, hi) = printable_zone(dpi, sep.lpi, angle, sep.shape, grid);
                        calibrate_cells(&mut t, sep.lpi, sep.shape, dpi, angle, grid);
                        cell_dither(&mut t, w, 0, 0, dpi, sep.lpi, angle, grid, lo, hi);
                    }
                    let mut b = channel_at(&t, w, h, 0, 0, dpi, sep.lpi, angle, sep.shape, grid, false);
                    if inverted {
                        b.par_iter_mut().for_each(|o| *o = !*o);
                    }
                    // solid text: the coverage itself (0 or 1), not dots
                    if let Some(fm) = &flat {
                        b.par_iter_mut().enumerate().for_each(|(q, o)| {
                            if fm[q] {
                                *o = c[q] >= 128;
                            }
                        });
                    }
                    b
                }
                _ => c.iter().map(|&v| v >= 128).collect(),
            };
            if let Some(hm) = &holes {
                bits.par_iter_mut().zip(hm.par_iter()).for_each(|(b, &hole)| *b &= !hole);
            }
            clean_bits(&mut bits, w, h, dpi);
            let (role, ink, src) = if f == 0 {
                (Role::Underbase, Ink::new([255, 255, 255], sep.base_opacity), None)
            } else {
                (
                    if spot_f {
                        Role::Spot
                    } else if is_hl(f - 1) {
                        Role::Highlight
                    } else {
                        Role::Ink
                    },
                    used[f - 1],
                    src[f - 1],
                )
            };
            let angle = (sep.method == Method::Simulasi && !spot_f).then_some(angle);
            Film { role, ink, src, angle, inverted, bits: Bits::from_bools(&bits, w, h) }
        })
        .collect();
    let preview = simulate(&m, &films, w, h);
    let delta_e = delta_e(p, &alpha, shirt, &preview, w, h, ((2.0 * dpi / sep.lpi).round() as usize).max(2), gray, exact);
    let flat_colors = flat_colors(p, shirt);
    Separation { w, h, inks, base_after, films, preview, delta_e, flat_colors }
}

/// the print model for the inks `used` (print order, `base_after` of them before the
/// base) and the separation's method and dot style
/// process inks (transparent, so they mix like process colours) and their angles
const CMYK_INKS: [([u8; 3], f32, f64); 4] = [([255, 237, 0], 0.15, 0.0), ([236, 0, 140], 0.15, 75.0), ([0, 158, 224], 0.15, 15.0), ([35, 31, 32], 0.85, 45.0)];

/// CMYK: yellow, magenta, cyan, black; on dark shirts the highlight white last
fn cmyk_inks(shirt: [f32; 3], highlight: bool) -> Vec<Ink> {
    let mut v: Vec<Ink> = CMYK_INKS.iter().map(|&(c, o, _)| Ink::new(c, o)).collect();
    if needs_underbase(shirt) && highlight {
        v.push(Ink::new([255, 255, 255], 0.85));
    }
    v
}

/// the standard angle of a process ink
fn cmyk_angle(rgb: [u8; 3]) -> Option<f64> {
    CMYK_INKS.iter().find(|c| c.0 == rgb).map(|c| c.2)
}

/// grayscale: `n` (1..4) inks. Dark shirt: white alone (no base), else greys + the
/// highlight white on a base; light shirt: black alone, else greys + black
fn gray_inks(shirt: [f32; 3], n: usize) -> Vec<Ink> {
    let g = |v: u8| Ink::new([v, v, v], 0.8);
    if needs_underbase(shirt) {
        let greys: &[u8] = match n.clamp(1, 4) {
            1 => &[],
            2 => &[150],
            3 => &[110, 180],
            _ => &[90, 140, 195],
        };
        greys.iter().map(|&v| g(v)).chain([Ink::new([255, 255, 255], 0.85)]).collect()
    } else {
        let greys: &[u8] = match n.clamp(1, 4) {
            1 => &[],
            2 => &[140],
            3 => &[190, 120],
            _ => &[205, 160, 110],
        };
        greys.iter().map(|&v| g(v)).chain([Ink::new([16, 24, 32], 0.9)]).collect()
    }
}

/// spot layers: per pixel the closest spot colour within its tolerance (j + 1), 0 =
/// none. A spot is a flat area with a sharp edge (lettering, a logo, a block): every
/// connected area of a spot colour is kept only when most of its border is a clear step
/// to another colour (or to nothing); a photo that drifts through the same colour has
/// soft borders and stays screened. With `area` (brush / text mask) every matching pixel
/// inside the mask counts. Specks under 3 px are left out.
fn spot_map(p: &Prepared, spots: &[SpotLayer]) -> Option<Vec<u8>> {
    if spots.is_empty() {
        return None;
    }
    let (w, h) = (p.w, p.h);
    let spots = &spots[..spots.len().min(250)];
    let to_lab = |c: [u8; 3]| oklab(c.map(|v| lin(v as f32 / 255.0)));
    // every sample colour of each spot
    let labs: Vec<Vec<[f32; 3]>> = spots.iter().map(|s| std::iter::once(s.rgb).chain(s.samples.iter().copied().take(16)).map(to_lab).collect()).collect();
    let lab_at = |q: usize| oklab([p.rgb[q * 3], p.rgb[q * 3 + 1], p.rgb[q * 3 + 2]].map(lin));
    let near = |c: [f32; 3], j: usize| labs[j].iter().map(|l| dist2(c, *l)).fold(f32::MAX, f32::min).sqrt() * 100.0;
    let mask = p.solid.as_deref();
    let mut m: Vec<u8> = (0..w * h)
        .into_par_iter()
        .map(|q| {
            if p.alpha[q] < 0.5 {
                return 0;
            }
            let c = lab_at(q);
            let mut best = (f32::MAX, 0u8);
            for (j, sl) in spots.iter().enumerate() {
                if sl.area && !mask.is_some_and(|m| m[q] >= 0.5) {
                    continue;
                }
                let d = near(c, j);
                if d <= sl.tol && d < best.0 {
                    best = (d, j as u8 + 1);
                }
            }
            best.1
        })
        .collect();
    for (j, sl) in spots.iter().enumerate() {
        let id = j as u8 + 1;
        // only the box around this spot's pixels is labelled (a logo is usually a small
        // part of the print: far less memory and time than the whole image)
        let (x0, y0, x1, y1) = m
            .par_chunks(w)
            .enumerate()
            .filter_map(|(y, row)| {
                let a = row.iter().position(|&v| v == id)?;
                let b = row.iter().rposition(|&v| v == id)?;
                Some((a, y, b + 1, y + 1))
            })
            .reduce_with(|p, q| (p.0.min(q.0), p.1.min(q.1), p.2.max(q.2), p.3.max(q.3)))
            .unwrap_or((0, 0, 0, 0));
        if x1 <= x0 || y1 <= y0 {
            continue;
        }
        let (bw, bh) = (x1 - x0, y1 - y0);
        let inside: Vec<bool> = (0..bw * bh).into_par_iter().map(|i| m[(y0 + i / bw) * w + x0 + i % bw] == id).collect();
        let (lab, sizes) = label(&inside, bw, bh);
        drop(inside);
        // per area: border pixels and how many of them are a sharp step (within 2..4 px
        // further out: transparent, or clearly another colour; a light halo around
        // lettering does not hide the step)
        let border: Vec<(u32, u32)> = if sl.area || sl.range {
            Vec::new()
        } else {
            let step = (1.5 * sl.tol).max(15.0);
            (0..bh)
                .into_par_iter()
                .fold(
                    || vec![(0u32, 0u32); sizes.len()],
                    |mut acc, by| {
                        for bx in 0..bw {
                            let l = lab[by * bw + bx] as usize;
                            if l == 0 {
                                continue;
                            }
                            let (x, y) = ((x0 + bx) as i64, (y0 + by) as i64);
                            for (dx, dy) in [(-1i64, 0i64), (1, 0), (0, -1), (0, 1)] {
                                let (nx, ny) = (bx as i64 + dx, by as i64 + dy);
                                // a neighbour in the same area is no border (outside the
                                // box is never this spot)
                                if nx >= 0 && ny >= 0 && nx < bw as i64 && ny < bh as i64 && lab[ny as usize * bw + nx as usize] as usize == l {
                                    continue;
                                }
                                if x + dx < 0 || y + dy < 0 || x + dx >= w as i64 || y + dy >= h as i64 {
                                    continue;
                                }
                                let sharp = (2..=4).any(|k| {
                                    let (ox, oy) = ((x + k * dx).clamp(0, w as i64 - 1) as usize, (y + k * dy).clamp(0, h as i64 - 1) as usize);
                                    let o = oy * w + ox;
                                    p.alpha[o] < 0.5 || near(lab_at(o), j) >= step
                                });
                                acc[l].0 += 1;
                                acc[l].1 += sharp as u32;
                            }
                        }
                        acc
                    },
                )
                .reduce(
                    || vec![(0u32, 0u32); sizes.len()],
                    |mut a, b| {
                        a.iter_mut().zip(b).for_each(|(x, y)| {
                            x.0 += y.0;
                            x.1 += y.1;
                        });
                        a
                    },
                )
        };
        let keep: Vec<bool> = (0..sizes.len()).map(|l| l > 0 && sizes[l] >= 3 && (sl.area || sl.range || border[l].1 * 2 >= border[l].0)).collect();
        for by in 0..bh {
            let row = &mut m[(y0 + by) * w + x0..(y0 + by) * w + x1];
            for (bx, v) in row.iter_mut().enumerate() {
                if *v == id && !keep[lab[by * bw + bx] as usize] {
                    *v = 0;
                }
            }
        }
    }
    // the spot brush: added pixels in their layer, removed ones in none
    if let Some(e) = p.spot_edit.as_deref() {
        m.par_iter_mut().zip(e.par_iter()).zip(p.alpha.par_iter()).for_each(|((v, &e), &a)| {
            if e == 255 {
                *v = 0;
            } else if e > 0 && (e as usize) <= spots.len() && a >= 0.5 {
                *v = e;
            }
        });
    }
    Some(m)
}

/// a smaller copy of the design without the spot areas, for choosing the other inks
fn without_spots(p: &Prepared, sp: &[u8]) -> Prepared {
    let st = (((p.w * p.h) as f64 / 600_000.0).sqrt().ceil() as usize).max(1);
    let (w, h) = (p.w.div_ceil(st), p.h.div_ceil(st));
    let mut rgb = Vec::with_capacity(w * h * 3);
    let mut alpha = Vec::with_capacity(w * h);
    for y in 0..h {
        for x in 0..w {
            let q = (y * st) * p.w + x * st;
            rgb.extend_from_slice(&p.rgb[q * 3..q * 3 + 3]);
            alpha.push(if sp[q] > 0 { 0.0 } else { p.alpha[q] });
        }
    }
    Prepared { w, h, pre_w: w, src_box: p.src_box, rgb, alpha, bg: None, bg_used: None, solid: None, spot_edit: None }
}

/// the flat colours of a design (areas of one colour: logos, lettering, blocks), most
/// common first, at most 8, not the shirt colour: suggestions for spot layers
pub fn flat_colors(p: &Prepared, shirt: [f32; 3]) -> Vec<[u8; 3]> {
    let (w, h) = (p.w, p.h);
    if w < 3 || h < 3 {
        return Vec::new();
    }
    let st = (((w * h) as f64 / 400_000.0).sqrt().ceil() as usize).max(1);
    let mut bins: std::collections::HashMap<u16, ([f64; 3], u32)> = std::collections::HashMap::new();
    let mut opaque = 0u32;
    for y in (1..h - 1).step_by(st) {
        for x in (1..w - 1).step_by(st) {
            let q = y * w + x;
            if p.alpha[q] < 0.5 {
                continue;
            }
            opaque += 1;
            let c = &p.rgb[q * 3..q * 3 + 3];
            let flat = [q - 1, q + 1, q - w, q + w].iter().all(|&n| p.alpha[n] >= 0.5 && (0..3).all(|k| (p.rgb[n * 3 + k] - c[k]).abs() < 0.02));
            if !flat {
                continue;
            }
            let key = c.iter().fold(0u16, |a, &v| (a << 5) | ((v.clamp(0.0, 1.0) * 31.0).round() as u16));
            let e = bins.entry(key).or_insert(([0.0; 3], 0));
            for k in 0..3 {
                e.0[k] += c[k] as f64;
            }
            e.1 += 1;
        }
    }
    let sh = oklab(shirt.map(lin));
    let mut v: Vec<([f32; 3], u32)> = bins.into_values().filter(|b| b.1 as f64 >= opaque as f64 * 0.003).map(|(s, n)| (s.map(|x| (x / n as f64) as f32), n)).collect();
    v.sort_by_key(|b| std::cmp::Reverse(b.1));
    let mut out: Vec<[f32; 3]> = Vec::new();
    for (c, _) in v {
        let l = oklab(c.map(lin));
        if dist2(l, sh) < NEAR_SHIRT * NEAR_SHIRT || out.iter().any(|o| dist2(oklab(o.map(lin)), l) < 0.05 * 0.05) {
            continue;
        }
        out.push(c);
        if out.len() == 8 {
            break;
        }
    }
    out.into_iter().map(|c| c.map(|v| (v.clamp(0.0, 1.0) * 255.0).round() as u8)).collect()
}

/// extra inks are kept when the design prints at least this much closer with them
const EXTRA_GAIN: f32 = 0.04;

/// how close an ink set prints the design: mean colour difference (OKLab x 100) over a
/// sample of the design's pixels, each solved as the separation does (spot: the
/// nearest single ink or the shirt)
fn ink_set_error(p: &Prepared, shirt: [f32; 3], base: Option<f32>, inks: &[Ink], sep: &SepSettings, dpi: f64, exact: bool) -> f32 {
    let m = model_of(shirt, base, inks, 0, sep, dpi, exact);
    let px = p.w * p.h;
    let qs: Vec<usize> = (0..px).step_by((px / 4000).max(1)).filter(|&q| p.alpha[q] >= 0.5).collect();
    if qs.is_empty() {
        return 0.0;
    }
    let warm = vec![0f32; 1 + inks.len()];
    let sum: f32 = qs
        .par_iter()
        .map(|&q| {
            let c = [p.rgb[q * 3], p.rgb[q * 3 + 1], p.rgb[q * 3 + 2]];
            if sep.method == Method::Simulasi {
                let t = m.target(c);
                let x = solve(&m, t, &warm);
                m.diff2(oklab(m.avg(x[0], &x[1..])), t).sqrt()
            } else {
                nearest(&m, c, &mut vec![0f32; 1 + inks.len()])
            }
        })
        .sum();
    sum / qs.len() as f32 * 100.0
}

fn model_of(shirt: [f32; 3], base: Option<f32>, used: &[Ink], base_after: usize, sep: &SepSettings, dpi: f64, exact: bool) -> Model {
    let mut m = Model::new(shirt, base, used, base_after);
    if sep.method == Method::Simulasi {
        // dots below the printable minimum area are cleaned from the films: the solver
        // counts such a coverage as nothing, so it picks mixes whose dots really print
        // (a dark muted colour made of three tiny dots printed as almost nothing). The
        // precise tone's films do print it (the smallest dot in a share of the cells,
        // for fades), but a colour made of sparse specks of a light ink on a dark shirt
        // looks grainy close up: the solver keeps away from it all the same, as a hand
        // separation makes dark tones with dark ink
        m.cmin = (minarea_px(dpi) as f64 / (dpi / sep.lpi).powi(2)).min(0.5) as f32;
    }
    m.boost = sep.boost;
    m.gray = sep.ink_set == InkSet::Grayscale;
    // hemat tinta: up to ~0.8 dE (OKLab x 100) of colour traded for a full layer of ink
    m.ink_cost = 2e-5 + sep.ink_saver * 2.4e-4;
    m.hl = (base.is_some() && used.last().is_some_and(|i| i.rgb == [255, 255, 255])).then(|| used.len() - 1);
    m.white_free = sep.method == Method::Simulasi
        && sep.dot_style != DotStyle::Roset
        && sep.white_angle.is_some_and(|a| (a - sep.angle).rem_euclid(180.0).min((sep.angle - a).rem_euclid(180.0)) > 0.5);
    if exact && sep.method == Method::Simulasi {
        // the two white films always share one screen when they have their own angle
        // (CMYK: both on the white angle, between the process angles)
        m.white_free |= sep.ink_set == InkSet::Cmyk;
        m.whites_nested = true;
        // a flat colour prints solid: no pinholes smaller than the smallest dot
        m.cmax = 1.0 - m.cmin;
    }
    if sep.method == Method::Simulasi {
        match sep.dot_style {
            DotStyle::SatuSudut => m.dot_on_dot = true,
            DotStyle::Interlock => {
                m.dot_on_dot = true;
                m.inv = interlock(used);
            }
            // other angles: the dots of different films fall independently
            DotStyle::Roset => {}
        }
    }
    m
}

/// interlock: the colourful inks in hue order, every second one on the inverted screen
/// (hue neighbours mix side by side, like the colours between them in the design);
/// neutrals (white, grey, black) stay on the normal screen, dot on dot
fn interlock(inks: &[Ink]) -> Vec<bool> {
    let mut hue: Vec<(f32, usize)> = inks
        .iter()
        .enumerate()
        .filter_map(|(i, ink)| {
            let c = ink_lab(ink);
            (chroma(c) >= 0.05).then(|| (c[2].atan2(c[1]), i))
        })
        .collect();
    hue.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut inv = vec![false; inks.len()];
    for (j, &(_, i)) in hue.iter().enumerate() {
        inv[i] = j % 2 == 1;
    }
    inv
}

/// coverage per film (underbase first, then the inks of `m`), 0..255. `fade` (the
/// precise tone): the shirt (sRGB); a design pixel at opacity a prints its colour's
/// coverages times `fade_scale` instead of times a. Where the underbase is choked, the
/// edge of a shape (`edge_shares`) never prints less than the share of the pixel the
/// shape covers: the choke takes the base from a ring at every edge (the colour lies
/// on the bare shirt there, darker), and a light shape's edge on a dark shirt printed
/// as the screen shows it (blended on sRGB values: thinner than the shape) darkened
/// the edges twice
#[allow(clippy::too_many_arguments)]
fn coverages(p: &Prepared, alpha: &[f32], solid: Option<&Vec<f32>>, m: &Model, used: &[Ink], sep: &SepSettings, dpi: f64, k: usize, fade: Option<[f32; 3]>) -> Vec<Vec<u8>> {
    let (w, h) = (p.w, p.h);
    let ni = used.len();
    let mut cov: Vec<Vec<u8>> = vec![vec![0u8; w * h]; 1 + ni];
    let boost: Vec<f32> = used.iter().map(|i| 1.0 + i.boost).collect();
    let rows: Vec<Vec<u8>> = match sep.method {
        Method::Index => {
            index_cov(p, alpha, m, k, &mut cov, fade);
            return cov;
        }
        Method::Simulasi => {
            // solved as if every coverage printed, then the holes too small to print
            // rounded (`round_holes`)
            let lut = Lut::build(&Model { cmax: 1.0, ..m.clone() });
            let exact = Exact::build(p, alpha, m, &lut);
            let scales = fade.map(|sh| FadeScales::build(p, alpha, m, &exact, sh));
            let edges = if scales.is_some() && m.base.is_some() && choke_px(sep, dpi) > 0 { edge_shares(alpha, w, h, dpi / sep.lpi) } else { None };
            (0..h)
                .into_par_iter()
                .map(|y| {
                    let mut out = vec![0u8; w * (1 + ni)];
                    let mut x_ = vec![0f32; 1 + ni];
                    for x in 0..w {
                        let q = y * w + x;
                        let a = alpha[q];
                        if a <= 0.0 {
                            continue;
                        }
                        let c = [p.rgb[q * 3], p.rgb[q * 3 + 1], p.rgb[q * 3 + 2]];
                        let flat = solid.is_some_and(|sm| sm[q] >= 0.5) && nearest(m, c, &mut x_) <= SOLID_TEXT_MAX;
                        if flat {
                            if a < 0.5 {
                                x_.iter_mut().for_each(|v| *v = 0.0);
                            }
                        } else {
                            exact.at(c, &mut x_);
                            let [qw, qi] = match &scales {
                                Some(f) if a < 1.0 => {
                                    let e = edges.as_ref().map_or(0.0, |e| e[q] as f32 / 255.0);
                                    f.at(c, a).map(|v| v + e * (a - v).max(0.0))
                                }
                                _ => [a; 2],
                            };
                            x_[0] *= qw;
                            for (i, v) in x_[1..].iter_mut().enumerate() {
                                *v *= if Some(i) == m.hl { qw } else { qi };
                            }
                            // "boost" by hand: this ink denser
                            for (v, b) in x_[1..].iter_mut().zip(&boost) {
                                *v = (*v * b).min(1.0);
                            }
                        }
                        for (f, v) in x_.iter().enumerate() {
                            out[f * w + x] = u8c(*v);
                        }
                    }
                    out
                })
                .collect()
        }
        Method::Spot => (0..h)
            .into_par_iter()
            .map(|y| {
                let mut out = vec![0u8; w * (1 + ni)];
                let mut x_ = vec![0f32; 1 + ni];
                for x in 0..w {
                    let q = y * w + x;
                    if alpha[q] < 0.5 {
                        continue;
                    }
                    nearest(m, [p.rgb[q * 3], p.rgb[q * 3 + 1], p.rgb[q * 3 + 2]], &mut x_);
                    for (f, v) in x_.iter().enumerate() {
                        out[f * w + x] = u8c(*v);
                    }
                }
                out
            })
            .collect(),
    };
    cov.par_iter_mut().enumerate().for_each(|(f, c)| {
        for (y, r) in rows.iter().enumerate() {
            c[y * w..(y + 1) * w].copy_from_slice(&r[f * w..(f + 1) * w]);
        }
    });
    cov
}

/// the underbase choke in pixels
fn choke_px(sep: &SepSettings, dpi: f64) -> usize {
    ((sep.choke_mm / 25.4 * dpi).round() as usize).min(64)
}

/// opacity range over the window up to which a pixel is a fade, and from which it is
/// the edge of a shape
const EDGE_FROM: f32 = 0.3;
const EDGE_TO: f32 = 0.7;

/// how much each pixel's opacity is the edge of a shape rather than a fade (0..255; None
/// = no pixel is part-transparent): the opacity's range over about one halftone cell
/// (`cell` px). The anti-aliased edge of a shape (lettering, line work, a distressed
/// texture) steps from clear to solid within a pixel or two, sharper than the screen
/// can draw a tone: its opacity is the share of the pixel the shape covers. A glow, a
/// soft shadow or smoke changes over many cells
fn edge_shares(alpha: &[f32], w: usize, h: usize, cell: f64) -> Option<Vec<u8>> {
    if !alpha.par_iter().any(|&a| a > 0.0 && a < 1.0) {
        return None;
    }
    let size = 2 * (cell * 0.5).round().max(1.0) as usize + 1;
    let a8: Vec<u8> = alpha.par_iter().map(|&a| (a.clamp(0.0, 1.0) * 255.0).round() as u8).collect();
    let mut hi = max_filter(&a8, w, h, size);
    let lo = min_filter(&a8, w, h, size);
    drop(a8);
    let (from, to) = (EDGE_FROM * 255.0, EDGE_TO * 255.0);
    hi.par_iter_mut().zip(&lo).for_each(|(e, &l)| {
        let r = (*e - l) as f32;
        *e = ((r - from) / (to - from) * 255.0).clamp(0.0, 255.0).round() as u8;
    });
    Some(hi)
}

/// lettering prints solid in one ink only when one ink (or nothing) is this close to
/// its colour (OKLab); farther colours (a soft cloud the text finder took for text,
/// a gradient letter) keep their dots instead of turning into a flat wrong colour
const SOLID_TEXT_MAX: f32 = 0.09;

/// the single ink (on full underbase) or nothing whose print is nearest to `c` (sRGB);
/// returns that distance (OKLab)
fn nearest(m: &Model, c: [f32; 3], out: &mut [f32]) -> f32 {
    let t = m.target(c);
    out.iter_mut().for_each(|v| *v = 0.0);
    let mut best = m.diff2(oklab(m.shirt), t);
    let mut pick = None;
    let mut x = vec![0f32; out.len()];
    for k in 0..m.inks.len() {
        x.iter_mut().for_each(|v| *v = 0.0);
        x[0] = if m.base.is_some() { 1.0 } else { 0.0 };
        x[1 + k] = 1.0;
        let d = m.diff2(oklab(m.mix(x[0], &x[1..])), t);
        if d < best {
            best = d;
            pick = Some(k);
        }
    }
    if let Some(k) = pick {
        out[0] = if m.base.is_some() { 1.0 } else { 0.0 };
        out[1 + k] = 1.0;
    }
    best.sqrt()
}

/// index separation: k x k blocks, each gets one ink (on base) or nothing, by error
/// diffusion (Floyd-Steinberg, serpentine) in OKLab
fn index_cov(p: &Prepared, alpha: &[f32], m: &Model, k: usize, cov: &mut [Vec<u8>], fade: Option<[f32; 3]>) {
    let (w, h) = (p.w, p.h);
    let (bw, bh) = (w.div_ceil(k), h.div_ceil(k));
    // the candidates: nothing (the shirt) and every ink on full base
    let mut cand: Vec<([f32; 3], Option<usize>)> = vec![(oklab(m.shirt), None)];
    for i in 0..m.inks.len() {
        let mut x = vec![0f32; m.inks.len()];
        x[i] = 1.0;
        cand.push((oklab(m.mix(if m.base.is_some() { 1.0 } else { 0.0 }, &x)), Some(i)));
    }
    // the precise tone: the error is spread as light (linear values), as the eye mixes
    // the blocks; spread as OKLab values, a mix of light and dark blocks averages to a
    // lighter colour than wanted (the print came out 5-13 L lighter)
    if let Some(sh) = fade {
        return index_cov_light(p, alpha, m, k, cov, sh);
    }
    // block targets: the design over the shirt (a light mix), as OKLab
    let mut tgt = vec![[0f32; 3]; bw * bh];
    tgt.par_iter_mut().enumerate().for_each(|(b, t)| {
        let (bx, by) = (b % bw, b / bw);
        let mut acc = [0f32; 3];
        let mut nn = 0f32;
        for y in by * k..((by + 1) * k).min(h) {
            for x in bx * k..((bx + 1) * k).min(w) {
                let q = y * w + x;
                let a = alpha[q];
                for ch in 0..3 {
                    acc[ch] += a * lin(p.rgb[q * 3 + ch]) + (1.0 - a) * m.shirt[ch];
                }
                nn += 1.0;
            }
        }
        let o = oklab(acc.map(|v| v / nn.max(1.0)));
        *t = [o[0], o[1] * (1.0 + m.boost), o[2] * (1.0 + m.boost)];
    });
    let mut err = vec![[0f32; 3]; bw * 2];
    let mut pick = vec![None; bw * bh];
    for by in 0..bh {
        let (cur, nxt) = err.split_at_mut(bw);
        cur.copy_from_slice(nxt);
        nxt.iter_mut().for_each(|e| *e = [0.0; 3]);
        let ltr = by % 2 == 0;
        for i in 0..bw {
            let bx = if ltr { i } else { bw - 1 - i };
            let b = by * bw + bx;
            let want = [0, 1, 2].map(|ch| tgt[b][ch] + cur[bx][ch].clamp(-0.2, 0.2));
            let (c, ink) = cand.iter().min_by(|a, b2| dist2(a.0, want).total_cmp(&dist2(b2.0, want))).copied().unwrap();
            pick[b] = ink;
            let e = [want[0] - c[0], want[1] - c[1], want[2] - c[2]];
            let fwd = |x: usize| if ltr { x.checked_add(1).filter(|&v| v < bw) } else { x.checked_sub(1) };
            let back = |x: usize| if ltr { x.checked_sub(1) } else { x.checked_add(1).filter(|&v| v < bw) };
            for ch in 0..3 {
                if let Some(f) = fwd(bx) {
                    cur[f][ch] += e[ch] * 7.0 / 16.0;
                    nxt[f][ch] += e[ch] * 1.0 / 16.0;
                }
                if let Some(bk) = back(bx) {
                    nxt[bk][ch] += e[ch] * 3.0 / 16.0;
                }
                nxt[bx][ch] += e[ch] * 5.0 / 16.0;
            }
        }
    }
    for y in 0..h {
        for x in 0..w {
            let q = y * w + x;
            if alpha[q] < 0.25 {
                continue;
            }
            if let Some(i) = pick[(y / k) * bw + x / k] {
                if m.base.is_some() {
                    cov[0][q] = 255;
                }
                cov[1 + i][q] = 255;
            }
        }
    }
}

/// `index_cov` of the precise tone: block targets = the design over the shirt as the
/// screen shows it (blended on sRGB values), the ink of a block = the candidate nearest
/// (OKLab) to the target plus the error so far, and the error is spread as light
/// (linear values): the blocks then mix, seen from a little distance, to the target
fn index_cov_light(p: &Prepared, alpha: &[f32], m: &Model, k: usize, cov: &mut [Vec<u8>], sh: [f32; 3]) {
    let (w, h) = (p.w, p.h);
    let (bw, bh) = (w.div_ceil(k), h.div_ceil(k));
    // the candidates: nothing (the shirt) and every ink on full base, linear + OKLab
    let mut cand: Vec<([f32; 3], [f32; 3], Option<usize>)> = vec![(m.shirt, oklab(m.shirt), None)];
    for i in 0..m.inks.len() {
        let mut x = vec![0f32; m.inks.len()];
        x[i] = 1.0;
        let c = m.mix(if m.base.is_some() { 1.0 } else { 0.0 }, &x);
        cand.push((c, oklab(c), Some(i)));
    }
    let mut tgt = vec![[0f32; 3]; bw * bh];
    tgt.par_iter_mut().enumerate().for_each(|(b, t)| {
        let (bx, by) = (b % bw, b / bw);
        let mut acc = [0f32; 3];
        let mut nn = 0f32;
        for y in by * k..((by + 1) * k).min(h) {
            for x in bx * k..((bx + 1) * k).min(w) {
                let q = y * w + x;
                let a = alpha[q];
                for ch in 0..3 {
                    acc[ch] += lin(a * p.rgb[q * 3 + ch] + (1.0 - a) * sh[ch]);
                }
                nn += 1.0;
            }
        }
        let o = oklab(acc.map(|v| v / nn.max(1.0)));
        // the chroma boost, back to light
        *t = oklab_inv([o[0], o[1] * (1.0 + m.boost), o[2] * (1.0 + m.boost)]);
    });
    let mut err = vec![[0f32; 3]; bw * 2];
    let mut pick = vec![None; bw * bh];
    for by in 0..bh {
        let (cur, nxt) = err.split_at_mut(bw);
        cur.copy_from_slice(nxt);
        nxt.iter_mut().for_each(|e| *e = [0.0; 3]);
        let ltr = by % 2 == 0;
        for i in 0..bw {
            let bx = if ltr { i } else { bw - 1 - i };
            let b = by * bw + bx;
            // the error carried is bounded: a colour the inks cannot reach must not drag
            // its error far into the colours around it
            let want = [0, 1, 2].map(|ch| tgt[b][ch] + cur[bx][ch].clamp(-INDEX_ERR, INDEX_ERR));
            let wo = oklab(want.map(|v| v.clamp(0.0, 1.0)));
            let &(c, _, ink) = cand.iter().min_by(|a, b2| dist2(a.1, wo).total_cmp(&dist2(b2.1, wo))).unwrap();
            pick[b] = ink;
            let e = [want[0] - c[0], want[1] - c[1], want[2] - c[2]];
            let fwd = |x: usize| if ltr { x.checked_add(1).filter(|&v| v < bw) } else { x.checked_sub(1) };
            let back = |x: usize| if ltr { x.checked_sub(1) } else { x.checked_add(1).filter(|&v| v < bw) };
            for ch in 0..3 {
                if let Some(f) = fwd(bx) {
                    cur[f][ch] += e[ch] * 7.0 / 16.0;
                    nxt[f][ch] += e[ch] * 1.0 / 16.0;
                }
                if let Some(bk) = back(bx) {
                    nxt[bk][ch] += e[ch] * 3.0 / 16.0;
                }
                nxt[bx][ch] += e[ch] * 5.0 / 16.0;
            }
        }
    }
    // every pixel of the design prints its block's ink: the block's target already
    // counts its opacity
    for y in 0..h {
        for x in 0..w {
            let q = y * w + x;
            if alpha[q] <= 0.0 {
                continue;
            }
            if let Some(i) = pick[(y / k) * bw + x / k] {
                if m.base.is_some() {
                    cov[0][q] = 255;
                }
                cov[1 + i][q] = 255;
            }
        }
    }
}

/// the error (linear light, per channel) an index block passes on at most
const INDEX_ERR: f32 = 0.35;

/// "titik maksimum": a white film above `max_dot` where the design colour varies (a
/// light gradient the inks cannot quite reach, clipped into a flat solid patch; above
/// ~90 % the holes are too small to print and get filled anyway) prints `max_dot`
/// instead, so the gradient keeps its dots. A solid area whose design colour is flat
/// (lettering, a white outline) stays solid: the variation is measured over the full
/// pixels of that film within two halftone cells, so soft edges do not count. Solid
/// lettering (`flat`) is left alone; `cap_of(film)` = the cap, None = not capped.
#[allow(clippy::too_many_arguments)]
fn cap_gradients(cov: &mut [Vec<u8>], p: &Prepared, alpha: &[f32], flat: Option<&[bool]>, w: usize, h: usize, dpi: f64, sep: &SepSettings, cap_of: impl Fn(usize) -> Option<f32> + Sync) {
    // statistics per block of about one halftone cell; a pixel is judged over the 3 x 3
    // blocks around it (about two cells). Memory: a few floats per block, not per pixel
    // (a print at 600 dpi has tens of millions of pixels)
    let bs = ((dpi / sep.lpi).round() as usize).max(2);
    let (bw, bh) = (w.div_ceil(bs), h.div_ceil(bs));
    let lum = |q: usize| oklab([p.rgb[q * 3], p.rgb[q * 3 + 1], p.rgb[q * 3 + 2]].map(lin))[0];
    for (f, c) in cov.iter_mut().enumerate() {
        let Some(cap) = cap_of(f) else { continue };
        let cap = (cap * 255.0).round() as u8;
        if !c.par_iter().any(|&v| v > cap) {
            continue;
        }
        // per block: number, sum and sum of squares of the design lightness over the
        // (nearly) full pixels of this film; the soft edge of a flat letter (between the
        // cap and full) is not a gradient
        let stats: Vec<[f32; 3]> = (0..bw * bh)
            .into_par_iter()
            .map(|b| {
                let (bx, by) = (b % bw, b / bw);
                let mut acc = [0f32; 3];
                for y in by * bs..((by + 1) * bs).min(h) {
                    for x in bx * bs..((bx + 1) * bs).min(w) {
                        let q = y * w + x;
                        if c[q] >= 250 && alpha[q] > 0.0 {
                            let l = lum(q);
                            acc[0] += 1.0;
                            acc[1] += l;
                            acc[2] += l * l;
                        }
                    }
                }
                acc
            })
            .collect();
        c.par_chunks_mut(w).enumerate().for_each(|(y, row)| {
            let by = y / bs;
            for (x, v) in row.iter_mut().enumerate() {
                let q = y * w + x;
                if *v <= cap || flat.is_some_and(|fm| fm[q]) {
                    continue;
                }
                let bx = x / bs;
                let mut acc = [0f32; 3];
                for yy in by.saturating_sub(1)..(by + 2).min(bh) {
                    for xx in bx.saturating_sub(1)..(bx + 2).min(bw) {
                        let s = stats[yy * bw + xx];
                        acc[0] += s[0];
                        acc[1] += s[1];
                        acc[2] += s[2];
                    }
                }
                if acc[0] < 0.5 {
                    // no full pixel near: a lone near-full spot inside a gradient
                    *v = cap;
                    continue;
                }
                let (e1, e2) = (acc[1] / acc[0], acc[2] / acc[0]);
                // standard deviation of the design lightness: about 1 dE = a gradient,
                // below = a flat colour
                if (e2 - e1 * e1).max(0.0).sqrt() > 0.01 {
                    *v = cap;
                }
            }
        });
    }
}

/// the print simulated from the films (RGBA8; alpha 0 where nothing prints)
fn simulate(m: &Model, films: &[Film], w: usize, h: usize) -> Vec<u8> {
    let mut out = vec![0u8; w * h * 4];
    // the ink films in the model's order (print order without the base)
    let base = films.iter().find(|f| f.role == Role::Underbase);
    let tops: Vec<&Film> = films.iter().filter(|f| f.role != Role::Underbase).collect();
    out.par_chunks_mut(w * 4).enumerate().for_each(|(y, row)| {
        let mut c = vec![0f32; tops.len()];
        for x in 0..w {
            let q = y * w + x;
            let u = if base.is_some_and(|b| b.bits.get(q)) { 1.0 } else { 0.0 };
            let mut any = u > 0.0;
            for (i, f) in tops.iter().enumerate() {
                c[i] = if f.bits.get(q) { 1.0 } else { 0.0 };
                any |= c[i] > 0.0;
            }
            if !any {
                continue;
            }
            let col = m.mix(u, &c);
            let o = &mut row[x * 4..x * 4 + 4];
            for ch in 0..3 {
                o[ch] = u8c(gam(col[ch]));
            }
            o[3] = 255;
        }
    });
    out
}

/// the print of some films only (`visible`, film order; missing = shown) for the box
/// x0..x1, y0..y1 of the print, RGBA8 (alpha 0 where nothing prints): the separation's
/// layers switched on / off, like channels
pub fn simulate_visible(films: &[Film], visible: &[bool], shirt: [f32; 3], x0: usize, y0: usize, x1: usize, y1: usize) -> Vec<u8> {
    let Some(w) = films.first().map(|f| f.bits.w) else { return Vec::new() };
    let base_i = films.iter().position(|f| f.role == Role::Underbase);
    let tops: Vec<usize> = (0..films.len()).filter(|&i| Some(i) != base_i).collect();
    let inks: Vec<Ink> = tops.iter().map(|&i| films[i].ink).collect();
    let base_after = base_i.map_or(0, |b| tops.iter().filter(|&&i| i < b).count());
    let m = Model::new(shirt, base_i.map(|b| films[b].ink.opacity), &inks, base_after);
    let on = |i: usize| visible.get(i).copied().unwrap_or(true);
    let (tw, th) = (x1.saturating_sub(x0), y1.saturating_sub(y0));
    let mut out = vec![0u8; tw * th * 4];
    out.par_chunks_mut((tw * 4).max(1)).enumerate().for_each(|(ty, row)| {
        let mut c = vec![0f32; tops.len()];
        for tx in 0..tw {
            let q = (y0 + ty) * w + x0 + tx;
            let u = base_i.map_or(0.0, |b| (on(b) && films[b].bits.get(q)) as u8 as f32);
            let mut any = u > 0.0;
            for (k, &i) in tops.iter().enumerate() {
                c[k] = (on(i) && films[i].bits.get(q)) as u8 as f32;
                any |= c[k] > 0.0;
            }
            if !any {
                continue;
            }
            let col = m.mix(u, &c);
            let o = &mut row[tx * 4..tx * 4 + 4];
            for ch in 0..3 {
                o[ch] = u8c(gam(col[ch]));
            }
            o[3] = 255;
        }
    });
    out
}

/// mean OKLab distance x 100 between the design and the simulated print over the shirt,
/// both averaged over `cell` x `cell` blocks (two halftone cells: what the eye sees
/// from a little distance), over
/// the blocks where the design prints
#[allow(clippy::too_many_arguments)]
fn delta_e(p: &Prepared, alpha: &[f32], shirt: [f32; 3], sim: &[u8], w: usize, h: usize, cell: usize, gray: bool, exact: bool) -> f32 {
    let sh = shirt.map(lin);
    let (bw, bh) = (w.div_ceil(cell), h.div_ceil(cell));
    let r: Vec<(f64, f64)> = (0..bh)
        .into_par_iter()
        .map(|by| {
            let (mut sum, mut cnt) = (0f64, 0f64);
            for bx in 0..bw {
                let (mut a, mut b, mut cov, mut nn) = ([0f32; 3], [0f32; 3], 0f32, 0f32);
                for y in by * cell..((by + 1) * cell).min(h) {
                    for x in bx * cell..((bx + 1) * cell).min(w) {
                        let q = y * w + x;
                        let al = alpha[q];
                        cov += al;
                        nn += 1.0;
                        for ch in 0..3 {
                            // the design over the shirt: as the screen shows it (blended on
                            // sRGB values) for the precise tone, else as a light mix
                            a[ch] += if exact { lin(al * p.rgb[q * 3 + ch] + (1.0 - al) * shirt[ch]) } else { al * lin(p.rgb[q * 3 + ch]) + (1.0 - al) * sh[ch] };
                            b[ch] += if sim[q * 4 + 3] == 255 { lin(sim[q * 4 + ch] as f32 / 255.0) } else { sh[ch] };
                        }
                    }
                }
                if cov / nn < 0.5 {
                    continue;
                }
                let (oa, ob) = (oklab(a.map(|v| v / nn)), oklab(b.map(|v| v / nn)));
                let d = if gray { (oa[0] - ob[0]).abs() } else { dist2(oa, ob).sqrt() };
                sum += d as f64;
                cnt += 1.0;
            }
            (sum, cnt)
        })
        .collect();
    let (s, c) = r.iter().fold((0.0, 0.0), |acc, v| (acc.0 + v.0, acc.1 + v.1));
    if c == 0.0 {
        0.0
    } else {
        (s / c * 100.0) as f32
    }
}

// ---------------------------------------------------------------- film output

/// one film as a grayscale PNG: black where the ink prints, white elsewhere, with a
/// `margin_mm` border holding the default registration marks (top, bottom, left, right)
/// and the label (film number and ink) at the top left. See `filmout` for other marks
/// and formats
pub fn save_film(film: &Film, dpi: f64, margin_mm: f64, label_text: &str, path: &std::path::Path) -> anyhow::Result<()> {
    crate::filmout::Sheet::new(film, dpi, margin_mm, &crate::filmout::Marks::default(), label_text).save_png(dpi, path)
}
