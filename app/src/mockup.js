// The mockup studio's renderer: the print on a T-shirt drawn here (front / back, no photo
// or artwork of anyone else) or on the user's own photo of a blank shirt.
//
// Colour: the print comes from the result preview (`overview`), whose RGBA blended on
// sRGB values over the shirt colour is the light mix of dots and shirt (light.rs,
// `seen_over`). Here it is split into the light of the ink, I = M - (1 - a) S (linear,
// M = that mix, S = the shirt), and the share of shirt that shows through, T = 1 - a;
// both are averaged in linear light when the print is made smaller, so the dots mix as
// the eye mixes them and the colours do not drop (an sRGB shrink makes halftones darker).
// Each mockup pixel is then  I * shade + (1 - T) * sheen + T * fabric  in linear light:
// the ink takes the folds of the fabric, and the fabric (drawn, or the photo) shows
// through between the dots.

// ---------------------------------------------------------------- colour
const LIN = new Float32Array(256)
for (let i = 0; i < 256; i++) {
  const v = i / 255
  LIN[i] = v <= 0.04045 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4
}
const FINE = 4096 // sRGB value (0..1, fine steps) -> linear
const LIN_F = new Float32Array(FINE + 1)
for (let i = 0; i <= FINE; i++) {
  const v = i / FINE
  LIN_F[i] = v <= 0.04045 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4
}
const ENC = new Uint8ClampedArray(FINE + 1) // linear (0..1, fine steps) -> sRGB 0..255
for (let i = 0; i <= FINE; i++) {
  const v = i / FINE
  ENC[i] = Math.round(255 * (v <= 0.0031308 ? v * 12.92 : 1.055 * v ** (1 / 2.4) - 0.055))
}
const enc = (v) => ENC[v <= 0 ? 0 : v >= 1 ? FINE : (v * FINE + 0.5) | 0]
const linF = (v) => LIN_F[v <= 0 ? 0 : v >= 1 ? FINE : (v * FINE + 0.5) | 0]
export const hexRgb8 = (h) => [1, 3, 5].map((i) => parseInt(String(h).slice(i, i + 2), 16) || 0)
const lum = (r, g, b) => 0.2126 * r + 0.7152 * g + 0.0722 * b

// ---------------------------------------------------------------- shirt sizes and places
/** [name, chest width cm (laid flat), body length cm]: a common chart for cotton tees */
export const KAOS_SIZES = [
  ['S', 46, 66],
  ['M', 49, 69],
  ['L', 52, 72],
  ['XL', 55, 74],
  ['XXL', 58, 76],
  ['3XL', 61, 78],
]

/** where the print goes: x = its centre from the middle of the shirt (cm, + = right in the
 *  picture, the wearer's left), y = its top below the collar seam (cm) */
export const PLACES = {
  depan: [
    ['tengah', 0, 7, 'Dada tengah', 'Centre chest'],
    ['kiri', 1, 5, 'Dada kiri', 'Left chest'],
    ['kanan', -1, 5, 'Dada kanan', 'Right chest'],
  ],
  belakang: [
    ['atas', 0, 4, 'Punggung atas', 'Upper back'],
    ['tengah', 0, 9, 'Punggung tengah', 'Full back'],
  ],
}

/** hoodies (pullover and zip-up): [name, chest width cm (laid flat), body length cm] */
const HOODIE_SIZES = [
  ['S', 52, 66],
  ['M', 55, 68],
  ['L', 58, 70],
  ['XL', 61, 72],
  ['XXL', 64, 74],
]
const HOODIE_PLACES = {
  depan: [
    ['tengah', 0, 7, 'Dada tengah', 'Centre chest'],
    ['kiri', 1, 5, 'Dada kiri', 'Left chest'],
    ['kanan', -1, 5, 'Dada kanan', 'Right chest'],
  ],
  belakang: [
    ['atas', 0, 5, 'Punggung atas', 'Upper back'],
    ['tengah', 0, 10, 'Punggung tengah', 'Full back'],
  ],
}

/**
 * The clothes of the mockup studio, by id: names (Indonesian, English; `short` for the
 * picker), sizes [name, chest width cm (laid flat),
 * body length cm], `ref` the size its 3D model was made in (tools/mockup/kaos3d.py and
 * pakaian3d.py), `neck` its front and back neck drop at that size (cm), `band` the rib
 * waistband at the bottom where no print goes (cm), `pocket` the top of a front pocket above
 * the hem (cm), `zip` half the width of a front zip (cm) and the places of a print on each
 * side (as in PLACES: y below the neck seam). Only the T-shirt can also be drawn (`drawn`,
 * the look 'gambar').
 */
export const GARMENTS = {
  kaos: { idn: 'Kaos', en: 'T-shirt', short: ['Kaos', 'T-shirt'], sizes: KAOS_SIZES, ref: 'L', drawn: true, places: PLACES },
  croptop: {
    idn: 'Crop top wanita',
    en: 'Women’s crop top',
    short: ['Crop top', 'Crop top'],
    sizes: [
      ['S', 42, 40],
      ['M', 45, 42],
      ['L', 48, 44],
      ['XL', 51, 46],
    ],
    ref: 'M',
    neck: { fd: 8.8, bd: 2.0 },
    places: {
      depan: [
        ['tengah', 0, 5, 'Dada tengah', 'Centre chest'],
        ['kiri', 1, 4, 'Dada kiri', 'Left chest'],
        ['kanan', -1, 4, 'Dada kanan', 'Right chest'],
      ],
      belakang: [
        ['atas', 0, 3, 'Punggung atas', 'Upper back'],
        ['tengah', 0, 6, 'Punggung tengah', 'Full back'],
      ],
    },
  },
  lekbong: {
    idn: 'Lekbong (tanpa lengan)',
    en: 'Tank top (sleeveless)',
    short: ['Lekbong', 'Tank top'],
    sizes: [
      ['S', 46, 68],
      ['M', 49, 71],
      ['L', 52, 74],
      ['XL', 55, 76],
      ['XXL', 58, 78],
    ],
    ref: 'L',
    neck: { fd: 13.8, bd: 3.2 },
    places: {
      depan: [
        ['tengah', 0, 4, 'Dada tengah', 'Centre chest'],
        ['kiri', 1, 3, 'Dada kiri', 'Left chest'],
        ['kanan', -1, 3, 'Dada kanan', 'Right chest'],
      ],
      belakang: [
        ['atas', 0, 4, 'Punggung atas', 'Upper back'],
        ['tengah', 0, 8, 'Punggung tengah', 'Full back'],
      ],
    },
  },
  lengan: {
    idn: 'Kaos lengan panjang',
    en: 'Long-sleeve T-shirt',
    short: ['Longsleeve', 'Long sleeve'],
    sizes: KAOS_SIZES,
    ref: 'L',
    neck: { fd: 9.5, bd: 2.2 },
    places: PLACES,
  },
  crewneck: {
    idn: 'Crewneck (sweater)',
    en: 'Crewneck sweatshirt',
    short: ['Crewneck', 'Crewneck'],
    sizes: [
      ['S', 52, 65],
      ['M', 55, 67],
      ['L', 58, 69],
      ['XL', 61, 71],
      ['XXL', 64, 73],
    ],
    ref: 'L',
    neck: { fd: 8.4, bd: 2.4 },
    band: 7,
    places: {
      depan: [
        ['tengah', 0, 8, 'Dada tengah', 'Centre chest'],
        ['kiri', 1, 6, 'Dada kiri', 'Left chest'],
        ['kanan', -1, 6, 'Dada kanan', 'Right chest'],
      ],
      belakang: [
        ['atas', 0, 5, 'Punggung atas', 'Upper back'],
        ['tengah', 0, 10, 'Punggung tengah', 'Full back'],
      ],
    },
  },
  hoodie: {
    idn: 'Hoodie',
    en: 'Hoodie',
    short: ['Hoodie', 'Hoodie'],
    sizes: HOODIE_SIZES,
    ref: 'L',
    neck: { fd: 9.0, bd: 2.6 },
    band: 7,
    pocket: 27,
    places: HOODIE_PLACES,
  },
  zipper: {
    idn: 'Jaket zipper (hoodie)',
    en: 'Zip-up hoodie',
    short: ['Jaket zip', 'Zip hoodie'],
    sizes: HOODIE_SIZES,
    ref: 'L',
    neck: { fd: 9.0, bd: 2.6 },
    band: 7,
    pocket: 27,
    zip: 1.3,
    // the zip runs down the middle of the front: prints go on the chest beside it
    places: { depan: HOODIE_PLACES.depan.slice(1), belakang: HOODIE_PLACES.belakang },
  },
}
export const GARMENT_IDS = Object.keys(GARMENTS)
export const garmentOf = (id) => GARMENTS[id] || GARMENTS.kaos
/** the size of the studio's settings `m` on its garment (that garment's own size when it
 *  has no such size) */
