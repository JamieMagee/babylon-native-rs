#pragma once

#include <cstdint>
#include <memory>

#include "rust/cxx.h"

// Clean, POD-free C++ facade over the à-la-carte BabylonNative API.
//
// The real BabylonNative classes are move-only, take `std::function` / `Dispatchable` /
// `Napi::Env` parameters, and pull D3D11 abstract COM interfaces in by value — none of which
// autocxx or a plain `cxx::bridge` can express directly. This shim hides those types behind an
// opaque handle and plain-signature free functions that `#[cxx::bridge]` can bind.
//
// The handle uses the pimpl idiom so this header stays free of the BabylonNative headers: the
// cxx-generated glue (which `#include`s this file) needs `AppRuntime` to be a *complete* type
// to emit the `unique_ptr` drop glue, but it must NOT drag in `<Babylon/AppRuntime.h>`. Keeping
// the real runtime behind `Impl` (defined in shim.cpp) satisfies both constraints.
//
// Milestone 1 wrapped `Babylon::AppRuntime` construction + Suspend/Resume. Milestone 2 added
// `Babylon::ScriptLoader` (construct from an AppRuntime + LoadScript/Eval). Milestone 3 added
// `Babylon::Graphics::Device` (construct from a D3D11 config + frame loop). Milestone 4 adds the
// `std::function` trampolines (`Dispatch` + the unhandled-exception handler) that adapt Rust
// `extern "C"` callbacks, including the `Napi::Env` → `napi_env` extraction seam. The shim grows
// to cover the rest of the Node-API C-ABI bridge in later phases.
namespace bn_shim {

// ---- callback ABI --------------------------------------------------------------------------
// Rust callbacks and their context are passed across the bridge as raw pointer addresses
// (`std::uintptr_t`), because cxx cannot express `*mut c_void` or function-pointer types (it
// rejected `c_void` outright). The shim `reinterpret_cast`s the address back to a C function
// pointer of the matching signature. `napi_env` / `napi_value` are likewise handed to Rust as
// addresses — this is exactly the seam where the JS boundary is crossed at the Node-API C ABI.

// Invoked on the JS thread for `app_runtime_dispatch`. `env` is a `napi_env`; `ctx` is the
// caller's opaque context (both as addresses).
using DispatchCallback = void (*)(std::uintptr_t env, std::uintptr_t ctx);

// Invoked when the runtime reports an unhandled JS exception. `env` is a `napi_env`, `error` a
// `napi_value` for the `Napi::Error`, and `message` / `message_len` a borrowed UTF-8 view of the
// error message valid only for the duration of the call (Rust must copy it, not retain it).
using UnhandledExceptionCallback = void (*)(std::uintptr_t env, std::uintptr_t error,
                                            const uint8_t* message, size_t message_len,
                                            std::uintptr_t ctx);

// Invoked for each `console.log` / `console.warn` / `console.error` from the JS thread. `message`
// / `message_len` is a borrowed UTF-8 view valid only for the duration of the call (Rust must copy
// it). `level` mirrors `Babylon::Polyfills::Console::LogLevel` (0 = Log, 1 = Warn, 2 = Error).
using ConsoleLogCallback = void (*)(const uint8_t* message, size_t message_len, uint8_t level,
                                    std::uintptr_t ctx);

class AppRuntime {
public:
    AppRuntime();
    // Construct with a custom unhandled-exception handler (address of a
    // `UnhandledExceptionCallback` + its context). A zero `handler` yields BabylonNative's
    // default handler (same as the no-arg ctor).
    AppRuntime(std::uintptr_t handler, std::uintptr_t handler_ctx);
    ~AppRuntime();

    AppRuntime(const AppRuntime&) = delete;
    AppRuntime& operator=(const AppRuntime&) = delete;

    class Impl;
    Impl& impl();

private:
    std::unique_ptr<Impl> m_impl;
};

std::unique_ptr<AppRuntime> app_runtime_new();

// Construct an AppRuntime whose unhandled-exception handler forwards to the Rust callback at
// address `handler` (a `UnhandledExceptionCallback`) with the given `handler_ctx`. The handler
// must outlive the runtime; the caller owns `handler_ctx`.
std::unique_ptr<AppRuntime> app_runtime_new_with_handler(std::uintptr_t handler,
                                                         std::uintptr_t handler_ctx);
void app_runtime_suspend(AppRuntime& runtime);
void app_runtime_resume(AppRuntime& runtime);

// Schedule `callback` (address of a `DispatchCallback`) to run on the runtime's JS thread with
// `ctx`. The callback receives the live `napi_env` for that thread. Fire-once: the runtime runs
// it at most once, so a Rust wrapper can hand ownership of a boxed closure through `ctx` and
// reclaim it inside the trampoline.
void app_runtime_dispatch(AppRuntime& runtime, std::uintptr_t callback, std::uintptr_t ctx);

// Loads and evaluates JavaScript on an AppRuntime's JS thread. Constructed from an AppRuntime,
// whose `Dispatch` it uses to marshal work onto that thread (a native embedding does this inside
// the runtime's dispatch callback). Same pimpl rationale as AppRuntime: the real move-only
// `Babylon::ScriptLoader` (whose ctor/methods take std::function/std::string) stays in shim.cpp.
class ScriptLoader {
public:
    explicit ScriptLoader(AppRuntime& runtime);
    ~ScriptLoader();

