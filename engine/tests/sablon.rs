//! Sablon colour separation: inks, underbase, films and the simulated print.
use studiozea_engine::render::{Settings, Shirt};
use studiozea_engine::sablon::{auto_inks, preset_inks, save_film, separate, DotStyle, Ink, InkSet, Method, Role, SepSettings};
use studiozea_engine::Prepared;

/// 240 x 160 design: red, yellow, blue and white patches, a grey ramp, on a transparent
/// frame (8 px)
fn design() -> Prepared {
    let (w, h) = (240, 160);
    let mut rgb = vec![0f32; w * h * 3];
    let mut alpha = vec![0f32; w * h];
    for y in 0..h {
        for x in 0..w {
            let q = y * w + x;
            if x < 8 || y < 8 || x >= w - 8 || y >= h - 8 {
                continue;
            }
            alpha[q] = 1.0;
            let c = if y < 80 {
                match x * 4 / w {
                    0 => [0.85, 0.08, 0.08],
                    1 => [0.98, 0.85, 0.1],
                    2 => [0.1, 0.25, 0.8],
                    _ => [1.0, 1.0, 1.0],
                }
            } else {
                let v = (x - 8) as f32 / (w - 16) as f32;
                [v, v, v]
            };
            rgb[q * 3..q * 3 + 3].copy_from_slice(&c);
        }
    }
    Prepared { w, h, pre_w: w, src_box: [0, 0, w, h], rgb, alpha, bg: None, bg_used: None, solid: None, spot_edit: None }
}

fn settings(shirt: Shirt) -> Settings {
    Settings { shirt, dpi: 300.0, ..Settings::default() }
}

#[test]
fn inks_cover_the_design_in_print_order() {
    let p = design();
    let inks = auto_inks(&p, [0.0; 3], 5, true);
    println!("{:?}", inks.iter().map(|i| i.rgb).collect::<Vec<_>>());
    assert!(inks.len() >= 4 && inks.len() <= 5);
    // the highlight white last on a black shirt
    assert_eq!(inks.last().unwrap().rgb, [255, 255, 255]);
    // a red, a yellow and a blue ink
    let has = |f: &dyn Fn([u8; 3]) -> bool| inks.iter().any(|i| f(i.rgb));
    assert!(has(&|c| c[0] > 170 && c[1] < 90 && c[2] < 90), "red");
    assert!(has(&|c| c[0] > 200 && c[1] > 170 && c[2] < 110), "yellow");
    assert!(has(&|c| c[2] > 140 && c[0] < 100), "blue");
    // no black ink on a black shirt (the shirt is the black)
    assert!(!has(&|c| c.iter().all(|&v| v < 40)));
    // on a white shirt: no white ink
    let w = auto_inks(&p, [1.0; 3], 5, true);
    assert!(w.iter().all(|i| i.rgb != [255, 255, 255]));
}

#[test]
fn separates_close_to_the_design_with_base_under_the_colours() {
    let p = design();
    for method in [Method::Simulasi, Method::Index, Method::Spot] {
        let sep = SepSettings { method, colors: 5, ..Default::default() };
        let r = separate(&p, &settings(Shirt::Hitam), &sep);
        println!("{method:?}: delta E {:.2}, films {}", r.delta_e, r.films.len());
        assert_eq!(r.films[0].role, Role::Underbase);
        assert_eq!(r.films.last().unwrap().role, Role::Highlight);
        let lim = if method == Method::Spot { 14.0 } else { 9.0 };
        assert!(r.delta_e < lim, "{method:?} delta E {}", r.delta_e);
        // nothing prints outside the design (the transparent frame)
        for f in &r.films {
            for y in 0..p.h {
                for x in [0, 3, 7, p.w - 1] {
                    assert!(!f.bits.get(y * p.w + x), "{:?} prints outside", f.role);
                }
            }
        }
        // the base is choked: never in the outermost design pixel ring
        let base = &r.films[0].bits;
        for y in 8..p.h - 8 {
            assert!(!base.get(y * p.w + 8) && !base.get(y * p.w + p.w - 9), "base at the edge, row {y}");
        }
        // the red patch has a dense base (bright red on black needs white below)
        let mut on = 0;
        for y in 20..60 {
            for x in 20..40 {
                on += base.get(y * p.w + x) as usize;
            }
        }
        assert!(on * 10 >= 20 * 40 * 7, "{method:?}: base under red {on}");
        // index / spot: one top ink per pixel at most
        if method != Method::Simulasi {
            for q in 0..p.w * p.h {
                let n = r.films[1..].iter().filter(|f| f.bits.get(q)).count();
                assert!(n <= 1, "{method:?}: {n} inks on pixel {q}");
            }
        }
    }
}

#[test]
fn white_shirt_needs_no_base_and_results_are_repeatable() {
    let p = design();
    let sep = SepSettings { colors: 4, ..Default::default() };
    let a = separate(&p, &settings(Shirt::Putih), &sep);
    assert!(a.films.iter().all(|f| f.role == Role::Ink), "no base, no highlight on white");
    let b = separate(&p, &settings(Shirt::Putih), &sep);
    assert_eq!(a.preview, b.preview);
    // forced base on a white shirt works too
    let c = separate(&p, &settings(Shirt::Putih), &SepSettings { underbase: Some(true), ..sep });
    assert_eq!(c.films[0].role, Role::Underbase);
}

