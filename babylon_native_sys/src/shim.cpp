#include "shim.h"

#include <Babylon/AppRuntime.h>
#include <Babylon/ScriptLoader.h>
#include <Babylon/Graphics/Device.h>

#include <Babylon/Polyfills/Blob.h>
#include <Babylon/Polyfills/Canvas.h>
#include <Babylon/Polyfills/Console.h>
#include <Babylon/Polyfills/Performance.h>
#include <Babylon/Polyfills/TextDecoder.h>
#include <Babylon/Polyfills/Window.h>
#include <Babylon/Polyfills/XMLHttpRequest.h>

#include <Babylon/Plugins/NativeEngine.h>
#include <Babylon/Plugins/NativeOptimizations.h>
#include <Babylon/Plugins/NativeTracing.h>

#include <napi/napi.h>

#include <cstring>
#include <future>
#include <optional>
#include <string>
#include <utility>

namespace bn_shim {

// Build BabylonNative `Options`, wiring the unhandled-exception handler to the Rust callback at
// `handler` (address of an `UnhandledExceptionCallback`) when non-zero. A zero handler leaves the
// default in place. The lambda crosses the JS boundary at the Node-API C ABI: it extracts the
// raw `napi_env` / `napi_value` from the `Napi::Error` and borrows its message for the call.
static Babylon::AppRuntime::Options MakeOptions(std::uintptr_t handler, std::uintptr_t handler_ctx) {
    Babylon::AppRuntime::Options options{};
    if (handler != 0) {
        auto callback = reinterpret_cast<UnhandledExceptionCallback>(handler);
        options.UnhandledExceptionHandler = [callback, handler_ctx](const Napi::Error& error) {
            const std::string& message = error.Message();
            callback(reinterpret_cast<std::uintptr_t>(static_cast<napi_env>(error.Env())),
                     reinterpret_cast<std::uintptr_t>(static_cast<napi_value>(error.Value())),
                     reinterpret_cast<const uint8_t*>(message.data()), message.size(), handler_ctx);
        };
    }
    return options;
}

// Concrete pimpl body — the only translation unit that pulls in the real BabylonNative headers.
// It owns a `Babylon::AppRuntime` by value; because that class is non-copyable/non-movable we
// only ever hand out the enclosing `AppRuntime` via `std::unique_ptr`, so its address is stable.
class AppRuntime::Impl {
public:
    explicit Impl(Babylon::AppRuntime::Options options)
        : runtime(std::move(options)) {}

    // Declared before `runtime` so it is destroyed *after* it: the Canvas polyfill (a shared_ptr
    // handle) must outlive the runtime that references it. `Canvas` is not default-constructible,
    // hence `std::optional`; `initialize_babylon` fills it on the JS thread.
    std::optional<Babylon::Polyfills::Canvas> canvas;
    Babylon::AppRuntime runtime;
};

AppRuntime::AppRuntime()
    : m_impl(std::make_unique<Impl>(Babylon::AppRuntime::Options{})) {}

AppRuntime::AppRuntime(std::uintptr_t handler, std::uintptr_t handler_ctx)
    : m_impl(std::make_unique<Impl>(MakeOptions(handler, handler_ctx))) {}

AppRuntime::~AppRuntime() = default;

AppRuntime::Impl& AppRuntime::impl() {
    return *m_impl;
}

std::unique_ptr<AppRuntime> app_runtime_new() {
    return std::make_unique<AppRuntime>();
}

std::unique_ptr<AppRuntime> app_runtime_new_with_handler(std::uintptr_t handler,
                                                         std::uintptr_t handler_ctx) {
    return std::make_unique<AppRuntime>(handler, handler_ctx);
}

void app_runtime_suspend(AppRuntime& runtime) {
    runtime.impl().runtime.Suspend();
}

void app_runtime_resume(AppRuntime& runtime) {
    runtime.impl().runtime.Resume();
}

// Wrap the Rust callback at `callback` (a `DispatchCallback`) + `ctx` in a `Dispatchable` and
// hand it to the runtime. On the JS thread the lambda extracts the live `napi_env` and forwards.
void app_runtime_dispatch(AppRuntime& runtime, std::uintptr_t callback, std::uintptr_t ctx) {
    auto cb = reinterpret_cast<DispatchCallback>(callback);
    runtime.impl().runtime.Dispatch([cb, ctx](Napi::Env env) {
        cb(reinterpret_cast<std::uintptr_t>(static_cast<napi_env>(env)), ctx);
    });
}

// ScriptLoader pimpl. Constructed from a Babylon::AppRuntime via ScriptLoader's templated
// dispatcher ctor (it captures the runtime's Dispatch); this instantiates that template here,
// where the full headers are available.
class ScriptLoader::Impl {
public:
    explicit Impl(Babylon::AppRuntime& runtime)
        : loader(runtime) {}

