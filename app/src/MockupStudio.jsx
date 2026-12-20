// Mockup studio: the print as it comes out (the result preview, mixed in linear light) on
// a garment (a T-shirt, a women's crop top, a tank top, a long-sleeve tee, a crewneck, hoodies: mockup.js GARMENTS), front or
// back, at its real size in cm (realistic: rendered from 3D clothes, kaos3d.js; the
// T-shirt can also be drawn here), or on the user's own photo of a blank shirt. The print is
// moved with the mouse or a finger; on a photo it is also sized (corner, pinch, wheel).
// Saved as JPG or PNG (desktop: file dialog; web: a download). The settings are kept
// (App.jsx: the config, idb.js: the photo and background picture) and an export can
// save the mockup of the print it saves (renderMockup).
import React, { useEffect, useRef, useState } from 'react'
import { invoke } from '@tauri-apps/api/core'
import { save } from '@tauri-apps/plugin-dialog'
import Icon from './icons.jsx'
import { Help, Menu, Seg, fmt } from './ui.jsx'
import { L } from './i18n.js'
import { WEB } from './platform.js'
import { GARMENT_IDS, GARMENTS, compose, garmentOf, hexRgb8, kaosScene, photoColour, photoRef, photoScene, placeOf, placesOf, printLayer, realMaps, realScene, shapeOf, sizeOf } from './mockup.js'
import { loadGarment3d } from './kaos3d.js'
import { BG_COLOR, BG_IDS, BG_LIGHTS, BG_TEMPLATES, bgKey, bgOf, bgReady, templateReady } from './mockbg.js'
import { idbGet, idbSet } from './idb.js'

export const MOCK_DEFAULTS = {
  src: 'kaos', // kaos (a garment) | foto
  garment: 'kaos', // mockup.js GARMENTS
  look: 'real', // the T-shirt: real (rendered 3D shirt) | gambar (drawn); the others are always real
  side: 'depan', // depan | belakang
  size: 'L', // a size of the garment (another garment's size: that garment's own, sizeOf)
  bg: 'terang', // mockbg.js BG_IDS: a light, a template, warna (bgColor) or gambar (bgImg)
  bgColor: BG_COLOR,
  fold: 0.8, // folds of the cloth, 0..1
  format: 'jpg', // jpg | png
  at: { depan: { id: 'tengah' }, belakang: { id: 'tengah' } }, // a place preset, or {x, y} cm
  photo: null, // {img, w, h, name, url, id}
  bgImg: null, // the user's background picture: {img, w, h, name, url, id}
  pp: { cx: 0.5, top: 0.3, w: 0.3 }, // the print on the photo: centre x, top, width (share of the photo)
}

// ---------------------------------------------------------------- kept settings
const KEEP = ['src', 'garment', 'look', 'side', 'size', 'bg', 'bgColor', 'fold', 'format', 'at', 'pp']
const fin = (v, lo, hi) => typeof v === 'number' && Number.isFinite(v) && v >= lo && v <= hi
const okAt = (side, a) =>
  !!a &&
  typeof a === 'object' &&
  (typeof a.id === 'string' ? GARMENT_IDS.some((g) => placesOf(g, side).some((p) => p[0] === a.id)) : fin(a.x, -80, 80) && fin(a.y, -20, 120))
const OK = {
  src: (v) => v === 'kaos' || v === 'foto',
  garment: (v) => GARMENT_IDS.includes(v),
  look: (v) => v === 'real' || v === 'gambar',
  side: (v) => v === 'depan' || v === 'belakang',
  size: (v) => GARMENT_IDS.some((g) => garmentOf(g).sizes.some((k) => k[0] === v)),
  bg: (v) => BG_IDS.includes(v),
  bgColor: (v) => typeof v === 'string' && /^#[0-9a-f]{6}$/i.test(v),
  fold: (v) => fin(v, 0, 1),
  format: (v) => v === 'jpg' || v === 'png',
  at: (v) => !!v && typeof v === 'object' && okAt('depan', v.depan) && okAt('belakang', v.belakang),
  pp: (v) => !!v && typeof v === 'object' && fin(v.cx, -1, 2) && fin(v.top, -1, 2) && fin(v.w, 0.03, 1.5),
}

/** the settings of the studio kept in the config (no pictures: idb.js keeps those) */
export const pickMock = (m) => Object.fromEntries(KEEP.map((k) => [k, m[k]]))

/** `base` with the valid kept settings applied */
export function mergeMock(base, saved) {
  const out = { ...base }
  if (!saved || typeof saved !== 'object') return out
  for (const k of KEEP) if (k in saved && OK[k](saved[k])) out[k] = saved[k]
  return out
}

/** the settings back to the defaults; the user's photo and background picture stay at
 *  hand (picked again with one click) */
export const resetMock = (m) => ({ ...MOCK_DEFAULTS, photo: m.photo, bgImg: m.bgImg })

/** the photo and the background picture kept from an earlier session, into the
 *  settings (as if picked again) */
export async function restoreMockFiles(setMock) {
  for (const [key, field] of [['mock-photo', 'photo'], ['mock-bg', 'bgImg']]) {
    const v = await idbGet(key)
    if (!v || !(v.blob instanceof Blob)) continue
    const ph = await loadPhoto(v.blob).catch(() => null)
    if (ph) setMock((mk) => (mk[field] ? mk : { ...mk, [field]: { ...ph, name: v.name || '', id: ++photoSeq } }))
  }
}

/** quick shirt colours: [hex, Indonesian, English] */
const SWATCHES = [
  ['#000000', 'Hitam', 'Black'],
  ['#ffffff', 'Putih', 'White'],
  ['#1c2541', 'Navy', 'Navy'],
  ['#8e9094', 'Abu-abu', 'Grey'],
  ['#5c1b2b', 'Marun', 'Maroon'],
  ['#4b5335', 'Hijau army', 'Army green'],
]

