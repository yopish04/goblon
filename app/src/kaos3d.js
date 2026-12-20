// The realistic garments' maps, rendered from 3D clothes by tools/mockup/kaos3d.py (the
// T-shirt) and pakaian3d.py (the others; see there), loaded once per garment and side
// when the mockup studio first needs them. Per garment and side (<id>3d_<side>):
//   *.json        size, frame (cm), how the maps are coded, and uv.data: the sewing
//                 pattern's place (cm) every uv.step px, base64 of zlib of int16
//                 differences along each row, the u rows then the v rows; value =
//                 sum / uv.q + uv.o
//   *_shade.webp  light on the cloth, sqrt-coded, 0..meta.shade.max (1 = middle of chest)
//   *_gloss.webp  its sheen, sqrt-coded, 0..meta.gloss.max
//   *_mask.png    R: garment + shadow alpha for a black one, G: for a white one,
//                 B: the share of the pixel where a print can go (the outside of the
//                 panel facing up)
const URLS = import.meta.glob('./assets/mockup/*3d_*', { query: '?url', import: 'default', eager: true })

/** the files of a garment's side: {meta, shade, gloss, mask} (urls), or null */
function filesOf(garment, side) {
  const at = (end) => URLS[`./assets/mockup/${garment}3d_${side}${end}`]
  const f = { meta: at('.json'), shade: at('_shade.webp'), gloss: at('_gloss.webp'), mask: at('_mask.png') }
  return Object.values(f).every(Boolean) ? f : null
}

const cache = new Map() // 'garment|side' -> Promise of the maps

async function fetchOk(url) {
  const r = await fetch(url)
  if (!r.ok) throw new Error(`${url}: ${r.status}`)
  return r
}

/** an image file's pixels (RGBA, n x n) exactly as stored: no colour management */
async function pixels(url, n) {
  const blob = await (await fetchOk(url)).blob()
  let src = null
  if (typeof createImageBitmap === 'function') {
    src = await createImageBitmap(blob, { colorSpaceConversion: 'none', premultiplyAlpha: 'none' }).catch(() => null)
  }
  if (!src) {
    src = await new Promise((ok, no) => {
      const im = new Image()
      im.onload = () => ok(im)
      im.onerror = () => no(new Error(`${url}: not an image`))
      im.src = url
    })
  }
  const c = document.createElement('canvas')
  c.width = n
  c.height = n
  const x = c.getContext('2d', { willReadFrequently: true })
  x.drawImage(src, 0, 0, n, n)
  const d = x.getImageData(0, 0, n, n).data
  c.width = c.height = 0
  if (src.close) src.close()
  return d
}

const channel = (d, c) => {
  const out = new Uint8Array(d.length >> 2)
  for (let i = 0; i < out.length; i++) out[i] = d[i * 4 + c]
  return out
}

async function uvGrid(meta) {
  if (typeof DecompressionStream !== 'function') throw new Error('DecompressionStream')
  const b = atob(meta.uv.data)
  const raw = new Uint8Array(b.length)
  for (let i = 0; i < b.length; i++) raw[i] = b.charCodeAt(i)
  const stream = new Blob([raw]).stream().pipeThrough(new DecompressionStream('deflate'))
  const d = new Int16Array(await new Response(stream).arrayBuffer())
  const n = meta.uv.n
  if (d.length !== 2 * n * n) throw new Error(`uv grid (${meta.side}): ${d.length} values, expected ${2 * n * n}`)
  const grid = (off) => {
    const g = new Float32Array(n * n)
    for (let r = 0; r < n; r++) {
      let acc = 0
      for (let c = 0; c < n; c++) {
        acc += d[off + r * n + c]
        g[r * n + c] = acc / meta.uv.q + meta.uv.o
      }
    }
    return g
  }
  return { n, step: meta.uv.step, u: grid(0), v: grid(n * n) }
}

async function load(garment, side) {
  const f = filesOf(garment, side)
  if (!f) throw new Error(`no 3D maps for ${garment} ${side}`)
  const meta = await (await fetchOk(f.meta)).json()
  const n = meta.res
  const [shade, gloss, mask, uv] = await Promise.all([pixels(f.shade, n), pixels(f.gloss, n), pixels(f.mask, n), uvGrid(meta)])
  return {
    garment,
    side,
    meta,
    res: n,
    shade: channel(shade, 0),
    gloss: channel(gloss, 0),
    ab: channel(mask, 0),
    aw: channel(mask, 1),
    pm: channel(mask, 2),
    uv,
  }
}

/** the maps of one side of a garment (Promise); a failed load is tried again next time */
export function loadGarment3d(garment, side) {
  const key = `${garment}|${side}`
  if (!cache.has(key)) {
    cache.set(
      key,
      load(garment, side).catch((e) => {
        cache.delete(key)
        throw e
      }),
    )
  }
  return cache.get(key)
}
