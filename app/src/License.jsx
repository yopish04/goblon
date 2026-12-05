// Licence: the state comes from the app (license.rs checks the signed tokens); this asks
// the licence server (Supabase edge function) for new tokens: the trial at the first
// start, the licence check once a day, activating a key, freeing this PC. Without
// internet nothing changes: a token stays good until its check_by date.
// The owner licence also opens "Kelola lisensi": make keys for buyers, turn them off,
// free their PCs.
import React, { useCallback, useEffect, useRef, useState } from 'react'
import { invoke } from '@tauri-apps/api/core'
import Icon from './icons.jsx'
import { L } from './i18n.js'

const DAY = 86400
const fmtDate = (unix) => (unix == null ? '' : new Date(unix * 1000).toLocaleDateString(L('id-ID', 'en-GB'), { day: 'numeric', month: 'long', year: 'numeric' }))
const isoDate = (d) => d.toISOString().slice(0, 10)

/** plain-language text for a server answer */
export function serverError(code, extra = {}) {
  switch (code) {
    case 'not_found': return L('Kunci lisensi tidak dikenal. Periksa lagi penulisannya.', 'Unknown licence key. Check how it is written.')
    case 'revoked': return L('Lisensi ini sudah dinonaktifkan.', 'This licence has been turned off.')
    case 'expired': return L('Lisensi ini sudah berakhir.', 'This licence has ended.')
    case 'device_limit': return L(`Lisensi ini sudah dipakai di ${extra.max_devices} PC (batasnya). Lepas dulu di PC lama, atau hubungi penjual.`, `This licence is already used on ${extra.max_devices} PC(s), its limit. Free it on the old PC first, or contact the seller.`)
    case 'not_activated': return L('Lisensi ini tidak lagi terpasang di PC ini.', 'This licence is no longer on this PC.')
    case 'forbidden': return L('Hanya lisensi pemilik yang bisa mengelola lisensi.', 'Only the owner licence can manage licences.')
    case 'bad_request': return L('Isian belum lengkap atau tidak sah.', 'Missing or invalid fields.')
    case 'offline': return L('Tidak ada koneksi ke server lisensi. Coba lagi saat online.', 'No connection to the licence server. Try again when online.')
    default: return L('Server lisensi sedang bermasalah. Coba lagi sebentar lagi.', 'The licence server has a problem. Try again in a moment.')
  }
}

/** the export error from the app is about the licence */
export const isLicenseError = (msg) => /lisensi|licence|masa coba/i.test(String(msg))

