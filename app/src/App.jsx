import React, { useCallback, useEffect, useMemo, useRef, useState } from 'react'
import { invoke } from '@tauri-apps/api/core'
import { listen } from '@tauri-apps/api/event'
import { open, save } from '@tauri-apps/plugin-dialog'
import { getCurrentWebview } from '@tauri-apps/api/webview'
import logoMark from './logo-mark.svg'
import { SEP_PRESETS, AI_DENOISE, AI_MAX_PX, LOW_DPI, aiScaleFor, ANGLES, DEFAULTS, IMAGE_KEYS, isTextMode, textFineLpi, shirtFor, DPIS, SIZES, LOOK_KEYS, PROJECT_KEYS, mergeSettings, pickSettings, LPI_MAX, LPI_MIN, PATTERNS, PRESETS, SHAPES, newTexture, optLabel, sizeLabel, shirtCss, toJob, toSep, inkName, uniqueNames, rgbHex, hexRgb, okInks, shirtTone, inkSets, isSpotMode, toMarks, marksMinMargin, REG_SHAPES, GRAINS, GRAIN_MAX, hasTexture, plainPathOf, PRESET_KEYS } from './presets.js'
import { BRANDS } from './merek.js'
import { STD, STD_ID, ALL_ID, allCatalog, inkKind, catalogPalette, inkTitle, inkRef, inkLine, splitLine, findInk, okCatalogs, readXlsx, catalogsFromSheets, hexToRgb8, lab8, nearestIn, brandName, inkShort } from './katalog.js'
import CanvasViewer from './CanvasViewer.jsx'
import { Help, Menu, NumField, Row, Seg, Slider, fmt, unpack } from './ui.jsx'
import Icon from './icons.jsx'
import GangSheet from './GangSheet.jsx'
import MockupStudio, { MOCK_DEFAULTS, mergeMock, mockPathOf, pickMock, renderMockup, restoreMockFiles, saveMockFile } from './MockupStudio.jsx'
import { UpdateBar, useUpdater } from './Updater.jsx'
import { THEMES, applyTheme, onSystemTheme } from './theme.js'
import { L, LANGS, getLang, setLang } from './i18n.js'
import { ArtDtf, ArtSablon } from './art.jsx'
import { RecentList, okRecent, MAX_RECENT } from './recent.jsx'
import Shortcuts from './shortcuts.jsx'
import { WEB } from './platform.js'

const PROJ_FILTERS = () => [{ name: L('Proyek StudioZea', 'StudioZea project'), extensions: ['szproj'] }]
const IMG_FILTERS = () => [{ name: L('Gambar', 'Images'), extensions: ['png', 'jpg', 'jpeg', 'webp', 'tif', 'tiff', 'bmp'] }]

// pattern size slider: logarithmic, so 3-10 LPI (big dots) gets as much room as 35-150
const LPI_SPAN = Math.log(LPI_MAX / LPI_MIN)
const lpiToSlider = (v) => Math.round((1000 * Math.log(Math.min(LPI_MAX, Math.max(LPI_MIN, Number(v) || 35)) / LPI_MIN)) / LPI_SPAN)
const sliderToLpi = (t) => {
  const v = LPI_MIN * Math.exp((t / 1000) * LPI_SPAN)
  return v < 10 ? Math.round(v * 2) / 2 : Math.round(v)
}

/** visual picker of the halftone shapes; previews rendered by the engine at the current angle */
function PatternPicker({ shape, angle, onChange }) {
  const [sw, setSw] = useState({}) // angle key -> [{shape, thumb}]
  const key = angle == null ? 'auto' : String(angle)
  useEffect(() => {
    if (sw[key]) return undefined
    const t = setTimeout(() => {
      invoke('pattern_swatches', { angle: angle == null ? null : Number(angle) })
        .then((v) => setSw((m) => ({ ...m, [key]: v })))
        .catch(() => {})
    }, 150)
    return () => clearTimeout(t)
  }, [key])
  const list = sw[key] || Object.values(sw).at(-1) || []
  const thumb = Object.fromEntries(list.map((x) => [x.shape, x.thumb]))
  return (
    <div className="patgrid">
      {SHAPES.map((o) => [o[0], optLabel(o)]).map(([v, l]) => (
        <button key={v} type="button" className={v === shape ? 'pat on' : 'pat'} onClick={() => onChange(v)} title={l}>
          {thumb[v] ? <img src={thumb[v]} alt={l} draggable={false} /> : <span className="patph" />}
          <span className="texname">{l}</span>
        </button>
      ))}
    </div>
  )
}

// settings that are not undo steps (they belong to the batch / gang sheet panels)
const NO_HISTORY = (k) => k.startsWith('batch') || k.startsWith('gang') || k.startsWith('ai')
/** a and b equal on every key except the ones `skip` accepts */
function sameExcept(a, b, skip) {
  const keys = new Set([...Object.keys(a), ...Object.keys(b)])
  for (const k of keys) if (!skip(k) && a[k] !== b[k]) return false
  return true
}

const PATTERN_HINT = () => ({
  interlock: L('Titik bulat seragam di grid yang sama untuk semua warna (45°), terang dan gelap saling mengunci seperti papan catur di nada 50 %. Tanpa bintik acak: paling rapi.',
    'Even round dots on one grid for all colours (45°); light and dark lock like a chessboard at 50 %. No random specks: the cleanest.'),
  bayer: L('Dither teratur (Bayer): pola kotak-kotak kecil yang rapi, gaya retro / pixel. Titik minimal 0,15 mm.', 'Ordered (Bayer) dither: small neat checks, retro / pixel style. Dots at least 0.15 mm.'),
  difusi: L('Dither difusi (Floyd–Steinberg): titik menyebar mengikuti detail gambar, tajam di tepi. Titik minimal 0,15 mm.', 'Diffusion (Floyd–Steinberg) dither: dots follow the detail, sharp at edges. Dots at least 0.15 mm.'),
})

/** a print warning from the backend ({code, a, b, c}) in the interface language */
function warningText(w) {
  const n = (v) => Math.round(v)
  switch (w.code) {
    case 'res':
      return L(`Resolusi sumber rendah: ${n(w.a)} DPI efektif (min. 150), detail bisa blur.`, `Low source resolution: ${n(w.a)} effective DPI (min. 150), details may look blurry.`)
    case 'levels':
      return L(`${n(w.a)} LPI pada ${n(w.b)} DPI hanya punya ${n(w.c)} tingkat nada. Sarankan 600 DPI atau LPI lebih rendah.`, `${n(w.a)} LPI at ${n(w.b)} DPI has only ${n(w.c)} tone levels. Use 600 DPI or a lower LPI.`)
    case 'dot-on-dot':
      return L('LPI ≥ 55 di kaos putih/berwarna: otomatis memakai dot-on-dot (tanpa rosette) supaya nada tetap akurat.', 'LPI ≥ 55 on a white/coloured shirt: dot-on-dot is used (no rosette) to keep the tones accurate.')
    default:
      return String(w.code || w)
  }
}

/** crop box of the same design at `f` times the size, inside the new image */
function scaleCrop(c, f, info) {
  if (!c) return null
  const x0 = Math.min(Math.round(c[0] * f), info.w - 1)
  const y0 = Math.min(Math.round(c[1] * f), info.h - 1)
  return [x0, y0, Math.max(x0 + 1, Math.min(Math.round(c[2] * f), info.w)), Math.max(y0 + 1, Math.min(Math.round(c[3] * f), info.h))]
}

/** eraser strokes of the same design at `f` times the size */
function scaleStrokes(strokes, f) {
  const r2 = (v) => Math.round(v * 100) / 100
  return (strokes || []).map((st) => ({ ...st, r: Math.min(5000, Math.max(0.5, r2(st.r * f))), pts: st.pts.map(([x, y]) => [r2(x * f), r2(y * f)]) }))
}

