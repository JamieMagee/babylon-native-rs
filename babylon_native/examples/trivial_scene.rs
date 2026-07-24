//! Trivial end-to-end scene: boots a `babylon_native` runtime, loads the Babylon.js engine bundle
//! (sourced from **npm**, exactly like the BabylonNative sample apps), builds a small scene in
//! JavaScript, renders it into a host-owned D3D11 target, and writes the result to a BMP.
//!
//! # Assets (npm, like the sample apps)
//! The 8.4 MB `babylon.max.js` engine bundle is *not* checked in. Install it from npm first (this
//! mirrors `Apps/package.json` in BabylonNative):
//!
//! ```text
//! cd babylon_native/examples
//! npm install
//! cargo run --example trivial_scene
//! ```
//!
//! `npm install` populates `examples/node_modules/babylonjs/babylon.max.js`, which the example
//! reads at runtime.
//!
//! # How it renders (rust-driven, like the sample apps)
//! The host drives the render, mirroring BabylonNative's `HeadlessScreenshotApp`: the scene script
//! does *not* call `engine.runRenderLoop`. Instead it exposes named `globalThis` entry points
//! (`startup` / `renderFrame`), and this example **calls them from Rust through Node-API**
//! ([`babylon_native::napi::call_global_function`]) — the inverse of the console/dispatch callbacks
//! we register into JS. Each rendered frame is a tight handshake: the host opens a frame with
//! [`Device::start_frame`], dispatches `renderFrame()` onto the JS thread (via
//! [`ScriptLoader::dispatch`](babylon_native::ScriptLoader::dispatch), so it stays ordered after
//! the loaded scripts) and blocks until it returns, then submits with [`Device::finish_frame`].
//! `scene.render()` draws straight into the [`Device`]'s back-buffer render target (which we own),
//! so no `ExternalTexture` indirection is needed, and the pixels are then read back.
//!
//! This is Windows-only (Chakra + D3D11). It uses the always-available **WARP** software rasterizer
//! so it runs headless (no GPU or display), matching the crate's test harness.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Sender, channel};

use babylon_native::napi::{call_global_function, napi_env};
use babylon_native::{AppRuntime, Device, LogLevel};
use windows::Win32::Foundation::{HMODULE, HWND};
use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP};
use windows::Win32::Graphics::Direct3D11::{
    D3D11_BIND_RENDER_TARGET, D3D11_CPU_ACCESS_READ, D3D11_CREATE_DEVICE_FLAG, D3D11_MAP_READ,
    D3D11_MAPPED_SUBRESOURCE, D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT,
    D3D11_USAGE_STAGING, D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext,
    ID3D11RenderTargetView, ID3D11Texture2D,
};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_R8G8B8A8_UNORM, DXGI_SAMPLE_DESC};

const WIDTH: u32 = 512;
const HEIGHT: u32 = 512;

/// Scene built in JavaScript: a lit, rotating red box on a distinctive blue background. Instead of
/// `engine.runRenderLoop`, it exposes `startup()` / `renderFrame()` globals that the Rust host
/// calls each frame through Node-API. Kept in a dedicated `scene.js` (with editor/tooling support)
/// and embedded at build time.
const SCENE_JS: &str = include_str!("scene.js");

/// Call a zero-argument JS global function `name` on the loader's JS thread and block until it
/// returns — the Rust→JS handshake that drives the scene (see the module docs).
///
/// Uses [`ScriptLoader::dispatch`] (not [`AppRuntime::dispatch`]) so the call is ordered **after**
/// the scripts queued on `loader`, guaranteeing the global it targets is already defined. Returns
/// `false` if the JS thread shut down before completing the call.
fn call_js_blocking(loader: &mut babylon_native::ScriptLoader, name: &'static str) -> bool {
    let (tx, rx) = channel::<()>();
    loader.dispatch(move |env| {
        // SAFETY: `env` is the live napi_env for this JS thread and we are on that thread; `name`
        // is a zero-arg global installed by scene.js, which is ordered before this dispatch.
        unsafe {
            call_global_function(env as napi_env, name, &[]);
        }
        let _ = tx.send(());
    });
    rx.recv().is_ok()
}

