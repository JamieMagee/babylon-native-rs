use std::cell::RefCell;

use babylon_native_sys as sys;
use cxx::UniquePtr;
use sys::{NapiEnv, NapiValue};

use crate::{Device, ScriptLoader};

/// Owned unhandled-exception handler: a boxed closure. Boxed a *second* time in
/// [`AppRuntime`] so we can hand the shim a stable thin pointer to it as the callback context
/// (a `Box<dyn Fn>` is a fat pointer and cannot cross as a single `usize`).
type HandlerClosure = Box<dyn Fn(NapiEnv, NapiValue, &str) + Send>;

/// A fire-once closure scheduled onto the JS thread via [`AppRuntime::dispatch`].
pub(crate) type DispatchClosure = Box<dyn FnOnce(NapiEnv) + Send>;

/// Owned `console.*` sink installed by [`AppRuntime::initialize_babylon`]. Double-boxed for the
/// same reason as [`HandlerClosure`]: the inner `Box<dyn Fn>` is a fat pointer, so we keep it
/// behind another box whose thin address is the callback context handed to the shim.
type ConsoleClosure = Box<dyn Fn(&str, LogLevel) + Send>;

/// Which `console.*` method produced a log line, mirroring
/// `Babylon::Polyfills::Console::LogLevel`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogLevel {
    /// `console.log`.
    Log,
    /// `console.warn`.
    Warn,
    /// `console.error`.
    Error,
}

impl LogLevel {
    /// Map the raw `level` byte the shim forwards (0 = Log, 1 = Warn, 2 = Error). Any unknown
    /// value is treated as [`LogLevel::Log`].
    fn from_raw(level: u8) -> Self {
        match level {
            1 => LogLevel::Warn,
            2 => LogLevel::Error,
            _ => LogLevel::Log,
        }
    }
}

/// A `Babylon::AppRuntime`: owns the JavaScript thread and marshals work onto it.
///
/// The handle lives behind a [`RefCell`] so the scheduling methods ([`dispatch`](Self::dispatch),
/// [`suspend`](Self::suspend), [`resume`](Self::resume), [`script_loader`](Self::script_loader))
/// take `&self` — you can dispatch work while a [`ScriptLoader`] borrows the runtime. It is
/// intentionally `!Send`/`!Sync`: a single thread owns the runtime, and `dispatch` is the
/// sanctioned way to reach the JS thread.
pub struct AppRuntime {
    // Declared first so it drops first: dropping the runtime tears down and joins the JS thread
    // *before* `_handler` is freed, so the exception handler stays valid if it fires during
    // teardown.
    inner: RefCell<UniquePtr<sys::AppRuntime>>,
    // Kept alive for the runtime's whole lifetime; the shim holds a raw pointer into it.
    _handler: Option<Box<HandlerClosure>>,
    // The `console.*` sink installed by `initialize_babylon`, kept alive for the runtime's whole
    // lifetime (the Console polyfill holds a raw pointer into it). Set once; `RefCell` gives the
    // `&self` initializer interior mutability. Declared after `inner` so it drops after the
    // runtime's JS thread is joined.
    _console: RefCell<Option<Box<ConsoleClosure>>>,
}

impl AppRuntime {
    /// Construct a runtime with BabylonNative's default options (and default unhandled-exception
    /// handler). Spins up the JS thread immediately.
    pub fn new() -> Self {
        Self {
            inner: RefCell::new(sys::app_runtime_new()),
            _handler: None,
            _console: RefCell::new(None),
        }
    }

    /// Construct a runtime whose unhandled JS exceptions are forwarded to `f`.
    ///
    /// `f` receives the live `napi_env`, the `napi_value` of the `Napi::Error`, and a borrowed
    /// UTF-8 view of its message (valid only for the duration of the call — copy it to retain).
    /// It may be invoked many times over the runtime's lifetime and runs on the JS thread.
    pub fn with_exception_handler<F>(f: F) -> Self
    where
        F: Fn(NapiEnv, NapiValue, &str) + Send + 'static,
    {
        let boxed: HandlerClosure = Box::new(f);
        let stored: Box<HandlerClosure> = Box::new(boxed);
        let ctx = stored.as_ref() as *const HandlerClosure as usize;
        let handler = handler_trampoline as sys::UnhandledExceptionCallback as usize;
        // SAFETY: `handler` is a valid `UnhandledExceptionCallback` address, and `ctx` points at
        // `*stored`, which we keep alive in `_handler` for the runtime's whole lifetime.
        let inner = unsafe { sys::app_runtime_new_with_handler(handler, ctx) };
        Self {
            inner: RefCell::new(inner),
            _handler: Some(stored),
            _console: RefCell::new(None),
        }
    }

    /// Suspend the JavaScript thread.
    pub fn suspend(&self) {
        let mut guard = self.inner.borrow_mut();
        sys::app_runtime_suspend(guard.pin_mut());
    }

    /// Resume the JavaScript thread.
    pub fn resume(&self) {
        let mut guard = self.inner.borrow_mut();
        sys::app_runtime_resume(guard.pin_mut());
    }