export default function App() {
  const [img, setImg] = useState(null) // {name, w, h, has_alpha, preview}
  const [s, setS] = useState(DEFAULTS)
  const [res, setRes] = useState(null)
  const [busy, setBusy] = useState(false)
  const [err, setErr] = useState('')
  const [toast, setToast] = useState('')
  const [mode, setMode] = useState('hasil') // asli | latar | hasil | split | mockup
  const [mock, setMock] = useState(MOCK_DEFAULTS) // the mockup studio (MockupStudio.jsx)
  const [backdrop, setBackdrop] = useState('shirt') // grid = transparent (checkerboard) | shirt
  const [cropping, setCropping] = useState(false)
  // eraser tool: size = brush diameter in source image pixels
  const [tab, setTab] = useState('desain') // desain | batch | gang
  // the start page (DTF or sablon); skipped when the choice is remembered (config)
  const [home, setHome] = useState(true)
  const [rememberMode, setRememberMode] = useState(false)
  // images and projects opened lately (start page, empty editor); kept in the config
  const [recent, setRecent] = useState([])
  const [keysOpen, setKeysOpen] = useState(false) // the keyboard shortcuts sheet
  const closeKeys = useCallback(() => setKeysOpen(false), [])
  const [filmView, setFilmView] = useState(null) // sablon: film index shown, null = simulated print
  const [hiddenFilms, setHiddenFilms] = useState([]) // sablon: films switched off in the simulated print (indices)
  const [sec, setSec] = useState('gambar') // side panel section of the Desain tab
  // on a phone the settings are a sheet under the image: lowered, only its tabs and the
  // export button show and the image gets the room
  const [sheetOpen, setSheetOpen] = useState(true)
  const tabRef = useRef(tab)
  tabRef.current = tab
  const homeRef = useRef(home)
  homeRef.current = home
  const upd = useUpdater()
  // the result of "cek update" (the toolbar button has no room for text)
  useEffect(() => {
    if (upd.st.phase === 'terbaru') flash(L(`StudioZea v${upd.version} sudah versi terbaru.`, `StudioZea v${upd.version} is up to date.`))
    else if (upd.st.phase === 'gagal' && !upd.st.version) flash(upd.st.msg)
  }, [upd.st.phase])
  const [gangItems, setGangItems] = useState([])
  const [gangPins, setGangPins] = useState([]) // designs placed by hand: {path, sheet, x, y, rot}
  const gangAddRef = useRef(null) // GangSheet's "add these PNG paths"
  // gang sheet export progress lives here so switching tabs does not lose it
  const [gangRun, setGangRun] = useState(null) // {sheet, sheets, frac} while writing
  const [gangErr, setGangErr] = useState('')
  useEffect(() => {
    const uns = []
    let live = true
    const on = (name, f) => listen(name, f).then((u) => (live ? uns.push(u) : u()))
    on('gang-progress', (e) => setGangRun(e.payload))
    on('gang-done', (e) => {
      const d = e.payload
      setGangRun(null)
      const saved = d.paths.length ? L(` Tersimpan: ${d.paths.join(', ')}`, ` Saved: ${d.paths.join(', ')}`) : ''
      if (d.error) {
        setGangErr(d.error)
        flash(L(`Gang sheet gagal: ${d.error}.${saved}`, `Gang sheet failed: ${d.error}.${saved}`))
      } else if (d.cancelled) flash(L(`Gang sheet dihentikan.${saved}`, `Gang sheet stopped.${saved}`))
      else {
        setGangErr('')
        flash(L(`Gang sheet tersimpan: ${d.paths.join(', ')}`, `Gang sheet saved: ${d.paths.join(', ')}`))
      }
    })
    return () => {
      live = false
      uns.forEach((u) => u())
    }
  }, [])
  const [brushOn, setBrushOn] = useState(false)
  const [brush, setBrush] = useState({ mode: 'hapus', size: 40, tool: 'kuas' }) // tool: kuas | laso | poligon
  const [showText, setShowText] = useState(false) // hatch the "Lindungi teks" areas in the preview
  const hatchRef = useRef(false)
  const [prog, setProg] = useState(null) // {gen, rows, h}
  const [done, setDone] = useState(null) // {gen, ms, checks}
  const [ov, setOv] = useState({}) // kind -> canvas
  const [view, setView] = useState({ zoom: 1, x: null, y: null })
  const viewer = useRef(null)
  const reqId = useRef(0)
  const genRef = useRef(0)
  const toastT = useRef(0)
  // a message under the panel; `act` = {label, run}: a button in it (e.g. Undo)
  const [toastAct, setToastAct] = useState(null)
  const flash = (msg, act = null) => {
    clearTimeout(toastT.current)
    setToast(msg)
    setToastAct(act)
    toastT.current = setTimeout(() => (setToast(''), setToastAct(null)), act ? 15000 : 9000)
  }
  const set = (patch) => setS((o) => ({ ...o, ...patch }))
  const toastEl = toast ? (
    <p className="toast">
      {toast}
      {toastAct && (
        <> <button className="link" type="button" onClick={() => { toastAct.run(); setToast(''); setToastAct(null) }}>{toastAct.label}</button></>
      )}
    </p>
  ) : null
  const [imgPath, setImgPath] = useState(null)
  const imgRef = useRef(img)
  imgRef.current = img
  // AI upscale: progress while running; the original of the open AI result (to go back)
  const [ai, setAi] = useState(null) // {k, done, total}
  const [aiFrom, setAiFrom] = useState(null) // {path, k, result}
  const [aiDev, setAiDev] = useState(null) // {state: belum | gpu | cpu, name, reason}
  const refreshAiDev = () => invoke('ai_device').then(setAiDev).catch(() => {})
  useEffect(() => {
    if (!WEB) refreshAiDev()
  }, [])
  useEffect(() => {
    let u = null
    let live = true
    listen('ai-progress', (e) => setAi((a) => (a ? { ...a, ...e.payload } : a))).then((f) => (live ? (u = f) : f()))
    return () => {
      live = false
      if (u) u()
    }
  }, [])
  const [presets, setPresets] = useState([]) // [{name, settings}]
  const [myInks, setMyInks] = useState(null) // sablon "Tinta saya": {inks, baseAfter}
  // sablon ink catalogues imported from .xlsx (brand colour charts; the standard Pantone
  // one is built in), kept in the local settings file only
  const [catalogs, setCatalogs] = useState([])
  // standard Pantone, the built-in brands (an imported one with the same name replaces
  // its built-in chart), then the other imported ones
  const allCats = useMemo(() => [STD, ...BRANDS.map((b) => catalogs.find((c) => c.id === b.id) || b), ...catalogs.filter((c) => !BRANDS.some((b) => b.id === c.id))], [catalogs])
  const everyCat = useMemo(() => allCatalog(allCats), [allCats])
  const activeCat = s.sepKatalog === ALL_ID ? everyCat : allCats.find((c) => c.id === s.sepKatalog) || STD
  const catPalette = useMemo(() => catalogPalette(activeCat), [activeCat])
  // a brand: the standard Pantone colours it lacks may be added (sepExtra)
  const isBrand = activeCat.id !== STD_ID && activeCat.id !== ALL_ID
  const extraPalette = useMemo(() => (isBrand ? catalogPalette(STD) : []), [isBrand])
  const xlsxRef = useRef(null)
  const [inkPick, setInkPick] = useState(null) // ink row with the catalogue picker open
  const [pickCatId, setPickCatId] = useState(null) // the picker's catalogue ('*' = all)
  const [pickQ, setPickQ] = useState('')
  const myInksRef = useRef(null)
  myInksRef.current = myInks
  // window colour theme (interface only; kept in the config and in localStorage)
  const [theme, setTheme] = useState(() => {
    try {
      const t = localStorage.getItem('sz-theme')
      return THEMES.some(([v]) => v === t) ? t : 'otomatis'
    } catch {
      return 'otomatis'
    }
  })
  // interface language (English by default); setLang re-renders through this state
  const [lang, setLangState] = useState(getLang)
  const chooseLang = (v) => {
    setLang(v)
    setLangState(v)
  }
  useEffect(() => {
    applyTheme(theme)
    if (theme !== 'otomatis') return undefined
    return onSystemTheme(() => applyTheme('otomatis'))
  }, [theme])
  const loaded = useRef(false)

  // ---------------------------------------------------------------- undo / redo of the settings
  // every change of `s` is a step; changes within 400 ms (dragging, typing) are one step
  const hist = useRef({ past: [], future: [], last: DEFAULTS, t: 0, fresh: false })
  const [histN, setHistN] = useState([0, 0])
  const freshHistory = () => (hist.current.fresh = true) // the next settings are a new start (new image, project, saved config)
  useEffect(() => {
    const h = hist.current
    if (h.fresh) {
      Object.assign(h, { past: [], future: [], last: s, t: 0, fresh: false })
      setHistN([0, 0])
      return
    }
    if (s === h.last) return
    // nothing changed, or only the batch / gang sheet options: not an undo step
    if (sameExcept(s, h.last, NO_HISTORY)) {
      h.last = s
      return
    }
    const now = Date.now()
    if (now - h.t > 400 || !h.past.length) {
      h.past.push(h.last)
      if (h.past.length > 100) h.past.shift()
    }
    h.future = []
    h.last = s
    h.t = now
    setHistN([h.past.length, 0])
  }, [s])
  // a restored step keeps the current batch / gang sheet options
  const keepOptions = (snap, now) => ({ ...snap, ...Object.fromEntries(Object.keys(now).filter(NO_HISTORY).map((k) => [k, now[k]])) })
  const undo = () => {
    const h = hist.current
    if (!h.past.length) return
    h.future.push(h.last)
    h.last = keepOptions(h.past.pop(), h.last)
    h.t = 0
    setS(h.last)
    setHistN([h.past.length, h.future.length])
  }
  const redo = () => {
    const h = hist.current
    if (!h.future.length) return
    h.past.push(h.last)
    h.last = keepOptions(h.future.pop(), h.last)
    h.t = 0
    setS(h.last)
    setHistN([h.past.length, h.future.length])
  }

  // ---------------------------------------------------------------- remembered settings + own presets
  useEffect(() => {
    invoke('load_config')
      .then((text) => {
        if (!text) return
        const cfg = JSON.parse(text)
        freshHistory()
        setS((o) => mergeSettings(o, cfg.settings, LOOK_KEYS))
        if (THEMES.some(([v]) => v === cfg.theme)) setTheme(cfg.theme)
        if (cfg.lang === 'id' || cfg.lang === 'en') chooseLang(cfg.lang)
        if (cfg.startMode === 'dtf' || cfg.startMode === 'sablon') {
          setS((o) => ({ ...o, printMode: cfg.startMode }))
          setRememberMode(true)
          setHome(false)
        }
        const mine = cfg.myInks && okInks(cfg.myInks.inks) && cfg.myInks.inks.length && Number.isInteger(cfg.myInks.baseAfter)
          ? { inks: cfg.myInks.inks, baseAfter: Math.min(Math.max(cfg.myInks.baseAfter, 0), cfg.myInks.inks.length) } : null
        setMyInks(mine)
        setCatalogs(okCatalogs(cfg.katalog))
        setRecent(okRecent(cfg.recent))
        // "Tinta saya" remembered: its inks (they are not part of the remembered look)
        setS((o) => (o.sepSet !== 'saya' ? o : mine ? { ...o, sepInks: mine.inks, sepBaseAfter: mine.baseAfter } : { ...o, sepSet: 'auto' }))
        if (Array.isArray(cfg.presets)) {
          setPresets(cfg.presets.filter((p) => p && typeof p.name === 'string' && p.name.trim() && p.settings && typeof p.settings === 'object').slice(0, 100))
        }
        // the mockup studio as it was left (never set: its defaults)
        setMock((m) => mergeMock(m, cfg.mockup))
      })
      .catch(() => {}) // damaged file: start with the defaults
      .finally(() => (loaded.current = true))
    // the mockup's own photo and background picture, kept by the browser engine
    restoreMockFiles(setMock).catch(() => {})
  }, [])
  useEffect(() => {
    if (!loaded.current) return undefined
    const t = setTimeout(() => {
      const text = JSON.stringify({ app: 'StudioZea', version: 1, settings: pickSettings(s, LOOK_KEYS), presets, theme, lang, startMode: rememberMode ? s.printMode : null, myInks, katalog: catalogs, recent, mockup: pickMock(mock) }, null, 1)
      invoke('save_config', { text }).catch(() => {})
    }, 600)
    return () => clearTimeout(t)
  }, [s, presets, theme, lang, rememberMode, myInks, catalogs, recent, mock])

  // ---------------------------------------------------------------- recently opened
  const recentCur = useRef(null) // the entry of the file open now: its print type follows a switch
  const addRecent = (e) => {
    // the browser cannot open a file again by its path (after a reload it is gone)
    if (WEB) return
    recentCur.current = e.path
    setRecent((r) => [{ ...e, t: Date.now() }, ...r.filter((x) => x.path !== e.path)].slice(0, MAX_RECENT))
  }
  const removeRecent = (it) => setRecent((r) => r.filter((x) => x.path !== it.path))
  useEffect(() => {
    const cur = recentCur.current
    if (cur) setRecent((r) => (r.some((x) => x.path === cur && x.mode !== s.printMode) ? r.map((x) => (x.path === cur ? { ...x, mode: s.printMode } : x)) : r))
  }, [s.printMode])

  // ---------------------------------------------------------------- open image
  const sRef = useRef(s)
  sRef.current = s
  // the image file that is open now; `s._src` is the one the settings belong to
  // ({path, ai}), so undo / redo across an AI upscale opens the other file again
  const srcPath = useRef(null)
  const [lostSrc, setLostSrc] = useState(null)
  // opts.autoShirt === false: keep the shirt (a project brings its own)
  // opts.scale: the same design at another size (AI result / back to the original):
  // keep every setting, crop and eraser strokes scaled along, as one undo step
  // opts.ai: the original of an AI result {path, k, result}
  // opts.restore: undo / redo brings this file back; the settings are already right
  // opts.mode: open it as DTF / sablon (a recent file opens as it was last used)
  // opts.recent === false: not added to the recent files (a project adds itself)
  const openPath = useCallback(async (path, opts = {}) => {
    setErr('')
    try {
      const info = await invoke('open_image', { path })
      srcPath.current = path
      setHome(false)
      setImg(info)
      setImgPath(path)
      setRes(null)
      setDone(null)
      setProg(null)
      const o = unpack(await invoke('overview', { kind: 'orig' }))
      setOv(o ? { orig: o.canvas } : {})
      // the shirt that suits the design: the colour of its flat background
      const f = opts.scale
      const _src = { path, ai: opts.ai || null }
      setAiFrom(_src.ai)
      if (opts.restore) return true
      if (!f) {
        setTab('desain') // a new image is edited in the Design tab (also when opened from another tab)
        if (opts.recent !== false) addRecent({ path, name: info.name, kind: 'img', image: path, mode: opts.mode || sRef.current.printMode })
      }
      setLostSrc(null)
      if (f) {
        hist.current.t = 0 // its own step
        setS((o) => ({ ...o, crop: scaleCrop(o.crop, f, info), erase: scaleStrokes(o.erase, f), _src }))
        return true
      }
      const before = { shirtType: sRef.current.shirtType, shirtColor: sRef.current.shirtColor }
      let shirt = opts.autoShirt !== false && sRef.current.autoShirt && info.background ? shirtFor(info.background) : null
      // already that shirt: nothing changes, no message
      if (shirt && shirt.shirtType === before.shirtType && (shirt.shirtType !== 'warna' || shirt.shirtColor === before.shirtColor)) shirt = null
      freshHistory()
      setS((o) => ({ ...o, ...(shirt || {}), ...(opts.mode ? { printMode: opts.mode } : {}), crop: null, erase: [], rotate: 0, mirror: false, bgTolerance: null, bgPockets: null, ...(o.sepSet === 'saya' && myInksRef.current ? { sepInks: myInksRef.current.inks, sepBaseAfter: myInksRef.current.baseAfter } : { sepInks: [], sepBaseAfter: 0, ...(o.sepSet === 'saya' ? { sepSet: 'auto' } : {}) }), _src }))
      setMode('hasil')
      if (shirt) {
        const name = shirt.shirtType === 'hitam' ? L('Hitam', 'Black') : shirt.shirtType === 'putih' ? L('Putih', 'White') : L(`Warna ${shirt.shirtColor}`, `Colour ${shirt.shirtColor}`)
        const was = before.shirtType === 'hitam' ? L('hitam', 'black') : before.shirtType === 'putih' ? L('putih', 'white') : before.shirtColor
        flash(L(`Kaos otomatis: ${name} (sama dengan warna latar desain). Bisa diganti di tab Kaos, atau dimatikan di sana.`, `Auto shirt: ${name} (matches the design background). Change it in the Shirt tab, or turn it off there.`),
          { label: L(`Batalkan (kembali ke kaos ${was})`, `Undo (back to the ${was} shirt)`), run: () => set(before) })
      }
      return true
    } catch (e) {
      setErr(String(e))
      flash(String(e))
      return false
    }
  }, [])

  // ---------------------------------------------------------------- AI upscale
  const effDpi = img && res?.effective_dpi ? res.effective_dpi : null
  const lowRes = !!effDpi && effDpi < LOW_DPI
  const aiFits = (k) => !!img && img.w * k * img.h * k <= AI_MAX_PX
  const aiK = [aiScaleFor(effDpi, s.dpi), 2].find(aiFits) || null
  const runAi = async (k = aiK) => {
    const from = { id: img?.id, path: imgPath }
    if (!img || !imgPath || ai || !k) return
    setErr('')
    setAi({ k, done: 0, total: 0 })
    try {
      const r = await invoke('ai_upscale', { id: from.id, path: from.path, scale: k, denoise: AI_DENOISE[s.aiHalus] ?? 0.5, device: s.aiDevice })
      setAi(null)
      refreshAiDev()
      if (imgRef.current?.id !== from.id) {
        flash(L('Hasil AI siap, tapi gambar sudah berganti. Klik Perbesar lagi pada gambar itu untuk memakainya.', 'The AI result is ready, but another image is open now. Click Upscale on that image again to use it.'))
        return
      }
      // a second upscale of a result still goes back to the very first original
      const prev = aiFrom && aiFrom.result === from.path ? aiFrom : null
      const orig = prev ? { path: prev.path, k: prev.k * k, result: r.path } : { path: from.path, k, result: r.path }
      if (await openPath(r.path, { scale: k, ai: orig })) {
        const how = r.cached ? L('dari cache', 'from the cache') : L(`dalam ${fmt(r.ms / 1000, 1)} detik (${r.device})`, `in ${fmt(r.ms / 1000, 1)} s (${r.device})`)
        flash(L(`Diperbesar ${k}× dengan AI ${how}: ${r.w}×${r.h} px. Ctrl Z kembali ke gambar asli; file baru dibuat saat proyek disimpan.`, `AI upscaled ${k}× ${how}: ${r.w}×${r.h} px. Ctrl Z goes back to the original; a file is written when you save the project.`))
      }
    } catch (e) {
      setAi(null)
      refreshAiDev()
      const m = String(e)
      if (m === 'dibatalkan') flash(L('Perbesar AI dibatalkan.', 'AI Upscale cancelled.'))
      else {
        setErr(`${L('Perbesar AI', 'AI Upscale')}: ${m}`)
        flash(`${L('Perbesar AI', 'AI Upscale')}: ${m}`)
      }
    }
  }
  const backToOriginal = async () => {
    if (!aiFrom || ai) return
    const { path, k } = aiFrom
    if (await openPath(path, { scale: 1 / k })) flash(L(`Kembali ke gambar asli: ${path}`, `Back to the original: ${path}`))
  }
  // undo / redo crossed an AI step: open the image those settings belong to
  useEffect(() => {
    const want = s._src
    if (!want || want.path === srcPath.current) return
    openPath(want.path, { restore: true, ai: want.ai }).then((ok) => {
      if (!ok) setLostSrc(want.path) // moved / deleted: the message is shown, keep working on the open one
      // quick undo + redo: the last step wins
      const now = sRef.current._src
      if (now && now.path !== srcPath.current) openPath(now.path, { restore: true, ai: now.ai })
    })
  }, [s._src, openPath])

  // ---------------------------------------------------------------- projects (.szproj)
  const saveProject = async () => {
    if (!imgPath) return
    const base = (img?.name || 'desain').replace(/\.[^.]+$/, '')
    const p = await save({ defaultPath: `${base}.szproj`, filters: PROJ_FILTERS() })
    if (!p) return
    const path = /\.szproj$/i.test(p) ? p : `${p}.szproj`
    try {
      // an AI result lives in the app cache: now it becomes a file next to the project
      const image = await invoke('keep_ai_image', { path: imgPath, project: path })
      const original = aiFrom ? { from: aiFrom.path, k: aiFrom.k } : undefined
      const text = JSON.stringify({ app: 'StudioZea', version: 1, image, ai: original, settings: pickSettings(s, PROJECT_KEYS) }, null, 1)
      await invoke('save_project', { path, text })
      flash(image === imgPath ? L(`Proyek tersimpan: ${path}`, `Project saved: ${path}`) : L(`Proyek tersimpan: ${path} (hasil AI: ${image})`, `Project saved: ${path} (AI result: ${image})`))
    } catch (e) {
      setErr(String(e))
    }
  }
  const openProject = useCallback(async (path) => {
    setErr('')
    try {
      const proj = JSON.parse(await invoke('load_project', { path }))
      if (!proj || proj.app !== 'StudioZea') throw new Error('NOT_PROJECT')
      const image = typeof proj.image === 'string' ? await invoke('find_project_image', { project: path, image: proj.image }) : null
      // an AI result remembers its original ("use the original")
      const from = image && proj.ai && typeof proj.ai.from === 'string' && (proj.ai.k === 2 || proj.ai.k === 4 || proj.ai.k === 8 || proj.ai.k === 16)
        ? await invoke('find_project_image', { project: path, image: proj.ai.from }) : null
      const orig = from ? { path: from, k: proj.ai.k, result: image } : null
      if (image && !(await openPath(image, { autoShirt: false, ai: orig, recent: false }))) return false // the message is already shown
      freshHistory()
      // a project saved before "Latar pintar" keeps the classic background removal, one
      // saved before the precise tone keeps the classic tone (same result)
      const ps = mergeSettings({ ...DEFAULTS, bgSmart: !!(proj.settings && 'bgSmart' in proj.settings && proj.settings.bgSmart), tone: 'klasik' }, proj.settings, PROJECT_KEYS)
      setS({ ...ps, _src: image ? { path: image, ai: orig } : sRef.current._src })
      setHome(false)
      addRecent({ path, name: path.split(/[\\/]/).pop(), kind: 'proj', image: image || null, mode: ps.printMode })
      if (!image) {
        const msg = L(`Gambar proyek tidak ditemukan: ${proj.image}. Pengaturan sudah dimuat; buka gambarnya lewat "Buka gambar…".`, `Project image not found: ${proj.image}. The settings are loaded; open the image with "Open image…".`)
        setErr(msg)
        flash(msg)
      }
      else flash(L(`Proyek dibuka: ${path}`, `Project opened: ${path}`))
      return true
    } catch (e) {
      const msg = e instanceof SyntaxError || String(e.message || e) === 'NOT_PROJECT'
        ? L('File proyek rusak atau bukan file proyek StudioZea (.szproj).', 'Damaged file or not a StudioZea project (.szproj).')
        : L(`Proyek tidak bisa dibuka: ${e.message || e}`, `Cannot open the project: ${e.message || e}`)
      setErr(msg)
      flash(msg)
      return false
    }
  }, [openPath])
  const pickProject = async () => {
    const p = await open({ multiple: false, filters: PROJ_FILTERS() })
    if (p) openProject(Array.isArray(p) ? p[0] : p)
  }

  // ---------------------------------------------------------------- own presets
  const [presetSel, setPresetSel] = useState('')
  const [presetName, setPresetName] = useState(null) // null = not naming
  const applyOwnPreset = (name) => {
    const p = presets.find((x) => x.name === name)
    setPresetSel(name)
    if (p) setS((o) => mergeSettings(o, p.settings, PRESET_KEYS))
  }
  const saveOwnPreset = () => {
    const name = (presetName || '').trim().slice(0, 60)
    if (!name) return
    const entry = { name, settings: pickSettings(s, PRESET_KEYS) }
    setPresets((ps) => [...ps.filter((x) => x.name !== name), entry].sort((a, b) => a.name.localeCompare(b.name)))
    setPresetSel(name)
    setPresetName(null)
    flash(L(`Preset "${name}" tersimpan.`, `Preset "${name}" saved.`))
  }
  const deleteOwnPreset = (name) => {
    setPresets((ps) => ps.filter((x) => x.name !== name))
    flash(L(`Preset "${name}" dihapus.`, `Preset "${name}" deleted.`))
    if (presetSel === name) setPresetSel('')
  }
  const resetSettings = () => {
    setS((o) => ({ ...DEFAULTS, ...pickSettings(o, IMAGE_KEYS), _src: o._src }))
    setPresetSel('')
    flash(L('Pengaturan kembali ke default.', 'Settings reset to default.'))
  }

  const pick = async () => {
    const p = await open({ multiple: !WEB, filters: IMG_FILTERS() })
    const ps = Array.isArray(p) ? p : p ? [p] : []
    if (ps.length > 1) toBatchRef.current(ps)
    else if (ps.length) openPath(ps[0])
  }

  useEffect(() => {
    let un
    try {
      getCurrentWebview()
        .onDragDropEvent((ev) => {
          if (ev.payload.type === 'drop' && ev.payload.paths?.length) {
            // on the start page a drop opens the file, whatever tab is behind it
            const tabNow = homeRef.current ? 'desain' : tabRef.current
            if (tabNow === 'batch') {
              const ims = ev.payload.paths.filter((x) => /\.(png|jpe?g|webp|tiff?|bmp)$/i.test(x))
              if (ims.length) toBatchRef.current(ims)
              return
            }
            if (tabNow === 'gang') {
              const ims = ev.payload.paths.filter((x) => /\.(png|jpe?g|webp|tiff?|bmp)$/i.test(x))
              if (ims.length && gangAddRef.current) gangAddRef.current(ims)
              else flash(L('Di Gang sheet hanya gambar (PNG, JPG, TIFF, WebP) yang bisa ditambahkan.', 'Only images (PNG, JPG, TIFF, WebP) can be added to a gang sheet.'))
              return
            }
            // several images dropped on the Design tab: export them all (batch)
            const ims = ev.payload.paths.filter((x) => /\.(png|jpe?g|webp|tiff?|bmp)$/i.test(x))
            if (ims.length > 1) return toBatchRef.current(ims)
            const p = ev.payload.paths[0]
            if (/\.szproj$/i.test(p)) {
              if (WEB) flash(L('File proyek hanya bisa dibuka di aplikasi desktop.', 'Project files open in the desktop app only.'))
              else openProject(p)
            } else openPath(p)
          }
        })
        .then((f) => (un = f))
    } catch (_) {}
    return () => un && un()
  }, [openPath, openProject])

  // ---------------------------------------------------------------- process (debounced)
  // re-render only when the job itself changes (not for margin, units, batch / gang options…)
  const jobKey = useMemo(() => JSON.stringify(toJob(s)), [s])
  const job = useMemo(() => JSON.parse(jobKey), [jobKey])
  // undo / redo across an AI step: wait until the image of these settings is open
  const otherSrc = !!s._src && s._src.path !== imgPath && s._src.path !== lostSrc
  // DTF <-> sablon: the image, crop and strokes stay; the gang sheet is DTF only
  const chooseMode = (m) => {
    set({ printMode: m })
    setHome(false)
  }
  // also when a project or undo / redo changes the print type
  useEffect(() => {
    if (s.printMode === 'sablon') {
      setTab((v) => (v === 'gang' ? 'desain' : v))
      setSec((v) => (v === 'halftone' ? 'warna' : v))
    } else setSec((v) => (v === 'warna' ? 'halftone' : v))
    setFilmView(null)
  }, [s.printMode])
  // a recent file: opens as it was last used (DTF / sablon), in the Design tab
  const openRecent = async (it) => {
    const ok = it.kind === 'proj' ? await openProject(it.path) : await openPath(it.path, { mode: it.mode })
    if (ok) return setTab('desain')
    setErr('')
    flash(L(`${it.name} tidak bisa dibuka lagi: mungkin sudah dipindah, diganti nama atau dihapus.`, `${it.name} cannot be opened any more: it may have been moved, renamed or deleted.`),
      { label: L('Hapus dari daftar', 'Remove from the list'), run: () => removeRecent(it) })
  }
  // sablon: the separation settings take part in the result key
  const sablon = s.printMode === 'sablon'
  const sablonRef = useRef(sablon)
  sablonRef.current = sablon
  const sepKey = useMemo(() => JSON.stringify(toSep(s, catPalette, extraPalette)), [s, catPalette, extraPalette])
  // ink names: the catalogue ink chosen by hand, else the catalogue ink with exactly this
  // colour (inks chosen from a catalogue), else the nearest common ink colour
  const catInk = (rgb) => findInk(rgb, allCats, activeCat.id)
  const sameHex = (h, rgb) => h.toLowerCase() === rgbHex(rgb)
  const inkLabel = (rgb, role, name) => {
    if (role === 'underbase' || role === 'highlight') {
      const w = s.sepSet === 'katalog' ? catInk(rgb) : null
      const r = L(...inkName(rgb, role))
      return w && w.cat.id !== STD_ID ? `${r} · ${inkTitle(w.ink, w.cat)}` : r
    }
    if (role === 'spot') {
      const sp = s.sepSpots.find((p) => (p.ink || p.rgb).every((v, k) => v === rgb[k]))
      const c = sp?.name ? null : catInk(rgb)
      return `Spot · ${sp?.name || (c ? inkLine(c.ink, c.cat) : rgbHex(rgb).toUpperCase())}`
    }
    if (name) return name
    const c = catInk(rgb)
    return c ? inkLine(c.ink, c.cat) : L(...inkName(rgb, role))
  }
  const filmLabel = (f) => {
    const own = f.src != null && s.sepInks[f.src] && s.sepInks[f.src].rgb.every((v, k) => v === f.rgb[k]) ? s.sepInks[f.src].name : undefined
    return inkLabel(f.rgb, f.role, own)
  }
  // a sablon batch replaces the current separation: run the open image again after it
  const [reproc, setReproc] = useState(0)
  const procKey = sablon ? `${jobKey}|${sepKey}|${reproc}` : jobKey
  useEffect(() => {
    if (!img || otherSrc) return
    const id = ++reqId.current
    const t = setTimeout(async () => {
      setBusy(true)
      setErr('')
      try {
        if (sablon) {
          // the whole separation at once (films + simulated print)
          const r = await invoke('sep_process', { job, sep: JSON.parse(sepKey) })
          if (id === reqId.current) {
            genRef.current = r.gen
            setRes({ ...r, key: procKey, job, sablon: true })
            setDone({ gen: r.gen, ms: r.ms, checks: null })
            setProg(null)
            setFilmView((v) => (v != null && v < r.films.length ? v : null))
            setOv((old) => ({ orig: old.orig }))
            refreshOverview(r.gen, ['sep', 'source'])
          }
          return
        }
        const r = await invoke('process', { job })
        if (id === reqId.current) {
          genRef.current = r.gen
          setRes({ ...r, key: procKey, job })
          setDone(null)
          setProg({ gen: r.gen, rows: 0, h: r.h })
          setOv((old) => ({ ...old, text: null }))
          refreshOverview(r.gen, ['source', 'result', ...(hatchRef.current ? ['text'] : [])])
        }
      } catch (e) {
        if (id === reqId.current) setErr(String(e))
      } finally {
        if (id === reqId.current) setBusy(false)
      }
    }, sablon ? 500 : 350)
    return () => clearTimeout(t)
  }, [job, img, otherSrc, sablon, sablon ? sepKey : '', reproc])

  // ---------------------------------------------------------------- progressive render
  // overview refreshes are serialised; kinds asked for while one runs are queued
  const ovBusy = useRef(false)
  const ovQueue = useRef(new Set())
  const refreshOverview = useCallback(async (gen, kinds) => {
    kinds.forEach((k) => ovQueue.current.add(k))
    if (ovBusy.current) return
    ovBusy.current = true
    try {
      while (ovQueue.current.size) {
        const ks = [...ovQueue.current]
        ovQueue.current.clear()
        const got = {}
        for (const k of ks) {
          const o = unpack(await invoke(sablonRef.current ? 'sep_overview' : 'overview', { kind: k }))
          if (o && o.gen === genRef.current) got[k] = o.canvas
        }
        setOv((old) => ({ ...old, ...got }))
      }
    } catch (_) {
    } finally {
      ovBusy.current = false
    }
  }, [])
  useEffect(() => {
    const uns = []
    let last = 0
    listen('render-progress', (e) => {
      const p = e.payload
      if (p.gen !== genRef.current) return
      setProg(p)
      const now = performance.now()
      if (now - last > 900) {
        last = now
        refreshOverview(p.gen, ['result'])
      }
    }).then((u) => uns.push(u))
    listen('render-done', (e) => {
      const d = e.payload
      if (d.gen !== genRef.current) return
      setDone(d)
      setProg({ gen: d.gen, rows: d.h, h: d.h })
      refreshOverview(d.gen, ['result'])
    }).then((u) => uns.push(u))
    listen('render-error', (e) => {
      if (e.payload.gen === genRef.current) setErr(String(e.payload.msg))
    }).then((u) => uns.push(u))
    return () => uns.forEach((u) => u())
  }, [refreshOverview])

  const fetchTile = useCallback(async (kind, level, tx, ty) => {
    const o = unpack(await invoke(kind !== 'orig' && sablonRef.current ? 'sep_tile' : 'tile', { kind, level, tx, ty }))
    // only complete tiles are cached by the viewer; partial ones are re-requested
    if (!o || (kind !== 'orig' && o.gen !== genRef.current)) return null
    return o.rows >= o.h ? o.canvas : null
  }, [])
  const fetchOrig = useCallback((k, lv, x, y) => fetchTile('orig', lv, x, y), [fetchTile])
  // sablon: the result layer is the simulated print or one film
  // the simulated print with some films switched off: "sepv:1011.." (one digit per film)
  const nFilms = res?.sablon ? res.films.length : 0
  const visHidden = hiddenFilms.filter((i) => i < nFilms)
  // another number of films: the indices mean other films, show all again
  useEffect(() => setHiddenFilms([]), [nFilms])
  const sepKind = filmView != null ? `film${filmView}` : visHidden.length ? `sepv:${Array.from({ length: nFilms }, (_, i) => (visHidden.includes(i) ? 0 : 1)).join('')}` : 'sep'
  const fetchSep = useCallback((k, lv, x, y) => fetchTile(k === 'result' ? sepKind : k, lv, x, y), [fetchTile, sepKind])
  useEffect(() => {
    if (sablon && res?.sablon && sepKind !== 'sep' && !ov[sepKind]) refreshOverview(res.gen, [sepKind])
  }, [sablon, sepKind, res?.gen])
  const busyAll = busy || (prog && prog.rows < prog.h)
  // the shown result belongs to the current settings and is fully rendered
  const current = !!(res && res.key === procKey && !!res.sablon === sablon)
  const canExport = current && done && done.gen === res.gen && !busyAll

  // ---------------------------------------------------------------- export
  // sablon: the films (black on white with registration marks), the simulated print and
  // an info page (inks, sizes, print order, notes): one ZIP, separate PNG files, one PDF
  // or one PSD (s.sepFormat)
  const filmNames = () => uniqueNames((res?.films || []).map(filmLabel))
  const FORMAT_EXT = { zip: ['ZIP', 'zip'], png: ['PNG', 'png'], pdf: ['PDF', 'pdf'], psd: ['Photoshop (PSD)', 'psd'] }
  const shirtText = () => (s.shirtType === 'hitam' ? L('Hitam', 'Black') : s.shirtType === 'putih' ? L('Putih', 'White') : L(`Warna ${s.shirtColor}`, `Colour ${s.shirtColor}`))
  const setText = () => {
    if (s.sepSet === 'katalog') return activeCat.id === STD_ID ? L('Pantone sablon standar', 'Standard Pantone screen-print') : activeCat.id === ALL_ID ? L('Semua merek', 'All brands') : activeCat.name
    if (s.sepSet === 'cmyk') return 'CMYK'
    if (s.sepSet === 'grayscale') return L('Grayscale / monokrom', 'Grayscale / monochrome')
    const o = setOpts.find((x) => x[0] === s.sepSet)
    return o ? L(o[1], o[2]) : s.sepSet
  }
  const filmOut = (design) => ({
    format: s.sepFormat,
    marks: toMarks(s),
    notes: {
      design: design || img?.name || '',
      date: new Date().toLocaleString(getLang() === 'id' ? 'id-ID' : 'en-GB', { dateStyle: 'medium', timeStyle: 'short' }),
      tz_min: -new Date().getTimezoneOffset(),
      extra: [
        [L('Kaos', 'Shirt'), shirtText()],
        [L('Separasi', 'Separation'), `${s.sepMethod === 'simulasi' ? L('Simulasi', 'Simulated process') : s.sepMethod === 'index' ? 'Index' : 'Spot'} · ${setText()}`],
      ],
    },
  })
  const savedText = (files) => {
    const dir = files[0].replace(/[\\/][^\\/]*$/, '')
    const n = res?.films?.length || 0
    if (WEB) return L(`Diunduh: ${files.join(', ')} (${n} film).`, `Downloaded: ${files.join(', ')} (${n} films).`)
    if (s.sepFormat === 'zip') return L(`Tersimpan 1 file ZIP (${n} film + simulasi + lembar info): ${files[0]}`, `Saved 1 ZIP file (${n} films + simulation + info sheet): ${files[0]}`)
    if (s.sepFormat === 'pdf') return L(`Tersimpan 1 PDF (lembar info + ${n} halaman film ukuran asli): ${files[0]}`, `Saved 1 PDF (info sheet + ${n} film pages at real size): ${files[0]}`)
    if (s.sepFormat === 'psd') return L(`Tersimpan PSD (${n} spot channel) + lembar info PDF di ${dir}`, `Saved the PSD (${n} spot channels) + info sheet PDF in ${dir}`)
    return L(`Tersimpan ${n} film + simulasi + lembar info (PDF & teks) di ${dir}`, `Saved ${n} films + simulation + info sheet (PDF & text) in ${dir}`)
  }
  // the processed print has a vintage texture and the plain print is wanted too
  const dualOut = !!(res?.job?.settings?.distress?.length && s.dualOut !== false)
  const [saving, setSaving] = useState(false)

  // ---------------------------------------------------------------- mockups saved with an export
  // An export with s.mockOut keeps the prints it saved (mock ids, as they look over the
  // shirt); here they become mockups with the mockup studio's last settings (never set:
  // its defaults), saved next to their print files (web: offered as downloads).
  const mockRef = useRef(mock)
  mockRef.current = mock
  // the halftone spacing the studio shows the print with
  const mockLpi = () => Number(s.printMode === 'sablon' ? s.sepLpi : res?.screen?.lpi || s.lpi) || 0
  /** items: [{id, path (of the print), cm: {w, h}, shirt (hex), lpi}] -> {saved, failed} */
  const saveMockups = async (items) => {
    const saved = []
    const failed = []
    for (const it of items) {
      if (!it.id) continue
      try {
        const pk = unpack(await invoke('mock_print', { id: it.id }))
        if (!pk) throw new Error(L('gambar cetak kosong', 'empty print'))
        const { blob, ext, tag } = await renderMockup(mockRef.current, pk.canvas, it.shirt, it.cm, it.lpi)
        pk.canvas.width = pk.canvas.height = 0
        const path = mockPathOf(it.path, tag, ext)
        saved.push(String((await saveMockFile(path, blob)) || path))
      } catch (e) {
        failed.push(String(e?.message || e))
      }
    }
    return { saved, failed }
  }
  const mockText = ({ saved, failed }) => {
    const names = saved.map((p) => p.split(/[\\/]/).pop()).join(', ')
    return (saved.length ? ` Mockup: ${names}.` : '') + (failed.length ? L(` Mockup tidak tersimpan: ${failed[0]}`, ` Mockup not saved: ${failed[0]}`) : '')
  }
  const exportFilms = async () => {
    if (!canExport || !res?.sablon || saving) return
    const base = (img?.name || 'desain').replace(/\.[^.]+$/, '')
    const [fname, ext] = FORMAT_EXT[WEB && s.sepFormat === 'png' ? 'zip' : s.sepFormat] || FORMAT_EXT.zip
    const dual = dualOut
    const p = await save({ defaultPath: `${base}_sablon_${res.films.length}film${dual ? '_vintage' : ''}.${ext}`, filters: [{ name: fname, extensions: [ext] }] })
    if (!p) return
    setSaving(true)
    try {
      const plainPath = dual ? plainPathOf(p) : null
      const mk = s.mockOut !== false
      const at = { cm: { w: res.width_cm, h: res.height_cm }, shirt: shirtCss(s), lpi: mockLpi() }
      const r = await invoke('sep_export', { path: p, names: filmNames(), marginMm: Number(s.sepMargin) || 0, out: filmOut(), plainPath, mock: mk })
      const files = r.files
      // the simulated prints: vintage (or the only one) and plain, as mockups
      const extra = mk && r.mock?.length ? mockText(await saveMockups(r.mock.map((id, k) => ({ ...at, id, path: k ? plainPath : p })))) : ''
      flash((dual ? savedDualText(files) : savedText(files)) + extra)
    } catch (e) {
      setErr(String(e))
    } finally {
      setSaving(false)
    }
  }
  // the films of a vintage + plain export: two sets of the same kind
  const savedDualText = (files) => {
    const n = res?.films?.length || 0
    const tag = (f) => (/_biasa/i.test(f.split(/[\\/]/).pop()) ? 'b' : 'v')
    const main = (t) => files.filter((f) => tag(f) === t && !/_info\.(pdf|txt)$|_\d\d_[^\\/]*\.png$/i.test(f))
    const [v, b] = [main('v'), main('b')]
    const list = [...v, ...b].map((f) => f.split(/[\\/]/).pop()).join(' · ')
    if (WEB) return L(`Diunduh vintage + biasa: ${files.join(', ')} (${n} film masing-masing).`, `Downloaded vintage + plain: ${files.join(', ')} (${n} films each).`)
    const dir = files[0].replace(/[\\/][^\\/]*$/, '')
    if (!b.length) return L(`Tersimpan versi vintage (${n} film) di ${dir}; versi biasa tidak dibuat (tidak ada tekstur aktif).`, `Saved the vintage version (${n} films) in ${dir}; no plain version (no active texture).`)
    return L(`Tersimpan 2 versi, ${n} film masing-masing: vintage + biasa (tanpa tekstur) di ${dir}: ${list}`, `Saved 2 versions, ${n} films each: vintage + plain (no texture) in ${dir}: ${list}`)
  }
  const exportPng = async () => {
    if (!canExport || saving) return
    if (res?.sablon) return exportFilms()
    const js = res.job.settings
    const pat = typeof js.pattern === 'string' ? js.pattern : 'am'
    const base = (img?.name || 'desain').replace(/\.[^.]+$/, '')
    const dual = dualOut
    const name = `${base}_${res.width_cm.toFixed(0)}x${res.height_cm.toFixed(0)}cm_${res.dpi}dpi_${pat === 'am' ? js.lpi + 'lpi-' + js.shape : pat}${dual ? '_vintage' : ''}.png`
    const p = await save({ defaultPath: name, filters: [{ name: 'PNG', extensions: ['png'] }] })
    if (!p) return
    setSaving(true)
    try {
      const mk = s.mockOut !== false
      const at = { cm: { w: res.width_cm, h: res.height_cm }, shirt: shirtCss(s), lpi: mockLpi() }
      const plainPath = dual ? plainPathOf(p) : null
      const r = await invoke('export_png', { path: p, marginMm: Number(s.marginMm) || 0, plainPath, mock: mk })
      const mb = (b) => (b / 1e6).toFixed(1)
      const extra = mk ? mockText(await saveMockups([{ ...at, id: r.mock, path: p }, { ...at, id: r.plain?.mock, path: plainPath }])) : ''
      if (r.plain) {
        flash(L(`Tersimpan 2 file (${r.w}×${r.h} px): vintage ${r.path} (${mb(r.bytes)} MB) dan biasa tanpa tekstur ${r.plain.path} (${mb(r.plain.bytes)} MB). Cek: semi-transparan ${r.checks.semi + r.plain.checks.semi}, titik kecil ${r.checks.tiny + r.plain.checks.tiny}.`,
          `Saved 2 files (${r.w}×${r.h} px): vintage ${r.path} (${mb(r.bytes)} MB) and plain, no texture ${r.plain.path} (${mb(r.plain.bytes)} MB). Check: semi-transparent ${r.checks.semi + r.plain.checks.semi}, tiny dots ${r.checks.tiny + r.plain.checks.tiny}.`) + extra)
      } else {
        flash(L(`Tersimpan: ${r.path} (${mb(r.bytes)} MB, ${r.w}×${r.h} px). Cek: semi-transparan ${r.checks.semi}, titik kecil ${r.checks.tiny}.`, `Saved: ${r.path} (${mb(r.bytes)} MB, ${r.w}×${r.h} px). Check: semi-transparent ${r.checks.semi}, tiny dots ${r.checks.tiny}.`) + extra)
      }
    } catch (e) {
      setErr(String(e))
    } finally {
      setSaving(false)
    }
  }

  // ---------------------------------------------------------------- eraser
  // the viewer works in source pixels (Asli) or print pixels (other views); strokes are
  // stored in source pixels so they stay on the design whatever the crop, trim or size
  const asliView = mode === 'asli' || !res
  const box = res?.src_box
  // the print shows the design turned / mirrored (res.job): oriented size of the source box
  const ori = { rot: res?.job?.rotate || 0, mir: !!res?.job?.mirror }
  const [bw, bh] = box ? [box[2] - box[0], box[3] - box[1]] : [0, 0]
  const [ow, oh] = ori.rot % 180 === 90 ? [bh, bw] : [bw, bh]
  const printScale = box ? [ow / res.w, oh / res.h] : null // source px per print px
  const viewToSrc = ([x, y]) => {
    if (asliView) return [x, y]
    // undo the mirror (of the turned design), then the clockwise turn
    const u = ori.mir ? ow - x * printScale[0] : x * printScale[0]
    const v = y * printScale[1]
    const [px, py] = ori.rot === 90 ? [v, bh - u] : ori.rot === 180 ? [bw - u, bh - v] : ori.rot === 270 ? [bw - v, u] : [u, v]
    return [box[0] + px, box[1] + py]
  }
  // a brush stroke, or a closed area (lasso / polygon: fill, r not used)
  const addStroke = (pts, fill = false) => {
    const r2 = (v) => Math.round(v * 100) / 100
    const stroke = { mode: brush.mode, r: fill ? 1 : brush.size / 2, pts: pts.map((q) => viewToSrc(q).map(r2)), ...(brush.mode === 'spot-tambah' ? { layer: brush.layer || 0 } : {}), ...(fill ? { fill: true } : {}) }
    hist.current.t = 0 // every stroke is its own undo step
    setS((o) => ({ ...o, erase: [...(o.erase || []), stroke] }))
  }
  const brushView = brushOn && img && !cropping ? { r: brush.size / 2 / (asliView ? 1 : printScale[0]), mode: brush.mode, tool: brush.tool || 'kuas', onStroke: addStroke } : null
  // turn by +-90 keeping the printed size of the design (width <- height)
  // the printed size stays: a turn by 90° makes the old height the new width.
  // a0 = height / width of the design unturned (from the last render, whatever its turn)
  const orient = (next) => {
    const a0 = res ? ((res.job?.rotate || 0) % 180 === 0 ? res.height_cm / res.width_cm : res.width_cm / res.height_cm) : null
    setS((o) => {
      const r0 = o.rotate || 0
      const { rotate, mirror } = next(o)
      const r1 = ((rotate % 360) + 360) % 360
      let widthCm = o.widthCm
      if (a0 && Number(o.widthCm) > 0 && r0 % 180 !== r1 % 180) widthCm = Math.round(o.widthCm * (r0 % 180 === 0 ? a0 : 1 / a0) * 1e6) / 1e6
      return { ...o, rotate: r1, mirror, widthCm }
    })
  }
  const turn = (d) => orient((o) => ({ rotate: (o.rotate || 0) + d, mirror: !!o.mirror }))
  // the text brushes exist only with "Lindungi teks"
  const textBrushes = !!s.protectText && s.halftoneOn
  useEffect(() => {
    if (!textBrushes && isTextMode(brush.mode)) {
      setBrush((b) => ({ ...b, mode: 'hapus' }))
      setBrushOn(false)
    }
  }, [textBrushes, brush.mode])
  // two brush tools share the brush: the eraser (hapus / kembalikan, Image tab) and the
  // text brush (teks / bukan-teks, Halftone tab, with "Lindungi teks")
  const textTool = isTextMode(brush.mode)
  const spotTool = isSpotMode(brush.mode)
  // which tool a stroke belongs to: the eraser, the text brush or the spot brush
  const toolOf = (m) => (isTextMode(m) ? 'text' : isSpotMode(m) ? 'spot' : 'erase')
  const pickBrush = (text) => {
    if (!img || (text && !textBrushes)) return
    setCropping(false)
    if (brushOn && textTool === text && !spotTool) {
      setBrushOn(false)
      return
    }
    if (textTool !== text || spotTool) setBrush((b) => ({ ...b, mode: text ? 'teks' : 'hapus' }))
    setBrushOn(true)
  }
  // the spot brush for spot layer j: add to it / take out of every spot layer
  const spotBrush = (j, mode) => {
    if (!img) return
    setCropping(false)
    if (brushOn && brush.mode === mode && (mode === 'spot-hapus' || brush.layer === j)) {
      setBrushOn(false)
      return
    }
    setBrush((b) => ({ ...b, mode, layer: j }))
    setBrushOn(true)
  }
  const toggleBrush = () => pickBrush(false)
  // a brush works on the print / the original, not on the mockup
  useEffect(() => {
    if (brushOn && mode === 'mockup') setMode('hasil')
  }, [brushOn])
  // a shirt colour picked in the mockup studio (the print is made again for it)
  const setShirtHex = (h) => {
    const v = String(h).toLowerCase()
    if (v === '#000000') set({ shirtType: 'hitam' })
    else if (v === '#ffffff') set({ shirtType: 'putih' })
    else set({ shirtType: 'warna', shirtColor: v })
  }
  const eraserOn = brushOn && toolOf(brush.mode) === 'erase'
  const textBrushOn = brushOn && textTool
  const textStrokes = s.erase.filter((st) => isTextMode(st.mode)).length
  const spotStrokes = s.erase.filter((st) => isSpotMode(st.mode)).length
  const eraseStrokes = s.erase.length - textStrokes - spotStrokes
  const clearStrokes = (text) => set({ erase: s.erase.filter((st) => toolOf(st.mode) !== (text === 'spot' ? 'spot' : text ? 'text' : 'erase')) })
  // the hatching of the protected areas: while the text brush is on, or when asked for
  const hatch = !sablon && textBrushes && (textBrushOn || showText)
  hatchRef.current = hatch
  // its overview, when the hatching is shown
  useEffect(() => {
    if (hatch && res && !ov.text) refreshOverview(res.gen, ['text'])
  }, [hatch, res?.gen])
  const sizeBrush = (f) =>
    setBrush((b) => {
      let n = Math.round(b.size * f)
      if (n === b.size) n += f > 1 ? 1 : -1
      return { ...b, size: Math.max(1, Math.min(1000, n)) }
    })
  const brushMm = printScale && res ? ` · ${((brush.size / printScale[0] / res.dpi) * 25.4).toFixed(1)} mm` : ''

  // ---------------------------------------------------------------- keyboard shortcuts
  // Ctrl+Z / Ctrl+Y (Ctrl+Shift+Z) undo/redo, Ctrl+O image, Ctrl+Shift+O project, Ctrl+S project, Ctrl+E export.
  // Zoom keys (Ctrl 0/1/+/-), Enter/Esc for crop and Space-pan live in CanvasViewer.
  const keys = useRef(null)
  keys.current = { tab, home, undo, redo, pick, pickProject, saveProject, exportPng, canExport, imgPath, cropping, brushOn, toggleBrush, sizeBrush, setBrushOn }
  useEffect(() => {
    const typing = (el) => el && (el.isContentEditable || el.tagName === 'TEXTAREA' ||
      (el.tagName === 'INPUT' && !['range', 'checkbox', 'radio', 'button'].includes(el.type)))
    const kd = (e) => {
      const k = keys.current
      // ? (or F1): the list of shortcuts, anywhere
      if ((e.key === '?' || e.key === 'F1') && !e.ctrlKey && !e.metaKey && !e.altKey && !typing(e.target) && e.target?.tagName !== 'SELECT') {
        e.preventDefault()
        setKeysOpen(true)
        return
      }
      if (k.tab !== 'desain' && !k.home) return
      const key = e.key.toLowerCase()
      // the start page: only opening files
      if (k.home && !((e.ctrlKey || e.metaKey) && !e.altKey && key === 'o')) return
      if (!(e.ctrlKey || e.metaKey || e.altKey)) {
        // eraser: E on/off, [ ] size, Esc done (like Photoshop)
        if (typing(e.target) || e.target?.tagName === 'SELECT') return
        if (key === 'e' && !e.repeat) k.toggleBrush()
        else if (e.key === '[') k.sizeBrush(1 / 1.2)
        else if (e.key === ']') k.sizeBrush(1.2)
        else if (e.key === 'Escape' && k.brushOn && !k.cropping) k.setBrushOn(false)
        return
      }
      if (e.altKey) return
      if (key === 'z' || key === 'y') {
        if (typing(e.target)) return // the text field's own undo
        e.preventDefault()
        if (k.cropping) return
        if (key === 'y' || e.shiftKey) k.redo()
        else k.undo()
        return
      }
      const act = key === 'o' ? (e.shiftKey ? 'pickProject' : 'pick') : key === 's' && !e.shiftKey ? 'saveProject' : key === 'e' && !e.shiftKey ? 'exportPng' : null
      if (!act) return
      e.preventDefault()
      if (WEB && (act === 'saveProject' || act === 'pickProject')) {
        flash(L('Versi web tidak memakai file proyek; pengaturan tersimpan otomatis di browser ini.', 'The web version has no project files; the settings are kept in this browser.'))
        return
      }
      if (e.repeat) return
      // a field being typed in commits on blur; run after that has re-rendered
      if (typing(document.activeElement)) document.activeElement.blur()
      setTimeout(() => {
        const k2 = keys.current
        if (act === 'saveProject' && !k2.imgPath) flash(L('Buka gambar dulu, baru proyek bisa disimpan.', 'Open an image first, then save the project.'))
        else if (act === 'exportPng' && !k2.canExport) flash(L('Belum bisa export: tunggu render selesai (atau buka gambar dulu).', 'Cannot export yet: wait for the render (or open an image first).'))
        else k2[act]()
      }, 0)
    }
    window.addEventListener('keydown', kd)
    return () => window.removeEventListener('keydown', kd)
  }, [])

  // ---------------------------------------------------------------- batch export
  // many images, the same settings; background automatic per image, no crop / eraser
  const [batch, setBatch] = useState({ files: [], dir: null, running: false, cur: null, log: [], done: null })
  // a DTF batch with mockups: the shirt and halftone of its prints; their mockups are made
  // one after the other while the batch goes on
  const batchMock = useRef(null)
  const mockQueue = useRef(Promise.resolve())
  const markMockups = (i, n) => setBatch((b) => ({ ...b, log: b.log.map((x) => (x.i === i && x.state === 'ok' ? { ...x, mockups: n } : x)) }))
  useEffect(() => {
    const uns = []
    listen('batch-item', (e) => {
      const it = e.payload
      setBatch((b) => ({ ...b, cur: it, log: it.state === 'ok' || it.state === 'gagal' ? [...b.log, it] : b.log }))
      const bm = batchMock.current
      if (it.state === 'ok' && it.mock?.length && bm && it.cm) {
        const items = it.mock.map((id, k) => ({ id, path: it.files[k] || it.files[0], cm: { w: it.cm[0], h: it.cm[1] }, shirt: bm.shirt, lpi: bm.lpi }))
        mockQueue.current = mockQueue.current.then(() => saveMockups(items)).then((r) => markMockups(it.i, r.saved.length), () => {})
      }
    }).then((u) => uns.push(u))
    listen('batch-done', (e) => {
      const d = e.payload
      setBatch((b) => ({ ...b, running: false, cur: null, done: d }))
      refreshAiDev()
      flash(d.cancelled ? L(`Export banyak dihentikan: ${d.ok} berhasil, ${d.failed} gagal.`, `Batch export stopped: ${d.ok} done, ${d.failed} failed.`) : L(`Export banyak selesai: ${d.ok} berhasil, ${d.failed} gagal.`, `Batch export finished: ${d.ok} done, ${d.failed} failed.`))
    }).then((u) => uns.push(u))
    return () => uns.forEach((u) => u())
  }, [])
  const dirOf = (p) => p.replace(/[\\/][^\\/]*$/, '')
  // add images to the batch list (no doubles, sorted) and show the batch tab
  const toBatch = (paths) => {
    const ims = paths.filter((x) => /\.(png|jpe?g|webp|tiff?|bmp)$/i.test(x))
    if (!ims.length) return
    if (WEB) {
      // no batch export in the browser: the first image opens
      openPath(ims[0])
      flash(L('Versi web membuka satu gambar sekaligus; export banyak ada di aplikasi desktop.', 'The web version opens one image at a time; batch export is in the desktop app.'))
      return
    }
    setBatch((b) => (b.running ? b : { ...b, files: [...new Set([...b.files, ...ims])].sort((x, y) => x.localeCompare(y)), dir: b.dir || dirOf(ims[0]), log: [], done: null }))
    setHome(false)
    if (tabRef.current !== 'batch') {
      setTab('batch')
      flash(L(`${ims.length} gambar masuk ke Export banyak.`, `${ims.length} images added to Batch export.`))
    }
  }
  const toBatchRef = useRef(toBatch)
  toBatchRef.current = toBatch
  const pickBatchFiles = async () => {
    const p = await open({ multiple: true, filters: IMG_FILTERS() })
    if (p) toBatch(Array.isArray(p) ? p : [p])
  }
  const removeBatchFile = (p) => setBatch((b) => (b.running ? b : { ...b, files: b.files.filter((x) => x !== p), log: [], done: null }))
  // small previews of the batch images and of the recent files on the start page / in the
  // empty editor (loaded one after the other, kept per path)
  const [thumbs, setThumbs] = useState({})
  const thumbBusy = useRef(false)
  const recentImgs = (home || (tab === 'desain' && !img) ? recent.map((r) => r.image).filter(Boolean) : []).join('\n')
  useEffect(() => {
    if (thumbBusy.current) return
    const todo = [...new Set([...batch.files, ...(recentImgs ? recentImgs.split('\n') : [])])].filter((p) => !(p in thumbs))
    if (!todo.length) return
    thumbBusy.current = true
    ;(async () => {
      const got = {}
      for (const p of todo) {
        try {
          got[p] = unpack(await invoke('file_thumb', { path: p }))?.canvas.toDataURL() || null
        } catch (_) {
          got[p] = null
        }
        setThumbs((t) => ({ ...t, [p]: got[p] }))
      }
      thumbBusy.current = false
      setThumbs((t) => ({ ...t }))
    })()
  }, [batch.files, thumbs, recentImgs])
  const pickBatchDir = async () => {
    const p = await open({ directory: true, multiple: false, defaultPath: batch.dir || undefined })
    if (p) setBatch((b) => ({ ...b, dir: Array.isArray(p) ? p[0] : p }))
  }
  const sepBatchStop = useRef(false)
  const startSepBatch = async () => {
    const js = toJob(s)
    const sep = toSep(s, catPalette, extraPalette)
    const fitCm = s.batchFit === 'kotak' ? [Number(s.batchW), Number(s.batchH)] : null
    // a vintage look: the plain films too (from the same separation settings)
    const dual = js.settings.distress.length > 0 && s.dualOut !== false
    const mk = s.mockOut !== false
    const look = { shirt: shirtCss(s), lpi: Number(s.sepLpi) || 0 }
    const { files, dir } = batch
    const slash = dir.includes('\\') ? '\\' : '/'
    sepBatchStop.current = false
    setBatch((b) => ({ ...b, running: true, cur: null, log: [], done: null }))
    let ok = 0
    let failed = 0
    const n = files.length
    for (let i = 0; i < n && !sepBatchStop.current; i++) {
      const name = files[i].split(/[\\/]/).pop()
      setBatch((b) => ({ ...b, cur: { i, n, name, state: 'sep', frac: 0 } }))
      let it
      try {
        const r = await invoke('sep_batch_one', { path: files[i], job: js, sep, fitCm })
        const base = name.replace(/\.[^.]+$/, '')
        const out = `${dir}${slash}${base}_${r.width_cm.toFixed(0)}x${r.height_cm.toFixed(0)}cm_sablon_${r.films.length}film${dual ? '_vintage' : ''}.png`
        const w = await invoke('sep_export', { path: out, names: uniqueNames(r.films.map(filmLabel)), marginMm: Number(s.sepMargin) || 0, gen: r.gen, unique: true, out: filmOut(name), plainPath: dual ? plainPathOf(out) : null, mock: mk })
        ok++
        it = { i, n, name, state: 'ok', frac: 1, msg: w.files[0], films: r.films.length }
        if (mk && w.mock?.length) {
          const m = await saveMockups(w.mock.map((id, k) => ({ ...look, id, path: k ? plainPathOf(out) : out, cm: { w: r.width_cm, h: r.height_cm } })))
          it.mockups = m.saved.length
        }
      } catch (e) {
        failed++
        it = { i, n, name, state: 'gagal', frac: 0, msg: String(e) }
      }
      setBatch((b) => ({ ...b, log: [...b.log, it] }))
    }
    const cancelled = sepBatchStop.current
    setBatch((b) => ({ ...b, running: false, cur: null, done: { ok, failed, cancelled } }))
    setReproc((x) => x + 1)
    flash(cancelled ? L(`Export banyak dihentikan: ${ok} berhasil, ${failed} gagal.`, `Batch export stopped: ${ok} done, ${failed} failed.`) : L(`Export banyak selesai: ${ok} berhasil, ${failed} gagal.`, `Batch export finished: ${ok} done, ${failed} failed.`))
  }
  const startBatch = async () => {
    if (sablon) return startSepBatch()
    const js = toJob(s)
    const ss = js.settings
    const pat = typeof ss.pattern === 'string' ? ss.pattern : 'am'
    const suffix = `_${ss.dpi}dpi_${ss.halftone_area === 0 ? 'tanpa-halftone' : (ss.true_dots ? 'titik-warna-' : '') + (pat === 'am' ? ss.lpi + 'lpi-' + ss.shape : pat)}`
    setBatch((b) => ({ ...b, running: true, cur: null, log: [], done: null }))
    const mk = s.mockOut !== false
    batchMock.current = mk ? { shirt: shirtCss(s), lpi: Number(s.lpi) || 0 } : null
    try {
      // plain: with a vintage texture each image is saved _vintage and _biasa; mock: each
      // print also as a mockup
      await invoke('batch_export', { paths: batch.files, outDir: batch.dir, job: js, fitCm: s.batchFit === 'kotak' ? [Number(s.batchW), Number(s.batchH)] : null, marginMm: Number(s.marginMm) || 0, suffix, plain: s.dualOut !== false, mock: mk, ai: s.batchAi ? AI_DENOISE[s.aiHalus] ?? 0.5 : null, aiDevice: s.aiDevice })
    } catch (e) {
      setBatch((b) => ({ ...b, running: false }))
      flash(String(e))
    }
  }

  // the open design, exported to the app cache, for the gang sheet
  const addCurrentToGang = img
    ? async () => {
        if (!canExport) throw new Error(L('Desain belum siap: tunggu render selesai di tab Desain.', 'Design not ready: wait for the render in the Design tab.'))
        const base = (img.name || 'desain').replace(/\.[^.]+$/, '')
        const path = await invoke('gang_temp_path', { name: base })
        await invoke('export_png', { path })
        return { path, name: `${base} (${fmt(res.width_cm)}×${fmt(res.height_cm)} cm)` }
      }
    : null
  const makeTestSheet = async () => {
    const kaos = s.shirtType === 'putih' ? 'putih' : 'hitam'
    const p = await save({ defaultPath: `studiozea_test-sheet_kaos-${kaos}_${s.dpi}dpi.png`, filters: [{ name: 'PNG', extensions: ['png'] }] })
    if (!p) return
    try {
      const r = await invoke('test_sheet', { kaos, dpi: Number(s.dpi), path: p })
      flash(L(`Lembar uji tersimpan: ${r.path} (22 × 30 cm). Cetak 100 %, pres, lalu cuci beberapa kali.`, `Test sheet saved: ${r.path} (22 × 30 cm). Print at 100 %, press, then wash a few times.`))
    } catch (e) {
      setErr(String(e))
    }
  }

  const applyPreset = (id) => {
    const p = PRESETS.find((x) => x.id === id)
    if (p) set(p.set)
  }

  const heightCm = res && s.widthCm ? (res.height_cm * s.widthCm) / res.width_cm : null
  // size fields in the chosen unit (stored as cm)
  const unitLabel = s.unit === 'px' ? 'px' : s.unit === 'in' ? L('inci', 'in') : 'cm'
  const fromCm = (cm) => (s.unit === 'px' ? Math.round((cm / 2.54) * s.dpi) : s.unit === 'in' ? cm / 2.54 : cm)
  const toCm = (v) => (s.unit === 'px' ? (v / s.dpi) * 2.54 : s.unit === 'in' ? v * 2.54 : v)
  const levels = current && res.screen ? res.screen.levels : Math.round((s.dpi / s.lpi) ** 2)
  const autoAngle = s.pattern === 'interlock' ? 45 : 22.5

  // ---------------------------------------------------------------- layout
  const topbar = (
    <header className="topbar">
      <button type="button" className="logo" title={L('Beranda: pilih DTF atau sablon', 'Home: choose DTF or screen printing')} onClick={() => setHome(true)}><img src={logoMark} alt="" className="logo-mark" />StudioZea</button>
      {!home && (<>
      <div className="modeswitch" title={L('Jenis cetak. Pindah kapan saja: gambar, crop dan coretan tetap.', 'Print type. Switch any time: image, crop and strokes stay.')}>
        <Seg value={s.printMode} onChange={chooseMode} options={[['dtf', 'DTF'], ['sablon', L('Sablon', 'Screen print')]]} />
      </div>
      <button type="button" className="tb" onClick={pick} title={L('Buka gambar (Ctrl O)', 'Open image (Ctrl O)')}>
        <Icon name="image" /><span>{L('Buka gambar', 'Open')}</span>
      </button>
      {!WEB && (
      <Menu icon="folder" label={L('Proyek', 'Project')} title={L('File proyek (.szproj): gambar + crop + semua pengaturan', 'Project file (.szproj): image + crop + all settings')}>
        <button type="button" data-close onClick={pickProject}><Icon name="folder" /><span>{L('Buka proyek…', 'Open project…')}</span><kbd>Ctrl Shift O</kbd></button>
        <button type="button" data-close disabled={!imgPath} onClick={saveProject}><Icon name="save" /><span>{L('Simpan proyek…', 'Save project…')}</span><kbd>Ctrl S</kbd></button>
      </Menu>
      )}
      <Menu icon="star" label="Preset" title={L('Preset saya: pengaturan yang disimpan dengan nama (kaos, ukuran, halftone, tekstur)', 'My presets: saved settings (shirt, size, halftone, texture)')}>
        {presets.length ? presets.map((p) => (
          <div className="mi2" key={p.name}>
            <button type="button" data-close className={presetSel === p.name ? 'cur' : ''} onClick={() => applyOwnPreset(p.name)}>
              <Icon name="star" /><span>{p.name}</span>
            </button>
            <button type="button" className="del" title={L(`Hapus preset "${p.name}"`, `Delete preset "${p.name}"`)} onClick={() => deleteOwnPreset(p.name)}><Icon name="x" size={14} /></button>
          </div>
        )) : <p className="menunote">{L('Belum ada preset. Atur semuanya, lalu simpan di bawah.', 'No presets yet. Set everything up, then save it below.')}</p>}
        <hr />
        {presetName == null ? (
          <button type="button" onClick={() => setPresetName(presetSel || '')}><Icon name="plus" /><span>{L('Simpan pengaturan sebagai preset…', 'Save settings as preset…')}</span></button>
        ) : (
          <div className="menuform">
            <input className="name" autoFocus value={presetName} maxLength={60} placeholder={L('Nama, mis. Kaos hitam vintage 30 cm', 'Name, e.g. Black shirt vintage 30 cm')}
              onChange={(e) => setPresetName(e.target.value)}
              onKeyDown={(e) => { if (e.key === 'Enter') saveOwnPreset(); else if (e.key === 'Escape') setPresetName(null) }} />
            <button className="btn primary" type="button" disabled={!presetName.trim()} onClick={saveOwnPreset}>{L('Simpan', 'Save')}</button>
          </div>
        )}
        <button type="button" data-close onClick={resetSettings}><Icon name="reset" /><span>{L('Reset ke pengaturan awal', 'Reset to default settings')}</span></button>
      </Menu>
      <span className="sep" />
      <button className="tb icon" type="button" title={L('Batalkan (Ctrl Z)', 'Undo (Ctrl Z)')} disabled={!histN[0] || cropping} onClick={undo}><Icon name="undo" /></button>
      <button className="tb icon" type="button" title={L('Ulangi (Ctrl Y)', 'Redo (Ctrl Y)')} disabled={!histN[1] || cropping} onClick={redo}><Icon name="redo" /></button>
      <span className="grow" />
      {WEB ? <span className="webtag" title={L('Versi web ringan: DTF dan sablon langsung di browser, file tidak diunggah ke mana pun. Perbesar AI, deteksi teks otomatis, export banyak, gang sheet dan file proyek ada di aplikasi desktop.', 'Light web version: DTF and screen printing in the browser, files are not uploaded anywhere. AI upscale, automatic text detection, batch export, gang sheet and project files are in the desktop app.')}>Web</span> : (
      <nav className="tabs">
        {[['desain', 'brush', L('Desain', 'Design')], ['batch', 'files', L('Export banyak', 'Batch')], ...(sablon ? [] : [['gang', 'grid', 'Gang sheet']])].map(([v, ic, l]) => (
          <button key={v} type="button" className={tab === v && !home ? 'tab on' : 'tab'} onClick={() => { setTab(v); setHome(false) }}>
            <Icon name={ic} /><span>{l}</span>
          </button>
        ))}
      </nav>
      )}
      </>)}
      <span className="grow" />
      <Menu icon="gear" title={L('Pengaturan: tema, bahasa, AI', 'Settings: theme, language, AI')} align="right">
        <p className="menuhead">{L('Tampilan', 'Theme')}</p>
        <div className="menuseg">
          <Seg value={theme} onChange={setTheme} options={THEMES.map(([v, id, en]) => [v, L(id, en)])} />
        </div>
        <p className="menunote">{L('Hanya warna tampilan; hasil cetak dan pratinjau tidak berubah.', 'Interface colours only; the print and preview stay the same.')}</p>
        <hr />
        <p className="menuhead">{L('Bahasa', 'Language')}</p>
        <div className="menuseg">
          <Seg value={lang} onChange={chooseLang} options={LANGS.map(([v, l]) => [v, l])} />
        </div>
        {!WEB && (<>
        <hr />
        <p className="menuhead" title={L('Halus: bersihkan noise dan kotak-kotak JPG. Seimbang: bawaan. Tekstur: pertahankan tekstur halus / aus (desain vintage).', 'Smooth: clean JPG noise and blocks. Balanced: default. Texture: keep fine / worn texture (vintage designs).')}>{L('Kehalusan AI', 'AI style')}</p>
        <div className="menuseg">
          <Seg value={s.aiHalus} onChange={(v) => set({ aiHalus: v })} options={[['halus', L('Halus', 'Smooth')], ['seimbang', L('Seimbang', 'Balanced')], ['tekstur', L('Tekstur', 'Texture')]]} />
        </div>
        <p className="menunote">{s.aiHalus === 'halus' ? L('Bersihkan noise dan kotak-kotak JPG.', 'Cleans JPG noise and blocks.') : s.aiHalus === 'tekstur' ? L('Pertahankan tekstur halus / aus (vintage).', 'Keeps fine / worn texture (vintage).') : L('Bawaan: untuk kebanyakan gambar.', 'Default: for most images.')}</p>
        <p className="menuhead" title={L('Otomatis: kartu grafis (AMD, NVIDIA, Intel) dipakai bila ada dan lolos tes saat pertama dipakai (hasilnya dibandingkan dengan prosesor); kalau tidak ada, gagal tes, atau bermasalah di tengah jalan, AI otomatis memakai prosesor dengan hasil yang sama. Prosesor: selalu prosesor.',
          'Auto: the graphics card (AMD, NVIDIA, Intel) is used if there is one and it passes a test on first use (compared with the processor); if not, or if it fails later, the processor is used with the same result. CPU: always the processor.')}>{L('Perangkat AI', 'AI device')}</p>
        <div className="menuseg">
          <Seg value={s.aiDevice} onChange={(v) => set({ aiDevice: v })} options={[['otomatis', L('Otomatis', 'Auto')], ['cpu', 'CPU']]} />
        </div>
        <p className="menunote wrap">
          {s.aiDevice === 'cpu' ? L('Selalu prosesor.', 'Always the processor.') : !aiDev || aiDev.state === 'belum' ? L('Dicek saat pertama dipakai.', 'Checked on first use.')
            : aiDev.state === 'gpu' ? L(`Kartu grafis: ${aiDev.name}`, `Graphics card: ${aiDev.name}`)
            : /^(tidak ada kartu grafis|no usable graphics card)/.test(aiDev.reason) ? L('Prosesor (tidak ada kartu grafis)', 'Processor (no graphics card)') : L(`Prosesor (kartu grafis tidak dipakai: ${aiDev.reason})`, `Processor (graphics card not used: ${aiDev.reason})`)}
          {s.aiDevice === 'otomatis' && aiDev?.state === 'cpu' && /:/.test(aiDev.reason) && (
            <> <button className="link" type="button" title={aiDev.reason} onClick={() => invoke('ai_device_retry').then(refreshAiDev)}>{L('coba lagi', 'retry')}</button></>
          )}
        </p>
        </>)}
        <hr />
        <button type="button" data-close onClick={() => setKeysOpen(true)}><Icon name="keyboard" /><span>{L('Pintasan keyboard', 'Keyboard shortcuts')}</span><kbd>?</kbd></button>
      </Menu>
      {!WEB && <button type="button" className={upd.st.phase === 'ada' ? 'tb icon upd' : 'tb icon'}
        title={`StudioZea v${upd.version}${upd.st.phase === 'ada' ? L(` · versi ${upd.st.version} tersedia, klik untuk update`, ` · version ${upd.st.version} available, click to update`) : L(' · cek update', ' · check for updates')}`}
        disabled={upd.st.phase === 'checking' || upd.st.phase === 'unduh' || upd.st.phase === 'pasang'}
        onClick={upd.st.phase === 'ada' ? upd.install : upd.check}>
        <Icon name="refresh" />
        {upd.st.phase === 'ada' && <span className="dot" />}
      </button>}
    </header>
  )

  const keySheet = keysOpen && <Shortcuts onClose={closeKeys} />
  if (home) {
    return (
      <div className="shell">
        {topbar}
        <div className="home">
          <div className="homewrap">
            <div className="hero">
              <img src={logoMark} alt="" className="heromark" />
              <div>
                <h1>StudioZea</h1>
                <p className="lead">{L('Desain kaos jadi file cetak DTF atau film sablon, siap kirim ke mesin.', 'T-shirt designs into DTF print files or screen printing films, ready for the press.')}</p>
              </div>
            </div>
            <h2 className="homelabel">{L('Pilih jenis cetak', 'Choose the print type')}</h2>
            <div className="homecards">
              <button type="button" className={s.printMode === 'dtf' ? 'homecard on' : 'homecard'} onClick={() => chooseMode('dtf')}>
                <span className="hc-art"><ArtDtf /></span>
                <span className="hc-body">
                  <b>DTF</b>
                  <span>{WEB ? L('Film transfer: halftone, underbase putih otomatis, tekstur vintage, export PNG siap cetak.', 'Film transfer: halftone, automatic white underbase, vintage textures, print-ready PNG.') : L('Film transfer: halftone, underbase putih otomatis, tekstur vintage, export PNG siap cetak, export banyak, gang sheet.', 'Film transfer: halftone, automatic white underbase, vintage textures, print-ready PNG, batch export, gang sheet.')}</span>
                </span>
              </button>
              <button type="button" className={s.printMode === 'sablon' ? 'homecard on' : 'homecard'} onClick={() => chooseMode('sablon')}>
                <span className="hc-art"><ArtSablon /></span>
                <span className="hc-body">
                  <b>{L('Sablon (separasi warna)', 'Screen printing (colour separation)')}</b>
                  <span>{L('Pecah warna jadi film per tinta: underbase, warna, highlight putih, simulasi hasil cetak, tanda registrasi dan urutan cetak.', 'Split the colours into one film per ink: underbase, colours, highlight white, simulated print, registration marks and print order.')}</span>
                </span>
              </button>
            </div>
            <div className="homeacts">
              <button className="btn" type="button" onClick={pick}><Icon name="image" /><span>{L('Buka gambar…', 'Open image…')}</span></button>
              {!WEB && <button className="btn" type="button" onClick={pickProject}><Icon name="folder" /><span>{L('Buka proyek…', 'Open project…')}</span></button>}
              <span className="homenote">{WEB ? L('atau seret gambar ke halaman ini. Gambar diproses di browser ini, tidak diunggah.', 'or drop an image on this page. It is processed in this browser, not uploaded.') : L('atau seret gambar / proyek ke jendela ini', 'or drop an image / project on this window')}</span>
            </div>
            {img && <p className="small homeopen">{L(`Gambar terbuka: ${img.name}. Pilih jenis cetak untuk melanjutkan.`, `Open image: ${img.name}. Choose a print type to continue.`)}</p>}
            {!WEB && <RecentList items={recent} thumbs={thumbs} onOpen={openRecent} onRemove={removeRecent} />}
            <label className="remember">
              <input type="checkbox" checked={rememberMode} onChange={(e) => setRememberMode(e.target.checked)} />
              <span>{L('Ingat pilihan saya (langsung dibuka berikutnya; halaman ini tetap bisa dibuka lewat logo StudioZea)', 'Remember my choice (open it directly next time; this page stays one click away on the StudioZea logo)')}</span>
            </label>
            {toastEl}
          </div>
        </div>
        <UpdateBar u={upd} />
        {keySheet}
      </div>
    )
  }

  if (tab === 'gang') {
    return (
      <div className="shell">
        {topbar}
        <GangSheet s={s} set={set} items={gangItems} setItems={setGangItems} pins={gangPins} setPins={setGangPins} job={job} tabs={null} flash={flash} toast={toast} addCurrent={addCurrentToGang}
          run={gangRun} setRun={setGangRun} runErr={gangErr} setRunErr={setGangErr} addRef={gangAddRef} />
        <UpdateBar u={upd} />
        {keySheet}
      </div>
    )
  }

  const stage = (
    <main className="stage">
      <div className="toolbar">
        <Seg value={mode} onChange={(m) => {
          setCropping(false)
          setMode(m)
          // on a phone the mockup gets the whole screen; the panel comes back with a tab
          if (m === 'mockup' && window.matchMedia?.('(max-width: 700px)').matches) setSheetOpen(false)
        }} options={[['asli', L('Asli', 'Original')], ['latar', L('Tanpa latar', 'No BG')], ['hasil', sablon ? L('Hasil cetak', 'Print') : L('Hasil', 'Result')], ['split', 'Split'], ['mockup', 'Mockup']]} />
        {sablon && res?.sablon && (mode === 'hasil' || mode === 'split') && (
          <select className="filmpick" value={filmView ?? ''} title={L('Lihat simulasi hasil cetak, atau satu film (hitam = tinta)', 'Show the simulated print, or one film (black = ink)')}
            onChange={(e) => setFilmView(e.target.value === '' ? null : Number(e.target.value))}>
            <option value="">{L('Simulasi semua tinta', 'All inks (simulated)')}</option>
            {filmNames().map((n, i) => <option key={i} value={i}>{L('Film', 'Film')} {i + 1}: {n}</option>)}
          </select>
        )}
        {mode === 'asli' && img && !cropping && (
          <>
            <button className="btn" onClick={() => { setBrushOn(false); setCropping(true) }} type="button" title={L('Crop: tarik sudut/sisi kotak (Shift = rasio tetap), Enter = terapkan, Esc = batal.', 'Crop: drag the corners/sides (Shift = keep ratio), Enter = apply, Esc = cancel.')}>
              <Icon name="crop" /><span>Crop</span>
            </button>
            {s.crop && <button className="btn" onClick={() => set({ crop: null })} type="button" title={L('Kembali ke gambar utuh', 'Back to the whole image')}><Icon name="x" /><span>{L('Hapus crop', 'Clear crop')}</span></button>}
          </>
        )}
        {mode === 'asli' && img && cropping && (
          <>
            <button className="btn primary" onClick={() => viewer.current?.applyCrop()} type="button">{L('Terapkan (Enter)', 'Apply (Enter)')}</button>
            <button className="btn" onClick={() => viewer.current?.cancelCrop()} type="button">{L('Batal (Esc)', 'Cancel (Esc)')}</button>
          </>
        )}
        {img && !cropping && mode !== 'mockup' && (
          <button className={eraserOn ? 'btn on' : 'btn'} type="button" onClick={toggleBrush}
            title={L('Penghapus: hapus bagian gambar dengan kuas (E). [ dan ] = ukuran kuas.', 'Eraser: brush away parts of the image (E). [ and ] = brush size.')}>
            <Icon name="eraser" /><span>{L('Penghapus', 'Eraser')}</span>
          </button>
        )}
        {img && !cropping && textBrushes && mode !== 'mockup' && (
          <button className={textBrushOn ? 'btn on' : 'btn'} type="button" onClick={() => pickBrush(true)}
            title={L('Kuas teks (Lindungi teks): tandai bagian yang dicetak sebagai teks, atau bukan teks. Area teks diberi arsir biru.', 'Text brush (Protect text): mark what prints as text, or not text. Text areas are hatched blue.')}>
            <Icon name="type" /><span>{L('Kuas teks', 'Text brush')}</span>
          </button>
        )}
        <span className="grow" />
        {mode !== 'mockup' && (<>
          <Seg value={backdrop} onChange={setBackdrop} options={[['shirt', L('Warna kaos', 'Shirt')], ['grid', L('Transparan', 'Transparent')]]} />
          <div className="zoombox">
            <button className="btn icon zoomstep" type="button" title={L('Perkecil (Ctrl -)', 'Zoom out (Ctrl -)')} onClick={() => viewer.current?.zoomOut()}><Icon name="zoomout" /></button>
            <span className="mono zoomv">{(view.zoom * 100).toFixed(view.zoom < 0.1 ? 1 : 0)}%</span>
            <button className="btn icon zoomstep" type="button" title={L('Perbesar (Ctrl +)', 'Zoom in (Ctrl +)')} onClick={() => viewer.current?.zoomIn()}><Icon name="zoomin" /></button>
            <button className="btn icon" type="button" title={L('Pas layar (Ctrl 0)', 'Fit (Ctrl 0)')} onClick={() => viewer.current?.fit()}><Icon name="fit" /></button>
            <button className="btn zoom100" type="button" title={L('Ukuran cetak 1:1 (Ctrl 1)', 'Print size 1:1 (Ctrl 1)')} onClick={() => viewer.current?.actual()}>100%</button>
          </div>
        </>)}
      </div>
      {brushView && mode !== 'mockup' && (
        <div className="toolbar sub">
          <Icon name={textTool ? 'type' : spotTool ? 'layers' : 'eraser'} />
          <Seg value={brush.mode} onChange={(m) => setBrush((b) => ({ ...b, mode: m }))}
            options={textTool ? [['teks', L('Teks', 'Text')], ['bukan-teks', L('Bukan teks', 'Not text')]]
              : spotTool ? [['spot-tambah', L('Tambah ke spot', 'Add to spot')], ['spot-hapus', L('Hapus dari spot', 'Remove from spot')]]
                : [['hapus', L('Hapus', 'Erase')], ['kembalikan', L('Kembalikan', 'Restore')]]} />
          {spotTool && brush.mode === 'spot-tambah' && s.sepSpots.length > 1 && (
            <select className="spotpick" value={brush.layer || 0} onChange={(e) => setBrush((b) => ({ ...b, layer: Number(e.target.value) }))} title={L('Ke lapisan spot mana', 'Into which spot layer')}>
              {s.sepSpots.map((p, j) => <option key={j} value={j}>S{j + 1}</option>)}
            </select>
          )}
          <Seg value={brush.tool || 'kuas'} onChange={(v) => setBrush((b) => ({ ...b, tool: v }))}
            options={[['kuas', <span className="segico" title={L('Kuas: tarik untuk mewarnai', 'Brush: drag to paint')}><Icon name="brush" size={15} />{L('Kuas', 'Brush')}</span>],
              ['laso', <span className="segico" title={L('Laso: tarik melingkari area, dilepas = tertutup', 'Lasso: drag around an area, release closes it')}><Icon name="lasso" size={15} />{L('Laso', 'Lasso')}</span>],
              ['poligon', <span className="segico" title={L('Poligon: klik sudut-sudutnya; klik titik pertama / klik dua kali / Enter = tutup', 'Polygon: click the corners; first corner / double click / Enter closes')}><Icon name="polygon" size={15} />{L('Poligon', 'Polygon')}</span>]]} />
          {(brush.tool || 'kuas') === 'kuas' && <span className="small">{L('Kuas', 'Brush')}</span>}
          {(brush.tool || 'kuas') === 'kuas' && <input type="range" className="brushsize" min="0" max="1000" value={Math.round((Math.log(brush.size) / Math.log(1000)) * 1000)}
            onChange={(e) => setBrush((b) => ({ ...b, size: Math.max(1, Math.round(Math.exp((Number(e.target.value) / 1000) * Math.log(1000)))) }))} />}
          {(brush.tool || 'kuas') === 'kuas' && <span className="mono small">{brush.size} px{brushMm}</span>}
          {brush.tool === 'poligon' && <span className="small">{L('Klik sudut · klik titik pertama / 2× klik / Enter = tutup · Backspace = mundur · Esc = batal', 'Click corners · first corner / double click / Enter = close · Backspace = back · Esc = cancel')}</span>}
          {brush.tool === 'laso' && <span className="small">{L('Tarik melingkari area, lepas = tertutup', 'Drag around the area, release = closed')}</span>}
          <Help text={(spotTool
            ? L('Tarik di gambar: Tambah ke spot = bagian ini dicetak padat dengan tinta spot (S1, S2, …) walaupun warnanya tidak masuk rentang; Hapus dari spot = bagian ini kembali dicetak halftone biasa (mis. warna logo yang ikut terpilih di gambar). Coretan tampil berwarna di pratinjau.', 'Drag on the image: Add to spot = this part prints solid in the spot ink (S1, S2, …) even when its colour is outside the range; Remove from spot = this part is screened as usual again (e.g. a logo colour that also got picked in the artwork). Strokes are shown in colour in the preview.')
            : textTool
            ? L('Teks = bagian ini dicetak sebagai teks (padat atau titik halus, lihat tab Halftone); Bukan teks = halftone biasa lagi. Kuas: persis yang diwarnai. Laso / Poligon: lingkari tulisannya, yang dilindungi HANYA hurufnya (latar di dalam area tidak ikut), jadi tidak keluar dari teks. Bukan teks dengan laso / poligon = hapus / perkecil area teks persis di dalam garisnya. Area teks diberi arsir biru di pratinjau (tidak ikut dicetak).', 'Text = this part prints as text (solid or fine dots, see the Halftone tab); Not text = normal halftone again. Brush: exactly what you paint. Lasso / Polygon: draw around the lettering, ONLY the letters are protected (not the background inside), so it does not spill out of the text. Not text with lasso / polygon = remove / shrink a text area exactly inside the line. Text areas are hatched blue in the preview (not printed).')
            : L('Tarik di gambar untuk menghapus. Kembalikan = memunculkan lagi piksel asli.', 'Drag on the image to erase. Restore = bring the original pixels back.')) + L(' [ dan ] = ukuran kuas, Esc = selesai, Ctrl Z = batal.', ' [ and ] = brush size, Esc = done, Ctrl Z = undo.')} />
          <span className="grow" />
          {(spotTool ? spotStrokes : textTool ? textStrokes : eraseStrokes) > 0 && (
            <button className="btn" type="button" onClick={() => clearStrokes(spotTool ? 'spot' : textTool)} title={spotTool ? L('Buang semua coretan kuas spot di gambar ini', 'Remove all spot brush strokes on this image') : textTool ? L('Buang semua coretan kuas teks di gambar ini', 'Remove all text brush strokes on this image') : L('Buang semua coretan penghapus di gambar ini', 'Remove all eraser strokes on this image')}>
              <Icon name="x" /><span>{L('Semua coretan', 'All strokes')} ({spotTool ? spotStrokes : textTool ? textStrokes : eraseStrokes})</span>
            </button>
          )}
          <button className="btn" type="button" onClick={() => setBrushOn(false)}>{L('Selesai (Esc)', 'Done (Esc)')}</button>
        </div>
      )}
      {mode === 'mockup' ? (
        <MockupStudio print={sablon ? ov[filmView != null ? 'sep' : sepKind] : ov.result} res={res} shirt={shirtCss(s)} busy={!!busyAll} mock={mock} setMock={setMock}
          lpi={Number(sablon ? s.sepLpi : res?.screen?.lpi || s.lpi) || 0}
          onShirt={setShirtHex} name={img?.name} flash={flash} setErr={setErr} />
      ) : (
        <Viewer img={img} res={res} mode={mode} ov={sablon ? { ...ov, result: ov[sepKind] } : ov} vgen={sablon && res ? `${res.gen}/${sepKind}` : undefined}
          backdrop={sablon && filmView != null && mode !== 'asli' ? '#ffffff' : backdrop === 'grid' ? 'grid' : shirtCss(s)} fetchTile={sablon ? fetchSep : fetchTile} fetchOrig={fetchOrig}
          cropping={cropping && mode === 'asli'} crop={s.crop} setCrop={(c) => set({ crop: c })} onCropExit={() => setCropping(false)} viewer={viewer} onView={setView}
          brush={brushView} strokes={s.erase} hatch={hatch} empty={(
            <div className="emptycard">
              <span className="emptyico"><Icon name="image" size={26} /></span>
              <h2>{sablon ? L('Buka desain untuk dipisah jadi film', 'Open a design to separate into films') : L('Buka desain untuk dicetak DTF', 'Open a design to print with DTF')}</h2>
              <p>{L('PNG, JPG, WebP, TIFF · desain dengan background hitam, putih, warna rata, atau transparan.', 'PNG, JPG, WebP, TIFF · designs on black, white, flat colour or transparent backgrounds.')}</p>
              <div className="emptyacts">
                <button className="btn primary" type="button" onClick={pick}><Icon name="image" /><span>{L('Buka gambar…', 'Open image…')}</span></button>
                <button className="btn" type="button" onClick={pickProject}><Icon name="folder" /><span>{L('Buka proyek…', 'Open project…')}</span></button>
              </div>
              <p className="emptynote">{L('atau seret gambar / proyek ke sini · beberapa gambar sekaligus masuk ke Export banyak', 'or drop an image / project here · several images at once go to Batch export')}</p>
              <RecentList items={recent.slice(0, 4)} thumbs={thumbs} onOpen={openRecent} onRemove={removeRecent} />
            </div>
          )} />
      )}
      <div className="statusbar">
        {busyAll ? (
          <span className="busy">
            {busy || !prog ? L('Menyiapkan…', 'Preparing…') : `Render ${Math.round((prog.rows / prog.h) * 100)}%`}
            {prog && <span className="pbar"><span style={{ width: `${(prog.rows / prog.h) * 100}%` }} /></span>}
          </span>
        ) : res && done ? (
          <span className="meta">{res.w}×{res.h} px · {res.width_cm.toFixed(1)}×{res.height_cm.toFixed(1)} cm @ {res.dpi} DPI · {done.ms} ms</span>
        ) : <span className="meta">{img ? `${img.name} · ${img.w}×${img.h} px` : ''}</span>}
        <span className="grow" />
        {view.x != null && (
          <span className="meta mono">
            {mode === 'asli' ? `x ${Math.floor(view.x)} y ${Math.floor(view.y)} px` : res ? `x ${(view.x / res.dpi * 2.54).toFixed(2)} y ${(view.y / res.dpi * 2.54).toFixed(2)} cm` : ''}
          </span>
        )}
        <button type="button" className="sbtn" title={L('Semua pintasan keyboard dan mouse', 'All keyboard and mouse shortcuts')} onClick={() => setKeysOpen(true)}>
          <Icon name="keyboard" size={14} /><span>{L('Pintasan', 'Shortcuts')}</span><kbd>?</kbd>
        </button>
      </div>
    </main>
  )

  const checksOk = done?.checks && done.checks.semi === 0 && done.checks.tiny === 0 && done.checks.impure === 0
  const alerts = (
    <div className="alerts">
      {err && <p className="error"><Icon name="alert" /><span>{err}</span></p>}
      {ai && (
        <p className="ok">
          <Icon name="sparkles" />
          <span className="grow">
            {L('Perbesar AI', 'AI Upscale')} {ai.k}×… {ai.total ? `${Math.round((ai.done / ai.total) * 100)} %` : ''}
            <span className="pbar"><span style={{ width: `${ai.total ? (ai.done / ai.total) * 100 : 0}%` }} /></span>
          </span>
          <button className="link" type="button" onClick={() => invoke('ai_cancel')}>{L('Batal', 'Cancel')}</button>
        </p>
      )}
      {res?.warnings?.map((w, i) => (
        <p key={i} className="warn">
          <Icon name="alert" />
          <span>
            {warningText(w)}
            {!WEB && w.code === 'res' && lowRes && !ai && aiK && (
              <> <button className="link" type="button" onClick={() => runAi()}>{L('Perbesar AI', 'AI Upscale')} {aiK}×</button></>
            )}
          </span>
        </p>
      ))}
      {done?.checks && current && (
        <p className={checksOk ? 'ok' : 'error'} title={L('Pemeriksaan otomatis: tidak ada piksel semi-transparan, warna tidak murni, atau titik/lubang di bawah 0,15 mm', 'Automatic check: no semi-transparent pixels, impure colours, or dots/holes under 0.15 mm')}>
          <Icon name={checksOk ? 'check' : 'alert'} />
          <span>{checksOk ? L('Siap cetak: bersih, tanpa semi-transparan', 'Print ready: clean, no semi-transparency') : L(`Semi-transparan ${done.checks.semi} · warna tidak murni ${done.checks.impure} · titik kecil ${done.checks.tiny}`, `Semi-transparent ${done.checks.semi} · impure colours ${done.checks.impure} · tiny dots ${done.checks.tiny}`)}</span>
        </p>
      )}
    </div>
  )

  const SECTIONS = [['gambar', 'image', L('Gambar', 'Image')], ['kaos', 'shirt', L('Kaos', 'Shirt')], ['ukuran', 'ruler', L('Ukuran', 'Size')], sablon ? ['warna', 'dots', L('Warna', 'Colours')] : ['halftone', 'dots', 'Halftone'], ['tekstur', 'layers', L('Tekstur', 'Texture')]]
  const bgHint = s.bg === 'otomatis'
    ? (s.shirtType === 'putih' ? L('Otomatis: putih jadi transparan; latar polos lain (hitam, navy, kertas…) juga dihapus.', 'Auto: white becomes transparent; other flat backgrounds (black, navy, paper…) are removed too.') : s.shirtType === 'hitam' ? L('Otomatis: hitam jadi transparan; latar polos lain (putih, navy, marun…) juga dihapus.', 'Auto: black becomes transparent; other flat backgrounds (white, navy, maroon…) are removed too.') : L('Otomatis: latar polos dari tepi gambar dihapus (gambar transparan dipakai apa adanya).', 'Auto: a flat background at the image edge is removed (transparent images are used as they are).'))
    : s.bg === 'warna' ? L('Warna latar: paksa hapus warna yang ada di tepi gambar.', 'Force: remove the colour at the image edge.') : L('Tidak: gambar dipakai apa adanya.', 'Off: the image is used as it is.')
  const sectionGambar = (
    <>
      <button className="btn wide" onClick={pick} type="button" title="PNG / JPG / TIFF / WebP (Ctrl O)">
        <Icon name="image" /><span>{img ? L('Ganti gambar…', 'Change image…') : L('Buka gambar…', 'Open image…')}</span>
      </button>
      {img && <p className="small">{img.name} · {img.w}×{img.h} px{img.has_alpha && !img.opaque ? L(' · transparan', ' · transparent') : ''}</p>}
      {aiFrom && img && (
        <p className="small">
          {L('Hasil Perbesar AI', 'AI upscaled')} {aiFrom.k}× ·{' '}
          <button className="link" type="button" disabled={!!ai} onClick={backToOriginal} title={aiFrom.path}>{L('pakai gambar asli', 'use the original')}</button>
        </p>
      )}
      {!WEB && <Row label={L('Perbesar AI', 'AI Upscale')}
        hint={L('AI (Real-ESRGAN, di komputer ini, tanpa internet) membesarkan gambar kecil 2× atau 4× dan menajamkan detail. Hasilnya langsung dipakai (Ctrl Z kembali ke asli); file PNG baru dibuat di samping proyek saat proyek disimpan. File asli tidak berubah. Pakai bila resolusi efektif di bawah ' + LOW_DPI + ' DPI. Kehalusan dan perangkat AI: menu ⚙ Pengaturan.',
          'AI (Real-ESRGAN, on this computer, no internet) enlarges small images 2× or 4× and sharpens the detail. The result is used at once (Ctrl Z goes back); a PNG file is written next to the project when you save it. The original stays unchanged. Use it below ' + LOW_DPI + ' effective DPI. AI style and device: ⚙ Settings menu.')}
        note={!img ? null : !aiK ? L('Gambar sudah terlalu besar untuk AI (hasil maks. 40 Mpx).', 'Image too large for AI (result max. 40 MP).') : !effDpi ? null
          : lowRes ? L(`${Math.round(effDpi)} → ±${Math.round(effDpi * aiK)} DPI efektif`, `${Math.round(effDpi)} → ±${Math.round(effDpi * aiK)} effective DPI`) : L(`Resolusi sudah cukup: ${Math.round(effDpi)} DPI efektif`, `Resolution is fine: ${Math.round(effDpi)} effective DPI`)}>
        {ai ? (
          <>
            <span className="small">{ai.total ? `${Math.round((ai.done / ai.total) * 100)} %` : L('Mulai…', 'Starting…')}</span>
            <button className="btn" type="button" onClick={() => invoke('ai_cancel')}><Icon name="x" /><span>{L('Batal', 'Cancel')}</span></button>
          </>
        ) : (
          <button className={lowRes ? 'btn primary' : 'btn'} type="button" disabled={!img || !imgPath || !aiK} onClick={() => runAi()}>
            <Icon name="sparkles" /><span>{aiK ? L(`Perbesar ${aiK}×`, `Upscale ${aiK}×`) : L('Perbesar', 'Upscale')}</span>
          </button>
        )}
      </Row>}
      <Row label="Auto-trim" hint={L('Potong ruang kosong di sekeliling desain, jadi ukuran cetak = ukuran desainnya.', 'Cut the empty space around the design, so the print size = the design size.')}>
        <input type="checkbox" checked={s.autoTrim} onChange={(e) => set({ autoTrim: e.target.checked })} />
      </Row>
      <Row label={L('Putar', 'Rotate')} hint={L('Putar 90° (ukuran cetak tetap, lebar dan tinggi bertukar) atau cermin kiri-kanan. Diterapkan sebelum halftone, jadi sudut pola tetap.', 'Turn 90° (print size kept, width and height swap) or mirror left-right. Done before the halftone, so the screen angle stays.')}
        note={s.rotate || s.mirror ? L(`Diputar ${s.rotate}°${s.mirror ? ', dicermin' : ''}`, `Rotated ${s.rotate}°${s.mirror ? ', mirrored' : ''}`) : null}>
        <button className="btn icon" type="button" disabled={!img} title={L('Putar 90° ke kiri', 'Rotate 90° left')} onClick={() => turn(-90)}><Icon name="rotl" /></button>
        <button className="btn icon" type="button" disabled={!img} title={L('Putar 90° ke kanan', 'Rotate 90° right')} onClick={() => turn(90)}><Icon name="rotr" /></button>
        <button className={s.mirror ? 'btn icon on' : 'btn icon'} type="button" disabled={!img} title={L('Cermin kiri-kanan', 'Mirror')} onClick={() => set({ mirror: !s.mirror })}><Icon name="flip" /></button>
        {(s.rotate || s.mirror) ? <button className="link" type="button" onClick={() => orient(() => ({ rotate: 0, mirror: false }))}>reset</button> : null}
      </Row>
      <Row label="Crop" hint={L('Potong sebagian gambar: tampilan Asli → tombol Crop di atas gambar.', 'Cut part of the image: Original view → Crop button above the image.')}>
        {s.crop ? (
          <>
            <span className="small mono">{s.crop[2] - s.crop[0]}×{s.crop[3] - s.crop[1]} px</span>
            <button className="link" onClick={() => set({ crop: null })} type="button">reset</button>
          </>
        ) : (
          <button className="btn" type="button" disabled={!img} onClick={() => { setMode('asli'); setBrushOn(false); setCropping(true) }}><Icon name="crop" /><span>Crop…</span></button>
        )}
      </Row>
      <Row label={L('Penghapus', 'Eraser')} hint={L('Kuas untuk menghapus bagian gambar (atau mengembalikannya). Tombol E, [ dan ] = ukuran kuas.', 'Brush to erase parts of the image (or bring them back). Key E, [ and ] = brush size.')}>
        <button className={eraserOn ? 'btn on' : 'btn'} type="button" disabled={!img} onClick={toggleBrush}><Icon name="eraser" /><span>{eraserOn ? L('Aktif', 'On') : L('Kuas…', 'Brush…')}</span></button>
        {eraseStrokes > 0 && (
          <>
            <span className="small">{L(`${eraseStrokes} coretan`, `${eraseStrokes} strokes`)}</span>
            <button className="link" onClick={() => clearStrokes(false)} type="button">{L('hapus semua', 'clear all')}</button>
          </>
        )}
      </Row>
    </>
  )
  const sectionKaos = (
    <>
      <Row label={L('Jenis kaos', 'Shirt')} hint={L('Di DTF, warna latar desain = warna kaos: latar itu tidak dicetak, diganti warna kaosnya sendiri.', 'In DTF the design background = the shirt colour: it is not printed, the shirt shows through.')}>
        <Seg value={s.shirtType} onChange={(v) => set({ shirtType: v })} options={[['hitam', L('Hitam', 'Black')], ['putih', L('Putih', 'White')], ['warna', L('Warna', 'Colour')]]} />
      </Row>
      {s.shirtType === 'warna' && (
        <Row label={L('Warna kaos', 'Shirt colour')}>
          <input type="color" value={s.shirtColor} onChange={(e) => set({ shirtColor: e.target.value })} />
          <span className="small mono">{s.shirtColor}</span>
        </Row>
      )}
      <Row label={L('Kaos otomatis', 'Auto shirt')} hint={L('Saat gambar dibuka, kaos dipilih sesuai warna latarnya: latar hitam → kaos hitam, putih → putih, warna lain → kaos warna itu. Tetap bisa diganti manual.', 'When an image opens, the shirt follows its background: black → black shirt, white → white, other colours → that colour. You can still change it.')}>
        <input type="checkbox" checked={!!s.autoShirt} onChange={(e) => set({ autoShirt: e.target.checked })} />
      </Row>
      <Row label={L('Hapus latar', 'Remove BG')} hint={bgHint}>
        <Seg value={s.bg} onChange={(v) => set({ bg: v })} options={[['otomatis', L('Otomatis', 'Auto')], ['warna', L('Paksa', 'Force')], ['tidak', L('Tidak', 'Off')]]} />
      </Row>
      {s.bg !== 'tidak' && (
        <Row label={L('Latar pintar', 'Smart BG')} hint={L('Untuk latar yang tidak rata: gradasi, bayangan, vignette, foto desain di kertas, tekstur kertas / kain, noise JPEG, dua warna. Warna latar dipetakan per area, jadi latar yang berubah pelan ikut terhapus, sementara gradasi lembut di desain (glow, bayangan bola) tetap utuh. Matikan untuk cara lama (satu warna latar).', 'For uneven backgrounds: gradients, shadows, vignettes, a photo of a print on paper, paper / fabric texture, JPEG noise, two colours. The background colour is mapped per area, so a slowly changing background is removed while soft gradients of the design (a glow, a shaded sphere) stay. Off = the classic way (one background colour).')}>
          <input type="checkbox" checked={!!s.bgSmart} onChange={(e) => set({ bgSmart: e.target.checked })} />
        </Row>
      )}
      {(s.bg === 'warna' || (s.bg === 'otomatis' && res?.bg_used)) && (
        <>
          <Row label={L('Toleransi', 'Tolerance')} hint={L('Kecilkan kalau warna terang di dalam desain ikut hilang.', 'Lower it if light colours inside the design disappear too.')}>
            <input type="range" min="0.02" max="0.4" step="0.01" value={s.bgTolerance ?? res?.bg_used?.[0] ?? 0.3} onChange={(e) => set({ bgTolerance: Number(e.target.value) })} />
            <span className="small mono">{Number(s.bgTolerance ?? res?.bg_used?.[0] ?? 0.3).toFixed(2)}</span>
          </Row>
          <Row label={L('Di dalam desain', 'Inside design')} hint={L('Hapus juga warna latar yang terkurung di dalam desain (lubang huruf). Mati otomatis untuk latar putih/hitam.', 'Also remove background colour enclosed in the design (letter holes). Off by default for white/black backgrounds.')}>
            <input type="checkbox" checked={s.bgPockets ?? res?.bg_used?.[1] ?? true} onChange={(e) => set({ bgPockets: e.target.checked })} />
            {(s.bgTolerance != null || s.bgPockets != null) && <button className="link" type="button" onClick={() => set({ bgTolerance: null, bgPockets: null })}>{L('otomatis', 'auto')}</button>}
          </Row>
        </>
      )}
      {res?.bg && (
        <p className="small">
          {L('Latar terdeteksi:', 'Background found:')} <span className="swatch" style={{ background: `rgb(${res.bg.join(',')})` }} /> rgb({res.bg.join(', ')})
        </p>
      )}
      {s.shirtType === 'warna' && (
        <Row label={L('Hemat tinta', 'Save ink')} hint={L('Warna desain yang mirip warna kaos dibuat transparan.', 'Design colours close to the shirt colour become transparent.')}>
          <input type="range" min="0" max="0.3" step="0.01" value={s.knockout} onChange={(e) => set({ knockout: Number(e.target.value) })} />
          <span className="small mono">{Number(s.knockout).toFixed(2)}</span>
        </Row>
      )}
    </>
  )
  const sectionUkuran = (
    <>
      <Row label={L('Satuan', 'Units')}>
        <Seg value={s.unit} options={[['cm', 'cm'], ['in', L('inci', 'inch')], ['px', L('piksel', 'pixels')]]} onChange={(v) => set({ unit: v })} />
      </Row>
      <Row label={`${L('Lebar', 'Width')} (${unitLabel})`} hint={L('Tinggi ikut otomatis (rasio tetap). Enter atau klik di luar kolom untuk menerapkan.', 'Height follows (ratio kept). Press Enter or click outside the field to apply.')}>
        <NumField value={fromCm(s.widthCm)} digits={s.unit === 'px' ? 0 : s.unit === 'in' ? 2 : 1} min={fromCm(1)} max={fromCm(200)} step={s.unit === 'px' ? 1 : 0.1}
          onCommit={(v) => set({ widthCm: Math.round(toCm(v) * 1e6) / 1e6 })} />
      </Row>
      <Row label={`${L('Tinggi', 'Height')} (${unitLabel})`}>
        <NumField value={heightCm == null ? null : fromCm(heightCm)} digits={s.unit === 'px' ? 0 : s.unit === 'in' ? 2 : 1} min={fromCm(1)} max={fromCm(300)} step={s.unit === 'px' ? 1 : 0.1} placeholder={L('otomatis', 'auto')}
          onCommit={(v) => res && v > 0 && set({ widthCm: Math.round(((toCm(v) * res.width_cm) / res.height_cm) * 1e6) / 1e6 })} />
      </Row>
      <div className="sizes">
        {SIZES.map((o) => [sizeLabel(o), o[1]]).map(([l, cm]) => (
          <button key={l} type="button" className={Math.abs(s.widthCm - cm) < 0.01 ? 'chip on' : 'chip'} onClick={() => set({ widthCm: cm })} title={L(`Lebar ${fmt(cm)} cm`, `Width ${fmt(cm)} cm`)}>
            {l}
          </button>
        ))}
      </div>
      <Row label="DPI" hint={L('300 = standar DTF. 600 = lebih halus (file 4× lebih besar).', '300 = DTF standard. 600 = finer (4× larger file).')}>
        <select value={s.dpi} onChange={(e) => set({ dpi: Number(e.target.value) })}>
          {DPIS.map((d) => <option key={d} value={d}>{d}</option>)}
        </select>
      </Row>
      <Row label="Resize" hint={L('Lanczos: paling tajam (disarankan). Bicubic: lebih halus, seperti Photoshop.', 'Lanczos: sharpest (recommended). Bicubic: softer, like Photoshop.')}>
        <Seg value={s.resample} options={[['lanczos', 'Lanczos'], ['bicubic', 'Bicubic']]} onChange={(v) => set({ resample: v })} />
      </Row>
      <Row label={L('Margin export', 'Margin')} hint={L('Ruang transparan di sekeliling file PNG (mis. untuk potong). 0 = tanpa margin; pratinjau tidak berubah.', 'Transparent space around the PNG (e.g. for cutting). 0 = none; the preview does not change.')}>
        <NumField className="short" value={s.marginMm} min={0} max={100} step={0.5} digits={1} onCommit={(v) => set({ marginMm: v })} />
        <span className="small">mm</span>
      </Row>
      {res && (
        <div className="result">
          <b>{fmt(res.width_cm)} × {fmt(res.height_cm)} cm</b>
          <span>{res.w}×{res.h} px · {fmt(res.width_cm / 2.54, 2)}×{fmt(res.height_cm / 2.54, 2)} {L('inci', 'in')} @ {res.dpi} DPI</span>
          {s.marginMm > 0 && <span>{L('File PNG + margin:', 'PNG + margin:')} {fmt(res.width_cm + s.marginMm / 5)} × {fmt(res.height_cm + s.marginMm / 5)} cm</span>}
          {res.effective_dpi && <span>{L('Resolusi sumber:', 'Source resolution:')} {res.effective_dpi.toFixed(0)} {L('DPI efektif', 'effective DPI')}{res.effective_dpi < s.dpi ? L(' (diperbesar)', ' (enlarged)') : ''}</span>}
        </div>
      )}
    </>
  )
  const amLike = s.pattern === 'am' || s.pattern === 'interlock'
  // the tone choice explained (sablon: the films)
  const toneHint = (sab) => s.tone === 'klasik'
    ? L('Klasik: ukuran titik = nilai warna desain (seperti versi lama). Dari jarak lihat mata mencampur titik dan kaos sebagai cahaya, jadi cetakan tampak lebih terang dari desain: abu-abu tengah, warna gelap, bayangan, glow dan pinggiran lembut paling terasa.',
      'Classic: dot size = the design value (as before). From viewing distance the eye mixes dots and shirt as light, so the print looks lighter than the design: mid greys, dark colours, shadows, glows and soft edges most.')
    : sab
    ? L('Presisi: film membidik warna desain seperti tampil di layar, termasuk glow dan pinggiran lembut, dan nada paling terang / paling gelap tetap jadi titik kecil berukuran minimum yang jarang (tidak hilang mendadak di ujung gradasi). Pratinjau saat diperkecil mencampur titik sebagai cahaya, seperti mata dari jarak lihat.',
      'Precise: the films aim at the design colour as the screen shows it, glows and soft edges included, and the lightest / darkest tones stay as sparse dots of the smallest printable size (no sudden cut at the end of a gradient). The zoomed-out preview mixes the dots as light, as the eye does from viewing distance.')
    : L('Presisi: ukuran titik dihitung dari cahaya, seperti mata mencampur titik dan kaos dari jarak lihat, jadi warna cetak sama dengan desain di layar (bayangan gelap, glow dan pinggiran lembut juga). Nada yang butuh titik lebih kecil dari batas cetak jadi titik minimum yang jarang. Pratinjau saat diperkecil mencampur dengan cara yang sama.',
      'Precise: dot sizes come from light, the way the eye mixes dots and shirt from viewing distance, so the print matches the design on screen (dark shadows, glows and soft edges too). Tones that would need dots below the printable size become sparse dots of the smallest size. The zoomed-out preview mixes the same way.')
  const sectionHalftone = (
    <>
      <Row label="Halftone" hint={s.halftoneOn
        ? L('Nyala: desain dipecah jadi titik (pola di bawah).', 'On: the design is turned into dots (pattern below).')
        : L('Mati: tanpa titik dan tanpa setengah transparan. Tiap piksel dicetak penuh dengan warna aslinya (bila minimal 50 % tidak transparan) atau tidak sama sekali. Cocok untuk desain yang hanya memakai tekstur vintage.', 'Off: no dots and no semi-transparency. Each pixel prints in full in its own colour (if at least 50 % opaque) or not at all. Good for texture-only vintage looks.')}>
        <Seg value={s.halftoneOn ? 'on' : 'off'} options={[['on', L('Nyala', 'On')], ['off', L('Mati', 'Off')]]} onChange={(v) => set({ halftoneOn: v === 'on' })} />
      </Row>
      {!s.halftoneOn && (
        <Row label={L('Buang mirip kaos', 'Drop shirt-like')} hint={L(`Warna yang ${s.shirtCut} % atau kurang berbeda dari warna kaos tidak dicetak (bayangan hampir ${s.shirtType === 'hitam' ? 'hitam' : s.shirtType === 'putih' ? 'putih' : 'sewarna kaos'}, noise JPG): hemat tinta dan underbase. 0 = cetak semua.`, `Colours within ${s.shirtCut} % of the shirt colour are not printed (near-${s.shirtType === 'hitam' ? 'black' : s.shirtType === 'putih' ? 'white' : 'shirt-colour'} shadows, JPG noise): saves ink and underbase. 0 = print everything.`)}>
          <Slider min={0} max={40} step={1} value={s.shirtCut} onCommit={(v) => set({ shirtCut: v })} />
          <NumField className="short" value={s.shirtCut} min={0} max={100} step={1} onCommit={(v) => set({ shirtCut: v })} />
        </Row>
      )}
      {s.halftoneOn && (
        <Row label={L('Lindungi teks', 'Protect text')}
          hint={WEB ? L('Tulisan yang Anda tandai dengan Kuas teks (atau laso / poligon) dicetak sebagai teks (padat atau titik halus, di bawah); bagian lain tetap halftone. Jadi tulisan kecil tidak pecah. Pencarian tulisan otomatis (AI) ada di aplikasi desktop.', 'The text you mark with the Text brush (or lasso / polygon) prints as text (solid or fine dots, below); the rest stays halftone, so small text does not break up. Automatic text finding (AI) is in the desktop app.')
            : L('AI mencari tulisan di desain dan mencetaknya sebagai teks (padat atau titik halus, di bawah); bagian lain tetap halftone. Jadi tulisan kecil tidak pecah. Tulisan yang terlewat atau salah bisa diatur dengan Kuas teks.', 'AI finds the text in the design and prints it as text (solid or fine dots, below); the rest stays halftone, so small text does not break up. Fix missed or wrong areas with the Text brush.')}
          note={!s.protectText ? null : WEB ? L('Tandai tulisan dengan Kuas teks.', 'Mark the text with the Text brush.') : !res || !current ? L('Mencari tulisan…', 'Finding text…') : res.text_words == null ? L('Detektor teks tidak jalan; pakai kuas Teks.', 'Text detector not available; use the Text brush.') : res.text_words === 0 ? L('Tidak ada tulisan ditemukan; pakai kuas Teks bila perlu.', 'No text found; use the Text brush if needed.') : L(`${res.text_words} tulisan ditemukan`, `${res.text_words} text areas found`)}>
          <input type="checkbox" checked={!!s.protectText} onChange={(e) => set({ protectText: e.target.checked })} />
        </Row>
      )}
      {textBrushes && (
        <Row label={L('Teks dicetak', 'Text prints')}
          hint={L('Padat: huruf dicetak penuh dengan warna aslinya (seperti spot color); paling tajam, tapi huruf bergradasi / metalik jadi terlihat seperti foto. Titik halus: huruf tetap halftone dengan pola yang sama, tapi titiknya lebih rapat, jadi tetap terbaca dan gayanya menyatu. Titik halus hanya untuk pola AM dan Interlock; pola lain sudah bertitik halus, jadi teksnya padat.',
            'Solid: letters print in full in their own colours (like a spot colour); sharpest, but gradient / metallic letters look like a photo. Fine dots: letters stay halftone in the same pattern with denser dots, so they read well and match the style. Fine dots only for AM and Interlock; the other patterns are already fine, so their text is solid.')}
          note={s.textStyle === 'halus' ? (amLike ? L(`Titik teks ±${Math.round(textFineLpi(Number(s.lpi), Number(s.dpi)))} LPI (desain ${Math.round(Number(s.lpi))} LPI)`, `Text dots ±${Math.round(textFineLpi(Number(s.lpi), Number(s.dpi)))} LPI (design ${Math.round(Number(s.lpi))} LPI)`) : L('Pola ini: teks padat.', 'This pattern: solid text.')) : null}>
          <Seg value={s.textStyle} onChange={(v) => set({ textStyle: v })} options={[['padat', L('Padat', 'Solid')], ['halus', L('Titik halus', 'Fine dots')]]} />
        </Row>
      )}
      {textBrushes && (
        <Row label={L('Area teks', 'Text areas')}
          hint={L('Kuas teks: tandai bagian yang terlewat (Teks) atau yang salah dianggap teks (Bukan teks). Arsir: area teks diberi garis miring biru di pratinjau (hanya tampilan, tidak dicetak).', 'Text brush: mark what was missed (Text) or wrongly taken as text (Not text). Hatch: text areas get blue diagonal lines in the preview (display only, not printed).')}>
          <button className={textBrushOn ? 'btn on' : 'btn'} type="button" disabled={!img} onClick={() => pickBrush(true)}><Icon name="type" /><span>{textBrushOn ? L('Aktif', 'On') : L('Kuas teks…', 'Text brush…')}</span></button>
          <button className={hatch ? 'btn icon on' : 'btn icon'} type="button" disabled={!img} title={L('Tampilkan arsir area teks', 'Show the text area hatching')} onClick={() => setShowText((v) => !v)}><Icon name="eye" /></button>
          {textStrokes > 0 && <button className="link" type="button" title={L('Buang semua area teks buatan sendiri (kuas, laso, poligon)', 'Remove all hand-made text areas (brush, lasso, polygon)')} onClick={() => clearStrokes(true)}>{L(`reset (${textStrokes})`, `reset (${textStrokes})`)}</button>}
        </Row>
      )}
      {textBrushes && !WEB && (
        <Row label={L('Area dari AI', 'AI areas')}
          hint={L('Pakai: tulisan yang ditemukan AI ikut dilindungi (bisa dikurangi dengan Bukan teks). Abaikan: semua area AI dibuang, hanya area yang Anda buat sendiri dengan kuas / laso / poligon yang dilindungi.', 'Use: the text the AI found is protected (trim it with Not text). Ignore: all AI areas are dropped, only the areas you make with brush / lasso / polygon are protected.')}>
          <Seg value={s.textAi === false ? 'off' : 'on'} onChange={(v) => set({ textAi: v === 'on' })} options={[['on', L('Pakai', 'Use')], ['off', L('Abaikan', 'Ignore')]]} />
        </Row>
      )}
      {s.halftoneOn && (
        <>
          <Row label="Preset">
            <select value="" onChange={(e) => applyPreset(e.target.value)}>
              <option value="">{L('— pilih preset —', '— choose a preset —')}</option>
              {PRESETS.map((p) => <option key={p.id} value={p.id}>{L(p.name, p.en)}</option>)}
            </select>
          </Row>
          <Row label={L('Pola', 'Pattern')} hint={PATTERN_HINT()[s.pattern] || L('AM: titik bersudut (rosette) seperti sablon. FM: titik acak halus. Butiran vintage (grain) ada di tab Tekstur dan bisa dipakai dengan pola mana pun.', 'AM: angled dots (rosette) like screen printing. FM: fine random dots. The vintage grain is in the Texture tab and goes with any pattern.')}>
            <select value={s.pattern} onChange={(e) => set({ pattern: e.target.value })}>
              {PATTERNS.map((o) => <option key={o[0]} value={o[0]}>{optLabel(o)}</option>)}
            </select>
          </Row>
          {amLike && (
            <>
              {s.pattern === 'am' && <PatternPicker shape={s.shape} angle={s.angle} onChange={(v) => set({ shape: v })} />}
              <Row label={L('Ukuran (LPI)', 'Size (LPI)')} hint={L('Kecil = titik besar (3–10 pop art), 35 = seperti referensi, besar = titik halus.', 'Low = big dots (3–10 pop art), 35 = classic, high = fine dots.')} note={L(`Jarak titik ${fmt(25.4 / s.lpi, 2)} mm`, `Dot spacing ${fmt(25.4 / s.lpi, 2)} mm`)}>
                <Slider min={0} max={1000} step={1} value={s.lpi} toSlider={lpiToSlider} fromSlider={sliderToLpi} onCommit={(v) => set({ lpi: v })} />
                <NumField className="short" value={s.lpi} min={LPI_MIN} max={LPI_MAX} step={0.5} onCommit={(v) => set({ lpi: v })} />
              </Row>
              <Row label={L('Sudut (°)', 'Angle (°)')} hint={s.pattern === 'interlock' ? 'Auto = 45°.' : L('Auto = 22,5° seperti referensi.', 'Auto = 22.5° (classic).')}>
                <Seg value={s.angle == null ? 'auto' : ANGLES.includes(Number(s.angle)) ? String(s.angle) : 'x'}
                  options={[['auto', 'Auto'], ...ANGLES.map((a) => [String(a), `${a}°`])]}
                  onChange={(v) => set({ angle: v === 'auto' ? null : Number(v) })} />
              </Row>
              <Row label="">
                <Slider min={0} max={359} step={1} value={s.angle ?? autoAngle} onCommit={(v) => set({ angle: v })} />
                <NumField className="short" value={s.angle ?? autoAngle} min={0} max={359.9} step={0.5} onCommit={(v) => set({ angle: v })} />
              </Row>
              {/* rosette needs a screen per ink: the true-colour looks (fades only, true-colour dots) use one screen */}
              {s.shirtType !== 'hitam' && s.pattern === 'am' && !s.fades && !s.trueDots && (
                <Row label={L('Warna', 'Colours')} hint={L(`Rosette: C/Y ${fmt(s.angle ?? 22.5)}°, M ${fmt(((s.angle ?? 22.5) + 45) % 360)}° (seperti referensi). Satu sudut: semua warna di sudut yang sama (titik di atas titik). Auto: rosette di bawah 55 LPI.`, `Rosette: C/Y ${fmt(s.angle ?? 22.5)}°, M ${fmt(((s.angle ?? 22.5) + 45) % 360)}° (classic). One angle: all colours at the same angle (dot on dot). Auto: rosette below 55 LPI.`)}>
                  <Seg value={s.rosette == null ? 'auto' : s.rosette ? 'ya' : 'tidak'}
                    options={[['auto', 'Auto'], ['ya', 'Rosette'], ['tidak', L('Satu sudut', 'One angle')]]}
                    onChange={(v) => set({ rosette: v === 'auto' ? null : v === 'ya' })} />
                </Row>
              )}
              {s.pattern === 'am' && (
                <Row label="Grid" hint={L('Auto: grid 8:3 seperti referensi bila cocok, selain itu presisi. Rapi: semua titik identik.', 'Auto: the classic 8:3 grid when it fits, else precise. Even: all dots identical.')}>
                  <Seg value={s.grid} onChange={(v) => set({ grid: v })} options={[['auto', 'Auto'], ['rapi', L('Rapi', 'Even')], ['presisi', L('Presisi', 'Precise')]]} />
                </Row>
              )}
              {res?.screen && (
                <p className="small">
                  {L('Nyata:', 'Actual:')} {res.screen.lpi.toFixed(2)} LPI · {res.screen.angle.toFixed(2)}° · {res.screen.levels} {L('tingkat nada', 'tone levels')}
                </p>
              )}
            </>
          )}
          <Row label="Area" hint={s.trueDots
            ? L('Titik warna asli: seluruh desain jadi titik dengan satu raster (satu sudut), tiap titik memakai warna asli desain (tidak dipecah jadi tinta murni), bagian sangat terang tetap solid. Seperti kaos band halftone warna. Paling pas dengan bentuk Bulat murni dan LPI rendah (10-15).', 'True-colour dots: the whole design becomes dots of one screen (one angle), every dot keeps the design\'s own colour (not split into pure inks), very light parts stay solid. Like colour-halftone band shirts. Best with the Pure round shape and a low LPI (10-15).')
            : s.fades
            ? L('Gradasi saja: warna blok tetap solid (warna asli), titik hanya di bagian yang memudar ke warna kaos (glow, bayangan, asap, pinggiran). Geser ke kanan = area titik makin luas.', 'Fades only: solid areas keep their true colours, dots only where the design fades into the shirt (glow, shadow, smoke, edges). Slide right = more dots.')
            : L('Semua: seluruh warna dipecah jadi titik warna murni (seperti referensi).', 'All: every colour becomes dots of pure colour (classic).')}>
            <Seg value={s.trueDots ? 'warna' : s.fades ? 'gradasi' : 'semua'} options={[['semua', L('Semua', 'All')], ['gradasi', L('Gradasi saja', 'Fades only')], ['warna', L('Titik warna asli', 'True-colour dots')]]} onChange={(v) => set({ fades: v === 'gradasi', trueDots: v === 'warna' })} />
          </Row>
          {s.trueDots && (
            <>
              <Row label={L('Naik warna', 'Colour lift')} hint={L('Warna tiap titik dinaikkan ke kecerahan penuh (warna dan kepekatan tetap), titiknya dikecilkan sebanding: dari jauh warnanya sama, dari dekat titiknya cerah. 100 % = seperti kaos band halftone (paling cerah, cocok untuk desain warna rata di kaos hitam). Untuk lukisan / foto atau kaos berwarna coba sekitar 30 %. 0 = warna desain apa adanya.', 'Each dot colour is raised to full brightness (hue and saturation kept) and the dot made smaller to match: the same colour from a distance, bright dots up close. 100 % = like halftone band shirts (brightest, best for flat-colour art on black). For paintings / photos or coloured shirts try about 30 %. 0 = the design colour as it is.')}>
                <Slider min={0} max={100} step={1} value={s.liftColour} onCommit={(v) => set({ liftColour: v })} />
                <NumField className="short" value={s.liftColour} min={0} max={100} step={1} onCommit={(v) => set({ liftColour: v })} />
              </Row>
              <Row label={L('Ukuran titik', 'Dot size')} hint={L('Besar titik maksimum (%). 100 = warna tidak turun (dari jauh sama dengan desain). Lebih kecil = lebih banyak kaos terlihat di sela titik, warna jadi lebih gelap / pudar.', 'Largest dot size (%). 100 = colours do not fade (the same as the design from a distance). Smaller = more shirt between the dots, colours look darker / duller.')}>
                <Slider min={20} max={100} step={1} value={s.dotSize} onCommit={(v) => set({ dotSize: v })} />
                <NumField className="short" value={s.dotSize} min={1} max={100} step={1} onCommit={(v) => set({ dotSize: v })} />
              </Row>
              <Row label={L('Padat mulai', 'Solid from')} hint={L('Warna yang kecerahannya sejauh ini (%) atau lebih dari warna kaos dicetak solid tanpa titik. Di kaos gelap: putih dan sorotan terang; di kaos putih: hitam dan warna gelap. Turunkan (mis. 75) supaya lebih banyak yang solid; 100 = tidak ada yang solid.', 'Colours whose brightness is this far (%) or more from the shirt colour print solid, without dots. On a dark shirt: white and bright highlights; on a white shirt: black and dark colours. Lower it (e.g. 75) for more solid areas; 100 = nothing solid.')}>
                <Slider min={50} max={100} step={1} value={s.solidFrom} onCommit={(v) => set({ solidFrom: v })} />
                <NumField className="short" value={s.solidFrom} min={1} max={100} step={1} onCommit={(v) => set({ solidFrom: v })} />
              </Row>
            </>
          )}
          {s.fades && !s.trueDots && (
            <Row label="">
              <Slider min={5} max={100} step={1} value={s.fadesArea} onCommit={(v) => set({ fadesArea: v })} />
              <NumField className="short" value={s.fadesArea} min={1} max={100} step={1} onCommit={(v) => set({ fadesArea: v })} />
            </Row>
          )}
          <Row label={L('Nada warna', 'Tone')} hint={toneHint(false)}>
            <Seg value={s.tone === 'klasik' ? 'klasik' : 'presisi'} options={[['presisi', L('Presisi', 'Precise')], ['klasik', L('Klasik', 'Classic')]]} onChange={(v) => set({ tone: v })} />
          </Row>
          {s.shirtType !== 'hitam' && !s.fades && !s.trueDots && (
            <Row label={L('Hitam (K)', 'Black (K)')} hint={L('GCR: abu-abu/bayangan jadi titik hitam bersih. Garis saja: hanya garis hitam pekat.', 'GCR: greys/shadows become clean black dots. Lines: only solid black lines.')}>
              <Seg value={s.k} onChange={(v) => set({ k: v })} options={[['off', L('Mati', 'Off')], ['garis', L('Garis', 'Lines')], ['gcr', 'GCR']]} />
            </Row>
          )}
          <Row label={L('Tepi tajam', 'Sharp edges')} hint={L('Tepi huruf/garis keras dibuat solid dan bersih (tanpa titik terpotong).', 'Hard letter/line edges are made solid and clean (no cut dots).')}>
            <input type="checkbox" checked={s.edges} onChange={(e) => set({ edges: e.target.checked })} />
          </Row>
          {amLike && levels < 30 && <p className="warn"><Icon name="alert" /><span>{L(`Hanya ${levels} tingkat nada pada ${s.dpi} DPI. Naikkan DPI atau turunkan LPI.`, `Only ${levels} tone levels at ${s.dpi} DPI. Raise the DPI or lower the LPI.`)}</span></p>}
        </>
      )}
    </>
  )
  // ---------------------------------------------------------------- sablon: inks and films
  const sepFilms = res?.sablon && current ? res.films : null
  const hasBase = !!(res?.sablon && res.films.some((f) => f.role === 'underbase'))
  // the ink list: set by hand, else the result's (from the ink set; dropped inks too)
  const inkList = s.sepInks.length ? s.sepInks : (res?.sablon ? res.inks : [])
  const baseAt = Math.min(s.sepInks.length ? s.sepBaseAfter : (res?.sablon ? res.base_after : 0), inkList.length)
  // rows in print order: the underbase among the inks
  const inkRows = [...inkList.map((ink, i) => ({ ink, i })).slice(0, baseAt), ...(hasBase ? [{ base: true }] : []), ...inkList.map((ink, i) => ({ ink, i })).slice(baseAt)]
  // a change to the rows: the inks become a list set by hand
  const editRows = (fn) => {
    const named = (ink) => { if (ink.name) return { name: ink.name, catId: ink.catId }; const c = catInk(ink.rgb); return c ? { name: inkLine(c.ink, c.cat), catId: c.cat.id } : {} }
    const rows = fn(inkRows.map((r) => (r.base ? r : { ink: { rgb: r.ink.rgb, opacity: r.ink.opacity, boost: r.ink.boost || 0, ...named(r.ink) } })))
    const b = rows.findIndex((r) => r.base)
    set({ sepInks: rows.filter((r) => !r.base).map((r) => r.ink), sepBaseAfter: b < 0 ? Math.min(baseAt, rows.length) : b })
  }
  const moveRow = (k, d) => editRows((l) => { const c = [...l]; [c[k + d], c[k]] = [c[k], c[k + d]]; return c })
  const tone = shirtTone(s)
  const sets = inkSets(tone)
  const setOpts = [...sets, ...(myInks ? [['saya', 'Tinta saya', 'My inks']] : [])]
  if (!setOpts.some((o) => o[0] === s.sepSet)) setOpts.push([s.sepSet, ...(inkSets('gelap').concat(inkSets('warna')).find((o) => o[0] === s.sepSet) || [s.sepSet, 'Tinta saya', 'My inks']).slice(1)])
  // an ink from a catalogue for ink row i (any brand)
  const chooseCatInk = (target, ci, cat) => {
    const rgb = hexToRgb8(ci.h)
    const [Lk, a, b] = lab8(rgb)
    const fresh = { rgb, opacity: Lk < 0.3 && Math.hypot(a, b) < 0.05 ? 0.9 : 0.6, boost: 0, name: inkLine(ci, cat), catId: cat.id }
    if (typeof target === 'string' && target.startsWith('spot:')) {
      const j = Number(target.slice(5))
      set({ sepSpots: s.sepSpots.map((p, k) => (k === j ? { ...p, ink: rgb, name: fresh.name, catId: cat.id } : p)) })
    } else if (target === 'new') {
      editRows((l) => {
        // a new ink goes before a highlight white (that stays last)
        const lastInk = l.length && !l[l.length - 1].base && l[l.length - 1].ink.rgb.every((v) => v === 255) ? l.length - 1 : l.length
        return [...l.slice(0, lastInk), { ink: fresh }, ...l.slice(lastInk)]
      })
    } else {
      editRows((l) => l.map((x) => (x.ink && x === l.filter((y) => !y.base)[target] ? { ink: { ...x.ink, rgb, name: fresh.name, catId: cat.id } } : x)))
    }
    setInkPick(null)
  }
  // ink i to another brand: that brand's closest colour (same kind: neon for neon)
  const swapBrand = (i, ink, catId, kind, title) => {
    const cat = allCats.find((c) => c.id === catId)
    const near = cat && nearestIn(cat, ink.rgb, kind)
    if (!near) return
    chooseCatInk(i, near.ink, cat)
    flash(L(`${title} → ${brandName(cat)} ${inkShort(near.ink, cat)}`, `${title} → ${brandName(cat)} ${inkShort(near.ink, cat)}`) + (near.dE > 4 ? L(` (warnanya beda sedikit, ΔE ${Math.round(near.dE)}: cek pratinjau)`, ` (a slightly different colour, ΔE ${Math.round(near.dE)}: check the preview)`) : ''))
  }
  // what a row shows: the catalogue ink (its brand, name, Pantone) or the stored name
  const inkInfo = (ink) => {
    let hit = null
    if (ink.catId) {
      const cat = allCats.find((c) => c.id === ink.catId)
      const ci = cat?.inks.find((x) => sameHex(x.h, ink.rgb))
      if (ci) hit = { ink: ci, cat }
    }
    if (!hit) {
      hit = catInk(ink.rgb)
      if (hit && ink.name && inkLine(hit.ink, hit.cat) !== ink.name) hit = null
    }
    if (hit) return { cat: hit.cat, title: inkShort(hit.ink, hit.cat), ref: inkRef(hit.ink, hit.cat), kind: inkKind(hit.ink) }
    return ink.name ? { cat: null, ...splitLine(ink.name), kind: inkKind({ n: ink.name }) } : null
  }
  const pickId = pickCatId ?? activeCat.id
  const pickCats = pickId === ALL_ID ? allCats : [allCats.find((c) => c.id === pickId) || STD]
  const pickQl = pickQ.trim().toLowerCase()
  // the picker's inks in groups: per catalogue (all), else per series / colour family
  const pickGroups = []
  for (const cat of pickCats) {
    for (const ci of cat.inks) {
      if (pickQl && !`${ci.n} ${ci.c || ''} ${ci.p || ''} ${ci.s || ''} ${cat.id === STD_ID ? '' : cat.name}`.toLowerCase().includes(pickQl)) continue
      const name = pickCats.length > 1 ? (cat.id === STD_ID ? L(STD.name, STD.en) : cat.name) : ci.s || ''
      const key = `${cat.id}|${name}`
      let g = pickGroups.find((x) => x.key === key)
      if (!g) pickGroups.push((g = { key, name, items: [] }))
      if (g.items.length < 300) g.items.push({ ci, cat })
    }
  }
  const specialCount = activeCat.inks.filter((ci) => inkKind(ci)).length
  const importXlsx = async (e) => {
    const file = e.target.files?.[0]
    e.target.value = ''
    if (!file) return
    try {
      if (file.size > 20 << 20) throw new Error(L('file lebih dari 20 MB', 'file over 20 MB'))
      const cats = catalogsFromSheets(await readXlsx(await file.arrayBuffer()))
      if (!cats.length) throw new Error(L('tidak ada tabel dengan kolom Hex dan Nama', 'no table with a Hex and a Name column'))
      setCatalogs((o) => [...o.filter((c) => !cats.some((n) => n.id === c.id)), ...cats].slice(0, 100))
      set({ sepSet: 'katalog', sepKatalog: cats[0].id, sepInks: [], sepBaseAfter: 0 })
      const n = cats.reduce((a, c) => a + c.inks.length, 0)
      flash(L(`Diimpor ${cats.length} katalog, ${n} warna: ${cats.map((c) => c.name).join(', ')}`, `Imported ${cats.length} catalogues, ${n} colours: ${cats.map((c) => c.name).join(', ')}`))
    } catch (x) {
      setErr(L('Impor katalog gagal: ', 'Catalogue import failed: ') + (x?.message || x))
    }
  }
  // the catalogue picker: replace ink `target` (index) or add one ('new')
  const catPicker = (target, curHex, heading) => (
    <div className="catpick" onKeyDown={(e) => e.key === 'Escape' && setInkPick(null)}>
      <div className="catpick-head">
        <span>{heading}</span>
        <button className="ibtn" type="button" title={L('Tutup', 'Close')} onClick={() => setInkPick(null)}><Icon name="x" size={13} /></button>
      </div>
      <div className="catchips">
        {allCats.length > 1 && <button type="button" className={'chipbtn' + (pickId === ALL_ID ? ' on' : '')} onClick={() => setPickCatId(ALL_ID)}>{L('Semua', 'All')}<span>{everyCat.inks.length}</span></button>}
        {allCats.map((c) => <button key={c.id} type="button" className={'chipbtn' + (pickId === c.id ? ' on' : '')} onClick={() => setPickCatId(c.id)}>{c.id === STD_ID ? L('Pantone standar', 'Standard Pantone') : c.name}<span>{c.inks.length}</span></button>)}
      </div>
      <label className="catsearch">
        <Icon name="zoomin" size={14} />
        <input type="search" autoFocus placeholder={L('Cari nama, kode, atau Pantone…', 'Search name, code or Pantone…')} value={pickQ} onChange={(e) => setPickQ(e.target.value)} />
      </label>
      <div className="catscroll">
        {pickGroups.map((g) => (
          <div key={g.key} className="catgroup">
            {g.name && <div className="catgroup-name">{g.name}<span>{g.items.length}</span></div>}
            <div className="catgrid">
              {g.items.map(({ ci, cat }, k) => {
                const kd = inkKind(ci)
                const cur = !!curHex && ci.h.toLowerCase() === curHex.toLowerCase()
                return (
                  <button key={k} type="button" className={'cattile' + (kd ? ` ${kd}` : '') + (cur ? ' cur' : '')} title={`${inkLine(ci, cat)}${ci.s ? ` · ${ci.s}` : ''} · ${ci.h}`} onClick={() => chooseCatInk(target, ci, cat)}>
                    <span className="cattile-sw" style={{ '--c': ci.h }}>{kd && <i>{kd === 'neon' ? 'N' : 'M'}</i>}{cur && <Icon name="check" size={14} />}</span>
                    <span className="cattile-nm">{cat.id === STD_ID ? ci.n : ci.c || ci.n}</span>
                    <span className="cattile-ref">{cat.id === STD_ID ? (ci.c === 'White' ? '' : ci.c) : ci.c ? ci.n : ci.p || ''}</span>
                  </button>
                )
              })}
            </div>
          </div>
        ))}
        {!pickGroups.length && <p className="small">{L('Tidak ada yang cocok', 'Nothing matches')}</p>}
      </div>
    </div>
  )
  const chooseSet = (v) => (v === 'impor' ? xlsxRef.current?.click() : v.startsWith('katalog:') ? set({ sepSet: 'katalog', sepKatalog: v.slice(8), sepInks: [], sepBaseAfter: 0 }) : v === 'saya' && myInks ? set({ sepSet: 'saya', sepInks: myInks.inks, sepBaseAfter: myInks.baseAfter }) : set({ sepSet: v, sepInks: [], sepBaseAfter: 0 }))
  const dE = res?.sablon ? res.delta_e : null
  const dEText = dE == null ? null : dE < 3 ? L('sangat mirip', 'very close') : dE < 6 ? L('mirip', 'close') : dE < 10 ? L('cukup, bisa tambah warna', 'fair, add a colour') : L('jauh, tambah warna', 'far, add colours')
  const sim = s.sepMethod === 'simulasi'
  // ---------------------------------------------------------------- layers on / off
  const eye = (film) => film == null || film < 0 ? <span className="eyeslot" /> : (
    <button type="button" className={'eyebtn' + (hiddenFilms.includes(film) ? ' off' : '')} title={hiddenFilms.includes(film) ? L('Tampilkan film ini di pratinjau', 'Show this film in the preview') : L('Sembunyikan film ini di pratinjau (hanya tampilan, tidak mengubah film)', 'Hide this film in the preview (view only, the film is not changed)')}
      onClick={() => { setFilmView(null); setHiddenFilms((h) => (h.includes(film) ? h.filter((x) => x !== film) : [...h, film])) }}><Icon name="eye" size={14} /></button>
  )
  // ---------------------------------------------------------------- spot layers
  const spotFilms = sepFilms ? sepFilms.filter((f) => f.role === 'spot') : []
  const hasSpot = (c) => s.sepSpots.some((p) => p.rgb.every((v, k) => Math.abs(v - c[k]) <= 6))
  const addSpot = (rgb) => {
    if (s.sepSpots.length >= 8 || hasSpot(rgb)) return
    // the ink: the closest one of the chosen brand / catalogue, else the colour itself
    const near = s.sepSet === 'katalog' ? nearestIn(isBrand ? activeCat : activeCat.id === ALL_ID ? everyCat : STD, rgb) : null
    const cat = near?.ink.from || (s.sepSet === 'katalog' ? (isBrand ? activeCat : activeCat.id === ALL_ID ? null : STD) : null)
    const p = near && near.dE < 15 && cat ? { rgb, ink: hexToRgb8(near.ink.h), tol: 10, area: false, name: inkLine(near.ink, cat), catId: cat.id } : { rgb, tol: 10, area: false }
    set({ sepSpots: [...s.sepSpots, p] })
  }
  const pipette = typeof window !== 'undefined' && 'EyeDropper' in window
    ? async () => { try { const r = await new window.EyeDropper().open(); addSpot(hexRgb(r.sRGBHex)) } catch { /* cancelled */ } }
    : null
  const editSpot = (j, patch) => set({ sepSpots: s.sepSpots.map((p, k) => (k === j ? { ...p, ...patch } : p)) })
  const suggestions = (res?.sablon && res.flat_colors ? res.flat_colors : []).filter((c) => !hasSpot(c))
  const sectionSpots = (
    <div className="spots">
      <div className="spots-head">
        <span>{L('Lapisan spot', 'Spot layers')}</span>
        <Help text={L('Bagian desain yang tidak boleh jadi titik halftone (logo, tulisan, blok warna) dicetak PADAT dengan tintanya sendiri: film sendiri tanpa titik, di atas underbase padat, film warna lain dikosongkan di situ (knockout) dan spot dilebarkan sedikit (Expand warna) supaya rapat. Dicetak setelah warna simulasi, sebelum highlight putih. Pilih warnanya dari saran (warna rata di desain) atau pipet. Yang jadi spot hanya bidang warna itu yang bertepi tegas (logo, tulisan, blok warna), sampai garis 1 px; foto / gradasi yang kebetulan melewati warna yang sama tetap halftone. Spot otomatis dilebarkan 1 px ke warna di sekitarnya (trap), tidak ke kaos kosong. Toleransi = seberapa mirip warna desain supaya ikut spot. "Rentang warna" = seperti Select > Color Range: SEMUA piksel dengan warna itu (dan warna sampel tambahan +) ikut, tanpa aturan tepi; bagian yang ikut terpilih padahal bukan logo dibersihkan dengan kuas − (hapus dari spot), yang terlewat ditambah dengan kuas +. Ikon mata = sembunyikan / tampilkan film di pratinjau (seperti channel). "Hanya area kuas": spot hanya di bagian yang ditandai Kuas teks (tab Halftone → Lindungi teks), mis. warna logo yang juga ada di gambar.', 'Parts of the design that must not be screened (logos, lettering, colour blocks) print SOLID in their own ink: a film without dots, on a solid underbase, the other films left empty there (knockout) and the spot spread a little (Colour expand) so it closes up. Printed after the simulated colours, before the highlight white. Pick the colour from the suggestions (flat colours of the design) or the pipette. Only areas of that colour with a sharp edge become spot (logos, lettering, colour blocks), down to 1 px lines; a photo / gradient that happens to pass through the same colour stays screened. A spot is spread 1 px over the colours around it (trap), never onto bare shirt. Tolerance = how close a design colour must be to print in the spot. "Colour range" = like Select > Color Range: EVERY pixel of that colour (and the extra + samples) is taken, no edge rule; parts picked that are not the logo are cleaned with the − brush (remove from spot), missed parts added with the + brush. Eye icon = hide / show a film in the preview (like channels). "Brush area only": the spot only where marked with the text brush (Halftone tab → Protect text), e.g. a logo colour that also occurs in the artwork.')} />
      </div>
      {s.sepSpots.map((p, j) => {
        const inkRgb = p.ink || p.rgb
        const f = spotFilms.find((x) => x.rgb.every((v, k) => v === inkRgb[k]))
        const fi = f && sepFilms ? sepFilms.indexOf(f) : -1
        const c = p.name ? null : catInk(inkRgb)
        const { title, ref } = splitLine(p.name || (c ? inkLine(c.ink, c.cat) : ''))
        const open = inkPick === `spot:${j}`
        return (
          <React.Fragment key={j}>
            <div className={'spotcard' + (open ? ' open' : '') + (hiddenFilms.includes(fi) ? ' hid' : '')}>
              {eye(fi)}
              <span className="spotpair" title={L('Warna di desain → tinta spot', 'Design colour → spot ink')}>
                <span className="dot" style={{ background: rgbHex(p.rgb) }} />
                <span className="arrow">→</span>
                <label className="inksw" style={{ '--c': rgbHex(inkRgb) }} title={L('Klik: warna bebas', 'Click: any colour')}>
                  <span className="inkno">S{j + 1}</span>
                  <input type="color" value={rgbHex(inkRgb)} onChange={(e) => editSpot(j, { ink: hexRgb(e.target.value), name: undefined, catId: undefined })} />
                </label>
              </span>
              <div className="inkmain">
                <div className="inktitle">{title || L('Warna desain', 'Design colour')}</div>
                <div className="inksub">
                  {ref && <span className="ref">{ref}</span>}
                  <span className="mono">{rgbHex(inkRgb).toUpperCase()}</span>
                  {f ? <span>{Math.round(f.coverage * 100)} %</span> : sepFilms ? <span>{L('tidak ada yang cocok', 'nothing matches')}</span> : null}
                </div>
                <Seg value={p.range ? 'rentang' : 'tepi'} onChange={(v) => editSpot(j, { range: v === 'rentang' })}
                  options={[['tepi', L('Otomatis', 'Auto')], ['rentang', L('Rentang warna', 'Colour range')]]} />
                <div className="spotsamples">
                  {(p.samples || []).map((c, k) => (
                    <button key={k} type="button" className="sample" style={{ '--c': rgbHex(c) }} title={L('Sampel warna tambahan (klik untuk buang)', 'Extra sample colour (click to remove)')}
                      onClick={() => editSpot(j, { samples: p.samples.filter((_, x) => x !== k) })}>×</button>
                  ))}
                  {pipette && (p.samples || []).length < 16 && <button type="button" className="ibtn small" title={L('+ sampel warna (pipet): warna lain yang ikut spot ini, seperti Shift-klik di Color Range', '+ sample colour (pipette): another colour of this spot, like Shift-click in Color Range')}
                    onClick={async () => { try { const r = await new window.EyeDropper().open(); editSpot(j, { samples: [...(p.samples || []), hexRgb(r.sRGBHex)] }) } catch { /* cancelled */ } }}>+</button>}
                  <span className="grow" />
                  <button type="button" className={'ibtn small' + (brushOn && brush.mode === 'spot-tambah' && (brush.layer || 0) === j ? ' on' : '')} title={L('Kuas: tambah ke spot ini (bagian yang terlewat)', 'Brush: add to this spot (missed parts)')} onClick={() => spotBrush(j, 'spot-tambah')}>+<Icon name="brush" size={12} /></button>
                  <button type="button" className={'ibtn small' + (brushOn && brush.mode === 'spot-hapus' ? ' on' : '')} title={L('Kuas: hapus dari spot (bagian yang ikut terpilih padahal bukan logo)', 'Brush: remove from spot (parts picked that are not the logo)')} onClick={() => spotBrush(j, 'spot-hapus')}>−<Icon name="brush" size={12} /></button>
                </div>
                <div className="spotctl">
                  <span title={p.range ? L('Fuzziness: seberapa jauh warna dari sampel masih ikut (ΔE)', 'Fuzziness: how far from the samples a colour may be (ΔE)') : L('Toleransi: seberapa mirip warna desain (ΔE)', 'Tolerance: how close a design colour must be (ΔE)')}>±</span>
                  <Slider min={2} max={30} step={1} value={p.tol} onCommit={(v) => editSpot(j, { tol: v })} />
                  <span className="mono tol">{p.tol}</span>
                  <label className="spotarea" title={L('Hanya di area yang ditandai Kuas teks (Lindungi teks)', 'Only where marked with the text brush (Protect text)')}>
                    <input type="checkbox" checked={!!p.area} onChange={(e) => { editSpot(j, { area: e.target.checked }); if (e.target.checked && !s.protectText) set({ protectText: true }) }} />
                    <span>{L('Area kuas', 'Brush area')}</span>
                  </label>
                </div>
              </div>
              <div className="inkact single">
                <button className={'ibtn cat' + (open ? ' on' : '')} type="button" title={L('Pilih tinta spot dari katalog (Pantone / merek)', 'Pick the spot ink from a catalogue (Pantone / brand)')}
                  onClick={() => { setInkPick(open ? null : `spot:${j}`); setPickQ('') }}><Icon name="layers" size={14} /></button>
                <button className="ibtn del" type="button" title={L('Hapus lapisan spot', 'Remove this spot layer')} onClick={() => set({ sepSpots: s.sepSpots.filter((_, k) => k !== j) })}><Icon name="x" size={13} /></button>
              </div>
            </div>
            {open && catPicker(`spot:${j}`, rgbHex(inkRgb), `${L('Tinta spot', 'Spot ink')} S${j + 1}`)}
          </React.Fragment>
        )
      })}
      <div className="spotadd">
        {suggestions.length > 0 && <span className="small">{L('Warna rata di desain:', 'Flat colours in the design:')}</span>}
        {suggestions.map((c, k) => (
          <button key={k} type="button" className="sugg" style={{ '--c': rgbHex(c) }} title={L(`Jadikan spot ${rgbHex(c).toUpperCase()}`, `Make ${rgbHex(c).toUpperCase()} a spot`)} disabled={s.sepSpots.length >= 8} onClick={() => addSpot(c)}>
            <Icon name="plus" size={11} />
          </button>
        ))}
        {pipette && <button className="btn" type="button" disabled={s.sepSpots.length >= 8} title={L('Ambil warna dengan pipet (klik warna logo di pratinjau)', 'Pick a colour with the pipette (click the logo in the preview)')} onClick={pipette}><Icon name="brush" size={14} /><span>{L('Pipet', 'Pipette')}</span></button>}
        {!suggestions.length && !pipette && <span className="small">{L('Proses desain dulu untuk melihat warna ratanya.', 'Process the design first to see its flat colours.')}</span>}
      </div>
    </div>
  )
  // an ink row's role: its film's, else the last white over an underbase is the highlight
  const rowRole = (r, f) => (f ? f.role : r.i === inkList.length - 1 && r.ink.rgb.every((v) => v === 255) && hasBase ? 'highlight' : 'ink')
  // the rows' titles; a name that repeats gets 2, 3… (as the films do)
  const rowTitles = uniqueNames(inkRows.map((r) => {
    if (r.base) return '\u0000underbase'
    const role = rowRole(r, sepFilms?.find((f) => f.src === r.i))
    return role === 'ink' ? inkInfo(r.ink)?.title || L(...inkName(r.ink.rgb, role)) : L(...inkName(r.ink.rgb, role))
  }))
  const sectionWarna = (
    <>
      <Row label="Preset" hint={L('Film PRO: dipelajari dari film pecah warna buatan tangan (CorelDRAW) untuk kaos band: 35 LPI, warna titik di atas titik 22,5°, film putih (underbase + highlight) di sudut sendiri 7,5° supaya tidak moire dan tetap rapi bila screen putih sedikit bergeser, putih maks. 85 % di gradasi (gradasi halus), tinta warna kuat, tulisan / logo padat seperti film block. Warna diutamakan sama dengan desain; naikkan Hemat tinta bila ingin lebih hemat. Standar: pengaturan bawaan StudioZea.', 'PRO films: learnt from hand-made film separations (CorelDRAW) for band shirts: 35 LPI, colours dot on dot at 22.5°, the white films (underbase + highlight) on their own 7.5° angle so there is no moiré and the print stays clean when the white screen shifts a little, at most 85 % white in gradients (smooth gradients), strong inks, lettering / logos solid like a block film. Colour comes first; raise the Ink saver to use less ink. Standard: the StudioZea defaults.')}>
        <select value="" onChange={(e) => { const p = SEP_PRESETS.find((x) => x.id === e.target.value); if (p) set(p.set) }}>
          <option value="">{L('— pilih preset —', '— choose a preset —')}</option>
          {SEP_PRESETS.map((p) => <option key={p.id} value={p.id}>{L(p.name, p.en)}</option>)}
        </select>
      </Row>
      <Row label={L('Metode', 'Method')}
        hint={L('Simulasi: titik halftone per tinta, untuk desain foto / gradasi (seperti simulated process). Index: kotak-kotak kecil, satu tinta per titik, warna tajam tanpa moire. Spot: warna rata tanpa titik, untuk desain vektor / warna blok.', 'Simulated: halftone dots per ink, for photo / gradient designs (simulated process). Index: small squares, one ink per dot, crisp colours without moiré. Spot: flat colours without dots, for vector / block-colour designs.')}>
        <Seg value={s.sepMethod} onChange={(v) => set({ sepMethod: v })} options={[['simulasi', L('Simulasi', 'Simulated')], ['index', 'Index'], ['spot', 'Spot']]} />
      </Row>
      <Row label={L('Set tinta', 'Ink set')}
        hint={L('Otomatis: tinta dipilih dari warna desain (paling mirip, jumlahnya bisa diatur). Set tetap: tinta standar yang biasa ada di workshop, disesuaikan dengan warna kaos (kaos gelap: underbase, abu dan highlight putih; kaos putih / berwarna: dengan hitam). Filmnya tetap dihitung dengan model cetak, jadi tidak perlu Boost manual. Tinta yang hampir tidak terpakai dibuang. Tinta saya: daftar tinta yang Anda simpan sendiri.', 'Automatic: inks chosen from the design colours (closest, the number can be set). Fixed sets: standard inks most shops stock, fitted to the shirt colour (dark shirts: underbase, grey and highlight white; white / coloured shirts: with black). The films are still computed with the print model, so no manual boost is needed. Inks that would print almost nothing are dropped. My inks: an ink list you saved yourself.')}>
        <select value={s.sepSet === 'katalog' ? `katalog:${activeCat.id}` : s.sepSet} onChange={(e) => chooseSet(e.target.value)}>
          <optgroup label={L('Merek tinta (nama sesuai katalog merek)', 'Ink brand (names from the brand chart)')}>
            {allCats.map((c) => <option key={c.id} value={`katalog:${c.id}`}>{c.id === STD_ID ? L('Pantone sablon standar', 'Standard Pantone screen-print') : c.name} · {c.inks.length} {L('warna', 'colours')}</option>)}
            {<option value={`katalog:${ALL_ID}`}>{L('Semua merek', 'All brands')} · {everyCat.inks.length} {L('warna', 'colours')}</option>}
            <option value="impor">{L('+ Impor merek dari Excel (.xlsx)…', '+ Import brands from Excel (.xlsx)…')}</option>
          </optgroup>
          <optgroup label={L('Mode proses', 'Process modes')}>
            <option value="cmyk">{L('CMYK · 4 warna proses', 'CMYK · 4-colour process')}</option>
            <option value="grayscale">{L('Grayscale / monokrom', 'Grayscale / monochrome')}</option>
          </optgroup>
          <optgroup label={L('Tanpa merek', 'No brand')}>
            {setOpts.filter((o) => o[0] !== 'katalog').map((o) => <option key={o[0]} value={o[0]}>{L(o[1], o[2])}</option>)}
          </optgroup>
        </select>
      </Row>
      {s.sepSet === 'katalog' && (
        <div className="catcard">
          <div className="catcard-head">
            <span className={'modetag ' + s.sepMethod}>{s.sepMethod === 'spot' ? L('Mode 2 · Spot Pantone', 'Mode 2 · Spot Pantone') : s.sepMethod === 'index' ? L('Index dari katalog', 'Index from a catalogue') : L('Mode 1 · Simulasi dari stok', 'Mode 1 · Simulated from stock')}</span>
            <Help text={L('Tinta dipilih dari katalog ini saja, warnanya persis seperti di katalog (nama + kode ikut di film dan urutan cetak). Metode Simulasi = "simulasi dari stok": titik halftone dari tinta yang ada di gudang. Metode Spot = "Spot Pantone": satu tinta katalog per warna, dicetak padat di atas underbase padat; warna putih desain = underbase + highlight putih; di kaos hitam, hitam dan warna gelap kusam (navy, coklat tua) dibiarkan warna kaos. Neon dan metalik tidak dipilih otomatis (pratinjau tidak bisa menunjukkan kilau / nyalanya), tapi bisa dipilih manual di daftar tinta. Impor .xlsx: tabel dengan kolom Hex dan Nama (opsional Merek, Seri, Kode pabrik, Pantone); tiap merek jadi satu katalog, disimpan di komputer ini saja.', 'Inks are chosen from this catalogue only, exactly as listed (name + code go on the films and the print order). Method Simulated = "simulated from stock": halftone dots from the inks you have. Method Spot = "Spot Pantone": one catalogue ink per colour, printed solid on a solid underbase; design white = underbase + highlight white; on a black shirt, black and dark muted colours (navy, dark brown) are left to the shirt. Neon and metallic inks are not chosen automatically (the preview cannot show their glow / shine), but can be picked by hand in the ink list. Import .xlsx: a table with Hex and Name columns (optional Brand, Series, Factory code, Pantone); each brand becomes a catalogue, kept on this computer only.')} />
          </div>
          <p className="catcard-desc">{s.sepMethod === 'spot'
            ? L('Satu tinta katalog per warna, dicetak padat. Paling pas untuk logo, tulisan dan desain vektor.', 'One catalogue ink per colour, printed solid. Best for logos, lettering and vector art.')
            : s.sepMethod === 'index' ? L('Kotak index dari tinta katalog: warna tajam tanpa moire.', 'Index squares from catalogue inks: crisp colours, no moiré.')
              : L('Titik halftone dari tinta yang ada di stok. Paling pas untuk desain foto dan gradasi.', 'Halftone dots from the inks you stock. Best for photo and gradient art.')}</p>
          <div className="catcard-row">
            <div className="catname"><small>{L('Merek tinta', 'Ink brand')}</small><b>{activeCat.id === STD_ID ? L(STD.name, STD.en) : activeCat.id === ALL_ID ? L('Semua merek', 'All brands') : activeCat.name}</b></div>
            <button className="btn" type="button" title={L('Impor katalog warna merek dari file Excel (.xlsx)', 'Import brand colour charts from an Excel file (.xlsx)')} onClick={() => xlsxRef.current?.click()}><Icon name="plus" size={14} /><span>{L('Impor merek', 'Import brands')}</span></button>
            {catalogs.some((c) => c.id === activeCat.id) && <button className="btn icon" type="button" title={BRANDS.some((b) => b.id === activeCat.id) ? L('Hapus katalog impor ini (kembali ke katalog bawaan merek ini)', 'Remove this imported chart (back to the built-in one)') : L('Hapus katalog ini dari komputer ini', 'Remove this catalogue from this computer')}
              onClick={() => { setCatalogs((o) => o.filter((c) => c.id !== activeCat.id)); set({ sepKatalog: STD_ID, sepInks: [], sepBaseAfter: 0 }) }}><Icon name="x" size={14} /></button>}
          </div>
          <div className="catstrip">
            {activeCat.inks.map((ci, k) => { const kd = inkKind(ci); return <span key={k} className={'catdot' + (kd ? ` ${kd}` : '')} style={{ '--c': ci.h }} title={inkLine(ci, ci.from || activeCat)} /> })}
          </div>
          <div className="catcard-foot">
            <span><b>{activeCat.inks.length}</b> {L('warna di katalog', 'colours in the catalogue')}</span>
            <span><b>{catPalette.length}</b> {L('bisa dipilih otomatis', 'can be chosen automatically')}</span>
            {specialCount > 0 && <span><b>{specialCount}</b> {L('neon / metalik: manual', 'neon / metallic: by hand')}</span>}
          </div>
          {isBrand && (
            <label className="catextra" title={L('Kalau merek ini tidak punya warna yang mirip dengan warna desain, ditambahkan warna Pantone standar (beli atau campur). Hanya dipakai bila hasilnya jelas lebih mirip; tinta tambahan diberi tanda "Tambahan".', 'When this brand has nothing close to a design colour, a standard Pantone colour is added (buy or mix it). Used only when the match is clearly better; such inks are marked "Extra".')}>
              <input type="checkbox" checked={!!s.sepExtra} onChange={(e) => set({ sepExtra: e.target.checked, sepInks: [], sepBaseAfter: 0 })} />
              <span>{L('Tambah warna Pantone bila merek ini tidak punya yang mirip', 'Add a Pantone colour where this brand has nothing close')}</span>
            </label>
          )}
        </div>
      )}
      <input ref={xlsxRef} type="file" accept=".xlsx" hidden onChange={importXlsx} />
      {s.sepSet === 'cmyk' && <p className="small modenote">{L('CMYK: tinta proses transparan (Cyan, Magenta, Yellow, Black) yang bercampur saat menumpuk. Sudut standar C 15°, M 75°, Y 0°, K 45° (roset); di kaos gelap otomatis dengan underbase dan highlight putih di 30°. Paling pas di kaos putih / terang.', 'CMYK: transparent process inks (cyan, magenta, yellow, black) that mix where they overlap. Standard angles C 15°, M 75°, Y 0°, K 45° (rosette); on dark shirts an underbase and highlight white at 30°. Best on white / light shirts.')}</p>}
      {s.sepSet === 'grayscale' && <p className="small modenote">{L('Grayscale: hanya terang-gelap desain yang dicetak. 1 tinta = putih saja di kaos gelap (tanpa underbase) atau hitam saja di kaos terang; 2–4 = abu-abu bertingkat. Warna tinta bisa diganti (mis. monokrom merah). Angka kemiripan di sini hanya terang-gelap.', 'Grayscale: only the design\'s light and dark are printed. 1 ink = white alone on dark shirts (no underbase) or black alone on light ones; 2–4 = grey steps. The ink colour can be changed (e.g. red monochrome). The match score here is lightness only.')}</p>}
      {(s.sepSet === 'auto' || s.sepSet === 'katalog' || s.sepSet === 'grayscale') && (
        <Row label={L('Jumlah warna', 'Colours')}
          hint={L('Jumlah tinta di atas underbase (highlight putih ikut dihitung). Lebih banyak = lebih mirip desain, tapi lebih banyak screen. Dipilih otomatis supaya semua warna desain bisa dicapai; warna yang sama dengan kaos tidak perlu tinta.', 'Inks on top of the underbase (the highlight white counts). More = closer to the design, but more screens. Chosen automatically so every design colour can be reached; colours equal to the shirt need no ink.')}
          note={s.sepInks.length ? L('Tinta diatur manual', 'Inks set by hand') : null}>
          <Slider min={1} max={s.sepSet === 'grayscale' ? 4 : 12} step={1} value={s.sepInks.length || (s.sepSet === 'grayscale' ? Math.min(s.sepColors, 4) : s.sepColors)} onCommit={(v) => set({ sepColors: v, sepInks: [], sepBaseAfter: 0 })} />
          <NumField className="short" value={s.sepInks.length || (s.sepSet === 'grayscale' ? Math.min(s.sepColors, 4) : s.sepColors)} min={1} max={s.sepSet === 'grayscale' ? 4 : 12} step={1} digits={0} onCommit={(v) => set({ sepColors: v, sepInks: [], sepBaseAfter: 0 })} />
        </Row>
      )}
      <div className="inklist">
        {inkRows.length > 0 && <div className="inklist-head"><span>{L('Urutan cetak', 'Print order')}</span>
          {visHidden.length > 0 ? <button type="button" className="link" onClick={() => setHiddenFilms([])}>{L('tampilkan semua film', 'show all films')}</button> : <span>{sepFilms ? L('luas · sudut', 'coverage · angle') : ''}</span>}</div>}
        {inkRows.map((r, k) => {
          const up = k > 0 && <button className="ibtn" type="button" title={L('Cetak lebih dulu', 'Print earlier')} onClick={() => moveRow(k, -1)}>↑</button>
          const down = k < inkRows.length - 1 && <button className="ibtn" type="button" title={L('Cetak lebih akhir', 'Print later')} onClick={() => moveRow(k, 1)}>↓</button>
          const film = sepFilms ? sepFilms.findIndex((f) => (r.base ? f.role === 'underbase' : f.src === r.i)) : -1
          const f = film >= 0 ? sepFilms[film] : null
          const no = f ? film + 1 : sepFilms ? '–' : k + 1
          // rosette: each film's angle; interlock: which films have inverted dots
          const screen = f?.angle != null && (s.sepDots === 'roset' || (s.sepWhiteAngle != null && f.role !== 'ink')) ? ` · ${fmt(f.angle, 1)}°` : f?.inverted ? L(' · dibalik', ' · inverted') : ''
          const cov = f ? Math.round(f.coverage * 100) : null
          const bar = cov != null && <span className="covbar" style={{ width: `${Math.max(2, cov)}%` }} />
          if (r.base) {
            return (
              <div className={'inkcard base' + (hiddenFilms.includes(film) ? ' hid' : '')} key="base">
                {eye(film)}
                <span className="inksw"><span className="inkno">{no}</span></span>
                <div className="inkmain">
                  <div className="inktitle">{L('Underbase putih', 'White underbase')}</div>
                  <div className="inksub">{cov != null ? <span>{cov} %{screen}</span> : <span>{L('di bawah warna', 'under the colours')}</span>}</div>
                </div>
                <div className="inkact">{up || <span />}<span />{down || <span />}<span /></div>
                {bar}
              </div>
            )
          }
          const { ink, i } = r
          const role = rowRole(r, f)
          const label = inkLabel(ink.rgb, role, ink.name)
          const info = inkInfo(ink)
          const title = rowTitles[k]
          const ref = role === 'ink' ? info?.ref || '' : info && info.cat?.id !== STD_ID ? info.title : ''
          const kind = role === 'ink' ? info?.kind || null : null
          // an ink from outside the chosen brand (added because the brand lacks it)
          const extraInk = role === 'ink' && s.sepSet === 'katalog' && isBrand && info?.cat && info.cat.id !== activeCat.id
          const hex = rgbHex(ink.rgb)
          const open = inkPick === i
          return (
            <React.Fragment key={i}>
            <div className={'inkcard' + (sepFilms && !f ? ' off' : '') + (open ? ' open' : '') + (hiddenFilms.includes(film) ? ' hid' : '')}>
              {eye(film)}
              <label className={'inksw' + (kind ? ` ${kind}` : '')} style={{ '--c': hex }} title={L('Klik: warna bebas', 'Click: any colour')}>
                <span className="inkno">{no}</span>
                <input type="color" value={hex}
                  onChange={(e) => { const rgb = hexRgb(e.target.value); editRows((l) => l.map((x) => (x.ink && x === l.filter((y) => !y.base)[i] ? { ink: { ...x.ink, rgb, name: undefined, catId: undefined } } : x))) }} />
              </label>
              <div className="inkmain">
                <select className={'brandsel' + (info?.cat ? '' : ' free')} value={info?.cat ? info.cat.id : ''} title={L('Merek tinta. Ganti merek: dipilih warna terdekat dari merek itu (mis. hijau dari merek yang Anda punya)', 'Ink brand. Another brand: its closest colour is used (e.g. the green of the brand you have)')}
                  onChange={(e) => swapBrand(i, ink, e.target.value, kind, title)}>
                  {!info?.cat && <option value="">{L('Warna bebas', 'Free colour')}</option>}
                  {allCats.map((c) => <option key={c.id} value={c.id}>{brandName(c)}</option>)}
                </select>
                <div className="inktitle" title={label}>{title}{extraInk && <span className="kindpill extra" title={L(`Tidak ada warna yang mirip di ${activeCat.name}: beli tinta ini atau campur sesuai Pantone-nya`, `${activeCat.name} has nothing close: buy this ink or mix it to its Pantone`)}>{L('Tambahan', 'Extra')}</span>}{kind && <span className={'kindpill ' + kind} title={kind === 'neon' ? L('Neon: di pratinjau lebih kusam dari aslinya; cetak di atas underbase penuh', 'Neon: duller in the preview than in print; print on a full underbase') : L('Metalik: kilaunya tidak tampak di pratinjau; biasanya dicetak terakhir, padat', 'Metallic: its shine does not show in the preview; usually printed last, solid')}>{kind === 'neon' ? 'Neon' : L('Metalik', 'Metallic')}</span>}</div>
                <div className="inksub">
                  {ref && <span className="ref">{ref}</span>}
                  <span className="mono">{hex.toUpperCase()}</span>
                  {cov != null ? <span>{cov} %{screen}</span> : sepFilms ? <span>{L('tidak dipakai', 'not used')}</span> : null}
                </div>
              </div>
              {sim && (
                <span className="boost" title={L('Boost tinta ini: titiknya dibuat lebih rapat (+%), seperti "Boost Red" manual. Biasanya tidak perlu.', 'Boost this ink: its dots made denser (+%), like a manual "Boost Red". Usually not needed.')}>
                  <small>+%</small>
                  <NumField className="tiny" value={Math.round((ink.boost || 0) * 100)} min={0} max={100} step={5} digits={0}
                    onCommit={(v) => editRows((l) => l.map((x) => (x.ink && x === l.filter((y) => !y.base)[i] ? { ink: { ...x.ink, boost: v / 100 } } : x)))} />
                </span>
              )}
              <div className="inkact">
                {up || <span />}
                <button className={'ibtn cat' + (open ? ' on' : '')} type="button" title={L('Ganti dengan tinta dari katalog (Pantone / merek mana pun)', 'Replace with a catalogue ink (Pantone / any brand)')}
                  onClick={() => { setInkPick(open ? null : i); setPickQ('') }}><Icon name="layers" size={14} /></button>
                {down || <span />}
                {inkList.length > 1 && <button className="ibtn del" type="button" title={L('Hapus tinta ini', 'Remove this ink')} onClick={() => editRows((l) => { const ink = l.filter((y) => !y.base)[i]; return l.filter((x) => x !== ink) })}><Icon name="x" size={13} /></button>}
              </div>
              {bar}
            </div>
            {open && catPicker(i, hex, `${L('Ganti tinta', 'Replace ink')} ${no}`)}
            </React.Fragment>
          )
        })}
        {inkPick === 'new' && catPicker('new', null, L('Tambah tinta', 'Add an ink'))}
        <div className="btnrow">
          <button className={'btn' + (inkPick === 'new' ? ' on' : '')} type="button" disabled={inkList.length >= 12 || !inkList.length} title={L('Tambah tinta dari katalog (merek mana pun)', 'Add an ink from a catalogue (any brand)')}
            onClick={() => { setInkPick(inkPick === 'new' ? null : 'new'); setPickQ('') }}><Icon name="plus" /><span>{L('Tambah tinta', 'Add ink')}</span></button>
          {s.sepInks.length > 0 && s.sepSet !== 'saya' && <button className="btn" type="button" onClick={() => set({ sepInks: [], sepBaseAfter: 0 })}><Icon name="reset" /><span>{s.sepSet === 'auto' ? L('Otomatis lagi', 'Automatic again') : L('Kembali ke set', 'Back to the set')}</span></button>}
          {inkList.length > 0 && <button className="btn" type="button" title={L('Simpan daftar tinta ini (urutan + boost) sebagai "Tinta saya", mis. tinta yang ada di gudang', 'Save this ink list (order + boost) as "My inks", e.g. the inks you have in stock')}
            onClick={() => { const v = { inks: inkList.map((x) => { const c = x.name ? null : catInk(x.rgb); const name = x.name || (c ? inkLine(c.ink, c.cat) : undefined); const catId = x.name ? x.catId : c?.cat.id; return { rgb: x.rgb, opacity: x.opacity, boost: x.boost || 0, ...(name ? { name } : {}), ...(catId ? { catId } : {}) } }), baseAfter: baseAt }; setMyInks(v); set({ sepSet: 'saya', sepInks: v.inks, sepBaseAfter: v.baseAfter }); flash(L('Tersimpan sebagai Tinta saya', 'Saved as My inks')) }}>
            <Icon name="save" /><span>{L('Simpan sbg Tinta saya', 'Save as My inks')}</span></button>}
        </div>
        {inkRows.length > 0 && <p className="small">{L('↑ ↓ mengatur urutan cetak (underbase juga bisa dipindah, mis. abu dicetak sebelum underbase). Klik kotak warna untuk warna bebas, atau', '↑ ↓ set the print order (the underbase can move too, e.g. grey before it). Click a swatch for any colour, or')} <Icon name="layers" size={12} /> {L('untuk tinta Pantone / merek mana pun.', 'for a Pantone / any brand ink.')}
          {sim && L(' +% = boost tinta.', ' +% = ink boost.')}</p>}
      </div>
      {s.sepMethod !== 'spot' && sectionSpots}
      {dE != null && (
        <Row label={L('Kemiripan', 'Match')} hint={L('Selisih warna rata-rata antara desain dan simulasi hasil cetak (ΔE, dilihat dari jarak dekat). Di bawah 3 hampir tidak terlihat, di bawah 6 mirip. Simulasi memakai titik film yang sebenarnya, jadi pratinjau = perkiraan hasil cetak.', 'Average colour difference between the design and the simulated print (ΔE, seen from close by). Below 3 hardly visible, below 6 close. The simulation uses the real film dots, so the preview is what the print should look like.')}
          note={dEText}>
          <span className="mono">ΔE {fmt(dE, 1)}</span>
        </Row>
      )}
      <Row label="Underbase" hint={L('Lapisan putih di bawah warna supaya warna tetap terang di kaos gelap. Otomatis: dipakai di kaos gelap / berwarna, tidak di kaos putih. Ketebalannya dihitung per warna: padat di bawah warna terang dan jenuh, tipis di bawah warna gelap.', 'White layer under the colours so they stay bright on dark shirts. Auto: used on dark / coloured shirts, not on white. Its density is computed per colour: solid under bright and saturated colours, thin under dark ones.')}>
        <Seg value={s.sepBase} onChange={(v) => set({ sepBase: v })} options={[['auto', L('Otomatis', 'Auto')], ['ya', L('Ya', 'Yes')], ['tidak', L('Tidak', 'No')]]} />
      </Row>
      <Row label="Choke" hint={L('Underbase dibuat sedikit lebih kecil dari warna di atasnya supaya putihnya tidak mengintip di tepi bila registrasi bergeser sedikit. 0,1–0,3 mm umum dipakai.', 'The underbase is made slightly smaller than the colours on it so the white does not peek out at the edges when registration shifts a little. 0.1–0.3 mm is common.')}>
        <NumField className="short" value={s.sepChoke} min={0} max={2} step={0.05} digits={2} onCommit={(v) => set({ sepChoke: v })} />
        <span className="small"> mm</span>
      </Row>
      <Row label={L('Highlight putih', 'Highlight white')} hint={L('Tinta putih kedua, dicetak terakhir, hanya di bagian paling putih/terang supaya bersinar. Terlalu banyak membuat warna pucat seperti kapur, jadi dipakai seperlunya.', 'A second white, printed last, only on the whitest / brightest parts so they pop. Too much makes colours chalky, so it is used only where needed.')}>
        <input type="checkbox" checked={!!s.sepHighlight} onChange={(e) => set({ sepHighlight: e.target.checked, ...(s.sepSet === 'saya' ? {} : { sepInks: [], sepBaseAfter: 0 }) })} />
      </Row>
      <Row label={L('Expand warna', 'Colour expand')} note={s.sepExpand > 0 ? `≈ ${fmt((s.sepExpand / s.dpi) * 25.4, 2)} mm` : null}
        hint={L('Film warna dibuat sedikit lebih lebar (piksel pada DPI cetak), supaya kalau registrasi bergeser tidak ada celah atau underbase yang mengintip di tepi warna. Bersama Choke underbase. 1–3 px umum dipakai; 0 = mati. Di metode Simulasi hanya lapisan spot yang dilebarkan (titik halftone tidak, supaya warna tidak menggelap).', 'The colour films are made slightly wider (pixels at the print DPI), so a small registration shift leaves no gap or peeking underbase at colour edges. Works with the underbase choke. 1–3 px is common; 0 = off. With the Simulated method only spot layers are spread (not the halftone dots, which would darken the colours).')}>
        <NumField className="short" value={s.sepExpand} min={0} max={20} step={1} digits={0} onCommit={(v) => set({ sepExpand: v })} />
        <span className="small"> px</span>
      </Row>
      <Row label={L('Film kosong', 'Empty films')}
        hint={L('Tinta yang mencetak kurang dari persentase ini dari luas desain tidak dibuatkan film (hemat screen); tinta lain dihitung ulang tanpa tinta itu. 0 = semua tinta dipakai.', 'Inks printing on less than this share of the design get no film (saves a screen); the other inks are computed again without them. 0 = keep every ink.')}>
        <span className="small">{L('buang di bawah', 'drop below')} </span>
        <NumField className="short" value={s.sepDrop} min={0} max={10} step={0.1} digits={1} onCommit={(v) => set({ sepDrop: v })} />
        <span className="small"> %</span>
      </Row>
      {s.sepMethod === 'simulasi' && (
        <Row label={L('Hemat tinta', 'Ink saver')} hint={L('Underbase, highlight dan tinta dikurangi di bagian yang warnanya hanya berubah sedikit: lebih murah, cetakan lebih lembut. 50 % ≈ 12–25 % tinta lebih sedikit, 100 % lebih hemat lagi (mendekati film buatan tangan), tapi warna turun: diuji di 6 desain, 50 % menambah selisih warna 0,1–1,7 ΔE. Bandingkan angka Kemiripan.', 'Underbase, highlight and inks reduced where the colour changes only a little: cheaper, a softer print. 50 % ≈ 12–25 % less ink, 100 % even less (close to hand-made films), but colours drop: tested on 6 designs, 50 % adds 0.1–1.7 ΔE. Compare the Match number.')}>
          <Slider min={0} max={100} step={5} value={s.sepSaver} onCommit={(v) => set({ sepSaver: v })} />
          <NumField className="short" value={s.sepSaver} min={0} max={100} step={5} digits={0} onCommit={(v) => set({ sepSaver: v })} />
        </Row>
      )}
      {s.sepMethod === 'simulasi' && (
        <Row label={L('Titik putih maks.', 'Max white dot')} hint={L('Gradasi halus: di bagian gradasi, underbase dan highlight paling banyak sekian persen, jadi gradasi terang (kulit, tengkorak, langit) tetap bertitik dan tidak jadi petak putih rata. Warna yang memang rata di desain (tulisan, garis putih) tetap padat. 85 % seperti film buatan tangan; 100 = mati.', 'Smooth gradients: in gradients the underbase and highlight print at most this much, so light gradients (skin, skulls, sky) keep their dots instead of turning into flat white patches. Colours that are flat in the design (lettering, white outlines) stay solid. 85 % like hand-made films; 100 = off.')}>
          <Slider min={70} max={100} step={1} value={s.sepMaxDot} onCommit={(v) => set({ sepMaxDot: v })} />
          <NumField className="short" value={s.sepMaxDot} min={50} max={100} step={1} digits={0} onCommit={(v) => set({ sepMaxDot: v })} />
        </Row>
      )}
      {s.sepSet === 'auto' && shirtTone(s) === 'gelap' && (
        <Row label={L('Tinta kuat', 'Strong inks')} hint={L('Kaos gelap: tinta otomatis hanya warna kuat, tanpa tinta krem / pastel. Bagian terang dibuat oleh underbase dan highlight putih, tinta memberi warnanya, seperti film buatan tangan. Tinta krem cenderung dicetak penuh dan membuat petak datar di kulit / tengkorak.', 'Dark shirts: automatic inks are strong colours only, no cream / pastel ink. The white base and highlight make the light tones, the inks the hue, as in hand-made films. A cream ink tends to print full and makes flat patches in skin / skulls.')}>
          <input type="checkbox" checked={!!s.sepStrongInks} onChange={(e) => set({ sepStrongInks: e.target.checked, sepInks: [], sepBaseAfter: 0 })} />
        </Row>
      )}
      {s.sepMethod !== 'spot' && (
        <Row label={L('Boost warna', 'Colour boost')} note={s.sepBoost > 0 ? L('ΔE dihitung terhadap desain asli', 'ΔE is measured against the original design') : null}
          hint={L('Warna dibuat lebih jenuh dari desain (+%), karena hasil sablon di kaos sering terlihat lebih kalem dari layar. 0 = sesuai desain. Untuk satu tinta saja, pakai angka boost di daftar tinta.', 'Colours aimed more saturated than the design (+%), since prints on shirts often look calmer than the screen. 0 = as designed. For one ink only, use the boost number in the ink list.')}>
          <Slider min={0} max={30} step={1} value={s.sepBoost} onCommit={(v) => set({ sepBoost: v })} />
          <NumField className="short" value={s.sepBoost} min={0} max={50} step={1} digits={0} onCommit={(v) => set({ sepBoost: v })} />
        </Row>
      )}
      {s.sepMethod !== 'spot' && (
        <Row label={L('Nada warna', 'Tone')} hint={toneHint(true)}>
          <Seg value={s.tone === 'klasik' ? 'klasik' : 'presisi'} options={[['presisi', L('Presisi', 'Precise')], ['klasik', L('Klasik', 'Classic')]]} onChange={(v) => set({ tone: v })} />
        </Row>
      )}
      {s.sepMethod === 'simulasi' && (
        <>
          <Row label={L('Gaya titik', 'Dot style')}
            hint={L('Satu sudut: semua film di sudut yang sama, titik bertumpuk (titik di atas titik), paling aman dari moire. Roset: tiap film sudut berbeda (seperti CMYK), titik menyebar. Interlock: separuh warna (berselang menurut hue) memakai titik yang dibalik, jadi warna yang bersebelahan dicetak berdampingan, tidak menindih: gradasi antar warna (mis. toska ke biru) lebih bersih. Bandingkan angka Kemiripan untuk memilih.', 'One angle: every film at the same angle, dots stacked (dot on dot), safest against moiré. Rosette: a different angle per film (like CMYK), dots spread. Interlock: half of the colours (alternating by hue) use inverted dots, so neighbouring colours print side by side instead of on top of each other: cleaner blends between colours (e.g. teal to blue). Compare the Match number to choose.')}>
            <Seg value={s.sepDots} onChange={(v) => set({ sepDots: v })} options={[['satu-sudut', L('Satu sudut', 'One angle')], ['roset', L('Roset', 'Rosette')], ['interlock', 'Interlock']]} />
          </Row>
          <Row label={L('Film (LPI)', 'Film (LPI)')} hint={L('Kerapatan titik halftone di semua film. 45–55 LPI umum untuk kaos (screen 230–305 mesh). Sudut = sudut film (Roset: sudut underbase; warna lain bergeser 15–75°).', 'Halftone dot spacing on every film. 45–55 LPI is common for shirts (230–305 mesh screens). Angle = the film angle (Rosette: the underbase angle; the colours are offset by 15–75°).')}>
            <NumField className="short" value={s.sepLpi} min={10} max={100} step={1} digits={0} onCommit={(v) => set({ sepLpi: v })} />
            <span className="small">LPI · {L('sudut', 'angle')}</span>
            <NumField className="short" value={s.sepAngle} min={-90} max={90} step={0.5} digits={1} onCommit={(v) => set({ sepAngle: v })} />
            <span className="small">°</span>
          </Row>
          {s.sepDots !== 'roset' && <Row label={L('Sudut putih', 'White angle')} hint={L('Film putih (underbase dan highlight) di sudut sendiri, mis. 15° dari warna (22,5° → 7,5°), seperti film pecah warna buatan tangan: tidak moire dengan warna, dan bila screen putih sedikit bergeser saat cetak, warnanya tetap rapi (diuji: geser 0,25 mm, selisih warna naik 0,4 saja, bukan 1,4). Sama = satu sudut dengan warna.', 'The white films (underbase and highlight) on their own angle, e.g. 15° from the colours (22.5° → 7.5°), like hand-made film separations: no moiré with the colours, and when the white screen shifts a little on press the colours stay clean (tested: a 0.25 mm shift raises the colour difference by 0.4, not 1.4). Same = one angle with the colours.')}>
            <Seg value={s.sepWhiteAngle == null ? 'sama' : 'beda'} onChange={(v) => set({ sepWhiteAngle: v === 'sama' ? null : Number(s.sepAngle) - 15 })} options={[['sama', L('Sama', 'Same')], ['beda', L('Sendiri', 'Own')]]} />
            {s.sepWhiteAngle != null && (
              <>
                <NumField className="short" value={s.sepWhiteAngle} min={-90} max={90} step={0.5} digits={1} onCommit={(v) => set({ sepWhiteAngle: v })} />
                <span className="small">°</span>
              </>
            )}
          </Row>}
          <Row label={L('Bentuk titik', 'Dot shape')}>
            <select value={s.sepShape} onChange={(e) => set({ sepShape: e.target.value })}>
              {SHAPES.filter((o) => ['elips', 'bulat', 'bulat-murni', 'kotak', 'berlian', 'garis'].includes(o[0])).map((o) => <option key={o[0]} value={o[0]}>{optLabel(o)}</option>)}
            </select>
          </Row>
        </>
      )}
      <Row label={L('Lindungi teks', 'Protect text')} hint={L('Tulisan dicetak dengan satu tinta terdekat, padat (tanpa titik), supaya tajam.', 'Lettering prints in the nearest single ink, solid (no dots), so it stays sharp.')}>
        <input type="checkbox" checked={!!s.protectText} onChange={(e) => set({ protectText: e.target.checked })} />
      </Row>
      <h4 className="subhead">{L('Output film', 'Film output')}</h4>
      <Row label={L('Format', 'Format')} hint={L('ZIP: satu file berisi film PNG per tinta, hasil simulasi dan lembar info (PDF + teks). PNG: file-file yang sama, terpisah di folder. PDF: satu file, halaman 1 lembar info, lalu satu halaman per film di ukuran asli (siap cetak film). PSD: satu file Photoshop dengan spot channel per film (nama dan warna tinta), plus lembar info PDF.', 'ZIP: one file with a PNG film per ink, the simulated print and the info sheet (PDF + text). PNG: the same files, separate in the folder. PDF: one file, page 1 the info sheet, then one page per film at real size (ready for film printing). PSD: one Photoshop file with a spot channel per film (ink name and colour), plus the info sheet PDF.')}>
        <Seg value={WEB && s.sepFormat === 'png' ? 'zip' : s.sepFormat} onChange={(v) => set({ sepFormat: v })} options={WEB ? [['zip', 'ZIP'], ['pdf', 'PDF'], ['psd', 'PSD']] : [['zip', 'ZIP'], ['png', 'PNG'], ['pdf', 'PDF'], ['psd', 'PSD']]} />
      </Row>
      <Row label={L('Tanda register', 'Registration')} hint={L('Posisi tanda register di tepi setiap film (tengah atas, bawah, kiri, kanan) dan tanda sudut di keempat pojok desain. Posisinya sama di semua film, jadi film bisa disamakan di meja lampu dan di mesin.', 'Where the registration marks go on the border of every film (middle of the top, bottom, left, right) and corner marks at the four corners of the design. They are in the same place on every film, so the films line up on a light table and on press.')}>
        <div className="sizes regsides">
          {[['regTop', L('Atas', 'Top')], ['regBottom', L('Bawah', 'Bottom')], ['regLeft', L('Kiri', 'Left')], ['regRight', L('Kanan', 'Right')], ['regCorners', L('Sudut', 'Corners')]].map(([k, l]) => (
            <button key={k} type="button" className={s[k] ? 'chip on' : 'chip'} aria-pressed={!!s[k]} onClick={() => set({ [k]: !s[k] })}>{l}</button>
          ))}
        </div>
      </Row>
      {(s.regTop || s.regBottom || s.regLeft || s.regRight) && (
        <>
          <Row label={L('Bentuk', 'Symbol')}>
            <div className="seg regshapes">
              {Object.keys(REG_SHAPES).map((k) => (
                <button key={k} type="button" className={s.regShape === k ? 'on' : ''} onClick={() => set({ regShape: k })} title={{ lingkaran: L('Lingkaran + silang', 'Cross in a circle'), silang: L('Silang', 'Cross'), target: L('Target (2 lingkaran)', 'Target (2 circles)'), kotak: L('Kotak + silang', 'Cross in a square'), berlian: L('Berlian + silang', 'Cross in a diamond') }[k]}>
                  <RegIcon shape={k} />
                </button>
              ))}
            </div>
          </Row>
          <Row label={L('Ukuran tanda', 'Mark size')} hint={L('Lebar seluruh tanda dan tebal garisnya. Garis 0,25 mm umum dipakai; pertebal bila tanda susah terlihat di film atau screen.', 'The overall width of a mark and its line thickness. A 0.25 mm line is common; make it thicker when the marks are hard to see on the film or screen.')}>
            <NumField className="short" value={s.regSize} min={3} max={30} step={1} digits={1} onCommit={(v) => set({ regSize: v })} />
            <span className="small">mm · {L('garis', 'line')}</span>
            <NumField className="short" value={s.regLine} min={0.05} max={2} step={0.05} digits={2} onCommit={(v) => set({ regLine: Math.min(v, Number(s.regSize) / 4) })} />
            <span className="small">mm</span>
          </Row>
        </>
      )}
      <Row label={L('Tepi film', 'Film border')} hint={L('Ruang di sekeliling desain pada setiap film, berisi tanda registrasi dan nama film.', 'Space around the design on every film, with registration marks and the film name.')}>
        <NumField className="short" value={s.sepMargin} min={0} max={50} step={1} digits={0} onCommit={(v) => set({ sepMargin: v })} />
        <span className="small"> mm</span>
      </Row>
      {(() => {
        const need = Math.ceil(marksMinMargin(toMarks(s)) * 10) / 10
        return Number(s.sepMargin) < need ? (
          <p className="small warnline">
            {L(`Tepi ${s.sepMargin} mm terlalu kecil untuk tanda register ini (minimal ${fmt(need)} mm).`, `A ${s.sepMargin} mm border is too small for these marks (at least ${fmt(need)} mm).`)}{' '}
            <button type="button" className="link" onClick={() => set({ sepMargin: Math.ceil(need) })}>{L(`Pakai ${Math.ceil(need)} mm`, `Use ${Math.ceil(need)} mm`)}</button>
          </p>
        ) : null
      })()}
    </>
  )
  const sectionTekstur = (
    <>
      <GrainBlock s={s} set={set} />
      <h4 className="subhead">{L('Tekstur gambar', 'Image textures')}</h4>
      <TextureLayers layers={s.distress || []} onChange={(d) => set({ distress: d })} />
    </>
  )
  const sectionBody = { gambar: sectionGambar, kaos: sectionKaos, ukuran: sectionUkuran, halftone: sectionHalftone, warna: sectionWarna, tekstur: sectionTekstur }[sablon && sec === 'halftone' ? 'warna' : !sablon && sec === 'warna' ? 'halftone' : sec]

  const mockOutTip = L(
    'Setiap export juga menyimpan mockup kaos dari hasil cetaknya (dengan tekstur: mockup vintage dan biasa), memakai pengaturan terakhir di Mockup (belum pernah diatur: kaos 3D, depan, ukuran L, di tengah). File: .._mockup_depan.jpg di samping file cetak.',
    'Every export also saves a shirt mockup of its print (with a texture: a vintage and a plain mockup), with the last Mockup settings (never set: 3D shirt, front, size L, centred). File: .._mockup_front.jpg next to the print file.',
  )
  const sideDesain = (
    <aside className={sheetOpen ? 'side' : 'side closed'}>
      <button type="button" className="grabber" aria-expanded={sheetOpen} onClick={() => setSheetOpen((o) => !o)}
        title={sheetOpen ? L('Turunkan panel: gambar lebih besar', 'Lower the panel: a bigger image') : L('Naikkan panel pengaturan', 'Raise the settings panel')}>
        <Icon name="chevron" size={14} />
      </button>
      <nav className="sidetabs">
        {SECTIONS.map(([v, ic, l]) => (
          <button key={v} type="button" className={sec === v ? 'on' : ''} onClick={() => { setSec(v); setSheetOpen(true) }}>
            <Icon name={ic} size={18} /><span>{l}</span>
          </button>
        ))}
      </nav>
      <div className="scroll">{sectionBody}</div>
      <footer className="foot">
        {alerts}
        {hasTexture(s) && (
          <label className="dualout" title={L('Satu kali export, dua hasil: versi vintage (dengan tekstur / grain) dan versi biasa tanpa tekstur, ukuran dan pengaturan lain sama. File: .._vintage dan .._biasa.', 'One export, two results: the vintage version (with the texture / grain) and the plain version without it, same size and other settings. Files: .._vintage and .._biasa.')}>
            <input type="checkbox" checked={s.dualOut !== false} onChange={(e) => set({ dualOut: e.target.checked })} />
            <span>{L('Simpan juga versi biasa (tanpa tekstur)', 'Also save the plain version (no texture)')}</span>
          </label>
        )}
        <label className="dualout" title={mockOutTip}>
          <input type="checkbox" checked={s.mockOut !== false} onChange={(e) => set({ mockOut: e.target.checked })} />
          <span>{L('Simpan juga mockup', 'Also save the mockup')}</span>
        </label>
        <button className="btn primary wide big" disabled={!canExport || saving} onClick={exportPng} type="button" title={sablon ? L('Simpan film per tinta + simulasi + lembar info, sesuai format di Output film (Ctrl E)', 'Save the films per ink + simulation + info sheet, in the Film output format (Ctrl E)') : L('Simpan PNG siap cetak (Ctrl E)', 'Save the print-ready PNG (Ctrl E)')}>
          <Icon name="download" size={18} /><span>{saving ? L('Menyimpan…', 'Saving…') : (sablon ? L(`Export ${res?.films?.length || ''} film`, `Export ${res?.films?.length || ''} films`) : 'Export PNG') + (dualOut && canExport ? L(' (vintage + biasa)', ' (vintage + plain)') : '')}</span>
        </button>
        {!sablon && <button className="link testsheet" onClick={makeTestSheet} type="button" title={L('22 × 30 cm: grid LPI × bentuk titik, tes titik/lubang minimum, chart warna', '22 × 30 cm: LPI × dot shape grid, min. dot/hole test, colour chart')}>
          <Icon name="sheet" size={13} /><span>{L('Lembar uji cetak', 'Test print sheet')} ({s.shirtType === 'putih' ? L('kaos putih', 'white shirt') : L('kaos hitam', 'black shirt')}, {s.dpi} DPI)…</span>
        </button>}
        {/* an error is already in the alerts above (the start page shows it only here) */}
        {toast !== err && toastEl}
      </footer>
    </aside>
  )

  const batchStatus = (i) => {
    const lg = batch.log.find((x) => x.i === i)
    if (lg) return lg.state === 'ok' ? ['b-ok', sablon ? L(`✓ ${lg.films} film tersimpan`, `✓ ${lg.films} films saved`) : L('✓ tersimpan', '✓ saved')] : ['b-bad', `✗ ${lg.msg}`]
    if (!batch.running) return ['', '']
    const c = batch.cur
    if (c?.i !== i) return ['b-wait', L('menunggu', 'waiting')]
    return ['b-run', c.state === 'render' ? L(`memproses ${Math.round(c.frac * 100)} %`, `rendering ${Math.round(c.frac * 100)} %`) : c.state === 'ai' ? `AI ${Math.round(c.frac * 100)} %` : c.state === 'sep' ? L('memisahkan warna…', 'separating…') : L('menyiapkan…', 'preparing…')]
  }
  const batchStage = (
    <main className="stage">
      {batch.files.length ? (
        <div className="batchgrid">
          {batch.files.map((p, i) => {
            const [cls, msg] = batchStatus(i)
            const file = p.split(/[\\/]/).pop()
            return (
              <figure key={p} className={'bcard ' + cls} title={`${p}${msg ? '\n' + msg : ''}`}>
                <div className="bthumb">{thumbs[p] ? <img src={thumbs[p]} alt="" /> : <Icon name={thumbs[p] === null ? 'alert' : 'image'} size={28} />}</div>
                <figcaption>
                  <span className="bname">{i + 1}. {file}</span>
                  {msg && <span className="bmsg">{msg}</span>}
                </figcaption>
                {!batch.running && <button className="bdel" type="button" title={L('Hapus dari daftar', 'Remove from the list')} onClick={() => removeBatchFile(p)}><Icon name="x" size={14} /></button>}
              </figure>
            )
          })}
          {!batch.running && (
            <button type="button" className="bcard badd" onClick={pickBatchFiles}><Icon name="plus" size={28} /><span>{L('Tambah gambar', 'Add images')}</span></button>
          )}
        </div>
      ) : (
        <div className="viewer empty">
          <div className="emptycard">
            <span className="emptyico"><Icon name="files" size={26} /></span>
            <h2>{L('Export banyak gambar sekaligus', 'Export many images at once')}</h2>
            <p>{sablon ? L('Mode Sablon: setiap gambar dipisah jadi film dengan pengaturan tab Desain.', 'Sablon mode: each image is separated into films with the Design tab settings.') : L('Mode DTF: setiap gambar dibuat file cetak dengan pengaturan tab Desain.', 'DTF mode: each image becomes a print file with the Design tab settings.')}</p>
            <div className="emptyacts">
              <button className="btn primary" type="button" onClick={pickBatchFiles}><Icon name="plus" /><span>{L('Pilih gambar…', 'Choose images…')}</span></button>
            </div>
            <p className="emptynote">{L('atau seret banyak file gambar ke jendela ini', 'or drop many image files on this window')}</p>
          </div>
        </div>
      )}
    </main>
  )
  const sideBatch = (
    <aside className="side">
      <div className="sidehead">
        <Icon name="files" size={18} /><b>{L('Export banyak', 'Batch export')}</b>
        <Help text={sablon
          ? L('Banyak gambar sekaligus dengan pengaturan sablon tab Desain (kaos, set tinta, jumlah warna, LPI, spot warna). Tiap gambar dapat hasil simulasi, film per tinta dan urutan cetak sendiri. Background dihapus otomatis; crop, penghapus, kuas spot dan putar tidak ikut (khusus satu gambar). File bisa juga diseret ke jendela.', 'Many images at once with the sablon settings of the Design tab (shirt, ink set, number of colours, LPI, spot colours). Each image gets its own simulated print, one film per ink and print order. The background is removed automatically; crop, eraser, spot brush and rotation do not apply (they belong to one image). You can also drop files on the window.')
          : L('Banyak gambar sekaligus dengan pengaturan tab Desain (kaos, DPI, halftone, tekstur). Background dihapus otomatis per gambar dan auto-trim ikut; crop, penghapus dan putar tidak ikut (khusus satu gambar). File bisa juga diseret ke jendela.', 'Many images at once with the Design tab settings (shirt, DPI, halftone, texture). The background is removed per image and auto-trim applies; crop, eraser and rotation do not (they belong to one image). You can also drop files on the window.')} />
      </div>
      <div className="scroll">
        <Row label={L('Ukuran', 'Size')} hint={s.batchFit === 'kotak' ? L('Muat dalam kotak: setiap desain dibesarkan sebesar mungkin tanpa melewati lebar maupun tinggi kotak; rasio tetap.', 'Fit in box: each design as large as possible within the box width and height; ratio kept.') : L('Lebar tetap: semua desain selebar ukuran di tab Desain → Ukuran; tinggi ikut rasio.', 'Fixed width: every design as wide as set in Design → Size; height follows.')}>
          <Seg value={s.batchFit} onChange={(v) => set({ batchFit: v })} options={[['lebar', L('Lebar tetap', 'Fixed width')], ['kotak', L('Muat kotak', 'Fit in box')]]} />
        </Row>
        {s.batchFit === 'kotak' ? (
          <Row label={L('Kotak (cm)', 'Box (cm)')}>
            <NumField className="short" value={s.batchW} min={1} max={300} step={0.5} digits={1} onCommit={(v) => set({ batchW: v })} />
            <span className="small">×</span>
            <NumField className="short" value={s.batchH} min={1} max={300} step={0.5} digits={1} onCommit={(v) => set({ batchH: v })} />
          </Row>
        ) : <p className="small">{L('Lebar', 'Width')} {fmt(s.widthCm)} cm · {s.dpi} DPI</p>}
        <label className="dualout" title={mockOutTip}>
          <input type="checkbox" checked={s.mockOut !== false} disabled={batch.running} onChange={(e) => set({ mockOut: e.target.checked })} />
          <span>{L('Simpan juga mockup tiap gambar', 'Also save a mockup of each image')}</span>
        </label>
        {!sablon && <Row label={L('Perbesar AI', 'AI Upscale')} hint={L(`Gambar dengan resolusi efektif di bawah ${LOW_DPI} DPI diperbesar dulu dengan AI (2× atau 4×), kehalusan seperti di tab Desain → Gambar. Lebih lama, hasil lebih tajam.`, `Images below ${LOW_DPI} effective DPI are upscaled with AI first (2× or 4×), with the AI style of Design → Image. Slower, sharper.`)}>
          <input type="checkbox" checked={s.batchAi} disabled={batch.running} onChange={(e) => set({ batchAi: e.target.checked })} />
        </Row>}
        <div className="btnrow">
          <button className="btn" type="button" disabled={batch.running} onClick={pickBatchFiles}><Icon name="image" /><span>{L('Pilih gambar…', 'Choose images…')}</span></button>
          <button className="btn" type="button" disabled={batch.running || !batch.files.length} onClick={pickBatchDir}><Icon name="folder" /><span>{L('Folder hasil…', 'Output folder…')}</span></button>
        </div>
        {batch.files.length > 0 && (
          <p className="small">
            <b>{L(`${batch.files.length} gambar`, `${batch.files.length} images`)}</b>{sablon ? L(' · sablon: simulasi + film + urutan cetak per gambar', ' · sablon: simulated print + films + print order per image') : ''}
            <br />{L('Disimpan ke:', 'Saved to:')} <span className="mono">{batch.dir}</span>
          </p>
        )}
        {batch.running && (
          <p className="small">
            {batch.cur ? L(`Gambar ${batch.cur.i + 1} dari ${batch.cur.n}: ${batch.cur.name}`, `Image ${batch.cur.i + 1} of ${batch.cur.n}: ${batch.cur.name}`) : L('Menyiapkan…', 'Preparing…')}
            {batch.cur?.state === 'render' ? ` · ${Math.round(batch.cur.frac * 100)} %` : batch.cur?.state === 'ai' ? ` · AI ${Math.round(batch.cur.frac * 100)} %` : batch.cur?.state === 'sep' ? L(' · memisahkan warna…', ' · separating…') : ''}
            <span className="pbar"><span style={{ width: `${batch.cur ? ((batch.cur.i + (batch.cur.state === 'render' ? batch.cur.frac : 0)) / batch.cur.n) * 100 : 0}%` }} /></span>
          </p>
        )}
        {batch.done && <p className="small">{batch.done.cancelled ? L('Dihentikan', 'Stopped') : L('Selesai', 'Finished')}: {L(`${batch.done.ok} berhasil, ${batch.done.failed} gagal.`, `${batch.done.ok} done, ${batch.done.failed} failed.`)}</p>}
        {batch.log.length > 0 && (
          <ul className="batchlog">
            {batch.log.map((it) => (
              <li key={it.i} className={it.state === 'ok' ? 'ok' : 'bad'} title={it.msg}>
                {it.state === 'ok' ? '✓' : '✗'} {it.name}{it.state === 'gagal' ? ` — ${it.msg}` : ` → ${it.msg.split(' + ').map((f) => f.split(/[\\/]/).pop()).join(' + ')}${it.mockups ? ` + ${it.mockups} mockup` : ''}`}
              </li>
            ))}
          </ul>
        )}
      </div>
      <footer className="foot">
        {!batch.running ? (
          <button className="btn primary wide big" type="button" disabled={!batch.files.length || !batch.dir} onClick={startBatch}>
            <Icon name="download" size={18} /><span>{batch.files.length ? L(`Mulai export ${batch.files.length} gambar`, `Export ${batch.files.length} images`) : L('Mulai export', 'Start export')}</span>
          </button>
        ) : (
          <button className="btn wide big" type="button" onClick={() => (sablon ? (sepBatchStop.current = true) : invoke('batch_cancel'))}><Icon name="x" size={18} /><span>{L('Hentikan', 'Stop')}</span></button>
        )}
        {toastEl}
      </footer>
    </aside>
  )

  return (
    <div className="shell">
      {topbar}
      <div className="app">
        {tab === 'batch' ? batchStage : stage}
        {tab === 'batch' ? sideBatch : sideDesain}
      </div>
      <UpdateBar u={upd} />
      {keySheet}
    </div>
  )
}

