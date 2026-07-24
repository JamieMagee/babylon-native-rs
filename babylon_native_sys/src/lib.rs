#![allow(non_upper_case_globals)]
#![allow(non_camel_case_types)]
#![allow(non_snake_case)]

//! Raw (`-sys`) bindings to the à-la-carte BabylonNative API (`AppRuntime`, `ScriptLoader`,
//! `Graphics::Device`, the required polyfills/plugins, and the Node-API C ABI).
//!
//! The real BabylonNative classes are move-only and take `std::function`, `Dispatchable`, and
//! `Napi::Env` parameters (the templated node-addon-api layer), plus they pull D3D11 abstract
//! COM interfaces in by value — none of which autocxx or a plain `cxx::bridge` can express
//! directly. So instead of binding them head-on, we bind a hand-written clean C++ shim
//! (`src/shim.h` / `src/shim.cpp`) that hides those types behind opaque handles and
//! plain-signature free functions. See `build.rs` for the `cxx_build` + shim compile.
//!
//! Milestone 1 wrapped `Babylon::AppRuntime` (construct + Suspend/Resume); milestone 2 added
//! `Babylon::ScriptLoader` (construct from a runtime + LoadScript/Eval); milestone 3 added
//! `Babylon::Graphics::Device` (construct from a D3D11 config + frame loop); milestone 4 added the
//! `std::function` trampolines (`Dispatch` + the unhandled-exception handler) that adapt Rust
//! `extern "C"` callbacks and cross the JS boundary at the Node-API C ABI (`napi_env` handed to
//! Rust as an address). The shim (and this bridge) grow to cover the rest of that bridge later.

/// Raw `napi_env` handle, passed across the FFI as a pointer address (`usize`). The [`napi`]
/// module's `extern "C"` declarations consume the same address typed as `napi::napi_env`.
pub type NapiEnv = usize;

/// Raw `napi_value` handle, passed as a pointer address (`usize`).
pub type NapiValue = usize;

/// Node-API C-ABI (`napi_*`) declarations for driving JS value marshaling from Rust.
pub mod napi;

/// Trampoline invoked on the runtime's JS thread by [`app_runtime_dispatch`]. Receives the live
/// [`NapiEnv`] for that thread and the opaque context address supplied to `app_runtime_dispatch`.
///
/// `extern "C"` so its address is a stable C function pointer the shim can `reinterpret_cast` and
/// call. It runs on the JS thread — not the caller's thread — so anything it touches through
/// `ctx` must be `Send`.
pub type DispatchCallback = extern "C" fn(env: NapiEnv, ctx: usize);

/// Trampoline invoked when the runtime reports an unhandled JS exception. Receives the
/// [`NapiEnv`], a [`NapiValue`] for the `Napi::Error`, a borrowed UTF-8 message view
/// (`message` / `message_len`), and the context address supplied at construction.
///
/// The message pointer is valid only for the duration of the call — copy it, do not retain it.
/// `message` may be dangling when `message_len` is 0.
pub type UnhandledExceptionCallback = extern "C" fn(
    env: NapiEnv,
    error: NapiValue,
    message: *const u8,
    message_len: usize,
    ctx: usize,
);

/// Trampoline invoked for each `console.log` / `console.warn` / `console.error` on the runtime's
/// JS thread once [`app_runtime_initialize_babylon`] has installed the Console polyfill. Receives
/// a borrowed UTF-8 message view (`message` / `message_len`), a `level` mirroring
/// `Babylon::Polyfills::Console::LogLevel` (0 = Log, 1 = Warn, 2 = Error), and the context address
/// supplied to `app_runtime_initialize_babylon`.
///
/// The message pointer is valid only for the duration of the call — copy it, do not retain it.
/// `message` may be dangling when `message_len` is 0. It runs on the JS thread, so anything it
/// touches through `ctx` must be `Send`.
pub type ConsoleLogCallback =
    extern "C" fn(message: *const u8, message_len: usize, level: u8, ctx: usize);