export function useLicense() {
  const [info, setInfo] = useState(null)
  const [open, setOpen] = useState(false)
  const [note, setNote] = useState('') // the last thing the server said (revoked, ...)
  const infoRef = useRef(null)
  infoRef.current = info

  const refresh = useCallback(async () => {
    try {
      const i = await invoke('license_info')
      setInfo(i)
      return i
    } catch {
      return null
    }
  }, [])

  /** ask the server; { ok, ...answer } or { error } */
  const call = useCallback(async (action, extra = {}, i = infoRef.current) => {
    if (!i) return { error: 'offline' }
    try {
      const r = await fetch(i.server, {
        method: 'POST',
        headers: { 'content-type': 'application/json' },
        body: JSON.stringify({ action, device_id: i.device_id, device_name: i.device_name, app_version: i.app_version, ...extra }),
      })
      const d = await r.json().catch(() => ({ error: 'server' }))
      return r.ok ? { ok: true, ...d } : { error: d.error || 'server', ...d }
    } catch {
      return { error: 'offline' }
    }
  }, [])

  const take = useCallback(async (token) => {
    await invoke('license_store', { token })
    return refresh()
  }, [refresh])

  /** the daily check (and the trial at the first start) */
  const check = useCallback(async (i) => {
    if (!i?.status?.needs_check) return
    const st = i.status
    const r = st.key ? await call('check', { key: st.key }, i) : await call('trial', {}, i)
    if (r.token) await take(r.token).catch(() => {})
    else if (st.key && ['revoked', 'not_activated', 'not_found', 'expired'].includes(r.error)) {
      await invoke('license_clear').catch(() => {})
      setNote(serverError(r.error))
      // back to the trial state of this PC
      const j = await refresh()
      if (j?.status?.needs_check && !j.status.key) {
        const t = await call('trial', {}, j)
        if (t.token) await take(t.token).catch(() => {})
      }
    }
  }, [call, take, refresh])

  useEffect(() => {
    let stop = false
    refresh().then((i) => !stop && check(i))
    // a long session: check again every 6 hours
    const t = setInterval(() => refresh().then(check), 6 * 3600 * 1000)
    return () => { stop = true; clearInterval(t) }
  }, [refresh, check])

  const activate = async (key) => {
    const r = await call('activate', { key: key.trim().toUpperCase() })
    if (!r.token) return serverError(r.error, r)
    try {
      await take(r.token)
    } catch (e) {
      return String(e)
    }
    setNote('')
    return null
  }

  const deactivate = async () => {
    const key = info?.status?.key
    if (!key) return null
    const r = await call('deactivate', { key })
    if (!r.ok) return serverError(r.error, r)
    await invoke('license_clear').catch(() => {})
    await check(await refresh())
    return null
  }

  return { info, open, setOpen, note, refresh, call, activate, deactivate, check }
}

/** the licence button in the top bar */
export function LicenseButton({ lic }) {
  const st = lic.info?.status
  if (!st) return null
  const blocked = !st.can_export
  const trial = st.state === 'trial'
  const title = st.state === 'licensed'
    ? L(`Lisensi: ${st.name || ''}`, `Licence: ${st.name || ''}`)
    : trial ? L(`Masa coba: sisa ${st.days_left} hari. Klik untuk memasukkan kunci lisensi.`, `Trial: ${st.days_left} day(s) left. Click to enter a licence key.`)
      : L('Export terkunci: klik untuk memasukkan kunci lisensi', 'Export locked: click to enter a licence key')
  return (
    <button type="button" className={blocked ? 'tb lic blocked' : trial ? 'tb lic trial' : 'tb icon lic'} title={title} onClick={() => lic.setOpen(true)}>
      <Icon name="key" />
      {trial && <span>{L(`Coba ${st.days_left} hari`, `Trial ${st.days_left}d`)}</span>}
      {blocked && <span>{L('Aktifkan lisensi', 'Activate licence')}</span>}
    </button>
  )
}

function planText(plan, exp, maxDevices) {
  const pcs = maxDevices === undefined ? '' : maxDevices == null ? L(' · PC tak terbatas', ' · unlimited PCs') : L(` · ${maxDevices} PC`, ` · ${maxDevices} PC`)
  if (plan === 'owner') return L('Pemilik', 'Owner') + pcs
  if (plan === 'annual') return L(`Tahunan, s.d. ${fmtDate(exp)}`, `Yearly, until ${fmtDate(exp)}`) + pcs
  return L('Seumur hidup', 'Lifetime') + pcs
}

function Copy({ text, label }) {
  const [done, setDone] = useState(false)
  const copy = async () => {
    try {
      await navigator.clipboard.writeText(text)
      setDone(true)
      setTimeout(() => setDone(false), 1500)
    } catch {
      window.prompt(L('Salin kunci ini:', 'Copy this key:'), text)
    }
  }
  return (
    <button type="button" className="link" onClick={copy}>{done ? L('Tersalin', 'Copied') : label || L('Salin', 'Copy')}</button>
  )
}