// ------------------------------------------------------------------ texture picker
const TEX_FILTERS = () => [{ name: L('Tekstur', 'Textures'), extensions: ['png', 'jpg', 'jpeg', 'tif', 'tiff', 'webp', 'bmp'] }]

// up to 3 textures stacked on one design: holes of every layer are joined, fades multiply
const MAX_TEX_LAYERS = 3
/** the vintage grain: a texture over any halftone pattern (or over solid colour). Used only
 *  when turned on; the type in a select, with an engine-made preview at the strength */
function GrainBlock({ s, set }) {
  const [sw, setSw] = useState({})
  const amt = Math.min(GRAIN_MAX, Math.max(1, Number(s.grainAmt) || 20))
  const on = !!s.grainOn
  useEffect(() => {
    if (!on) return undefined
    let live = true
    const t = setTimeout(() => {
      invoke('grain_swatches', { strength: amt / 100 })
        .then((v) => live && setSw(Object.fromEntries(v.map((x) => [x.grain, x.thumb]))))
        .catch(() => {})
    }, 150)
    return () => {
      live = false
      clearTimeout(t)
    }
  }, [amt, on])
  const g = GRAINS.some(([v]) => v === s.grain) ? s.grain : 'sedang'
  // the preview's white ink in black on a light shirt
  const light = shirtTone(s) === 'terang'
  return (
    <>
      <Row label="Grain" hint={L('Butiran vintage (seperti sablon lama yang sudah dicuci) di atas halftone pola apa pun (AM, FM, interlock, bentuk titik) atau di atas warna padat. Bukan pola halftone: halftone tetap dipilih di tab Halftone. Hanya dipakai kalau dicentang. Lubang terkecil tetap ≥ 0,15 mm, tanpa semi-transparan.', 'Vintage grain (like an old, washed screen print) over any halftone pattern (AM, FM, interlock, dot shapes) or over solid colour. Not a halftone pattern: the halftone is still chosen in the Halftone tab. Used only when ticked. The smallest holes stay ≥ 0.15 mm, nothing semi-transparent.')}>
        <label className="grainuse">
          <input type="checkbox" checked={on} onChange={(e) => set({ grainOn: e.target.checked })} />
          <span>{L('Pakai grain', 'Use grain')}</span>
        </label>
      </Row>
      <Row label={L('Jenis', 'Type')} hint={L('Ukuran butiran di cetakan. Halus: bintik kecil rapat. Sedang: bintik tidak rata, paling umum. Kasar: bercak aus besar.', 'Speck size on the print. Fine: small dense specks. Medium: uneven specks, the usual one. Coarse: big worn patches.')}>
        <select value={g} disabled={!on} onChange={(e) => set({ grain: e.target.value })}>
          {GRAINS.map((o) => <option key={o[0]} value={o[0]}>{optLabel(o)}</option>)}
        </select>
        {on && sw[g] && <img className="grainprev" src={sw[g]} alt="" draggable={false} title={L('Contoh 2 × 2 cm di cetakan', '2 × 2 cm of the print')} style={{ background: shirtCss(s), filter: light ? 'invert(1)' : undefined }} />}
      </Row>
      {on && (
        <>
          <Row label={L('Kekuatan', 'Strength')} hint={L('Berapa banyak tinta yang aus (lubang). 15–25 % = vintage halus, 35 % ke atas = sangat aus.', 'How much of the ink is worn away (holes). 15–25 % = subtle vintage, 35 % and up = heavily worn.')}>
            <Slider min={1} max={GRAIN_MAX} step={1} value={amt} onCommit={(v) => set({ grainAmt: v })} format={(v) => `${Math.round(v)}%`} />
          </Row>
          <Row label={L('Cara', 'Mode')} hint={L('Lubang: butiran jadi lubang kecil di tinta (kaos terlihat). Campur: lubang + nada sedikit memudar. Pudar: hanya memudarkan nada (titik mengecil), tanpa lubang.', 'Holes: the specks become small holes in the ink (the shirt shows). Mix: holes + a slight fade. Fade: only fades the tones (smaller dots), no holes.')}>
            <Seg value={s.grainMode || 'lubang'} onChange={(v) => set({ grainMode: v })} options={[['lubang', L('Lubang', 'Holes')], ['campur', L('Campur', 'Mix')], ['pudar', L('Pudar', 'Fade')]]} />
          </Row>
        </>
      )}
    </>
  )
}

