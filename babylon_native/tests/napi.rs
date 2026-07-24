//! End-to-end proof of the Node-API **C ABI** bridge: register a Rust-backed global function,
//! call it from evaluated JavaScript, and marshal values in both directions.
//!
//! The Rust function `rustRoundTrip(Float32Array)` reads its typed-array argument (JS -> Rust),
//! sums it, and returns an object mixing a number, a boolean, a string, and a freshly-built
//! `Float32Array` whose elements are the input doubled (Rust -> JS). The JS side calls it, reads
//! every field back, and reports them through the Console polyfill; the test asserts the values.
//! This exercises `napi_get_cb_info`, `napi_get_typedarray_info`, `napi_create_object`,
//! `napi_create_double`, `napi_get_boolean`, `napi_create_string_utf8`, `napi_create_arraybuffer`,
//! `napi_create_typedarray`, and `napi_set_named_property`. Runs headless under `cargo test`
//! (WARP + Chakra):
//!
//! ```text
//! cargo test -p babylon_native --test napi
//! ```

use std::ffi::c_void;
use std::sync::mpsc::channel;
use std::time::{Duration, Instant};

use babylon_native::napi::{
    napi_callback_info, napi_create_arraybuffer, napi_create_double, napi_create_object,
    napi_create_string_utf8, napi_create_typedarray, napi_env, napi_get_boolean, napi_get_cb_info,
    napi_get_typedarray_info, napi_set_named_property, napi_status, napi_typedarray_type,
    napi_value, register_global_function,
};
use babylon_native::{AppRuntime, Device, LogLevel};
use windows::Win32::Foundation::HWND;

mod common;
use common::D3d11;

/// Set `object[name] = value` (name from a C string literal, e.g. `c"sum"`).
///
/// # Safety
/// `env` must be live on the current JS thread; `object` / `value` valid handles.
unsafe fn set(env: napi_env, object: napi_value, name: &std::ffi::CStr, value: napi_value) {
    // SAFETY: forwarded to the caller's contract.
    let status = unsafe { napi_set_named_property(env, object, name.as_ptr(), value) };
    assert_eq!(status, napi_status::napi_ok, "set_named_property failed");
}

