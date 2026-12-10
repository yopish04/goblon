// Photoshop-like viewer: one <canvas>, zoom at the cursor (wheel / Ctrl+wheel / pinch),
// pan (drag, Space+drag, middle button), Ctrl+0 fit, Ctrl+1 100 %, Ctrl +/- steps,
// transparency grid behind the image, split view, crop tool. Fingers too: one finger is the
// left mouse button, two fingers pinch to zoom and move the image, a double tap is a
// double click.
//
// Pixels come from the backend in tiles of TILE print pixels per side at mip level L
// (1 tile pixel = 2^L x 2^L print pixels, box average). A small overview image covers
// the whole print while tiles load. At >= 100 % pixels are drawn without smoothing so
// the halftone dots are seen exactly as they will print.
import React, { useCallback, useEffect, useImperativeHandle, useRef, useState } from 'react'
import { cssVar } from './theme.js'
import { L } from './i18n.js'

export const TILE = 512
const MAX_TILES = 160
// Photoshop zoom presets (fractions)
const STEPS = [0.01, 0.02, 0.03, 0.04, 0.05, 1 / 16, 1 / 12, 1 / 8, 1 / 6, 1 / 4, 1 / 3, 1 / 2, 2 / 3, 1, 2, 3, 4, 5, 6, 7, 8, 12, 16, 24, 32]
const MIN_Z = 0.01
const MAX_Z = 32

/** RGBA bytes (straight alpha) -> canvas element */
export function rgbaToCanvas(bytes, w, h) {
  const c = document.createElement('canvas')
  c.width = w
  c.height = h
  const ctx = c.getContext('2d')
  const data = bytes instanceof Uint8ClampedArray ? bytes : new Uint8ClampedArray(bytes.buffer || bytes, bytes.byteOffset || 0, w * h * 4)
  ctx.putImageData(new ImageData(data, w, h), 0, 0)
  return c
}

function checker(ctx, x, y, w, h, dpr) {
  // transparency grid fixed in screen space (like Photoshop): 8 css px squares
  const s = 8 * dpr
  if (!checker.pat || checker.s !== s) {
    const p = document.createElement('canvas')
    p.width = p.height = s * 2
    const c = p.getContext('2d')
    c.fillStyle = '#ffffff'
    c.fillRect(0, 0, s * 2, s * 2)
    c.fillStyle = '#cccccc'
    c.fillRect(0, 0, s, s)
    c.fillRect(s, s, s, s)
    checker.pat = p
    checker.s = s
  }
  ctx.save()
  ctx.fillStyle = ctx.createPattern(checker.pat, 'repeat')
  ctx.fillRect(x, y, w, h)
  ctx.restore()
}

// blue diagonal stripes on a light blue tint (the text brush colour)
const hatch = {}
function hatchTile(dpr) {
  if (hatch.dpr !== dpr) {
    const s = Math.round(10 * dpr)
    const t = document.createElement('canvas')
    t.width = t.height = s
    const g = t.getContext('2d')
    g.fillStyle = 'rgba(70,150,255,.22)'
    g.fillRect(0, 0, s, s)
    g.strokeStyle = 'rgba(70,150,255,.9)'
    g.lineWidth = 2 * dpr
    g.beginPath()
    for (const d of [-s, 0, s]) {
      g.moveTo(d, s)
      g.lineTo(d + s, 0)
    }
    g.stroke()
    hatch.tile = t
    hatch.dpr = dpr
  }
  return hatch.tile
}

/**
 * props:
 *  w, h            print size in pixels (result) — source tiles use the same grid
 *  gen             changes whenever the backend result changes (drops the tile cache)
 *  overview        { result: canvas, source: canvas } covering the whole print (any size)
 *  fetchTile(kind, level, tx, ty) -> Promise<canvas|null>
 *  mode            'asli' | 'hasil' | 'split'
 *  backdrop        'grid' (transparent) | css colour
 *  dpi             for the cursor read-out
 *  cropping, crop, setCrop, onCropExit   Photoshop-like crop tool in image pixels:
 *                  the box can be moved, resized at its 8 handles (Shift = keep ratio)
 *                  or drawn anew; Enter / double click applies, Esc cancels
 *  onView(view)    reports {zoom, x, y} (cursor in print px) for the status bar
 *  brush           brush tool {r (radius in image px), mode: 'hapus'|'kembalikan'|'teks'|'bukan-teks', tool, onStroke(pts, fill)}:
 *                  tool 'kuas': left drag paints a stroke (shown red / green until the new render arrives);
 *                  'laso': drag around an area, it closes on release; 'poligon': click the corners,
 *                  click the first one / double click / Enter closes, Backspace = one corner back, Esc = cancel
 *  strokes         committed strokes in image px, drawn on top (Asli view)
 *  hatch           hatch the "Lindungi teks" areas (overview.text / 'text' tiles: alpha = protected)
 */