function TextureLayers({ layers, onChange }) {
  const [act, setAct] = useState(0)
  const n = layers.length
  const i = Math.min(act, Math.max(0, n - 1))
  const setLayer = (l) => {
    if (l) onChange(n ? layers.map((x, k) => (k === i ? l : x)) : [l])
    else {
      // "Tanpa tekstur" removes this layer
      onChange(layers.filter((_, k) => k !== i))
      setAct(Math.max(0, i - 1))
    }
  }
  const add = () => {
    if (n >= MAX_TEX_LAYERS) return
    // a new layer starts turned and shifted, so the same texture twice does not line up
    const v = n * 90
    onChange([...layers, { ...newTexture(null), angle: v, offset_mm: [n * 17, n * -11] }])
    setAct(n)
  }
  const label = (l) => (l?.path ? l.path.replace(/^lib:/, '').split(/[\\/]/).pop().replace(/\.[^.]+$/, '').replace(/[-_]/g, ' ') : L('pilih tekstur', 'choose texture'))
  return (
    <>
      {n > 0 && (
        <div className="layertabs">
          <Help text={L('Sampai 3 tekstur bisa ditumpuk: klik "+ Lapisan". Lubang semua lapisan digabung, pudar ditumpuk. Pilih "Tanpa tekstur" untuk membuang lapisan yang dipilih.', 'Stack up to 3 textures: click "+ Layer". Holes of all layers add up, fades multiply. Choose "No texture" to remove the selected layer.')} />
          {layers.map((l, k) => (
            <button key={k} type="button" className={k === i ? 'chip on' : 'chip'} onClick={() => setAct(k)} title={label(l)}>
              {k + 1}. {label(l)}
            </button>
          ))}
          {n < MAX_TEX_LAYERS && layers[n - 1]?.path && (
            <button type="button" className="chip" onClick={add} title={L('Tumpuk tekstur lain di atasnya (maks. 3)', 'Stack another texture on top (max. 3)')}><Icon name="plus" size={11} /> {L('Lapisan', 'Layer')}</button>
          )}
        </div>
      )}
      <TexturePicker layer={layers[i]} onChange={setLayer} />
    </>
  )
}