const EXPORT_KAOS = 2400 // px, square
const EXPORT_PHOTO_MAX = 3600 // px, longest side
const MAX_VIEW_PX = 3.6e6 // canvas pixels on screen
const SNAP_CM = 0.6

let photoSeq = 0

/** a picked photo as {img, w, h, url} for drawImage, or null when it cannot be decoded: an
 *  <img> from a blob: URL (turned upright by its EXIF orientation everywhere), else, where
 *  the page may not load blob: images (a strict content security policy, as in some
 *  embedded viewers), decoded straight from the file */
async function loadPhoto(f) {
  const url = URL.createObjectURL(f)
  try {
    const img = await new Promise((ok, no) => {
      const im = new Image()
      im.onload = () => ok(im)
      im.onerror = no
      im.src = url
    })
    if (img.naturalWidth > 0 && img.naturalHeight > 0) return { img, w: img.naturalWidth, h: img.naturalHeight, url }
  } catch {
    // blocked or not an image: try the file itself below
  }
  URL.revokeObjectURL(url)
  if (typeof createImageBitmap !== 'function') return null
  const bm = await createImageBitmap(f, { imageOrientation: 'from-image' })
    .catch(() => createImageBitmap(f)) // a browser without 'from-image'
    .catch(() => null)
  return bm && bm.width > 0 && bm.height > 0 ? { img: bm, w: bm.width, h: bm.height, url: null } : null
}

const canvasIds = new WeakMap()
let canvasSeq = 0
const idOf = (c) => {
  if (!canvasIds.has(c)) canvasIds.set(c, ++canvasSeq)
  return canvasIds.get(c)
}

/** where the print goes on the scene, canvas px; pos = its place in cm (shirt) */
function rectOf(sc, m, pr) {
  if (sc.kind === 'kaos') {
    const at = m.at[m.side] || { id: placesOf(m.garment, m.side)[0][0] }
    const pos = at.id ? placeOf(m.side, at.id, sc.S, pr.w, sc.garment) : { x: at.x, y: at.y }
    return { x: sc.m.ox + (pos.x - pr.w / 2) * sc.m.k, y: sc.m.oy + pos.y * sc.m.k, w: pr.w * sc.m.k, h: pr.h * sc.m.k, pos }
  }
  const im = sc.img
  const w = m.pp.w * im.dw
  return { x: im.ox + m.pp.cx * im.dw - w / 2, y: im.oy + m.pp.top * im.dh, w, h: (w * pr.h) / pr.w }
}

/** sRGB 0..255 -> CIE Lab (D65) */
function lab([r, g, b]) {
  const f = (v) => {
    const c = v / 255
    return c <= 0.04045 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4
  }
  const [R, G, B] = [f(r), f(g), f(b)]
  const X = (0.4124 * R + 0.3576 * G + 0.1805 * B) / 0.95047
  const Y = 0.2126 * R + 0.7152 * G + 0.0722 * B
  const Z = (0.0193 * R + 0.1192 * G + 0.9505 * B) / 1.08883
  const t = (v) => (v > 0.008856 ? Math.cbrt(v) : 7.787 * v + 16 / 116)
  return [116 * t(Y) - 16, 500 * (t(X) - t(Y)), 200 * (t(Y) - t(Z))]
}
const hex = (rgb) => '#' + rgb.map((v) => Math.round(v).toString(16).padStart(2, '0')).join('')

/** the shirt setting for a cloth colour seen in a photo */
function clothShirt(rgb) {
  const [l, a, b] = lab(rgb)
  const c = Math.hypot(a, b)
  if (c < 8 && l < 22) return '#000000'
  if (c < 8 && l > 86) return '#ffffff'
  return hex(rgb)
}

const blobB64 = (blob) =>
  new Promise((ok, no) => {
    const r = new FileReader()
    r.onload = () => ok(String(r.result).replace(/^data:[^,]*,/, ''))
    r.onerror = () => no(r.error)
    r.readAsDataURL(blob)
  })

/** the halftone dot spacing in preview pixels */
const periodOf = (canvas, pr, lpi) => (lpi > 0 && pr ? (canvas.width / pr.w) * (2.54 / lpi) : 0)

/** the mockup at its export size, as a Blob */
async function renderFile(m, good, pr, shirt, png, lpi) {
  let sc
  if (m.src === 'foto' && m.photo) {
    const iw = m.photo.w
    const ih = m.photo.h
    const f = Math.min(1, EXPORT_PHOTO_MAX / Math.max(iw, ih))
    sc = photoScene(m.photo.img, Math.max(1, Math.round(iw * f)), Math.max(1, Math.round(ih * f)), { fold: m.fold })
  } else {
    // the realistic garment (the T-shirt: the drawn one when chosen, or when its maps
    // cannot be loaded)
    const g = garmentOf(m.garment)
    const maps = m.look !== 'gambar' || !g.drawn ? await loadGarment3d(GARMENTS[m.garment] ? m.garment : 'kaos', m.side).catch(() => null) : null
    if (!maps && !g.drawn) throw new Error(L(`${g.idn} 3D tidak bisa dimuat.`, `The 3D ${g.en.toLowerCase()} could not be loaded.`))
    const o = { garment: maps ? maps.garment : 'kaos', side: m.side, size: sizeOf(maps ? m : { ...m, garment: 'kaos' }), shirt, bg: await bgReady(m), fold: m.fold }
    sc = maps ? realScene(realMaps(maps, EXPORT_KAOS), maps, EXPORT_KAOS, EXPORT_KAOS, o) : kaosScene(EXPORT_KAOS, EXPORT_KAOS, o)
  }
  const rect = rectOf(sc, m, pr)
  const lay = printLayer(good.canvas, hexRgb8(good.shirt), rect.w, rect.h, periodOf(good.canvas, pr, lpi))
  const out = new ImageData(sc.W, sc.H)
  compose(sc, lay, rect, out.data, sc.kind === 'foto' ? photoRef(sc, rect) : undefined)
  const c = document.createElement('canvas')
  c.width = sc.W
  c.height = sc.H
  c.getContext('2d').putImageData(out, 0, 0)
  const blob = await new Promise((ok) => c.toBlob(ok, png ? 'image/png' : 'image/jpeg', 0.92))
  c.width = c.height = 0
  if (!blob) throw new Error(L('Gambar mockup tidak bisa dibuat (memori kurang?).', 'The mockup image could not be made (out of memory?).'))
  return blob
}

