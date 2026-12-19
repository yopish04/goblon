// A few files the app keeps between sessions in the browser's database (IndexedDB): the
// mockup studio's own photo and background picture. Where the database is not
// available (a private window, blocked site data, a sandboxed view) nothing is kept and
// every call answers null / false: the app works the same, it only forgets them.

const DB = 'studiozea'
const STORE = 'files'

let dbp = null

function db() {
  if (!dbp) {
    dbp = new Promise((ok, no) => {
      try {
        const r = indexedDB.open(DB, 1)
        r.onupgradeneeded = () => r.result.createObjectStore(STORE)
        r.onsuccess = () => ok(r.result)
        r.onerror = () => no(r.error)
        r.onblocked = () => no(new Error('blocked'))
      } catch (e) {
        no(e)
      }
    }).catch(() => null)
  }
  return dbp
}

function run(mode, f) {
  return db().then(
    (d) =>
      d &&
      new Promise((ok) => {
        try {
          const t = d.transaction(STORE, mode)
          const r = f(t.objectStore(STORE))
          t.oncomplete = () => ok(mode === 'readonly' ? (r.result ?? null) : true)
          t.onerror = () => ok(null)
          t.onabort = () => ok(null)
        } catch {
          ok(null)
        }
      }),
  )
}

/** the value kept under `key`, or null */
export const idbGet = (key) => run('readonly', (s) => s.get(key)).catch(() => null)

/** keep `value` (a Blob, or an object holding one) under `key`: true when kept */
export const idbSet = (key, value) => run('readwrite', (s) => s.put(value, key)).then((r) => r === true, () => false)

/** forget `key` */
export const idbDel = (key) => run('readwrite', (s) => s.delete(key)).then((r) => r === true, () => false)
