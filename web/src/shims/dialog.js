// @tauri-apps/plugin-dialog in the browser. open: the browser's file picker (the files
// get "paths", see bridge.js). save: no dialog; the file becomes a download with the
// suggested name (dl:<name>), saved when the export is ready.
import { addFile } from '../bridge.js'

export function open(opts = {}) {
  if (opts.directory) return Promise.resolve(null)
  return new Promise((resolve) => {
    const input = document.createElement('input')
    input.type = 'file'
    input.multiple = !!opts.multiple
    const exts = (opts.filters || []).flatMap((f) => f.extensions || [])
    if (exts.length) input.accept = exts.map((x) => `.${x}`).join(',')
    input.style.display = 'none'
    const done = (paths) => {
      input.remove()
      resolve(!paths.length ? null : opts.multiple ? paths : paths[0])
    }
    input.addEventListener('change', () => done([...input.files].map(addFile)))
    input.addEventListener('cancel', () => done([]))
    document.body.appendChild(input)
    input.click()
  })
}

export async function save(opts = {}) {
  const name = String(opts.defaultPath || 'studiozea').split(/[\\/]/).pop()
  return `dl:${name}`
}

