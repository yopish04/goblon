// The browser side of the engine for the Tauri shims (shims/*.js): the Web Worker that
// runs the engine as WebAssembly (worker.js), the files the user picked or dropped, the
// downloads, and the settings in localStorage.

let lang = 'en'
const T = (id, en) => (lang === 'id' ? id : en)

// ---------------------------------------------------------------- events
const listeners = new Map() // event name -> Set of callbacks

export function on(name, cb) {
  if (!listeners.has(name)) listeners.set(name, new Set())
  listeners.get(name).add(cb)
  return () => listeners.get(name)?.delete(cb)
}

function emit(name, payload) {
  for (const cb of [...(listeners.get(name) || [])]) {
    try {
      cb({ event: name, payload })
    } catch (e) {
      console.error(e)
    }
  }
}

// ---------------------------------------------------------------- files
// a picked / dropped file gets a "path" (web:<n>/<name>), so the UI works with paths as
// in the desktop app; the File itself stays in this tab
const files = new Map()
let fileSeq = 0

export function addFile(f) {
  const p = `web:${++fileSeq}/${f.name}`
  files.set(p, f)
  return p
}

/** the file name a save dialog "path" stands for (shims/dialog.js: dl:<name>) */
const nameOf = (path) => String(path || '').replace(/^dl:/, '').split(/[\\/]/).pop() || 'studiozea'

const MIME = { png: 'image/png', jpg: 'image/jpeg', jpeg: 'image/jpeg', zip: 'application/zip', pdf: 'application/pdf', psd: 'image/vnd.adobe.photoshop', txt: 'text/plain' }

/** save `data` (ArrayBuffer) as a download named `name` */
function download(data, name) {
  const ext = name.split('.').pop().toLowerCase()
  const url = URL.createObjectURL(new Blob([data], { type: MIME[ext] || 'application/octet-stream' }))
  const a = document.createElement('a')
  a.href = url
  a.download = name
  a.style.display = 'none'
  document.body.appendChild(a)
  a.click()
  a.remove()
  setTimeout(() => URL.revokeObjectURL(url), 60000)
}

// In a claude.ai artifact the page cannot start a download itself: the viewer's
// "downloads" capability offers the file and saves it once the viewer agrees. Anywhere
// else (no window.claude) a normal download.
const inViewer = typeof window.claude?.use === 'function'
const viewerSaves = inViewer ? window.claude.use('downloads').catch(() => null) : null
let saving = Promise.resolve() // one file at a time (one save prompt at a time)
const sleep = (ms) => new Promise((r) => setTimeout(r, ms))
const notSaved = () => T('File tidak disimpan.', 'The file was not saved.')
const cannotSave = () =>
  T('File tidak bisa disimpan di tampilan ini. Buka halaman ini di browser atau di komputer.', 'Files cannot be saved in this view. Open this page in a browser or on a computer.')

/** offer `data` (ArrayBuffer) as the file `name`: true once it is saved, false when the
 *  viewer said no */
function offer(data, name) {
  const run = async () => {
    if (!inViewer) {
      download(data, name)
      await sleep(400) // a second file a moment later: some browsers ask once to allow it
      return true
    }
    // in the viewer a download the page starts goes nowhere: never report one as saved
    const dl = await viewerSaves
    if (!dl) throw cannotSave()
    for (let tries = 0; ; tries++) {
      try {
        await dl.save({ filename: name, data: new Blob([data], { type: MIME[name.split('.').pop().toLowerCase()] || 'application/octet-stream' }) })
        return true
      } catch (e) {
        const code = e?.code
        if (code === 'declined') return false
        if (code === 'rate_limited' && tries < 2) {
          await sleep(1500)
          continue
        }
        if (code === 'rejected_extension' || code === 'extension_not_enabled') {
          const ext = name.split('.').pop()
          throw T(`File .${ext} tidak bisa disimpan di tampilan ini.`, `A .${ext} file cannot be saved in this view.`)
        }
        if (['rate_limited', 'too_large', 'bad_request', 'transform_error'].includes(code)) {
          throw T(`File tidak bisa disimpan (${code}).`, `The file could not be saved (${code}).`)
        }
        throw cannotSave() // host_unavailable, unavailable and any other code: no saving in this view
      }
    }
  }
  const p = saving.then(run, run)
  saving = p.catch(() => {})
  return p
}

// ---------------------------------------------------------------- settings
const CONFIG = 'studiozea-web-config'

