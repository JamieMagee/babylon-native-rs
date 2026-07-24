//! Node-API (`napi_*`) access for registering Rust-backed JavaScript globals.
//!
//! A native application can expose functions to its JS scene — the C++ node-addon-api registers
//! them through the templated `Napi::` header; from Rust we drive the same registration through
//! the Node-API **C ABI** re-exported here from [`babylon_native_sys::napi`].
//!
//! [`register_global_function`] is the low-level primitive: it binds a Rust closure to a named
//! `globalThis` function via a monomorphized, panic-guarded trampoline. The closure receives the
//! raw [`napi_env`] / [`napi_callback_info`] and returns a [`napi_value`].
//!
//! [`Env`] and [`Args`] layer ergonomic, panic-safe marshaling over those raw handles — value
//! builders (numbers, booleans, strings, objects, arrays, typed arrays) and argument readers
//! (numbers, booleans, strings, `Float32Array` / `Uint8Array`) — so a native function body reads
//! like its C++ `Napi::` counterpart.

use std::ffi::{CString, c_char, c_void};

pub use babylon_native_sys::napi::*;

/// Register `f` as a function named `name` on `env`'s `globalThis`.
///
/// The closure is boxed and **leaked**: the JS function it backs can be invoked at any point until
/// the runtime is torn down, so its storage must live for the rest of the runtime's life. It is
/// invoked on the JS thread with the raw `env` and `napi_callback_info` and returns the
/// `napi_value` result. If it panics, the trampoline swallows the unwind and returns `undefined`
/// (never unwinding across the JS engine's C stack frame).
///
/// # Safety
/// `env` must be a live `napi_env` for the current JS thread — e.g. the one handed to an
/// [`AppRuntime::dispatch`](crate::AppRuntime::dispatch) closure — and this must be called on that
/// JS thread.
pub unsafe fn register_global_function<F>(env: napi_env, name: &str, f: F)
where
    F: Fn(napi_env, napi_callback_info) -> napi_value + 'static,
{
    // Leaked on purpose (see doc comment): the pointer becomes the napi function's `data`, read
    // back inside `call_trampoline` on every call.
    let data = Box::into_raw(Box::new(f)) as *mut c_void;
    let cname = CString::new(name).expect("JS function name must not contain a NUL byte");

    // SAFETY: `env` is a live napi_env on this JS thread (caller contract). `cname` outlives both
    // calls that read it. `data` points at the leaked `F`. `call_trampoline::<F>` matches the
    // `napi_callback` ABI and recovers exactly this `F` from `data`.
    unsafe {
        let mut func: napi_value = std::ptr::null_mut();
        let status = napi_create_function(
            env,
            cname.as_ptr(),
            name.len(),
            Some(call_trampoline::<F>),
            data,
            &mut func,
        );
        assert_eq!(
            status,
            napi_status::napi_ok,
            "napi_create_function({name}) failed"
        );

        let mut global: napi_value = std::ptr::null_mut();
        let status = napi_get_global(env, &mut global);
        assert_eq!(status, napi_status::napi_ok, "napi_get_global failed");

        let status = napi_set_named_property(env, global, cname.as_ptr(), func);
        assert_eq!(
            status,
            napi_status::napi_ok,
            "napi_set_named_property({name}) failed"
        );
    }
}

/// Look up a function named `name` on `env`'s `globalThis` and call it with `args`, returning its
/// result handle.
///
/// This is the native → JS direction (the inverse of [`register_global_function`]): a native host
/// can drive each frame by invoking JS-side entry points (e.g. a `startup` / `renderFrame` global)
/// rather than letting JS self-drive a render loop. `recv` (`this`) is `globalThis`.
///
/// Returns the call's result, or `undefined` if the lookup / call did not succeed (for example if
/// the JS function threw, leaving a pending exception on `env`).
///
/// # Safety
/// `env` must be a live `napi_env` for the current JS thread, `name` must resolve to a callable
/// global, and every handle in `args` must belong to `env`'s current scope.
pub unsafe fn call_global_function(env: napi_env, name: &str, args: &[napi_value]) -> napi_value {
    let cname = CString::new(name).expect("JS function name must not contain a NUL byte");

    // SAFETY: caller guarantees `env` is live on this JS thread; the out-handles are written by
    // the runtime and `args` outlives the synchronous call.
    unsafe {
        let mut undefined: napi_value = std::ptr::null_mut();
        napi_get_undefined(env, &mut undefined);

        let mut global: napi_value = std::ptr::null_mut();
        if napi_get_global(env, &mut global) != napi_status::napi_ok {
            return undefined;
        }

        let mut func: napi_value = std::ptr::null_mut();
        if napi_get_named_property(env, global, cname.as_ptr(), &mut func) != napi_status::napi_ok {
            return undefined;
        }

        // Guard against calling a value that isn't callable (e.g. the global has not been defined
        // yet): the underlying engine may fast-fail rather than return an error.
        let mut ty = napi_valuetype::napi_undefined;
        if napi_typeof(env, func, &mut ty) != napi_status::napi_ok
            || ty != napi_valuetype::napi_function
        {
            return undefined;
        }

        let argv = if args.is_empty() {
            std::ptr::null()
        } else {
            args.as_ptr()
        };
        let mut result: napi_value = std::ptr::null_mut();
        if napi_call_function(env, global, func, args.len(), argv, &mut result)
            != napi_status::napi_ok
        {
            return undefined;
        }
        result
    }
}

