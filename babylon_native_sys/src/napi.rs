//! Raw Node-API (N-API) **C ABI** declarations (`napi_*`).
//!
//! BabylonNative's `jsRuntimeHost` compiles the Node-API implementation for the Chakra engine
//! (`js_native_api_chakra.cc`) into `napi.lib`, which `build.rs` already links — it links every
//! static archive under the CMake `install/lib` tree. The C entry points have C linkage
//! (undecorated names, verified with `dumpbin /symbols napi.lib`), so these hand-written
//! `extern "C"` declarations resolve directly against that archive with no extra link wiring.
//!
//! This is a deliberately minimal, `napi-sys`-style surface: only the handful of `napi_*`
//! functions and types typical JS globals need — object / number / boolean / string /
//! typed-array marshaling, function registration, callback-info access, and error throwing. We do
//! **not** pull in the napi-rs framework (the `napi` crate / `#[napi]` macros), which targets
//! Node-hosted addons rather than an embedded JSI runtime.
//!
//! Items keep their C names (hence the crate-level `non_camel_case_types` allow) so they read 1:1
//! against `js_native_api.h` / `js_native_api_types.h`. On the x64 / arm64 Windows targets we
//! support, `NAPI_CDECL` (`__cdecl`) is the sole calling convention, so `extern "C"` matches it.

use std::ffi::{c_char, c_void};

/// Incomplete struct behind the opaque `napi_env` typedef (bindgen-style: a zero-sized private
/// field makes it un-constructible and FFI-opaque).
#[repr(C)]
pub struct napi_env__ {
    _private: [u8; 0],
}
/// Per-JS-thread environment handle (`napi_env`). Same address the `Dispatch` shim hands Rust as
/// [`crate::NapiEnv`] — cast that `usize` to this pointer to make `napi_*` calls.
pub type napi_env = *mut napi_env__;

/// Incomplete struct behind the opaque `napi_value` typedef.
#[repr(C)]
pub struct napi_value__ {
    _private: [u8; 0],
}
/// A handle to a JavaScript value (`napi_value`).
pub type napi_value = *mut napi_value__;

/// Incomplete struct behind the opaque `napi_callback_info` typedef.
#[repr(C)]
pub struct napi_callback_info__ {
    _private: [u8; 0],
}
/// Opaque per-call info handle passed to a [`napi_callback`] (`napi_callback_info`).
pub type napi_callback_info = *mut napi_callback_info__;

/// Native callback backing a JS function created with [`napi_create_function`]. Nullable, matching
/// the C function-pointer typedef.
pub type napi_callback =
    Option<unsafe extern "C" fn(env: napi_env, info: napi_callback_info) -> napi_value>;

/// Optional finalizer for external / buffer data (`napi_finalize`). Declared for completeness of
/// the callback surface; not yet used.
pub type napi_finalize = Option<
    unsafe extern "C" fn(env: napi_env, finalize_data: *mut c_void, finalize_hint: *mut c_void),
>;

/// `napi_status` — result code returned by every `napi_*` call. Variants are in the exact order of
/// `js_native_api_types.h`, so [`napi_ok`](napi_status::napi_ok) is 0. The Node-API implementation
/// only ever returns these defined codes.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum napi_status {
    napi_ok,
    napi_invalid_arg,
    napi_object_expected,
    napi_string_expected,
    napi_name_expected,
    napi_function_expected,
    napi_number_expected,
    napi_boolean_expected,
    napi_array_expected,
    napi_generic_failure,
    napi_pending_exception,
    napi_cancelled,
    napi_escape_called_twice,
    napi_handle_scope_mismatch,
    napi_callback_scope_mismatch,
    napi_queue_full,
    napi_closing,
    napi_bigint_expected,
    napi_date_expected,
    napi_arraybuffer_expected,
    napi_detachable_arraybuffer_expected,
    napi_would_deadlock,
    napi_no_external_buffers_allowed,
    napi_cannot_run_js,
}

/// `napi_valuetype` — the JS type of a value as reported by [`napi_typeof`].
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum napi_valuetype {
    napi_undefined,
    napi_null,
    napi_boolean,
    napi_number,
    napi_string,
    napi_symbol,
    napi_object,
    napi_function,
    napi_external,
    napi_bigint,
}