#[cxx::bridge(namespace = "bn_shim")]
mod ffi {
    unsafe extern "C++" {
        include!("shim.h");

        /// Opaque handle owning a `Babylon::AppRuntime`. Only reachable via `UniquePtr` /
        /// `Pin<&mut _>`; the BabylonNative headers never enter Rust.
        type AppRuntime;

        /// Construct an `AppRuntime` with default `Options`.
        ///
        /// NOTE: the default constructor spins up the JavaScript thread, so callers must not
        /// invoke this until the surrounding platform/graphics wiring exists.
        fn app_runtime_new() -> UniquePtr<AppRuntime>;

        /// Construct an `AppRuntime` whose unhandled-exception handler forwards to the Rust
        /// callback at address `handler` with context `handler_ctx`.
        ///
        /// `handler` must be an [`UnhandledExceptionCallback`] cast to `usize`
        /// (`cb as UnhandledExceptionCallback as usize`); a zero `handler` selects BabylonNative's
        /// default handler (equivalent to [`app_runtime_new`]).
        ///
        /// # Safety
        /// `handler` must be a valid `UnhandledExceptionCallback` address (or 0), and it plus
        /// whatever `handler_ctx` points at must remain valid for the runtime's whole lifetime.
        unsafe fn app_runtime_new_with_handler(
            handler: usize,
            handler_ctx: usize,
        ) -> UniquePtr<AppRuntime>;

        /// Suspend the runtime's JavaScript thread.
        fn app_runtime_suspend(runtime: Pin<&mut AppRuntime>);

        /// Resume the runtime's JavaScript thread.
        fn app_runtime_resume(runtime: Pin<&mut AppRuntime>);

        /// Schedule the Rust callback at address `callback` to run on the runtime's JS thread
        /// with context `ctx`. The callback receives the live `napi_env` for that thread.
        ///
        /// `callback` must be a [`DispatchCallback`] cast to `usize`. Fire-once: the runtime runs
        /// it at most once, so a wrapper may pass ownership of a boxed closure through `ctx` and
        /// reclaim it inside the trampoline.
        ///
        /// # Safety
        /// `callback` must be a valid `DispatchCallback` address, and it plus whatever `ctx`
        /// points at must stay valid until the dispatched callback has run on the JS thread.
        unsafe fn app_runtime_dispatch(runtime: Pin<&mut AppRuntime>, callback: usize, ctx: usize);

        /// Opaque handle owning a `Babylon::ScriptLoader`. Loads/evaluates JavaScript on an
        /// `AppRuntime`'s JS thread.
        type ScriptLoader;

        /// Construct a `ScriptLoader` bound to `runtime`; it marshals script work onto that
        /// runtime's JS thread via its `Dispatch`.
        fn script_loader_new(runtime: Pin<&mut AppRuntime>) -> UniquePtr<ScriptLoader>;

        /// Load and evaluate the script at `url` (a file:// URL) on the JS thread.
        fn script_loader_load_script(loader: Pin<&mut ScriptLoader>, url: &str);

        /// Evaluate `source` on the JS thread, attributing it to `url` for diagnostics.
        fn script_loader_eval(loader: Pin<&mut ScriptLoader>, source: &str, url: &str);

        /// Schedule `callback` (a [`DispatchCallback`] cast to `usize`) + `ctx` to run on the JS
        /// thread **after** the scripts queued on this loader finish evaluating — so it observes
        /// the globals they define. Fire-once, like [`app_runtime_dispatch`].
        ///
        /// # Safety
        /// `callback` must be a valid `DispatchCallback` address, and it plus whatever `ctx`
        /// encodes must remain valid until the runtime invokes it exactly once.
        unsafe fn script_loader_dispatch(
            loader: Pin<&mut ScriptLoader>,
            callback: usize,
            ctx: usize,
        );

        /// Opaque handle owning a `Babylon::Graphics::Device`. Composites into a host-owned
        /// D3D11 swap chain via caller-supplied device / back-buffer handles.
        type Device;

        /// Construct a `Device`. All handles are passed as raw pointer addresses (`usize`) to
        /// D3D11 COM objects (or an [`HWND`] for `window`), because cxx cannot express `*mut
        /// c_void` directly: `d3d_device` is an [`ID3D11Device`]`*`, `back_buffer_color` an
        /// [`ID3D11RenderTargetView`]`*`, `back_buffer_depth_stencil` an [`ID3D11DepthStencilView`]`*`
        /// (may be 0 → Babylon creates its own depth/stencil).
        ///
        /// # Safety
        /// The addresses must be valid D3D11 objects of the stated types (e.g. obtained from
        /// `windows`/`windows-sys`), and must outlive the `Device` (or be replaced via
        /// `device_update_back_buffer`).
        ///
        /// [`HWND`]: https://microsoft.github.io/windows-docs-rs/doc/windows/Win32/Foundation/struct.HWND.html
        /// [`ID3D11Device`]: https://microsoft.github.io/windows-docs-rs/doc/windows/Win32/Graphics/Direct3D11/struct.ID3D11Device.html
        /// [`ID3D11RenderTargetView`]: https://microsoft.github.io/windows-docs-rs/doc/windows/Win32/Graphics/Direct3D11/struct.ID3D11RenderTargetView.html
        /// [`ID3D11DepthStencilView`]: https://microsoft.github.io/windows-docs-rs/doc/windows/Win32/Graphics/Direct3D11/struct.ID3D11DepthStencilView.html
        unsafe fn device_new(
            window: usize,
            d3d_device: usize,
            back_buffer_color: usize,
            back_buffer_depth_stencil: usize,
            width: usize,
            height: usize,
            msaa_samples: u8,
        ) -> UniquePtr<Device>;

        /// Repoint Babylon at a new back buffer (host swap-chain resize / attach-detach).
        /// `back_buffer_color` is an [`ID3D11RenderTargetView`]`*` address; `back_buffer_depth_stencil`
        /// an [`ID3D11DepthStencilView`]`*` address (may be 0).
        ///
        /// # Safety
        /// Same contract as [`device_new`] for the two addresses.
        ///
        /// [`ID3D11RenderTargetView`]: https://microsoft.github.io/windows-docs-rs/doc/windows/Win32/Graphics/Direct3D11/struct.ID3D11RenderTargetView.html
        /// [`ID3D11DepthStencilView`]: https://microsoft.github.io/windows-docs-rs/doc/windows/Win32/Graphics/Direct3D11/struct.ID3D11DepthStencilView.html
        unsafe fn device_update_back_buffer(
            device: Pin<&mut Device>,
            back_buffer_color: usize,
            back_buffer_depth_stencil: usize,
        );

        /// Update the render resolution (device-independent pixels).
        fn device_update_size(device: Pin<&mut Device>, width: usize, height: usize);

        /// Begin the current frame. The host draws its own D3D11 passes into the shared target
        /// between this and [`device_finish_frame`].
        fn device_start_frame(device: Pin<&mut Device>);

        /// Finish and present the current frame.
        fn device_finish_frame(device: Pin<&mut Device>);

        /// Initialize the required BabylonNative polyfills + plugins and add `device` to the JS
        /// environment, on the runtime's JS thread, in the canonical order
        /// (`Device::AddToJavaScript` first, then the polyfills, then `NativeEngine` /
        /// `NativeOptimizations` / `NativeTracing`). Blocks until the JS thread finishes so setup
        /// is synchronous. `console_cb` is a [`ConsoleLogCallback`] cast to `usize` (or 0 for
        /// none) invoked for each `console.*` call with `console_ctx`. The Canvas polyfill is
        /// retained inside the runtime so it outlives it.
        ///
        /// # Safety
        /// `console_cb` must be a valid `ConsoleLogCallback` address (or 0), and it plus whatever
        /// `console_ctx` points at must remain valid for the runtime's whole lifetime (the Console
        /// callback is persistent). Must not be called while the runtime is suspended.
        unsafe fn app_runtime_initialize_babylon(
            runtime: Pin<&mut AppRuntime>,
            device: Pin<&mut Device>,
            console_cb: usize,
            console_ctx: usize,
        );
    }
}

pub use ffi::*;