export const sizeOf = (m) => {
  const g = garmentOf(m.garment)
  return g.sizes.some((z) => z[0] === m.size) ? m.size : g.ref
}
/** the places of a print on one side of a garment */
export const placesOf = (garment, side) => {
  const pl = garmentOf(garment).places
  return pl[side] || pl.depan
}

/** a garment's shape at a size (cm): {W, Lb, fd, bd} (the T-shirt: all of kaosShape) */
export function shapeOf(garment, sizeName) {
  const g = GARMENTS[garment]
  if (!g || g === GARMENTS.kaos) return kaosShape(sizeName)
  const row = (n) => g.sizes.find((z) => z[0] === n)
  const [, W, Lb] = row(sizeName) || row(g.ref)
  const grow = (W - row(g.ref)[1]) / 6 // as the T-shirt's neck grows with the size
  return { W, Lb, fd: g.neck.fd + grow * 0.3, bd: g.neck.bd }
}

/** the shirt's shape (cm; x from the middle, y down from the top of the shoulders at the
 *  neck): drawn from the chest width and length of a size */
export function kaosShape(sizeName) {
  const [, W, Lb] = KAOS_SIZES.find((z) => z[0] === sizeName) || KAOS_SIZES[2]
  const g = (W - 52) / 6 // grows with the size
  const nh = 9.2 + g * 0.4 // half the neck opening
  const fd = 9.5 + g * 0.3 // front neck drop
  const bd = 2.2 // back neck drop
  const rib = 2.1 // collar rib
  const sh = { x: W / 2 - 3, y: 4.6 } // shoulder point
  const ap = { x: W / 2, y: 24.5 + g * 0.9 } // armpit
  const th = (22 * Math.PI) / 180
  const sl = 19 + g * 0.6 // sleeve length (shoulder seam to hem)
  const ho = 16.2 + g * 0.6 // sleeve opening
  const te = { x: sh.x + sl * Math.cos(th), y: sh.y + sl * Math.sin(th) } // sleeve top end
  const he = { x: te.x - ho * Math.sin(th), y: te.y + ho * Math.cos(th) } // sleeve hem end
  return { W, Lb, nh, fd, bd, rib, sh, ap, th, te, he, sleeveW: ho }
}

/** the place of a preset in cm (centre x, top y) for a print w cm wide */
export function placeOf(side, id, shape, printW, garment = 'kaos') {
  const list = placesOf(garment, side)
  const p = list.find((q) => q[0] === id) || list[0]
  const neck = side === 'depan' ? shape.fd : shape.bd
  // chest logos: centre about a fifth of the chest width from the middle, clear of a zip
  const zip = side === 'depan' ? garmentOf(garment).zip || 0 : 0
  const x = p[1] === 0 ? 0 : p[1] * Math.max(printW / 2 + 1 + zip, shape.W * 0.19)
  return { x, y: neck + p[2] }
}

// ---------------------------------------------------------------- outline
/** Path2D of the shirt in canvas px; `m` maps cm -> px */
function outline(S, side, m) {
  const P = new Path2D()
  const X = (x) => m.ox + x * m.k
  const Y = (y) => m.oy + y * m.k
  const { W, Lb, nh, sh, ap, te, he } = S
  const top = side === 'depan' ? -1.1 : -0.9
  P.moveTo(X(-nh), Y(0))
  P.quadraticCurveTo(X(0), Y(top * 2), X(nh), Y(0)) // the collar at the back of the neck
  P.quadraticCurveTo(X((nh + sh.x) / 2), Y(sh.y * 0.42), X(sh.x), Y(sh.y)) // shoulder
  P.quadraticCurveTo(X((sh.x + te.x) / 2 + 0.2), Y((sh.y + te.y) / 2 - 0.35), X(te.x), Y(te.y)) // sleeve top
  P.lineTo(X(he.x), Y(he.y)) // sleeve hem
  P.quadraticCurveTo(X(ap.x + 2.4), Y(ap.y + 1.2), X(ap.x), Y(ap.y)) // under the sleeve to the armpit
  P.quadraticCurveTo(X(W / 2 + 0.25), Y((ap.y + Lb) / 2), X(W / 2 + 0.5), Y(Lb)) // side
  P.quadraticCurveTo(X(0), Y(Lb + 1.3), X(-W / 2 - 0.5), Y(Lb)) // hem
  P.quadraticCurveTo(X(-W / 2 - 0.25), Y((ap.y + Lb) / 2), X(-ap.x), Y(ap.y))
  P.quadraticCurveTo(X(-ap.x - 2.4), Y(ap.y + 1.2), X(-he.x), Y(he.y))
  P.lineTo(X(-te.x), Y(te.y))
  P.quadraticCurveTo(X(-(sh.x + te.x) / 2 - 0.2), Y((sh.y + te.y) / 2 - 0.35), X(-sh.x), Y(sh.y))
  P.quadraticCurveTo(X(-(nh + sh.x) / 2), Y(sh.y * 0.42), X(-nh), Y(0))
  P.closePath()
  return P
}

/** the neckline seam (front: the deep U; back: the shallow one), as points in cm */
function neckline(S, side, inset = 0) {
  const d = (side === 'depan' ? S.fd : S.bd) - inset
  const nh = S.nh - inset * 0.85
  const pts = []
  for (let i = 0; i <= 48; i++) {
    const t = i / 48
    const a = Math.PI * t
    // a U: steep near the shoulders, round at the bottom
    const x = -nh * Math.cos(a)
    const y = d * Math.sin(a) ** (side === 'depan' ? 0.85 : 1.4) + inset * 0.15
    pts.push([x, y])
  }
  return pts
}

/** the shirt's frame: the box around it in cm, with a margin */
export function kaosBox(S) {
  const x0 = -S.te.x - 4.5
  const x1 = S.te.x + 4.5
  const y0 = -6
  const y1 = S.Lb + 6
  const side = Math.max(x1 - x0, y1 - y0)
  return { x0: (x0 + x1) / 2 - side / 2, y0: (y0 + y1) / 2 - side / 2, side }
}