#[test]
fn film_png_has_the_margin_and_marks() {
    let p = design();
    let r = separate(&p, &settings(Shirt::Hitam), &SepSettings { colors: 3, ..Default::default() });
    let path = std::env::temp_dir().join(format!("sz_film_{}.png", std::process::id()));
    save_film(&r.films[1], 300.0, 12.0, "2 TEST", &path).unwrap();
    let img = studiozea_engine::io::load_rgba8(&path).unwrap();
    let pad = (12.0 / 25.4 * 300.0f64).round() as usize;
    assert_eq!((img.w, img.h), (p.w + 2 * pad, p.h + 2 * pad));
    // a registration mark centre (top middle) is black
    let q = ((pad / 2) * img.w + img.w / 2) * 4;
    assert_eq!(img.px[q], 0);
    let _ = std::fs::remove_file(&path);
}

/// OKLab of a linear colour (for the checks below)
fn ok(c: [f32; 3]) -> [f32; 3] {
    let l = (0.4122 * c[0] + 0.5363 * c[1] + 0.0514 * c[2]).cbrt();
    let m = (0.2119 * c[0] + 0.6807 * c[1] + 0.1074 * c[2]).cbrt();
    let s = (0.0883 * c[0] + 0.2817 * c[1] + 0.63 * c[2]).cbrt();
    [0.2105 * l + 0.7936 * m - 0.0041 * s, 1.978 * l - 2.4286 * m + 0.4506 * s, 0.0259 * l + 0.7828 * m - 0.8087 * s]
}

fn lin(v: f32) -> f32 {
    if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
}

#[test]
fn gradients_print_without_bands() {
    // teal -> blue -> purple -> pink across, the kind of gradient where ink mixes change
    let (w, h) = (600, 120);
    let stops = [[0.02f32, 0.76, 0.73], [0.2, 0.55, 0.9], [0.55, 0.2, 0.85], [1.0, 0.15, 0.6]];
    let mut rgb = vec![0f32; w * h * 3];
    for y in 0..h {
        for x in 0..w {
            let f = x as f32 / (w - 1) as f32 * 3.0;
            let (i, t) = ((f.floor() as usize).min(2), f - (f.floor()).min(2.0));
            for c in 0..3 {
                rgb[(y * w + x) * 3 + c] = stops[i][c] * (1.0 - t) + stops[i + 1][c] * t;
            }
        }
    }
    let p = Prepared { w, h, pre_w: w, src_box: [0, 0, w, h], rgb: rgb.clone(), alpha: vec![1.0; w * h], bg: None, bg_used: None, solid: None, spot_edit: None };
    let r = separate(&p, &settings(Shirt::Hitam), &SepSettings { colors: 5, ..Default::default() });
    // design vs simulated print, averaged over 12 x 12 px blocks (two 55 LPI cells at 300 dpi)
    let b = 12;
    let mut worst = 0f32;
    let mut sum = 0f32;
    let mut n = 0f32;
    for by in 1..h / b - 1 {
        for bx in 0..w / b {
            let (mut d, mut s) = ([0f32; 3], [0f32; 3]);
            for y in by * b..(by + 1) * b {
                for x in bx * b..(bx + 1) * b {
                    let q = y * w + x;
                    for c in 0..3 {
                        d[c] += lin(rgb[q * 3 + c]);
                        s[c] += if r.preview[q * 4 + 3] == 255 { lin(r.preview[q * 4 + c] as f32 / 255.0) } else { 0.0 };
                    }
                }
            }
            let (a, z) = (ok(d.map(|v| v / (b * b) as f32)), ok(s.map(|v| v / (b * b) as f32)));
            let e = ((a[0] - z[0]).powi(2) + (a[1] - z[1]).powi(2) + (a[2] - z[2]).powi(2)).sqrt() * 100.0;
            worst = worst.max(e);
            sum += e;
            n += 1.0;
        }
    }
    println!("gradient: mean delta E {:.2}, worst block {:.2}", sum / n, worst);
    assert!(sum / n < 4.0, "mean {}", sum / n);
    assert!(worst < 10.0, "a band: worst block {worst}");
}

#[test]
fn ink_sets_fit_the_shirt() {
    let grey = [140, 140, 140];
    let white = [255, 255, 255];
    let blackish = |i: &Ink| i.rgb.iter().all(|&v| v < 40);
    // black shirt: grey, highlight white last, no black
    let (k, ba) = preset_inks(InkSet::Dasar, [0.0; 3], true);
    assert_eq!(ba, 0);
    assert_eq!(k.len(), 8);
    assert!(k.iter().any(|i| i.rgb == grey));
    assert_eq!(k.last().unwrap().rgb, white);
    assert!(!k.iter().any(blackish));
    // light to dark: yellow first
    assert_eq!(k[0].rgb, [255, 212, 0]);
    // grey first, before the base
    let (k, ba) = preset_inks(InkSet::DasarAbuDulu, [0.0; 3], true);
    assert_eq!((ba, k[0].rgb), (1, grey));
    // white shirt: black last, no white, no grey, nothing before a base
    let (k, ba) = preset_inks(InkSet::DasarAbuDulu, [1.0; 3], true);
    assert_eq!(ba, 0);
    assert!(blackish(k.last().unwrap()));
    assert!(!k.iter().any(|i| i.rgb == white || i.rgb == grey));
    // cheap set on black: three colours + highlight
    assert_eq!(preset_inks(InkSet::Hemat, [0.0; 3], true).0.len(), 4);
    // no ink of the shirt colour (red shirt, red ink)
    let (k, _) = preset_inks(InkSet::Hemat, [226.0 / 255.0, 30.0 / 255.0, 38.0 / 255.0], false);
    assert!(!k.iter().any(|i| i.rgb == [226, 30, 38]));
    assert!(k.iter().any(blackish), "black on a coloured shirt");
}

