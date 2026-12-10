// The realistic shirt's maps, rendered from a 3D T-shirt by tools/mockup/kaos3d.py (see
// there), loaded once per side when the mockup studio first needs them:
//   *_shade.webp  light on the cloth, sqrt-coded, 0..meta.shade.max (1 = middle of chest)
//   *_gloss.webp  its sheen, sqrt-coded, 0..meta.gloss.max
//   *_mask.png    R: shirt + shadow alpha for a black shirt, G: for a white one,
//                 B: the share of the pixel where a print can go (the outside of the
//                 panel facing up)
//   *_uv.bin      the sewing pattern's place (cm) every meta.uv.step px: zlib of int16
//                 differences along each row, the u rows then the v rows; value =
//                 sum / meta.uv.q + meta.uv.o
import metaDepan from './assets/mockup/kaos3d_depan.json'
import shadeDepan from './assets/mockup/kaos3d_depan_shade.webp?url'
import glossDepan from './assets/mockup/kaos3d_depan_gloss.webp?url'
import maskDepan from './assets/mockup/kaos3d_depan_mask.png?url'
import uvDepan from './assets/mockup/kaos3d_depan_uv.bin?url'
import metaBelakang from './assets/mockup/kaos3d_belakang.json'
import shadeBelakang from './assets/mockup/kaos3d_belakang_shade.webp?url'
import glossBelakang from './assets/mockup/kaos3d_belakang_gloss.webp?url'
import maskBelakang from './assets/mockup/kaos3d_belakang_mask.png?url'
import uvBelakang from './assets/mockup/kaos3d_belakang_uv.bin?url'

const FILES = {
  depan: { meta: metaDepan, shade: shadeDepan, gloss: glossDepan, mask: maskDepan, uv: uvDepan },
  belakang: { meta: metaBelakang, shade: shadeBelakang, gloss: glossBelakang, mask: maskBelakang, uv: uvBelakang },
}

const cache = new Map() // side -> Promise of the maps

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

async function uvGrid(url, meta) {
  const raw = await (await fetchOk(url)).arrayBuffer()
  if (typeof DecompressionStream !== 'function') throw new Error('DecompressionStream')
  const stream = new Blob([raw]).stream().pipeThrough(new DecompressionStream('deflate'))
  const d = new Int16Array(await new Response(stream).arrayBuffer())
  const n = meta.uv.n
  if (d.length !== 2 * n * n) throw new Error(`${url}: ${d.length} values, expected ${2 * n * n}`)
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

async function load(side) {
  const f = FILES[side] || FILES.depan
  const n = f.meta.res
  const [shade, gloss, mask, uv] = await Promise.all([pixels(f.shade, n), pixels(f.gloss, n), pixels(f.mask, n), uvGrid(f.uv, f.meta)])
  return {
    side,
    meta: f.meta,
    res: n,
    shade: channel(shade, 0),
    gloss: channel(gloss, 0),
    ab: channel(mask, 0),
    aw: channel(mask, 1),
    pm: channel(mask, 2),
    uv,
  }
}

/** the maps of one side (Promise); a failed load is tried again next time */
export function loadKaos3d(side) {
  if (!cache.has(side)) {
    cache.set(
      side,
      load(side).catch((e) => {
        cache.delete(side)
        throw e
      }),
    )
  }
  return cache.get(side)
}