    Babylon::ScriptLoader loader;
};

ScriptLoader::ScriptLoader(AppRuntime& runtime)
    : m_impl(std::make_unique<Impl>(runtime.impl().runtime)) {}

ScriptLoader::~ScriptLoader() = default;

ScriptLoader::Impl& ScriptLoader::impl() {
    return *m_impl;
}

std::unique_ptr<ScriptLoader> script_loader_new(AppRuntime& runtime) {
    return std::make_unique<ScriptLoader>(runtime);
}

void script_loader_load_script(ScriptLoader& loader, rust::Str url) {
    loader.impl().loader.LoadScript(std::string(url));
}

void script_loader_eval(ScriptLoader& loader, rust::Str source, rust::Str url) {
    loader.impl().loader.Eval(std::string(source), std::string(url));
}

// Chains onto the loader's ordered script queue (mirrors `app_runtime_dispatch`, but ordered
// after LoadScript/Eval), so the callback runs once the scripts' globals are defined.
void script_loader_dispatch(ScriptLoader& loader, std::uintptr_t callback, std::uintptr_t ctx) {
    auto cb = reinterpret_cast<DispatchCallback>(callback);
    loader.impl().loader.Dispatch([cb, ctx](Napi::Env env) {
        cb(reinterpret_cast<std::uintptr_t>(static_cast<napi_env>(env)), ctx);
    });
}

// Device pimpl. Builds a Babylon::Graphics::Configuration from the raw handles, reinterpreting
// each void* back to its real D3D11 COM pointer type (the Graphics typedefs are all pointers:
// DeviceT=ID3D11Device*, WindowT=HWND, BackBufferColorT=ID3D11RenderTargetView*,
// BackBufferDepthStencilT=ID3D11DepthStencilView*).
class Device::Impl {
public:
    Impl(std::uintptr_t window, std::uintptr_t d3d_device, std::uintptr_t back_buffer_color,
         std::uintptr_t back_buffer_depth_stencil, size_t width, size_t height,
         uint8_t msaa_samples)
        : device(MakeConfig(window, d3d_device, back_buffer_color, back_buffer_depth_stencil,
                            width, height, msaa_samples)) {}