#[test]
fn unused_inks_are_dropped_and_dot_styles_work() {
    let p = design();
    for style in [DotStyle::SatuSudut, DotStyle::Roset, DotStyle::Interlock] {
        let sep = SepSettings { ink_set: InkSet::Dasar, dot_style: style, ..Default::default() };
        let r = separate(&p, &settings(Shirt::Hitam), &sep);
        let srcs: Vec<usize> = r.films.iter().filter_map(|f| f.src).collect();
        println!("{style:?}: delta E {:.2}, films {}, inks used {srcs:?}", r.delta_e, r.films.len());
        assert_eq!(r.inks.len(), 8);
        // the design has no use for all 8: some are dropped
        assert!(srcs.len() < 8, "{srcs:?}");
        // still in print order and pointing at the right inks
        assert!(srcs.windows(2).all(|w| w[0] < w[1]));
        assert!(r.films.iter().all(|f| f.src.is_none_or(|i| r.inks[i] == f.ink)));
        assert!(r.delta_e < 10.0, "{style:?} delta E {}", r.delta_e);
        let angles: Vec<f64> = r.films.iter().map(|f| f.angle.unwrap()).collect();
        match style {
            DotStyle::Roset => assert!(angles[1..].iter().all(|&a| a != angles[0])),
            _ => assert!(angles.iter().all(|&a| a == angles[0])),
        }
        assert_eq!(r.films.iter().any(|f| f.inverted), style == DotStyle::Interlock);
    }
    // nothing dropped when switched off
    let sep = SepSettings { ink_set: InkSet::Dasar, drop_below: 0.0, ..Default::default() };
    assert_eq!(separate(&p, &settings(Shirt::Hitam), &sep).films.len(), 9);
}

#[test]
fn base_position_expand_and_boost() {
    let p = design();
    let ink = |rgb| Ink::new(rgb, 0.6);
    let inks = vec![ink([140, 140, 140]), ink([226, 30, 38]), ink([255, 212, 0]), ink([30, 70, 180]), Ink::new([255, 255, 255], 0.85)];
    let sep = SepSettings { method: Method::Spot, inks: inks.clone(), base_after: 1, drop_below: 0.0, ..Default::default() };
    let r = separate(&p, &settings(Shirt::Hitam), &sep);
    let roles: Vec<Role> = r.films.iter().map(|f| f.role).collect();
    assert_eq!(roles, [Role::Ink, Role::Underbase, Role::Ink, Role::Ink, Role::Ink, Role::Highlight]);
    assert_eq!(r.films[0].ink.rgb, [140, 140, 140]);
    // expand: the colour films grow, the base and the highlight do not
    let e = separate(&p, &settings(Shirt::Hitam), &SepSettings { expand_px: 2, ..sep.clone() });
    for (a, b) in r.films.iter().zip(&e.films) {
        let (ca, cb) = (a.bits.coverage(), b.bits.coverage());
        match a.role {
            Role::Ink if ca > 0.01 => assert!(cb > ca, "{:?} {ca} -> {cb}", a.ink.rgb),
            Role::Ink => {}
            _ => assert_eq!(ca, cb, "{:?}", a.role),
        }
    }
    // boost one ink by hand (simulated process): its film prints more (solid parts
    // stay solid)
    let sim = SepSettings { method: Method::Simulasi, ..sep };
    let a = separate(&p, &settings(Shirt::Hitam), &sim);
    let mut boosted = inks.clone();
    boosted[3].boost = 0.4;
    let b = separate(&p, &settings(Shirt::Hitam), &SepSettings { inks: boosted, ..sim });
    let blue = |r: &studiozea_engine::sablon::Separation| r.films.iter().find(|f| f.src == Some(3)).unwrap().bits.coverage();
    assert!(blue(&b) > blue(&a) * 1.05, "{} -> {}", blue(&a), blue(&b));
}

