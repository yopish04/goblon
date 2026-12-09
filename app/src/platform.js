// Which build this is: the desktop app (Tauri) or the light web version
// (app/vite.web.config.js: the same UI, the engine as WebAssembly in the browser). The
// web version has no AI upscale, automatic text detection, batch export, gang sheet,
// project files or own textures.
export const WEB = import.meta.env.MODE === 'web'
