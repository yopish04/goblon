// The keyboard shortcuts sheet: opened with "?" (or F1), from the settings menu and from
// the (?) in the status bar. Esc or a click outside closes it.
import React, { useEffect, useRef } from 'react'
import Icon from './icons.jsx'
import { L } from './i18n.js'

// a row: what it does, then its keys: alternatives, each a list of keys pressed together
// or a mouse action (text)
const groups = () => [
  [L('Berkas', 'Files'), 'folder', [
    [[['Ctrl', 'O']], L('Buka gambar', 'Open image')],
    [[['Ctrl', 'Shift', 'O']], L('Buka proyek', 'Open project')],
    [[['Ctrl', 'S']], L('Simpan proyek', 'Save project')],
    [[['Ctrl', 'E']], L('Export PNG / film', 'Export PNG / films')],
  ]],
  [L('Edit', 'Edit'), 'undo', [
    [[['Ctrl', 'Z']], L('Batalkan', 'Undo')],
    [[['Ctrl', 'Y'], ['Ctrl', 'Shift', 'Z']], L('Ulangi', 'Redo')],
  ]],
  [L('Tampilan', 'View'), 'zoomin', [
    [[L('Roda mouse', 'Mouse wheel')], L('Zoom di titik mouse', 'Zoom at the mouse')],
    [[L('Tarik', 'Drag'), ['Spasi', L('tarik', 'drag')]], L('Geser gambar', 'Pan')],
    [[L('Klik ganda', 'Double-click')], L('100 % ↔ pas layar', '100 % ↔ fit')],
    [[['Ctrl', '0']], L('Pas layar', 'Fit to window')],
    [[['Ctrl', '1']], L('Ukuran asli (100 %)', 'Actual size (100 %)')],
    [[['Ctrl', '+'], ['Ctrl', '−']], L('Perbesar / perkecil', 'Zoom in / out')],
  ]],
  [L('Alat', 'Tools'), 'eraser', [
    [[['E']], L('Penghapus nyala / mati', 'Eraser on / off')],
    [[['['], [']']], L('Kuas lebih kecil / besar', 'Smaller / bigger brush')],
    [[['Esc']], L('Selesai memakai kuas', 'Done with the brush')],
    [[['Enter'], ['Esc']], L('Crop: terapkan / batal', 'Crop: apply / cancel')],
    [[['Enter'], ['Backspace'], ['Esc']], L('Poligon: tutup / mundur / batal', 'Polygon: close / back / cancel')],
  ]],
]

function Keys({ k }) {
  // keys start with a capital, digit or sign; a mouse action in a combo is lower case
  const one = (key) => (/^[a-z]/.test(key) ? <span className="kmouse">{key}</span> : <kbd>{key}</kbd>)
  return k.map((combo, i) => (
    <React.Fragment key={i}>
      {i > 0 && <span className="kor">/</span>}
      {typeof combo === 'string' ? <span className="kmouse">{combo}</span> : combo.map((key, j) => (
        <React.Fragment key={j}>
          {j > 0 && <span className="kplus">+</span>}
          {one(key)}
        </React.Fragment>
      ))}
    </React.Fragment>
  ))
}

export default function Shortcuts({ onClose }) {
  // focus moves into the sheet (no button behind it stays focused)
  const box = useRef(null)
  useEffect(() => {
    document.activeElement?.blur?.()
    box.current?.focus()
  }, [])
  // a modal: the keys do nothing behind it; Esc or ? closes it
  useEffect(() => {
    const k = (e) => {
      e.stopPropagation()
      if (e.key === 'Escape' || e.key === '?' || e.key === 'F1') {
        e.preventDefault()
        onClose()
      }
    }
    window.addEventListener('keydown', k, true)
    return () => window.removeEventListener('keydown', k, true)
  }, [onClose])
  return (
    <div className="modal" onMouseDown={(e) => e.target === e.currentTarget && onClose()}>
      <div className="sheet" ref={box} tabIndex={-1} role="dialog" aria-modal="true" aria-label={L('Pintasan keyboard', 'Keyboard shortcuts')}>
        <div className="sheet-head">
          <span className="sheet-ico"><Icon name="keyboard" size={20} /></span>
          <h2>{L('Pintasan keyboard', 'Keyboard shortcuts')}</h2>
          <span className="grow" />
          <button type="button" className="tb icon" title={L('Tutup (Esc)', 'Close (Esc)')} onClick={onClose}><Icon name="x" /></button>
        </div>
        <div className="keygrid">
          {groups().map(([g, ic, rows]) => (
            <section key={g}>
              <h3><Icon name={ic} size={14} />{g}</h3>
              <dl>
                {rows.map(([k, d]) => (
                  <React.Fragment key={d}>
                    <dt>{d}</dt>
                    <dd><Keys k={k} /></dd>
                  </React.Fragment>
                ))}
              </dl>
            </section>
          ))}
        </div>
        <p className="sheet-foot">{L('Tekan ? kapan saja untuk membuka daftar ini.', 'Press ? any time to open this list.')}</p>
      </div>
    </div>
  )
}
