//! Direct2D client-area renderer.
//!
//! Each top-level window owns one `Renderer`: a single-threaded Direct2D
//! factory and an `ID2D1HwndRenderTarget` pinned to 96 DPI so Direct2D
//! coordinates are physical client pixels. Frame geometry comes from
//! `crate::geometry::aspect_fit`, the same integer math used by pointer
//! mapping. Frames are uploaded as premultiplied BGRA bitmaps and drawn with
//! nearest-neighbour interpolation over an opaque black background.

use crate::frame::Frame;
use crate::geometry::{PixelSize, aspect_fit};
use std::ffi::c_void;
use std::sync::Arc;
use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Direct2D::Common::{
    D2D_RECT_F, D2D_SIZE_U, D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_PIXEL_FORMAT,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1_ANTIALIAS_MODE_ALIASED, D2D1_BITMAP_INTERPOLATION_MODE_NEAREST_NEIGHBOR,
    D2D1_BITMAP_PROPERTIES, D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1_FEATURE_LEVEL_DEFAULT,
    D2D1_HWND_RENDER_TARGET_PROPERTIES, D2D1_PRESENT_OPTIONS_NONE, D2D1_RENDER_TARGET_PROPERTIES,
    D2D1_RENDER_TARGET_TYPE_DEFAULT, D2D1_RENDER_TARGET_USAGE_NONE, D2D1CreateFactory, ID2D1Bitmap,
    ID2D1Factory, ID2D1HwndRenderTarget,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;

/// `D2DERR_RECREATE_TARGET`: the device was lost and resources must be
/// recreated. The SDK constant is not exported by the `windows` crate.
const D2DERR_RECREATE_TARGET_CODE: i32 = 0x8899_000C_u32 as i32;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RenderError {
    /// The render target must be dropped and recreated (device loss or resize
    /// failure).
    RecreateTarget,
    Failed(String),
}

struct UploadedBitmap {
    bitmap: ID2D1Bitmap,
    sequence: u64,
}

/// Direct2D render target for one window client area.
pub struct Renderer {
    #[allow(dead_code)]
    factory: ID2D1Factory,
    target: ID2D1HwndRenderTarget,
    bitmap: Option<UploadedBitmap>,
    viewport: PixelSize,
}

impl Renderer {
    /// Creates a hardware-or-software Direct2D window render target pinned
    /// to 96 DPI (one DIP == one physical client pixel).
    pub fn new(hwnd: HWND, viewport: PixelSize) -> Result<Self, RenderError> {
        let width = viewport.width.max(1);
        let height = viewport.height.max(1);

        // SAFETY: `hwnd` is a live window handle created on this UI thread;
        // Direct2D calls are made on that same single-threaded factory.
        let factory: ID2D1Factory = unsafe {
            D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None).map_err(|error| {
                RenderError::Failed(format!("D2D1CreateFactory failed: {error}"))
            })?
        };
        let target_properties = D2D1_RENDER_TARGET_PROPERTIES {
            r#type: D2D1_RENDER_TARGET_TYPE_DEFAULT,
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
            },
            dpiX: 96.0,
            dpiY: 96.0,
            usage: D2D1_RENDER_TARGET_USAGE_NONE,
            minLevel: D2D1_FEATURE_LEVEL_DEFAULT,
        };
        let hwnd_properties = D2D1_HWND_RENDER_TARGET_PROPERTIES {
            hwnd,
            pixelSize: D2D_SIZE_U { width, height },
            presentOptions: D2D1_PRESENT_OPTIONS_NONE,
        };
        // SAFETY: Both property structs are initialized locals valid for the
        // duration of the call.
        let target = unsafe {
            factory
                .CreateHwndRenderTarget(&target_properties, &hwnd_properties)
                .map_err(|error| {
                    RenderError::Failed(format!("CreateHwndRenderTarget failed: {error}"))
                })?
        };
        // SAFETY: Coordinates are physical client pixels; pin the target to
        // 96 DPI so DIPs and pixels are identical on every monitor scale.
        unsafe {
            target.SetDpi(96.0, 96.0);
            target.SetAntialiasMode(D2D1_ANTIALIAS_MODE_ALIASED);
        }
        Ok(Self {
            factory,
            target,
            bitmap: None,
            viewport,
        })
    }

    pub fn viewport(&self) -> PixelSize {
        self.viewport
    }

    /// Resizes the render target to the new physical client size. The bitmap
    /// is dropped because device-dependent resources are recreated on paint.
    pub fn resize(&mut self, viewport: PixelSize) -> Result<(), RenderError> {
        if viewport.is_empty() {
            self.viewport = viewport;
            return Ok(());
        }
        if viewport == self.viewport {
            return Ok(());
        }
        let size = D2D_SIZE_U {
            width: viewport.width,
            height: viewport.height,
        };
        // SAFETY: `size` is an initialized local; the target belongs to this
        // UI thread.
        match unsafe { self.target.Resize(&size) } {
            Ok(()) => {
                self.viewport = viewport;
                self.bitmap = None;
                Ok(())
            }
            Err(_) => Err(RenderError::RecreateTarget),
        }
    }

    /// Draws the background and, when present, the latest frame letterboxed
    /// and centered. `sequence` avoids re-uploading unchanged frames.
    pub fn paint(&mut self, frame: Option<(&Arc<Frame>, u64)>) -> Result<(), RenderError> {
        if self.viewport.is_empty() {
            return Ok(());
        }
        if let Some((frame, sequence)) = frame {
            let needs_upload = self
                .bitmap
                .as_ref()
                .is_none_or(|uploaded| uploaded.sequence != sequence);
            if needs_upload {
                match self.upload(frame) {
                    Ok(bitmap) => {
                        self.bitmap = Some(UploadedBitmap { bitmap, sequence });
                    }
                    Err(error) if error.code().0 == D2DERR_RECREATE_TARGET_CODE => {
                        return Err(RenderError::RecreateTarget);
                    }
                    Err(_) => self.bitmap = None,
                }
            }
        }

        let clear_color = D2D1_COLOR_F {
            r: 0.0,
            g: 0.0,
            b: 0.0,
            a: 1.0,
        };
        // SAFETY: All Direct2D objects are live on this UI thread. The
        // destination rectangle is an initialized local. BeginDraw/EndDraw
        // are always paired.
        unsafe {
            self.target.BeginDraw();
            self.target.Clear(Some(&clear_color));
            if let (Some(uploaded), Some((frame, _))) = (&self.bitmap, frame)
                && let Some(fit) = aspect_fit(frame.size(), self.viewport)
            {
                let dest = D2D_RECT_F {
                    left: fit.dest.x as f32,
                    top: fit.dest.y as f32,
                    right: fit.dest.right() as f32,
                    bottom: fit.dest.bottom() as f32,
                };
                self.target.DrawBitmap(
                    &uploaded.bitmap,
                    Some(&dest),
                    1.0,
                    D2D1_BITMAP_INTERPOLATION_MODE_NEAREST_NEIGHBOR,
                    None,
                );
            }
            match self.target.EndDraw(None, None) {
                Ok(()) => Ok(()),
                Err(error) if error.code().0 == D2DERR_RECREATE_TARGET_CODE => {
                    Err(RenderError::RecreateTarget)
                }
                Err(error) => Err(RenderError::Failed(format!("EndDraw failed: {error}"))),
            }
        }
    }

    fn upload(&self, frame: &Frame) -> Result<ID2D1Bitmap, windows::core::Error> {
        let pixels = frame.to_premultiplied_bgra();
        let size = D2D_SIZE_U {
            width: frame.width(),
            height: frame.height(),
        };
        let properties = D2D1_BITMAP_PROPERTIES {
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
            },
            dpiX: 96.0,
            dpiY: 96.0,
        };
        let pitch = frame
            .width()
            .checked_mul(4)
            .ok_or_else(|| windows::core::Error::from(windows::Win32::Foundation::E_INVALIDARG))?;
        // SAFETY: `pixels` is tightly packed BGRA8 (4 bytes per pixel) and
        // lives until CreateBitmap returns; Direct2D copies the source data.
        unsafe {
            self.target.CreateBitmap(
                size,
                Some(pixels.as_ptr().cast::<c_void>()),
                pitch,
                &properties,
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recreate_target_constant_matches_d2d_hresult() {
        let code = windows::core::HRESULT(D2DERR_RECREATE_TARGET_CODE);
        assert!(!code.is_ok());
        assert_eq!(code.0 as u32, 0x8899_000C);
    }
}
