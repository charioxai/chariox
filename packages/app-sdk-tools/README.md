# App build tools

These source builds produce portable backends for `chariox.app.v2`; `app-package::v2::pack`
and `verify` remain the signing and package authority.

## TypeScript / JavaScript Apps (`runtime.engine: "node"`)

TypeScript and JavaScript Apps run inside the OS-contained pinned Node.js LTS worker
(`chariox-app-node-worker`, feature `node-v8`). QuickJS-in-WASM has been retired.

```sh
export TMPDIR="$HOME/.chariox/dev/my-app/tmp"
mkdir -p "$TMPDIR"
pnpm install --frozen-lockfile --filter @chariox/app-sdk-tools
node packages/app-sdk-tools/build-node.mjs packages/app-sdk-js/template/app.ts "$TMPDIR/index.mjs"
```

`build-node.mjs` bundles the App entrypoint to standalone ESM using the pinned `esbuild`
release, keeps `chariox:*` virtual broker specifiers external for `chariox-app-node-worker`'s
ESM loader hook, enforces npm license review via `licenses.py`, and atomically writes the
output so an existing working bundle survives failed builds.

## Rust WASM Components (`runtime.engine: "wasm"`)

Use Rust **1.99.1** with the `wasm32-wasip2` target and Python >=3.11:

```sh
export TMPDIR="$HOME/.chariox/dev/my-app/tmp"
mkdir -p "$TMPDIR"
rustup target add wasm32-wasip2
cargo build --locked -p chariox-app-sdk-tools
export CHARIOX_APP_COMPONENT_CHECK="$PWD/target/debug/chariox-app-component"
python3 packages/app-sdk-tools/build-rust.py packages/app-sdk-rust/template/Cargo.toml "$TMPDIR/app.wasm"
```

`chariox-app-component` prepares WASI 0.2 compatibility and enforces R1 import admission
before signing. `build-rust.py` embeds Rust dependency, stdlib, and WASI SDK 33 notices
into the component's `chariox:licenses` custom section.

Standalone App repositories run their Rust component drills against this crate
(`chariox_app_sdk_tools::catalog_path` and `packages/app-wit/wit`) via
`node packages/app-sdk-tools/run-component-drill.mjs <path/to/drill.rs> [-- <cargo test args...>]`
(for example, `scripts/run-component-drill.mjs` in `chariox-app-excalidraw`,
`chariox-app-documents-wasm`, and `chariox-app-todo`). For Excalidraw's real-broker
export cancellation drill against `chariox-kernel` (`AppFilesBroker` + durable writer),
run `scripts/run-broker-cancellation-drill.mjs` in `chariox-app-excalidraw` with
`CHARIOX_EXCALIDRAW_COMPONENT` and `CHARIOX_OSS_ROOT` set.