function loadConfig() {
  try {
    return localStorage.getItem(CONFIG)
  } catch (_) {
    return null
  }
}

function saveConfig(text) {
  try {
    localStorage.setItem(CONFIG, text)
  } catch (_) {
    // private window or storage full: the settings are not remembered
  }
}

// ---------------------------------------------------------------- the worker
let worker = null
let alive = false // the worker's engine started (engine-ready)
let cores = null // the multi-core engine's BroadcastChannel: a core that stopped
let seq = 0
const pending = new Map() // request id -> {resolve, reject}
let opened = null // the File open in the engine: opened again if the worker has to restart
let reopen = Promise.resolve() // that opening: the commands after a restart wait for it
let reopening = false
let lastGen = 0 // generation of the last processed print (its render-error after a crash)

function start() {
  const w = new Worker(new URL('./worker.js', import.meta.url), { type: 'module' })
  worker = w
  alive = false
  w.onmessage = (e) => {
    if (w !== worker) return // from an engine that was stopped
    const m = e.data
    if (m.event === 'engine-ready') {
      alive = true
      console.info(`StudioZea engine: ${m.payload.threads} ${m.payload.threads > 1 ? 'cores' : 'core'}`)
      if (m.payload.channel) {
        // the engine waits for a core that stopped for ever: start a new one
        const ch = new BroadcastChannel(m.payload.channel)
        ch.onmessage = (ev) => {
          if (ch === cores) crashed(`a core stopped: ${ev.data}`)
        }
        cores = ch
      }
      return
    }
    if (m.event) {
      emit(m.event, m.payload)
      return
    }
    if (m.crash) {
      crashed(m.msg)
      return
    }
    const p = pending.get(m.id)
    if (!p) return
    pending.delete(m.id)
    if (m.ok) p.resolve(m.value)
    else p.reject(m.value)
  }
  w.onerror = (e) => {
    e.preventDefault()
    if (w === worker) crashed(e.message)
  }
  w.postMessage({ id: ++seq, cmd: 'set_lang', args: { lang } })
}

/** the engine stopped (most often: the browser's memory ran out). A new worker takes
 * over with the same image, so the next change of settings works again. An engine that
 * never started (this browser cannot run it) is not restarted on its own: the next
 * command tries again. */
function crashed(detail) {
  console.error('StudioZea engine stopped:', detail)
  const started = alive
  worker.terminate()
  worker = null
  alive = false
  cores?.close()
  cores = null
  const msg = started
    ? T(
        'Mesin berhenti: memori browser tidak cukup untuk ukuran ini. Kecilkan lebar atau DPI lalu coba lagi, atau pakai aplikasi desktop.',
        'The engine stopped: not enough browser memory for this size. Lower the width or DPI and try again, or use the desktop app.',
      )
    : T(
        'Mesin tidak bisa berjalan di browser ini. Pakai Chrome, Edge, Firefox, atau Safari versi baru, atau aplikasi desktop.',
        'The engine cannot run in this browser. Use a recent Chrome, Edge, Firefox or Safari, or the desktop app.',
      )
  for (const p of pending.values()) p.reject(msg)
  pending.clear()
  if (started) {
    start()
    // the image itself stopped the new engine as it opened again: not a third time
    const f = reopening ? null : opened
    if (!f) opened = null
    reopening = !!f
    reopen = f
      ? f
          .arrayBuffer()
          .then((bytes) => call('open_image', { bytes, name: f.name }, [bytes]))
          .then(
            () => (reopening = false),
            () => (reopening = false),
          )
      : Promise.resolve()
  }
  emit('render-error', { gen: lastGen, msg })
}

function call(cmd, args = {}, transfer = []) {
  if (!worker) start()
  return new Promise((resolve, reject) => {
    const id = ++seq
    pending.set(id, { resolve, reject })
    worker.postMessage({ id, cmd, args }, transfer)
  })
}

// ---------------------------------------------------------------- prints for mockups
// an export with `mock` keeps the prints it saved (as they look over the shirt: the
// engine's overview) for the page to make their mockups; each is taken once (mock_print)
const mockPrints = new Map() // id -> overview (ArrayBuffer)
let mockSeq = 0
function keepMock(buf) {
  if (!buf || buf.byteLength <= 16) return null
  const id = ++mockSeq
  mockPrints.set(id, buf)
  while (mockPrints.size > 6) mockPrints.delete(mockPrints.keys().next().value)
  return id
}

