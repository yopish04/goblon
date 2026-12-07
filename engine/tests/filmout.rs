//! Film output: registration mark options, PDF and PSD files.
use studiozea_engine::filmout::{unpackbits, write_pdf, write_psd, InfoRow, InfoSheet, MarkShape, Marks, Preview, Sheet, SpotChannel};
use studiozea_engine::render::{Settings, Shirt};
use studiozea_engine::sablon::{separate, Film, SepSettings};
use studiozea_engine::Prepared;

fn design() -> Prepared {
    let (w, h) = (300, 200);
    let mut rgb = vec![0f32; w * h * 3];
    let mut alpha = vec![0f32; w * h];
    for y in 10..h - 10 {
        for x in 10..w - 10 {
            let q = y * w + x;
            alpha[q] = 1.0;
            let c = match x * 3 / w {
                0 => [0.85, 0.08, 0.08],
                1 => [0.98, 0.85, 0.1],
                _ => [1.0, 1.0, 1.0],
            };
            rgb[q * 3..q * 3 + 3].copy_from_slice(&c);
        }
    }
    Prepared { w, h, pre_w: w, src_box: [0, 0, w, h], rgb, alpha, bg: None, bg_used: None, solid: None, spot_edit: None }
}

fn films() -> Vec<Film> {
    let s = Settings { shirt: Shirt::Hitam, dpi: 300.0, ..Settings::default() };
    separate(&design(), &s, &SepSettings { colors: 3, ..Default::default() }).films
}

fn sheet_px(s: &Sheet) -> Vec<u8> {
    let mut v = vec![0u8; s.w * s.h];
    for (y, r) in v.chunks_mut(s.w).enumerate() {
        s.row(y, r);
    }
    v
}

fn out_dir() -> std::path::PathBuf {
    let d = std::env::var("SZ_FILM_OUT").map(std::path::PathBuf::from).unwrap_or_else(|_| std::env::temp_dir().join(format!("sz_filmout_{}", std::process::id())));
    std::fs::create_dir_all(&d).unwrap();
    d
}