fn main() {
    // Locate the npm-installed engine bundle (populated by `npm install` in examples/).
    let bundle_path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("examples")
        .join("node_modules")
        .join("babylonjs")
        .join("babylon.max.js");
    let babylon_js = match std::fs::read_to_string(&bundle_path) {
        Ok(source) => source,
        Err(err) => {
            eprintln!("error: could not read {}: {err}", bundle_path.display());
            eprintln!(
                "hint: install the Babylon.js engine bundle from npm first:\n\
                 \n    cd babylon_native/examples\n    npm install\n"
            );
            std::process::exit(1);
        }
    };
    println!(
        "loaded babylon.max.js ({:.1} MB) from npm",
        babylon_js.len() as f64 / (1024.0 * 1024.0)
    );

    // Host-owned D3D11 target Babylon composites into.
    let d3d = D3d11::new();
    let (texture, rtv) = d3d.create_render_target(WIDTH, HEIGHT);
    let staging = d3d.create_staging(WIDTH, HEIGHT);

    // Babylon retains AddRef'd copies, so we keep our own handles for readback.
    let mut device = Device::new(
        HWND::default(),
        d3d.device.clone(),
        rtv.clone(),
        None,
        WIDTH as usize,
        HEIGHT as usize,
        1,
    );

    // Fail loudly on any unhandled JS exception (e.g. a bad scene script).
    let failed = Arc::new(AtomicBool::new(false));
    let failed_cb = Arc::clone(&failed);
    let runtime = AppRuntime::with_exception_handler(move |_env, _value, message| {
        eprintln!("[js error] {message}");
        failed_cb.store(true, Ordering::SeqCst);
    });

    // Open a frame so JavaScript can queue graphics commands during setup (matches the sample apps'
    // StartRenderingCurrentFrame-before-init ordering), then wire the polyfills/plugins + device.
    device.start_frame();
    let (log_tx, log_rx) = channel::<String>();
    runtime.initialize_babylon(&mut device, console_sink(log_tx));

    // Load the engine bundle, then the scene script (which only *defines* the `startup` /
    // `renderFrame` globals). These evaluate asynchronously on the JS thread; we keep the loader
    // alive for the whole run and drive every Rust->JS call through it (`loader.dispatch`) so each
    // call is ordered *after* the scripts and observes the globals they install.
    let mut loader = runtime.script_loader();
    loader.eval(&babylon_js, "babylon.max.js");
    loader.eval(SCENE_JS, "scene.js");
    // Close the script-load frame and open a fresh one for `startup`, mirroring
    // HeadlessScreenshotApp: each Rust->JS call that creates graphics resources runs inside its own
    // start/finish bracket.
    device.finish_frame();

    // Rust-driven setup: call `startup()` to build the engine + scene. Ordered after the 7.8 MB
    // bundle finishes parsing (via `loader.dispatch`), inside this dedicated frame.
    device.start_frame();
    if !call_js_blocking(&mut loader, "startup") {
        eprintln!("error: the JS thread exited before `startup` completed");
        std::process::exit(1);
    }
    device.finish_frame();
    drain_logs(&log_rx);
    if failed.load(Ordering::SeqCst) {
        eprintln!("aborting: a JS exception occurred during startup");
        std::process::exit(1);
    }

    // Rust-driven render loop: each frame is a `start_frame` → `renderFrame()` → `finish_frame`
    // handshake. The host opens the frame, dispatches `renderFrame` and blocks until it returns
    // (so `scene.render()` records into the open frame), then submits. Shaders compile over the
    // first frames, so we render until the box appears (or we hit the cap).
    const MAX_FRAMES: u32 = 600;
    let mut rendered = false;
    let mut frames = 0u32;
    while frames < MAX_FRAMES {
        device.start_frame();
        let alive = call_js_blocking(&mut loader, "renderFrame");
        device.finish_frame();
        frames += 1;

        if !alive {
            eprintln!("aborting after {frames} frames: the JS thread exited");
            std::process::exit(1);
        }
        if failed.load(Ordering::SeqCst) {
            eprintln!("aborting after {frames} frames due to a JS exception");
            std::process::exit(1);
        }
        drain_logs(&log_rx);

        // Check periodically (readback is comparatively expensive).
        if frames.is_multiple_of(15) {
            let pixels = d3d.read_rgba(&texture, &staging, WIDTH, HEIGHT);
            if box_is_visible(&pixels, WIDTH, HEIGHT) {
                rendered = true;
                break;
            }
        }
    }
    drain_logs(&log_rx);

    let pixels = d3d.read_rgba(&texture, &staging, WIDTH, HEIGHT);
    let center = pixel_at(&pixels, WIDTH, WIDTH / 2, HEIGHT / 2);
    let corner = pixel_at(&pixels, WIDTH, 2, 2);
    println!(
        "rendered {frames} frames; center pixel = {center:?} (box), corner pixel = {corner:?} (background)"
    );

    let out_path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("examples")
        .join("trivial_scene.bmp");
    write_bmp(&out_path, &pixels, WIDTH, HEIGHT).expect("failed to write BMP");
    println!("wrote {}", out_path.display());

    // Tear down the loader (borrows the runtime), then the runtime (and its JS thread), before the
    // device / D3D objects.
    drop(loader);
    drop(runtime);
    drop(device);

    if rendered {
        println!("success: the box rendered into the host-owned D3D11 target end-to-end.");
    } else {
        eprintln!(
            "warning: the box never appeared within {frames} frames — inspect {} to debug.",
            out_path.display()
        );
        std::process::exit(1);
    }
}