const CanvasViewer = React.forwardRef(function CanvasViewer(props, ref) {
  const { w, h, gen, overview, fetchTile, mode, backdrop, cropping, crop, setCrop, onCropExit, onView, brush } = props
  const wrap = useRef(null)
  const cv = useRef(null)
  const view = useRef({ z: 1, x: 0, y: 0, fit: true }) // screen = (print - 0) * z + (x, y)  [css px]
  const tiles = useRef(new Map()) // key -> {c, t}
  const pending = useRef(new Set())
  const raf = useRef(0)
  const hatchCv = useRef(null) // offscreen canvas of the text hatching
  const [split, setSplit] = useState(0.5)
  const splitRef = useRef(0.5)
  const [cursor, setCursor] = useState('grab')
  const space = useRef(false)
  const drag = useRef(null)
  const cropDraft = useRef(null)
  const hover = useRef(null) // cursor in image px (brush outline)
  const painted = useRef([]) // strokes sent to the app, shown until the image updates
  const poly = useRef([]) // corners of the polygon being placed (image px)
  const tick = useRef(0)
  const live = useRef(props)
  live.current = props

  const size = () => {
    const el = wrap.current
    return el ? [el.clientWidth, el.clientHeight] : [1, 1]
  }

  const fitView = useCallback(() => {
    const [cw, ch] = size()
    const m = 24
    const z = Math.max(MIN_Z, Math.min(MAX_Z, Math.min((cw - 2 * m) / w, (ch - 2 * m) / h)))
    view.current = { z, x: (cw - w * z) / 2, y: (ch - h * z) / 2, fit: true }
    draw()
    report(null, null)
  }, [w, h])

  const zoomAt = (nz, sx, sy) => {
    const v = view.current
    nz = Math.max(MIN_Z, Math.min(MAX_Z, nz))
    const px = (sx - v.x) / v.z
    const py = (sy - v.y) / v.z
    view.current = { z: nz, x: sx - px * nz, y: sy - py * nz, fit: false }
    draw()
    report(sx, sy)
  }
  // zoom shown to the user = screen (device) pixels per print pixel, like Photoshop:
  // 100 % is exactly one print pixel per screen pixel, also with Windows scaling 125/150 %
  const dpr = () => window.devicePixelRatio || 1
  const step = (dir, sx, sy) => {
    const z = view.current.z * dpr()
    const next = dir > 0 ? STEPS.find((s) => s > z * 1.001) ?? MAX_Z : [...STEPS].reverse().find((s) => s < z / 1.001) ?? MIN_Z
    zoomAt(next / dpr(), sx, sy)
  }
  const center = () => {
    const [cw, ch] = size()
    return [cw / 2, ch / 2]
  }
  useImperativeHandle(ref, () => ({
    fit: fitView,
    actual: (sx, sy) => {
      const [cx, cy] = center()
      zoomAt(1 / dpr(), sx ?? cx, sy ?? cy)
    },
    zoomIn: () => step(1, ...center()),
    zoomOut: () => step(-1, ...center()),
    zoom: () => view.current.z * dpr(),
    applyCrop: () => applyCrop(),
    cancelCrop: () => cancelCrop(),
  }))

  // ------------------------------------------------------------ crop draft
  // the box being edited while the crop tool is on (image pixels, floats)
  useEffect(() => {
    if (cropping) {
      const c = live.current.crop
      cropDraft.current = c ? [...c] : [0, 0, w, h]
    } else cropDraft.current = null
    draw()
  }, [cropping, w, h])
  const applyCrop = () => {
    const d = cropDraft.current
    if (!d) return
    const c = [Math.round(d[0]), Math.round(d[1]), Math.round(d[2]), Math.round(d[3])]
    const full = c[0] <= 0 && c[1] <= 0 && c[2] >= w && c[3] >= h
    if (c[2] - c[0] >= 8 && c[3] - c[1] >= 8) setCrop(full ? null : c)
    onCropExit && onCropExit()
  }
  const cancelCrop = () => {
    onCropExit && onCropExit()
  }
  /** which part of the crop box is under the screen point: handle id, 'in' or null
   *  (t: how near a side counts, screen px; wider for a finger) */
  const cropHit = (sx, sy, t = 7) => {
    const d = cropDraft.current
    if (!d) return null
    const v = view.current
    const X0 = v.x + d[0] * v.z
    const Y0 = v.y + d[1] * v.z
    const X1 = v.x + d[2] * v.z
    const Y1 = v.y + d[3] * v.z
    const nx = Math.abs(sx - X0) <= t ? 'w' : Math.abs(sx - X1) <= t ? 'e' : ''
    const ny = Math.abs(sy - Y0) <= t ? 'n' : Math.abs(sy - Y1) <= t ? 's' : ''
    const inX = sx > X0 - t && sx < X1 + t
    const inY = sy > Y0 - t && sy < Y1 + t
    if (ny && nx) return ny + nx
    if (nx && inY) return nx
    if (ny && inX) return ny
    if (sx > X0 && sx < X1 && sy > Y0 && sy < Y1) return 'in'
    return null
  }
  const CROP_CURSOR = { n: 'ns-resize', s: 'ns-resize', e: 'ew-resize', w: 'ew-resize', nw: 'nwse-resize', se: 'nwse-resize', ne: 'nesw-resize', sw: 'nesw-resize', in: 'move' }

  const report = (sx, sy) => {
    const v = view.current
    onView && onView({ zoom: v.z * dpr(), x: sx == null ? null : (sx - v.x) / v.z, y: sy == null ? null : (sy - v.y) / v.z })
  }

  // ------------------------------------------------------------ tiles
  const level = () => {
    const z = view.current.z * dpr()
    if (z >= 1) return 0
    return Math.max(0, Math.floor(Math.log2(1 / z)))
  }
  const want = (kind, lv, tx, ty) => {
    const { gen, fetchTile } = live.current
    const key = `${gen}/${kind}/${lv}/${tx}/${ty}`
    const hit = tiles.current.get(key)
    if (hit) {
      hit.t = ++tick.current
      return hit.c
    }
    if (!pending.current.has(key)) {
      pending.current.add(key)
      fetchTile(kind, lv, tx, ty)
        .then((c) => {
          if (c && key.startsWith(`${live.current.gen}/`)) {
            tiles.current.set(key, { c, t: ++tick.current })
            if (tiles.current.size > MAX_TILES) {
              const old = [...tiles.current.entries()].sort((a, b) => a[1].t - b[1].t)
              for (let i = 0; i < old.length - MAX_TILES; i++) tiles.current.delete(old[i][0])
            }
            draw()
          }
        })
        .catch(() => {})
        .finally(() => pending.current.delete(key))
    }
    return null
  }

  useEffect(() => {
    tiles.current.clear()
    pending.current.clear()
    painted.current = []
    draw()
  }, [gen, fetchTile])
  useEffect(() => {
    painted.current = []
    draw()
  }, [props.strokes])

  // the crop frame / split line use the theme accent
  useEffect(() => {
    const f = () => draw()
    window.addEventListener('sz-theme', f)
    return () => window.removeEventListener('sz-theme', f)
  }, [])

  // ------------------------------------------------------------ draw
  const draw = () => {
    cancelAnimationFrame(raf.current)
    raf.current = requestAnimationFrame(paint)
  }
  const paint = () => {
    const c = cv.current
    const el = wrap.current
    if (!c || !el) return
    const dpr = window.devicePixelRatio || 1
    const cw = el.clientWidth
    const ch = el.clientHeight
    if (c.width !== Math.round(cw * dpr) || c.height !== Math.round(ch * dpr)) {
      c.width = Math.round(cw * dpr)
      c.height = Math.round(ch * dpr)
      c.style.width = cw + 'px'
      c.style.height = ch + 'px'
    }
    const p = live.current
    const ctx = c.getContext('2d')
    ctx.setTransform(1, 0, 0, 1, 0, 0)
    ctx.fillStyle = cssVar('--stage', '#2a2a2a')
    ctx.fillRect(0, 0, c.width, c.height)
    const v = view.current
    const z = v.z * dpr
    // at >= 100 % the print pixel grid is snapped to screen pixels (crisp, like Photoshop)
    const snap = z >= 0.999
    const ox = snap ? Math.round(v.x * dpr) : v.x * dpr
    const oy = snap ? Math.round(v.y * dpr) : v.y * dpr
    // visible print rectangle
    const vx0 = Math.max(0, Math.floor(-ox / z))
    const vy0 = Math.max(0, Math.floor(-oy / z))
    const vx1 = Math.min(p.w, Math.ceil((c.width - ox) / z))
    const vy1 = Math.min(p.h, Math.ceil((c.height - oy) / z))
    if (vx1 <= vx0 || vy1 <= vy0) return
    const r = [ox + vx0 * z, oy + vy0 * z, (vx1 - vx0) * z, (vy1 - vy0) * z]
    if (p.backdrop === 'grid') checker(ctx, ...r, dpr)
    else {
      ctx.fillStyle = p.backdrop
      ctx.fillRect(...r)
    }
    const sx = ox + p.w * z * splitRef.current
    const layers = p.mode === 'split' ? [['source', 0, sx], ['result', sx, c.width]] : [[p.mode === 'asli' ? 'source' : 'result', 0, c.width]]
    const lv = level()
    const span = TILE << lv
    // one kind of image (overview, then the tiles the zoom needs) clipped to [cx0, cx1);
    // `under` = the backdrop under each tile (the tile replaces the overview there)
    const drawKind = (g, kind, cx0, cx1, under) => {
      g.save()
      g.beginPath()
      g.rect(cx0, 0, cx1 - cx0, c.height)
      g.clip()
      g.imageSmoothingEnabled = v.z * dpr < 0.999
      g.imageSmoothingQuality = 'high'
      const ov = p.overview && p.overview[kind]
      if (ov) g.drawImage(ov, ox, oy, p.w * z, p.h * z)
      // skip tiles when the overview is already as sharp as the screen
      const ovSharp = ov && ov.width >= p.w * v.z * dpr * 0.98
      if (!ovSharp) {
        for (let ty = Math.floor(vy0 / span); ty * span < vy1; ty++) {
          for (let tx = Math.floor(vx0 / span); tx * span < vx1; tx++) {
            const x0 = tx * span
            const y0 = ty * span
            if (ox + (x0 + span) * z < cx0 || ox + x0 * z > cx1) continue
            const t = want(kind, lv, tx, ty)
            if (t) {
              // edges snapped to device pixels so neighbouring tiles leave no seam
              const rx = Math.round(ox + x0 * z)
              const ry = Math.round(oy + y0 * z)
              const rw = Math.round(ox + (x0 + t.width * (1 << lv)) * z) - rx
              const rh = Math.round(oy + (y0 + t.height * (1 << lv)) * z) - ry
              g.save()
              g.beginPath()
              g.rect(rx, ry, rw, rh)
              g.clip()
              if (under) under(g, rx, ry, rw, rh)
              else g.clearRect(rx, ry, rw, rh)
              g.drawImage(t, rx, ry, rw, rh)
              g.restore()
            }
          }
        }
      }
      g.restore()
    }
    const fillBackdrop = (g, x, y, ww, hh) => {
      if (p.backdrop === 'grid') checker(g, x, y, ww, hh, dpr)
      else {
        g.fillStyle = p.backdrop
        g.fillRect(x, y, ww, hh)
      }
    }
    for (const [kind, cx0, cx1] of layers) drawKind(ctx, kind, cx0, cx1, fillBackdrop)
    // "Lindungi teks" areas: blue diagonal hatching over the print (display only); no
    // overview = no text areas at all (then the 'text' tiles are empty too)
    if (p.hatch && p.overview && p.overview.text) {
      const off = hatchCv.current || (hatchCv.current = document.createElement('canvas'))
      if (off.width !== c.width || off.height !== c.height) {
        off.width = c.width
        off.height = c.height
      }
      const g = off.getContext('2d')
      g.globalCompositeOperation = 'source-over'
      g.clearRect(0, 0, off.width, off.height)
      drawKind(g, 'text', 0, c.width, null)
      g.globalCompositeOperation = 'source-in'
      g.fillStyle = g.createPattern(hatchTile(dpr), 'repeat')
      g.fillRect(0, 0, off.width, off.height)
      g.globalCompositeOperation = 'source-over'
      ctx.drawImage(off, 0, 0)
    }
    // split divider
    if (p.mode === 'split') {
      ctx.fillStyle = cssVar('--accent', '#b7ff72')
      ctx.fillRect(sx - dpr, 0, 2 * dpr, c.height)
      ctx.fillStyle = 'rgba(0,0,0,.7)'
      ctx.fillRect(sx + 6 * dpr, 8 * dpr, (L('asli | hasil', 'original | result').length * 6 + 12) * dpr, 18 * dpr)
      ctx.fillStyle = '#ddd'
      ctx.font = `${11 * dpr}px Segoe UI, sans-serif`
      ctx.fillText(L('asli | hasil', 'original | result'), sx + 12 * dpr, 21 * dpr)
    }
    // eraser strokes: committed ones (Asli), sent ones until the render arrives, the one being drawn
    const strokeList = [...(p.strokes || []), ...painted.current, ...(drag.current?.kind === 'brush' ? [drag.current.stroke] : [])]
    const shape = (pts) => {
      ctx.beginPath()
      pts.forEach(([x, y], i) => (i ? ctx.lineTo(ox + x * z, oy + y * z) : ctx.moveTo(ox + x * z, oy + y * z)))
    }
    if (strokeList.length) {
      ctx.save()
      ctx.lineCap = 'round'
      ctx.lineJoin = 'round'
      for (const st of strokeList) {
        const col = { hapus: 'rgba(255,70,70,.55)', kembalikan: 'rgba(80,220,140,.55)', teks: 'rgba(70,150,255,.5)', 'bukan-teks': 'rgba(255,170,40,.5)', 'spot-tambah': 'rgba(60,230,200,.5)', 'spot-hapus': 'rgba(230,60,200,.5)' }[st.mode] || 'rgba(255,70,70,.55)'
        ctx.strokeStyle = col
        ctx.fillStyle = col
        if (st.fill) {
          shape(st.pts)
          ctx.closePath()
          ctx.fill()
          ctx.lineWidth = 1.5 * dpr
          ctx.stroke()
          continue
        }
        ctx.lineWidth = Math.max(1, 2 * st.r * z)
        ctx.beginPath()
        if (st.pts.length === 1) {
          ctx.arc(ox + st.pts[0][0] * z, oy + st.pts[0][1] * z, Math.max(0.5, st.r * z), 0, 2 * Math.PI)
          ctx.fill()
        } else {
          st.pts.forEach(([x, y], i) => (i ? ctx.lineTo(ox + x * z, oy + y * z) : ctx.moveTo(ox + x * z, oy + y * z)))
          ctx.stroke()
        }
      }
      ctx.restore()
    }
    // the lasso / polygon being drawn: dashed outline, polygon corners as squares
    const open = drag.current?.kind === 'lasso' ? drag.current.pts : p.brush?.tool === 'poligon' && poly.current.length ? [...poly.current, ...(hover.current ? [hover.current] : [])] : null
    if (open) {
      ctx.save()
      shape(open)
      if (drag.current?.kind === 'lasso') ctx.closePath()
      ctx.lineWidth = 2 * dpr
      ctx.strokeStyle = 'rgba(0,0,0,.85)'
      ctx.stroke()
      ctx.setLineDash([5 * dpr, 4 * dpr])
      ctx.lineWidth = 1.5 * dpr
      ctx.strokeStyle = '#ffffff'
      ctx.stroke()
      ctx.setLineDash([])
      if (p.brush?.tool === 'poligon') {
        poly.current.forEach(([x, y], i) => {
          const s = (i === 0 ? 5 : 3.5) * dpr
          ctx.fillStyle = i === 0 ? cssVar('--accent', '#b7ff72') : '#ffffff'
          ctx.strokeStyle = '#000'
          ctx.lineWidth = 1 * dpr
          ctx.fillRect(ox + x * z - s, oy + y * z - s, 2 * s, 2 * s)
          ctx.strokeRect(ox + x * z - s, oy + y * z - s, 2 * s, 2 * s)
        })
      }
      ctx.restore()
    }
    // brush outline at the cursor
    if (p.brush && (p.brush.tool || 'kuas') === 'kuas' && hover.current) {
      const R = Math.max(1.5 * dpr, p.brush.r * z)
      const [hx, hy] = [ox + hover.current[0] * z, oy + hover.current[1] * z]
      ctx.lineWidth = 1 * dpr
      ctx.strokeStyle = 'rgba(0,0,0,.8)'
      ctx.beginPath()
      ctx.arc(hx, hy, R + dpr, 0, 2 * Math.PI)
      ctx.stroke()
      ctx.strokeStyle = '#ffffff'
      ctx.beginPath()
      ctx.arc(hx, hy, R, 0, 2 * Math.PI)
      ctx.stroke()
    }
    // crop box (committed crop shown in Asli; the editable box while cropping)
    const cb = p.cropping ? cropDraft.current : p.crop
    if (cb && p.mode === 'asli') {
      const [a, b, cc, d] = cb
      const X = ox + a * z
      const Y = oy + b * z
      const W = (cc - a) * z
      const H = (d - b) * z
      ctx.fillStyle = p.cropping ? 'rgba(0,0,0,.55)' : 'rgba(0,0,0,.45)'
      ctx.fillRect(0, 0, c.width, Y)
      ctx.fillRect(0, Y + H, c.width, c.height - Y - H)
      ctx.fillRect(0, Y, X, H)
      ctx.fillRect(X + W, Y, c.width - X - W, H)
      if (p.cropping) {
        // rule of thirds, solid border, 8 handles, size label (like Photoshop)
        ctx.strokeStyle = 'rgba(255,255,255,.45)'
        ctx.lineWidth = 1 * dpr
        ctx.beginPath()
        for (const f of [1 / 3, 2 / 3]) {
          ctx.moveTo(X + W * f, Y)
          ctx.lineTo(X + W * f, Y + H)
          ctx.moveTo(X, Y + H * f)
          ctx.lineTo(X + W, Y + H * f)
        }
        ctx.stroke()
        ctx.strokeStyle = '#ffffff'
        ctx.lineWidth = 1.5 * dpr
        ctx.strokeRect(X, Y, W, H)
        const hs = 8 * dpr
        ctx.fillStyle = '#ffffff'
        ctx.strokeStyle = '#000000'
        ctx.lineWidth = 1 * dpr
        for (const [hx, hy] of [[X, Y], [X + W / 2, Y], [X + W, Y], [X + W, Y + H / 2], [X + W, Y + H], [X + W / 2, Y + H], [X, Y + H], [X, Y + H / 2]]) {
          ctx.fillRect(hx - hs / 2, hy - hs / 2, hs, hs)
          ctx.strokeRect(hx - hs / 2, hy - hs / 2, hs, hs)
        }
        const label = `${Math.round(cc - a)} × ${Math.round(d - b)} px · ${L('Enter = terapkan · Esc = batal', 'Enter = apply · Esc = cancel')}`
        ctx.font = `${12 * dpr}px Segoe UI, sans-serif`
        const tw = ctx.measureText(label).width + 12 * dpr
        const ly = Y > 30 * dpr ? Y - 26 * dpr : Y + 6 * dpr
        ctx.fillStyle = 'rgba(0,0,0,.75)'
        ctx.fillRect(X, ly, tw, 20 * dpr)
        ctx.fillStyle = '#ffffff'
        ctx.fillText(label, X + 6 * dpr, ly + 14 * dpr)
      } else {
        ctx.setLineDash([6 * dpr, 4 * dpr])
        ctx.strokeStyle = cssVar('--accent', '#b7ff72')
        ctx.lineWidth = 2 * dpr
        ctx.strokeRect(X, Y, W, H)
        ctx.setLineDash([])
      }
    }
  }

  // redraw on prop changes
  useEffect(() => {
    draw()
  })
  // first fit + refit when the print size changes
  const lastWH = useRef('')
  useEffect(() => {
    const k = `${w}x${h}`
    if (lastWH.current !== k) {
      const prev = lastWH.current
      lastWH.current = k
      if (!prev || view.current.fit) fitView()
      else {
        // keep the same physical zoom/centre ratio when the print size changes
        const [pw, ph] = prev.split('x').map(Number)
        const v = view.current
        const [cw, ch] = size()
        const fx = (cw / 2 - v.x) / (pw * v.z)
        const fy = (ch / 2 - v.y) / (ph * v.z)
        const nz = v.z * (pw / w)
        view.current = { z: nz, x: cw / 2 - fx * w * nz, y: ch / 2 - fy * h * nz, fit: false }
        draw()
        report(null, null)
      }
    }
  }, [w, h, fitView])
  useEffect(() => {
    const el = wrap.current
    if (!el) return
    const ro = new ResizeObserver(() => (view.current.fit ? fitView() : draw()))
    ro.observe(el)
    return () => ro.disconnect()
  }, [fitView])

  // ------------------------------------------------------------ input
  const local = (e) => {
    const r = wrap.current.getBoundingClientRect()
    return [e.clientX - r.left, e.clientY - r.top]
  }
  const toPrint = (sx, sy) => {
    const v = view.current
    return [(sx - v.x) / v.z, (sy - v.y) / v.z]
  }
  useEffect(() => {
    const el = wrap.current
    if (!el) return
    const wheel = (e) => {
      e.preventDefault()
      const [sx, sy] = local(e)
      // pixel deltas (trackpad / pinch = ctrlKey) zoom smoothly; mouse notches step
      const dy = e.deltaMode === 1 ? e.deltaY * 33 : e.deltaMode === 2 ? e.deltaY * 400 : e.deltaY
      if (e.shiftKey && !e.ctrlKey) {
        // Shift + wheel: pan horizontally
        view.current = { ...view.current, x: view.current.x - dy, fit: false }
        draw()
        return
      }
      const f = Math.exp(-dy * (e.ctrlKey ? 0.01 : 0.0025))
      zoomAt(view.current.z * f, sx, sy)
    }
    el.addEventListener('wheel', wheel, { passive: false })
    return () => el.removeEventListener('wheel', wheel)
  }, [])

  useEffect(() => {
    const kd = (e) => {
      const tag = (e.target && e.target.tagName) || ''
      if (tag === 'INPUT' || tag === 'SELECT' || tag === 'TEXTAREA') return
      if (e.code === 'Space' && !space.current) {
        space.current = true
        setCursor('grab')
        e.preventDefault()
      }
      if (live.current.cropping && (e.key === 'Enter' || e.key === 'Escape')) {
        e.preventDefault()
        if (e.key === 'Enter') applyCrop()
        else cancelCrop()
        return
      }
      const mod = e.ctrlKey || e.metaKey
      if (!mod) return
      const [cx, cy] = center()
      if (e.key === '0') { e.preventDefault(); fitView() }
      else if (e.key === '1') { e.preventDefault(); zoomAt(1 / dpr(), cx, cy) }
      else if (e.key === '=' || e.key === '+') { e.preventDefault(); step(1, cx, cy) }
      else if (e.key === '-' || e.key === '_') { e.preventDefault(); step(-1, cx, cy) }
    }
    const ku = (e) => {
      if (e.code === 'Space') {
        space.current = false
        setCursor('grab')
      }
    }
    // a polygon being placed: Enter closes, Backspace = one corner back, Esc cancels it
    // (capture phase: before the app's Esc, which ends the brush)
    const kpoly = (e) => {
      if (!poly.current.length) return
      const tag = (e.target && e.target.tagName) || ''
      if (tag === 'INPUT' || tag === 'SELECT' || tag === 'TEXTAREA') return
      if (e.key === 'Enter') finishPoly()
      else if (e.key === 'Escape') poly.current = []
      else if (e.key === 'Backspace') poly.current = poly.current.slice(0, -1)
      else return
      e.preventDefault()
      e.stopPropagation()
      draw()
    }
    window.addEventListener('keydown', kpoly, true)
    window.addEventListener('keydown', kd)
    window.addEventListener('keyup', ku)
    return () => {
      window.removeEventListener('keydown', kpoly, true)
      window.removeEventListener('keydown', kd)
      window.removeEventListener('keyup', ku)
    }
  }, [fitView])

  useEffect(() => setCursor(brush ? 'crosshair' : 'grab'), [cropping, !!brush])
  useEffect(() => {
    poly.current = []
    draw()
  }, [brush?.tool, brush?.mode, !!brush])
  // a closed area (lasso / polygon) to the app: at least 3 distinct corners
  const sendArea = (pts) => {
    const br = live.current.brush
    const q = pts.filter((p, i) => i === 0 || Math.hypot(p[0] - pts[i - 1][0], p[1] - pts[i - 1][1]) > 1e-6)
    if (!br || q.length < 3) return
    painted.current = [...painted.current, { mode: br.mode, r: 1, pts: q, fill: true }]
    br.onStroke(q, true)
  }
  const finishPoly = () => {
    const pts = poly.current
    poly.current = []
    sendArea(pts)
    draw()
  }

  const nearDivider = (sx, tol) => {
    if (mode !== 'split') return false
    const v = view.current
    return Math.abs(v.x + w * v.z * splitRef.current - sx) < tol
  }

  // ------------------------------------------------------------ mouse, pen and fingers
  // Pointer events: the mouse, a pen and each finger alike. A drag keeps its pointer
  // (pointer capture), so it goes on outside the canvas as a mouse drag always did.
  const fingers = useRef(new Map()) // pointerId -> [sx, sy] of each finger on the canvas
  const pinch = useRef(null) // two fingers: {d, cx, cy, v} = their distance and centre at the start, the view then
  const tapAt = useRef(null) // the finger down now: {id, t, x, y} (a tap is short and still)
  const lastTap = useRef({ t: -1e9, x: 0, y: 0 }) // the last tap, for a double tap
  const touchedAt = useRef(-1e9) // a double click the browser sends after a double tap is not a second one

  const capture = (e) => {
    try {
      wrap.current.setPointerCapture(e.pointerId)
    } catch {
      // the pointer is gone already
    }
  }

  /** a press at (sx, sy): what it starts depends on the tool; true = a drag follows the pointer */
  const begin = (e, sx, sy, touch) => {
    const br = live.current.brush
    const left = e.button === 0
    // a finger takes the split line from a little way off; less with a brush, so it can paint close to it
    const divider = nearDivider(sx, touch ? (br ? 14 : 24) : 6)
    const pan = e.button === 1 || space.current || (!cropping && !br && left && !divider)
    const id = e.pointerId
    if (left && divider && !space.current) {
      drag.current = { kind: 'split', id }
    } else if (br && left && !space.current && br.tool === 'poligon') {
      // a finger sets its corner when it lifts (a second finger to zoom sets none)
      if (touch) {
        drag.current = { kind: 'corner', id, sx, sy }
        return true
      }
      corner(sx, sy, 8)
      return false
    } else if (br && left && !space.current && br.tool === 'laso') {
      drag.current = { kind: 'lasso', id, pts: [toPrint(sx, sy)] }
      draw()
    } else if (br && left && !space.current) {
      const q = toPrint(sx, sy)
      drag.current = { kind: 'brush', id, stroke: { mode: br.mode, r: br.r, pts: [q] } }
      draw()
    } else if (pan) {
      e.preventDefault()
      drag.current = { kind: 'pan', id, sx, sy, x: view.current.x, y: view.current.y }
      setCursor('grabbing')
    } else if (cropping && left) {
      const [px, py] = toPrint(sx, sy)
      const hit = cropHit(sx, sy, touch ? 20 : 7)
      if (hit) {
        // move ('in') or resize at a handle
        drag.current = { kind: 'cropedit', id, hit, p0: [px, py], d0: [...cropDraft.current] }
      } else {
        const q = [Math.max(0, Math.min(w, px)), Math.max(0, Math.min(h, py))]
        drag.current = { kind: 'crop', id, q }
        cropDraft.current = [q[0], q[1], q[0], q[1]]
      }
    } else return false
    return true
  }

  /** a polygon corner at (sx, sy); on the first corner again (within `near` screen px): close */
  const corner = (sx, sy, near) => {
    const q = toPrint(sx, sy)
    const p = poly.current
    const z = view.current.z
    if (p.length >= 3 && Math.hypot((q[0] - p[0][0]) * z, (q[1] - p[0][1]) * z) <= near) finishPoly()
    else poly.current = [...p, q]
    hover.current = q
    draw()
  }

  /** the drag follows its pointer to (mx, my) */
  const follow = (e, mx, my) => {
    const d = drag.current
    if (d.kind === 'pan') {
      view.current = { ...view.current, x: d.x + mx - d.sx, y: d.y + my - d.sy, fit: false }
    } else if (d.kind === 'brush') {
      const q = toPrint(mx, my)
      const pts = d.stroke.pts
      const last = pts[pts.length - 1]
      // a point every ~1/4 brush radius (and at least every 2 screen px)
      const step = Math.max(d.stroke.r / 4, 2 / view.current.z)
      if (Math.hypot(q[0] - last[0], q[1] - last[1]) >= step) pts.push(q)
      hover.current = q
    } else if (d.kind === 'lasso') {
      // a corner every 2 screen px
      const q = toPrint(mx, my)
      const last = d.pts[d.pts.length - 1]
      if (Math.hypot(q[0] - last[0], q[1] - last[1]) * view.current.z >= 2) d.pts.push(q)
      hover.current = q
    } else if (d.kind === 'split') {
      const v = view.current
      splitRef.current = Math.max(0, Math.min(1, (mx - v.x) / (w * v.z)))
      setSplit(splitRef.current)
    } else if (d.kind === 'crop') {
      const [px, py] = toPrint(mx, my)
      const q = [Math.max(0, Math.min(w, px)), Math.max(0, Math.min(h, py))]
      cropDraft.current = [Math.min(d.q[0], q[0]), Math.min(d.q[1], q[1]), Math.max(d.q[0], q[0]), Math.max(d.q[1], q[1])]
    } else if (d.kind === 'cropedit') {
      const [px, py] = toPrint(mx, my)
      const dx = px - d.p0[0]
      const dy = py - d.p0[1]
      let [a, b, c2, e2] = d.d0
      const min = 8
      if (d.hit === 'in') {
        const bw = c2 - a
        const bh = e2 - b
        a = Math.max(0, Math.min(w - bw, a + dx))
        b = Math.max(0, Math.min(h - bh, b + dy))
        c2 = a + bw
        e2 = b + bh
      } else {
        if (d.hit.includes('w')) a = Math.max(0, Math.min(c2 - min, a + dx))
        if (d.hit.includes('e')) c2 = Math.min(w, Math.max(a + min, c2 + dx))
        if (d.hit.includes('n')) b = Math.max(0, Math.min(e2 - min, b + dy))
        if (d.hit.includes('s')) e2 = Math.min(h, Math.max(b + min, e2 + dy))
        // Shift on a corner: keep the original aspect ratio
        if (e.shiftKey && d.hit.length === 2) {
          const r = (d.d0[2] - d.d0[0]) / (d.d0[3] - d.d0[1])
          const nw = c2 - a
          const nh = e2 - b
          if (nw / nh > r) {
            const tw = nh * r
            if (d.hit.includes('w')) a = c2 - tw
            else c2 = a + tw
          } else {
            const th = nw / r
            if (d.hit.includes('n')) b = e2 - th
            else e2 = b + th
          }
        }
      }
      cropDraft.current = [a, b, c2, e2]
    } else return
    report(mx, my)
    draw()
  }

  /** the drag ends: a stroke or an area goes to the app, a crop box stays */
  const finish = () => {
    const d = drag.current
    drag.current = null
    if (!d) return
    if (d.kind === 'brush') {
      painted.current = [...painted.current, d.stroke]
      live.current.brush?.onStroke(d.stroke.pts)
      draw()
      return
    }
    if (d.kind === 'lasso') {
      sendArea(d.pts)
      draw()
      return
    }
    if (d.kind === 'corner') {
      corner(d.sx, d.sy, 22)
      return
    }
    if (d.kind === 'crop' && cropDraft.current) {
      // a click without a drag keeps the previous box
      const c = cropDraft.current
      if (c[2] - c[0] < 8 || c[3] - c[1] < 8) cropDraft.current = live.current.crop ? [...live.current.crop] : [0, 0, w, h]
      draw()
    }
    setCursor('grab')
  }

  /** the drag stops without its effect (a second finger came, the touch was cancelled) */
  const drop = () => {
    const d = drag.current
    drag.current = null
    if (!d) return
    if (d.kind === 'crop') cropDraft.current = live.current.crop ? [...live.current.crop] : [0, 0, w, h]
    else if (d.kind === 'cropedit') cropDraft.current = [...d.d0]
    hover.current = null
    draw()
    setCursor(live.current.brush ? 'crosshair' : 'grab')
  }

  /** two fingers: zoom and pan from here on */
  const startPinch = () => {
    const [a, b] = [...fingers.current.values()]
    pinch.current = { d: Math.max(1, Math.hypot(a[0] - b[0], a[1] - b[1])), cx: (a[0] + b[0]) / 2, cy: (a[1] + b[1]) / 2, v: { ...view.current } }
  }

  const pdown = (e) => {
    const [sx, sy] = local(e)
    const touch = e.pointerType === 'touch'
    if (touch) {
      touchedAt.current = e.timeStamp
      fingers.current.set(e.pointerId, [sx, sy])
      capture(e)
      if (fingers.current.size > 2) return
      if (fingers.current.size === 2) {
        // a second finger: what the first one started is dropped, the two zoom and pan
        drop()
        tapAt.current = null
        startPinch()
        return
      }
      // the second tap of a double tap: a double click
      const lt = lastTap.current
      if (e.timeStamp - lt.t < 350 && Math.hypot(sx - lt.x, sy - lt.y) < 30) {
        lastTap.current = { t: -1e9, x: 0, y: 0 }
        tapAt.current = null
        dblAt(sx, sy)
        return
      }
      tapAt.current = { id: e.pointerId, t: e.timeStamp, x: sx, y: sy }
    }
    if (begin(e, sx, sy, touch) && !touch) capture(e)
  }

  const pmove = (e) => {
    const [mx, my] = local(e)
    if (e.pointerType === 'touch') {
      if (!fingers.current.has(e.pointerId)) return
      fingers.current.set(e.pointerId, [mx, my])
      const pc = pinch.current
      if (pc) {
        const [a, b] = [...fingers.current.values()]
        const nz = Math.max(MIN_Z, Math.min(MAX_Z, (pc.v.z * Math.max(1, Math.hypot(a[0] - b[0], a[1] - b[1]))) / pc.d))
        // the image point under the fingers' first centre stays under their centre
        const px = (pc.cx - pc.v.x) / pc.v.z
        const py = (pc.cy - pc.v.y) / pc.v.z
        view.current = { z: nz, x: (a[0] + b[0]) / 2 - px * nz, y: (a[1] + b[1]) / 2 - py * nz, fit: false }
        draw()
        report(null, null)
        return
      }
    }
    const d = drag.current
    if (d) {
      if (d.id === e.pointerId) follow(e, mx, my)
      return
    }
    if (e.pointerType === 'touch') return
    // the mouse (or a pen) over the image: the cursor, the brush outline, the position
    if (nearDivider(mx, 6)) setCursor('ew-resize')
    else if (space.current) setCursor('grab')
    else if (cropping) setCursor(CROP_CURSOR[cropHit(mx, my)] || 'crosshair')
    else if (brush) setCursor('crosshair')
    else setCursor('grab')
    if (brush) {
      hover.current = toPrint(mx, my)
      draw()
    }
    report(mx, my)
  }

  const pup = (e) => {
    if (e.pointerType === 'touch') {
      if (!fingers.current.delete(e.pointerId)) return
      const ta = tapAt.current
      if (ta && ta.id === e.pointerId) {
        tapAt.current = null
        const [ux, uy] = local(e)
        // a tap: short and still (maybe the first of a double tap)
        if (e.timeStamp - ta.t < 300 && Math.hypot(ux - ta.x, uy - ta.y) < 12) lastTap.current = { t: e.timeStamp, x: ux, y: uy }
      }
      if (pinch.current) {
        pinch.current = null
        if (fingers.current.size >= 2) startPinch()
        else if (fingers.current.size === 1) {
          // the finger still down moves the image on
          const [[id, [sx, sy]]] = fingers.current
          drag.current = { kind: 'pan', id, sx, sy, x: view.current.x, y: view.current.y }
        }
        return
      }
      if (drag.current?.id === e.pointerId) finish()
      if (!fingers.current.size) {
        // no finger on the image: no brush outline, no position
        hover.current = null
        draw()
        report(null, null)
      }
      return
    }
    if (drag.current?.id === e.pointerId) finish()
  }

  const pcancel = (e) => {
    if (e.pointerType === 'touch') {
      fingers.current.delete(e.pointerId)
      tapAt.current = null
      if (pinch.current) {
        pinch.current = null
        return
      }
    }
    if (drag.current?.id === e.pointerId) drop()
  }

  const pleave = (e) => {
    if (e.pointerType === 'touch' || drag.current) return
    hover.current = null
    draw()
    report(null, null)
  }

  const dblAt = (sx, sy) => {
    if (cropping) {
      if (cropHit(sx, sy, 20) === 'in') applyCrop()
      return
    }
    if (brush) {
      // the two clicks (taps) of a double click were corners already
      if (brush.tool === 'poligon' && poly.current.length >= 3) finishPoly()
      return
    }
    if (Math.abs(view.current.z * dpr() - 1) < 1e-6) fitView()
    else zoomAt(1 / dpr(), sx, sy)
  }
  const dbl = (e) => {
    // after a double tap (done above) the browser may send a double click of its own
    if (e.timeStamp - touchedAt.current < 800) return
    dblAt(...local(e))
  }

  return (
    <div className="viewer canvas" ref={wrap} style={{ cursor }} onPointerDown={pdown} onPointerMove={pmove} onPointerUp={pup}
      onPointerCancel={pcancel} onPointerLeave={pleave} onDoubleClick={dbl} onContextMenu={(e) => e.preventDefault()}>
      <canvas ref={cv} />
    </div>
  )
})

export default CanvasViewer
