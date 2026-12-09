# StudioZea Web (versi ringan)

Tampilan yang sama dengan aplikasi desktop, mesin yang sama (Rust) sebagai WebAssembly
di dalam Web Worker. Gambar diproses di browser pengguna, tidak diunggah ke server.

- **DTF**: buka gambar, hapus latar, crop, ukuran, halftone, tekstur, export PNG.
- **Sablon**: separasi warna, simulasi cetak, film ZIP / PDF / PSD (+ lembar info).

Tidak ada di versi web (pakai aplikasi desktop): AI upscale, deteksi teks otomatis
("Lindungi teks" memakai Kuas teks saja), export banyak, gang sheet, proyek (.szproj),
tekstur sendiri.

Batas ukuran (memori tab browser): gambar sumber 36 Mpx, cetak DTF 200 Mpx, separasi
sablon 40 Mpx. Di atas itu muncul pesan untuk mengecilkan ukuran atau memakai aplikasi
desktop. Bila memori browser tetap habis di bawah batas itu (HP, tab lain yang berat),
mesin dimulai ulang sendiri dengan gambar yang sama dan muncul pesan untuk mengecilkan
lebar atau DPI.

## Multi-inti

Mesin memakai semua inti CPU (rayon di beberapa Web Worker dengan memori bersama) bila
halaman dikirim **cross-origin isolated**, yaitu dengan dua header ini di setiap file:

```
Cross-Origin-Opener-Policy: same-origin
Cross-Origin-Embedder-Policy: require-corp
```

Tanpa header itu (atau di browser yang tidak mendukung) mesin otomatis berjalan di satu
inti: hasil sama, hanya lebih lambat. Ukuran di server uji (4 inti, Chromium, desain foto
2400×3214 px):

| Langkah | 1 inti | 4 inti |
| --- | --- | --- |
| DTF 30 cm @ 300 DPI (buka + render) | 4,8 s | 2,9 s |
| DTF ganti ke A4 | 2,4 s | 1,5 s |
| Sablon A4, 7 film, nada Presisi | 81,8 s | 32,6 s |
| Export PNG / ZIP / PDF / PSD | < 1 s | < 1 s |

Desain dengan warna rata (logo, tulisan) jauh lebih cepat dipisah daripada foto: waktu
separasi terutama tergantung jumlah warna berbeda di desain.

## Build

```
web/build.sh
```

Hasilnya di `web/dist` (file statis). Yang dibutuhkan:

- `rustup target add wasm32-unknown-unknown`
- toolchain nightly yang ditulis di `build.sh` (`SZ_NIGHTLY`), dengan `rust-src` dan
  target wasm32: versi multi-inti membangun ulang std dengan atomics
  (`rustup toolchain install nightly-2026-12-09 --profile minimal --component rust-src --target wasm32-unknown-unknown`)
- `wasm-bindgen-cli` dengan versi yang sama dengan crate `wasm-bindgen` di `Cargo.lock`
  (`cargo install wasm-bindgen-cli --version 0.2.129`)
- Node dan `npm ci` di `app/`

`build.sh` membuat dua mesin: `web/pkg` (satu inti, semua browser) dan `web/pkg-mt`
(multi-inti). Worker memilih sendiri saat halaman dibuka.

## Mencoba di komputer sendiri

```
cd app
npx vite preview --config vite.web.config.js    # http://localhost:4174 (setelah build.sh)
npx vite --config vite.web.config.js            # dev server http://localhost:5174
```

Keduanya sudah mengirim header isolasi di atas.

## Hosting

Unggah isi `web/dist` ke hosting file statis yang bisa menambah header, misalnya:

- **Vercel** (`vercel.json`):
  ```json
  { "headers": [{ "source": "/(.*)", "headers": [
    { "key": "Cross-Origin-Opener-Policy", "value": "same-origin" },
    { "key": "Cross-Origin-Embedder-Policy", "value": "require-corp" } ] }] }
  ```
- **Netlify / Cloudflare Pages** (file `_headers` di folder yang diunggah):
  ```
  /*
    Cross-Origin-Opener-Policy: same-origin
    Cross-Origin-Embedder-Policy: require-corp
  ```

File `.wasm` (±8 MB) harus dikirim dengan tipe `application/wasm`; kompresi gzip/brotli
dari hosting membuatnya jauh lebih kecil saat diunduh. GitHub Pages tidak bisa menambah
header, jadi di sana mesin hanya memakai satu inti.

## Isi folder

- `wasm/`: crate Rust `studiozea-web` (perintah mesin untuk browser, port dari
  `app/src-tauri/src/lib.rs`; pesan, lembar info dan nama file disamakan)
- `src/worker.js`: Web Worker yang menjalankan mesin, render per pita di sela pesan
- `src/rayon-helper.js`: Web Worker untuk tiap inti di mode multi-inti (dari
  wasm-bindgen-rayon, ditambah laporan bila satu inti berhenti)
- `src/bridge.js`: pengganti perintah Tauri (`invoke`, event, file, unduhan)
- `src/shims/`: pengganti modul `@tauri-apps/*` (alias di `app/vite.web.config.js`)
- `app/src/platform.js`: penanda `WEB` untuk bagian UI yang berbeda di versi web