/** the licence window */
export function LicenseDialog({ lic }) {
  const { info } = lic
  const [key, setKey] = useState('')
  const [busy, setBusy] = useState(false)
  const [err, setErr] = useState('')
  const [confirmFree, setConfirmFree] = useState(false)
  const [admin, setAdmin] = useState(false)
  useEffect(() => {
    if (!lic.open) return undefined
    setErr('')
    setConfirmFree(false)
    // opening the window: check now (e.g. after going online again)
    lic.refresh().then(lic.check)
    const esc = (e) => e.key === 'Escape' && lic.setOpen(false)
    window.addEventListener('keydown', esc)
    return () => window.removeEventListener('keydown', esc)
  }, [lic.open])
  if (!lic.open || !info) return null
  const st = info.status
  const run = async (f) => {
    setBusy(true)
    setErr('')
    const e = await f()
    setBusy(false)
    if (e) setErr(e)
    return e
  }
  const head = {
    licensed: [L('Lisensi aktif', 'Licence active'), 'ok'],
    trial: [L(`Masa coba: sisa ${st.days_left} hari`, `Trial: ${st.days_left} day(s) left`), 'trial'],
    trial_over: [L('Masa coba sudah habis: export terkunci', 'Trial over: export locked'), 'bad'],
    expired: [L('Lisensi sudah berakhir: export terkunci', 'Licence ended: export locked'), 'bad'],
    offline_too_long: [L('Perlu dicek online: export terkunci', 'Needs an online check: export locked'), 'bad'],
  }[st.state] || ['', '']
  const owner = st.state === 'licensed' && st.plan === 'owner'
  return (
    <div className="licwrap" onMouseDown={(e) => e.target === e.currentTarget && lic.setOpen(false)}>
      <div className={admin ? 'licdlg wide' : 'licdlg'} role="dialog" aria-label={L('Lisensi', 'Licence')}>
        <div className="lichead">
          <Icon name="key" size={18} />
          <b>{admin ? L('Kelola lisensi', 'Manage licences') : L('Lisensi StudioZea', 'StudioZea licence')}</b>
          <span className="grow" />
          {admin && <button type="button" className="btn" onClick={() => setAdmin(false)}>{L('Kembali', 'Back')}</button>}
          <button type="button" className="tb icon" title={L('Tutup', 'Close')} onClick={() => lic.setOpen(false)}><Icon name="x" /></button>
        </div>
        {admin ? <AdminPanel lic={lic} /> : (
          <div className="licbody">
            <p className={`licstate ${head[1]}`}>{head[0]}</p>
            {lic.note && st.state !== 'licensed' && <p className="licnote">{lic.note}</p>}
            {st.key ? (
              <div className="licinfo">
                <div><span>{L('Nama', 'Name')}</span><b>{st.name}</b></div>
                <div><span>{L('Jenis', 'Type')}</span><b>{planText(st.plan, st.exp)}</b></div>
                <div><span>{L('Kunci', 'Key')}</span><b className="mono">{st.key}</b></div>
                {st.check_by && st.plan !== 'owner' && <div><span>{L('Cek online berikut', 'Next online check')}</span><b>{L(`paling lambat ${fmtDate(st.check_by)}`, `by ${fmtDate(st.check_by)}`)}</b></div>}
              </div>
            ) : (
              <>
                <p className="small">{st.state === 'trial'
                  ? L('Semua fitur bisa dipakai selama masa coba. Sesudah itu export (PNG, film, gang sheet, export banyak) terkunci sampai lisensi diaktifkan.', 'Everything works during the trial. After it, exports (PNG, films, gang sheet, batch) are locked until a licence is activated.')
                  : L('Desain tetap bisa dibuka dan diatur; export butuh lisensi.', 'Designs can still be opened and edited; exports need a licence.')}</p>
                <div className="lickey">
                  <input value={key} placeholder="SZ-XXXX-XXXX-XXXX-XXXX" maxLength={32} spellCheck={false} autoFocus
                    onChange={(e) => setKey(e.target.value)}
                    onKeyDown={(e) => e.key === 'Enter' && key.trim() && !busy && run(() => lic.activate(key))} />
                  <button className="btn primary" type="button" disabled={!key.trim() || busy} onClick={() => run(() => lic.activate(key))}>
                    {busy ? L('Menghubungi…', 'Connecting…') : L('Aktifkan', 'Activate')}
                  </button>
                </div>
              </>
            )}
            {err && <p className="err small">{err}</p>}
            {st.key && (
              <div className="btnrow">
                {owner && <button className="btn primary" type="button" onClick={() => setAdmin(true)}><Icon name="files" /><span>{L('Kelola lisensi pembeli', 'Manage buyer licences')}</span></button>}
                {st.state !== 'licensed' && <button className="btn" type="button" disabled={busy} onClick={() => run(async () => { await lic.check({ ...info, status: { ...st, needs_check: true } }); return null })}>{L('Cek lagi', 'Check again')}</button>}
                {confirmFree ? (
                  <>
                    <span className="small">{L('Lepas lisensi dari PC ini?', 'Free the licence on this PC?')}</span>
                    <button className="btn" type="button" disabled={busy} onClick={() => run(lic.deactivate).then(() => setConfirmFree(false))}>{L('Ya, lepas', 'Yes, free it')}</button>
                    <button className="btn" type="button" onClick={() => setConfirmFree(false)}>{L('Batal', 'Cancel')}</button>
                  </>
                ) : (
                  <button className="btn" type="button" title={L('Untuk pindah PC: tempat PC ini dikosongkan, kunci bisa dipakai di PC lain', 'To move PCs: this PC\'s place is freed and the key can be used on another PC')} onClick={() => setConfirmFree(true)}>{L('Lepas dari PC ini', 'Free this PC')}</button>
                )}
              </div>
            )}
            <p className="small muted">{L('Kode PC', 'PC code')}: <span className="mono">{info.device_id.slice(0, 8).toUpperCase()}</span>{info.device_name ? ` · ${info.device_name}` : ''} · v{info.app_version}</p>
          </div>
        )}
      </div>
    </div>
  )
}