/// Monomorphized `napi_callback` trampoline for a closure of type `F`. Recovers the closure from
/// the callback's `data` pointer (set in [`register_global_function`]) and invokes it under
/// [`catch_unwind`](std::panic::catch_unwind), returning `undefined` if it panics so no unwind
/// crosses the C ABI.
unsafe extern "C" fn call_trampoline<F>(env: napi_env, info: napi_callback_info) -> napi_value
where
    F: Fn(napi_env, napi_callback_info) -> napi_value,
{
    let mut data: *mut c_void = std::ptr::null_mut();
    // SAFETY: `info` is the live callback-info for this call; we only read the `data` pointer.
    unsafe {
        napi_get_cb_info(
            env,
            info,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &mut data,
        );
    }

    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        // SAFETY: `data` is the pointer to the leaked `F` stored in `register_global_function`,
        // which lives for the runtime's whole lifetime and is only ever touched on this JS thread.
        let f = unsafe { &*(data as *const F) };
        f(env, info)
    }));

    match result {
        Ok(value) => value,
        Err(_) => {
            let mut undefined: napi_value = std::ptr::null_mut();
            // SAFETY: `env` is live; writing the undefined handle out is sound.
            unsafe {
                napi_get_undefined(env, &mut undefined);
            }
            undefined
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Typed marshaling helpers
// ---------------------------------------------------------------------------------------------
//
// Native JS globals tend to boil down to a few marshaling shapes: read a handful of numeric /
// boolean / string / typed-array arguments (JS -> Rust), and return either a `boolean`, an
// `undefined` sentinel (consume-once getters with "nothing pending"), or a plain object of named
// number / boolean / string fields — some of which nest a JS `Array` of numbers or a `Uint8Array`
// buffer. `Env` (builders) and `Args` (readers) cover those shapes so a native body reads like its
// C++ `Napi::` original, while staying panic-safe: every reader returns `Option` (out-of-range
// index / wrong type / engine error all yield `None`) instead of panicking.

/// Ergonomic, `Copy` wrapper around a live [`napi_env`] for **building** JavaScript values from
/// Rust (the Rust → JS direction of a native function body). Obtain one inside a
/// [`register_global_function`] closure via [`Env::from_raw`].
#[derive(Clone, Copy)]
pub struct Env {
    raw: napi_env,
}

impl Env {
    /// Wrap a raw `napi_env`.
    ///
    /// # Safety
    /// `raw` must be a live `napi_env` for the current JS thread (e.g. the `env` handed to a
    /// [`register_global_function`] closure), and every value built through the returned `Env`
    /// must be used only on that thread while the env is alive.
    #[must_use]
    pub unsafe fn from_raw(raw: napi_env) -> Self {
        Self { raw }
    }

    /// The wrapped raw `napi_env`.
    #[must_use]
    pub fn as_raw(self) -> napi_env {
        self.raw
    }

    /// The `undefined` value — used as the "nothing pending" return of consume-once getters.
    #[must_use]
    pub fn undefined(self) -> napi_value {
        let mut out: napi_value = std::ptr::null_mut();
        // SAFETY: `self.raw` is live per the `from_raw` contract; `out` is a valid out-pointer.
        unsafe { napi_get_undefined(self.raw, &mut out) };
        out
    }

    /// A JS `Number` from an `f64`.
    #[must_use]
    pub fn number(self, value: f64) -> napi_value {
        let mut out: napi_value = std::ptr::null_mut();
        // SAFETY: live env; valid out-pointer.
        unsafe { napi_create_double(self.raw, value, &mut out) };
        out
    }

    /// A JS `Boolean`.
    #[must_use]
    pub fn boolean(self, value: bool) -> napi_value {
        let mut out: napi_value = std::ptr::null_mut();
        // SAFETY: live env; valid out-pointer.
        unsafe { napi_get_boolean(self.raw, value, &mut out) };
        out
    }

    /// A JS `String` from a Rust `&str` (UTF-8, length-delimited — embedded NULs are fine).
    #[must_use]
    pub fn string(self, s: &str) -> napi_value {
        let mut out: napi_value = std::ptr::null_mut();
        // SAFETY: live env; `s`'s bytes are valid for `s.len()`; valid out-pointer.
        unsafe {
            napi_create_string_utf8(self.raw, s.as_ptr() as *const c_char, s.len(), &mut out)
        };
        out
    }

    /// Start building a plain JS object; chain [`Object::number`] / [`Object::boolean`] /
    /// [`Object::string`] / [`Object::set`] and finish with [`Object::build`].
    #[must_use]
    pub fn object(self) -> Object {
        let mut value: napi_value = std::ptr::null_mut();
        // SAFETY: live env; valid out-pointer.
        unsafe { napi_create_object(self.raw, &mut value) };
        Object { env: self, value }
    }

    /// A JS `Array` holding the given element handles, in order.
    #[must_use]
    pub fn array(self, items: &[napi_value]) -> napi_value {
        let mut out: napi_value = std::ptr::null_mut();
        // SAFETY: live env; valid out-pointer; indices are in `[0, items.len())`.
        unsafe {
            napi_create_array_with_length(self.raw, items.len(), &mut out);
            for (i, &item) in items.iter().enumerate() {
                napi_set_element(self.raw, out, i as u32, item);
            }
        }
        out
    }

    /// A JS `Float32Array` whose contents are copied from `data`.
    #[must_use]
    pub fn float32_array(self, data: &[f32]) -> napi_value {
        // SAFETY: live env; the backing store returned by `napi_create_arraybuffer` is `len * 4`
        // bytes, exactly matching the `f32` slice we copy into it.
        unsafe {
            self.typed_array(
                napi_typedarray_type::napi_float32_array,
                data.len(),
                |dst| {
                    std::ptr::copy_nonoverlapping(data.as_ptr(), dst as *mut f32, data.len());
                },
            )
        }
    }

    /// A JS `Uint8Array` whose contents are copied from `data` (e.g. a decoded pixel buffer).
    #[must_use]
    pub fn uint8_array(self, data: &[u8]) -> napi_value {
        // SAFETY: live env; the backing store is `data.len()` bytes, matching the copy below.
        unsafe {
            self.typed_array(napi_typedarray_type::napi_uint8_array, data.len(), |dst| {
                std::ptr::copy_nonoverlapping(data.as_ptr(), dst as *mut u8, data.len());
            })
        }
    }

    /// Allocate an ArrayBuffer + typed-array view of `length` elements of `ty`, letting `fill`
    /// populate the backing store. `byte_length` is derived from `ty`'s element size.
    ///
    /// # Safety
    /// `fill` must write only within the first `length` elements of the pointer it receives.
    unsafe fn typed_array(
        self,
        ty: napi_typedarray_type,
        length: usize,
        fill: impl FnOnce(*mut c_void),
    ) -> napi_value {
        let elem_size = match ty {
            napi_typedarray_type::napi_uint8_array
            | napi_typedarray_type::napi_uint8_clamped_array
            | napi_typedarray_type::napi_int8_array => 1,
            napi_typedarray_type::napi_int16_array | napi_typedarray_type::napi_uint16_array => 2,
            napi_typedarray_type::napi_float32_array
            | napi_typedarray_type::napi_int32_array
            | napi_typedarray_type::napi_uint32_array => 4,
            _ => 8,
        };
        // SAFETY: caller contract on `fill`; out-pointers are valid; `data` addresses at least
        // `length * elem_size` bytes.
        unsafe {
            let mut data: *mut c_void = std::ptr::null_mut();
            let mut ab: napi_value = std::ptr::null_mut();
            napi_create_arraybuffer(self.raw, length * elem_size, &mut data, &mut ab);
            fill(data);
            let mut out: napi_value = std::ptr::null_mut();
            napi_create_typedarray(self.raw, ty, length, ab, 0, &mut out);
            out
        }
    }
}

/// Builder for a plain JS object, returned by [`Env::object`]. Setters chain by value; finish with
/// [`build`](Object::build) to get the `napi_value`.
pub struct Object {
    env: Env,
    value: napi_value,
}

impl Object {
    /// Set `self[name] = <number>`.
    #[must_use]
    pub fn number(self, name: &str, value: f64) -> Self {
        let v = self.env.number(value);
        self.set(name, v)
    }

    /// Set `self[name] = <boolean>`.
    #[must_use]
    pub fn boolean(self, name: &str, value: bool) -> Self {
        let v = self.env.boolean(value);
        self.set(name, v)
    }

    /// Set `self[name] = <string>`.
    #[must_use]
    pub fn string(self, name: &str, value: &str) -> Self {
        let v = self.env.string(value);
        self.set(name, v)
    }

    /// Set `self[name] = value` for an already-built handle (array, typed array, nested object).
    /// A `name` containing a NUL byte is silently ignored.
    #[must_use]
    // `napi_value` is an opaque JS-handle typedef, not a pointer Rust ever dereferences; the value
    // is only forwarded to the engine, so this builder stays safe-to-call.
    #[allow(clippy::not_unsafe_ptr_arg_deref)]
    pub fn set(self, name: &str, value: napi_value) -> Self {
        if let Ok(cname) = CString::new(name) {
            // SAFETY: live env; `self.value` is the object under construction; `cname` is a valid
            // NUL-terminated name; `value` belongs to this env.
            unsafe {
                napi_set_named_property(self.env.raw, self.value, cname.as_ptr(), value);
            }
        }
        self
    }

    /// Finish building and return the object handle.
    #[must_use]
    pub fn build(self) -> napi_value {
        self.value
    }
}

/// Reader over a native call's arguments (the JS → Rust direction), returned by [`Env::args`]. It
/// snapshots up to `max` positional arguments plus `this`; every accessor is bounds- and
/// type-checked, returning `None` rather than panicking on a missing or mistyped argument.
pub struct Args {
    env: Env,
    this: napi_value,
    argv: Vec<napi_value>,
}

impl Env {
    /// Read this call's arguments (at most `max` positional) and `this` from `info`.
    ///
    /// # Safety
    /// `info` must be the live `napi_callback_info` for the current call on this env's JS thread.
    #[must_use]
    pub unsafe fn args(self, info: napi_callback_info, max: usize) -> Args {
        let mut argc = max;
        let mut argv: Vec<napi_value> = vec![std::ptr::null_mut(); max];
        let mut this: napi_value = std::ptr::null_mut();
        // SAFETY: `info` is live per the caller contract; `argv` has room for `max` handles and
        // `argc` is updated to the real count (never above `max`).
        unsafe {
            napi_get_cb_info(
                self.raw,
                info,
                &mut argc,
                argv.as_mut_ptr(),
                &mut this,
                std::ptr::null_mut(),
            );
        }
        argv.truncate(argc.min(max));
        Args {
            env: self,
            this,
            argv,
        }
    }
}

impl Args {
    /// Number of positional arguments actually supplied (capped at the `max` requested).
    #[must_use]
    pub fn len(&self) -> usize {
        self.argv.len()
    }

    /// Whether no positional arguments were supplied.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.argv.is_empty()
    }

    /// The call's `this` receiver.
    #[must_use]
    pub fn this(&self) -> napi_value {
        self.this
    }

    /// The raw handle at position `i`, if supplied.
    #[must_use]
    pub fn raw(&self, i: usize) -> Option<napi_value> {
        self.argv.get(i).copied()
    }

    /// The JS type of argument `i`, if supplied.
    #[must_use]
    pub fn value_type(&self, i: usize) -> Option<napi_valuetype> {
        let value = self.raw(i)?;
        let mut ty = napi_valuetype::napi_undefined;
        // SAFETY: live env; `value` is a handle from this call.
        let status = unsafe { napi_typeof(self.env.raw, value, &mut ty) };
        (status == napi_status::napi_ok).then_some(ty)
    }

    /// Argument `i` as an `f64`, if it is a supplied `Number`.
    #[must_use]
    pub fn f64(&self, i: usize) -> Option<f64> {
        let value = self.raw(i)?;
        let mut out = 0.0f64;
        // SAFETY: live env; `value` is a handle from this call.
        let status = unsafe { napi_get_value_double(self.env.raw, value, &mut out) };
        (status == napi_status::napi_ok).then_some(out)
    }

    /// Argument `i` as an `f32` (reads the JS `Number`, then narrows).
    #[must_use]
    pub fn f32(&self, i: usize) -> Option<f32> {
        self.f64(i).map(|v| v as f32)
    }

    /// Argument `i` as an `i32` (reads the JS `Number`, then truncates toward zero — matching
    /// `Napi::Number::Int32Value`).
    #[must_use]
    pub fn i32(&self, i: usize) -> Option<i32> {
        self.f64(i).map(|v| v as i32)
    }

    /// Argument `i` as a `bool`, if it is a supplied `Boolean`.
    #[must_use]
    pub fn bool(&self, i: usize) -> Option<bool> {
        let value = self.raw(i)?;
        let mut out = false;
        // SAFETY: live env; `value` is a handle from this call.
        let status = unsafe { napi_get_value_bool(self.env.raw, value, &mut out) };
        (status == napi_status::napi_ok).then_some(out)
    }

    /// Argument `i` as an owned `String`, if it is a supplied `String`.
    #[must_use]
    pub fn string(&self, i: usize) -> Option<String> {
        let value = self.raw(i)?;
        // SAFETY: live env; `value` is a handle from this call. First call (null buffer) measures
        // the UTF-8 byte length; second fills a buffer of exactly that size.
        unsafe {
            let mut len = 0usize;
            if napi_get_value_string_utf8(self.env.raw, value, std::ptr::null_mut(), 0, &mut len)
                != napi_status::napi_ok
            {
                return None;
            }
            let mut buf = vec![0u8; len + 1];
            let mut written = 0usize;
            if napi_get_value_string_utf8(
                self.env.raw,
                value,
                buf.as_mut_ptr() as *mut c_char,
                buf.len(),
                &mut written,
            ) != napi_status::napi_ok
            {
                return None;
            }
            buf.truncate(written);
            String::from_utf8(buf).ok()
        }
    }

    /// Borrow argument `i` as a `Float32Array` for the duration of `f`, passing its elements as a
    /// slice. Returns `None` if `i` is missing or is not a `Float32Array`. Zero-copy: the slice
    /// aliases the JS backing store, valid only within `f`.
    #[must_use]
    pub fn with_f32_slice<R>(&self, i: usize, f: impl FnOnce(&[f32]) -> R) -> Option<R> {
        self.with_typed_slice(i, napi_typedarray_type::napi_float32_array, |ptr, len| {
            // SAFETY: `ptr`/`len` describe the typed array's live backing store for `len` f32s.
            let slice = unsafe { std::slice::from_raw_parts(ptr as *const f32, len) };
            f(slice)
        })
    }

    /// Borrow argument `i` as a `Uint8Array` for the duration of `f`. Returns `None` if `i` is
    /// missing or is not a `Uint8Array`. Zero-copy (see [`with_f32_slice`](Args::with_f32_slice)).
    #[must_use]
    pub fn with_u8_slice<R>(&self, i: usize, f: impl FnOnce(&[u8]) -> R) -> Option<R> {
        self.with_typed_slice(i, napi_typedarray_type::napi_uint8_array, |ptr, len| {
            // SAFETY: `ptr`/`len` describe the typed array's live backing store for `len` bytes.
            let slice = unsafe { std::slice::from_raw_parts(ptr as *const u8, len) };
            f(slice)
        })
    }

    /// Copy argument `i` (a `Float32Array`) into an owned `Vec<f32>`, if present and typed.
    #[must_use]
    pub fn f32_vec(&self, i: usize) -> Option<Vec<f32>> {
        self.with_f32_slice(i, <[f32]>::to_vec)
    }

    /// Copy argument `i` (a `Uint8Array`) into an owned `Vec<u8>`, if present and typed.
    #[must_use]
    pub fn u8_vec(&self, i: usize) -> Option<Vec<u8>> {
        self.with_u8_slice(i, <[u8]>::to_vec)
    }

    /// Shared typed-array reader: verifies argument `i` is a typed array of exactly `want`, then
    /// hands its backing pointer + element length to `f`.
    fn with_typed_slice<R>(
        &self,
        i: usize,
        want: napi_typedarray_type,
        f: impl FnOnce(*mut c_void, usize) -> R,
    ) -> Option<R> {
        let value = self.raw(i)?;
        let mut ty = napi_typedarray_type::napi_float32_array;
        let mut len = 0usize;
        let mut data: *mut c_void = std::ptr::null_mut();
        let mut arraybuffer: napi_value = std::ptr::null_mut();
        let mut byte_offset = 0usize;
        // SAFETY: live env; `value` is a handle from this call. On non-`ok` the out-params are
        // unspecified but we bail before using them.
        let status = unsafe {
            napi_get_typedarray_info(
                self.env.raw,
                value,
                &mut ty,
                &mut len,
                &mut data,
                &mut arraybuffer,
                &mut byte_offset,
            )
        };
        if status != napi_status::napi_ok || ty != want {
            return None;
        }
        Some(f(data, len))
    }
}