// ---------------------------------------------------------------- shading
const smooth = (a, b, x) => {
  const t = Math.min(1, Math.max(0, (x - a) / (b - a)))
  return t * t * (3 - 2 * t)
}

/** box blur (3 passes ~ Gaussian) of a w x h float map, radius r cells, in place */
function blur(a, w, h, r) {
  if (r < 1) return a
  const tmp = new Float32Array(a.length)
  for (let pass = 0; pass < 3; pass++) {
    for (let y = 0; y < h; y++) {
      let s = 0
      const row = y * w
      for (let x = -r; x <= r; x++) s += a[row + Math.min(w - 1, Math.max(0, x))]
      for (let x = 0; x < w; x++) {
        tmp[row + x] = s / (2 * r + 1)
        s += a[row + Math.min(w - 1, x + r + 1)] - a[row + Math.max(0, x - r)]
      }
    }
    for (let x = 0; x < w; x++) {
      let s = 0
      for (let y = -r; y <= r; y++) s += tmp[Math.min(h - 1, Math.max(0, y)) * w + x]
      for (let y = 0; y < h; y++) {
        a[y * w + x] = s / (2 * r + 1)
        s += tmp[Math.min(h - 1, y + r + 1) * w + x] - tmp[Math.max(0, y - r) * w + x]
      }
    }
  }
  return a
}

/** folds of a shirt laid flat: [x0, y0, x1, y1, width, depth], cm (mirrored ones twice) */
function folds(S) {
  const { W, Lb, ap, te, he } = S
  const f = []
  const both = (x0, y0, x1, y1, w, d) => {
    f.push([x0, y0, x1, y1, w, d])
    f.push([-x0, y0, -x1, y1, w, d])
  }
  both(ap.x - 0.8, ap.y + 1.5, ap.x - 10, ap.y + 15, 1.7, 0.075) // from the armpit
  both(ap.x - 0.6, ap.y + 7, ap.x - 7, ap.y + 17, 1.4, 0.05)
  both((ap.x + he.x) / 2, (ap.y + he.y) / 2 - 0.5, (te.x + he.x) / 2 - 1, (te.y + he.y) / 2 - 1.5, 1.2, 0.07) // sleeve
  f.push([-W / 2 + 3, Lb - 7, -W / 2 + 17, Lb - 4.5, 2.2, 0.05]) // near the hem
  f.push([W / 2 - 21, Lb - 10, W / 2 - 6, Lb - 7.5, 2.0, 0.045])
  f.push([-6, Lb - 4.5, 8, Lb - 5.5, 2.4, 0.03])
  return f
}

/** the shade of the shirt (x linear light) on a coarse grid: form, light, folds */
function shadeGrid(S, side, m, gw, gh, gs) {
  // gs: canvas px per grid cell; grid cell centre (i + 0.5) * gs in canvas px
  const c = document.createElement('canvas')
  c.width = gw
  c.height = gh
  const x = c.getContext('2d', { willReadFrequently: true })
  const mg = { ox: m.ox / gs, oy: m.oy / gs, k: m.k / gs }
  x.fillStyle = '#fff'
  x.fill(outline(S, side, mg))
  const a = x.getImageData(0, 0, gw, gh).data
  const inside = new Float32Array(gw * gh)
  for (let i = 0; i < inside.length; i++) inside[i] = a[i * 4 + 3] / 255
  const edge = blur(Float32Array.from(inside), gw, gh, Math.max(1, Math.round((2.2 * m.k) / gs)))
  const fl = folds(S)
  const out = new Float32Array(gw * gh)
  const box = kaosBox(S)
  for (let j = 0; j < gh; j++) {
    for (let i = 0; i < gw; i++) {
      const px = (i + 0.5) * gs
      const py = (j + 0.5) * gs
      const cx = (px - m.ox) / m.k // cm
      const cy = (py - m.oy) / m.k
      // the shirt's form: darker towards its edges
      let v = 0.83 + 0.17 * smooth(0.5, 0.97, edge[j * gw + i])
      // light from the top left
      v *= 1.025 - (0.05 * (cy - box.y0)) / box.side - (0.02 * cx) / box.side
      // the sleeves turn away a little
      const s = Math.abs(cx) - S.W / 2 + 0.8 - (S.ap.y - cy) * 0.12
      v *= 1 - 0.045 * smooth(-0.6, 1.2, s)
      // folds: a valley with a ridge beside it, fading at both ends
      for (const [x0, y0, x1, y1, fw, d] of fl) {
        const dx = x1 - x0
        const dy = y1 - y0
        const L2 = dx * dx + dy * dy
        const t = ((cx - x0) * dx + (cy - y0) * dy) / L2
        if (t < -0.1 || t > 1.1) continue
        const nx = -dy / Math.sqrt(L2)
        const ny = dx / Math.sqrt(L2)
        const dist = (cx - x0) * nx + (cy - y0) * ny
        const along = Math.sin(Math.PI * Math.min(1, Math.max(0, t))) ** 0.8
        const g = dist / fw
        v *= 1 + along * d * (-Math.exp(-g * g) + 0.75 * Math.exp(-((g - 1.35) ** 2)))
      }
      out[j * gw + i] = v
    }
  }
  c.width = c.height = 0
  return out
}

/** fine detail drawn on a grey canvas (128 = x1): collar rib, the inside of the neck,
 *  seams and stitches; also the anti-aliased outline (alpha) */
