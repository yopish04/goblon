// The engine in a Web Worker: one Session (web/wasm, WebAssembly) answers the UI's
// commands. The print is rendered band by band between the messages, so the viewer and
// new settings are answered while it renders; of several queued process requests only
// the newest runs.
//
// On a page served cross-origin isolated (COOP + COEP headers) the engine's work is
// spread over the browser's cores (web/pkg-mt: rayon on Web Workers with shared
// memory); elsewhere, or if that fails to start, it runs on this worker alone (web/pkg).

let ses = null
let threads = 1

async function load() {
  const n = Math.min(navigator.hardwareConcurrency || 4, 16)
  if (self.crossOriginIsolated && typeof SharedArrayBuffer === 'function' && n > 1) {
    try {
      const mt = await import('../pkg-mt/studiozea_web.js')
      await mt.default()
      // a core that stops reports here (web/src/rayon-helper.js); the page listens
      self.szEngineChannel = `studiozea-engine-${self.crypto?.randomUUID?.() || Math.random().toString(36).slice(2)}`
      await mt.initThreadPool(n)
      threads = n
      return mt.Session
    } catch (e) {
      console.warn('StudioZea: the multi-core engine did not start, using one core', e)
    }
  }
  const st = await import('../pkg/studiozea_web.js')
  await st.default()
  return st.Session
}

const ready = load().then((Session) => {
  ses = new Session()
  post({ event: 'engine-ready', payload: { threads, channel: threads > 1 ? self.szEngineChannel : null } })
})
const queue = []
let pumping = false
let dead = false

self.onmessage = (e) => {
  queue.push(e.data)
  kick()
}

function kick() {
  if (pumping || dead) return
  pumping = true
  setTimeout(pump, 0)
}

const post = (m, transfer) => self.postMessage(m, transfer || [])

function events(json) {
  if (json) for (const ev of JSON.parse(json)) post(ev)
}

/** render the rest of the print (export needs all of it), reporting the progress */
function finish() {
  while (ses.rendering()) events(ses.render_step())
}

/** [u32 count]{u32 name bytes, name, u32 data bytes, data} -> [{name, data}] */
function unbundle(v) {
  const dv = new DataView(v.buffer, v.byteOffset, v.byteLength)
  const dec = new TextDecoder()
  const out = []
  let i = 4
  for (let k = dv.getUint32(0, true); k > 0; k--) {
    const nl = dv.getUint32(i, true)
    const name = dec.decode(v.subarray(i + 4, i + 4 + nl))
    i += 4 + nl
    const dl = dv.getUint32(i, true)
    out.push({ name, data: v.slice(i + 4, i + 4 + dl).buffer })
    i += 4 + dl
  }
  return out
}

function run(cmd, a) {
  switch (cmd) {
    case 'set_lang':
      return ses.set_lang(a.lang || 'en')
    case 'open_image':
      return JSON.parse(ses.open_image(new Uint8Array(a.bytes), a.name || ''))
    case 'source_name':
      return ses.source_name()
    case 'min_dot_info':
      return JSON.parse(ses.min_dot_info(Number(a.dpi)))
    case 'process':
      return JSON.parse(ses.process(JSON.stringify(a.job)))
    case 'overview':
      return ses.overview(a.kind).buffer
    case 'tile':
      return ses.tile(a.kind, a.level, a.tx, a.ty).buffer
    case 'export_png': {
      finish()
      const png = ses.export_png(a.marginMm)
      return { png: png.buffer, ...JSON.parse(ses.export_info(a.marginMm)) }
    }
    case 'export_plain_png': {
      // the same print without the texture layers (null: the print has none)
      finish()
      if (!ses.has_texture()) return null
      const png = ses.export_plain_png(a.marginMm)
      return { png: png.buffer, ...JSON.parse(ses.export_plain_info(a.marginMm)) }
    }
    case 'sep_process':
      return JSON.parse(ses.sep_process(JSON.stringify(a.job), JSON.stringify(a.sep || {})))
    case 'sep_overview':
      return ses.sep_overview(a.kind).buffer
    case 'sep_tile':
      return ses.sep_tile(a.kind, a.level, a.tx, a.ty).buffer
    case 'sep_export':
      // plain: the films without the texture layers (none when the separation has none)
      if (a.plain && !ses.sep_has_texture()) return []
      return unbundle((a.plain ? ses.sep_export_plain : ses.sep_export).call(ses, a.base, JSON.stringify(a.names), a.marginMm, JSON.stringify(a.out)))
    case 'test_sheet':
      return { png: ses.test_sheet(a.kaos, a.dpi).buffer }
    case 'pattern_swatches':
      return JSON.parse(ses.pattern_swatches(a.angle == null ? undefined : Number(a.angle)))
    case 'grain_swatches':
      return JSON.parse(ses.grain_swatches(a.strength == null ? undefined : Number(a.strength)))
    case 'textures':
      return JSON.parse(ses.textures())
    case 'texture_file':
      return JSON.parse(ses.texture_file(a.path))
  }
  throw `unknown command ${cmd}`
}

/** the ArrayBuffers in a reply (moved, not copied) */
function transfers(v) {
  if (v instanceof ArrayBuffer) return [v]
  if (Array.isArray(v)) return v.flatMap((x) => (x && x.data instanceof ArrayBuffer ? [x.data] : []))
  if (v && v.png instanceof ArrayBuffer) return [v.png]
  return []
}

// a newer request of these kinds makes an older one pointless
const NEWEST_ONLY = new Set(['process', 'sep_process'])

function handle(m) {
  if (NEWEST_ONLY.has(m.cmd) && queue.some((q) => NEWEST_ONLY.has(q.cmd))) {
    post({ id: m.id, ok: false, value: ses.cancelled() })
    return
  }
  try {
    const v = run(m.cmd, m.args || {})
    post({ id: m.id, ok: true, value: v ?? null }, transfers(v))
  } catch (e) {
    if (typeof e === 'string') {
      post({ id: m.id, ok: false, value: e })
      return
    }
    // a trap in the engine (out of memory, a bug): this instance cannot go on
    dead = true
    post({ crash: true, msg: String(e && e.message ? e.message : e) })
  }
}

async function pump() {
  try {
    await ready
  } catch (e) {
    dead = true
    post({ crash: true, msg: `WebAssembly: ${e}` })
    return
  }
  // the messages first, then one band of the print, then the messages again
  while (queue.length && !dead) handle(queue.shift())
  if (!dead && ses.rendering()) {
    try {
      events(ses.render_step())
    } catch (e) {
      dead = true
      post({ crash: true, msg: String(e && e.message ? e.message : e) })
      return
    }
    setTimeout(pump, 0)
    return
  }
  pumping = false
}