#[test]
fn marks_go_only_where_chosen_with_the_chosen_thickness() {
    let f = &films()[0];
    let dpi: f64 = 300.0;
    let pad = (15.0 / 25.4 * dpi).round() as usize;
    let ink = |m: &Marks, x: usize, y: usize| {
        let s = Sheet::new(f, dpi, 15.0, m, "");
        let mut r = vec![0u8; s.w];
        s.row(y, &mut r);
        r[x] == 0
    };
    let (w, h) = (f.bits.w + 2 * pad, f.bits.h + 2 * pad);
    let (top, bottom, left, right) = ((w / 2, pad / 2), (w / 2, h - pad + pad / 2), (pad / 2, h / 2), (w - pad + pad / 2, h / 2));
    let all = Marks::default();
    for p in [top, bottom, left, right] {
        assert!(ink(&all, p.0, p.1), "default: all four sides");
    }
    let tb = Marks { left: false, right: false, ..Marks::default() };
    assert!(ink(&tb, top.0, top.1) && ink(&tb, bottom.0, bottom.1));
    assert!(!ink(&tb, left.0, left.1) && !ink(&tb, right.0, right.1), "top and bottom only");
    let lr = Marks { top: false, bottom: false, ..Marks::default() };
    assert!(!ink(&lr, top.0, top.1) && ink(&lr, left.0, left.1) && ink(&lr, right.0, right.1));
    // line thickness: the horizontal arm of the top mark, counted down its middle
    let arm = |line_mm: f64| {
        let m = Marks { line_mm, ..Marks::default() };
        let s = Sheet::new(f, dpi, 15.0, &m, "");
        let x = w / 2 + 52; // on the arm, outside the circle
        (0..pad).filter(|&y| {
            let mut r = vec![0u8; s.w];
            s.row(y, &mut r);
            r[x] == 0
        }).count()
    };
    assert_eq!(arm(0.25), 3, "0.25 mm at 300 DPI");
    assert_eq!(arm(0.5), 6, "0.5 mm at 300 DPI");
    // every shape inks its centre, its size is the chosen one
    for shape in [MarkShape::CrossCircle, MarkShape::Cross, MarkShape::Target, MarkShape::Square, MarkShape::Diamond] {
        let m = Marks { shape, size_mm: 8.0, ..Marks::default() };
        let s = Sheet::new(f, dpi, 15.0, &m, "");
        let mut r = vec![0u8; s.w];
        s.row(top.1, &mut r);
        let xs: Vec<usize> = (0..s.w).filter(|&x| r[x] == 0).collect();
        let span = xs.last().unwrap() - xs.first().unwrap() + 1;
        let want = (8.0 / 25.4 * dpi).round() as usize;
        assert!(span.abs_diff(want) <= 2, "{shape:?}: {span} px across, want {want}");
    }
    // corner marks: outside the design, never on it
    let c = Marks { top: false, bottom: false, left: false, right: false, corners: true, ..Marks::default() };
    let s = Sheet::new(f, dpi, 15.0, &c, "");
    let px = sheet_px(&s);
    let gap = (1.5 / 25.4 * dpi).round() as usize;
    assert_eq!(px[pad * w + pad - gap - 3], 0, "top left corner, horizontal line");
    assert_eq!(px[(pad - gap - 3) * w + pad], 0, "top left corner, vertical line");
    assert_eq!(px[(pad + f.bits.h) * w + pad + f.bits.w + gap + 3], 0, "bottom right corner");
    let none = Sheet::new(f, dpi, 15.0, &Marks { top: false, bottom: false, left: false, right: false, ..Marks::default() }, "");
    assert!(sheet_px(&none).iter().enumerate().all(|(q, &v)| {
        let (x, y) = (q % w, q / w);
        v == 255 || (x >= pad && y >= pad && x < pad + f.bits.w && y < pad + f.bits.h)
    }), "no marks: nothing outside the design");
    // the design itself is the film, unchanged
    for y in 0..f.bits.h {
        for x in 0..f.bits.w {
            assert_eq!(px[(y + pad) * w + x + pad] == 0, f.bits.get(y * f.bits.w + x));
        }
    }
    // too small a border for the marks: left out (the app asks for a bigger border)
    assert!(Marks::default().min_margin_mm() > 10.0);
    let small = Sheet::new(f, dpi, 5.0, &Marks::default(), "");
    assert!(sheet_px(&small).iter().enumerate().all(|(q, &v)| {
        let p5 = (5.0 / 25.4 * dpi).round() as usize;
        let (x, y) = (q % small.w, q / small.w);
        v == 255 || (x >= p5 && y >= p5 && x < p5 + f.bits.w && y < p5 + f.bits.h)
    }));
    assert!(Marks { size_mm: 2.0, ..Marks::default() }.validate().is_err());
    assert!(Marks { line_mm: 3.0, ..Marks::default() }.validate().is_err());
    assert!(Marks::default().validate().is_ok());
}

fn info() -> InfoSheet {
    InfoSheet {
        title: "Lembar info film sablon".into(),
        lines: vec!["desain.png · 05-12-2026".into()],
        meta: vec![("Ukuran desain".into(), "10,0 × 6,7 cm".into()), ("Film".into(), "55 LPI · 22,5°".into())],
        columns: vec![("#".into(), 24.0), ("Tinta".into(), 250.0), ("Hex".into(), 70.0), ("Cakupan".into(), 70.0), ("Sudut".into(), 90.0)],
        rows: (1..=3).map(|i| InfoRow { swatch: Some([200, 30 * i as u8, 20]), cells: vec![i.to_string(), format!("Tinta {i} (Merah) – nama yang sangat panjang sekali sampai terpotong di kolomnya"), "#C81E14".into(), "42 %".into(), "22,5°".into()] }).collect(),
        notes_title: "Catatan".into(),
        notes: vec!["Urutan cetak dari atas ke bawah.".into(), "Tanda register sama di setiap film: tumpuk di meja lampu, samakan tanda, lalu tempel.".into()],
        footer: "StudioZea".into(),
    }
}

