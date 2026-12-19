// What the shirt lies on in a mockup: the studio's soft lights (drawn), a colour of the
// user's choice, a template (pictures made for StudioZea from noise by
// tools/mockup/latar.py, nothing from a photo: wooden planks, concrete, linen, kraft
// paper, marble) or the user's own picture. A template is loaded when it is first used.
import kayu from './assets/mockup/latar_kayu.webp?url'
import kayuGelap from './assets/mockup/latar_kayu-gelap.webp?url'
import semen from './assets/mockup/latar_semen.webp?url'
import linen from './assets/mockup/latar_linen.webp?url'
import kraft from './assets/mockup/latar_kraft.webp?url'
import marmer from './assets/mockup/latar_marmer.webp?url'

/** the drawn lights: [id, Indonesian, English, swatch css] */
export const BG_LIGHTS = [
  ['terang', 'Abu-abu terang', 'Light grey', 'radial-gradient(circle at 50% 42%, #f3f2ef, #dcd9d4)'],
  ['putih', 'Putih', 'White', 'radial-gradient(circle at 50% 42%, #ffffff, #efefef)'],
  ['gelap', 'Gelap', 'Dark', 'radial-gradient(circle at 50% 42%, #3a3a3d, #1c1c1e)'],
  ['transparan', 'Transparan (PNG)', 'Transparent (PNG)', 'repeating-conic-gradient(#cfcfcf 0 25%, #fff 0 50%) 0 0 / 10px 10px'],
]

/** the templates: [id, Indonesian, English, url, dark] */
export const BG_TEMPLATES = [
  ['kayu', 'Kayu terang', 'Light wood', kayu, false],
  ['kayu-gelap', 'Kayu gelap', 'Dark wood', kayuGelap, true],
  ['semen', 'Semen', 'Concrete', semen, false],
  ['linen', 'Kain linen', 'Linen', linen, false],
  ['kraft', 'Kertas kraft', 'Kraft paper', kraft, false],
  ['marmer', 'Marmer', 'Marble', marmer, false],
]

export const BG_IDS = [...BG_LIGHTS.map((b) => b[0]), ...BG_TEMPLATES.map((b) => b[0]), 'warna', 'gambar']
export const BG_COLOR = '#d8d2c8' // the first custom colour

const tplOf = (id) => BG_TEMPLATES.find((t) => t[0] === id)
const cache = new Map() // template id -> Promise of the decoded picture
const loaded = new Map() // template id -> the decoded picture, once loaded

async function decode(url) {
  const r = await fetch(url)
  if (!r.ok) throw new Error(`${url}: ${r.status}`)
  const blob = await r.blob()
  if (typeof createImageBitmap === 'function') {
    const bm = await createImageBitmap(blob).catch(() => null)
    if (bm) return bm
  }
  return new Promise((ok, no) => {
    const im = new Image()
    im.onload = () => ok(im)
    im.onerror = () => no(new Error(`${url}: not an image`))
    im.src = url
  })
}

/** the picture of a template (Promise); a failed load is tried again next time */
export function loadTemplate(id) {
  const t = tplOf(id)
  if (!t) return Promise.reject(new Error(`no template ${id}`))
  if (!cache.has(id)) {
    cache.set(
      id,
      decode(t[3]).catch((e) => {
        cache.delete(id)
        throw e
      }),
    )
  }
  return cache.get(id)
}

/** the template's picture if it is loaded already (else undefined) */
export function templateNow(id) {
  return loaded.get(id)
}
/** the template's picture, loading it first if needed */
export async function templateReady(id) {
  const img = await loadTemplate(id)
  loaded.set(id, img)
  return img
}

const lumHex = (h) => {
  const v = [1, 3, 5].map((i) => parseInt(String(h).slice(i, i + 2), 16) / 255 || 0)
  return 0.2126 * v[0] + 0.7152 * v[1] + 0.0722 * v[2]
}
const okHex = (h) => typeof h === 'string' && /^#[0-9a-f]{6}$/i.test(h)

/**
 * What a scene draws under the shirt for the mockup settings m (MOCK_DEFAULTS):
 * a light's name, {color, dark}, {img, light, dark} (a picture, cover-fitted; light: the
 * studio's soft fall-off over it) or, while a template loads, the light grey (and
 * `pending`). `bgImg` = the user's picture ({img}) when m.bg is 'gambar'.
 */
export function bgOf(m) {
  const id = m.bg
  if (id === 'warna') {
    const c = okHex(m.bgColor) ? m.bgColor : BG_COLOR
    return { color: c, dark: lumHex(c) < 0.3 }
  }
  if (id === 'gambar') return m.bgImg?.img ? { img: m.bgImg.img, light: false, dark: false } : 'terang'
  const t = tplOf(id)
  if (t) {
    const img = templateNow(id)
    return img ? { img, light: true, dark: t[4] } : 'terang'
  }
  return BG_LIGHTS.some((b) => b[0] === id) ? id : 'terang'
}

/** the same, waiting for a template to load (the export) */
export async function bgReady(m) {
  if (tplOf(m.bg)) await templateReady(m.bg).catch(() => null)
  return bgOf(m)
}

/** a key for a scene cache: changes when what bgOf draws changes */
export function bgKey(m) {
  if (m.bg === 'warna') return `warna:${m.bgColor}`
  if (m.bg === 'gambar') return `gambar:${m.bgImg?.id || 0}`
  if (tplOf(m.bg)) return `${m.bg}:${templateNow(m.bg) ? 1 : 0}`
  return m.bg
}
