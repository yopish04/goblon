// The light web version: the same UI as the desktop app, with the engine as WebAssembly
// in a Web Worker (../web) instead of Tauri. Built by ../web/build.sh into ../web/dist.
import { readFileSync } from 'node:fs'
import { fileURLToPath } from 'node:url'
import { defineConfig } from 'vite'
import react from '@vitejs/plugin-react'

// served cross-origin isolated, the engine uses every core (shared memory between Web
// Workers); the web host must send the same two headers (web/README.md)
const isolated = { 'Cross-Origin-Opener-Policy': 'same-origin', 'Cross-Origin-Embedder-Policy': 'require-corp' }
// the Web Worker side of wasm-bindgen-rayon (the multi-core engine): our copy,
// ../web/src/rayon-helper.js (why: see there). Used for the page and the worker bundles
const rayonHelper = () => ({
  name: 'studiozea-rayon-helper',
  enforce: 'pre',
  resolveId(id) {
    if (/wasm-bindgen-rayon-[^/]*\/src\/workerHelpers\.js$/.test(id)) return fileURLToPath(new URL('../web/src/rayon-helper.js', import.meta.url))
    return null
  },
})
const shim = (f) => fileURLToPath(new URL(`../web/src/shims/${f}`, import.meta.url))
const { version } = JSON.parse(readFileSync(new URL('./package.json', import.meta.url), 'utf8'))

export default defineConfig({
  // src/platform.js: WEB = true
  mode: 'web',
  // relative paths: the build works at a site's root and in any folder of it
  // (public_html/studiozea/ on shared hosting)
  base: './',
  // copied next to index.html: the host settings for those headers (.htaccess for
  // Apache / LiteSpeed, _headers for Netlify / Cloudflare Pages, vercel.json), web/README.md
  publicDir: fileURLToPath(new URL('../web/public', import.meta.url)),
  plugins: [
    react(),
    rayonHelper(),
    {
      name: 'studiozea-web-page',
      transformIndexHtml: (html) =>
        html
          .replace('<title>StudioZea</title>', '<title>StudioZea Web</title>')
          .replace('<meta name="color-scheme"', '<meta name="description" content="DTF print files and screen printing films from T-shirt designs, in the browser." />\n    <meta name="color-scheme"'),
    },
  ],
  resolve: {
    alias: {
      '@tauri-apps/api/core': shim('core.js'),
      '@tauri-apps/api/event': shim('event.js'),
      '@tauri-apps/api/webview': shim('webview.js'),
      '@tauri-apps/api/app': shim('app.js'),
      '@tauri-apps/plugin-dialog': shim('dialog.js'),
      '@tauri-apps/plugin-updater': shim('updater.js'),
      '@tauri-apps/plugin-process': shim('process.js'),
    },
  },
  define: { __SZ_VERSION__: JSON.stringify(version) },
  worker: { format: 'es', plugins: () => [rayonHelper()] },
  clearScreen: false,
  server: { port: 5174, strictPort: true, fs: { allow: ['..'] }, headers: isolated },
  preview: { port: 4174, strictPort: true, headers: isolated },
  build: { target: 'es2021', outDir: '../web/dist', emptyOutDir: true },
})