    Babylon::Graphics::Device device;

private:
    static Babylon::Graphics::Configuration MakeConfig(
        std::uintptr_t window, std::uintptr_t d3d_device, std::uintptr_t back_buffer_color,
        std::uintptr_t back_buffer_depth_stencil, size_t width, size_t height,
        uint8_t msaa_samples) {
        Babylon::Graphics::Configuration config{};
        config.Window = reinterpret_cast<Babylon::Graphics::WindowT>(window);
        config.Device = reinterpret_cast<Babylon::Graphics::DeviceT>(d3d_device);
        config.BackBufferColor =
            reinterpret_cast<Babylon::Graphics::BackBufferColorT>(back_buffer_color);
        config.BackBufferDepthStencil =
            reinterpret_cast<Babylon::Graphics::BackBufferDepthStencilT>(back_buffer_depth_stencil);
        config.Width = width;
        config.Height = height;
        config.MSAASamples = msaa_samples;
        return config;
    }
};

Device::Device(std::uintptr_t window, std::uintptr_t d3d_device, std::uintptr_t back_buffer_color,
               std::uintptr_t back_buffer_depth_stencil, size_t width, size_t height,
               uint8_t msaa_samples)
    : m_impl(std::make_unique<Impl>(window, d3d_device, back_buffer_color,
                                    back_buffer_depth_stencil, width, height, msaa_samples)) {}

Device::~Device() = default;

Device::Impl& Device::impl() {
    return *m_impl;
}

std::unique_ptr<Device> device_new(std::uintptr_t window, std::uintptr_t d3d_device,
                                   std::uintptr_t back_buffer_color,
                                   std::uintptr_t back_buffer_depth_stencil, size_t width,
                                   size_t height, uint8_t msaa_samples) {
    return std::make_unique<Device>(window, d3d_device, back_buffer_color,
                                    back_buffer_depth_stencil, width, height, msaa_samples);
}

void device_update_back_buffer(Device& device, std::uintptr_t back_buffer_color,
                               std::uintptr_t back_buffer_depth_stencil) {
    device.impl().device.UpdateBackBuffer(
        reinterpret_cast<Babylon::Graphics::BackBufferColorT>(back_buffer_color),
        reinterpret_cast<Babylon::Graphics::BackBufferDepthStencilT>(back_buffer_depth_stencil));
}

void device_update_size(Device& device, size_t width, size_t height) {
    device.impl().device.UpdateSize(width, height);
}

void device_start_frame(Device& device) {
    device.impl().device.StartRenderingCurrentFrame();
}

void device_finish_frame(Device& device) {
    device.impl().device.FinishRenderingCurrentFrame();
}

// Run the polyfill/plugin/AddToJavaScript sequence on the runtime's JS thread and block until it
// completes, so setup is synchronous. The order is canonical (see the header): the graphics device
// is added first because `NativeEngine` resolves it from the JS environment, then the polyfills,
// then the plugins. The Console callback forwards each `console.*` call to the Rust
// `ConsoleLogCallback` at `console_cb` (borrowed message, copied by Rust). The Canvas polyfill is
// stored in the runtime's Impl so it outlives the runtime.
//
// A stack `Signal` guard sets the promise from its destructor, so the waiting thread is released
// exactly once even if a BabylonNative `Initialize` throws (the throw then unwinds to Babylon's
// unhandled-exception handler) — this rules out a deadlock on the `future`.
void app_runtime_initialize_babylon(AppRuntime& runtime, Device& device,
                                    std::uintptr_t console_cb, std::uintptr_t console_ctx) {
    auto& impl = runtime.impl();
    auto& graphicsDevice = device.impl().device;
    auto consoleCallback = reinterpret_cast<ConsoleLogCallback>(console_cb);

    std::promise<void> ready;
    std::future<void> done = ready.get_future();

    impl.runtime.Dispatch([&](Napi::Env env) {
        struct Signal {
            std::promise<void>& promise;
            ~Signal() { promise.set_value(); }
        } signal{ready};

        // Chakra's JSRT does not expose `globalThis`; register it first (as BabylonNative's own
        // apps do) so both the polyfills and application scripts can rely on it.
        env.Global().Set("globalThis", env.Global());

        // Device first: NativeEngine resolves the graphics device from the JS environment.
        graphicsDevice.AddToJavaScript(env);

        Babylon::Polyfills::Console::Initialize(
            env, [consoleCallback, console_ctx](const char* message,
                                                Babylon::Polyfills::Console::LogLevel level) {
                if (consoleCallback != nullptr) {
                    consoleCallback(reinterpret_cast<const uint8_t*>(message),
                                    message != nullptr ? std::strlen(message) : 0,
                                    static_cast<uint8_t>(level), console_ctx);
                }
            });

        Babylon::Polyfills::Window::Initialize(env);
        Babylon::Polyfills::XMLHttpRequest::Initialize(env);
        Babylon::Polyfills::Blob::Initialize(env);
        Babylon::Polyfills::TextDecoder::Initialize(env);
        Babylon::Polyfills::Performance::Initialize(env);
        impl.canvas.emplace(Babylon::Polyfills::Canvas::Initialize(env));

        Babylon::Plugins::NativeEngine::Initialize(env);
        Babylon::Plugins::NativeOptimizations::Initialize(env);
        Babylon::Plugins::NativeTracing::Initialize(env);
    });

    done.wait();
}

} // namespace bn_shim
