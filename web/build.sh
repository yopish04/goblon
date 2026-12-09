#!/usr/bin/env bash
# Build the light web version into web/dist: the engine as WebAssembly (web/wasm) with
# its JS bindings, twice, then the app's UI with the browser shims
# (app/vite.web.config.js):
#   web/pkg     one core, for every browser
#   web/pkg-mt  every core (rayon on Web Workers, shared memory): used when the page is
#               served cross-origin isolated (COOP + COEP headers)
# Needs: rustup target add wasm32-unknown-unknown; the nightly toolchain below with
# rust-src and the wasm32 target (the multi-core build rebuilds std with atomics);
# wasm-bindgen-cli of the same version as the wasm-bindgen crate in Cargo.lock; Node
# with app/node_modules (npm ci in app/).
set -euo pipefail
cd "$(dirname "$0")/.."
NIGHTLY="${SZ_NIGHTLY:-nightly-2026-12-09}"

cargo build -p studiozea-web --lib --target wasm32-unknown-unknown --release
wasm-bindgen --target web --remove-name-section --out-dir web/pkg target/wasm32-unknown-unknown/release/studiozea_web.wasm

# one shared memory (imported, up to 4 GiB: reserved by the browser, used as needed)
# and the thread-local storage exports wasm-bindgen starts each thread with
MT_LINK='--shared-memory --import-memory --max-memory=4294967296 --export=__wasm_init_tls --export=__tls_size --export=__tls_align --export=__tls_base'
RUSTFLAGS="-C target-feature=+atomics,+bulk-memory,+mutable-globals $(printf -- ' -C link-arg=%s' $MT_LINK)" \
  rustup run "$NIGHTLY" cargo build -p studiozea-web --lib --features threads \
  --target wasm32-unknown-unknown --release -Z build-std=panic_abort,std --target-dir target/wasm-mt
wasm-bindgen --target web --remove-name-section --out-dir web/pkg-mt target/wasm-mt/wasm32-unknown-unknown/release/studiozea_web.wasm
# the worker helper of wasm-bindgen-rayon imports its package by directory
printf '{"name":"studiozea-web-mt","private":true,"type":"module","module":"studiozea_web.js","main":"studiozea_web.js"}\n' > web/pkg-mt/package.json

(cd app && npx vite build --config vite.web.config.js)
