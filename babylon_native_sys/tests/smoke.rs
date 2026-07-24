//! Runtime smoke tests for the BabylonNative cxx shim.
//!
//! These construct the real `Babylon::AppRuntime` (Chakra JS engine on Windows), which spins up
//! a background JavaScript thread, so they are genuine integration tests rather than pure link
//! checks. They cover the object lifecycle, `ScriptLoader::Eval`, and the callback trampolines
//! (`Dispatch` running on the JS thread with a live `napi_env`; a throwing eval routing its error
//! to a custom unhandled-exception handler). The Chakra engine is an in-box Windows component, so
//! these run as part of the normal `cargo test` — no live GPU or display required:
//! `cargo test -p babylon_native_sys --test smoke`.

use babylon_native_sys::{
    DispatchCallback, UnhandledExceptionCallback, app_runtime_dispatch, app_runtime_new,
    app_runtime_new_with_handler, app_runtime_resume, app_runtime_suspend, device_finish_frame,
    device_new, device_start_frame, device_update_back_buffer, device_update_size,
    script_loader_eval, script_loader_load_script, script_loader_new,
};
use std::sync::mpsc::{Sender, channel};
use std::time::Duration;

/// Construct an AppRuntime, drive Suspend/Resume, then let it drop (which joins the JS thread).
/// Proves the JS engine starts, the lifecycle FFI seams work, and teardown doesn't deadlock.
#[test]
fn app_runtime_lifecycle() {
    let mut runtime = app_runtime_new();
    assert!(!runtime.is_null(), "app_runtime_new returned null");

    app_runtime_suspend(runtime.pin_mut());
    app_runtime_resume(runtime.pin_mut());

    drop(runtime);
}

/// Construct a ScriptLoader from a runtime and evaluate a trivial script. The eval is dispatched
/// onto the JS thread asynchronously, so we can't read a result back here — the goal is to prove
/// the ScriptLoader ctor + Eval seam runs without crashing.
#[test]
fn script_loader_eval_smoke() {
    let mut runtime = app_runtime_new();
    assert!(!runtime.is_null(), "app_runtime_new returned null");

    let mut loader = script_loader_new(runtime.pin_mut());
    assert!(!loader.is_null(), "script_loader_new returned null");

    script_loader_eval(loader.pin_mut(), "globalThis.__smoke = 1 + 1;", "smoke.js");

    // Give the JS thread a moment to run the dispatched eval before teardown.
    std::thread::sleep(std::time::Duration::from_millis(250));

    drop(loader);
    drop(runtime);
}

/// `app_runtime_dispatch` trampoline: schedule a Rust `extern "C"` callback onto the JS thread and
/// confirm it runs there with a live (non-null) `napi_env`. This exercises the whole seam — the
/// `Dispatchable` lambda in the shim, the fn-pointer-as-address crossing, and the `Napi::Env` →
/// `napi_env` extraction.
extern "C" fn dispatch_probe(env: babylon_native_sys::NapiEnv, ctx: usize) {
    // Fire-once: we own the boxed Sender handed to us through `ctx`.
    let tx = unsafe { Box::from_raw(ctx as *mut Sender<usize>) };
    let _ = tx.send(env);
}

#[test]
fn dispatch_runs_on_js_thread() {
    let mut runtime = app_runtime_new();
    assert!(!runtime.is_null(), "app_runtime_new returned null");

    let (tx, rx) = channel::<usize>();
    let ctx = Box::into_raw(Box::new(tx)) as usize;

    unsafe {
        app_runtime_dispatch(
            runtime.pin_mut(),
            dispatch_probe as DispatchCallback as usize,
            ctx,
        );
    }

    let env = rx
        .recv_timeout(Duration::from_secs(5))
        .expect("dispatched callback did not run within 5s");
    assert_ne!(env, 0, "napi_env handed to the dispatch callback was null");

    drop(runtime);
}

/// Construct a runtime with a custom unhandled-exception handler, then dispatch a probe to prove
/// the handler-equipped `Options` path boots and still runs work on the JS thread. (Deterministically
/// *triggering* the handler needs an uncaught JS exception, which is left to a later, script-driven
/// test; here we verify the construction seam and lambda capture compile and run.)
extern "C" fn noop_exception_handler(
    _env: babylon_native_sys::NapiEnv,
    _error: babylon_native_sys::NapiValue,
    _message: *const u8,
    _message_len: usize,
    _ctx: usize,
) {
}