/// The native body of `rustRoundTrip(Float32Array)`. Reads the input typed array, and returns
/// `{ sum, count, ok, name, echo }` where `echo` is a new `Float32Array` of the doubled inputs.
///
/// # Safety
/// Invoked by the trampoline with a live `env` and this call's `info`.
unsafe fn round_trip(env: napi_env, info: napi_callback_info) -> napi_value {
    unsafe {
        // Read arg0 (the Float32Array).
        let mut argc: usize = 1;
        let mut argv: [napi_value; 1] = [std::ptr::null_mut(); 1];
        let status = napi_get_cb_info(
            env,
            info,
            &mut argc,
            argv.as_mut_ptr(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        );
        assert_eq!(status, napi_status::napi_ok, "get_cb_info failed");
        assert_eq!(argc, 1, "expected exactly one argument");

        // Inspect the typed array: element type, length, and a pointer to its backing store.
        let mut ty = napi_typedarray_type::napi_float32_array;
        let mut len: usize = 0;
        let mut data: *mut c_void = std::ptr::null_mut();
        let mut arraybuffer: napi_value = std::ptr::null_mut();
        let mut byte_offset: usize = 0;
        let status = napi_get_typedarray_info(
            env,
            argv[0],
            &mut ty,
            &mut len,
            &mut data,
            &mut arraybuffer,
            &mut byte_offset,
        );
        assert_eq!(status, napi_status::napi_ok, "get_typedarray_info failed");
        assert_eq!(
            ty,
            napi_typedarray_type::napi_float32_array,
            "argument was not a Float32Array"
        );

        let input = std::slice::from_raw_parts(data as *const f32, len);
        let sum: f32 = input.iter().copied().sum();

        // Build the result object.
        let mut result: napi_value = std::ptr::null_mut();
        assert_eq!(
            napi_create_object(env, &mut result),
            napi_status::napi_ok,
            "create_object failed"
        );

        let mut num: napi_value = std::ptr::null_mut();
        napi_create_double(env, sum as f64, &mut num);
        set(env, result, c"sum", num);

        let mut count: napi_value = std::ptr::null_mut();
        napi_create_double(env, len as f64, &mut count);
        set(env, result, c"count", count);

        let mut flag: napi_value = std::ptr::null_mut();
        napi_get_boolean(env, true, &mut flag);
        set(env, result, c"ok", flag);

        let mut name: napi_value = std::ptr::null_mut();
        napi_create_string_utf8(env, c"rust".as_ptr(), 4, &mut name);
        set(env, result, c"name", name);

        // Build a fresh Float32Array (Rust -> JS) with each element doubled.
        let mut echo_ab: napi_value = std::ptr::null_mut();
        let mut echo_data: *mut c_void = std::ptr::null_mut();
        napi_create_arraybuffer(env, len * 4, &mut echo_data, &mut echo_ab);
        let out = std::slice::from_raw_parts_mut(echo_data as *mut f32, len);
        for (o, i) in out.iter_mut().zip(input) {
            *o = *i * 2.0;
        }
        let mut echo: napi_value = std::ptr::null_mut();
        napi_create_typedarray(
            env,
            napi_typedarray_type::napi_float32_array,
            len,
            echo_ab,
            0,
            &mut echo,
        );
        set(env, result, c"echo", echo);

        result
    }
}

#[test]
fn napi_round_trip_object_and_typed_array() {
    const W: u32 = 128;
    const H: u32 = 128;

    let d3d = D3d11::new_warp();
    let (_texture, rtv) = d3d.create_render_target(W, H);

    let mut device = Device::new(
        HWND::default(),
        d3d.device.clone(),
        rtv.clone(),
        None,
        W as usize,
        H as usize,
        1,
    );

    let (err_tx, err_rx) = channel::<String>();
    let runtime = AppRuntime::with_exception_handler(move |_env, _value, message| {
        let _ = err_tx.send(message.to_owned());
    });

    let (log_tx, log_rx) = channel::<(LogLevel, String)>();
    runtime.initialize_babylon(&mut device, move |message, level| {
        let _ = log_tx.send((level, message.to_owned()));
    });

    // Register the Rust-backed global on the JS thread.
    runtime.dispatch(|env| {
        // SAFETY: `env` is the live napi_env for this JS thread, and we are on that thread. The
        // registered closure calls the `unsafe` `round_trip` (covered by this block's scope); the
        // trampoline hands it a live env + this call's info.
        unsafe {
            register_global_function(env as napi_env, "rustRoundTrip", |env, info| {
                round_trip(env, info)
            });
        }
    });

    // Call it from JS and report every field back through console.log. Dispatched after the
    // registration above, so it runs once the global exists (JS-thread tasks are FIFO).
    let script = "(function() {\n\
           var input = new Float32Array([1, 2, 3, 4]);\n\
           var r = rustRoundTrip(input);\n\
           console.log('RESULT'\n\
             + ' sum=' + r.sum\n\
             + ' count=' + r.count\n\
             + ' ok=' + r.ok\n\
             + ' name=' + r.name\n\
             + ' echoLen=' + r.echo.length\n\
             + ' echoType=' + (r.echo instanceof Float32Array)\n\
             + ' echo=' + r.echo[0] + ',' + r.echo[1] + ',' + r.echo[2] + ',' + r.echo[3]);\n\
         })();";
    runtime.script_loader().eval(script, "napi_round_trip.js");

    // Wait for the RESULT line.
    let mut result_line = None;
    let deadline = Instant::now() + Duration::from_secs(15);
    while Instant::now() < deadline {
        match log_rx.recv_timeout(Duration::from_secs(15)) {
            Ok((_level, msg)) if msg.starts_with("RESULT ") => {
                result_line = Some(msg);
                break;
            }
            Ok(_) => continue,
            Err(_) => break,
        }
    }

    if let Ok(message) = err_rx.try_recv() {
        panic!("unhandled JS exception during napi round-trip: {message}");
    }

    let line = result_line.expect("did not receive the RESULT console line");
    let fields: std::collections::HashMap<&str, &str> = line
        .strip_prefix("RESULT ")
        .unwrap()
        .split_whitespace()
        .filter_map(|kv| kv.split_once('='))
        .collect();

    assert_eq!(
        fields.get("sum").copied(),
        Some("10"),
        "sum (JS->Rust): {line}"
    );
    assert_eq!(fields.get("count").copied(), Some("4"), "count: {line}");
    assert_eq!(
        fields.get("ok").copied(),
        Some("true"),
        "bool round-trip: {line}"
    );
    assert_eq!(
        fields.get("name").copied(),
        Some("rust"),
        "string round-trip: {line}"
    );
    assert_eq!(
        fields.get("echoLen").copied(),
        Some("4"),
        "echo length: {line}"
    );
    assert_eq!(
        fields.get("echoType").copied(),
        Some("true"),
        "echo is not a Float32Array (Rust->JS): {line}"
    );
    assert_eq!(
        fields.get("echo").copied(),
        Some("2,4,6,8"),
        "echo values (Rust->JS typed array): {line}"
    );

    drop(runtime);
    drop(device);
}