function detailLayer(S, side, m, W, H) {
  const c = document.createElement('canvas')
  c.width = W
  c.height = H
  const x = c.getContext('2d', { willReadFrequently: true })
  const X = (v) => m.ox + v * m.k
  const Y = (v) => m.oy + v * m.k
  const k = m.k
  const lw = (cm, min = 1) => Math.max(min, cm * k)
  const path = (pts, dx = 0, dy = 0) => {
    x.beginPath()
    pts.forEach(([a, b], i) => (i ? x.lineTo(X(a + dx), Y(b + dy)) : x.moveTo(X(a + dx), Y(b + dy))))
  }
  const shirt = outline(S, side, m)
  x.fillStyle = 'rgb(128,128,128)'
  x.fill(shirt)
  x.save()
  x.clip(shirt)
  x.lineCap = 'round'
  const stitch = (pts, dx, dy, alpha = 0.2) => {
    x.setLineDash([lw(0.22, 2), lw(0.14, 1.5)])
    x.strokeStyle = `rgba(0,0,0,${alpha})`
    x.lineWidth = lw(0.05)
    path(pts, dx, dy)
    x.stroke()
    x.setLineDash([])
    x.strokeStyle = 'rgba(255,255,255,0.07)'
    path(pts, dx, dy + 0.05)
    x.stroke()
  }
  const seam = (pts, alpha = 0.22) => {
    x.strokeStyle = `rgba(0,0,0,${alpha})`
    x.lineWidth = lw(0.07)
    path(pts)
    x.stroke()
    x.strokeStyle = 'rgba(255,255,255,0.10)'
    x.lineWidth = lw(0.06)
    path(pts, 0, 0.12)
    x.stroke()
  }
  const { nh, rib, sh, ap, te, he, W: cw, Lb } = S
  const neck = neckline(S, side)
  const inner = neckline(S, side, rib)
  if (side === 'depan') {
    // through the neck: the inside of the back, then the back collar rib
    const top = []
    for (let i = 0; i <= 32; i++) {
      const t = i / 32
      const xx = -nh + 2 * nh * t
      top.push([xx, -4.4 * t * (1 - t) + 0.05]) // the collar's top edge (as in outline)
    }
    x.beginPath()
    top.forEach(([a, b], i) => (i ? x.lineTo(X(a), Y(b)) : x.moveTo(X(a), Y(b))))
    for (let i = inner.length - 1; i >= 0; i--) x.lineTo(X(inner[i][0]), Y(inner[i][1]))
    x.closePath()
    x.fillStyle = 'rgb(60,60,60)'
    x.fill()
    // back collar rib seen from inside: a band under the top edge
    x.beginPath()
    top.forEach(([a, b], i) => (i ? x.lineTo(X(a), Y(b)) : x.moveTo(X(a), Y(b))))
    for (let i = top.length - 1; i >= 0; i--) x.lineTo(X(top[i][0] * 0.93), Y(top[i][1] + rib * 0.85))
    x.closePath()
    x.fillStyle = 'rgb(104,104,104)'
    x.fill()
    // the shade the front rib throws inside
    const gr = x.createLinearGradient(0, Y(rib * 0.6), 0, Y(S.fd - rib))
    gr.addColorStop(0, 'rgba(0,0,0,0)')
    gr.addColorStop(1, 'rgba(0,0,0,0.25)')
    x.beginPath()
    top.forEach(([a, b], i) => (i ? x.lineTo(X(a), Y(b)) : x.moveTo(X(a), Y(b))))
    for (let i = inner.length - 1; i >= 0; i--) x.lineTo(X(inner[i][0]), Y(inner[i][1]))
    x.closePath()
    x.fillStyle = gr
    x.fill()
  }
  // the collar rib (front: the band around the U; back: the band at the top)
  x.beginPath()
  if (side === 'depan') {
    neck.forEach(([a, b], i) => (i ? x.lineTo(X(a), Y(b)) : x.moveTo(X(a), Y(b))))
    for (let i = inner.length - 1; i >= 0; i--) x.lineTo(X(inner[i][0]), Y(inner[i][1]))
  } else {
    neck.forEach(([a, b], i) => (i ? x.lineTo(X(a), Y(b)) : x.moveTo(X(a), Y(b))))
    x.quadraticCurveTo(X(0), Y(-1.8), X(-nh), Y(0))
  }
  x.closePath()
  x.fillStyle = 'rgb(121,121,121)'
  x.fill()
  // ribs across the band
  x.save()
  x.clip()
  x.strokeStyle = 'rgba(0,0,0,0.07)'
  x.lineWidth = lw(0.07)
  const cy0 = side === 'depan' ? 0 : -3
  for (let a = 0; a <= 180; a += 1.6) {
    const r = (a * Math.PI) / 180
    x.beginPath()
    x.moveTo(X(0), Y(cy0))
    x.lineTo(X(-Math.cos(r) * 30), Y(cy0 + Math.sin(r) * 30))
    x.stroke()
  }
  x.restore()
  // the rib throws a soft shade on the body below it
  x.save()
  x.shadowColor = 'rgba(0,0,0,0.20)'
  x.shadowBlur = Math.max(2, 0.45 * k)
  x.shadowOffsetX = W + 100
  x.translate(-(W + 100), 0)
  x.strokeStyle = '#000'
  x.lineWidth = lw(0.22)
  path(neck, 0, 0.3)
  x.stroke()
  x.restore()
  seam(neck, 0.24)
  stitch(neck, 0, 0.5, 0.2)
  // shoulder seams (on the edge), the armholes, the sleeve and bottom hems
  for (const s of [1, -1]) {
    const shoulder = [[s * nh, 0.25], [s * ((nh + sh.x) / 2), sh.y * 0.42 + 0.3], [s * sh.x, sh.y + 0.25]]
    seam(shoulder, 0.12)
    const arm = []
    for (let i = 0; i <= 20; i++) {
      const t = i / 20
      const bx = sh.x + (ap.x - sh.x) * t + Math.sin(Math.PI * t) * 1.3
      const by = sh.y + (ap.y - sh.y) * t
      arm.push([s * bx, by])
    }
    seam(arm, 0.2)
    // sleeve hem: two stitch lines inside the hem
    const ux = Math.cos(S.th)
    const uy = Math.sin(S.th)
    for (const off of [1.7, 2.25]) stitch([[s * (te.x - ux * off), te.y - uy * off], [s * (he.x - ux * off), he.y - uy * off]], 0, 0, 0.18)
  }
  const hem = []
  for (let i = 0; i <= 40; i++) {
    const t = i / 40
    const xx = -cw / 2 - 0.5 + (cw + 1) * t
    hem.push([xx, Lb + 1.3 * 4 * t * (1 - t) * 0.5])
  }
  for (const off of [1.9, 2.5]) stitch(hem, 0, -off, 0.18)
  x.restore()
  return { canvas: c, ctx: x, path: shirt }
}

// ---------------------------------------------------------------- the print layer
const pixelsOf = new WeakMap() // preview canvas -> its pixels (read once)

/** tent filter taps for shrinking n source cells into m (each output cell: weights over
 *  the source cells within one output cell of its centre, so the halftone dots of the
 *  preview do not alias into stripes): {x0, n, w} per output cell, flattened */
function taps(n, m, rmin = 0) {
  const f = n / m
  const r = Math.max(1, f, rmin)
  const max = Math.ceil(2 * r) + 2
  const x0 = new Int32Array(m)
  const cnt = new Int32Array(m)
  const w = new Float32Array(m * max)
  for (let j = 0; j < m; j++) {
    const c = (j + 0.5) * f
    const a = Math.max(0, Math.floor(c - r))
    const b = Math.min(n - 1, Math.ceil(c + r))
    let sum = 0
    let k = 0
    for (let x = a; x <= b && k < max; x++, k++) {
      const v = Math.max(0, 1 - Math.abs(x + 0.5 - c) / r)
      w[j * max + k] = v
      sum += v
    }
    for (let q = 0; q < k; q++) w[j * max + q] /= sum || 1
    x0[j] = a
    cnt[j] = k
  }
  return { x0, cnt, w, max }
}

/** the print preview (canvas, RGBA as above) as linear ink light + shirt share, w x h
 *  cells: shrunk in linear light (tent filter), or the pixels as they are when it would
 *  be larger (the compositor interpolates). `shirt` = [r, g, b] 0..255 that the preview
 *  was made over. `period`: the halftone's dot spacing in preview pixels (0: unknown);
 *  when the picture is too small to show the dots (under 3 pixels apart) they are mixed
 *  over a whole dot spacing, as the eye does from a distance, so they cannot beat with
 *  the pixels into stripes. Returns {w, h, d: Float32Array(w*h*4)} */
