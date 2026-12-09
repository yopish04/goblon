// @tauri-apps/api/webview in the browser: files dropped on the page, as the desktop
// app's drag-drop events (enter / over / drop / leave, with "paths")
import { addFile } from '../bridge.js'

const hasFiles = (e) => [...(e.dataTransfer?.types || [])].includes('Files')
const position = (e) => ({ x: e.clientX * devicePixelRatio, y: e.clientY * devicePixelRatio })

export function getCurrentWebview() {
  return {
    onDragDropEvent(cb) {
      let depth = 0
      const send = (payload) => cb({ event: 'tauri://drag-drop', payload })
      const enter = (e) => {
        if (!hasFiles(e)) return
        e.preventDefault()
        if (depth++ === 0) send({ type: 'enter', paths: [], position: position(e) })
      }
      const over = (e) => {
        if (!hasFiles(e)) return
        e.preventDefault()
        e.dataTransfer.dropEffect = 'copy'
        send({ type: 'over', position: position(e) })
      }
      const leave = (e) => {
        if (hasFiles(e) && --depth <= 0) {
          depth = 0
          send({ type: 'leave' })
        }
      }
      const drop = (e) => {
        if (!hasFiles(e)) return
        e.preventDefault()
        depth = 0
        send({ type: 'drop', paths: [...e.dataTransfer.files].map(addFile), position: position(e) })
      }
      const evs = [['dragenter', enter], ['dragover', over], ['dragleave', leave], ['drop', drop]]
      evs.forEach(([n, f]) => window.addEventListener(n, f))
      return Promise.resolve(() => evs.forEach(([n, f]) => window.removeEventListener(n, f)))
    },
  }
}