/// `napi_typedarray_type` — element type selector for [`napi_create_typedarray`] /
/// [`napi_get_typedarray_info`].
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum napi_typedarray_type {
    napi_int8_array,
    napi_uint8_array,
    napi_uint8_clamped_array,
    napi_int16_array,
    napi_uint16_array,
    napi_int32_array,
    napi_uint32_array,
    napi_float32_array,
    napi_float64_array,
    napi_bigint64_array,
    napi_biguint64_array,
}

unsafe extern "C" {
    // --- Globals / value factories ---
    pub fn napi_get_undefined(env: napi_env, result: *mut napi_value) -> napi_status;
    pub fn napi_get_global(env: napi_env, result: *mut napi_value) -> napi_status;
    pub fn napi_get_boolean(env: napi_env, value: bool, result: *mut napi_value) -> napi_status;
    pub fn napi_create_object(env: napi_env, result: *mut napi_value) -> napi_status;
    pub fn napi_create_double(env: napi_env, value: f64, result: *mut napi_value) -> napi_status;
    pub fn napi_create_string_utf8(
        env: napi_env,
        s: *const c_char,
        length: usize,
        result: *mut napi_value,
    ) -> napi_status;
    pub fn napi_create_array_with_length(
        env: napi_env,
        length: usize,
        result: *mut napi_value,
    ) -> napi_status;

    // --- Function registration ---
    pub fn napi_create_function(
        env: napi_env,
        utf8name: *const c_char,
        length: usize,
        cb: napi_callback,
        data: *mut c_void,
        result: *mut napi_value,
    ) -> napi_status;

    // --- Property / element access ---
    pub fn napi_set_named_property(
        env: napi_env,
        object: napi_value,
        utf8name: *const c_char,
        value: napi_value,
    ) -> napi_status;
    pub fn napi_get_named_property(
        env: napi_env,
        object: napi_value,
        utf8name: *const c_char,
        result: *mut napi_value,
    ) -> napi_status;
    pub fn napi_set_element(
        env: napi_env,
        object: napi_value,
        index: u32,
        value: napi_value,
    ) -> napi_status;
    pub fn napi_get_element(
        env: napi_env,
        object: napi_value,
        index: u32,
        result: *mut napi_value,
    ) -> napi_status;

    // --- Value readers ---
    pub fn napi_typeof(
        env: napi_env,
        value: napi_value,
        result: *mut napi_valuetype,
    ) -> napi_status;
    pub fn napi_get_value_double(env: napi_env, value: napi_value, result: *mut f64)
    -> napi_status;
    pub fn napi_get_value_bool(env: napi_env, value: napi_value, result: *mut bool) -> napi_status;
    pub fn napi_get_value_string_utf8(
        env: napi_env,
        value: napi_value,
        buf: *mut c_char,
        bufsize: usize,
        result: *mut usize,
    ) -> napi_status;

    // --- Callback info ---
    pub fn napi_get_cb_info(
        env: napi_env,
        cbinfo: napi_callback_info,
        argc: *mut usize,
        argv: *mut napi_value,
        this_arg: *mut napi_value,
        data: *mut *mut c_void,
    ) -> napi_status;

    // --- Function invocation (native -> JS) ---
    pub fn napi_call_function(
        env: napi_env,
        recv: napi_value,
        func: napi_value,
        argc: usize,
        argv: *const napi_value,
        result: *mut napi_value,
    ) -> napi_status;

    // --- Typed arrays ---
    pub fn napi_create_arraybuffer(
        env: napi_env,
        byte_length: usize,
        data: *mut *mut c_void,
        result: *mut napi_value,
    ) -> napi_status;
    pub fn napi_create_typedarray(
        env: napi_env,
        ty: napi_typedarray_type,
        length: usize,
        arraybuffer: napi_value,
        byte_offset: usize,
        result: *mut napi_value,
    ) -> napi_status;
    pub fn napi_get_typedarray_info(
        env: napi_env,
        typedarray: napi_value,
        ty: *mut napi_typedarray_type,
        length: *mut usize,
        data: *mut *mut c_void,
        arraybuffer: *mut napi_value,
        byte_offset: *mut usize,
    ) -> napi_status;

    // --- Errors ---
    pub fn napi_create_error(
        env: napi_env,
        code: napi_value,
        msg: napi_value,
        result: *mut napi_value,
    ) -> napi_status;
    pub fn napi_throw(env: napi_env, error: napi_value) -> napi_status;
}