export function printLayer(canvas, shirt, tw, th, period = 0) {
  const w0 = canvas.width
  const h0 = canvas.height
  let src = pixelsOf.get(canvas)
  if (!src) {
    src = canvas.getContext('2d', { willReadFrequently: true }).getImageData(0, 0, w0, h0).data
    pixelsOf.set(canvas, src)
  }
  const S = shirt.map((v) => v / 255)
  const SL = shirt.map((v) => LIN[v])
  const ow = Math.max(1, Math.min(w0, Math.round(tw)))
  const oh = Math.max(1, Math.min(h0, Math.round(th)))
  // horizontal pass: each source row into ow cells
  const mix = (f) => (period > 0 && f * 3 > period ? period : 0) // dots too small to show: mixed
  const tx = ow === w0 ? null : taps(w0, ow, mix(w0 / ow))
  const row = new Float32Array(ow * h0 * 4)
  const px = new Float32Array(w0 * 4)
  for (let y = 0; y < h0; y++) {
    for (let x = 0; x < w0; x++) {
      const p = (y * w0 + x) * 4
      const a = src[p + 3] / 255
      const q = x * 4
      if (a === 0) {
        px[q] = px[q + 1] = px[q + 2] = 0
        px[q + 3] = 1
        continue
      }
      for (let c = 0; c < 3; c++) {
        const t = a * (src[p + c] / 255) + (1 - a) * S[c] // seen colour, sRGB
        px[q + c] = Math.max(0, linF(t) - (1 - a) * SL[c])
      }
      px[q + 3] = 1 - a
    }
    const o = y * ow * 4
    if (!tx) {
      row.set(px, o)
      continue
    }
    for (let j = 0; j < ow; j++) {
      let acc0 = 0
      let acc1 = 0
      let acc2 = 0
      let acc3 = 0
      const base = j * tx.max
      const x0 = tx.x0[j]
      for (let k = 0; k < tx.cnt[j]; k++) {
        const wgt = tx.w[base + k]
        const q = (x0 + k) * 4
        acc0 += px[q] * wgt
        acc1 += px[q + 1] * wgt
        acc2 += px[q + 2] * wgt
        acc3 += px[q + 3] * wgt
      }
      const q = o + j * 4
      row[q] = acc0
      row[q + 1] = acc1
      row[q + 2] = acc2
      row[q + 3] = acc3
    }
  }
  if (oh === h0) return { w: ow, h: oh, d: row }
  const ty = taps(h0, oh, mix(h0 / oh))
  const d = new Float32Array(ow * oh * 4)
  const n = ow * 4
  for (let i = 0; i < oh; i++) {
    const o = i * n
    const base = i * ty.max
    for (let k = 0; k < ty.cnt[i]; k++) {
      const wgt = ty.w[base + k]
      const r = (ty.x0[i] + k) * n
      for (let q = 0; q < n; q++) d[o + q] += row[r + q] * wgt
    }
  }
  return { w: ow, h: oh, d }
}

// ---------------------------------------------------------------- compose
/** a cheap fixed noise per pixel (fabric grain), mean 0, about -0.5..0.5 */
function grain(x, y) {
  let h = (x * 374761393 + y * 668265263) | 0
  h = Math.imul(h ^ (h >>> 13), 1274126177)
  return ((h ^ (h >>> 16)) & 1023) / 1023 - 0.5
}

/** how far the print bends with the folds: x and y shift (px) at the nodes of a smooth
 *  map (gw x gh nodes, gs px apart), largest shift `dmax` px */
function bend(grid, gw, gh, gs, dmax) {
  const bx = new Float32Array(gw * gh)
  const by = new Float32Array(gw * gh)
  let gmax = 1e-9
  for (let j = 0; j < gh; j++) {
    for (let i = 0; i < gw; i++) {
      const at = (a, b) => grid[Math.min(gh - 1, Math.max(0, b)) * gw + Math.min(gw - 1, Math.max(0, a))]
      const gx = (at(i + 1, j) - at(i - 1, j)) / 2
      const gy = (at(i, j + 1) - at(i, j - 1)) / 2
      bx[j * gw + i] = gx
      by[j * gw + i] = gy
      gmax = Math.max(gmax, Math.abs(gx), Math.abs(gy))
    }
  }
  const f = dmax / gmax
  for (let i = 0; i < bx.length; i++) {
    bx[i] *= f
    by[i] *= f
  }
  return { bx, by }
}

/** the table / backdrop (mockbg.js bgOf): a soft radial light ('terang' | 'putih' |
 *  'gelap'), nothing ('transparan'), a colour ({color}) or a picture ({img, light}:
 *  cover-fitted, centred; light: the studio's soft fall-off of the light over it).
 *  dark: shadows on it are drawn stronger */
function backdrop(W, H, bg) {
  const canvas = document.createElement('canvas')
  canvas.width = W
  canvas.height = H
  const ctx = canvas.getContext('2d', { willReadFrequently: true })
  if (bg && typeof bg === 'object') {
    if (bg.img) {
      const iw = bg.img.naturalWidth || bg.img.width
      const ih = bg.img.naturalHeight || bg.img.height
      const s = Math.max(W / iw, H / ih)
      ctx.imageSmoothingEnabled = true
      ctx.imageSmoothingQuality = 'high'
      ctx.drawImage(bg.img, (W - iw * s) / 2, (H - ih * s) / 2, iw * s, ih * s)
      if (bg.light) {
        const gr = ctx.createRadialGradient(W / 2, H * 0.42, 0, W / 2, H * 0.5, Math.max(W, H) * 0.75)
        gr.addColorStop(0, '#ffffff')
        gr.addColorStop(1, '#dedede')
        ctx.globalCompositeOperation = 'multiply'
        ctx.fillStyle = gr
        ctx.fillRect(0, 0, W, H)
        ctx.globalCompositeOperation = 'source-over'
      }
    } else {
      ctx.fillStyle = bg.color || '#e8e6e1'
      ctx.fillRect(0, 0, W, H)
    }
    return { canvas, ctx, dark: !!bg.dark }
  }
  const BG = { terang: ['#f3f2ef', '#dcd9d4'], putih: ['#ffffff', '#efefef'], gelap: ['#3a3a3d', '#1c1c1e'] }[bg]
  if (BG) {
    const gr = ctx.createRadialGradient(W / 2, H * 0.42, 0, W / 2, H * 0.5, Math.max(W, H) * 0.75)
    gr.addColorStop(0, BG[0])
    gr.addColorStop(1, BG[1])
    ctx.fillStyle = gr
    ctx.fillRect(0, 0, W, H)
  }
  return { canvas, ctx, dark: bg === 'gelap' }
}

/** the shirt colour as cloth (linear): black cloth is never #000 in a photo */
function fabric(hex) {
  const lin = hexRgb8(hex).map((v) => LIN[v])
  const mx = Math.max(...lin)
  return mx < 0.0095 ? lin.map((v) => v + 0.0095 - mx) : lin
}

/**
 * The drawn shirt for a canvas of W x H px: everything that does not depend on the
 * print, made once (cached by the caller) and reused while the print moves.
 * o: {side, size, shirt (hex), bg (mockbg.js bgOf: a light's name, {color} or {img}), fold (0..1)}
 */
