//! Windows icon conversion: validated PNG/ICO/BMP payloads to HICON with a
//! deterministic raster fallback.

use crate::icon::{IconFormat, fallback_raster, validate_icon};
use std::ptr;
use windows::Win32::Graphics::Gdi::{
    BITMAPINFO, BITMAPINFOHEADER, CreateBitmap, CreateDIBSection, DIB_RGB_COLORS, DeleteObject,
    HBITMAP, HGDIOBJ,
};
use windows::Win32::Graphics::Imaging::{
    CLSID_WICImagingFactory, GUID_WICPixelFormat32bppBGRA, IWICBitmapSource, IWICImagingFactory,
    WICBitmapDitherTypeNone, WICBitmapPaletteTypeMedianCut, WICDecodeMetadataCacheOnDemand,
};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateIconFromResourceEx, CreateIconIndirect, DestroyIcon, HICON, ICONINFO, IMAGE_FLAGS,
};
use windows::core::{BOOL, Interface};

/// Owned window/app icon destroyed on drop.
pub struct OwnedIcon {
    handle: HICON,
}

impl OwnedIcon {
    pub fn handle(&self) -> HICON {
        self.handle
    }
}

impl Drop for OwnedIcon {
    fn drop(&mut self) {
        if !self.handle.0.is_null() {
            // SAFETY: `self.handle` is a live icon created by CreateIconIndirect
            // or CreateIconFromResourceEx and owned exclusively by self.
            let _ = unsafe { DestroyIcon(self.handle) };
        }
    }
}

/// Builds the app icon from cached remote bytes, falling back to a generated
/// placeholder raster when bytes are missing, invalid or cannot be converted.
pub fn create_app_icon(cached: Option<&[u8]>, seed: &str) -> Option<OwnedIcon> {
    if let Some(bytes) = cached
        && let Some(icon) = convert_icon_bytes(bytes)
    {
        return Some(OwnedIcon { handle: icon });
    }
    fallback_icon(seed).map(|handle| OwnedIcon { handle })
}

/// Tries native conversion paths and returns `None` if the payload is not
/// convertible (caller then uses the raster fallback).
pub fn convert_icon_bytes(bytes: &[u8]) -> Option<HICON> {
    match validate_icon(bytes).ok()? {
        IconFormat::Png | IconFormat::Bmp => decode_with_wic(bytes),
        IconFormat::Ico => ico_resource(bytes).or_else(|| decode_with_wic(bytes)),
        IconFormat::Xpm => None,
    }
}

/// Converts the first ICO directory entry to an RT_ICON resource and asks
/// Windows to build a native HICON from it.
fn ico_resource(bytes: &[u8]) -> Option<HICON> {
    if bytes.len() < 22 {
        return None;
    }
    let size = u32::from_le_bytes(bytes[14..18].try_into().ok()?) as usize;
    let offset = u32::from_le_bytes(bytes[18..22].try_into().ok()?) as usize;
    let end = offset.checked_add(size)?;
    let payload = bytes.get(offset..end)?;
    // SAFETY: `payload` is a validated byte slice for the duration of the call.
    // CreateIconFromResourceEx copies the bits into the returned icon.
    unsafe { CreateIconFromResourceEx(payload, true, 0x0003_0000, 0, 0, IMAGE_FLAGS(0)) }.ok()
}

