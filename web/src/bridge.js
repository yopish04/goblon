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

const MIME = { png: 'image/png', zip: 'application/zip', pdf: 'application/pdf', psd: 'image/vnd.adobe.photoshop', txt: 'text/plain' }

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
let cores = null // the multi-core engine's BroadcastChannel: a core that stopped
let seq = 0
const pending = new Map() // request id -> {resolve, reject}
let opened = null // the File open in the engine: opened again if the worker has to restart
let lastGen = 0 // generation of the last processed print (its render-error after a crash)

function start() {
  worker = new Worker(new URL('./worker.js', import.meta.url), { type: 'module' })
  worker.onmessage = (e) => {
    const m = e.data
    if (m.event === 'engine-ready') {
      console.info(`StudioZea engine: ${m.payload.threads} ${m.payload.threads > 1 ? 'cores' : 'core'}`)
      if (m.payload.channel) {
        // the engine waits for a core that stopped for ever: start a new one
        cores = new BroadcastChannel(m.payload.channel)
        cores.onmessage = (ev) => crashed(`a core stopped: ${ev.data}`)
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
  worker.onerror = (e) => {
    e.preventDefault()
    crashed(e.message)
  }
  worker.postMessage({ id: ++seq, cmd: 'set_lang', args: { lang } })
}

/** the engine stopped (most often: the browser's memory ran out). A new worker takes
 * over with the same image, so the next change of settings works again. */
function crashed(detail) {
  console.error('StudioZea engine stopped:', detail)
  worker.terminate()
  cores?.close()
  cores = null
  const msg = T(
    'Mesin berhenti: memori browser tidak cukup untuk ukuran ini. Kecilkan lebar atau DPI lalu coba lagi, atau pakai aplikasi desktop.',
    'The engine stopped: not enough browser memory for this size. Lower the width or DPI and try again, or use the desktop app.',
  )
  for (const p of pending.values()) p.reject(msg)
  pending.clear()
  start()
  if (opened) {
    const f = opened
    f.arrayBuffer().then((bytes) => call('open_image', { bytes, name: f.name }, [bytes])).catch(() => {})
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

// the engine commands of the desktop app that run in the worker as they are
const ENGINE = new Set(['overview', 'tile', 'sep_overview', 'sep_tile', 'pattern_swatches', 'textures', 'texture_file', 'min_dot_info', 'source_name'])

/** the desktop app's `invoke` (Tauri commands), answered in the browser */
export async function invoke(cmd, args = {}) {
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
      const name = nameOf(args.path)
      const r = await call('export_png', { marginMm: Number(args.marginMm) || 0 })
      download(r.png, name)
      return { path: name, bytes: r.png.byteLength, w: r.w, h: r.h, checks: r.checks }
    }
    case 'sep_export': {
      const base = nameOf(args.path).replace(/\.(png|zip|pdf|psd)$/i, '')
      const out = await call('sep_export', { base, names: args.names || [], marginMm: Number(args.marginMm) || 0, out: args.out || {} })
      // a second file (PSD + info PDF) a moment later: some browsers ask once to allow it
      out.forEach((f, i) => setTimeout(() => download(f.data, f.name), i * 400))
      return out.map((f) => f.name)
    }
    case 'test_sheet': {
      const name = nameOf(args.path)
      const r = await call('test_sheet', { kaos: args.kaos, dpi: Number(args.dpi) })
      download(r.png, name)
      return { path: name, bytes: r.png.byteLength }
    }
  }
  throw T(`Tidak ada di versi web: ${cmd}`, `Not in the web version: ${cmd}`)
}