/// Handler that forwards the (copied) error message back to the test thread through a boxed
/// `Sender` handed via `ctx`. The runtime keeps the handler for its whole lifetime and may invoke
/// it more than once, so — unlike the fire-once dispatch probe — we must NOT take ownership of the
/// context here; we read it by reference and leave it alive for the runtime to reuse.
extern "C" fn capturing_exception_handler(
    _env: babylon_native_sys::NapiEnv,
    _error: babylon_native_sys::NapiValue,
    message: *const u8,
    message_len: usize,
    ctx: usize,
) {
    let text = if message_len == 0 {
        String::new()
    } else {
        let bytes = unsafe { std::slice::from_raw_parts(message, message_len) };
        String::from_utf8_lossy(bytes).into_owned()
    };
    let tx = unsafe { &*(ctx as *const Sender<String>) };
    let _ = tx.send(text);
}

#[test]
fn unhandled_exception_handler_receives_error() {
    // Keep the Sender alive for the runtime's whole lifetime (the handler borrows it by ref).
    let (tx, rx) = channel::<String>();
    let tx = Box::new(tx);
    let ctx = tx.as_ref() as *const Sender<String> as usize;

    let mut runtime = unsafe {
        app_runtime_new_with_handler(
            capturing_exception_handler as UnhandledExceptionCallback as usize,
            ctx,
        )
    };
    assert!(
        !runtime.is_null(),
        "app_runtime_new_with_handler returned null"
    );

    // Evaluate JS that throws; the uncaught exception should route to our handler.
    let mut loader = script_loader_new(runtime.pin_mut());
    script_loader_eval(
        loader.pin_mut(),
        "throw new Error('bn-shim-boom');",
        "throw.js",
    );

    let message = rx
        .recv_timeout(Duration::from_secs(5))
        .expect("unhandled-exception handler was not invoked within 5s");
    assert!(
        message.contains("bn-shim-boom"),
        "handler received unexpected message: {message:?}"
    );

    drop(loader);
    drop(runtime);
    drop(tx);
}

#[test]
fn app_runtime_with_handler_boots_and_dispatches() {
    let mut runtime = unsafe {
        app_runtime_new_with_handler(
            noop_exception_handler as UnhandledExceptionCallback as usize,
            0,
        )
    };
    assert!(
        !runtime.is_null(),
        "app_runtime_new_with_handler returned null"
    );

    let (tx, rx) = channel::<usize>();
    let ctx = Box::into_raw(Box::new(tx)) as usize;
    unsafe {
        app_runtime_dispatch(
            runtime.pin_mut(),
            dispatch_probe as DispatchCallback as usize,
            ctx,
        );
    }

    let env = rx
        .recv_timeout(Duration::from_secs(5))
        .expect("dispatched callback did not run within 5s");
    assert_ne!(env, 0, "napi_env handed to the dispatch callback was null");

    drop(runtime);
}

/// Keep `script_loader_load_script` referenced so the binding is exercised for dead-code / linkage
/// purposes even though we don't have JS asset files wired up in this test yet.
#[allow(dead_code)]
fn _load_script_binding_is_linked() {
    let mut runtime = app_runtime_new();
    let mut loader = script_loader_new(runtime.pin_mut());
    script_loader_load_script(loader.pin_mut(), "file:///nonexistent.js");
}

/// Keep the Device bindings referenced so they are force-linked and their signatures stay
/// exercised. This is a *linkage/compile* check only — it is never called, because constructing a
/// real `Babylon::Graphics::Device` needs a live D3D11 device + back buffer (Babylon dereferences
/// them immediately), which this headless test can't provide. A true Device runtime test belongs
/// with the graphics-integration harness.
#[allow(dead_code)]
fn _device_bindings_are_linked() {
    unsafe {
        let mut device = device_new(0, 0, 0, 0, 1280, 720, 1);
        device_update_back_buffer(device.pin_mut(), 0, 0);
        device_update_size(device.pin_mut(), 1920, 1080);
        device_start_frame(device.pin_mut());
        device_finish_frame(device.pin_mut());
    }
}
