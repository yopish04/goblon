//! The browser session against the desktop pipeline: the same print, the same films.

use std::io::Read as _;
use std::sync::Arc;

use studiozea_engine::band::{pixel_checks_for, Packed, Plan};
use studiozea_engine::{io, Job};
use studiozea_web::Session;

fn data(name: &str) -> Vec<u8> {
    std::fs::read(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../engine/tests/data").join(name)).unwrap()
}

/// header of a viewer image: (w, h, gen, rows complete)
fn head(v: &[u8]) -> (u32, u32, u32, u32) {
    let u = |i: usize| u32::from_le_bytes(v[i * 4..i * 4 + 4].try_into().unwrap());
    (u(0), u(1), u(2), u(3))
}

/// render everything: the events seen
fn render_all(s: &mut Session) -> Vec<serde_json::Value> {
    let mut events = Vec::new();
    while s.rendering() {
        let e = s.render_step();
        assert!(!e.is_empty(), "rendering but no step");
        events.extend(serde_json::from_str::<Vec<serde_json::Value>>(&e).unwrap());
    }
    assert_eq!(s.render_step(), "", "nothing left after the last band");
    events
}

/// the desktop app's export of `job`: 4 Mpx bands into the packed print, then the PNG
fn desktop_png(image: &[u8], job: &Job, margin_mm: f64) -> Vec<u8> {
    let img = io::decode_rgba8(image).unwrap();
    let prep = Arc::new(studiozea_engine::prepare_source_text(&img.to_loaded(), job, None));
    let (w, h) = studiozea_engine::print_size(&prep, job);
    let plan = Plan::from_arc(prep, w, h, job.settings.clone());
    let rows = plan.band_rows(4 << 20);
    let mut packed = Packed::for_settings(w, h, &job.settings);
    let mut checks = io::Checks { semi: 0, impure: 0, tiny: 0, hidden: 0 };
    for y0 in (0..h).step_by(rows) {
        let o = plan.render(0, y0, w, (y0 + rows).min(h));
        let c = pixel_checks_for(&o, plan.settings.pure_colours());
        checks.semi += c.semi;
        checks.impure += c.impure;
        checks.hidden += c.hidden;
        packed.put_rows(y0, &o);
    }
    checks.tiny = packed.tiny_islands(job.settings.dpi);
    io::png_packed_margin(&packed, &checks, job.settings.dpi, io::margin_px(margin_mm, job.settings.dpi)).unwrap()
}

fn job(width_cm: f64, dpi: f64) -> Job {
    let mut j = Job { width_cm: Some(width_cm), ..Job::default() };
    j.settings.dpi = dpi;
    j
}

/// RGBA pixels of a PNG
fn decode(png: &[u8]) -> (usize, usize, Vec<u8>) {
    let img = io::decode_rgba8(png).unwrap();
    (img.w, img.h, img.px)
}

#[test]
fn dtf_print_matches_the_desktop() {
    let image = data("muted_photo_colours.png");
    let mut s = Session::new();
    s.set_lang("en");
    let info: serde_json::Value = serde_json::from_str(&s.open_image(&image, "foto.png").unwrap()).unwrap();
    assert_eq!(info["name"], "foto.png");
    assert!(info["w"].as_u64().unwrap() > 0);
    let (ow, oh, _, rows) = head(&s.overview("orig").unwrap());
    assert!(ow > 0 && oh > 0 && rows == oh);

    let j = job(24.0, 300.0);
    let p: serde_json::Value = serde_json::from_str(&s.process(&serde_json::to_string(&j).unwrap()).unwrap()).unwrap();
    let (w, h) = (p["w"].as_u64().unwrap() as usize, p["h"].as_u64().unwrap() as usize);
    assert!((p["width_cm"].as_f64().unwrap() - 24.0).abs() < 0.05);
    assert!(s.rendering());
    // the result is not complete yet: a placeholder tile, and no export
    let (_, _, gen, rows) = head(&s.tile("result", 0, 0, 0).unwrap());
    assert_eq!((gen, rows), (p["gen"].as_u64().unwrap() as u32, 0));
    // (the message language is global and other tests switch it)
    let e = s.export_png(0.0).unwrap_err();
    assert!(e.contains("not finished") || e.contains("belum selesai"), "{e}");

    let events = render_all(&mut s);
    assert!(events.len() >= 3, "several bands: {}", events.len());
    let last = events.last().unwrap();
    assert_eq!(last["event"], "render-done");
    assert_eq!(last["payload"]["checks"]["semi"], 0);
    let progress: Vec<u64> = events.iter().filter(|e| e["event"] == "render-progress").map(|e| e["payload"]["rows"].as_u64().unwrap()).collect();
    assert!(progress.windows(2).all(|r| r[0] < r[1]) && *progress.last().unwrap() == h as u64, "{progress:?}");

    // the same bytes as the desktop app's export (other band size, same print)
    for margin in [0.0, 5.0] {
        let web = s.export_png(margin).unwrap();
        assert!(web == desktop_png(&image, &j, margin), "margin {margin}: the web print differs from the desktop's");
        let meta: serde_json::Value = serde_json::from_str(&s.export_info(margin).unwrap()).unwrap();
        let (pw, ph, px) = decode(&web);
        assert_eq!((meta["w"].as_u64().unwrap() as usize, meta["h"].as_u64().unwrap() as usize), (pw, ph));
        let pad = io::margin_px(margin, 300.0);
        assert_eq!((pw, ph), (w + 2 * pad, h + 2 * pad));
        assert!(px.chunks_exact(4).all(|p| p[3] == 0 || p[3] == 255), "no semi-transparent pixel");
    }

    // viewer images of the finished print
    let (tw, th, _, rows) = head(&s.tile("result", 0, 0, 0).unwrap());
    assert_eq!((tw as usize, th as usize, rows), (w.min(512), h.min(512), th));
    let (_, _, _, rows) = head(&s.overview("result").unwrap());
    assert!(rows > 0, "overview complete");
    for kind in ["source", "orig"] {
        let t = s.tile(kind, 1, 0, 0).unwrap();
        let (tw, th, _, _) = head(&t);
        assert_eq!(t.len(), 16 + tw as usize * th as usize * 4, "{kind}");
    }
    // outside the print: an empty image
    assert_eq!(s.tile("result", 0, 99, 99).unwrap(), vec![0u8; 16]);
}

#[test]
fn a_newer_request_replaces_the_render() {
    let image = data("text_sample.jpg");
    let mut s = Session::new();
    s.open_image(&image, "teks.jpg").unwrap();
    let a: serde_json::Value = serde_json::from_str(&s.process(&serde_json::to_string(&job(20.0, 200.0)).unwrap()).unwrap()).unwrap();
    s.render_step();
    let b: serde_json::Value = serde_json::from_str(&s.process(&serde_json::to_string(&job(10.0, 200.0)).unwrap()).unwrap()).unwrap();
    assert!(b["gen"].as_u64() > a["gen"].as_u64());
    let events = render_all(&mut s);
    assert!(events.iter().all(|e| e["payload"]["gen"] == b["gen"]), "only the new job reports");
    // bad settings are refused with the reason
    let mut bad = job(20.0, 50.0);
    bad.settings.lpi = 40.0;
    assert!(s.process(&serde_json::to_string(&bad).unwrap()).unwrap_err().contains("DPI"));
    // a damaged file: refused, the open image stays
    assert!(s.open_image(b"bukan gambar", "rusak.png").is_err());
    assert_eq!(s.source_name(), "teks.jpg");
}

#[test]
fn sablon_films_in_every_format() {
    let image = data("muted_photo_colours.png");
    let mut s = Session::new();
    s.set_lang("id");
    s.open_image(&image, "foto.png").unwrap();
    let r: serde_json::Value = serde_json::from_str(&s.sep_process(&serde_json::to_string(&job(20.0, 150.0)).unwrap(), "{}").unwrap()).unwrap();
    let n = r["films"].as_array().unwrap().len();
    assert!(n >= 2, "films: {n}");
    assert!(!s.rendering(), "no DTF render in sablon mode");
    for kind in ["sep", "source", "film0", "sepv:01"] {
        let (w, h, _, rows) = head(&s.sep_overview(kind).unwrap());
        assert!(w > 0 && h > 0 && rows == h, "{kind}");
        let t = s.sep_tile(kind, 0, 0, 0).unwrap();
        let (tw, th, _, _) = head(&t);
        assert_eq!(t.len(), 16 + tw as usize * th as usize * 4, "{kind}");
    }
    let names: Vec<String> = (0..n).map(|i| format!("tinta {}", i + 1)).collect();
    let names = serde_json::to_string(&names).unwrap();
    // the files of one export: [u32 count]{u32 name, name, u32 len, data}
    let files = |v: Vec<u8>| -> Vec<(String, Vec<u8>)> {
        let u = |b: &[u8], i: usize| u32::from_le_bytes(b[i..i + 4].try_into().unwrap()) as usize;
        let mut out = Vec::new();
        let mut i = 4;
        for _ in 0..u(&v, 0) {
            let nl = u(&v, i);
            let name = String::from_utf8(v[i + 4..i + 4 + nl].to_vec()).unwrap();
            i += 4 + nl;
            let dl = u(&v, i);
            out.push((name, v[i + 4..i + 4 + dl].to_vec()));
            i += 4 + dl;
        }
        assert_eq!(i, v.len());
        out
    };
    let out = |format: &str| serde_json::json!({ "format": format, "notes": { "design": "foto.png", "date": "09-12-2026 10:00", "tz_min": 420 } }).to_string();
    for format in ["png", "zip"] {
        let f = files(s.sep_export("foto_sablon.png", &names, 12.0, &out(format)).unwrap());
        assert_eq!(f.len(), 1);
        assert_eq!(f[0].0, "foto_sablon.zip");
        let mut z = zip::ZipArchive::new(std::io::Cursor::new(&f[0].1)).unwrap();
        assert_eq!(z.len(), n + 3, "print + films + info PDF + info text");
        let entries: Vec<String> = z.file_names().map(String::from).collect();
        assert!(entries.contains(&"foto_sablon_01_tinta-1.png".to_string()) && entries.contains(&"foto_sablon_info.pdf".to_string()), "{entries:?}");
        assert!(z.by_index(0).unwrap().last_modified().unwrap().year() >= 2026);
        let mut txt = String::new();
        z.by_name("foto_sablon_info.txt").unwrap().read_to_string(&mut txt).unwrap();
        // (the message language is global and other tests switch it)
        assert!((txt.starts_with("Lembar info film sablon") || txt.starts_with("Screen print film sheet")) && txt.contains("tinta 1"), "{txt}");
        let mut film = Vec::new();
        z.by_name("foto_sablon_01_tinta-1.png").unwrap().read_to_end(&mut film).unwrap();
        let (_, _, px) = decode(&film);
        assert!(px.chunks_exact(4).all(|p| p[3] == 0 || p[3] == 255), "film without semi-transparency");
    }
    let f = files(s.sep_export("foto_sablon", &names, 12.0, &out("pdf")).unwrap());
    assert_eq!(f.len(), 1);
    assert!(f[0].0 == "foto_sablon.pdf" && f[0].1.starts_with(b"%PDF") && f[0].1.ends_with(b"%%EOF\n"));
    let f = files(s.sep_export("foto_sablon.psd", &names, 12.0, &out("psd")).unwrap());
    assert_eq!(f.iter().map(|(n, _)| n.as_str()).collect::<Vec<_>>(), ["foto_sablon.psd", "foto_sablon_info.pdf"]);
    assert!(f[0].1.starts_with(b"8BPS") && f[1].1.starts_with(b"%PDF"));
    // marks too big for the border: refused with the border needed
    let big = serde_json::json!({ "marks": { "size_mm": 20.0 } }).to_string();
    assert!(s.sep_export("x", &names, 12.0, &big).unwrap_err().contains("22"));
}

#[test]
fn tools_swatches_textures_test_sheet() {
    let mut s = Session::new();
    let sw: Vec<serde_json::Value> = serde_json::from_str(&s.pattern_swatches(None).unwrap()).unwrap();
    assert_eq!(sw.len(), studiozea_engine::Shape::ALL.len());
    assert!(sw.iter().all(|x| x["thumb"].as_str().unwrap().starts_with("data:image/png;base64,")));
    assert_eq!(s.pattern_swatches(None).unwrap(), s.pattern_swatches(None).unwrap(), "cached");
    let tex: Vec<serde_json::Value> = serde_json::from_str(&s.textures()).unwrap();
    assert_eq!(tex.len(), studiozea_engine::library::names().len());
    assert!(tex.iter().all(|t| t["path"].as_str().unwrap().starts_with("lib:") && t["w"].as_u64().unwrap() > 0));
    let one: serde_json::Value = serde_json::from_str(&s.texture_file(tex[0]["path"].as_str().unwrap()).unwrap()).unwrap();
    assert_eq!(one["w"], tex[0]["w"]);
    assert!(s.texture_file("/home/x/tekstur.png").is_err(), "own files: desktop only");
    let png = s.test_sheet("hitam", 150.0).unwrap();
    let (w, h, px) = decode(&png);
    assert!((w as f64 / 150.0 * 25.4 - 220.0).abs() < 1.0 && (h as f64 / 150.0 * 25.4 - 300.0).abs() < 1.0, "{w}x{h}");
    assert!(px.chunks_exact(4).all(|p| p[3] == 0 || p[3] == 255));
    let (d, a): (usize, u32) = serde_json::from_str(&s.min_dot_info(300.0)).unwrap();
    assert!(d > 0 && a > 0);
}

// ---------------------------------------------------------------- vintage + plain

/// `job` with a vintage grain layer (holes, `k` of the area worn)
fn vintage(mut j: Job, g: studiozea_engine::noise::Grain, k: f32) -> Job {
    let mut l = studiozea_engine::distress::Layer::grain(g);
    l.mode = Some(studiozea_engine::distress::Mode::Lubang);
    l.threshold = Some(k);
    l.amount = Some(k);
    j.settings.distress = vec![l];
    j
}

/// the files of one film export: [u32 count]{u32 name, name, u32 len, data}
fn bundle(v: &[u8]) -> Vec<(String, Vec<u8>)> {
    let u = |i: usize| u32::from_le_bytes(v[i..i + 4].try_into().unwrap()) as usize;
    let mut out = Vec::new();
    let mut i = 4;
    for _ in 0..u(0) {
        let nl = u(i);
        let name = String::from_utf8(v[i + 4..i + 4 + nl].to_vec()).unwrap();
        i += 4 + nl;
        let dl = u(i);
        out.push((name, v[i + 4..i + 4 + dl].to_vec()));
        i += 4 + dl;
    }
    assert_eq!(i, v.len());
    out
}

/// the entries of a ZIP (name, bytes)
fn unzip(z: &[u8]) -> Vec<(String, Vec<u8>)> {
    let mut z = zip::ZipArchive::new(std::io::Cursor::new(z)).unwrap();
    (0..z.len())
        .map(|i| {
            let mut f = z.by_index(i).unwrap();
            let mut v = Vec::new();
            f.read_to_end(&mut v).unwrap();
            (f.name().to_string(), v)
        })
        .collect()
}

/// pixels with ink (opaque)
fn inked(png: &[u8]) -> usize {
    let (_, _, px) = decode(png);
    assert!(px.chunks_exact(4).all(|p| p[3] == 0 || p[3] == 255), "no semi-transparent pixel");
    px.chunks_exact(4).filter(|p| p[3] == 255).count()
}

#[test]
fn one_export_gives_the_vintage_and_the_plain_print() {
    use studiozea_engine::noise::Grain;
    let image = data("muted_photo_colours.png");
    let mut s = Session::new();
    s.set_lang("en");
    s.open_image(&image, "foto.png").unwrap();
    let plain_job = job(16.0, 200.0);
    // no texture: nothing to make plain
    s.process(&serde_json::to_string(&plain_job).unwrap()).unwrap();
    render_all(&mut s);
    assert!(!s.has_texture());
    let e = s.export_plain_png(0.0).unwrap_err();
    assert!(e.contains("No texture") || e.contains("Tidak ada tekstur"), "{e}");

    let vj = vintage(plain_job.clone(), Grain::Sedang, 0.25);
    s.process(&serde_json::to_string(&vj).unwrap()).unwrap();
    render_all(&mut s);
    assert!(s.has_texture());
    assert!(s.export_plain_info(0.0).is_err(), "no plain print made yet");
    assert_eq!(s.overview("plain").unwrap().len(), 16, "no plain print for a mockup yet");
    for margin in [0.0, 3.0] {
        let worn = s.export_png(margin).unwrap();
        let plain = s.export_plain_png(margin).unwrap();
        // the vintage print = the desktop's; the plain one = the desktop's without the texture
        assert!(worn == desktop_png(&image, &vj, margin), "margin {margin}: vintage differs from the desktop");
        assert!(plain == desktop_png(&image, &plain_job, margin), "margin {margin}: plain differs from a job without texture");
        let (a, b) = (inked(&worn), inked(&plain));
        assert!(a < b, "the grain wears the print: {a} vs {b}");
        assert!((b - a) as f64 / b as f64 > 0.05, "worn share {}", (b - a) as f64 / b as f64);
        let meta: serde_json::Value = serde_json::from_str(&s.export_plain_info(margin).unwrap()).unwrap();
        let (pw, ph, _) = decode(&plain);
        assert_eq!((meta["w"].as_u64().unwrap() as usize, meta["h"].as_u64().unwrap() as usize), (pw, ph));
        assert_eq!(meta["checks"]["semi"], 0);
        assert_eq!(meta["checks"]["impure"], 0);
    }
    // the vintage render itself is untouched by the plain export
    assert!(s.export_png(0.0).unwrap() == desktop_png(&image, &vj, 0.0));
    // the plain print for its mockup = the result overview of the job without texture
    let mut q = Session::new();
    q.open_image(&image, "foto.png").unwrap();
    q.process(&serde_json::to_string(&plain_job).unwrap()).unwrap();
    render_all(&mut q);
    let (pv, qv, wv) = (s.overview("plain").unwrap(), q.overview("result").unwrap(), s.overview("result").unwrap());
    assert_eq!((head(&pv).0, head(&pv).1, head(&pv).3), (head(&qv).0, head(&qv).1, head(&qv).3));
    assert!(head(&pv).3 > 0, "complete");
    assert!(pv[16..] == qv[16..], "the plain mockup print differs");
    assert!(wv[16..] != pv[16..], "the vintage one shows the grain");
}

#[test]
fn sablon_vintage_and_plain_films() {
    use studiozea_engine::noise::Grain;
    let image = data("muted_photo_colours.png");
    let plain_job = job(14.0, 150.0);
    let vj = vintage(plain_job.clone(), Grain::Kasar, 0.3);
    let out = serde_json::json!({ "format": "zip", "notes": { "design": "foto.png", "date": "19-12-2026 10:00", "tz_min": 420 } }).to_string();

    // the plain separation on its own
    let mut p = Session::new();
    p.set_lang("id");
    p.open_image(&image, "foto.png").unwrap();
    let rp: serde_json::Value = serde_json::from_str(&p.sep_process(&serde_json::to_string(&plain_job).unwrap(), "{}").unwrap()).unwrap();
    let n = rp["films"].as_array().unwrap().len();
    let names: Vec<String> = (0..n).map(|i| format!("tinta {}", i + 1)).collect();
    let names = serde_json::to_string(&names).unwrap();
    assert!(!p.sep_has_texture());
    assert!(p.sep_export_plain("x", &names, 12.0, &out).is_err(), "no texture: nothing plain to add");
    let alone = unzip(&bundle(&p.sep_export("foto_biasa", &names, 12.0, &out).unwrap())[0].1);

    // the vintage separation and its plain films from one export
    let mut s = Session::new();
    s.set_lang("id");
    s.open_image(&image, "foto.png").unwrap();
    let rv: serde_json::Value = serde_json::from_str(&s.sep_process(&serde_json::to_string(&vj).unwrap(), "{}").unwrap()).unwrap();
    assert_eq!(rv["films"].as_array().unwrap().len(), n, "the same films");
    assert!(s.sep_has_texture());
    let worn = unzip(&bundle(&s.sep_export("foto_vintage", &names, 12.0, &out).unwrap())[0].1);
    assert_eq!(s.sep_overview("plain").unwrap().len(), 16, "no plain films for a mockup yet");
    let plain_files = bundle(&s.sep_export_plain("foto_biasa", &names, 12.0, &out).unwrap());
    // their simulated print for the mockup = that of the separation without texture
    let (pv, av) = (s.sep_overview("plain").unwrap(), p.sep_overview("sep").unwrap());
    assert_eq!((head(&pv).0, head(&pv).1), (head(&av).0, head(&av).1));
    assert!(pv[16..] == av[16..], "the plain mockup print differs");
    assert!(s.sep_overview("sep").unwrap()[16..] != pv[16..], "the vintage one shows the grain");
    assert_eq!(plain_files[0].0, "foto_biasa.zip");
    let plain = unzip(&plain_files[0].1);
    assert_eq!(plain.len(), n + 3, "print + films + info PDF + info text");
    // the plain films and print = the separation without the texture, byte for byte
    for (name, bytes) in plain.iter().filter(|(n, _)| n.ends_with(".png")) {
        let same = alone.iter().find(|(m, _)| m == name).unwrap_or_else(|| panic!("{name} missing"));
        assert!(bytes == &same.1, "{name}: plain differs from a separation without texture");
    }
    // each vintage film is the plain one worn: fewer dots, never a new one
    for i in 1..=n {
        let film = |files: &[(String, Vec<u8>)], tag: &str| {
            let want = format!("foto_{tag}_{i:02}_tinta-{i}.png");
            decode(&files.iter().find(|(m, _)| *m == want).unwrap_or_else(|| panic!("{want}")).1)
        };
        let ((w1, h1, a), (w2, h2, b)) = (film(&worn, "vintage"), film(&plain, "biasa"));
        assert_eq!((w1, h1), (w2, h2));
        let black = |px: &[u8]| px.chunks_exact(4).filter(|p| p[3] == 255 && p[0] == 0).count();
        assert!(black(&a) <= black(&b), "film {i}: vintage {} > plain {}", black(&a), black(&b));
        assert!(px_subset(&a, &b), "film {i}: a dot the plain film does not have");
    }
}

/// every black film pixel of `a` is black in `b` too (the marks and labels the same)
fn px_subset(a: &[u8], b: &[u8]) -> bool {
    a.chunks_exact(4).zip(b.chunks_exact(4)).all(|(p, q)| !(p[3] == 255 && p[0] == 0) || (q[3] == 255 && q[0] == 0))
}

#[test]
fn grain_swatches_show_the_size_and_strength() {
    let s = Session::new();
    let at = |k: f64| -> Vec<(String, f64)> {
        let v: Vec<serde_json::Value> = serde_json::from_str(&s.grain_swatches(Some(k)).unwrap()).unwrap();
        v.iter()
            .map(|x| {
                let url = x["thumb"].as_str().unwrap();
                let png = base64::Engine::decode(&base64::engine::general_purpose::STANDARD, url.strip_prefix("data:image/png;base64,").unwrap()).unwrap();
                let (w, h, px) = decode(&png);
                assert_eq!((w, h), (120, 120));
                assert!(px.chunks_exact(4).all(|p| p[3] == 0 || p == [255, 255, 255, 255]), "white ink or nothing");
                (x["grain"].as_str().unwrap().to_string(), px.chunks_exact(4).filter(|p| p[3] == 0).count() as f64 / (w * h) as f64)
            })
            .collect()
    };
    let (low, high) = (at(0.15), at(0.4));
    assert_eq!(low.iter().map(|(g, _)| g.as_str()).collect::<Vec<_>>(), ["halus", "sedang", "kasar"]);
    for ((g, a), (_, b)) in low.iter().zip(&high) {
        assert!(*a > 0.03 && *a < 0.4 && a < b, "{g}: {a} -> {b}");
    }
}