// the engine commands of the desktop app that run in the worker as they are
const ENGINE = new Set(['overview', 'tile', 'sep_overview', 'sep_tile', 'pattern_swatches', 'grain_swatches', 'textures', 'texture_file', 'min_dot_info', 'source_name'])

/** the desktop app's `invoke` (Tauri commands), answered in the browser */
export async function invoke(cmd, args = {}) {
  await reopen // after a restart: the image is open again before the next command
  if (ENGINE.has(cmd)) return call(cmd, args)
  switch (cmd) {
    case 'set_lang':
      lang = args.lang === 'id' ? 'id' : 'en'
      return call(cmd, args)
    case 'load_config':
      return loadConfig()
    case 'save_config':
      return saveConfig(args.text)
    case 'open_image': {
      const f = files.get(args.path)
      if (!f) throw T('File ini tidak ada lagi di tab browser ini; buka lagi dari komputer.', 'This file is no longer in this browser tab; open it again from your computer.')
      const bytes = await f.arrayBuffer()
      const info = await call('open_image', { bytes, name: f.name }, [bytes])
      opened = f
      return info
    }
    case 'process':
    case 'sep_process': {
      const r = await call(cmd, args)
      lastGen = r.gen
      return r
    }
    case 'export_png': {
      // with plainPath and a vintage print: the plain print too, a second file
      const name = nameOf(args.path)
      const marginMm = Number(args.marginMm) || 0
      const r = await call('export_png', { marginMm })
      const mock = args.mock ? keepMock(await call('overview', { kind: 'result' })) : null
      // the plain print renders while the viewer saves the first file
      const plainNext = args.plainPath ? call('export_plain_png', { marginMm }) : null
      if (!(await offer(r.png, name))) {
        await plainNext?.catch(() => null)
        if (mock) mockPrints.delete(mock)
        throw notSaved()
      }
      let plain = null
      const p = plainNext && (await plainNext)
      if (p) {
        const pname = nameOf(args.plainPath)
        if (await offer(p.png, pname)) {
          plain = { path: pname, bytes: p.png.byteLength, checks: p.checks, mock: args.mock ? keepMock(await call('overview', { kind: 'plain' })) : null }
        }
      }
      return { path: name, bytes: r.png.byteLength, w: r.w, h: r.h, checks: r.checks, plain, mock }
    }
    case 'sep_export': {
      const baseOf = (path) => nameOf(path).replace(/\.(png|zip|pdf|psd)$/i, '')
      const opts = { names: args.names || [], marginMm: Number(args.marginMm) || 0, out: args.out || {} }
      const out = await call('sep_export', { base: baseOf(args.path), ...opts })
      // with plainPath and a vintage separation: the films without the texture too, made
      // while the first files are saved
      const plainNext = args.plainPath ? call('sep_export', { base: baseOf(args.plainPath), plain: true, ...opts }) : null
      // one file after the other (PSD + info PDF)
      const saved = []
      for (const f of out) if (await offer(f.data, f.name)) saved.push(f.name)
      if (!saved.length) {
        await plainNext?.catch(() => null)
        throw notSaved()
      }
      // the simulated prints for their mockups: [vintage (or the only one), plain], an
      // entry null when that print has none
      const keep = async (kind) => (args.mock ? keepMock(await call('sep_overview', { kind })) : null)
      const mock = [await keep('sep')]
      let plainSaved = 0
      for (const f of plainNext ? await plainNext : []) {
        if (await offer(f.data, f.name)) {
          saved.push(f.name)
          plainSaved++
        }
      }
      if (plainSaved) mock.push(await keep('plain'))
      return { files: saved, mock }
    }
    case 'mock_print': {
      const b = mockPrints.get(args.id)
      if (!b) throw T('Gambar cetak untuk mockup sudah tidak ada.', 'The print for the mockup is gone.')
      mockPrints.delete(args.id)
      return b
    }
    case 'save_image': {
      // a picture made in the page (the mockup): {path: dl:<name>, blob}
      const name = nameOf(args.path)
      if (!(await offer(await args.blob.arrayBuffer(), name))) throw notSaved()
      return name
    }
    case 'test_sheet': {
      const name = nameOf(args.path)
      const r = await call('test_sheet', { kaos: args.kaos, dpi: Number(args.dpi) })
      if (!(await offer(r.png, name))) throw notSaved()
      return { path: name, bytes: r.png.byteLength }
    }
  }
  throw T(`Tidak ada di versi web: ${cmd}`, `Not in the web version: ${cmd}`)
}
