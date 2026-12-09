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
    assert!(s.export_png(0.0).unwrap_err().contains("not finished"));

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
