//! The precise tone (`Tone::Presisi`): the print, seen from a little distance (the dots
//! and the bare shirt mixed as light), matches the design over the shirt as the screen
//! shows it. DTF and sablon.
use studiozea_engine::render::{render_masked, Pattern, Settings, Shirt, Tone};
use studiozea_engine::sablon::{separate, DotStyle, InkSet, SepSettings};
use studiozea_engine::Prepared;

fn lin(v: f32) -> f32 {
    let v = v.clamp(0.0, 1.0);
    if v <= 0.04045 {
        v / 12.92
    } else {
        ((v + 0.055) / 1.055).powf(2.4)
    }
}

fn oklab(c: [f32; 3]) -> [f32; 3] {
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

const ROWS: usize = 4;

/// 4 rows of `rh` px: a grey ramp, a red ramp, white fading in, red fading in
fn chart(w: usize, rh: usize) -> (Vec<f32>, Vec<f32>, usize, usize) {
    let h = rh * ROWS;
    let mut rgb = vec![0f32; w * h * 3];
    let mut alpha = vec![1f32; w * h];
    for y in 0..h {
        for x in 0..w {
            let t = x as f32 / (w - 1) as f32;
            let (c, a) = match y / rh {
                0 => ([t; 3], 1.0),
                1 => ([t, 0.0, 0.0], 1.0),
                2 => ([1.0; 3], t),
                _ => ([0.85, 0.1, 0.12], t),
            };
            let q = y * w + x;
            rgb[q * 3..q * 3 + 3].copy_from_slice(&c);
            alpha[q] = a;
        }
    }
    (rgb, alpha, w, h)
}

/// mean delta E (OKLab x 100) per row between the print (RGBA8, alpha 255 = printed)
/// and the design over the shirt blended on sRGB values, both mixed as light over
/// `cell` x `cell` blocks
#[allow(clippy::too_many_arguments)]
fn delta_e(rgb: &[f32], alpha: &[f32], out: &[u8], w: usize, h: usize, shirt: [f32; 3], cell: usize, rh: usize) -> Vec<f32> {
    let sh = shirt.map(lin);
    let mut res = vec![(0f32, 0f32); h.div_ceil(rh)];
    for by in 0..h / cell {
        let (y0, y1) = (by * cell, (by + 1) * cell);
        if y0 / rh != (y1 - 1) / rh {
            continue;
        }
        for bx in 0..w / cell {
            let (mut d, mut p, mut al, mut n) = ([0f32; 3], [0f32; 3], 0f32, 0f32);
            for y in y0..y1 {
                for x in bx * cell..(bx + 1) * cell {
                    let q = y * w + x;
                    al += alpha[q];
                    n += 1.0;
                    for ch in 0..3 {
                        d[ch] += lin(alpha[q] * rgb[q * 3 + ch] + (1.0 - alpha[q]) * shirt[ch]);
                        p[ch] += if out[q * 4 + 3] == 255 { lin(out[q * 4 + ch] as f32 / 255.0) } else { sh[ch] };
                    }
                }
            }
            if al / n < 0.02 {
                continue;
            }
            let (a, b) = (oklab(d.map(|v| v / n)), oklab(p.map(|v| v / n)));
            let e = ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt() * 100.0;
            let r = &mut res[y0 / rh];
            r.0 += e;
            r.1 += 1.0;
        }
    }
    res.iter().map(|r| r.0 / r.1.max(1.0)).collect()
}

fn mean(v: &[f32]) -> f32 {
    v.iter().sum::<f32>() / v.len() as f32
}

const SHIRTS: [Shirt; 3] = [Shirt::Hitam, Shirt::Putih, Shirt::Warna([0.12, 0.23, 0.54])];

fn shirt_rgb(s: Shirt) -> [f32; 3] {
    studiozea_engine::sablon::shirt_rgb(&s)
}

#[test]
fn classic_tone_stays_the_default() {
    assert_eq!(Settings::default().tone, Tone::Klasik);
    // jobs saved before the tone existed keep the classic look
    let mut v = serde_json::to_value(Settings { tone: Tone::Presisi, ..Settings::default() }).unwrap();
    assert!(v.as_object_mut().unwrap().remove("tone").is_some());
    let s: Settings = serde_json::from_value(v).unwrap();
    assert_eq!(s.tone, Tone::Klasik);
    let s: Settings = serde_json::from_str(&serde_json::to_string(&Settings { tone: Tone::Presisi, ..Settings::default() }).unwrap()).unwrap();
    assert_eq!(s.tone, Tone::Presisi);
}

/// DTF: every pattern family prints the design's colours (classic prints mid greys,
/// dark colours and fades far too light)
#[test]
fn dtf_precise_tone_matches_the_design() {
    let (rgb, alpha, w, h) = chart(720, 60);
    for shirt in SHIRTS {
        for pattern in [Pattern::Am, Pattern::Fm, Pattern::Interlock] {
            let run = |tone| {
                let s = Settings { shirt, pattern, tone, ..Settings::default() };
                let out = render_masked(&rgb, &alpha, None, w, h, &s);
                delta_e(&rgb, &alpha, &out, w, h, shirt_rgb(shirt), (2.0 * s.dpi / s.lpi).round() as usize, 60)
            };
            let (k, p) = (run(Tone::Klasik), run(Tone::Presisi));
            println!("{shirt:?} {pattern:?}: klasik {k:.1?} presisi {p:.1?}");
            assert!(mean(&p) < 3.0, "{shirt:?} {pattern:?}: {p:?}");
            assert!(p.iter().all(|&e| e < 4.5), "{shirt:?} {pattern:?}: {p:?}");
            assert!(mean(&p) < 0.4 * mean(&k), "{shirt:?} {pattern:?}: {p:?} vs {k:?}");
        }
    }
}

/// DTF AM: the lightest tones print as sparse dots of the smallest printable size
/// instead of disappearing (35 LPI at 300 dpi lost up to ~4 % coverage)
#[test]
fn dtf_precise_tone_keeps_the_light_end() {
    let (w, h) = (240usize, 240usize);
    for v in [0.03f32, 0.06, 0.1] {
        // white on black: the coverage of white ink is the light share wanted
        let rgb = vec![studiozea_engine::light::srgb_exact(v); w * h * 3];
        let alpha = vec![1f32; w * h];
        let s = Settings { shirt: Shirt::Hitam, tone: Tone::Presisi, ..Settings::default() };
        let out = render_masked(&rgb, &alpha, None, w, h, &s);
        let mut light = 0f64;
        for px in out.chunks_exact(4) {
            if px[3] == 255 {
                light += lin(px[0] as f32 / 255.0) as f64;
            }
        }
        let got = light / (w * h) as f64;
        assert!((got - v as f64).abs() < 0.012, "wanted {v}, printed {got:.4}");
    }
}

/// sablon: fades and soft edges print as designed, in every dot style (classic fades
/// printed much lighter; on independent screens white base dots showed between the
/// colour's dots)
#[test]
fn sablon_precise_tone_matches_the_design() {
    let (rgb, alpha, w, h) = chart(720, 60);
    let p = Prepared { w, h, pre_w: w, src_box: [0, 0, w, h], rgb: rgb.clone(), alpha: alpha.clone(), bg: None, bg_used: None, solid: None, spot_edit: None };
    for shirt in SHIRTS {
        for style in [DotStyle::SatuSudut, DotStyle::Roset] {
            let sep = SepSettings { dot_style: style, colors: 4, ..Default::default() };
            let run = |tone| {
                let s = Settings { shirt, dpi: 300.0, tone, ..Settings::default() };
                let r = separate(&p, &s, &sep);
                // seen from a little farther than two cells: the rosette's own texture
                delta_e(&rgb, &alpha, &r.preview, w, h, shirt_rgb(shirt), (4.0 * 300.0 / sep.lpi).round() as usize, 60)
            };
            let (k, pr) = (run(Tone::Klasik), run(Tone::Presisi));
            println!("{shirt:?} {style:?}: klasik {k:.1?} presisi {pr:.1?}");
            // the fades. On a coloured shirt the screen's blend of a colour over it (on
            // sRGB values) bends off the light line from the shirt to the colour, which is
            // all that dots of the colour and the bare shirt between them can mix: red
            // fading in over navy is at best 3.7 away on average (classic: 5.7)
            let fade_max = if matches!(shirt, Shirt::Warna(_)) { 4.0 } else { 3.5 };
            for row in [2, 3] {
                assert!(pr[row] < fade_max, "{shirt:?} {style:?} row {row}: {pr:?}");
            }
            assert!(mean(&pr) < 3.0, "{shirt:?} {style:?}: {pr:?}");
            assert!(mean(&pr) < mean(&k), "{shirt:?} {style:?}: {pr:?} vs {k:?}");
        }
    }
}

/// sablon films of the precise tone print the coverage the light needs (one white film
/// on a black shirt: the light printed is coverage x the ink's opacity). A white design
/// fading in: every opacity, the light end too, far below the smallest printable dot
/// (that dot in a share of the cells). Opaque greys: the solver makes no colour of
/// sparse specks of a light ink on a dark shirt, nor of sparse pinholes in a solid ink
/// (grainy close up; a hand separation does the same), so they are exact from the
/// smallest dot to the smallest hole, and beyond print nothing / solid or that dot /
/// hole in every cell
#[test]
fn sablon_precise_films_print_their_coverage() {
    let (n, pw, h) = (11usize, 90usize, 300usize);
    let w = n * pw;
    let sep = SepSettings { ink_set: InkSet::Grayscale, colors: 1, drop_below: 0.0, ..Default::default() };
    // the smallest printable dot as a share of a cell
    let dot = studiozea_engine::dtf::minarea_px(300.0) as f64 / (300.0 / sep.lpi).powi(2);
    for fade in [true, false] {
        let mut rgb = vec![0f32; w * h * 3];
        let mut alpha = vec![1f32; w * h];
        for y in 0..h {
            for x in 0..w {
                let g = (x / pw) as f32 / (n - 1) as f32;
                let q = y * w + x;
                if fade {
                    rgb[q * 3..q * 3 + 3].copy_from_slice(&[1.0; 3]);
                    alpha[q] = g;
                } else {
                    rgb[q * 3..q * 3 + 3].copy_from_slice(&[g; 3]);
                }
            }
        }
        let p = Prepared { w, h, pre_w: w, src_box: [0, 0, w, h], rgb, alpha, bg: None, bg_used: None, solid: None, spot_edit: None };
        let s = Settings { shirt: Shirt::Hitam, dpi: 300.0, tone: Tone::Presisi, ..Settings::default() };
        let r = separate(&p, &s, &sep);
        assert_eq!(r.films.len(), 1);
        let f = &r.films[0];
        for i in 1..n - 1 {
            let g = i as f32 / (n - 1) as f32;
            let want = (lin(g) / f.ink.opacity).min(1.0) as f64;
            let mut c = 0f64;
            let mut cnt = 0f64;
            for y in 30..h - 30 {
                for x in i * pw + 15..(i + 1) * pw - 15 {
                    c += f.bits.get(y * w + x) as u8 as f64;
                    cnt += 1.0;
                }
            }
            let got = c / cnt;
            let kind = if fade { "fade" } else { "grey" };
            println!("{kind} {g:.1}: wanted {want:.3}, film {got:.3}");
            if !fade && (want < dot + 0.02 || want > 1.0 - dot - 0.02) {
                // past the smallest dot / hole: never a share of the cells only
                let sparse = (0.005..dot - 0.015).contains(&got) || (1.0 - dot + 0.015..0.995).contains(&got);
                assert!(!sparse, "{kind} {g}: film {got:.3} (smallest dot {dot:.3})");
                continue;
            }
            assert!((got - want).abs() < 0.015, "{kind} {g}: wanted {want:.3}, film {got:.3}");
        }
    }
}
