// Recently opened images and projects: kept in the app config, shown on the start page
// and in the empty editor, so the last designs open again in one click.
import React from 'react'
import Icon from './icons.jsx'
import { L } from './i18n.js'

export const MAX_RECENT = 8

/** the remembered list, cleaned (a damaged config gives an empty list) */
export function okRecent(list) {
  if (!Array.isArray(list)) return []
  return list
    .filter((r) => r && typeof r.path === 'string' && r.path && typeof r.name === 'string' && (r.kind === 'img' || r.kind === 'proj'))
    .map((r) => ({ path: r.path, name: r.name, kind: r.kind, image: typeof r.image === 'string' ? r.image : null, mode: r.mode === 'sablon' ? 'sablon' : 'dtf', t: Number(r.t) || 0 }))
    .slice(0, MAX_RECENT)
}

/** "5 minutes ago" style */
export function ago(t) {
  const m = Math.round((Date.now() - t) / 60000)
  if (!t || m < 1) return L('baru saja', 'just now')
  if (m < 60) return L(`${m} menit lalu`, `${m} min ago`)
  const h = Math.round(m / 60)
  if (h < 24) return L(`${h} jam lalu`, `${h} h ago`)
  const d = Math.round(h / 24)
  if (d === 1) return L('kemarin', 'yesterday')
  if (d < 30) return L(`${d} hari lalu`, `${d} days ago`)
  return new Date(t).toLocaleDateString(L('id-ID', 'en-GB'), { day: 'numeric', month: 'short', year: 'numeric' })
}

/** cards of recent files; `thumbs` maps an image path to a data URL (null = none) */
export function RecentList({ items, thumbs, onOpen, onRemove, title }) {
  if (!items.length) return null
  return (
    <section className="recent">
      <h2 className="recent-head">{title || L('Terakhir dibuka', 'Recent')}</h2>
      <div className="recentgrid">
        {items.map((it) => {
          const th = it.image ? thumbs[it.image] : null
          return (
            <div className="rcard" key={it.path}>
              <button type="button" className="rmain" title={`${it.kind === 'proj' ? L('Proyek', 'Project') : L('Gambar', 'Image')}: ${it.path}`} onClick={() => onOpen(it)}>
                <span className="rthumb">
                  {th ? <img src={th} alt="" /> : <Icon name={it.kind === 'proj' ? 'folder' : 'image'} size={22} />}
                  {it.kind === 'proj' && th && <span className="rkind"><Icon name="folder" size={11} /></span>}
                </span>
                <span className="rtext">
                  <span className="rname">{it.name.replace(/\.[^.]+$/, '') || it.name}</span>
                  <span className="rmeta">
                    <span className={`rmode ${it.mode}`}>{it.mode === 'sablon' ? L('Sablon', 'Screen') : 'DTF'}</span>
                    {ago(it.t)}
                  </span>
                </span>
              </button>
              <button type="button" className="rdel" title={L('Hapus dari daftar (file tidak dihapus)', 'Remove from the list (the file stays)')} onClick={() => onRemove(it)}>
                <Icon name="x" size={13} />
              </button>
            </div>
          )
        })}
      </div>
    </section>
  )
}