/// True once the center pixel looks like the lit red box (red dominant) rather than the blue
/// background (blue dominant) — a gamma-agnostic way to confirm geometry rendered.
fn box_is_visible(pixels: &[u8], width: u32, height: u32) -> bool {
    let [r, g, b, _] = pixel_at(pixels, width, width / 2, height / 2);
    r > b && r > g && r > 80
}

/// Build the console sink handed to `initialize_babylon`: forwards each `console.*` line (tagged
/// with its level) to `tx` so the frame loop can surface it in order via [`drain_logs`].
fn console_sink(tx: Sender<String>) -> impl Fn(&str, LogLevel) + Send + 'static {
    move |message, level| {
        let tag = match level {
            LogLevel::Log => "log",
            LogLevel::Warn => "warn",
            LogLevel::Error => "error",
        };
        let _ = tx.send(format!("[console.{tag}] {message}"));
    }
}

/// Print any `console.*` lines the sink has queued since the last drain.
fn drain_logs(log_rx: &std::sync::mpsc::Receiver<String>) {
    while let Ok(message) = log_rx.try_recv() {
        println!("{message}");
    }
}

/// Read an RGBA pixel `(x, y)` from a tightly-packed RGBA buffer.
fn pixel_at(pixels: &[u8], width: u32, x: u32, y: u32) -> [u8; 4] {
    let i = ((y * width + x) * 4) as usize;
    [pixels[i], pixels[i + 1], pixels[i + 2], pixels[i + 3]]
}

/// Write a tightly-packed RGBA buffer as a 24-bit (BGR), bottom-up BMP — no image-crate dependency.
fn write_bmp(
    path: &std::path::Path,
    pixels: &[u8],
    width: u32,
    height: u32,
) -> std::io::Result<()> {
    let row_padded = ((width * 3 + 3) & !3) as usize;
    let image_size = row_padded * height as usize;
    let file_size = 54 + image_size;

    let mut bmp = Vec::with_capacity(file_size);
    // File header (14 bytes).
    bmp.extend_from_slice(b"BM");
    bmp.extend_from_slice(&(file_size as u32).to_le_bytes());
    bmp.extend_from_slice(&0u32.to_le_bytes()); // reserved
    bmp.extend_from_slice(&54u32.to_le_bytes()); // pixel-data offset
    // Info header (BITMAPINFOHEADER, 40 bytes).
    bmp.extend_from_slice(&40u32.to_le_bytes());
    bmp.extend_from_slice(&(width as i32).to_le_bytes());
    bmp.extend_from_slice(&(height as i32).to_le_bytes()); // positive → bottom-up
    bmp.extend_from_slice(&1u16.to_le_bytes()); // planes
    bmp.extend_from_slice(&24u16.to_le_bytes()); // bpp
    bmp.extend_from_slice(&0u32.to_le_bytes()); // BI_RGB
    bmp.extend_from_slice(&(image_size as u32).to_le_bytes());
    bmp.extend_from_slice(&2835i32.to_le_bytes()); // 72 DPI x
    bmp.extend_from_slice(&2835i32.to_le_bytes()); // 72 DPI y
    bmp.extend_from_slice(&0u32.to_le_bytes()); // colors used
    bmp.extend_from_slice(&0u32.to_le_bytes()); // important colors

    // Pixel data, bottom row first, BGR with row padding.
    for y in (0..height).rev() {
        for x in 0..width {
            let [r, g, b, _] = pixel_at(pixels, width, x, y);
            bmp.push(b);
            bmp.push(g);
            bmp.push(r);
        }
        bmp.resize(bmp.len() + (row_padded - (width * 3) as usize), 0);
    }

    std::fs::write(path, &bmp)
}