export function kaosScene(W, H, o) {
  const S = kaosShape(o.size)
  const box = kaosBox(S)
  const k = Math.min(W, H) / box.side
  const m = { k, ox: W / 2 - (box.x0 + box.side / 2) * k, oy: H / 2 - (box.y0 + box.side / 2) * k }
  const n = W * H
  // background with the shirt's soft shadow
  const { canvas: bgc, ctx: b, dark } = backdrop(W, H, o.bg)
  const det = detailLayer(S, o.side, m, W, H)
  b.save()
  b.shadowColor = dark ? 'rgba(0,0,0,0.55)' : 'rgba(0,0,0,0.28)'
  b.shadowBlur = 2.2 * k
  b.shadowOffsetY = 0.7 * k
  b.fillStyle = o.shirt
  b.fill(det.path)
  b.restore()
  const bg = b.getImageData(0, 0, W, H).data
  const dd = det.ctx.getImageData(0, 0, W, H).data
  bgc.width = bgc.height = 0
  det.canvas.width = det.canvas.height = 0
  // the coarse shade, smoothly spread over the pixels
  const gs = Math.max(2, Math.round(k * 0.5)) // ~0.5 cm cells
  const gw = Math.ceil(W / gs) + 1
  const gh = Math.ceil(H / gs) + 1
  const grid = shadeGrid(S, o.side, m, gw, gh, gs)
  const fold = Math.min(1, Math.max(0, o.fold ?? 1))
  const shade = new Float32Array(n)
  const mask = new Uint8Array(n)
  const grainK = k >= 6 ? 0.03 : 0.015
  for (let y = 0; y < H; y++) {
    const gy = Math.min(gh - 1.001, Math.max(0, y / gs - 0.5))
    const j = gy | 0
    const fyy = gy - j
    for (let x = 0; x < W; x++) {
      const i = y * W + x
      const al = dd[i * 4 + 3]
      mask[i] = al
      if (!al) continue
      const gx = Math.min(gw - 1.001, Math.max(0, x / gs - 0.5))
      const ii = gx | 0
      const fxx = gx - ii
      const g0 = grid[j * gw + ii] * (1 - fxx) + grid[j * gw + ii + 1] * fxx
      const g1 = grid[(j + 1) * gw + ii] * (1 - fxx) + grid[(j + 1) * gw + ii + 1] * fxx
      const coarse = 1 + fold * (g0 * (1 - fyy) + g1 * fyy - 1)
      shade[i] = coarse * (dd[i * 4] / 128) * (1 + grainK * grain(x, y))
    }
  }
  const fab = fabric(o.shirt)
  // the shirt without the print (what the print is drawn into)
  const base = new Uint8ClampedArray(n * 4)
  const sheenK = 0.25
  for (let i = 0; i < n; i++) {
    const q = i * 4
    const al = mask[i]
    if (!al) {
      base[q] = bg[q]
      base[q + 1] = bg[q + 1]
      base[q + 2] = bg[q + 2]
      base[q + 3] = bg[q + 3]
      continue
    }
    const sh = shade[i]
    const sheen = sh > 1 ? (sh - 1) * sheenK : 0
    const t = al / 255
    for (let c = 0; c < 3; c++) {
      let v = fab[c] * sh
      v += sheen * (1 - v)
      const e = enc(v)
      base[q + c] = al === 255 ? e : Math.round(e * t + bg[q + c] * (1 - t))
    }
    base[q + 3] = al === 255 ? 255 : Math.round(255 * t + bg[q + 3] * (1 - t))
  }
  // the print follows the folds a little: at most ~1.2 mm
  const { bx, by } = bend(grid, gw, gh, gs, 0.12 * k * fold)
  return { kind: 'kaos', garment: 'kaos', W, H, m, S, fab, mask, shade, base, bg, sheenK, gs, gw, gh, half: 0.5, bx, by }
}

// ---------------------------------------------------------------- the realistic shirt
// Maps rendered from a 3D T-shirt (tools/mockup/kaos3d.py: made from its sewing pattern,
// lying flat on a table with soft folds, path traced; size L), per pixel: the light on
// the cloth (shade; 1 = the middle of the chest), its sheen (gloss), the shirt and its
// shadow as alpha for a black and for a white shirt, the share of the pixel where a print
// can go and there the sewing pattern's place (cm). A shirt of colour c is
// c * shade + gloss over the table, in linear light; the print is laid onto the cloth by
// the pattern's place, so it bends with the folds and takes their light.

// the shirt's light gets a soft shoulder above KNEE (linear) instead of a hard clip, as a
// camera's tone curve does: a white shirt keeps its folds (white ink in the middle of the
// chest: 251 instead of 255; everything below sRGB ~237 is untouched)
const KNEE = 0.85
const ROLL = new Float32Array(2 * FINE + 1) // linear 0..2 -> 0..1
for (let i = 0; i <= 2 * FINE; i++) {
  const v = i / FINE
  ROLL[i] = v <= KNEE ? v : KNEE + (1 - KNEE) * Math.tanh((v - KNEE) / (1 - KNEE))
}
const roll = (v) => (v <= KNEE ? v : ROLL[v >= 2 ? 2 * FINE : (v * FINE + 0.5) | 0])

/** the maps (kaos3d.js: Uint8 per pixel, res x res) resampled to n x n px in linear
 *  light: {n, sh, gl, ab, aw, pm} as Float32Arrays */
export function realMaps(maps, n) {
  const R = maps.res
  const sq = (max) => Float32Array.from({ length: 256 }, (_, i) => (i / 255) ** 2 * max)
  const unit = Float32Array.from({ length: 256 }, (_, i) => i / 255)
  const one = (src, lut) => {
    if (n === R) return Float32Array.from(src, (v) => lut[v])
    const tx = taps(R, n)
    const row = new Float32Array(n * R)
    for (let y = 0; y < R; y++) {
      const o = y * R
      for (let j = 0; j < n; j++) {
        let acc = 0
        const base = j * tx.max
        const x0 = o + tx.x0[j]
        for (let k = 0; k < tx.cnt[j]; k++) acc += lut[src[x0 + k]] * tx.w[base + k]
        row[y * n + j] = acc
      }
    }
    const d = new Float32Array(n * n)
    for (let i = 0; i < n; i++) {
      const base = i * tx.max
      const o = i * n
      for (let k = 0; k < tx.cnt[i]; k++) {
        const wgt = tx.w[base + k]
        const r = (tx.x0[i] + k) * n
        for (let q = 0; q < n; q++) d[o + q] += row[r + q] * wgt
      }
    }
    return d
  }
  return {
    n,
    sh: one(maps.shade, sq(maps.meta.shade.max)),
    gl: one(maps.gloss, sq(maps.meta.gloss.max)),
    ab: one(maps.ab, unit),
    aw: one(maps.aw, unit),
    pm: one(maps.pm, unit),
  }
}

/**
 * The realistic garment for a canvas of W x H px from realMaps(maps, min(W, H)): the
 * garment in its colour on the backdrop, and what compose needs to lay a print onto it.
 * Other sizes than the one it was rendered in: the same garment with the print scaled by
 * that size's chest width / this size's (about the neck seam), so it shows how big the
 * print is on that size.
 * o: {garment, side, size, shirt (hex), bg}
 */