/** the owner's page: buyers' licences */
function AdminPanel({ lic }) {
  const key = lic.info.status.key
  const [list, setList] = useState(null)
  const [trials, setTrials] = useState(0)
  const [err, setErr] = useState('')
  const [busy, setBusy] = useState(false)
  const [q, setQ] = useState('')
  const [made, setMade] = useState(null)
  const [openId, setOpenId] = useState(null)
  const yearOn = () => { const d = new Date(); d.setFullYear(d.getFullYear() + 1); return isoDate(d) }
  const [f, setF] = useState({ name: '', contact: '', plan: 'lifetime', pcs: 1, unlimited: false, until: yearOn(), note: '' })

  const ask = async (action, extra) => {
    setBusy(true)
    setErr('')
    const r = await lic.call(action, { key, ...extra })
    setBusy(false)
    if (r.error) setErr(serverError(r.error, r))
    return r
  }
  const load = async () => {
    const r = await ask('admin_list')
    if (r.ok) {
      setList(r.licenses)
      setTrials(r.trials)
    }
  }
  useEffect(() => { load() }, [])

  const create = async () => {
    const r = await ask('admin_create', {
      name: f.name, contact: f.contact, note: f.note, plan: f.plan,
      max_devices: f.unlimited ? null : f.pcs,
      expires_at: f.plan === 'annual' ? `${f.until}T23:59:59+07:00` : null,
    })
    if (r.ok) {
      setMade(r.license)
      setF((o) => ({ ...o, name: '', contact: '', note: '' }))
      load()
    }
  }
  const update = async (id, patch) => {
    const r = await ask('admin_update', { id, ...patch })
    if (r.ok) load()
  }
  const free = async (activation_id) => {
    const r = await ask('admin_free', { activation_id })
    if (r.ok) load()
  }
  const t = Date.now() / 1000
  const shown = (list || []).filter((l) => !q.trim() || `${l.name} ${l.contact || ''} ${l.key} ${l.note || ''}`.toLowerCase().includes(q.trim().toLowerCase()))
  const extendYear = (l) => {
    const base = Math.max(t, l.expires_at ? Date.parse(l.expires_at) / 1000 : t)
    const d = new Date(base * 1000)
    d.setFullYear(d.getFullYear() + 1)
    return d.toISOString()
  }
  return (
    <div className="licbody admin">
      <div className="licnew">
        <p className="menuhead">{L('Buat lisensi baru', 'New licence')}</p>
        <div className="licform">
          <label><span>{L('Nama pembeli', 'Buyer name')}</span><input value={f.name} maxLength={120} placeholder={L('mis. Sablon Jaya', 'e.g. Jaya Prints')} onChange={(e) => setF({ ...f, name: e.target.value })} /></label>
          <label><span>{L('Kontak (WA / email)', 'Contact (phone / email)')}</span><input value={f.contact} maxLength={200} onChange={(e) => setF({ ...f, contact: e.target.value })} /></label>
          <label><span>{L('Jenis', 'Type')}</span>
            <select value={f.plan} onChange={(e) => setF({ ...f, plan: e.target.value })}>
              <option value="lifetime">{L('Seumur hidup', 'Lifetime')}</option>
              <option value="annual">{L('Tahunan', 'Yearly')}</option>
            </select>
          </label>
          {f.plan === 'annual' && <label><span>{L('Berlaku sampai', 'Valid until')}</span><input type="date" value={f.until} min={isoDate(new Date())} onChange={(e) => setF({ ...f, until: e.target.value })} /></label>}
          <label><span>{L('Jumlah PC', 'PCs')}</span>
            <span className="licpcs">
              <input type="number" min={1} max={1000} step={1} value={f.pcs} disabled={f.unlimited} onChange={(e) => setF({ ...f, pcs: Math.max(1, Math.min(1000, Math.round(Number(e.target.value) || 1))) })} />
              <label className="inl"><input type="checkbox" checked={f.unlimited} onChange={(e) => setF({ ...f, unlimited: e.target.checked })} />{L('tak terbatas', 'unlimited')}</label>
            </span>
          </label>
          <label className="full"><span>{L('Catatan (hanya untuk Anda)', 'Note (only for you)')}</span><input value={f.note} maxLength={500} placeholder={L('mis. bayar via transfer 5 Des', 'e.g. paid by transfer on 5 Dec')} onChange={(e) => setF({ ...f, note: e.target.value })} /></label>
        </div>
        <div className="btnrow">
          <button className="btn primary" type="button" disabled={busy || !f.name.trim() || (f.plan === 'annual' && !f.until)} onClick={create}><Icon name="plus" /><span>{L('Buat lisensi', 'Create licence')}</span></button>
        </div>
        {made && (
          <p className="licmade">
            {L(`Lisensi untuk ${made.name}:`, `Licence for ${made.name}:`)} <b className="mono">{made.key}</b> <Copy text={made.key} />
            <br /><span className="small muted">{L('Kirim kunci ini ke pembeli. Mereka memasukkannya di tombol kunci (Lisensi) di StudioZea.', 'Send this key to the buyer. They enter it with the key (Licence) button in StudioZea.')}</span>
          </p>
        )}
      </div>
      {err && <p className="err small">{err}</p>}
      <div className="liclisthead">
        <p className="menuhead">{L(`Daftar lisensi (${list ? list.length : '…'}) · PC masa coba: ${trials}`, `Licences (${list ? list.length : '…'}) · trial PCs: ${trials}`)}</p>
        <span className="grow" />
        <input className="licsearch" value={q} placeholder={L('Cari nama / kunci…', 'Search name / key…')} onChange={(e) => setQ(e.target.value)} />
        <button type="button" className="tb icon" title={L('Muat ulang', 'Reload')} disabled={busy} onClick={load}><Icon name="refresh" /></button>
      </div>
      <div className="liclist">
        {list == null ? <p className="small muted">{busy ? L('Memuat…', 'Loading…') : ''}</p> : shown.length === 0 ? <p className="small muted">{L('Belum ada lisensi.', 'No licences yet.')}</p> : shown.map((l) => {
          const exp = l.expires_at ? Date.parse(l.expires_at) / 1000 : null
          const ended = exp != null && exp < t
          const state = l.revoked ? ['off', L('Nonaktif', 'Off')] : ended ? ['off', L('Berakhir', 'Ended')] : ['on', L('Aktif', 'Active')]
          const acts = l.activations || []
          const isOpen = openId === l.id
          return (
            <div className={isOpen ? 'licrow open' : 'licrow'} key={l.id}>
              <div className="licrowtop" onClick={() => setOpenId(isOpen ? null : l.id)}>
                <span className={`licdot ${state[0]}`} title={state[1]} />
                <span className="licname"><b>{l.name}</b>{l.contact && <span className="muted"> · {l.contact}</span>}</span>
                <span className="mono small">{l.key}</span>
                <span className="small muted">{planText(l.plan, exp)}</span>
                <span className="small">{acts.length}/{l.max_devices == null ? '∞' : l.max_devices} PC</span>
                <Icon name="chevron" size={12} />
              </div>
              {isOpen && (
                <div className="licrowmore">
                  <p className="small">
                    {state[1]} · {L('dibuat', 'created')} {fmtDate(Date.parse(l.created_at) / 1000)} · <Copy text={l.key} label={L('Salin kunci', 'Copy key')} />
                    {l.note && <><br /><span className="muted">{l.note}</span></>}
                  </p>
                  {acts.length ? acts.map((a) => (
                    <div className="licpc" key={a.id}>
                      <span><b>{a.device_name || L('PC tanpa nama', 'Unnamed PC')}</b> <span className="mono small muted">{a.device_id.slice(0, 8).toUpperCase()}</span></span>
                      <span className="small muted">{L('terakhir', 'last seen')} {fmtDate(Date.parse(a.last_seen) / 1000)}{a.app_version ? ` · v${a.app_version}` : ''}</span>
                      {a.device_id !== lic.info.device_id && <button type="button" className="btn" disabled={busy} title={L('Kosongkan tempat PC ini (mis. pembeli ganti PC)', 'Free this PC\'s place (e.g. the buyer changed PCs)')} onClick={() => free(a.id)}>{L('Lepas', 'Free')}</button>}
                    </div>
                  )) : <p className="small muted">{L('Belum dipakai di PC mana pun.', 'Not used on any PC yet.')}</p>}
                  {l.plan !== 'owner' && (
                    <div className="btnrow">
                      {l.revoked
                        ? <button type="button" className="btn" disabled={busy} onClick={() => update(l.id, { revoked: false })}>{L('Aktifkan lagi', 'Turn on again')}</button>
                        : <button type="button" className="btn" disabled={busy} title={L('Lisensi berhenti di semua PC-nya pada cek online berikutnya (paling lambat 30 hari)', 'The licence stops on all its PCs at their next online check (within 30 days)')} onClick={() => update(l.id, { revoked: true })}>{L('Nonaktifkan', 'Turn off')}</button>}
                      {l.plan === 'annual' && <button type="button" className="btn" disabled={busy} onClick={() => update(l.id, { expires_at: extendYear(l) })}>{L('Perpanjang 1 tahun', 'Extend 1 year')}</button>}
                      <button type="button" className="btn" disabled={busy} onClick={() => update(l.id, { max_devices: (l.max_devices || acts.length || 1) + 1 })} hidden={l.max_devices == null}>{L('+1 PC', '+1 PC')}</button>
                    </div>
                  )}
                </div>
              )}
            </div>
          )
        })}
      </div>
    </div>
  )
}
