// The Web Worker side of wasm-bindgen-rayon for the multi-core engine (web/pkg-mt): its
// src/workerHelpers.js (Copyright 2022 Google Inc., Apache License 2.0), used in its place
// by app/vite.web.config.js, with two changes:
// - each core's worker starts from this module's own URL: Vite rewrote the original's
//   self-reference to the file that imports it (the engine worker)
// - a trap on a core (out of memory, a bug) is reported on the engine's BroadcastChannel:
//   the engine would wait for that core for ever, so the page starts a new one

function waitForMsgType(target, type) {
  return new Promise((resolve) => {
    target.addEventListener('message', function onMsg({ data }) {
      if (data?.type !== type) return
      target.removeEventListener('message', onMsg)
      resolve(data)
    })
  })
}

// a core: instantiate the engine on the shared memory, then run rayon's work loop
waitForMsgType(self, 'wasm_bindgen_worker_init').then(async ({ init, receiver, channel }) => {
  let pkg
  try {
    pkg = await import('../pkg-mt/studiozea_web.js')
    await pkg.default(init)
  } catch (e) {
    postMessage({ type: 'wasm_bindgen_worker_ready', error: String(e && e.message ? e.message : e) })
    return
  }
  postMessage({ type: 'wasm_bindgen_worker_ready' })
  try {
    pkg.wbg_rayon_start_worker(receiver)
  } catch (e) {
    if (channel) new BroadcastChannel(channel).postMessage(String(e && e.message ? e.message : e))
    throw e
  }
})

// kept so Firefox does not collect the workers
// (https://bugzilla.mozilla.org/show_bug.cgi?id=1702191)
let _workers

/** called by the engine (`initThreadPool`) in the engine worker: one worker per core.
 * A core that cannot start fails it (the engine then runs on one core, web/src/worker.js)
 * instead of leaving it waiting for that core. */
export async function startWorkers(module, memory, builder) {
  if (builder.numThreads() === 0) throw new Error('num_threads must be > 0.')
  const workerInit = {
    type: 'wasm_bindgen_worker_init',
    init: { module_or_path: module, memory },
    receiver: builder.receiver(),
    // set by web/src/worker.js
    channel: self.szEngineChannel,
  }
  const started = []
  try {
    _workers = await Promise.all(
      Array.from({ length: builder.numThreads() }, () => {
        const worker = new Worker(import.meta.url, { type: 'module' })
        started.push(worker)
        return new Promise((resolve, reject) => {
          worker.addEventListener('error', (e) => reject(new Error(e.message || 'a core did not start')))
          waitForMsgType(worker, 'wasm_bindgen_worker_ready').then((d) => (d.error ? reject(new Error(d.error)) : resolve(worker)))
          worker.postMessage(workerInit)
        })
      }),
    )
  } catch (e) {
    for (const w of started) w.terminate()
    throw e
  }
  builder.build()
}