fn find(b: &[u8], pat: &[u8], from: usize) -> Option<usize> {
    b[from..].windows(pat.len()).position(|w| w == pat).map(|p| p + from)
}

fn num(b: &[u8], at: usize) -> usize {
    let e = at + b[at..].iter().position(|c| !c.is_ascii_digit()).unwrap();
    std::str::from_utf8(&b[at..e]).unwrap().parse().unwrap()
}

/// objects of a PDF: every "n 0 obj" at the offset the xref gives; the number of pages
fn check_pdf(b: &[u8]) -> usize {
    assert!(b.starts_with(b"%PDF-1.4"));
    assert!(b.ends_with(b"%%EOF\n"));
    let sx = b.windows(10).rposition(|w| w == b"startxref\n").unwrap();
    let xref = num(b, sx + 10);
    assert!(b[xref..].starts_with(b"xref\n0 "));
    let n = num(b, xref + 7);
    let table = find(b, b"\n", xref + 7).unwrap() + 1 + 20;
    for i in 1..n {
        let off = num(b, table + (i - 1) * 20);
        assert!(b[off..].starts_with(format!("{i} 0 obj").as_bytes()), "object {i} at {off}");
    }
    let mut pages = 0;
    let mut at = 0;
    while let Some(p) = find(b, b"/Type /Page ", at) {
        pages += 1;
        at = p + 1;
    }
    pages
}

#[test]
fn pdf_has_the_info_page_and_one_real_size_page_per_film() {
    let fs = films();
    let dpi = 300.0;
    let m = Marks::default();
    let sheets: Vec<Sheet> = fs.iter().enumerate().map(|(i, f)| Sheet::new(f, dpi, 12.0, &m, &format!("{}/{} TEST #FFFFFF 55 LPI 22.5°", i + 1, fs.len()))).collect();
    let p = design();
    let rgba: Vec<u8> = (0..p.w * p.h).flat_map(|q| [(p.rgb[q * 3] * 255.0) as u8, (p.rgb[q * 3 + 1] * 255.0) as u8, (p.rgb[q * 3 + 2] * 255.0) as u8, (p.alpha[q] * 255.0) as u8]).collect();
    let path = out_dir().join("films.pdf");
    write_pdf(&path, &info(), Some(Preview { rgba: &rgba, w: p.w, h: p.h, bg: [20, 20, 20] }), &sheets, dpi).unwrap();
    let b = std::fs::read(&path).unwrap();
    assert_eq!(check_pdf(&b), 1 + fs.len());
    // the film page is the film's real size (points)
    let pw = sheets[0].w as f64 / dpi * 72.0;
    assert!(find(&b, format!("/MediaBox [0 0 {pw:.3} ").as_bytes(), 0).is_some());
    // each film page's image is the film itself: 1 bit per pixel (1 = white), rows
    // padded to a byte
    let mut at = 0;
    for s in &sheets {
        let d = find(&b, b"/BitsPerComponent 1 /Filter /FlateDecode", at).unwrap();
        at = find(&b, b">>\nstream\n", d).unwrap() + 10;
        let mut bits = Vec::new();
        std::io::Read::read_to_end(&mut flate2::read::ZlibDecoder::new(&b[at..]), &mut bits).unwrap();
        let rb = s.w.div_ceil(8);
        let want: Vec<u8> = sheet_px(s)
            .chunks(s.w)
            .flat_map(|r| {
                let mut o = vec![0u8; rb];
                for (x, &v) in r.iter().enumerate() {
                    if v != 0 {
                        o[x >> 3] |= 0x80 >> (x & 7);
                    }
                }
                o
            })
            .collect();
        assert_eq!(bits, want);
    }
    // the info page alone
    let path = out_dir().join("info.pdf");
    write_pdf(&path, &info(), None, &[], dpi).unwrap();
    assert_eq!(check_pdf(&std::fs::read(&path).unwrap()), 1);
}