export function realScene(rm, maps, W, H, o) {
  const n = rm.n
  const offX = Math.floor((W - n) / 2)
  const offY = Math.floor((H - n) / 2)
  const fr = maps.meta.frame
  const kL = n / fr.side
  const mL = { k: kL, ox: offX - fr.x0 * kL, oy: offY - fr.y0 * kL } // render cm -> px
  const S = shapeOf(o.garment, o.size)
  const SL = shapeOf(o.garment, garmentOf(o.garment).ref)
  const ks = maps.meta.shape.W / S.W
  const neck = (q) => (o.side === 'depan' ? q.fd : q.bd)
  const m = { k: kL * ks, ox: mL.ox, oy: mL.oy + (neck(SL) - neck(S) * ks) * kL } // this size's cm -> px
  const { canvas: bgc, ctx } = backdrop(W, H, o.bg)
  const bg = ctx.getImageData(0, 0, W, H).data
  bgc.width = bgc.height = 0
  const fab = fabric(o.shirt)
  const lw = Math.min(1, lum(fab[0], fab[1], fab[2]))
  const clear = o.bg === 'transparan'
  const A = new Float32Array(n * n) // the shirt and its shadow for this colour
  for (let k = 0; k < n * n; k++) A[k] = rm.ab[k] + lw * (rm.aw[k] - rm.ab[k])
  const base = new Uint8ClampedArray(bg)
  for (let y = 0; y < n; y++) {
    const yy = y + offY
    if (yy < 0 || yy >= H) continue
    for (let x = 0; x < n; x++) {
      const xx = x + offX
      if (xx < 0 || xx >= W) continue
      const k = y * n + x
      const a = A[k]
      if (a <= 0.002) continue
      const q = (yy * W + xx) * 4
      const sh = rm.sh[k]
      const gl = rm.gl[k]
      for (let c = 0; c < 3; c++) {
        const col = roll(fab[c] * sh + gl) // light from the shirt (premultiplied by its share)
        base[q + c] = clear ? enc(col / a) : enc(col + (1 - a) * LIN[bg[q + c]])
      }
      base[q + 3] = clear ? Math.round(255 * a) : 255
    }
  }
  return { kind: 'kaos', real: true, garment: o.garment, W, H, m, mL, S, n, offX, offY, rm, A, fab, base, bg, clear, uv: maps.uv, R: maps.res }
}

/** compose for the realistic shirt: each pixel of the printable cloth looks up its
 *  place in the sewing pattern, and so in the print (rect: the print's place as if the
 *  shirt were flat, canvas px) */
function composeReal(sc, lay, rect, out) {
  out.set(sc.base)
  if (!lay || !(rect.w >= 1 && rect.h >= 1)) return out
  const { W, n, offX, offY, mL, fab, bg, clear, rm, A, uv } = sc
  const pad = Math.ceil(2.5 * mL.k) // the cloth lies up to ~2 cm off its flat place
  const x0 = Math.max(0, offX, Math.floor(rect.x) - pad)
  const x1 = Math.min(W, offX + n, Math.ceil(rect.x + rect.w) + pad)
  const y0 = Math.max(0, offY, Math.floor(rect.y) - pad)
  const y1 = Math.min(sc.H, offY + n, Math.ceil(rect.y + rect.h) + pad)
  if (x0 >= x1 || y0 >= y1) return out
  const sx = lay.w / rect.w
  const sy = lay.h / rect.h
  const lw = lay.w
  const lh = lay.h
  const d = lay.d
  const f = sc.R / n / uv.step // canvas px -> uv grid nodes
  const gn = uv.n
  const gu = uv.u
  const gv = uv.v
  for (let y = y0; y < y1; y++) {
    const gy = Math.min(gn - 1.001, Math.max(0, (y - offY + 0.5) * f - 0.5 / uv.step))
    const j = gy | 0
    const ty = gy - j
    for (let x = x0; x < x1; x++) {
      const k = (y - offY) * n + (x - offX)
      const p = rm.pm[k]
      if (p <= 0.002) continue
      const gx = Math.min(gn - 1.001, Math.max(0, (x - offX + 0.5) * f - 0.5 / uv.step))
      const ii = gx | 0
      const tx = gx - ii
      const n0 = j * gn + ii
      const n1 = n0 + gn
      const u = (gu[n0] * (1 - tx) + gu[n0 + 1] * tx) * (1 - ty) + (gu[n1] * (1 - tx) + gu[n1 + 1] * tx) * ty
      const v = (gv[n0] * (1 - tx) + gv[n0 + 1] * tx) * (1 - ty) + (gv[n1] * (1 - tx) + gv[n1 + 1] * tx) * ty
      // print cells (centres at +0.5), bilinear; outside the print: no ink, all shirt
      const lx = (mL.ox + u * mL.k - rect.x) * sx - 0.5
      const ly = (mL.oy + v * mL.k - rect.y) * sy - 0.5
      if (lx <= -1 || ly <= -1 || lx >= lw || ly >= lh) continue
      const cx = Math.floor(lx)
      const cy = Math.floor(ly)
      const fx = lx - cx
      const fy = ly - cy
      let s0 = 0
      let s1 = 0
      let s2 = 0
      let T = 0
      for (let t = 0; t < 4; t++) {
        const ax = cx + (t & 1)
        const ay = cy + (t >> 1)
        const wgt = (t & 1 ? fx : 1 - fx) * (t >> 1 ? fy : 1 - fy)
        if (ax < 0 || ay < 0 || ax >= lw || ay >= lh) {
          T += wgt
          continue
        }
        const q = (ay * lw + ax) * 4
        s0 += d[q] * wgt
        s1 += d[q + 1] * wgt
        s2 += d[q + 2] * wgt
        T += d[q + 3] * wgt
      }
      if (T >= 0.99995) continue
      const sh = rm.sh[k]
      const gl = rm.gl[k]
      const cov = 1 - T
      const a = A[k]
      const q = (y * W + x) * 4
      for (let c = 0; c < 3; c++) {
        const P = fab[c] * sh + gl // the shirt here
        const o = (c === 0 ? s0 : c === 1 ? s1 : s2) * sh + cov * gl + T * P // ink takes the cloth's light; shirt between the dots
        const col = roll(P + p * (o - P)) // only the printable share of the pixel
        out[q + c] = clear ? enc(a > 0 ? col / a : 0) : enc(col + (1 - a) * LIN[bg[q + c]])
      }
    }
  }
  return out
}

/**
 * The user's photo of a blank shirt for a canvas of W x H px (fitted, centred; `fill`
 * colours the rest). For the export W x H is the photo's own size. o: {fold (0..1)}
 */
export function photoScene(img, W, H, o) {
  const c = document.createElement('canvas')
  c.width = W
  c.height = H
  const x = c.getContext('2d', { willReadFrequently: true })
  const iw = img.naturalWidth || img.width
  const ih = img.naturalHeight || img.height
  const k = Math.min(W / iw, H / ih)
  const dw = iw * k
  const dh = ih * k
  const ox = (W - dw) / 2
  const oy = (H - dh) / 2
  if (o.fill) {
    x.fillStyle = o.fill
    x.fillRect(0, 0, W, H)
  }
  x.imageSmoothingQuality = 'high'
  x.drawImage(img, ox, oy, dw, dh)
  const base = x.getImageData(0, 0, W, H).data
  c.width = c.height = 0
  // a smooth luminance map: where the cloth bends
  const gs = Math.max(2, Math.round(Math.max(dw, dh) / 240))
  const gw = Math.ceil(W / gs) + 1
  const gh = Math.ceil(H / gs) + 1
  const grid = new Float32Array(gw * gh)
  const cnt = new Float32Array(gw * gh)
  for (let y = 0; y < H; y += 2) {
    const row = Math.min(gh - 1, Math.round(y / gs)) * gw
    for (let xx = 0; xx < W; xx += 2) {
      const q = (y * W + xx) * 4
      const g = row + Math.min(gw - 1, Math.round(xx / gs))
      grid[g] += lum(LIN[base[q]], LIN[base[q + 1]], LIN[base[q + 2]])
      cnt[g]++
    }
  }
  for (let i = 0; i < grid.length; i++) grid[i] = cnt[i] ? grid[i] / cnt[i] : 0
  blur(grid, gw, gh, 2)
  const fold = Math.min(1, Math.max(0, o.fold ?? 1))
  const { bx, by } = bend(grid, gw, gh, gs, 0.003 * Math.max(dw, dh) * fold)
  return { kind: 'foto', W, H, base, gs, gw, gh, half: 0, bx, by, img: { ox, oy, dw, dh }, fold }
}