    /// Initialize the standard BabylonNative polyfills + plugins and add `device` to the
    /// JavaScript environment.
    ///
    /// Runs the whole sequence on the JS thread in the canonical order (the graphics device is
    /// added first, then the polyfills — Console, Window, XMLHttpRequest, Blob, TextDecoder,
    /// Performance, Canvas — then the `NativeEngine` / `NativeOptimizations` / `NativeTracing`
    /// plugins) and **blocks** until it completes, so setup is synchronous. Call it once, after
    /// construction and before loading application scripts, while the runtime is running (not
    /// suspended).
    ///
    /// `on_console` is invoked for every `console.log` / `console.warn` / `console.error` with the
    /// message and its [`LogLevel`]. It may be called many times over the runtime's lifetime and
    /// runs on the JS thread (hence `Send`); the `&str` is borrowed for the duration of the call.
    pub fn initialize_babylon<F>(&self, device: &mut Device, on_console: F)
    where
        F: Fn(&str, LogLevel) + Send + 'static,
    {
        let boxed: ConsoleClosure = Box::new(on_console);
        let stored: Box<ConsoleClosure> = Box::new(boxed);
        let ctx = stored.as_ref() as *const ConsoleClosure as usize;
        let console_cb = console_trampoline as sys::ConsoleLogCallback as usize;
        {
            let mut guard = self.inner.borrow_mut();
            // SAFETY: `console_cb` is a valid `ConsoleLogCallback` address, and `ctx` points at
            // `*stored` — kept alive in `_console` (dropped after `inner`) for the runtime's whole
            // lifetime. The call blocks on the JS thread finishing, and we are on a different
            // thread, so there is no re-entrancy on `inner`.
            unsafe {
                sys::app_runtime_initialize_babylon(
                    guard.pin_mut(),
                    device.inner_pin_mut(),
                    console_cb,
                    ctx,
                );
            }
        }
        // Retain the sink now that the Console polyfill references it (moving the outer box does
        // not move the inner `ConsoleClosure` `ctx` points at).
        *self._console.borrow_mut() = Some(stored);
    }

    /// Schedule `f` to run once on the JS thread, handing it the live `napi_env`.
    pub fn dispatch<F>(&self, f: F)
    where
        F: FnOnce(NapiEnv) + Send + 'static,
    {
        let boxed: DispatchClosure = Box::new(f);
        // Leak ownership across the FFI boundary; the trampoline reclaims it (fire-once).
        let ctx = Box::into_raw(Box::new(boxed)) as usize;
        let callback = dispatch_trampoline as sys::DispatchCallback as usize;
        let mut guard = self.inner.borrow_mut();
        // SAFETY: `callback` is a valid fire-once `DispatchCallback`, and `ctx` is a
        // `Box<DispatchClosure>` reclaimed exactly once inside the trampoline.
        unsafe { sys::app_runtime_dispatch(guard.pin_mut(), callback, ctx) };
    }

    /// Create a [`ScriptLoader`] bound to this runtime for loading/evaluating JavaScript.
    ///
    /// The loader borrows the runtime (shared), so the runtime cannot be dropped while a loader
    /// is outstanding, but you can still [`dispatch`](Self::dispatch) concurrently.
    pub fn script_loader(&self) -> ScriptLoader<'_> {
        let mut guard = self.inner.borrow_mut();
        ScriptLoader::from_inner(sys::script_loader_new(guard.pin_mut()))
    }
}

impl Default for AppRuntime {
    fn default() -> Self {
        Self::new()
    }
}

/// Trampoline handed to the shim as [`sys::DispatchCallback`]. Reclaims the boxed closure that was
/// leaked in [`AppRuntime::dispatch`] and runs it, guarding against unwinding across the C++ ABI.
pub(crate) extern "C" fn dispatch_trampoline(env: NapiEnv, ctx: usize) {
    // SAFETY: `ctx` came from `Box::into_raw(Box<DispatchClosure>)` in `dispatch`, and the runtime
    // invokes this trampoline at most once, so reclaiming ownership here is sound.
    let closure = unsafe { Box::from_raw(ctx as *mut DispatchClosure) };
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
        closure(env);
    }));
}

/// Trampoline handed to the shim as [`sys::UnhandledExceptionCallback`]. Borrows the stored
/// handler closure and forwards the error, guarding against unwinding across the C++ ABI.
extern "C" fn handler_trampoline(
    env: NapiEnv,
    error: NapiValue,
    message: *const u8,
    message_len: usize,
    ctx: usize,
) {
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
        // SAFETY: `ctx` points at the `HandlerClosure` owned by `AppRuntime::_handler`, which
        // outlives every invocation of this trampoline.
        let closure = unsafe { &*(ctx as *const HandlerClosure) };
        let msg = if message.is_null() || message_len == 0 {
            ""
        } else {
            // SAFETY: the shim guarantees a borrowed UTF-8 view of `message_len` bytes valid for
            // the duration of this call.
            unsafe {
                std::str::from_utf8_unchecked(std::slice::from_raw_parts(message, message_len))
            }
        };
        closure(env, error, msg);
    }));
}

/// Trampoline handed to the shim as [`sys::ConsoleLogCallback`]. Borrows the stored console sink
/// and forwards the message, guarding against unwinding across the C++ ABI.
extern "C" fn console_trampoline(message: *const u8, message_len: usize, level: u8, ctx: usize) {
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
        // SAFETY: `ctx` points at the `ConsoleClosure` owned by `AppRuntime::_console`, which
        // outlives every invocation of this trampoline.
        let closure = unsafe { &*(ctx as *const ConsoleClosure) };
        let msg = if message.is_null() || message_len == 0 {
            ""
        } else {
            // SAFETY: the shim guarantees a borrowed UTF-8 view of `message_len` bytes valid for
            // the duration of this call.
            unsafe {
                std::str::from_utf8_unchecked(std::slice::from_raw_parts(message, message_len))
            }
        };
        closure(msg, LogLevel::from_raw(level));
    }));
}
