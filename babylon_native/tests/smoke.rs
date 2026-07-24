//! Runtime smoke tests for the safe `babylon_native` wrapper.
//!
//! These mirror the `-sys` crate's integration tests but drive the *safe* API: they construct a
//! real `AppRuntime` (Chakra JS engine on Windows, which starts a background JS thread), evaluate
//! script via a `ScriptLoader`, schedule a closure with `dispatch`, and route a thrown JS error to
//! a closure registered with `with_exception_handler`. They spin up the real Chakra JS engine
//! (an in-box Windows component), so they run as part of the normal `cargo test` — no live GPU or
//! display is required. They pass under the default parallel harness:
//!
//! ```text
//! cargo test -p babylon_native --test smoke
//! ```

use babylon_native::{AppRuntime, NapiEnv};
use std::sync::mpsc::channel;
use std::time::Duration;

/// Construct a runtime, drive suspend/resume, then drop it (joins the JS thread). Proves the JS
/// engine starts, the safe lifecycle wrappers work, and teardown doesn't deadlock.
#[test]
fn app_runtime_lifecycle() {
    let runtime = AppRuntime::new();
    runtime.suspend();
    runtime.resume();
    drop(runtime);
}

/// Obtain a `ScriptLoader` from the runtime and evaluate a trivial script. The eval is dispatched
/// onto the JS thread asynchronously, so we just prove the borrow + eval seam runs without crashing.
#[test]
fn script_loader_eval_smoke() {
    let runtime = AppRuntime::new();
    let mut loader = runtime.script_loader();
    loader.eval("globalThis.__smoke = 1 + 1;", "smoke.js");

    // Give the JS thread a moment to run the dispatched eval before teardown.
    std::thread::sleep(Duration::from_millis(250));

    drop(loader);
    drop(runtime);
}

/// `AppRuntime::dispatch`: schedule a Rust closure onto the JS thread and confirm it runs there
/// with a live (non-null) `napi_env`. Exercises the boxed-closure trampoline end to end.
#[test]
fn dispatch_runs_on_js_thread() {
    let runtime = AppRuntime::new();

    let (tx, rx) = channel::<NapiEnv>();
    runtime.dispatch(move |env| {
        let _ = tx.send(env);
    });

    let env = rx
        .recv_timeout(Duration::from_secs(5))
        .expect("dispatched closure did not run within 5s");
    assert_ne!(env, 0, "napi_env handed to the dispatch closure was null");

    drop(runtime);
}

/// `AppRuntime::with_exception_handler`: register a closure, evaluate JS that throws, and confirm
/// the closure receives the error message. Exercises the persistent (borrow-by-ref) handler
/// trampoline plus the borrowed UTF-8 message view.
#[test]
fn exception_handler_receives_error() {
    let (tx, rx) = channel::<String>();
    let runtime = AppRuntime::with_exception_handler(move |_env, _error, message| {
        let _ = tx.send(message.to_owned());
    });

    let mut loader = runtime.script_loader();
    loader.eval("throw new Error('bn-shim-boom');", "throw.js");

    let message = rx
        .recv_timeout(Duration::from_secs(5))
        .expect("exception handler closure was not invoked within 5s");
    assert!(
        message.contains("bn-shim-boom"),
        "handler received unexpected message: {message:?}"
    );

    drop(loader);
    drop(runtime);
}

/// Prove `dispatch` works alongside a registered exception handler (the handler-equipped
/// construction path still boots and runs work on the JS thread).
#[test]
fn dispatch_with_exception_handler() {
    let runtime = AppRuntime::with_exception_handler(|_env, _error, _message| {});

    let (tx, rx) = channel::<NapiEnv>();
    runtime.dispatch(move |env| {
        let _ = tx.send(env);
    });

    let env = rx
        .recv_timeout(Duration::from_secs(5))
        .expect("dispatched closure did not run within 5s");
    assert_ne!(env, 0, "napi_env handed to the dispatch closure was null");

    drop(runtime);
}
