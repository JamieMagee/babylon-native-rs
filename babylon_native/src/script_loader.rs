use std::marker::PhantomData;

use babylon_native_sys as sys;
use cxx::UniquePtr;
use sys::NapiEnv;

use crate::AppRuntime;
use crate::runtime::{DispatchClosure, dispatch_trampoline};

/// Loads and evaluates JavaScript on an [`AppRuntime`]'s JS thread.
///
/// A `ScriptLoader` borrows its runtime for `'rt` (a shared borrow), so the runtime outlives the
/// loader while still allowing concurrent [`AppRuntime::dispatch`] calls. Obtain one via
/// [`AppRuntime::script_loader`].
pub struct ScriptLoader<'rt> {
    inner: UniquePtr<sys::ScriptLoader>,
    _rt: PhantomData<&'rt AppRuntime>,
}

impl<'rt> ScriptLoader<'rt> {
    pub(crate) fn from_inner(inner: UniquePtr<sys::ScriptLoader>) -> Self {
        Self {
            inner,
            _rt: PhantomData,
        }
    }

    /// Load and evaluate the script at `url` (a `file://` URL) on the JS thread.
    pub fn load_script(&mut self, url: &str) {
        sys::script_loader_load_script(self.inner.pin_mut(), url);
    }

    /// Evaluate `source` on the JS thread, attributing it to `url` for diagnostics.
    pub fn eval(&mut self, source: &str, url: &str) {
        sys::script_loader_eval(self.inner.pin_mut(), source, url);
    }

    /// Schedule `f` to run once on the JS thread **after** every script queued on this loader has
    /// finished evaluating.
    ///
    /// This differs from [`AppRuntime::dispatch`], which schedules onto the runtime's general queue
    /// and can therefore run *before* pending [`load_script`](Self::load_script) /
    /// [`eval`](Self::eval) work completes. Use this when the closure must observe globals that the
    /// loaded scripts define (e.g. calling a JS entry point the scene script installs).
    pub fn dispatch<F>(&mut self, f: F)
    where
        F: FnOnce(NapiEnv) + Send + 'static,
    {
        let boxed: DispatchClosure = Box::new(f);
        // Leak ownership across the FFI boundary; `dispatch_trampoline` reclaims it (fire-once).
        let ctx = Box::into_raw(Box::new(boxed)) as usize;
        let callback = dispatch_trampoline as sys::DispatchCallback as usize;
        // SAFETY: `callback` is a valid fire-once `DispatchCallback`, and `ctx` is a
        // `Box<DispatchClosure>` reclaimed exactly once inside the trampoline.
        unsafe { sys::script_loader_dispatch(self.inner.pin_mut(), callback, ctx) };
    }
}