fn be16(b: &[u8], o: usize) -> usize {
    u16::from_be_bytes([b[o], b[o + 1]]) as usize
}
fn be32(b: &[u8], o: usize) -> usize {
    u32::from_be_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]]) as usize
}

#[test]
fn psd_has_a_spot_channel_per_film_with_its_name_and_colour() {
    let fs = films();
    let dpi = 300.0;
    let m = Marks { shape: MarkShape::Target, corners: true, ..Marks::default() };
    let sheets: Vec<Sheet> = fs.iter().enumerate().map(|(i, f)| Sheet::new(f, dpi, 14.0, &m, &format!("{} FILM", i + 1))).collect();
    let spots: Vec<SpotChannel> = fs.iter().enumerate().map(|(i, f)| SpotChannel { name: format!("{} Tinta ü {}", i + 1, i), rgb: f.ink.rgb, solidity: 0.8 }).collect();
    let path = out_dir().join("films.psd");
    write_psd(&path, &sheets, &spots, [20, 20, 20], dpi).unwrap();
    let b = std::fs::read(&path).unwrap();
    assert_eq!(&b[..4], b"8BPS");
    let nch = be16(&b, 12);
    let (h, w) = (be32(&b, 14), be32(&b, 18));
    assert_eq!((nch, w, h), (3 + fs.len(), sheets[0].w, sheets[0].h));
    assert_eq!((be16(&b, 22), be16(&b, 24)), (8, 3));
    let mut o = 26 + 4 + be32(&b, 26);
    let rlen = be32(&b, o);
    let res = &b[o + 4..o + 4 + rlen];
    o += 4 + rlen;
    // resources: 1006 names, 1053 channel ids, 1077 display info (spot, the ink colour)
    let mut r = 0;
    let (mut names, mut ids, mut disp) = (None, None, None);
    while r < res.len() {
        assert_eq!(&res[r..r + 4], b"8BIM");
        let id = be16(res, r + 4);
        let size = be32(res, r + 8);
        let data = &res[r + 12..r + 12 + size];
        match id {
            1006 => names = Some(data.to_vec()),
            1053 => ids = Some(data.to_vec()),
            1077 => disp = Some(data.to_vec()),
            _ => {}
        }
        r += 12 + size + size % 2;
    }
    let names = names.unwrap();
    assert_eq!(names[0] as usize, "1 Tinta ü 0".chars().count());
    // one id per spot channel, none 0 (an id of 0 would make the first a transparency mask)
    let ids: Vec<usize> = ids.unwrap().chunks(4).map(|c| be32(c, 0)).collect();
    assert_eq!(ids.len(), fs.len());
    assert!(ids.iter().all(|&v| v > 0));
    assert!((1..ids.len()).all(|i| !ids[..i].contains(&ids[i])), "unique");
    let disp = disp.unwrap();
    assert_eq!(be32(&disp, 0), 1);
    for (i, f) in fs.iter().enumerate() {
        let d = &disp[4 + i * 13..4 + (i + 1) * 13];
        assert_eq!(be16(d, 0), 0, "RGB");
        assert_eq!([be16(d, 2), be16(d, 4), be16(d, 6)], f.ink.rgb.map(|c| c as usize * 257));
        assert_eq!((be16(d, 10), d[12]), (80, 2), "solidity, spot");
    }
    assert_eq!(be32(&b, o), 0, "no layers");
    o += 4;
    assert_eq!(be16(&b, o), 1, "RLE");
    o += 2;
    let counts: Vec<usize> = (0..nch * h).map(|i| be16(&b, o + i * 2)).collect();
    o += nch * h * 2;
    for c in 0..nch {
        for y in 0..h {
            let n = counts[c * h + y];
            let row = unpackbits(&b[o..o + n]);
            o += n;
            assert_eq!(row.len(), w);
            if c < 3 {
                assert!(row.iter().all(|&v| v == 20), "composite = the shirt colour");
            } else {
                let mut want = vec![0u8; w];
                sheets[c - 3].row(y, &mut want);
                assert_eq!(row, want, "channel {c} row {y}");
            }
        }
    }
    assert_eq!(o, b.len());
}
