//! Shared-device compositing proof for [`babylon_native::Device`].
//!
//! Stands up a headless D3D11 **WARP** device + offscreen render target, drives the Babylon
//! `Device` frame loop against it, and verifies that host-issued D3D11 draws land in the *shared*
//! target across Babylon's frame boundary. This mirrors the shared-device compositing model
//! (Babylon renders into a host-owned RTV; the host interleaves its own D3D11 passes into the same
//! target each frame) and follows BabylonNative's own
//! `Apps/UnitTests/Source/Tests.Device.D3D11.cpp` harness (WARP driver, offscreen RTV, no JS
//! runtime required).
//!
//! The **WARP** software rasterizer is always available on Windows (no GPU or display needed), so
//! these run as part of the normal `cargo test`:
//!
//! ```text
//! cargo test -p babylon_native --test device
//! ```

use babylon_native::Device;
use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Direct3D11::{ID3D11RenderTargetView, ID3D11Texture2D};

mod common;
use common::D3d11;
/// lands in the shared target and is read back intact — proving Babylon and the host render into
/// the same host-owned RTV through a Babylon frame boundary.
#[test]
fn host_clear_survives_babylon_frame() {
    const W: u32 = 256;
    const H: u32 = 256;

    let d3d = D3d11::new_warp();
    let (texture, rtv) = d3d.create_render_target(W, H);
    let staging = d3d.create_staging(W, H);

    // Babylon renders into the host-owned RTV. It retains AddRef'd copies for its lifetime, so the
    // harness keeps its own `d3d.device` / `rtv` / `texture` handles.
    let mut device = Device::new(
        HWND::default(),
        d3d.device.clone(),
        rtv.clone(),
        None,
        W as usize,
        H as usize,
        1,
    );

    // Distinctive host color (red) issued inside the Babylon frame.
    device.start_frame();
    d3d.clear(&rtv, [1.0, 0.0, 0.0, 1.0]);
    device.finish_frame();

    let pixel = d3d.read_top_left_pixel(&texture, &staging);
    assert_eq!(
        pixel,
        [255, 0, 0, 255],
        "host clear did not survive Babylon's frame boundary in the shared target: {pixel:?}"
    );

    drop(device);
}

/// Drive the frame loop across several back-buffer swaps + resizes (mirrors BabylonNative's own
/// `Device.BackBuffer` test) and confirm the host can composite into each freshly attached target.
#[test]
fn back_buffer_swap_and_composite() {
    let d3d = D3d11::new_warp();

    let dimensions: [(u32, u32); 4] = [(320, 180), (256, 256), (192, 108), (256, 256)];
    let targets: Vec<(ID3D11Texture2D, ID3D11RenderTargetView)> = dimensions
        .iter()
        .map(|&(w, h)| d3d.create_render_target(w, h))
        .collect();

    let (w0, h0) = dimensions[0];
    let mut device = Device::new(
        HWND::default(),
        d3d.device.clone(),
        targets[0].1.clone(),
        None,
        w0 as usize,
        h0 as usize,
        1,
    );

    // Swap to each subsequent back buffer inside a frame, resizing to match — must not crash.
    for (i, &(w, h)) in dimensions.iter().enumerate().skip(1) {
        device.start_frame();
        device.update_back_buffer(targets[i].1.clone(), None);
        device.update_size(w as usize, h as usize);
        device.finish_frame();
    }

    // The host composites green into the final attached target and reads it back.
    let (last_texture, last_rtv) = &targets[dimensions.len() - 1];
    let (lw, lh) = dimensions[dimensions.len() - 1];
    let staging = d3d.create_staging(lw, lh);

    device.start_frame();
    d3d.clear(last_rtv, [0.0, 1.0, 0.0, 1.0]);
    device.finish_frame();

    let pixel = d3d.read_top_left_pixel(last_texture, &staging);
    assert_eq!(
        pixel,
        [0, 255, 0, 255],
        "host clear did not land in the swapped-in shared target: {pixel:?}"
    );

    drop(device);
}
