// @tauri-apps/api/event in the browser: the worker's events (render progress)
import { on } from '../bridge.js'

export function listen(name, cb) {
  return Promise.resolve(on(name, cb))
}