/** the file name of a mockup for the print saved at `path`: name_mockup_depan.jpg */
export function mockPathOf(path, tag, ext) {
  const e = /\.[^.\\/]*$/.exec(path)
  return `${e ? path.slice(0, e.index) : path}_mockup_${tag}.${ext}`
}

/**
 * The mockup of a print with the studio's settings `m`, as an export saves it with the
 * print: `print` = the print as it looks over a shirt of colour `shirt` (hex; the shirt
 * of the mockup is that colour too), `cm` = its size {w, h} in cm, `lpi` its halftone.
 * {blob, ext, tag}: tag depan | belakang | foto, after the garment's id but for the
 * T-shirt: croptop_depan (for the file name).
 */
export async function renderMockup(m, print, shirt, cm, lpi) {
  const kaos = m.src !== 'foto' || !m.photo
  const png = m.format === 'png' || (kaos && m.bg === 'transparan')
  const blob = await renderFile(m, { canvas: print, shirt }, cm, shirt, png, lpi)
  return { blob, ext: png ? 'png' : 'jpg', tag: mockTag(m) }
}

/** the mockup's part of its file name: depan | belakang | foto (the T-shirt), croptop_depan */
function mockTag(m) {
  if (m.src === 'foto' && m.photo) return L('foto', 'photo')
  const side = m.side === 'depan' ? L('depan', 'front') : L('belakang', 'back')
  return GARMENTS[m.garment] && m.garment !== 'kaos' ? `${m.garment}_${side}` : side
}

/** save a mockup (desktop: at `path`; web: offered as the download named like it) */
export async function saveMockFile(path, blob) {
  return WEB ? invoke('save_image', { path, blob }) : invoke('save_image', { path, b64: await blobB64(blob) })
}

