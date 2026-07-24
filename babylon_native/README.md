# babylon_native

Safe, idiomatic Rust bindings for [BabylonNative](https://github.com/BabylonJS/BabylonNative).

This is the high-level crate: RAII handles, Rust closures for dispatch/exception handlers, a
`ScriptLoader` that borrows its runtime, a `Device` over typed [`windows`](https://crates.io/crates/windows)
D3D11 COM interfaces, and typed Node-API marshaling helpers (`Env` / `Args`). It wraps the raw
[`babylon_native_sys`](https://crates.io/crates/babylon_native_sys) crate.

## What it covers

- **`AppRuntime`** — construct, suspend/resume, `dispatch` onto the JS thread, unhandled-exception
  handler, and `initialize_babylon` (polyfills + plugins + device wiring).
- **`ScriptLoader`** — load/eval scripts and `dispatch` ordered after loaded scripts.
- **`Device`** — Babylon renders into a host-owned D3D11 render target; the host can composite its
  own D3D11 passes into the same target each frame.
- **`napi`** — register Rust-backed `globalThis` functions, call JS globals from Rust, and build /
  read JS values through the panic-safe `Env` and `Args` helpers.

## Platform & build

Windows (x64 / arm64) only. The `-sys` crate's `build.rs` clones and builds BabylonNative with
CMake (`Release`), so the first build is expensive; see the
[workspace README](https://github.com/microsoft/babylon-native-rs) for details, examples, and the
overall design.

## License

MIT