/// A minimal D3D11 harness (WARP, with a hardware attempt first): device + immediate context.
///
/// Mirrors the crate's test harness. WARP is a software rasterizer that is always present, so the
/// example renders correctly with no GPU or display.
struct D3d11 {
    device: ID3D11Device,
    context: ID3D11DeviceContext,
}

impl D3d11 {
    fn new() -> Self {
        // Prefer a hardware device; fall back to WARP (always available, headless).
        for driver in [D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP] {
            let mut device: Option<ID3D11Device> = None;
            let mut context: Option<ID3D11DeviceContext> = None;
            // SAFETY: standard D3D11CreateDevice call; out-params are valid `Option<Interface>` slots.
            let hr = unsafe {
                D3D11CreateDevice(
                    None,
                    driver,
                    HMODULE::default(),
                    D3D11_CREATE_DEVICE_FLAG(0),
                    None,
                    D3D11_SDK_VERSION,
                    Some(&mut device),
                    None,
                    Some(&mut context),
                )
            };
            if hr.is_ok() {
                let kind = if driver == D3D_DRIVER_TYPE_HARDWARE {
                    "hardware"
                } else {
                    "WARP"
                };
                println!("created D3D11 {kind} device");
                return Self {
                    device: device.expect("null D3D11 device"),
                    context: context.expect("null D3D11 context"),
                };
            }
        }
        panic!("D3D11CreateDevice failed for both hardware and WARP drivers");
    }

    fn create_render_target(
        &self,
        width: u32,
        height: u32,
    ) -> (ID3D11Texture2D, ID3D11RenderTargetView) {
        let desc = D3D11_TEXTURE2D_DESC {
            Width: width,
            Height: height,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_R8G8B8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: D3D11_BIND_RENDER_TARGET.0 as u32,
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };
        let mut texture: Option<ID3D11Texture2D> = None;
        // SAFETY: `desc` is a valid texture description; out-param is a valid slot.
        unsafe {
            self.device
                .CreateTexture2D(&desc, None, Some(&mut texture))
                .expect("CreateTexture2D(render target) failed");
        }
        let texture = texture.expect("null render-target texture");

        let mut view: Option<ID3D11RenderTargetView> = None;
        // SAFETY: `texture` is render-target-bindable; default view desc; valid slot.
        unsafe {
            self.device
                .CreateRenderTargetView(&texture, None, Some(&mut view))
                .expect("CreateRenderTargetView failed");
        }
        (texture, view.expect("null render-target view"))
    }

    fn create_staging(&self, width: u32, height: u32) -> ID3D11Texture2D {
        let desc = D3D11_TEXTURE2D_DESC {
            Width: width,
            Height: height,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_R8G8B8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_STAGING,
            BindFlags: 0,
            CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
            MiscFlags: 0,
        };
        let mut texture: Option<ID3D11Texture2D> = None;
        // SAFETY: valid staging description; valid out-param slot.
        unsafe {
            self.device
                .CreateTexture2D(&desc, None, Some(&mut texture))
                .expect("CreateTexture2D(staging) failed");
        }
        texture.expect("null staging texture")
    }

    /// Copy `texture` into `staging` and return a tightly-packed RGBA buffer (`width*height*4`).
    fn read_rgba(
        &self,
        texture: &ID3D11Texture2D,
        staging: &ID3D11Texture2D,
        width: u32,
        height: u32,
    ) -> Vec<u8> {
        let mut out = vec![0u8; (width * height * 4) as usize];
        // SAFETY: same-size, same-format staging copy; map for read; row-by-row copy honoring the
        // hardware row pitch; then unmap.
        unsafe {
            self.context.CopyResource(staging, texture);
            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            self.context
                .Map(staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
                .expect("Map(staging) failed");
            let src = mapped.pData as *const u8;
            let pitch = mapped.RowPitch as usize;
            let row_bytes = (width * 4) as usize;
            for y in 0..height as usize {
                let src_row = src.add(y * pitch);
                let dst = &mut out[y * row_bytes..(y + 1) * row_bytes];
                std::ptr::copy_nonoverlapping(src_row, dst.as_mut_ptr(), row_bytes);
            }
            self.context.Unmap(staging, 0);
        }
        out
    }
}