export default function MockupStudio({ print, res, shirt, lpi, busy, mock, setMock, onShirt, name, flash, setErr }) {
  const wrap = useRef(null)
  const cv = useRef(null)
  const [box, setBox] = useState(null) // {cw, ch, dpr}: the view in css px
  const [good, setGood] = useState(null) // {canvas, shirt}: the last complete print
  const [saving, setSaving] = useState(false)
  const [hover, setHover] = useState(false)
  const [info, setInfo] = useState(null) // what the chip says (the place while dragging)
  const [cloth, setCloth] = useState(null) // the photo's cloth colour under the print
  const [real, setReal] = useState({}) // 'garment|side' -> the realistic garment's maps, or 'fail'
  const [tplTick, setTplTick] = useState(0) // a background template finished loading
  const live = useRef(null) // the place while dragging: {at} | {pp}
  const gest = useRef(null)
  const pts = useRef(new Map())
  const C = useRef({}) // caches: scene, print layer, photo reference, frame buffer
  const raf = useRef(0)
  const st = useRef({})
  st.current = { mock, shirt, good, res, box, hover, lpi, real }

  // a render in progress keeps the last complete print on the shirt; a print is tagged
  // with the shirt colour it was made for when it arrives (not when the colour changes)
  useEffect(() => {
    if (!print) setGood(null)
    else if (!busy) setGood((g) => (g && g.canvas === print ? g : { canvas: print, shirt }))
  }, [print, busy])

  useEffect(() => {
    const el = wrap.current
    if (!el) return undefined
    const ro = new ResizeObserver(() => {
      const r = el.getBoundingClientRect()
      setBox({ cw: Math.max(1, Math.round(r.width)), ch: Math.max(1, Math.round(r.height)), dpr: window.devicePixelRatio || 1 })
    })
    ro.observe(el)
    return () => ro.disconnect()
  }, [])

  const pr = res && res.width_cm > 0 ? { w: res.width_cm, h: res.height_cm } : null
  const kaos = mock.src !== 'foto' || !mock.photo
  const gid = GARMENTS[mock.garment] ? mock.garment : 'kaos'
  const gar = GARMENTS[gid]
  const wantReal = kaos && (mock.look !== 'gambar' || !gar.drawn)
  const realKey = `${gid}|${mock.side}`
  const realNow = wantReal ? real[realKey] : undefined // maps | 'fail' | undefined (loading)

  // the realistic garment's maps, once per garment and side (the drawn shirt shows meanwhile)
  useEffect(() => {
    if (!wantReal || real[realKey]) return undefined
    let on = true
    const [g, side] = realKey.split('|')
    loadGarment3d(g, side).then(
      (maps) => on && setReal((r) => ({ ...r, [realKey]: maps })),
      () => on && setReal((r) => ({ ...r, [realKey]: 'fail' })),
    )
    return () => {
      on = false
    }
  }, [wantReal, realKey, real])

  // a background template, once loaded, is drawn (meanwhile the light grey)
  useEffect(() => {
    if (!BG_TEMPLATES.some((t) => t[0] === mock.bg)) return undefined
    let on = true
    templateReady(mock.bg).then(
      () => on && setTplTick((t) => t + 1),
      () => {},
    )
    return () => {
      on = false
    }
  }, [mock.bg])

  // ---------------------------------------------------------------- drawing
  const draw = () => {
    raf.current = 0
    const { mock: m0, shirt: sh, good: gd, res: rs, box: bx, hover: hv, lpi: lp, real: rl } = st.current
    const c = cv.current
    if (!c || !bx) return
    const m = live.current ? { ...m0, ...live.current } : m0
    const scale = Math.min(bx.dpr, Math.sqrt(MAX_VIEW_PX / (bx.cw * bx.ch)))
    const W = Math.max(1, Math.round(bx.cw * scale))
    const H = Math.max(1, Math.round(bx.ch * scale))
    if (c.width !== W || c.height !== H) {
      c.width = W
      c.height = H
    }
    c.style.width = `${bx.cw}px`
    c.style.height = `${bx.ch}px`
    const K = C.current
    const foto = m.src === 'foto' && m.photo
    const g = GARMENTS[m.garment] ? m.garment : 'kaos'
    const mp = rl[`${g}|${m.side}`]
    const maps = !foto && (m.look !== 'gambar' || !GARMENTS[g].drawn) && mp && mp !== 'fail' ? mp : null
    const size = sizeOf(maps ? m : { ...m, garment: 'kaos' }) // the drawn shirt is a T-shirt
    const sk = foto
      ? `foto|${W}x${H}|${m.photo.id}|${m.fold}`
      : maps
        ? `real|${W}x${H}|${g}|${m.side}|${size}|${sh}|${bgKey(m)}`
        : `kaos|${W}x${H}|${m.side}|${size}|${sh}|${bgKey(m)}|${m.fold}`
    if (K.sk !== sk) {
      if (maps) {
        // the maps at the view's size: made again only for another garment, side or view size
        const n = Math.min(W, H)
        const rk = `${g}|${m.side}|${n}`
        if (K.rmKey !== rk) {
          K.rm = null // the old ones can go before the new ones are made
          K.rm = realMaps(maps, n)
          K.rmKey = rk
        }
        K.sc = realScene(K.rm, maps, W, H, { garment: g, side: m.side, size, shirt: sh, bg: bgOf(m) })
      } else {
        K.sc = foto ? photoScene(m.photo.img, W, H, { fold: m.fold }) : kaosScene(W, H, { side: m.side, size, shirt: sh, bg: bgOf(m), fold: m.fold })
      }
      K.sk = sk
      K.refKey = null
    }
    const sc = K.sc
    const p = rs && rs.width_cm > 0 ? { w: rs.width_cm, h: rs.height_cm } : null
    let rect = null
    let lay = null
    if (gd && p) {
      rect = rectOf(sc, m, p)
      const per = periodOf(gd.canvas, p, lp)
      const lk = `${idOf(gd.canvas)}|${gd.shirt}|${Math.round(rect.w)}x${Math.round(rect.h)}|${per.toFixed(3)}`
      // while a finger / the mouse is sizing it, the last layer is stretched; exact again after
      if (K.lk !== lk && !(gest.current && K.lay && K.layCanvas === gd.canvas)) {
        K.lay = printLayer(gd.canvas, hexRgb8(gd.shirt), rect.w, rect.h, per)
        K.lk = lk
        K.layCanvas = gd.canvas
      }
      lay = K.lay
      if (sc.kind === 'foto') {
        const rk = `${sk}|${Math.round(rect.x)},${Math.round(rect.y)},${Math.round(rect.w)}`
        if (K.refKey !== rk && !gest.current) {
          K.ref = photoRef(sc, rect)
          K.refKey = rk
          const col = photoColour(sc, rect)
          setCloth(col)
        }
      }
    }
    if (!K.out || K.out.width !== W || K.out.height !== H) K.out = new ImageData(W, H)
    compose(sc, lay, rect || { x: 0, y: 0, w: 0, h: 0 }, K.out.data, K.ref)
    const ctx = c.getContext('2d')
    ctx.putImageData(K.out, 0, 0)
    K.rect = rect
    // guides (on screen only): the print's box, the middle of the shirt, the size handle
    if (rect) {
      const accent = getComputedStyle(c).getPropertyValue('--accent').trim() || '#e5484d'
      const u = scale
      const g = gest.current
      if (hv || g) {
        ctx.save()
        ctx.setLineDash([5 * u, 4 * u])
        ctx.lineWidth = 1.2 * u
        ctx.strokeStyle = accent
        ctx.strokeRect(Math.round(rect.x) + 0.5, Math.round(rect.y) + 0.5, Math.round(rect.w), Math.round(rect.h))
        if (sc.kind === 'kaos' && g && Math.abs(rect.pos.x) < 1e-6) {
          ctx.globalAlpha = 0.8
          ctx.beginPath()
          ctx.moveTo(Math.round(sc.m.ox) + 0.5, sc.m.oy + sc.S.fd * 0.3 * sc.m.k)
          ctx.lineTo(Math.round(sc.m.ox) + 0.5, sc.m.oy + sc.S.Lb * sc.m.k)
          ctx.stroke()
        }
        ctx.restore()
      }
      if (sc.kind === 'foto') {
        ctx.save()
        ctx.fillStyle = '#fff'
        ctx.strokeStyle = accent
        ctx.lineWidth = 2 * u
        ctx.beginPath()
        ctx.arc(rect.x + rect.w, rect.y + rect.h, 7 * u, 0, Math.PI * 2)
        ctx.fill()
        ctx.stroke()
        ctx.restore()
      }
      setInfo(sc.kind === 'kaos' ? { x: rect.pos.x, y: rect.pos.y - (m.side === 'depan' ? sc.S.fd : sc.S.bd), W: sc.S.W } : { w: m.pp.w })
    } else setInfo(null)
  }
  const redraw = () => {
    if (!raf.current) raf.current = requestAnimationFrame(draw)
  }
  useEffect(redraw, [mock, shirt, good, res, box, hover, lpi, real, tplTick])
  useEffect(() => () => cancelAnimationFrame(raf.current), [])

  // ---------------------------------------------------------------- moving / sizing the print
  const at = (e) => {
    const r = cv.current.getBoundingClientRect()
    const s = cv.current.width / r.width
    return [(e.clientX - r.left) * s, (e.clientY - r.top) * s]
  }
  const inRect = ([x, y], r, pad = 0) => r && x >= r.x - pad && x <= r.x + r.w + pad && y >= r.y - pad && y <= r.y + r.h + pad
  const place = () => {
    const m = st.current.mock
    const sc = C.current.sc
    if (m.src === 'foto' && m.photo) return { pp: { ...m.pp } }
    const r = C.current.rect
    return { at: { ...m.at, [m.side]: { x: r ? r.pos.x : 0, y: r ? r.pos.y : (sc?.S.fd || 9.5) + 7 } } }
  }
  const commit = () => {
    if (live.current) {
      const l = live.current
      live.current = null
      setMock((mk) => ({ ...mk, ...l }))
    }
    redraw()
  }
  const down = (e) => {
    if (!C.current.rect || e.button > 0) return
    const p = at(e)
    pts.current.set(e.pointerId, p)
    try {
      wrap.current.setPointerCapture(e.pointerId)
    } catch (_) {}
    const sc = C.current.sc
    const r = C.current.rect
    const foto = sc?.kind === 'foto'
    if (pts.current.size === 2 && foto) {
      const [a, b] = [...pts.current.values()]
      gest.current = { kind: 'pinch', d0: Math.hypot(a[0] - b[0], a[1] - b[1]) || 1, start: place().pp }
      return
    }
    if (pts.current.size > 1) return
    const u = cv.current.width / cv.current.getBoundingClientRect().width
    const onHandle = foto && Math.hypot(p[0] - (r.x + r.w), p[1] - (r.y + r.h)) < 14 * u
    gest.current = { kind: onHandle ? 'size' : 'move', p0: p, start: place() }
    e.preventDefault()
  }
  const move = (e) => {
    const p = at(e)
    const g = gest.current
    if (!g) {
      if (e.pointerType === 'mouse') {
        const h = inRect(p, C.current.rect, 4)
        if (h !== st.current.hover) setHover(h)
      }
      return
    }
    if (!pts.current.has(e.pointerId)) return
    pts.current.set(e.pointerId, p)
    const sc = C.current.sc
    if (g.kind === 'pinch') {
      const [a, b] = [...pts.current.values()]
      const d = Math.hypot(a[0] - b[0], a[1] - b[1])
      live.current = { pp: { ...g.start, w: Math.min(1.5, Math.max(0.03, (g.start.w * d) / g.d0)) } }
    } else if (sc.kind === 'foto') {
      const dx = (p[0] - g.p0[0]) / sc.img.dw
      const dy = (p[1] - g.p0[1]) / sc.img.dh
      const s = g.start.pp
      live.current = g.kind === 'size' ? { pp: { ...s, w: Math.min(1.5, Math.max(0.03, s.w + 2 * dx)) } } : { pp: { ...s, cx: s.cx + dx, top: s.top + dy } }
    } else {
      const side = st.current.mock.side
      const s = g.start.at[side]
      let x = s.x + (p[0] - g.p0[0]) / sc.m.k
      const y = s.y + (p[1] - g.p0[1]) / sc.m.k
      if (Math.abs(x) < SNAP_CM) x = 0
      live.current = { at: { ...g.start.at, [side]: { x, y } } }
    }
    redraw()
  }
  const up = (e) => {
    pts.current.delete(e.pointerId)
    if (!gest.current) return
    if (gest.current.kind === 'pinch' && pts.current.size === 1) {
      // one finger stays: it moves on from here
      const p = [...pts.current.values()][0]
      const pp = live.current?.pp || st.current.mock.pp
      commit()
      gest.current = { kind: 'move', p0: p, start: { pp: { ...pp } } }
      return
    }
    if (pts.current.size === 0) {
      gest.current = null
      commit()
    }
  }
  const wheel = (e) => {
    const m = st.current.mock
    if (!(m.src === 'foto' && m.photo) || !C.current.rect) return
    e.preventDefault()
    const f = Math.exp(-e.deltaY * 0.0015)
    setMock((mk) => ({ ...mk, pp: { ...mk.pp, w: Math.min(1.5, Math.max(0.03, mk.pp.w * f)) } }))
  }
  useEffect(() => {
    const el = wrap.current
    if (!el) return undefined
    el.addEventListener('wheel', wheel, { passive: false })
    return () => el.removeEventListener('wheel', wheel)
  }, [])

  // ---------------------------------------------------------------- photo, save
  // a picture of the user: the shirt photo (field photo, src foto) or the background
  // (field bgImg, bg gambar); kept for the next session (idb.js)
  const pickImage = (field) => {
    const input = document.createElement('input')
    input.type = 'file'
    input.accept = 'image/*'
    input.style.display = 'none'
    input.addEventListener('cancel', () => input.remove())
    input.addEventListener('change', () => {
      const f = input.files?.[0]
      input.remove()
      if (!f) return
      loadPhoto(f).then((ph) => {
        if (!ph) return setErr(L('Gambar ini tidak bisa dibuka. Pakai JPG atau PNG.', 'This picture cannot be opened. Use a JPG or PNG.'))
        idbSet(field === 'photo' ? 'mock-photo' : 'mock-bg', { blob: f, name: f.name })
        setMock((mk) => {
          if (mk[field]?.url) URL.revokeObjectURL(mk[field].url)
          const pick = field === 'photo' ? { src: 'foto' } : { bg: 'gambar' }
          return { ...mk, ...pick, [field]: { ...ph, name: f.name, id: ++photoSeq } }
        })
      })
    })
    document.body.appendChild(input)
    input.click()
  }
  const pickPhoto = () => pickImage('photo')
  const setBg = (v) => {
    if (v === 'gambar' && !mock.bgImg) pickImage('bgImg')
    else setMock((mk) => ({ ...mk, bg: v }))
  }
  const setSrc = (v) => {
    if (v === 'foto' && !mock.photo) pickPhoto()
    else setMock((mk) => ({ ...mk, src: v }))
  }
  const png = mock.format === 'png' || (kaos && mock.bg === 'transparan')
  const latarName = (() => {
    const b = [...BG_LIGHTS, ...BG_TEMPLATES].find((x) => x[0] === mock.bg)
    if (b) return L(b[1], b[2])
    return mock.bg === 'warna' ? `${L('warna', 'colour')} ${mock.bgColor}` : L('gambar sendiri', 'own picture')
  })()
  const isDefault = JSON.stringify(pickMock(mock)) === JSON.stringify(pickMock(MOCK_DEFAULTS))
  const saveIt = async () => {
    if (!good || !pr) return
    const ext = png ? 'png' : 'jpg'
    const base = String(name || 'desain').replace(/\.[^.]+$/, '')
    const p = await save({ defaultPath: `${base}_mockup_${mockTag(mock)}.${ext}`, filters: [{ name: ext.toUpperCase(), extensions: png ? ['png'] : ['jpg', 'jpeg'] }] })
    if (!p) return
    setSaving(true)
    try {
      await new Promise((r) => setTimeout(r, 40)) // the button shows "saving" first
      const blob = await renderFile(mock, good, pr, shirt, png, lpi)
      const out = await saveMockFile(p, blob)
      flash(L(`Mockup tersimpan: ${out || p}`, `Mockup saved: ${out || p}`))
    } catch (e) {
      setErr(String(e?.message || e))
    } finally {
      setSaving(false)
    }
  }

  // ---------------------------------------------------------------- the bar
  const side = mock.side
  const places = placesOf(gid, side)
  const cur = mock.at[side]
  const curId = cur?.id ? (places.some((p) => p[0] === cur.id) ? cur.id : places[0][0]) : ''
  const size = sizeOf(mock)
  const shape = shapeOf(gid, size)
  const garName = L(gar.idn, gar.en)
  // another garment keeps the size when it has it, else takes its own usual size
  const setGarment = (v) => setMock((mk) => ({ ...mk, garment: v, size: sizeOf({ ...mk, garment: v }) }))
  const clothHex = cloth ? clothShirt(cloth) : null
  const shirtLab = lab(hexRgb8(shirt))
  const clothOff = !kaos && cloth && good && Math.hypot(...lab(hexRgb8(clothHex)).map((v, i) => v - shirtLab[i])) > 14
  const wide = kaos && pr && pr.w > shape.W - 4
  // past the hem: the print's bottom below the garment's (a crop top is short), or on a rib waistband
  const bottom = kaos && pr && info && Number.isFinite(info.y) ? info.y + (side === 'depan' ? shape.fd : shape.bd) + pr.h : NaN
  const long = bottom > shape.Lb - (gar.band || 1)
  // a hoodie's front pocket; a zip hoodie's zip down the middle
  const onPocket = !long && side === 'depan' && gar.pocket > 0 && bottom > shape.Lb - gar.pocket
  const onZip = kaos && side === 'depan' && gar.zip > 0 && pr && info && Number.isFinite(info.x) && Math.abs(info.x) < pr.w / 2 + gar.zip
  return (
    <div className="mockstudio">
      <div className="toolbar sub mockbar">
        <Icon name="shirt" />
        <Seg value={kaos ? 'kaos' : 'foto'} onChange={setSrc} options={[['kaos', L('Pakaian', 'Garment')], ['foto', L('Foto sendiri', 'Own photo')]]} />
        {kaos ? (
          <>
            <select className="mockgar" value={gid} title={`${L('Jenis pakaian', 'Garment')}: ${garName}`} aria-label={L('Jenis pakaian', 'Garment')} onChange={(e) => setGarment(e.target.value)}>
              {GARMENT_IDS.map((id) => <option key={id} value={id} title={L(GARMENTS[id].idn, GARMENTS[id].en)}>{L(...GARMENTS[id].short)}</option>)}
            </select>
            <Seg value={side} onChange={(v) => setMock((mk) => ({ ...mk, side: v }))} options={[['depan', L('Depan', 'Front')], ['belakang', L('Belakang', 'Back')]]} />
            <select className="mocksz" value={size} title={L(`Ukuran ${gar.idn.toLowerCase()} (lebar dada × panjang badan)`, `${gar.en} size (chest width × body length)`)} onChange={(e) => setMock((mk) => ({ ...mk, size: e.target.value }))}>
              {gar.sizes.map(([n, w, l]) => <option key={n} value={n}>{n} · {w}×{l} cm</option>)}
            </select>
            <select value={curId} title={L('Posisi cetakan; geser di gambar untuk posisi lain', 'Where the print goes; drag it on the picture for another place')}
              onChange={(e) => setMock((mk) => ({ ...mk, at: { ...mk.at, [side]: { id: e.target.value } } }))}>
              {places.map(([id, , , idn, en]) => <option key={id} value={id}>{L(idn, en)}</option>)}
              {!cur?.id && <option value="">{L('Digeser sendiri', 'Moved by hand')}</option>}
            </select>
            <span className="swatches" role="group" aria-label={L('Warna pakaian', 'Garment colour')}>
              {SWATCHES.map(([h, idn, en]) => (
                <button key={h} type="button" className={h === shirt.toLowerCase() ? 'sw on' : 'sw'} style={{ background: h }} title={L(`${gar.short[0]} ${idn.toLowerCase()} (hasil cetak dibuat ulang)`, `${en} ${gar.short[1].replace(/^(?!T-)./, (c) => c.toLowerCase())} (the print is made again)`)} onClick={() => onShirt(h)} />
              ))}
            </span>
          </>
        ) : (
          <>
            <button className="btn" type="button" onClick={pickPhoto}><Icon name="image" /><span>{L('Ganti foto…', 'Other photo…')}</span></button>
            <span className="small">{L('Ukuran', 'Size')}</span>
            <input type="range" className="mocksize" min="3" max="120" value={Math.round(mock.pp.w * 100)}
              onChange={(e) => setMock((mk) => ({ ...mk, pp: { ...mk.pp, w: Number(e.target.value) / 100 } }))} />
            {clothOff && (
              <button className="btn" type="button" onClick={() => onShirt(clothHex)}
                title={L('Hasil cetak dibuat untuk warna kaos di pengaturan; kaos di foto berwarna lain. Klik untuk membuat hasil cetak untuk warna kaos di foto.', 'The print is made for the shirt colour in the settings; the shirt in the photo has another colour. Click to make the print for the colour in the photo.')}>
                <span className="sw" style={{ background: clothHex }} /><span>{L('Pakai warna kaos di foto', 'Use the photo’s shirt colour')}</span>
              </button>
            )}
          </>
        )}
        <Menu icon="eye" title={L('Tampilan mockup', 'Mockup look')} align="right">
          {kaos && gar.drawn && (<>
            <p className="menuhead">{L('Kaos', 'Shirt')}</p>
            <div className="menuseg">
              <Seg value={mock.look === 'gambar' ? 'gambar' : 'real'} onChange={(v) => setMock((mk) => ({ ...mk, look: v }))} options={[['real', L('Realistis (3D)', 'Realistic (3D)')], ['gambar', L('Gambar', 'Drawn')]]} />
            </div>
          </>)}
          {!wantReal && (<>
            <p className="menuhead">{L('Lipatan kain', 'Cloth folds')} · {Math.round(mock.fold * 100)} %</p>
            <div className="menuseg">
              <input type="range" min="0" max="100" value={Math.round(mock.fold * 100)} style={{ width: '100%' }}
                onChange={(e) => setMock((mk) => ({ ...mk, fold: Number(e.target.value) / 100 }))} />
            </div>
          </>)}
          {kaos && (<>
            <p className="menuhead">{L('Latar', 'Background')} · {latarName}</p>
            <div className="bgpick" role="group" aria-label={L('Latar', 'Background')}>
              {BG_LIGHTS.map(([id, idn, en, css]) => (
                <button key={id} type="button" className={mock.bg === id ? 'bgsw on' : 'bgsw'} style={{ background: css }} title={L(idn, en)} aria-label={L(idn, en)} aria-pressed={mock.bg === id} onClick={() => setBg(id)} />
              ))}
              {BG_TEMPLATES.map(([id, idn, en, url]) => (
                <button key={id} type="button" className={mock.bg === id ? 'bgsw on' : 'bgsw'} style={{ backgroundImage: `url("${url}")` }} title={L(idn, en)} aria-label={L(idn, en)} aria-pressed={mock.bg === id} onClick={() => setBg(id)} />
              ))}
            </div>
            <div className="bgrow">
              <label className={mock.bg === 'warna' ? 'bgcol on' : 'bgcol'} title={L('Latar satu warna pilihan sendiri', 'A plain background in a colour of your choice')}>
                <input type="color" value={mock.bgColor} onClick={() => mock.bg !== 'warna' && setBg('warna')} onChange={(e) => setMock((mk) => ({ ...mk, bg: 'warna', bgColor: e.target.value }))} />
                <span>{L('Warna', 'Colour')}</span>
              </label>
              <button type="button" className={mock.bg === 'gambar' ? 'btn bgimg on' : 'btn bgimg'} title={L('Foto atau gambar Anda sendiri sebagai latar (meja, lantai, kain…)', 'Your own photo or picture as the background (a table, floor, cloth…)')}
                onClick={() => (mock.bgImg && mock.bg !== 'gambar' ? setBg('gambar') : pickImage('bgImg'))}>
                {mock.bgImg?.url ? <span className="bgthumb" style={{ backgroundImage: `url("${mock.bgImg.url}")` }} /> : <Icon name="image" />}
                <span>{mock.bgImg && mock.bg === 'gambar' ? L('Ganti gambar…', 'Other picture…') : mock.bgImg ? L('Gambar sendiri', 'Own picture') : L('Gambar sendiri…', 'Own picture…')}</span>
              </button>
            </div>
          </>)}
          <p className="menuhead">{L('Simpan sebagai', 'Save as')}</p>
          <div className="menuseg">
            <Seg value={png ? 'png' : 'jpg'} onChange={(v) => setMock((mk) => ({ ...mk, format: v, bg: v === 'jpg' && mk.bg === 'transparan' ? 'terang' : mk.bg }))} options={[['jpg', 'JPG'], ['png', 'PNG']]} />
          </div>
          <div className="menuseg">
            <button type="button" className="btn" data-close disabled={isDefault} onClick={() => setMock(resetMock)}
              title={L('Semua pengaturan mockup kembali ke bawaan: kaos 3D, depan, ukuran L, di tengah, latar abu-abu terang, JPG. Pengaturan Anda dipakai juga untuk mockup yang ikut tersimpan saat export.', 'Every mockup setting back to the default: 3D shirt, front, size L, centred, light grey background, JPG. Your settings are also used for the mockup saved with an export.')}>
              <Icon name="reset" /><span>{L('Kembali ke bawaan', 'Back to defaults')}</span>
            </button>
          </div>
          <p className="menunote wrap">{kaos
            ? (wantReal
              ? L(`${gar.idn} ${EXPORT_KAOS} × ${EXPORT_KAOS} px, dirender dari pakaian 3D (ukuran ${gar.ref}; ukuran lain: cetakan diskalakan menurut lebar dada). Cetakan mengikuti lipatan dan cahaya kain. Titik halftone dicampur seperti dilihat mata, jadi warna di mockup tidak turun.`, `${gar.en} ${EXPORT_KAOS} × ${EXPORT_KAOS} px, rendered from a 3D garment (size ${gar.ref}; other sizes: the print is scaled by the chest width). The print follows the folds and light of the cloth. Halftone dots are mixed as the eye mixes them, so the colours in the mockup do not drop.`)
              : L(`Kaos ${EXPORT_KAOS} × ${EXPORT_KAOS} px. Titik halftone dicampur seperti dilihat mata, jadi warna di mockup tidak turun.`, `Shirt ${EXPORT_KAOS} × ${EXPORT_KAOS} px. Halftone dots are mixed as the eye mixes them, so the colours in the mockup do not drop.`))
            : L('Ukuran foto aslinya (paling besar 3600 px). Lipatan dan bayangan diambil dari foto.', 'The photo’s own size (at most 3600 px). Folds and shading come from the photo.')}</p>
        </Menu>
        <Help text={kaos
          ? L('Mockup memakai hasil cetak yang sebenarnya, dalam ukuran cm aslinya di pakaian dan ukuran yang dipilih (kaos, crop top wanita, lekbong, kaos lengan panjang, crewneck, hoodie, jaket zipper). Geser cetakan di gambar (dekat garis tengah otomatis menempel ke tengah). Ganti warna pakaian = hasil cetak dibuat ulang untuk warna itu.', 'The mockup uses the actual print, at its real size in cm on the chosen garment and size (T-shirt, women’s crop top, tank top, long-sleeve T-shirt, crewneck, hoodie, zip-up hoodie). Drag the print on the picture (near the middle it snaps to the centre). Another garment colour = the print is made again for that colour.')
          : L('Foto kaos polos milik Anda (tampak depan, rata). Geser cetakan; ubah ukurannya dengan titik di sudut, cubit dua jari, atau roda mouse. Lipatan dan bayangan kain di foto ikut ke cetakan.', 'Your own photo of a blank shirt (front, flat). Drag the print; size it with the corner dot, two fingers, or the mouse wheel. The folds and shading of the cloth in the photo carry over to the print.')} />
        <span className="grow" />
        <span className="mocksave">
          <button className="btn primary" type="button" disabled={!good || !pr || saving} onClick={saveIt}>
            <Icon name="download" /><span>{saving ? L('Menyimpan…', 'Saving…') : <>{L('Simpan', 'Save')}<span className="wideonly"> mockup</span></>}</span>
          </button>
        </span>
      </div>
      <div className={`viewer canvas mockview${hover ? ' over' : ''}`} ref={wrap} onPointerDown={down} onPointerMove={move} onPointerUp={up} onPointerCancel={up}
        onPointerLeave={(e) => e.pointerType === 'mouse' && !gest.current && hover && setHover(false)}>
        <canvas ref={cv} />
        {good && pr && info && (
          <span className="mockinfo">
            {fmt(pr.w)} × {fmt(pr.h)} cm
            {kaos ? (
              <><span className="wideonly"> · {garName.toLowerCase()} {size} ({L('lebar', 'width')} {info.W} cm)</span> · {Math.abs(info.x) < 0.05 ? L('tengah', 'centred') : `${fmt(Math.abs(info.x))} cm ${L('dari tengah', 'off centre')}`} · {fmt(info.y)} cm {L('di bawah kerah', 'below the collar')}</>
            ) : (
              <> · {L('foto sendiri: ukuran diatur manual', 'own photo: size set by hand')}</>
            )}
            {wide && <b className="warnc"> · {L('lebih lebar dari pakaian', 'wider than the garment')}</b>}
            {long && <b className="warnc"> · {gar.band ? L('masuk ke rib bawah', 'onto the waistband') : L('melewati bawah pakaian', 'past the hem')}</b>}
            {onPocket && <b className="warnc"> · {L('kena kantong', 'onto the pocket')}</b>}
            {onZip && <b className="warnc"> · {L('kena zipper', 'across the zip')}</b>}
          </span>
        )}
        {busy ? <span className="mockbusy">{L('Hasil cetak dibuat…', 'Making the print…')}</span>
          : wantReal && !realNow ? <span className="mockbusy">{L(`Memuat ${gar.idn.toLowerCase()} 3D…`, `Loading the 3D ${gar.en.toLowerCase()}…`)}</span>
            : wantReal && realNow === 'fail' ? <span className="mocknote">{L(`${gar.idn} 3D tidak bisa dimuat; memakai kaos gambar.`, `The 3D ${gar.en.toLowerCase()} could not be loaded; using the drawn shirt.`)}</span> : null}
        {!good && !busy && (
          <span className="mockempty">{L('Buka desain dulu: mockup memakai hasil cetaknya.', 'Open a design first: the mockup uses its print.')}</span>
        )}
      </div>
    </div>
  )
}