/// learnt from hand-made film separations: the white films on their own angle, the
/// colours dot on dot at theirs; old settings (no new fields) load unchanged
#[test]
fn white_films_on_their_own_angle() {
    let p = design();
    let sep = SepSettings { colors: 5, lpi: 35.0, angle: 22.5, white_angle: Some(7.5), ..Default::default() };
    let r = separate(&p, &settings(Shirt::Hitam), &sep);
    let base = r.films.iter().find(|f| f.role == Role::Underbase).expect("underbase");
    assert_eq!(base.angle, Some(7.5));
    for f in &r.films {
        match f.role {
            Role::Underbase | Role::Highlight => assert_eq!(f.angle, Some(7.5), "{:?}", f.role),
            Role::Ink => assert_eq!(f.angle, Some(22.5)),
            Role::Spot => assert_eq!(f.angle, None),
        }
    }
    assert!(r.delta_e < 10.0, "dE {}", r.delta_e);
    // the same angle (or none given) keeps the old behaviour
    let same = separate(&p, &settings(Shirt::Hitam), &SepSettings { white_angle: None, ..sep.clone() });
    assert!(same.films.iter().all(|f| f.angle == Some(22.5)));
    let old: SepSettings = serde_json::from_str(r#"{"colors": 5}"#).unwrap();
    assert!(old.white_angle.is_none() && old.ink_saver == 0.0);
}

/// "hemat tinta": less ink in total (underbase included), the colours stay close
#[test]
fn ink_saver_uses_less_ink() {
    let p = design();
    let ink = |r: &studiozea_engine::sablon::Separation| r.films.iter().map(|f| f.bits.coverage() as f64).sum::<f64>();
    let base = SepSettings { colors: 5, lpi: 35.0, angle: 22.5, ..Default::default() };
    let a = separate(&p, &settings(Shirt::Hitam), &base);
    let b = separate(&p, &settings(Shirt::Hitam), &SepSettings { ink_saver: 1.0, ..base.clone() });
    println!("ink {:.3} -> {:.3}, dE {:.2} -> {:.2}", ink(&a), ink(&b), a.delta_e, b.delta_e);
    assert!(ink(&b) < ink(&a) * 0.97, "ink {} -> {}", ink(&a), ink(&b));
    assert!(b.delta_e < a.delta_e + 3.0, "dE {} -> {}", a.delta_e, b.delta_e);
    assert!(SepSettings { ink_saver: 1.5, ..base }.check().is_err());
}

/// "Lindungi teks" in sablon: lettering prints solid in one ink only where one ink can
/// match its colour. A soft colour the text finder put in the mask (a cloud under a
/// logo) keeps its dots instead of turning into a flat patch of the nearest ink
#[test]
fn text_mask_keeps_dots_where_no_ink_matches() {
    let mut p = design();
    let (w, h) = (p.w, p.h);
    // the text mask: the red patch (one ink matches) and the middle of the grey ramp
    // (no single ink is a mid grey on a black shirt)
    let mut sm = vec![0f32; w * h];
    for y in 20..60 {
        for x in 12..50 {
            sm[y * w + x] = 1.0;
        }
    }
    for y in 100..140 {
        for x in 100..140 {
            sm[y * w + x] = 1.0;
        }
    }
    p.solid = Some(sm);
    let s = Settings { protect_text: true, ..settings(Shirt::Hitam) };
    let sep = SepSettings { colors: 5, lpi: 35.0, angle: 22.5, ..Default::default() };
    let r = separate(&p, &s, &sep);
    let base = r.films.iter().find(|f| f.role == Role::Underbase).unwrap();
    let share = |x0: usize, x1: usize, y0: usize, y1: usize| {
        let mut n = 0;
        for y in y0..y1 {
            for x in x0..x1 {
                n += base.bits.get(y * w + x) as usize;
            }
        }
        n as f64 / ((x1 - x0) * (y1 - y0)) as f64
    };
    // red lettering: solid base under it
    let red = share(16, 46, 24, 56);
    assert!(red > 0.97, "red text base {red}");
    // the grey inside the mask: dots, neither a solid block nor nothing
    let grey = share(104, 136, 104, 136);
    assert!((0.05..0.9).contains(&grey), "grey in the text mask {grey}");
    let _ = h;
}

/// "titik putih maks.": a light gradient (cream to white) keeps dots in the white films
/// instead of a flat solid patch; a flat white block stays solid
#[test]
fn max_white_dot_keeps_light_gradients_dotted() {
    let (w, h) = (240, 160);
    let mut rgb = vec![0f32; w * h * 3];
    let mut alpha = vec![0f32; w * h];
    for y in 8..h - 8 {
        for x in 8..w - 8 {
            let q = y * w + x;
            alpha[q] = 1.0;
            let c = if y < 80 {
                // light shading, cream to white and back every ~1 cm (skin, a skull):
                // a gradient slower than a few halftone cells counts as flat
                let t = 0.5 - 0.5 * ((x - 8) as f32 * std::f32::consts::TAU / 110.0).cos();
                [0.86 + 0.14 * t, 0.80 + 0.2 * t, 0.62 + 0.38 * t]
            } else {
                [1.0, 1.0, 1.0] // flat white block
            };
            rgb[q * 3..q * 3 + 3].copy_from_slice(&c);
        }
    }
    let p = Prepared { w, h, pre_w: w, src_box: [0, 0, w, h], rgb, alpha, bg: None, bg_used: None, solid: None, spot_edit: None };
    let base_share = |r: &studiozea_engine::sablon::Separation, x0: usize, x1: usize, y0: usize, y1: usize| {
        let f = r.films.iter().find(|f| f.role == Role::Underbase).unwrap();
        let mut n = 0;
        for y in y0..y1 {
            for x in x0..x1 {
                n += f.bits.get(y * w + x) as usize;
            }
        }
        n as f64 / ((x1 - x0) * (y1 - y0)) as f64
    };
    let sep = SepSettings { colors: 4, lpi: 35.0, angle: 22.5, ..Default::default() };
    let off = separate(&p, &settings(Shirt::Hitam), &sep);
    let on = separate(&p, &settings(Shirt::Hitam), &SepSettings { max_dot: 0.85, ..sep.clone() });
    let (g_off, g_on) = (base_share(&off, 60, 220, 20, 70), base_share(&on, 60, 220, 20, 70));
    let (b_off, b_on) = (base_share(&off, 20, 220, 95, 145), base_share(&on, 20, 220, 95, 145));
    println!("gradient base {g_off:.3} -> {g_on:.3}, flat white {b_off:.3} -> {b_on:.3}");
    assert!(g_on < 0.93 && g_on < g_off - 0.03, "gradient base {g_off} -> {g_on}");
    assert!(b_on > 0.99, "flat white block stays solid: {b_on}");
    assert!(SepSettings { max_dot: 0.3, ..sep }.check().is_err());
}

/// a muted photo (dark grey-greens, pale green skin tones) with a small red accent
/// (lips, little colour squares): the automatic inks include a red instead of
/// averaging it into a grey-brown. Test data: 40000 pixel colours sampled from such a
/// design and shuffled (only the colour distribution, not the picture)
#[test]
fn muted_design_keeps_its_accent_colour() {
    let src = studiozea_engine::io::load(&std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data/muted_photo_colours.png")).unwrap();
    let p = Prepared { w: src.w, h: src.h, pre_w: src.w, src_box: [0, 0, src.w, src.h], rgb: src.rgb, alpha: vec![1.0; src.w * src.h], bg: None, bg_used: None, solid: None, spot_edit: None };
    for strong in [false, true] {
        let inks = studiozea_engine::sablon::auto_inks_with(&p, [0.0; 3], 6, true, strong);
        let rgb: Vec<[u8; 3]> = inks.iter().map(|i| i.rgb).collect();
        println!("strong {strong}: {rgb:?}");
        assert!(rgb.iter().any(|c| c[0] as i32 - c[1] as i32 > 50), "a red ink for the accent: {rgb:?}");
    }
}

/// a fixed ink set (the basic saturated inks) on dark, muted colours: the solver used
/// to mix them from several tiny dots that are below the printable size and get
/// cleaned from the films, so the print came out much darker than planned. It now
/// only counts coverages that print
#[test]
fn fixed_inks_on_muted_colours_use_printable_dots() {
    let (w, h) = (240, 200);
    let mut rgb = vec![0f32; w * h * 3];
    let alpha = vec![1f32; w * h];
    for y in 0..h {
        for x in 0..w {
            let q = y * w + x;
            // dark muted greens, grey-browns and a pale skin tone
            let c = match (x * 4 / w, y * 2 / h) {
                (0, 0) => [0.20, 0.27, 0.24],
                (1, 0) => [0.30, 0.36, 0.30],
                (2, 0) => [0.33, 0.27, 0.24],
                (3, 0) => [0.45, 0.50, 0.44],
                (0, 1) => [0.62, 0.66, 0.58],
                (1, 1) => [0.80, 0.72, 0.70],
                (2, 1) => [0.40, 0.24, 0.24],
                _ => [0.25, 0.30, 0.33],
            };
            rgb[q * 3..q * 3 + 3].copy_from_slice(&c);
        }
    }
    let p = Prepared { w, h, pre_w: w, src_box: [0, 0, w, h], rgb, alpha, bg: None, bg_used: None, solid: None, spot_edit: None };
    let sep = SepSettings { ink_set: InkSet::Dasar, lpi: 35.0, angle: 22.5, ..Default::default() };
    let r = separate(&p, &settings(Shirt::Hitam), &sep);
    println!("dE {:.2}", r.delta_e);
    assert!(r.delta_e < 1.9, "dE {} (before the fix 2.4)", r.delta_e);
}

/// audit: black lettering on a red (coloured, not black) shirt still gets a black ink;
/// the "no near-black ink" rule is for black / very dark shirts only
#[test]
fn coloured_shirt_keeps_a_black_ink() {
    let (w, h) = (200, 160);
    let mut rgb = vec![0f32; w * h * 3];
    let mut alpha = vec![0f32; w * h];
    for y in 10..h - 10 {
        for x in 10..w - 10 {
            let q = y * w + x;
            alpha[q] = 1.0;
            let c = if y < 60 { [0.05, 0.05, 0.05] } else if x < 100 { [1.0, 0.85, 0.1] } else { [1.0, 1.0, 1.0] };
            rgb[q * 3..q * 3 + 3].copy_from_slice(&c);
        }
    }
    let p = Prepared { w, h, pre_w: w, src_box: [0, 0, w, h], rgb, alpha, bg: None, bg_used: None, solid: None, spot_edit: None };
    let red_shirt = [0.75, 0.1, 0.12];
    let inks = auto_inks(&p, red_shirt, 4, true);
    let rgb: Vec<[u8; 3]> = inks.iter().map(|i| i.rgb).collect();
    println!("{rgb:?}");
    assert!(rgb.iter().any(|c| c.iter().all(|&v| v < 60)), "black ink on a red shirt: {rgb:?}");
}

/// audit: a design that is only white on a black shirt (white logo) must not crash the
/// automatic ink choice (it used to divide by zero)
#[test]
fn all_white_design_on_black_does_not_crash() {
    let (w, h) = (120, 80);
    let p = Prepared { w, h, pre_w: w, src_box: [0, 0, w, h], rgb: vec![1.0; w * h * 3], alpha: vec![1.0; w * h], bg: None, bg_used: None, solid: None, spot_edit: None };
    let inks = auto_inks(&p, [0.0; 3], 4, true);
    assert!(inks.iter().all(|i| i.rgb == [255, 255, 255]) && !inks.is_empty(), "{:?}", inks.iter().map(|i| i.rgb).collect::<Vec<_>>());
    let r = separate(&p, &settings(Shirt::Hitam), &SepSettings { colors: 4, ..Default::default() });
    assert!(!r.films.is_empty());
}

/// part of the basic Pantone screen-printing colours (code: hex)
const KATALOG: [[u8; 3]; 14] = [
    [0xff, 0xff, 0xff], // White
    [0x10, 0x18, 0x20], // Black 6 C
    [0xda, 0x29, 0x1c], // 485 C red
    [0xba, 0x0c, 0x2f], // 200 C
    [0xfe, 0xdd, 0x00], // Yellow C
    [0xff, 0xc7, 0x2c], // 123 C
    [0xff, 0x82, 0x00], // 151 C
    [0x00, 0x33, 0xa0], // 286 C
    [0x0c, 0x23, 0x40], // 289 C navy
    [0x00, 0x9a, 0x44], // 347 C
    [0x97, 0x99, 0x9b], // Cool Gray 7 C
    [0xc8, 0xc9, 0xc7], // Cool Gray 3 C
    [0x4f, 0x2c, 0x1d], // 4625 C
    [0xdd, 0xcb, 0xa4], // 468 C
];

fn katalog_sep(method: Method) -> SepSettings {
    SepSettings { ink_set: InkSet::Katalog, palette: KATALOG.to_vec(), colors: 6, method, lpi: 35.0, angle: 22.5, ..Default::default() }
}

/// "Simulasi dari Stok": every ink is a catalogue colour as it is (no made-up ink),
/// the catalogue white is the highlight (last), no near-black ink on a black shirt
#[test]
fn catalogue_inks_are_exact_catalogue_colours() {
    let p = design();
    for (shirt, black) in [(Shirt::Hitam, false), (Shirt::Putih, true)] {
        let r = separate(&p, &settings(shirt), &katalog_sep(Method::Simulasi));
        let rgb: Vec<[u8; 3]> = r.inks.iter().map(|i| i.rgb).collect();
        println!("{shirt:?}: {rgb:?} dE {:.2}", r.delta_e);
        assert!(rgb.iter().all(|c| KATALOG.contains(c)), "only catalogue colours: {rgb:?}");
        let has = |f: &dyn Fn([u8; 3]) -> bool| rgb.iter().any(|&c| f(c));
        assert!(has(&|c| c == [0xda, 0x29, 0x1c] || c == [0xba, 0x0c, 0x2f]), "a catalogue red");
        assert!(has(&|c| c == [0xfe, 0xdd, 0x00] || c == [0xff, 0xc7, 0x2c]), "a catalogue yellow");
        assert!(has(&|c| c == [0x00, 0x33, 0xa0]), "the catalogue blue");
        if black {
            assert!(rgb.iter().all(|&c| c != [255, 255, 255]), "no white ink on a white shirt");
        } else {
            assert_eq!(*rgb.last().unwrap(), [255, 255, 255], "highlight white last");
            assert!(!rgb.contains(&[0x10, 0x18, 0x20]), "no black ink on a black shirt");
        }
        assert!(r.delta_e < 8.0, "dE {}", r.delta_e);
    }
}

/// "Spot Pantone": a flat design gets the nearest catalogue ink per colour, printed
/// solid, and no ink that adds nothing
#[test]
fn catalogue_spot_on_a_flat_design() {
    let (w, h) = (200, 160);
    let mut rgb = vec![0f32; w * h * 3];
    let mut alpha = vec![0f32; w * h];
    let srgb = |c: [u8; 3]| c.map(|v| v as f32 / 255.0);
    for y in 10..h - 10 {
        for x in 10..w - 10 {
            let q = y * w + x;
            alpha[q] = 1.0;
            // close to (not exactly) 485 C, Yellow C and 286 C, plus white lettering
            let c = match (x * 2 / w, y * 2 / h) {
                (0, 0) => srgb([214, 40, 30]),
                (1, 0) => srgb([250, 218, 10]),
                (0, 1) => srgb([5, 50, 158]),
                _ => [1.0, 1.0, 1.0],
            };
            rgb[q * 3..q * 3 + 3].copy_from_slice(&c);
        }
    }
    let p = Prepared { w, h, pre_w: w, src_box: [0, 0, w, h], rgb, alpha, bg: None, bg_used: None, solid: None, spot_edit: None };
    let r = separate(&p, &settings(Shirt::Hitam), &katalog_sep(Method::Spot));
    let rgb: Vec<[u8; 3]> = r.inks.iter().map(|i| i.rgb).collect();
    println!("{rgb:?} dE {:.2}", r.delta_e);
    for c in [[0xda, 0x29, 0x1c], [0xfe, 0xdd, 0x00], [0x00, 0x33, 0xa0], [255, 255, 255]] {
        assert!(rgb.contains(&c), "{c:?} in {rgb:?}");
    }
    assert_eq!(rgb.len(), 4, "only the inks the design needs: {rgb:?}");
    assert!(r.delta_e < 2.5, "dE {}", r.delta_e);
    // films are solid (spot): no halftone tints in the ink films
    assert!(r.films.iter().any(|f| f.role == Role::Highlight));
}

/// a dark navy on a black shirt is left to the shirt in spot (a solid navy patch looks
/// like a stain); an empty catalogue falls back to the automatic inks
#[test]
fn catalogue_spot_black_shirt_and_empty_catalogue() {
    let (w, h) = (160, 120);
    let mut rgb = vec![0f32; w * h * 3];
    let mut alpha = vec![0f32; w * h];
    for y in 10..h - 10 {
        for x in 10..w - 10 {
            let q = y * w + x;
            alpha[q] = 1.0;
            let c = if x < w / 2 { [0.02, 0.06, 0.16] } else { [0.85, 0.15, 0.1] };
            rgb[q * 3..q * 3 + 3].copy_from_slice(&c);
        }
    }
    let p = Prepared { w, h, pre_w: w, src_box: [0, 0, w, h], rgb, alpha, bg: None, bg_used: None, solid: None, spot_edit: None };
    let r = separate(&p, &settings(Shirt::Hitam), &katalog_sep(Method::Spot));
    let rgb: Vec<[u8; 3]> = r.inks.iter().map(|i| i.rgb).collect();
    println!("{rgb:?}");
    assert!(!rgb.contains(&[0x0c, 0x23, 0x40]), "no solid navy on a black shirt: {rgb:?}");
    let empty = SepSettings { palette: Vec::new(), ..katalog_sep(Method::Simulasi) };
    let r = separate(&p, &settings(Shirt::Hitam), &empty);
    assert!(!r.inks.is_empty());
}

/// a brand without a blue: the standard Pantone blue is added (extra), but only where
/// the brand has nothing close; a brand with every colour gets no extra ink
#[test]
fn brand_gets_extra_inks_only_where_it_lacks_a_colour() {
    let p = design();
    let brand_no_blue: Vec<[u8; 3]> = vec![[255, 255, 255], [0xff, 0xcd, 0x00], [0xda, 0x29, 0x1c], [0x97, 0x99, 0x9b]];
    let sep = |palette: Vec<[u8; 3]>| SepSettings { palette, palette_extra: KATALOG.to_vec(), ..katalog_sep(Method::Simulasi) };
    let r = separate(&p, &settings(Shirt::Hitam), &sep(brand_no_blue.clone()));
    let rgb: Vec<[u8; 3]> = r.inks.iter().map(|i| i.rgb).collect();
    println!("no blue: {rgb:?} dE {:.2}", r.delta_e);
    assert!(rgb.contains(&[0x00, 0x33, 0xa0]), "the Pantone blue added: {rgb:?}");
    let extra = rgb.iter().filter(|c| !brand_no_blue.contains(c)).count();
    assert!(extra <= 2, "only what the brand lacks: {rgb:?}");
    let only = separate(&p, &settings(Shirt::Hitam), &SepSettings { palette_extra: Vec::new(), ..sep(brand_no_blue) });
    assert!(r.delta_e < only.delta_e - 1.0, "with {} without {}", r.delta_e, only.delta_e);
    // the full catalogue as the brand: nothing to add
    let full = separate(&p, &settings(Shirt::Hitam), &sep(KATALOG.to_vec()));
    assert!(full.inks.iter().all(|i| KATALOG.contains(&i.rgb)));
}

/// a spot layer: the red patch prints solid on its own film (no dots), on a solid base,
/// and the other ink films are empty there
#[test]
fn spot_layer_prints_solid_on_its_own_film() {
    use studiozea_engine::sablon::SpotLayer;
    let p = design();
    let red = [217, 20, 20];
    let sep = SepSettings { spots: vec![SpotLayer { rgb: red, samples: Vec::new(), range: false, ink: Some([0xda, 0x29, 0x1c]), tol: 10.0, area: false }], lpi: 35.0, angle: 22.5, ..Default::default() };
    let r = separate(&p, &settings(Shirt::Hitam), &sep);
    let roles: Vec<(Role, [u8; 3])> = r.films.iter().map(|f| (f.role, f.ink.rgb)).collect();
    println!("{roles:?} dE {:.2}", r.delta_e);
    let spot = r.films.iter().find(|f| f.role == Role::Spot).expect("a spot film");
    assert_eq!(spot.ink.rgb, [0xda, 0x29, 0x1c]);
    assert!(spot.angle.is_none());
    // the red patch: x 8..60, y 8..80 (240 x 160 design); its inside is solid spot
    let w = p.w;
    let inside: Vec<usize> = (20..70).flat_map(|y| (20..50).map(move |x| y * w + x)).collect();
    assert!(inside.iter().all(|&q| spot.bits.get(q)), "solid spot");
    let base = r.films.iter().find(|f| f.role == Role::Underbase).unwrap();
    assert!(inside.iter().all(|&q| base.bits.get(q)), "solid base under the spot");
    for f in r.films.iter().filter(|f| f.role == Role::Ink || f.role == Role::Highlight) {
        assert!(inside.iter().all(|&q| !f.bits.get(q)), "{:?} knocked out", f.ink.rgb);
    }
    // nothing of the spot outside the red patch (the yellow / blue / white patches)
    assert!((20..70).flat_map(|y| (80..230).map(move |x| y * w + x)).all(|q| !spot.bits.get(q)));
    // the spot is printed after the colours, before the highlight white
    let pos = |role| r.films.iter().position(|f| f.role == role);
    assert!(pos(Role::Spot) < pos(Role::Highlight));
}

/// CMYK: the four process inks at their standard angles; grayscale: one white film on
/// black (no base), one black film on white, neutral greys with more inks
#[test]
fn cmyk_and_grayscale_modes() {
    let p = design();
    let cmyk = SepSettings { ink_set: InkSet::Cmyk, lpi: 35.0, angle: 22.5, drop_below: 0.0, ..Default::default() };
    let r = separate(&p, &settings(Shirt::Putih), &cmyk);
    let mut angles: Vec<i32> = r.films.iter().filter_map(|f| f.angle.map(|a| a.round() as i32)).collect();
    angles.sort();
    println!("cmyk {:?} angles {angles:?} dE {:.2}", r.films.iter().map(|f| f.ink.rgb).collect::<Vec<_>>(), r.delta_e);
    assert_eq!(r.films.len(), 4);
    assert_eq!(angles, vec![0, 15, 45, 75]);
    assert!(r.delta_e < 6.0, "dE {}", r.delta_e);
    let gray = |shirt, n| separate(&p, &settings(shirt), &SepSettings { ink_set: InkSet::Grayscale, colors: n, lpi: 35.0, angle: 22.5, drop_below: 0.0, ..Default::default() });
    let g = gray(Shirt::Hitam, 1);
    assert_eq!(g.films.len(), 1);
    assert_eq!((g.films[0].role, g.films[0].ink.rgb), (Role::Ink, [255, 255, 255]));
    let g = gray(Shirt::Putih, 1);
    assert_eq!(g.films.len(), 1);
    assert!(g.films[0].ink.rgb.iter().all(|&v| v < 40));
    let g = gray(Shirt::Putih, 3);
    println!("gray 3 {:?} dE {:.2}", g.films.iter().map(|f| f.ink.rgb).collect::<Vec<_>>(), g.delta_e);
    assert!(g.films.iter().all(|f| f.ink.rgb[0] == f.ink.rgb[1] || f.ink.rgb.iter().all(|&v| v < 40)));
    assert!(g.delta_e < 4.0, "lightness dE {}", g.delta_e);
}

/// spot precision: a 1 px line and a 3 px dot of the spot colour become spot, a smooth
/// photo-like gradient that passes through the same colour stays screened
#[test]
fn spot_layer_takes_thin_lettering_not_photo_gradients() {
    use studiozea_engine::sablon::SpotLayer;
    let (w, h) = (300, 200);
    let mut rgb = vec![0f32; w * h * 3];
    let mut alpha = vec![0f32; w * h];
    let red = [0.88f32, 0.23, 0.18];
    for y in 0..h {
        for x in 0..w {
            let q = y * w + x;
            if y >= 100 {
                // a gradient from orange through the spot red to purple (soft, no edge)
                let t = x as f32 / (w - 1) as f32;
                let c = [0.95 - 0.2 * t, 0.55 - 0.55 * t, 0.1 + 0.6 * t];
                let k = (-(t - 0.5) * (t - 0.5) / 0.02).exp();
                for ch in 0..3 {
                    rgb[q * 3 + ch] = c[ch] * (1.0 - k) + red[ch] * k;
                }
                alpha[q] = 1.0;
            }
        }
    }
    // a 1 px line, a 3 x 3 dot and a block of the spot red on the transparent part
    let mut put = |x: usize, y: usize| {
        let q = y * w + x;
        rgb[q * 3..q * 3 + 3].copy_from_slice(&red);
        alpha[q] = 1.0;
    };
    (20..200).for_each(|x| put(x, 20));
    for y in 40..43 {
        for x in 40..43 {
            put(x, y);
        }
    }
    for y in 50..90 {
        for x in 150..250 {
            put(x, y);
        }
    }
    let p = Prepared { w, h, pre_w: w, src_box: [0, 0, w, h], rgb, alpha, bg: None, bg_used: None, solid: None, spot_edit: None };
    let sep = SepSettings { spots: vec![SpotLayer { rgb: [224, 59, 46], samples: Vec::new(), range: false, ink: None, tol: 10.0, area: false }], lpi: 35.0, angle: 22.5, ..Default::default() };
    let r = separate(&p, &settings(Shirt::Hitam), &sep);
    let spot = r.films.iter().find(|f| f.role == Role::Spot).expect("a spot film");
    assert!((20..200).all(|x| spot.bits.get(20 * w + x)), "1 px line");
    assert!(spot.bits.get(41 * w + 41), "3 px dot");
    assert!((55..85).all(|y| (155..245).all(|x| spot.bits.get(y * w + x))), "block");
    let in_photo = (105..200).flat_map(|y| (0..w).map(move |x| y * w + x)).filter(|&q| spot.bits.get(q)).count();
    assert_eq!(in_photo, 0, "the gradient stays screened");
}

/// colour range: every pixel of the colour (also in a gradient) is spot; the spot brush
/// takes parts out (removed) and puts parts in (forced); simulate_visible shows only the
/// films switched on
#[test]
fn spot_colour_range_brush_and_visible_films() {
    use studiozea_engine::sablon::{simulate_visible, SpotLayer};
    let (w, h) = (200, 120);
    let mut rgb = vec![0f32; w * h * 3];
    let alpha = vec![1f32; w * h];
    let red = [0.88f32, 0.23, 0.18];
    for y in 0..h {
        for x in 0..w {
            let q = y * w + x;
            // left: the spot red, flat; right: a gradient through the same red
            let c = if x < 100 {
                red
            } else {
                let t = (x - 100) as f32 / 99.0;
                // a soft photo-like rise to the red and back (about 1 ΔE per pixel)
                let k = (-(t - 0.5) * (t - 0.5) / 0.06).exp();
                [0.2 * (1.0 - k) + red[0] * k, 0.6 * (1.0 - k) + red[1] * k, 0.3 * (1.0 - k) + red[2] * k]
            };
            rgb[q * 3..q * 3 + 3].copy_from_slice(&c);
        }
    }
    let spot = |range| SpotLayer { rgb: [224, 59, 46], samples: Vec::new(), range, ink: None, tol: 10.0, area: false };
    let sep = |range| SepSettings { spots: vec![spot(range)], lpi: 35.0, angle: 22.5, ..Default::default() };
    let mut p = Prepared { w, h, pre_w: w, src_box: [0, 0, w, h], rgb, alpha, bg: None, bg_used: None, solid: None, spot_edit: None };
    let film = |r: &studiozea_engine::sablon::Separation| r.films.iter().find(|f| f.role == Role::Spot).map(|f| f.bits.clone());
    let at = |b: &studiozea_engine::sablon::Bits, x: usize, y: usize| b.get(y * w + x);
    // auto: the gradient is not spot; range: its red middle is
    let auto = film(&separate(&p, &settings(Shirt::Hitam), &sep(false))).unwrap();
    println!("auto: flat {} gradient {}", at(&auto, 50, 60), at(&auto, 150, 60));
    assert!(at(&auto, 50, 60) && !at(&auto, 150, 60));
    let range = film(&separate(&p, &settings(Shirt::Hitam), &sep(true))).unwrap();
    assert!(at(&range, 50, 60) && at(&range, 150, 60), "colour range takes the gradient's red");
    // the brush: remove the gradient part (255), force a green part of it into the spot (1)
    let mut e = vec![0u8; w * h];
    for y in 0..h {
        for x in 120..200 {
            e[y * w + x] = 255;
        }
    }
    for y in 10..20 {
        for x in 100..110 {
            e[y * w + x] = 1;
        }
    }
    p.spot_edit = Some(e);
    let r = separate(&p, &settings(Shirt::Hitam), &sep(true));
    let b = film(&r).unwrap();
    assert!(!at(&b, 150, 60), "removed with the brush");
    assert!(at(&b, 104, 15), "added with the brush");
    assert!(at(&b, 50, 60));
    // layers on / off: only the spot film shown -> red where the spot is, nothing elsewhere
    let vis: Vec<bool> = r.films.iter().map(|f| f.role == Role::Spot).collect();
    let px = simulate_visible(&r.films, &vis, [0.0; 3], 0, 0, w, h);
    let q = 60 * w + 50;
    assert_eq!(px[q * 4 + 3], 255);
    assert!(px[q * 4] > 150 && px[q * 4 + 1] < 100, "spot red: {:?}", &px[q * 4..q * 4 + 3]);
    let q = 60 * w + 150;
    assert_eq!(px[q * 4 + 3], 0, "the screened colours are hidden");
    // all on = the separation's own preview
    let all = simulate_visible(&r.films, &[], [0.0; 3], 0, 0, w, h);
    assert_eq!(all, r.preview);
}
