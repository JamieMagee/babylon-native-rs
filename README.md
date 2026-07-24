# babylon-native-rs

Rust bindings for [BabylonNative](https://github.com/BabylonJS/BabylonNative): a safe Rust API
over its à-la-carte C++ API (runtime, scripting, D3D11 device, and the JS bridge).

## Goal

Provide a safe, idiomatic Rust API over the à-la-carte BabylonNative surface, exposing the
capabilities a native embedding needs:

- **Shared-device rendering** — Babylon renders into an externally-owned D3D11 swap-chain
  back-buffer (the host supplies the `HWND` + `ID3D11RenderTargetView`).
- **In-frame compositing** — after Babylon finishes its frame, the host can draw additional
  D3D11 passes into the *same* target.
- **A native/JS bridge** — N-API global functions marshal native state (atomics, RGBA buffers)
  to/from the Babylon JS scene each frame.

## Current state

- Workspace with a raw `-sys` crate (`babylon_native_sys`) and a safe wrapper crate
  (`babylon_native`) layered on top.
- `build.rs` clones BabylonNative into `.babylon-native`, checks out the commit encoded in the
  crate version pre-release (`0.1.0-<commit>`), runs `cmake` configure/build/install as
  **`Release`** (BabylonNative's `Debug` links the debug CRT `/MDd`+`/RTC1`, which is
  incompatible with Rust's release CRT — see Design decisions), then compiles the C++ shim with
  `cxx_build` and links the à-la-carte BabylonNative static libs.
- `src/shim.{h,cpp}` is a hand-written clean C++ facade (pimpl, opaque handles) bound by a plain
  `#[cxx::bridge]` in `src/lib.rs`. Bound so far: **`AppRuntime`** (construct + Suspend/Resume,
  plus `Dispatch` and a custom unhandled-exception handler via Rust `extern "C"` trampolines),
  **`ScriptLoader`** (construct from a runtime + LoadScript/Eval), and **`Graphics::Device`**
  (construct from a D3D11 config + UpdateBackBuffer/UpdateSize + Start/Finish frame). The JS
  boundary is crossed at the Node-API C ABI: `napi_env` / `napi_value` reach Rust as addresses.
- `tests/smoke.rs` has runtime integration tests that spin up the real Chakra JS
  engine (AppRuntime lifecycle + ScriptLoader eval) — both pass, and run as part of the normal
  `cargo test`. The Device bindings have a compile/link check only at this layer (a real Device
  needs a live D3D11 device + back buffer — exercised in the safe crate).
- `babylon_native/` is the safe wrapper crate over `-sys`: RAII handles, `dispatch`/exception
  handlers taking Rust **closures** (boxed and threaded through the shim as context addresses,
  reclaimed in panic-guarded `extern "C"` trampolines) instead of raw fn-pointer addresses, a
  `ScriptLoader<'rt>` that borrows its runtime, and a `Device` taking typed `windows`-crate D3D11
  COM interfaces (kept alive for the device's lifetime), and an
  `AppRuntime::initialize_babylon` that wires the required polyfills + plugins and adds the
  device to JavaScript on the JS thread. Its
  `tests/smoke.rs` has 5 runtime tests (lifecycle, eval, dispatch, exception handler,
  dispatch-with-handler) — all pass; `tests/device.rs` adds 2 D3D11 (WARP)
  compositing tests proving host draws share Babylon's render target; `tests/polyfills.rs` proves
  `initialize_babylon` registers the required globals and delivers `console.*` to Rust — all pass.
  Both run under
  the normal `cargo test` (WARP + the in-box Chakra engine need no GPU or display). The
  `examples/trivial_scene.rs` example renders a full Babylon.js scene (box) end-to-end with
  `babylon.max.js` pulled from npm.

### Known gaps & resolved binding challenges

1. **~~Wrong API surface.~~ (resolved)** The scaffold's `Babylon/Embedding` binding was dropped
   in favor of the lower-level à-la-carte API. `AppRuntime`, `ScriptLoader`,
   `Graphics::Device`, and the required polyfills/plugins (via `initialize_babylon`) are now
   wrapped via the cxx shim.
2. **JS bridge.** The bulk of a native embedding is the N-API layer. In C++ it is typically
   written entirely against the `node-addon-api` C++ *template* header (`Napi::Object`,
   `Napi::Function`, `Napi::Float32Array`, …) — **zero** raw `napi_*` calls. Neither bindgen nor
   autocxx can bind that inline/templated header. We cross the JS boundary one layer lower, at the
   Node-API stable **C ABI** (`napi_*`), which BabylonNative *does* export (see below).
3. **~~C++ ABI is not FFI-safe.~~ (approach proven)** `autocxx` was confirmed unable to bind the
   real classes directly (D3D11 abstract COM by value, `std::string`/`std::function`/
   `Dispatchable`/`Napi::Env` params, plus a bindgen codegen bug on `Dispatchable`). The
   **shim-first** design (hand-written `src/shim.{h,cpp}` with opaque pimpl handles + plain
   signatures, bound by a plain `#[cxx::bridge]`) is in place and validated for the three classes
   above. D3D11 handles, Rust callback/context pointers, and the C-ABI `napi_env`/`napi_value`
   all cross as `uintptr_t` addresses (cxx cannot express `*mut c_void` or fn-pointer types) and
   are `reinterpret_cast` back inside the shim. (The safe `babylon_native` crate hides this: its
   `Device` takes typed `windows`-crate D3D11 COM interfaces and converts them to addresses at the
   boundary.) The `std::function` trampolines (`Dispatch`,
   unhandled-exception handler) and the `Napi::Env` → `napi_env` extraction are **done**; the
   remaining napi surface (the ~2–3 dozen `napi_*` calls) is Phase 4.
4. **Build config (partly hardened).** `build.rs` builds a hard-coded `Release` x64 config and
   now applies recommended security-hardening flags to the shim compile (`/guard:cf`, `/sdl`,
   `/Qspectre`). Still deferred (BN-side changes required): the napi / bimg `dllexport`-leak
   workarounds and native debug symbols (a working `RelWithDebInfo`, currently blocked on
   DirectXTK's shader-compile step). A `Debug`/`RelWithDebInfo` config knob and a shared commit
   pin are **not** planned (see Phase 0).

## API surface

The à-la-carte BabylonNative surface these bindings cover:

### Graphics / lifecycle

- `Graphics::Device` from `Graphics::Configuration { Window = hwnd, ... }`
- `AddToJavaScript(env)`, `UpdateBackBuffer(rtv, depth)`, `UpdateSize(w, h)`
- `StartRenderingCurrentFrame()`, `FinishRenderingCurrentFrame()`

### Runtime / scripting

- `AppRuntime` with `Options.UnhandledExceptionHandler`
- `AppRuntime::Dispatch(fn(napi::Env))`
- `ScriptLoader::LoadScript(url)` (e.g. babylon.max.js, babylonjs.loaders.js, an app bundle)

### Polyfills

Blob, Console, Canvas (handle must outlive runtime), Performance, TextDecoder, Window, XMLHttpRequest.

### Plugins

NativeEngine, NativeOptimizations, NativeTracing (NativeCamera, NativeCapture,
NativeEncoding, NativeInput, ShaderCache are linked; enable per application need).

### N-API bridge

Application-defined global functions marshaling `Object`, `Number`, `Boolean`, `Function`,
`Float32Array`, `Uint8Array`, and JS callbacks. In Rust these are expressed against the Node-API
**C ABI** (`napi_*`), *not* the C++ `Napi::` template wrapper — see the typed `Env` / `Args`
marshaling helpers in `babylon_native::napi`.

## The napi boundary (key strategy)

There are two distinct things called "napi", and the distinction drives the whole design:

- **node-addon-api** (`Napi::Env`, `Napi::Object`, `Napi::Function::New`) — a header-only,
  *templated*, inline C++ wrapper. Un-bindable by autocxx/bindgen. C++ embeddings use this
  exclusively.
- **Node-API C ABI** (`napi_env`, `napi_value`, `napi_create_function`, …) — the stable C ABI
  underneath. BabylonNative (via jsruntimehost's **Node-API-JSI**) implements the standard
  N-API v8 surface and exports the `napi_*` symbols (`NAPI_EXTERN = __declspec(dllexport)`),
  over JSI rather than Node.

**Decision: cross into Rust at the C ABI.** This dissolves the hardest binding problem — there
is nothing templated to bind.

- The raw C ABI **can** be reused from Rust via `napi-sys`-style extern declarations (or a small
  hand-declared block of just the ~2–3 dozen functions we use). `napi_env` / `napi_value` are
  byte-identical opaque typedefs, ABI-compatible with BabylonNative's exports.
- The high-level **napi-rs framework** (the `napi` crate, `#[napi]` macros) is **not** usable:
  it exists to *author a Node addon* loaded by a Node process (module registration, libuv-bound
  threadsafe functions, Node-specific `Env`/`JsObject` semantics). None of that exists in an
  embedded JSI runtime.
- A tiny C++ shim bridges the two: at each `Dispatch` / callback seam it extracts the raw
  `napi_env` from the `Napi::Env` it is handed (implicit `operator napi_env`) and forwards to a
  Rust `extern "C"` entry point. From there Rust drives all JS marshaling through the C ABI.

## Workback plan

### Phase 0 — Foundation & build hardening

- [x] Make `build.rs` fail loudly: it fetches the pinned commit (from the crate version
      pre-release) rather than `master` and panics if that commit is unreachable, and it now
      asserts the exit status of each `cmake` configure/build/install step (a native-build
      failure no longer silently proceeds to the shim compile).
- [x] Apply recommended security-hardening flags to the shim compile: `/guard:cf` (Control
      Flow Guard, verified in the object via the `.gfids` guard tables + `@feat.00` bit `0x800`,
      and propagated to the linker with `/GUARD:CF`), `/sdl`, and `/Qspectre`.
- Architecture is derived automatically from the Cargo target (`x86_64` → `x64`,
  `aarch64` → `ARM64`); no manual knob needed.
- ~~Pin BabylonNative to a specific shared commit / document bumping.~~ **Dropped** — the
  bindings track a chosen BabylonNative checkout without pinning to an external consumer's version.
- ~~Config knob (`Debug` / `RelWithDebInfo` / `Release`).~~ **Dropped** — BabylonNative can only
  be built as `Release` here without BN-side changes (its `Debug` links the debug CRT, and
  `RelWithDebInfo` fails DirectXTK's shader-compile step), so the config stays hard-coded
  `Release`.

### Phase 1 — Retarget bindings to the à-la-carte API (cxx shim)

- [ ] Stop binding `Babylon/Embedding`. Enumerate the headers for `Graphics::Device`,
      `AppRuntime`, `ScriptLoader`, and the required polyfills/plugins.
- [x] Establish the binding architecture: a hand-written clean C++ shim (`src/shim.{h,cpp}`)
      wraps the non-bindable BabylonNative classes behind opaque handles + plain-signature free
      functions, bound by a plain `#[cxx::bridge]` in `src/lib.rs`. (`autocxx` was evaluated and
      rejected — it cannot express D3D11 COM-by-value, `std::string`/`std::function`/
      `Dispatchable`/`Napi::Env` params, and hits a `Dispatchable` codegen bug.)
- [x] First green milestone: `AppRuntime` wrapped (construct + `Suspend`/`Resume`) — compiles and
      links against the BabylonNative static libs via `cxx_build`, and is runtime-verified against
      the real Chakra JS engine.
- Grow the shim to the rest of the à-la-carte object API:
  - [x] `ScriptLoader` (`rust::Str` → `std::string` internally, not by-value `std::string` params)
        — `LoadScript`/`Eval`, runtime-verified.
  - [x] `Graphics::Device` (D3D11 handles crossed as `uintptr_t` addresses) — construct +
        `UpdateBackBuffer`/`UpdateSize` + `Start`/`FinishRenderingCurrentFrame`.
  - [x] The `std::function` trampolines (`Dispatch`, the unhandled-exception handler) adapting
        Rust `extern "C"` fn pointers (passed as `usize` addresses, same as the D3D11 handles) —
        runtime-verified: a dispatched callback runs on the JS thread with a live `napi_env`, and
        a throwing eval routes its error message to the handler.
  - [x] The `Napi::Env` → `napi_env` extraction for the JS bridge — done inside those trampolines
        (`Napi::Env`/`Napi::Error` → raw `napi_env`/`napi_value` handed to Rust as addresses).

### Phase 2 — Device & frame loop

- [x] Shim for `Graphics::Device`: construct from `HWND` + D3D11 config, `UpdateBackBuffer`,
      `UpdateSize`, `Start`/`FinishRenderingCurrentFrame` — bound at the `-sys` layer.
- [x] Add the safe `babylon_native` wrapper over the raw Device seams (RAII, typed D3D11 handles
      from the `windows` crate instead of `uintptr_t`).
- [x] Prove shared-device compositing: Babylon renders into a host RTV, host issues its own
      D3D11 pass into the same target between frames (host/Babylon compositing). Verified
      by `babylon_native/tests/device.rs` against a headless D3D11 **WARP** device — a host
      `ClearRenderTargetView` issued between `start_frame`/`finish_frame` survives Babylon's frame
      boundary in the shared target, including across back-buffer swaps + resizes.

### Phase 3 — Runtime, scripts & polyfills/plugins

- [x] Shim for `AppRuntime` (incl. `Dispatch` and the unhandled-exception handler) and
      `ScriptLoader::LoadScript` — the `-sys` bindings exist and are runtime-verified, and the
      safe `babylon_native` wrapper crate (RAII handles, closures instead of raw fn-pointer
      addresses) is landed and runtime-verified.
- [x] Initialize each required polyfill/plugin; keep the Canvas handle alive for the runtime's
      lifetime — `AppRuntime::initialize_babylon` runs the canonical init sequence (`globalThis`
      shim → `Device::AddToJavaScript` → Console/Window/XMLHttpRequest/Blob/TextDecoder/Performance
      /Canvas polyfills → NativeEngine/NativeOptimizations/NativeTracing plugins) on the JS thread
      and blocks until done; the Canvas polyfill is retained in the runtime's `Impl`. Verified by
      `babylon_native/tests/polyfills.rs` (probes `typeof globalThis[...]` for each required global
      and checks the `console.*` sink + `LogLevel` mapping).
- [x] Load babylon.max.js / loaders / app.js and render a trivial scene end-to-end — the
      `babylon_native/examples/trivial_scene.rs` example sources `babylon.max.js` from **npm**
      (like the BabylonNative sample apps), boots an `AppRuntime` + WARP `Device`, runs
      `initialize_babylon`, evaluates the bundle plus a small `scene.js` (NativeEngine + Scene +
      camera/light + a red box on a blue clear color), then drives rendering **from Rust** —
      mirroring `HeadlessScreenshotApp`, `scene.js` exposes `startup()` / `renderFrame()` globals
      that the host invokes each frame through Node-API (`napi::call_global_function`) inside a
      `start_frame` / `finish_frame` bracket, reads back the shared render target, and writes a BMP.
      See `examples/README.md`.

### Phase 4 — N-API bridge (C ABI)

- [x] Establish the Node-API **C ABI** path (`napi_*`) reachable from Rust: a hand-declared
      extern block (`babylon_native_sys/src/napi.rs`, `napi-sys`-style — **not** the napi-rs
      framework) covering the ~20 `napi_*` functions native globals need (object / number /
      boolean / string / typed-array marshaling, function registration, callback-info, errors,
      plus `napi_call_function` for the native→JS direction). They link with no extra wiring:
      BabylonNative's `napi.lib` (Chakra `js_native_api_chakra.cc`) is already pulled in by
      `build.rs`'s blanket `install/lib` linking, and exports the symbols with undecorated C
      linkage (verified via `dumpbin`). The safe crate's
      `babylon_native::napi::register_global_function` binds a Rust closure to a `globalThis`
      function through a monomorphized, panic-guarded trampoline, and
      `babylon_native::napi::call_global_function` drives the inverse (invoke a JS global from
      Rust). Proven end-to-end by `babylon_native/tests/napi.rs` (a Rust global that reads a
      `Float32Array` and returns an object with a doubled `Float32Array`, called from JS, values
      asserted) and by the rust-driven `trivial_scene` example (host calls JS `startup`/`renderFrame`
      each frame). Note: Rust→JS calls that depend on loaded scripts must be scheduled with
      `ScriptLoader::dispatch` (ordered after the scripts), **not** `AppRuntime::dispatch`.
- [x] In the `Dispatch` shim, extract `napi_env` from `Napi::Env` and hand it to Rust (done as
      part of Phase 1's trampolines — the C-ABI `napi_env`/`napi_value` handles cross as
      addresses).
- [x] Build typed marshaling helpers over the C ABI (`babylon_native/src/napi.rs`): `Env`
      builders (`undefined`/`number`/`boolean`/`string`, chained `object()`, `array`,
      `float32_array`, `uint8_array`) and `Args` readers (`f64`/`f32`/`i32`/`bool`/`string`,
      zero-copy `with_f32_slice`/`with_u8_slice`, owning `f32_vec`/`u8_vec`) — covering the common
      argument/return shapes, every reader `Option`-returning and panic-safe. Proven by
      `babylon_native/tests/marshal.rs`.

### Phase 5 — Polish & release

- [ ] Round out the à-la-carte surface as needed (additional polyfills/plugins, device/runtime
      options) and document per-application wiring.
- [ ] CI across x64 + arm64; crate metadata and publishing.

## Design decisions

- **Shim-first with `cxx` for the object API.** `Graphics::Device`, `AppRuntime`,
  `ScriptLoader`, polyfills, and plugins are wrapped by a hand-written clean C++ shim
  (`src/shim.{h,cpp}`) that presents opaque handles + plain signatures, bound by a plain
  `#[cxx::bridge]`. `autocxx` was evaluated and rejected: it cannot express the real classes
  (D3D11 abstract COM by value, `std::string`/`std::function`/`Dispatchable`/`Napi::Env`
  params, and a `Dispatchable` bindgen codegen bug). The shim uses the pimpl idiom so its header
  stays free of BabylonNative headers while remaining a complete type for cxx's `UniquePtr` glue.
- **JS boundary crossed at the Node-API C ABI**, not the C++ `Napi::` template header. Rust
  drives all JS marshaling through raw `napi_*` (napi-sys-style externs); a shim extracts
  `napi_env` from `Napi::Env`. The napi-rs framework is deliberately avoided (it targets
  Node-hosted addons, not embedded JSI).
- **JS side is application-defined.** The bindings marshal at the native/JS boundary; the JS
  scene and the names/shapes of any bridge functions are chosen by the consuming application.
- **Crate is fully under our control** — targeting, build presets, and shim surface can change
  freely as the bindings evolve.

## Layout

```text
babylon_native_sys/    # -sys crate: build.rs (clone + cmake + cxx shim compile), raw FFI
  build.rs
  src/lib.rs           # #[cxx::bridge] over the shim
  src/napi.rs          # hand-declared Node-API C-ABI externs (napi_*), resolved from napi.lib
  src/shim.{h,cpp}     # hand-written clean C++ facade (pimpl, opaque handles)
  tests/smoke.rs       # runtime integration tests (Chakra JS engine)
babylon_native/        # safe wrapper crate over -sys (RAII, closures, borrow-checked handles)
  src/lib.rs           # re-exports; NapiEnv/NapiValue aliases
  src/runtime.rs       # AppRuntime (RefCell handle, dispatch/exception-handler trampolines)
  src/napi.rs          # register/call JS globals + Env/Args typed marshaling helpers (trampoline)
  src/script_loader.rs # ScriptLoader<'rt> (borrows its runtime)
  src/device.rs        # Device over typed windows-rs D3D11 COM interfaces
  tests/common.rs      # shared headless D3D11 (WARP) harness for the integration tests
  tests/smoke.rs       # runtime integration tests via the safe API
  tests/device.rs      # D3D11 (WARP) shared-target compositing tests
  tests/polyfills.rs   # initialize_babylon polyfill/plugin wiring end-to-end test
  tests/napi.rs        # Node-API C-ABI round-trip: Rust-registered global, object + typed array
  tests/marshal.rs     # Env/Args marshaling helpers: number/bool/string/Array/Uint8Array shapes
  examples/            # runnable examples (assets pulled from npm, like the BN sample apps)
    trivial_scene.rs   # boots the runtime and renders a box end-to-end; writes a BMP
    scene.js           # the JS scene the example evaluates (embedded via include_str!)
    package.json       # babylonjs ^9.15.0 -> `npm install` fetches babylon.max.js
    README.md          # `npm install` then `cargo run --example trivial_scene`
```
