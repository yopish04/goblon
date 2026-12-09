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

`web/dist` berisi file statis saja (±17 MB), tanpa server khusus atau database. Semua
path relatif, jadi bisa ditaruh di akar domain, subdomain, atau folder mana pun
(`namadomain.com/studiozea/`). Pengaturan header untuk hosting umum sudah ikut di
dalamnya (dari `web/public`):

| Hosting | File | Isinya |
| --- | --- | --- |
| Apache / LiteSpeed (cPanel, hPanel, DirectAdmin) | `.htaccess` | dua header isolasi, tipe `application/wasm`, kompresi gzip, cache |
| Netlify / Cloudflare Pages | `_headers` | dua header isolasi, cache |
| Vercel | `vercel.json` | dua header isolasi, cache |

**Hosting biasa (cPanel dan sejenisnya):**

1. Pastikan SSL/HTTPS aktif untuk domain atau subdomainnya (AutoSSL / Let's Encrypt).
2. Buat folder baru, misalnya `public_html/studiozea`, atau subdomain baru. Jangan
   ekstrak ke folder situs yang sudah ada: `index.html` dan `.htaccess` di sana akan
   tertimpa.
3. Upload ZIP isi `web/dist` ke folder itu lalu Extract. `.htaccess` adalah file
   tersembunyi; di File Manager centang "Show Hidden Files" untuk melihatnya.
4. Buka `https://namadomain.com/studiozea/`.

Versi baru: hapus isi folder itu, upload dan extract ZIP baru. File di `assets/` punya
nama baru di setiap versi, jadi browser langsung memakai versi baru.

Tanpa HTTPS (atau di hosting yang tidak bisa menambah header, seperti GitHub Pages)
aplikasi tetap jalan, tetapi mesin hanya memakai satu inti.

**VPS dengan nginx:** di `location` folder itu tambahkan
`add_header Cross-Origin-Opener-Policy same-origin always;` dan
`add_header Cross-Origin-Embedder-Policy require-corp always;`, pastikan `mime.types`
memetakan `wasm` ke `application/wasm`, dan aktifkan `gzip_types` untuk
`application/wasm`.

Ukuran unduhan: satu dari dua file mesin per pengunjung (8 MB, 5,4 MB terkompresi
gzip), sekali per versi. Diuji di Apache 2.4 dalam subfolder (Chromium, 4 inti, desain
foto 2400×3214 px):

| Langkah | HTTPS / localhost (4 inti) | tanpa HTTPS (1 inti) |
| --- | --- | --- |
| DTF 30 cm @ 300 DPI (buka + render) | 3,4 s | 6,4 s |
| Sablon A4, 7 film, nada Presisi | 35,7 s | 95,0 s |
| Export PNG / ZIP / PDF / PSD | < 1 s | ≤ 1,5 s |

## Isi folder

- `wasm/`: crate Rust `studiozea-web` (perintah mesin untuk browser, port dari
  `app/src-tauri/src/lib.rs`; pesan, lembar info dan nama file disamakan)
- `src/worker.js`: Web Worker yang menjalankan mesin, render per pita di sela pesan
- `src/rayon-helper.js`: Web Worker untuk tiap inti di mode multi-inti (dari
  wasm-bindgen-rayon, ditambah laporan bila satu inti berhenti)
- `src/bridge.js`: pengganti perintah Tauri (`invoke`, event, file, unduhan)
- `src/shims/`: pengganti modul `@tauri-apps/*` (alias di `app/vite.web.config.js`)
- `public/`: pengaturan hosting yang disalin ke `dist` (`.htaccess`, `_headers`,
  `vercel.json`)
- `app/src/platform.js`: penanda `WEB` untuk bagian UI yang berbeda di versi web