function TexturePicker({ layer, onChange }) {
  const [lib, setLib] = useState([]) // built-in + own library (own: true)
  const [ext, setExt] = useState(null) // chosen file outside the library (older projects)
  const [err, setErr] = useState('')
  const [adding, setAdding] = useState(false)
  const [ask, setAsk] = useState(null) // own texture waiting for "Hapus?" confirmation
  useEffect(() => {
    invoke('textures').then(setLib).catch((e) => setErr(String(e)))
  }, [])
  const upd = (patch) => onChange({ ...layer, ...patch })
  const choose = (path) => onChange(path ? { ...(layer || newTexture(path)), path } : null)
  const sel = layer?.path
  useEffect(() => {
    if (!sel || sel.startsWith('lib:') || lib.some((t) => t.path === sel)) {
      setExt(null)
      return
    }
    invoke('texture_file', { path: sel }).then(setExt).catch(() => setExt(null))
  }, [sel, lib])
  // several files at once; they are copied into the app's own library and stay there
  const addFiles = async () => {
    const p = await open({ multiple: true, filters: TEX_FILTERS() })
    if (!p) return
    setAdding(true)
    setErr('')
    try {
      const r = await invoke('add_textures', { paths: Array.isArray(p) ? p : [p] })
      setLib((xs) => {
        const have = new Set(xs.map((x) => x.path))
        return [...xs, ...r.added.filter((a) => !have.has(a.path))]
      })
      if (r.added.length === 1) choose(r.added[0].path)
      if (r.failed.length) setErr(L(`Tidak bisa ditambahkan: ${r.failed.join(' · ')}`, `Could not add: ${r.failed.join(' · ')}`))
    } catch (e) {
      setErr(String(e))
    } finally {
      setAdding(false)
    }
  }
  const remove = async (path) => {
    setAsk(null)
    try {
      await invoke('remove_texture', { path })
      setLib((xs) => xs.filter((x) => x.path !== path))
      if (sel === path) choose(null)
    } catch (e) {
      setErr(String(e))
    }
  }
  const variasi = () => {
    const r = (n) => Math.floor(Math.random() * n)
    upd({ angle: [0, 90, 180, 270][r(4)], mirror: r(2) === 1, offset_mm: [r(81) - 40, r(81) - 40] })
  }
  const items = [...lib, ...(ext ? [{ ...ext, ext: true }] : [])]
  const nOwn = lib.filter((t) => t.own).length
  const mode = layer?.mode || 'lubang'
  return (
    <>
      <div className="texgrid">
        <button type="button" className={!sel ? 'tex on' : 'tex'} onClick={() => choose(null)} title={L('Tanpa tekstur', 'No texture')}>
          <span className="texnone">{L('Tanpa', 'None')}</span>
          <span className="texname">{L('Tanpa tekstur', 'No texture')}</span>
        </button>
        {items.map((t) => (
          <div className="texwrap" key={t.path}>
            <button type="button" className={sel === t.path ? 'tex on' : 'tex'} onClick={() => choose(t.path)}
              title={`${t.name} · ${t.w}×${t.h} px${t.own ? L(' · pustaka saya', ' · my library') : t.ext ? L(' · file di luar pustaka', ' · file outside the library') : ''}`}>
              <img src={t.thumb} alt={t.name} draggable={false} />
              <span className="texname">{t.own ? '★ ' : ''}{t.name}</span>
            </button>
            {t.own && (ask === t.path ? (
              <button type="button" className="texdel ask" onClick={() => remove(t.path)} onMouseLeave={() => setAsk(null)} title={L('Klik lagi untuk menghapus dari pustaka', 'Click again to remove from the library')}>{L('Hapus?', 'Delete?')}</button>
            ) : (
              <button type="button" className="texdel" onClick={() => setAsk(t.path)} title={L('Hapus dari pustaka saya', 'Remove from my library')}>×</button>
            ))}
          </div>
        ))}
        {!WEB && <button type="button" className="tex" disabled={adding} onClick={addFiles} title={L('Tambah satu atau banyak file tekstur (PNG/JPG/TIFF/WebP). Disimpan di pustaka aplikasi, tidak perlu upload lagi.', 'Add one or more texture files (PNG/JPG/TIFF/WebP). They stay in the app library, no need to add them again.')}>
          <span className="texnone">{adding ? '…' : '+'}</span>
          <span className="texname">{adding ? L('Menambahkan…', 'Adding…') : L('Tambah…', 'Add…')}</span>
        </button>}
      </div>
      {err && <p className="error">{err}</p>}
      {nOwn > 0 && <p className="small">{L(`★ = pustaka saya (${nOwn}), tersimpan di aplikasi.`, `★ = my library (${nOwn}), kept in the app.`)}</p>}
      {layer && (
        <>
          <Row label={L('Cara', 'Mode')} hint={L('Lubang: area gelap tekstur jadi lubang di tinta. Campur: lubang + memudar di area abu-abu (paling alami). Pudar: hanya memudarkan nada (titik mengecil).', 'Holes: dark texture areas become holes in the ink. Mix: holes + fading in grey areas (most natural). Fade: only fades the tones (smaller dots).')}>
            <Seg value={mode} onChange={(v) => upd({ mode: v })} options={[['lubang', L('Lubang', 'Holes')], ['campur', L('Campur', 'Mix')], ['pudar', L('Pudar', 'Fade')]]} />
          </Row>
          {mode !== 'pudar' && (
            <Row label={L('Kekuatan', 'Strength')}>
              <input type="range" min="0.05" max="0.95" step="0.01" value={layer.threshold ?? 0.5} onChange={(e) => upd({ threshold: Number(e.target.value) })} />
              <span className="small mono">{Math.round((layer.threshold ?? 0.5) * 100)}%</span>
            </Row>
          )}
          {mode !== 'lubang' && (
            <Row label={L('Pudar', 'Fade')}>
              <input type="range" min="0" max="1" step="0.01" value={layer.amount ?? 0.5} onChange={(e) => upd({ amount: Number(e.target.value) })} />
              <span className="small mono">{Math.round((layer.amount ?? 0.5) * 100)}%</span>
            </Row>
          )}
          <Row label={L('Ukuran', 'Scale')} hint={L('100% = tekstur menutupi seluruh desain.', '100% = the texture covers the whole design.')}>
            <input type="range" min="0.5" max="3" step="0.05" value={layer.zoom ?? 1} onChange={(e) => upd({ zoom: Number(e.target.value) })} />
            <span className="small mono">{Math.round((layer.zoom ?? 1) * 100)}%</span>
          </Row>
          <Row label={L('Putar', 'Rotate')}>
            <Seg value={String(((Number(layer.angle) || 0) % 360 + 360) % 360)} onChange={(v) => upd({ angle: Number(v) })} options={[['0', '0°'], ['90', '90°'], ['180', '180°'], ['270', '270°']]} />
          </Row>
          <Row label="">
            <Slider min={0} max={359} step={1} value={((Number(layer.angle) || 0) % 360 + 360) % 360} onCommit={(v) => upd({ angle: v })} format={(v) => `${v}°`} />
          </Row>
          <Row label={L('Cermin / balik', 'Mirror / invert')} hint={L('Cermin: tekstur dibalik kiri-kanan. Balik: hitam dan putih tekstur ditukar (yang aus jadi yang utuh).', 'Mirror: flip the texture left-right. Invert: swap its black and white (worn becomes solid).')}>
            <button className={layer.mirror ? 'btn icon on' : 'btn icon'} type="button" title={L('Cermin kiri-kanan', 'Mirror')} onClick={() => upd({ mirror: !layer.mirror })}><Icon name="flip" /></button>
            <button className={layer.invert ? 'btn on' : 'btn'} type="button" title={L('Tukar hitam/putih tekstur', 'Swap texture black/white')} onClick={() => upd({ invert: !layer.invert })}>{L('Balik', 'Invert')}</button>
            <button className="btn" type="button" onClick={variasi} title={L('Putar, cermin dan geser acak', 'Random rotate, mirror and shift')}><Icon name="refresh" /><span>{L('Acak', 'Random')}</span></button>
          </Row>
          <Row label={L('Geser X / Y', 'Shift X / Y')} hint={L('Geser tekstur dalam mm.', 'Move the texture, in mm.')}>
            <NumField className="short" value={layer.offset_mm?.[0] ?? 0} min={-500} max={500} step={1} onCommit={(v) => upd({ offset_mm: [v, layer.offset_mm?.[1] ?? 0] })} />
            <NumField className="short" value={layer.offset_mm?.[1] ?? 0} min={-500} max={500} step={1} onCommit={(v) => upd({ offset_mm: [layer.offset_mm?.[0] ?? 0, v] })} />
            <span className="small">mm</span>
          </Row>
        </>
      )}
    </>
  )
}

