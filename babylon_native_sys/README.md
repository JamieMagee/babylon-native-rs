# babylon_native_sys

Low-level `-sys` bindings to [BabylonNative](https://github.com/BabylonJS/BabylonNative).

> **Prefer the safe [`babylon_native`](https://crates.io/crates/babylon_native) crate.** This crate
> exposes raw FFI (a `#[cxx::bridge]` over a hand-written C++ shim, plus hand-declared Node-API
> C-ABI externs) and is intended as its foundation, not for direct use.

## What it does

- `build.rs` clones BabylonNative into `.babylon-native`, checks out the commit encoded in this
  crate's version pre-release (`0.1.0-<commit>`), runs CMake configure/build/install as `Release`,
  then compiles the C++ shim with `cxx_build` and links the à-la-carte BabylonNative static libs.
- `src/shim.{h,cpp}` is a hand-written clean C++ facade (pimpl, opaque handles) over `AppRuntime`,
  `ScriptLoader`, and `Graphics::Device`, bound by a plain `#[cxx::bridge]` in `src/lib.rs`.
- `src/napi.rs` declares the minimal Node-API **C ABI** (`napi_*`) surface, resolved from
  BabylonNative's `napi.lib`.

## Platform

Windows (x64 / arm64) only. See the
[workspace README](https://github.com/microsoft/babylon-native-rs) for the overall design, build
requirements, and configuration (`BABYLON_NATIVE_DIR`).

## License

MIT