/// Decodes PNG/BMP/ICO streams through WIC into a 32bpp BGRA icon.
fn decode_with_wic(bytes: &[u8]) -> Option<HICON> {
    // SAFETY: COM is initialized as apartment-threaded by the viewer host on
    // the UI thread before icon creation. All COM calls are checked.
    unsafe {
        let factory: IWICImagingFactory =
            CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).ok()?;
        let stream = factory.CreateStream().ok()?;
        stream.InitializeFromMemory(bytes).ok()?;
        let decoder = factory
            .CreateDecoderFromStream(&stream, ptr::null(), WICDecodeMetadataCacheOnDemand)
            .ok()?;
        let frame = decoder.GetFrame(0).ok()?;
        let source: IWICBitmapSource = frame.cast().ok()?;
        let converter = factory.CreateFormatConverter().ok()?;
        converter
            .Initialize(
                &source,
                &GUID_WICPixelFormat32bppBGRA,
                WICBitmapDitherTypeNone,
                None,
                0.0,
                WICBitmapPaletteTypeMedianCut,
            )
            .ok()?;
        let mut width = 0u32;
        let mut height = 0u32;
        converter.GetSize(&mut width, &mut height).ok()?;
        if width == 0 || height == 0 || width > 256 || height > 256 {
            return None;
        }
        let stride = width.checked_mul(4)?;
        let mut pixels = vec![0u8; stride as usize * height as usize];
        converter
            .CopyPixels(ptr::null(), stride, &mut pixels)
            .ok()?;
        bgra_to_hicon(width as i32, height as i32, &pixels)
    }
}

/// Builds the safe placeholder icon entirely through GDI (no image decoder).
pub fn fallback_icon(seed: &str) -> Option<HICON> {
    let raster = fallback_raster(seed, 64);
    if !raster.is_valid() {
        return None;
    }
    let mut bgra = Vec::with_capacity(raster.pixels.len());
    for pixel in raster.pixels.as_chunks::<4>().0 {
        bgra.extend_from_slice(&[pixel[2], pixel[1], pixel[0], pixel[3]]);
    }
    bgra_to_hicon(raster.width as i32, raster.height as i32, &bgra)
}

/// Creates a 32bpp icon with an all-zero mask bitmap from top-down BGRA pixels.
fn bgra_to_hicon(width: i32, height: i32, bgra: &[u8]) -> Option<HICON> {
    let len = usize::try_from(width)
        .ok()?
        .checked_mul(usize::try_from(height).ok()?)?
        .checked_mul(4)?;
    if len == 0 || bgra.len() != len {
        return None;
    }
    let info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width,
            biHeight: -height,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: 0,
            biSizeImage: u32::try_from(len).ok()?,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut bits: *mut core::ffi::c_void = ptr::null_mut();
    // SAFETY: COM is initialized so GetDC-free DIB creation works; the info
    // struct is valid and `bits` is a valid out pointer. CreateDIBSection
    // returns an owned HBITMAP.
    let color: HBITMAP =
        unsafe { CreateDIBSection(None, &info, DIB_RGB_COLORS, &mut bits, None, 0).ok()? };
    if bits.is_null() {
        // SAFETY: `color` is owned by us.
        unsafe {
            let _ = DeleteObject(HGDIOBJ(color.0));
        }
        return None;
    }
    // SAFETY: CreateDIBSection allocated width*height*4 bytes at `bits`.
    unsafe {
        ptr::copy_nonoverlapping(bgra.as_ptr(), bits.cast::<u8>(), bgra.len());
    }
    let mask_stride = (width as usize).div_ceil(16) * 2;
    let mask_bits = vec![0u8; mask_stride * height as usize];
    // SAFETY: All bounds are validated above and buffers live for the call.
    let mask: HBITMAP =
        unsafe { CreateBitmap(width, height, 1, 1, Some(mask_bits.as_ptr().cast())) };
    let icon_info = ICONINFO {
        fIcon: BOOL(1),
        xHotspot: 0,
        yHotspot: 0,
        hbmMask: mask,
        hbmColor: color,
    };
    // SAFETY: `icon_info` references live owned bitmaps. CreateIconIndirect
    // copies the image into a new icon handle.
    let icon = unsafe { CreateIconIndirect(&icon_info) }.ok();
    // SAFETY: The icon was created/copied; our temporary bitmaps are no
    // longer needed and are owned by this function.
    unsafe {
        let _ = DeleteObject(HGDIOBJ(mask.0));
        let _ = DeleteObject(HGDIOBJ(color.0));
    }
    icon
}