// ------------------------------------------------------------------ viewer
function Viewer({ img, res, mode, ov, vgen, backdrop, fetchTile, fetchOrig, cropping, crop, setCrop, onCropExit, viewer, onView, brush, strokes, hatch, empty }) {
  if (!img) return <div className="viewer empty">{empty}</div>
  if (mode === 'asli' || !res) {
    return (
      <CanvasViewer ref={viewer} w={img.w} h={img.h} gen={`o${img.id}`} overview={{ source: ov.orig }} fetchTile={fetchOrig}
        mode="asli" backdrop={backdrop} cropping={cropping} crop={crop} setCrop={setCrop} onCropExit={onCropExit} onView={onView}
        brush={brush} strokes={strokes} />
    )
  }
  return (
    <CanvasViewer ref={viewer} w={res.w} h={res.h} gen={vgen ?? res.gen} overview={{ source: ov.source, result: ov.result, text: ov.text }} fetchTile={fetchTile}
      mode={mode === 'latar' ? 'asli' : mode} backdrop={backdrop} onView={onView} brush={brush} hatch={hatch} />
  )
}

/** a registration mark symbol, 18 px */
function RegIcon({ shape }) {
  const c = 9
  return (
    <svg width="18" height="18" viewBox="0 0 18 18" fill="none" stroke="currentColor" strokeWidth="1.3" aria-hidden="true">
      <path d={`M${c} 1V17M1 ${c}H17`} />
      {(shape === 'lingkaran' || shape === 'target') && <circle cx={c} cy={c} r="6" />}
      {shape === 'target' && <circle cx={c} cy={c} r="3.3" />}
      {shape === 'kotak' && <rect x="3.4" y="3.4" width="11.2" height="11.2" />}
      {shape === 'berlian' && <path d={`M${c} 2.2L15.8 ${c}L${c} 15.8L2.2 ${c}Z`} />}
    </svg>
  )
}
