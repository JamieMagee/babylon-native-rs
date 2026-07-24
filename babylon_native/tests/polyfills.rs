//! End-to-end proof that [`babylon_native::AppRuntime::initialize_babylon`] wires the required
//! polyfills + plugins into the JS environment and adds the graphics device to JavaScript.
//!
//! Boots an `AppRuntime` over a headless WARP [`Device`], runs `initialize_babylon`, then evaluates
//! a probe script that reports `typeof globalThis[name]` for each polyfill/plugin global and
//! reports it back through the Console polyfill callback. Proves both that the globals are
//! registered (no `undefined`) and that the `console.*` sink is delivered to Rust. Runs under the
//! normal `cargo test` (WARP + Chakra are headless):
//!
//! ```text
//! cargo test -p babylon_native --test polyfills
//! ```

use std::sync::mpsc::channel;
use std::time::Duration;

use babylon_native::{AppRuntime, Device, LogLevel};
use windows::Win32::Foundation::HWND;

mod common;
use common::D3d11;

/// Globals that the required polyfills / plugins must register once `initialize_babylon` has run:
/// `window` (Window), `XMLHttpRequest`, `Blob`, `TextDecoder`, `performance` (Performance), and
/// `_native` (the NativeEngine plugin — the key proof the plugin initialized after the device was
/// added to JS).
const REQUIRED_GLOBALS: &[&str] = &[
    "window",
    "XMLHttpRequest",
    "Blob",
    "TextDecoder",
    "performance",
    "_native",
];

#[test]
fn initialize_babylon_wires_globals_and_console() {
    const W: u32 = 256;
    const H: u32 = 256;

    let d3d = D3d11::new_warp();
    let (_texture, rtv) = d3d.create_render_target(W, H);

    // Babylon retains AddRef'd copies of the device / RTV, so the harness keeps its own handles.
    let mut device = Device::new(
        HWND::default(),
        d3d.device.clone(),
        rtv.clone(),
        None,
        W as usize,
        H as usize,
        1,
    );

    // Surface any unhandled JS exception during setup / eval as a test failure signal.
    let (err_tx, err_rx) = channel::<String>();
    let runtime = AppRuntime::with_exception_handler(move |_env, _value, message| {
        let _ = err_tx.send(message.to_owned());
    });

    // Console sink: forward every console.* line (with level) back to the test thread.
    let (log_tx, log_rx) = channel::<(LogLevel, String)>();
    runtime.initialize_babylon(&mut device, move |message, level| {
        let _ = log_tx.send((level, message.to_owned()));
    });

    // Probe each required global's `typeof` and report it through console.log, plus one warn/error
    // so we also exercise the LogLevel mapping.
    let names_js = REQUIRED_GLOBALS
        .iter()
        .map(|n| format!("'{n}'"))
        .collect::<Vec<_>>()
        .join(",");
    let probe = format!(
        "(function() {{\n\
           var names = [{names_js}];\n\
           var parts = [];\n\
           for (var i = 0; i < names.length; i++) {{\n\
             parts.push(names[i] + '=' + (typeof globalThis[names[i]]));\n\
           }}\n\
           console.log('PROBE ' + parts.join(' '));\n\
           console.warn('WARN_LINE');\n\
           console.error('ERROR_LINE');\n\
         }})();"
    );
    runtime.script_loader().eval(&probe, "probe.js");

    // Collect console lines until we see the PROBE line (or time out).
    let mut probe_line = None;
    let mut saw_warn = false;
    let mut saw_error = false;
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while std::time::Instant::now() < deadline {
        match log_rx.recv_timeout(Duration::from_secs(10)) {
            Ok((level, msg)) => {
                if let Some(rest) = msg.strip_prefix("PROBE ") {
                    assert_eq!(level, LogLevel::Log, "PROBE line was not a console.log");
                    probe_line = Some(rest.to_owned());
                } else if msg == "WARN_LINE" {
                    assert_eq!(level, LogLevel::Warn, "console.warn mapped to {level:?}");
                    saw_warn = true;
                } else if msg == "ERROR_LINE" {
                    assert_eq!(level, LogLevel::Error, "console.error mapped to {level:?}");
                    saw_error = true;
                }
                if probe_line.is_some() && saw_warn && saw_error {
                    break;
                }
            }
            Err(_) => break,
        }
    }

    if let Ok(message) = err_rx.try_recv() {
        panic!("unhandled JS exception during initialize_babylon/probe: {message}");
    }

    let probe_line =
        probe_line.expect("did not receive the PROBE console line (Console polyfill?)");
    assert!(saw_warn, "console.warn was not delivered to the Rust sink");
    assert!(
        saw_error,
        "console.error was not delivered to the Rust sink"
    );

    // Every required global must be registered (its `typeof` is not "undefined").
    for name in REQUIRED_GLOBALS {
        let token = format!("{name}=");
        let value = probe_line
            .split_whitespace()
            .find_map(|kv| kv.strip_prefix(&token))
            .unwrap_or_else(|| panic!("global '{name}' missing from probe: {probe_line}"));
        assert_ne!(
            value, "undefined",
            "global '{name}' was not registered by initialize_babylon: {probe_line}"
        );
    }

    // Clean teardown: runtime (and its JS thread) before the device and D3D objects.
    drop(runtime);
    drop(device);
}