const lumPx = (b, q) => lum(LIN[b[q]], LIN[b[q + 1]], LIN[b[q + 2]])

/** the photo's cloth under the print: median luminance of the middle of the print's box */
export function photoRef(sc, rect) {
  const v = []
  const x0 = Math.max(0, Math.round(rect.x + rect.w * 0.2))
  const x1 = Math.min(sc.W, Math.round(rect.x + rect.w * 0.8))
  const y0 = Math.max(0, Math.round(rect.y + rect.h * 0.2))
  const y1 = Math.min(sc.H, Math.round(rect.y + rect.h * 0.8))
  const step = Math.max(1, Math.round(Math.sqrt(((x1 - x0) * (y1 - y0)) / 20000)))
  for (let y = y0; y < y1; y += step) for (let x = x0; x < x1; x += step) v.push(lumPx(sc.base, (y * sc.W + x) * 4))
  if (!v.length) return 0.2
  v.sort((a, b) => a - b)
  return Math.max(0.002, v[v.length >> 1])
}

/** the cloth colour of the photo under the print (sRGB 0..255): mean in linear light of
 *  the middle of the print's box */
export function photoColour(sc, rect) {
  const s = [0, 0, 0]
  let n = 0
  const x0 = Math.max(0, Math.round(rect.x + rect.w * 0.25))
  const x1 = Math.min(sc.W, Math.round(rect.x + rect.w * 0.75))
  const y0 = Math.max(0, Math.round(rect.y + rect.h * 0.25))
  const y1 = Math.min(sc.H, Math.round(rect.y + rect.h * 0.75))
  for (let y = y0; y < y1; y += 2) {
    for (let x = x0; x < x1; x += 2) {
      const q = (y * sc.W + x) * 4
      for (let c = 0; c < 3; c++) s[c] += LIN[sc.base[q + c]]
      n++
    }
  }
  return n ? s.map((v) => enc(v / n)) : [128, 128, 128]
}

/**
 * Draw the print into a copy of the scene. out: Uint8ClampedArray(W*H*4); lay =
 * printLayer(...); rect = {x, y, w, h} canvas px (fractional, may stick out); for a photo
 * ref = photoRef(...). Only the print's box is computed; the rest is the scene as it is.
 */
export function compose(sc, lay, rect, out, ref = 0.2) {
  if (sc.real) return composeReal(sc, lay, rect, out)
  out.set(sc.base)
  if (!lay || !(rect.w >= 1 && rect.h >= 1)) return out
  const { W, H, gs, gw, gh, bx, by, half } = sc
  const pad = 4
  const x0 = Math.max(0, Math.floor(rect.x) - pad)
  const x1 = Math.min(W, Math.ceil(rect.x + rect.w) + pad)
  const y0 = Math.max(0, Math.floor(rect.y) - pad)
  const y1 = Math.min(H, Math.ceil(rect.y + rect.h) + pad)
  if (x0 >= x1 || y0 >= y1) return out
  const sx = lay.w / rect.w
  const sy = lay.h / rect.h
  const lw = lay.w
  const lh = lay.h
  const d = lay.d
  const kaos = sc.kind === 'kaos'
  const fold = kaos ? 1 : sc.fold
  const base = sc.base
  const bg = sc.bg
  for (let y = y0; y < y1; y++) {
    const gy = Math.min(gh - 1.001, Math.max(0, y / gs - half))
    const j = gy | 0
    const ty = gy - j
    for (let x = x0; x < x1; x++) {
      const i = y * W + x
      if (kaos && !sc.mask[i]) continue
      // the folds shift the print a little
      const gx = Math.min(gw - 1.001, Math.max(0, x / gs - half))
      const ii = gx | 0
      const tx = gx - ii
      const n0 = j * gw + ii
      const n1 = n0 + gw
      const dx = (bx[n0] * (1 - tx) + bx[n0 + 1] * tx) * (1 - ty) + (bx[n1] * (1 - tx) + bx[n1 + 1] * tx) * ty
      const dy = (by[n0] * (1 - tx) + by[n0 + 1] * tx) * (1 - ty) + (by[n1] * (1 - tx) + by[n1 + 1] * tx) * ty
      // print cells (cell centres at +0.5), bilinear; outside the print: no ink, all shirt
      const lx = (x + 0.5 + dx - rect.x) * sx - 0.5
      const ly = (y + 0.5 + dy - rect.y) * sy - 0.5
      if (lx <= -1 || ly <= -1 || lx >= lw || ly >= lh) continue
      const cx = Math.floor(lx)
      const cy = Math.floor(ly)
      const fx = lx - cx
      const fy = ly - cy
      let s0 = 0
      let s1 = 0
      let s2 = 0
      let T = 0
      for (let t = 0; t < 4; t++) {
        const ax = cx + (t & 1)
        const ay = cy + (t >> 1)
        const wgt = (t & 1 ? fx : 1 - fx) * (t >> 1 ? fy : 1 - fy)
        if (ax < 0 || ay < 0 || ax >= lw || ay >= lh) {
          T += wgt
          continue
        }
        const q = (ay * lw + ax) * 4
        s0 += d[q] * wgt
        s1 += d[q + 1] * wgt
        s2 += d[q + 2] * wgt
        T += d[q + 3] * wgt
      }
      if (T >= 0.99995) continue
      const q = i * 4
      let sh
      let sheen
      let P0
      let P1
      let P2
      if (kaos) {
        sh = sc.shade[i]
        sheen = sh > 1 ? (sh - 1) * sc.sheenK : 0
        P0 = sc.fab[0] * sh
        P1 = sc.fab[1] * sh
        P2 = sc.fab[2] * sh
        P0 += sheen * (1 - P0)
        P1 += sheen * (1 - P1)
        P2 += sheen * (1 - P2)
      } else {
        P0 = LIN[base[q]]
        P1 = LIN[base[q + 1]]
        P2 = LIN[base[q + 2]]
        const Yp = lum(P0, P1, P2)
        sh = 1 - fold * (1 - Math.min(1, Yp / ref))
        sheen = fold * Math.max(0, Yp - ref)
      }
      const cov = 1 - T
      const o0 = s0 * sh + cov * sheen + T * P0
      const o1 = s1 * sh + cov * sheen + T * P1
      const o2 = s2 * sh + cov * sheen + T * P2
      if (kaos && sc.mask[i] < 255) {
        // the shirt's edge: mixed with the background as the shirt itself is
        const a = sc.mask[i] / 255
        out[q] = Math.round(enc(o0) * a + bg[q] * (1 - a))
        out[q + 1] = Math.round(enc(o1) * a + bg[q + 1] * (1 - a))
        out[q + 2] = Math.round(enc(o2) * a + bg[q + 2] * (1 - a))
        continue
      }
      out[q] = enc(o0)
      out[q + 1] = enc(o1)
      out[q + 2] = enc(o2)
    }
  }
  return out
}

/** mean colour (linear light) of the print as the eye sees it over the scene's shirt,
 *  for the tests: the ink light plus the shirt between the dots */
export function layerMean(lay, fabLin) {
  const m = [0, 0, 0]
  const n = lay.w * lay.h
  for (let i = 0; i < n; i++) for (let c = 0; c < 3; c++) m[c] += lay.d[i * 4 + c] + lay.d[i * 4 + 3] * fabLin[c]
  return m.map((v) => v / n)
}
export const toLin = (v8) => LIN[v8]
