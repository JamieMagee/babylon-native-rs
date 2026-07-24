//! Exercises the typed marshaling helpers ([`Env`] builders + [`Args`] readers) that sit on top of
//! the raw Node-API C ABI. A single Rust-backed global `rustMarshal(n, k, flag, s, f32arr)` reads
//! one argument of every supported shape (number, int, boolean, string, `Float32Array`) and
//! returns an object mixing named number / boolean / string fields, a nested JS `Array` of numbers
//! and a `Uint8Array`. A second global `rustNothing()` returns the `undefined` sentinel commonly
//! used by consume-once getters. JS calls both, reports every field through the Console polyfill,
//! and the test asserts the round-tripped values.
//!
//! ```text
//! cargo test -p babylon_native --test marshal
//! ```

use std::sync::mpsc::channel;
use std::time::{Duration, Instant};

use babylon_native::napi::{
    Env, napi_callback_info, napi_env, napi_value, register_global_function,
};
use babylon_native::{AppRuntime, Device, LogLevel};
use windows::Win32::Foundation::HWND;

mod common;
use common::D3d11;

/// Native body of `rustMarshal(n, k, flag, s, f32arr)`. Reads one argument of each supported shape
/// through [`Args`], then returns `{ n, k, flag, s, sum, color, pixels }` built through [`Env`].
///
/// # Safety
/// Invoked by the trampoline with a live `env` and this call's `info`.
unsafe fn marshal(env: napi_env, info: napi_callback_info) -> napi_value {
    // SAFETY: `env` is live on this JS thread and `info` is this call's info (trampoline contract).
    let env = unsafe { Env::from_raw(env) };
    let args = unsafe { env.args(info, 5) };

    let n = args.f64(0).unwrap_or(-1.0);
    let k = args.i32(1).unwrap_or(-1);
    let flag = args.bool(2).unwrap_or(false);
    let s = args.string(3).unwrap_or_default();
    let sum = args
        .with_f32_slice(4, |slice| slice.iter().copied().sum::<f32>())
        .unwrap_or(-1.0);

    let color = env.array(&[
        env.number(1.0),
        env.number(2.0),
        env.number(3.0),
        env.number(4.0),
    ]);
    let pixels = env.uint8_array(&[10u8, 20, 30]);

    env.object()
        .number("n", n * 2.0)
        .number("k", f64::from(k + 1))
        .boolean("flag", !flag)
        .string("s", &format!("{s}!"))
        .number("sum", f64::from(sum))
        .set("color", color)
        .set("pixels", pixels)
        .build()
}

/// Native body of `rustNothing()` — the "nothing pending" sentinel returning `undefined`.
///
/// # Safety
/// Invoked by the trampoline with a live `env`.
unsafe fn nothing(env: napi_env, _info: napi_callback_info) -> napi_value {
    // SAFETY: `env` is live on this JS thread (trampoline contract).
    unsafe { Env::from_raw(env) }.undefined()
}

#[test]
fn napi_marshal_helpers_round_trip() {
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

    runtime.dispatch(|env| {
        // SAFETY: `env` is the live napi_env for this JS thread, and we are on that thread. The
        // registered closures forward to the `unsafe` `marshal` / `nothing` bodies; the trampoline
        // hands each a live env + this call's info.
        unsafe {
            register_global_function(env as napi_env, "rustMarshal", |env, info| {
                marshal(env, info)
            });
            register_global_function(env as napi_env, "rustNothing", |env, info| {
                nothing(env, info)
            });
        }
    });

    let script = "(function() {\n\
           var r = rustMarshal(2.5, 41, true, 'hi', new Float32Array([1, 2, 3]));\n\
           console.log('RESULT'\n\
             + ' n=' + r.n\n\
             + ' k=' + r.k\n\
             + ' flag=' + r.flag\n\
             + ' s=' + r.s\n\
             + ' sum=' + r.sum\n\
             + ' color=' + r.color.join(',')\n\
             + ' colorArr=' + Array.isArray(r.color)\n\
             + ' pixels=' + r.pixels[0] + ',' + r.pixels[1] + ',' + r.pixels[2]\n\
             + ' pixelsType=' + (r.pixels instanceof Uint8Array)\n\
             + ' nothing=' + (rustNothing() === undefined));\n\
         })();";
    runtime.script_loader().eval(script, "napi_marshal.js");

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
        panic!("unhandled JS exception during napi marshal round-trip: {message}");
    }

    let line = result_line.expect("did not receive the RESULT console line");
    let fields: std::collections::HashMap<&str, &str> = line
        .strip_prefix("RESULT ")
        .unwrap()
        .split_whitespace()
        .filter_map(|kv| kv.split_once('='))
        .collect();

    assert_eq!(
        fields.get("n").copied(),
        Some("5"),
        "f64 arg -> number: {line}"
    );
    assert_eq!(
        fields.get("k").copied(),
        Some("42"),
        "i32 arg -> number: {line}"
    );
    assert_eq!(
        fields.get("flag").copied(),
        Some("false"),
        "bool arg -> boolean: {line}"
    );
    assert_eq!(fields.get("s").copied(), Some("hi!"), "string arg: {line}");
    assert_eq!(
        fields.get("sum").copied(),
        Some("6"),
        "Float32Array arg summed: {line}"
    );
    assert_eq!(
        fields.get("color").copied(),
        Some("1,2,3,4"),
        "JS Array field values: {line}"
    );
    assert_eq!(
        fields.get("colorArr").copied(),
        Some("true"),
        "color field is a JS Array: {line}"
    );
    assert_eq!(
        fields.get("pixels").copied(),
        Some("10,20,30"),
        "Uint8Array field values: {line}"
    );
    assert_eq!(
        fields.get("pixelsType").copied(),
        Some("true"),
        "pixels field is a Uint8Array: {line}"
    );
    assert_eq!(
        fields.get("nothing").copied(),
        Some("true"),
        "undefined sentinel: {line}"
    );

    drop(runtime);
    drop(device);
}
