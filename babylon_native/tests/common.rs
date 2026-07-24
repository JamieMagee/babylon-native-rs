//! Shared headless D3D11 **WARP** harness for the integration tests.
//!
//! WARP is a software rasterizer that is always available on Windows (no GPU or display needed),
//! so tests built on this run as part of the normal `cargo test`. It mirrors BabylonNative's own
//! `Apps/UnitTests/Source/Tests.Device.D3D11.cpp` setup (WARP driver, offscreen RTV, no JS runtime
//! required to drive the graphics device).
//!
//! Each integration test binary that needs it declares `mod common;` and pulls in [`D3d11`]. Cargo
//! also builds this file as its own (test-free) binary, and no single binary uses every helper,
//! hence the crate-level `dead_code` allow.
#![allow(dead_code)]

use windows::Win32::Foundation::HMODULE;
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_WARP;
use windows::Win32::Graphics::Direct3D11::{
    D3D11_BIND_RENDER_TARGET, D3D11_CPU_ACCESS_READ, D3D11_CREATE_DEVICE_FLAG, D3D11_MAP_READ,
    D3D11_MAPPED_SUBRESOURCE, D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT,
    D3D11_USAGE_STAGING, D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext,
    ID3D11RenderTargetView, ID3D11Texture2D,
};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_R8G8B8A8_UNORM, DXGI_SAMPLE_DESC};

/// A minimal D3D11 harness: a WARP device + its immediate context.
pub struct D3d11 {
    pub device: ID3D11Device,
    pub context: ID3D11DeviceContext,
}

impl D3d11 {
    /// Create a WARP (software) device — always available and headless, so this runs without a GPU
    /// or window (matches BabylonNative's own device test).
    pub fn new_warp() -> Self {
        let mut device: Option<ID3D11Device> = None;
        let mut context: Option<ID3D11DeviceContext> = None;
        // SAFETY: standard D3D11CreateDevice call; out-params are valid `Option<Interface>` slots.
        unsafe {
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_WARP,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_FLAG(0),
                None,
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut context),
            )
            .expect("D3D11CreateDevice(WARP) failed");
        }
        Self {
            device: device.expect("null D3D11 device"),
            context: context.expect("null D3D11 context"),
        }
    }

    /// Create an RGBA8 render-target texture + view of the given size.
    pub fn create_render_target(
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
        // SAFETY: `texture` is a render-target-bindable resource; default view desc; valid slot.
        unsafe {
            self.device
                .CreateRenderTargetView(&texture, None, Some(&mut view))
                .expect("CreateRenderTargetView failed");
        }
        (texture, view.expect("null render-target view"))
    }

    /// Create a CPU-readable staging texture of the given size for pixel readback.
    pub fn create_staging(&self, width: u32, height: u32) -> ID3D11Texture2D {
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

    /// Clear `view` to `rgba` (each channel 0.0..=1.0) on the immediate context.
    pub fn clear(&self, view: &ID3D11RenderTargetView, rgba: [f32; 4]) {
        // SAFETY: `view` is a valid RTV created on this device.
        unsafe { self.context.ClearRenderTargetView(view, &rgba) };
    }

    /// Copy `texture` into `staging` and read back its top-left pixel as RGBA bytes. The top-left
    /// pixel sits at offset 0, so the staging row pitch is irrelevant.
    pub fn read_top_left_pixel(
        &self,
        texture: &ID3D11Texture2D,
        staging: &ID3D11Texture2D,
    ) -> [u8; 4] {
        // SAFETY: same-size, same-format staging copy; then map for read and unmap.
        unsafe {
            self.context.CopyResource(staging, texture);
            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            self.context
                .Map(staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
                .expect("Map(staging) failed");
            let bytes = std::slice::from_raw_parts(mapped.pData as *const u8, 4);
            let pixel = [bytes[0], bytes[1], bytes[2], bytes[3]];
            self.context.Unmap(staging, 0);
            pixel
        }
    }
}