    ScriptLoader(const ScriptLoader&) = delete;
    ScriptLoader& operator=(const ScriptLoader&) = delete;

    class Impl;
    Impl& impl();

private:
    std::unique_ptr<Impl> m_impl;
};

std::unique_ptr<ScriptLoader> script_loader_new(AppRuntime& runtime);
void script_loader_load_script(ScriptLoader& loader, rust::Str url);
void script_loader_eval(ScriptLoader& loader, rust::Str source, rust::Str url);
// Schedule `callback` (address of a `DispatchCallback`) + `ctx` to run on the JS thread *after*
// all scripts queued on this loader have been evaluated. Unlike `app_runtime_dispatch`, this
// chains onto the loader's ordered script queue, so it observes the globals those scripts define.
void script_loader_dispatch(ScriptLoader& loader, std::uintptr_t callback, std::uintptr_t ctx);

// The Babylon graphics device. It can composite into a host-owned D3D11 swap chain: the caller
// supplies its own ID3D11Device and back-buffer RTV so Babylon renders into the same target the
// host draws into.
//
// autocxx could not bind `Babylon::Graphics::Device` because its `Configuration` /
// `UpdateBackBuffer` surface pulls the abstract D3D11 COM interfaces (`ID3D11Device`,
// `ID3D11RenderTargetView`, `ID3D11DepthStencilView`) in *by value*. Here we cross them as raw
// pointer addresses (`std::uintptr_t`, since cxx cannot express `void*`) and reinterpret them
// back to the real COM pointer types inside shim.cpp. The window is an `HWND`, also an address.
//
// `AddToJavaScript` / `CreateContext` are intentionally omitted for now: they take `Napi::Env`
// and belong with the Node-API C-ABI bridge phase.
class Device {
public:
    Device(std::uintptr_t window, std::uintptr_t d3d_device, std::uintptr_t back_buffer_color,
           std::uintptr_t back_buffer_depth_stencil, size_t width, size_t height,
           uint8_t msaa_samples);
    ~Device();

    Device(const Device&) = delete;
    Device& operator=(const Device&) = delete;

    class Impl;
    Impl& impl();

private:
    std::unique_ptr<Impl> m_impl;
};

// Construct a Device. `window` is an HWND; `d3d_device` an ID3D11Device*; `back_buffer_color` an
// ID3D11RenderTargetView*; `back_buffer_depth_stencil` an ID3D11DepthStencilView* (may be 0, in
// which case Babylon creates its own depth/stencil). All are passed as pointer addresses.
std::unique_ptr<Device> device_new(std::uintptr_t window, std::uintptr_t d3d_device,
                                   std::uintptr_t back_buffer_color,
                                   std::uintptr_t back_buffer_depth_stencil, size_t width,
                                   size_t height, uint8_t msaa_samples);

// Repoint Babylon at a new back buffer (host swap-chain resize / attach-detach). Addresses are an
// ID3D11RenderTargetView* and an optional ID3D11DepthStencilView* (may be 0).
void device_update_back_buffer(Device& device, std::uintptr_t back_buffer_color,
                               std::uintptr_t back_buffer_depth_stencil);
void device_update_size(Device& device, size_t width, size_t height);

// Frame boundaries — bracket each rendered frame. The host draws its own D3D11 passes into the
// shared target between these calls (that is the shared-device compositing contract).
void device_start_frame(Device& device);
void device_finish_frame(Device& device);

// Initialize the required BabylonNative polyfills + plugins and add `device` to the JS
// environment, running the whole sequence on the runtime's JS thread in the canonical order
// (`Device::AddToJavaScript` first, then polyfills, then `NativeEngine`/optimizations/tracing).
// Blocks until the JS thread finishes so setup is synchronous from the caller's view. `console_cb`
// is the address of a `ConsoleLogCallback` (or 0 for none) invoked for each `console.*` call with
// `console_ctx`. The Canvas polyfill is retained inside the runtime so it outlives it.
void app_runtime_initialize_babylon(AppRuntime& runtime, Device& device,
                                    std::uintptr_t console_cb, std::uintptr_t console_ctx);

} // namespace bn_shim
