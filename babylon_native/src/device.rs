use babylon_native_sys as sys;
use cxx::UniquePtr;
use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Direct3D11::{
    ID3D11DepthStencilView, ID3D11Device, ID3D11RenderTargetView,
};
use windows::core::Interface;

/// A `Babylon::Graphics::Device`: composites into a host-owned D3D11 swap chain.
///
/// The constructor takes typed `windows`-crate D3D11 COM interfaces (rather than raw pointers) and
/// keeps them alive for the Babylon device's lifetime — BabylonNative's `Configuration` stores
/// *non-owning* raw pointers to them, so the safe wrapper owns a reference to guarantee they
/// outlive the device. This makes both the constructor and back-buffer swap safe: the type system
/// pins the correct COM types and ownership keeps them valid.
pub struct Device {
    // Declared first so it drops first: Babylon's `Device` is torn down (releasing whatever it
    // holds) before we release the COM objects it referenced by raw pointer.
    inner: UniquePtr<sys::Device>,
    // Held only to keep the COM objects alive for the Babylon device's lifetime; Babylon's
    // `Configuration` stores raw, non-owning pointers into them.
    _d3d_device: ID3D11Device,
    _back_buffer_color: ID3D11RenderTargetView,
    _back_buffer_depth_stencil: Option<ID3D11DepthStencilView>,
}

impl Device {
    /// Construct a `Device` from host-owned D3D11 interfaces.
    ///
    /// * `window` — an [`HWND`] (pass `HWND::default()` for none).
    /// * `d3d_device` — the [`ID3D11Device`] to render with.
    /// * `back_buffer_color` — the color back buffer ([`ID3D11RenderTargetView`]).
    /// * `back_buffer_depth_stencil` — an optional depth/stencil back buffer; `None` lets Babylon
    ///   create its own.
    ///
    /// The interfaces are retained for the device's lifetime, so the caller may drop its own
    /// references afterwards (they are ref-counted).
    ///
    /// [`HWND`]: https://microsoft.github.io/windows-docs-rs/doc/windows/Win32/Foundation/struct.HWND.html
    /// [`ID3D11Device`]: https://microsoft.github.io/windows-docs-rs/doc/windows/Win32/Graphics/Direct3D11/struct.ID3D11Device.html
    /// [`ID3D11RenderTargetView`]: https://microsoft.github.io/windows-docs-rs/doc/windows/Win32/Graphics/Direct3D11/struct.ID3D11RenderTargetView.html
    pub fn new(
        window: HWND,
        d3d_device: ID3D11Device,
        back_buffer_color: ID3D11RenderTargetView,
        back_buffer_depth_stencil: Option<ID3D11DepthStencilView>,
        width: usize,
        height: usize,
        msaa_samples: u8,
    ) -> Self {
        let window_addr = window.0 as usize;
        let device_addr = d3d_device.as_raw() as usize;
        let color_addr = back_buffer_color.as_raw() as usize;
        let depth_addr = back_buffer_depth_stencil
            .as_ref()
            .map_or(0, |view| view.as_raw() as usize);
        // SAFETY: each address is a live D3D11 COM interface pointer of the type Babylon expects
        // (`Interface::as_raw` yields the COM interface pointer; `HWND.0` the window handle), and
        // the owned interfaces stored in `self` keep them valid for the device's whole lifetime.
        let inner = unsafe {
            sys::device_new(
                window_addr,
                device_addr,
                color_addr,
                depth_addr,
                width,
                height,
                msaa_samples,
            )
        };
        Self {
            inner,
            _d3d_device: d3d_device,
            _back_buffer_color: back_buffer_color,
            _back_buffer_depth_stencil: back_buffer_depth_stencil,
        }
    }

    /// Repoint Babylon at a new back buffer (host swap-chain resize / attach-detach).
    ///
    /// * `back_buffer_color` — the new color back buffer ([`ID3D11RenderTargetView`]).
    /// * `back_buffer_depth_stencil` — an optional new depth/stencil back buffer.
    ///
    /// The new interfaces are retained (and the previous ones released) once Babylon points at
    /// them.
    ///
    /// [`ID3D11RenderTargetView`]: https://microsoft.github.io/windows-docs-rs/doc/windows/Win32/Graphics/Direct3D11/struct.ID3D11RenderTargetView.html
    pub fn update_back_buffer(
        &mut self,
        back_buffer_color: ID3D11RenderTargetView,
        back_buffer_depth_stencil: Option<ID3D11DepthStencilView>,
    ) {
        let color_addr = back_buffer_color.as_raw() as usize;
        let depth_addr = back_buffer_depth_stencil
            .as_ref()
            .map_or(0, |view| view.as_raw() as usize);
        // SAFETY: same contract as `new`; the new interfaces are retained below to keep them valid
        // for as long as Babylon references them.
        unsafe {
            sys::device_update_back_buffer(self.inner.pin_mut(), color_addr, depth_addr);
        }
        // Babylon now references the new buffers; replace (and release) the previous ones.
        self._back_buffer_color = back_buffer_color;
        self._back_buffer_depth_stencil = back_buffer_depth_stencil;
    }

    /// Update the render resolution (device-independent pixels).
    pub fn update_size(&mut self, width: usize, height: usize) {
        sys::device_update_size(self.inner.pin_mut(), width, height);
    }

    /// Begin the current frame. The host draws its own D3D11 passes into the shared target between
    /// this and [`finish_frame`](Self::finish_frame).
    pub fn start_frame(&mut self) {
        sys::device_start_frame(self.inner.pin_mut());
    }

    /// Finish and present the current frame.
    pub fn finish_frame(&mut self) {
        sys::device_finish_frame(self.inner.pin_mut());
    }

    /// Pinned mutable access to the underlying `sys::Device`, for crate-internal orchestration
    /// (e.g. adding the device to the JS environment during runtime initialization).
    pub(crate) fn inner_pin_mut(&mut self) -> std::pin::Pin<&mut sys::Device> {
        self.inner.pin_mut()
    }
}
