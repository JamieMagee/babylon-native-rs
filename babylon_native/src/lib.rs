//! Safe, idiomatic Rust wrapper over [`babylon_native_sys`].
//!
//! The `-sys` crate exposes a hand-written C++ shim through a `cxx::bridge`: move-only
//! `UniquePtr` handles, `Pin<&mut _>` receivers, and a scattering of `unsafe fn`s that take
//! raw pointer addresses as `usize` (D3D11 COM interfaces, Rust callback function pointers,
//! callback context blobs, `napi_env`/`napi_value`). This crate hides all of that:
//!
//! * [`AppRuntime`] owns the runtime with interior mutability, registers a Rust closure as the
//!   unhandled-exception handler, and schedules `FnOnce` closures onto the JS thread via
//!   [`AppRuntime::dispatch`] — the closures are boxed, threaded through the shim as a context
//!   address, and reclaimed inside a panic-guarded trampoline.
//! * [`ScriptLoader`] borrows the runtime for its lifetime and loads / evaluates JavaScript.
//! * [`Device`] wraps `Babylon::Graphics::Device` over host-owned D3D11 handles; its constructor
//!   and back-buffer update stay `unsafe` because the caller still supplies raw COM pointers.
//!
//! `napi_env` / `napi_value` are surfaced to closures as the opaque [`NapiEnv`] / [`NapiValue`]
//! address aliases re-exported from the `-sys` crate. The [`napi`] module turns those addresses
//! into real Node-API C-ABI calls and can register Rust closures as JavaScript globals.

pub use babylon_native_sys::{NapiEnv, NapiValue};

mod device;
pub mod napi;
mod runtime;
mod script_loader;

pub use device::Device;
pub use runtime::{AppRuntime, LogLevel};
pub use script_loader::ScriptLoader;
