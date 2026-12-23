//! Validates remote icon headers and stores icon payloads in owner-only AppData.
//!
//! Windows decodes PNG, ICO and BMP. XPM and failed decodes use [`fallback_raster`].

use omsubsys_core::host::Host;
use omsubsys_core::platform::Platform;
use omsubsys_core::remote::{self, App, Icons};
use omsubsys_windows::AppData;
use std::io;
use std::path::PathBuf;

/// Hard cap for one icon payload (the guest helper streams <= 96 KiB PNGs).
pub const MAX_ICON_BYTES: usize = 256 * 1024;
const MAX_ICON_DIMENSION: u32 = 256;
const CACHE_MAGIC: &[u8; 8] = b"OMSICON1";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IconFormat {
    Png,
    Ico,
    Bmp,
    Xpm,
}

impl IconFormat {
    pub fn as_byte(self) -> u8 {
        match self {
            Self::Png => 1,
            Self::Ico => 2,
            Self::Bmp => 3,
            Self::Xpm => 4,
        }
    }

    fn from_byte(byte: u8) -> Option<Self> {
        match byte {
            1 => Some(Self::Png),
            2 => Some(Self::Ico),
            3 => Some(Self::Bmp),
            4 => Some(Self::Xpm),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Png => "png",
            Self::Ico => "ico",
            Self::Bmp => "bmp",
            Self::Xpm => "xpm",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum IconError {
    Empty,
    TooLarge,
    UnsupportedFormat,
    InvalidPng(String),
    InvalidIco(String),
    InvalidBmp(String),
    InvalidXpm(String),
    InvalidCache(String),
}

impl std::fmt::Display for IconError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Empty => formatter.write_str("icon payload is empty"),
            Self::TooLarge => formatter.write_str("icon payload is too large"),
            Self::UnsupportedFormat => formatter.write_str("unsupported icon format"),
            Self::InvalidPng(reason) => write!(formatter, "invalid PNG icon: {reason}"),
            Self::InvalidIco(reason) => write!(formatter, "invalid ICO icon: {reason}"),
            Self::InvalidBmp(reason) => write!(formatter, "invalid BMP icon: {reason}"),
            Self::InvalidXpm(reason) => write!(formatter, "invalid XPM icon: {reason}"),
            Self::InvalidCache(reason) => write!(formatter, "invalid cached icon: {reason}"),
        }
    }
}

impl std::error::Error for IconError {}

fn read_u16_le(bytes: &[u8], offset: usize) -> Option<u16> {
    bytes
        .get(offset..offset + 2)
        .map(|slice| u16::from_le_bytes([slice[0], slice[1]]))
}

fn read_u32_le(bytes: &[u8], offset: usize) -> Option<u32> {
    bytes
        .get(offset..offset + 4)
        .map(|slice| u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

fn read_u32_be(bytes: &[u8], offset: usize) -> Option<u32> {
    bytes
        .get(offset..offset + 4)
        .map(|slice| u32::from_be_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

fn validate_png(bytes: &[u8]) -> Result<(), IconError> {
    const SIGNATURE: &[u8] = b"\x89PNG\r\n\x1a\n";
    if !bytes.starts_with(SIGNATURE) {
        return Err(IconError::InvalidPng("bad signature".into()));
    }
    if bytes.len() < 29 {
        return Err(IconError::InvalidPng("truncated header".into()));
    }
    let chunk_length = read_u32_be(bytes, 8).unwrap_or(0);
    if chunk_length != 13 || &bytes[12..16] != b"IHDR" {
        return Err(IconError::InvalidPng("missing IHDR".into()));
    }
    let width = read_u32_be(bytes, 16).unwrap_or(0);
    let height = read_u32_be(bytes, 20).unwrap_or(0);
    if !(1..=MAX_ICON_DIMENSION).contains(&width) || !(1..=MAX_ICON_DIMENSION).contains(&height) {
        return Err(IconError::InvalidPng("dimensions out of range".into()));
    }
    let bit_depth = bytes[24];
    let color_type = bytes[25];
    let valid_depth = match color_type {
        0 => matches!(bit_depth, 1 | 2 | 4 | 8 | 16),
        2 | 4 | 6 => matches!(bit_depth, 8 | 16),
        3 => matches!(bit_depth, 1 | 2 | 4 | 8),
        _ => false,
    };
    if !valid_depth {
        return Err(IconError::InvalidPng("unsupported colour type".into()));
    }
    if bytes[26] != 0 || bytes[27] != 0 || !matches!(bytes[28], 0 | 1) {
        return Err(IconError::InvalidPng(
            "bad compression/filter/interlace".into(),
        ));
    }
    Ok(())
}

fn validate_ico(bytes: &[u8]) -> Result<(), IconError> {
    if bytes.len() < 6 {
        return Err(IconError::InvalidIco("truncated header".into()));
    }
    if &bytes[0..4] != b"\x00\x00\x01\x00" {
        return Err(IconError::InvalidIco("bad signature".into()));
    }
    let count = read_u16_le(bytes, 4).unwrap_or(0) as usize;
    if count == 0 || count > 64 {
        return Err(IconError::InvalidIco("bad image count".into()));
    }
    let directory_end = 6 + count * 16;
    if bytes.len() < directory_end {
        return Err(IconError::InvalidIco("truncated directory".into()));
    }
    for index in 0..count {
        let entry = 6 + index * 16;
        let size = read_u32_le(bytes, entry + 8).unwrap_or(0) as usize;
        let offset = read_u32_le(bytes, entry + 12).unwrap_or(0) as usize;
        if size < 4 || offset < directory_end {
            return Err(IconError::InvalidIco("bad image entry".into()));
        }
        let end = offset
            .checked_add(size)
            .ok_or_else(|| IconError::InvalidIco("image entry overflows".into()))?;
        if end > bytes.len() {
            return Err(IconError::InvalidIco("image entry out of bounds".into()));
        }
    }
    Ok(())
}

fn validate_bmp(bytes: &[u8]) -> Result<(), IconError> {
    if bytes.len() < 26 || &bytes[0..2] != b"BM" {
        return Err(IconError::InvalidBmp(
            "bad signature or truncated header".into(),
        ));
    }
    let declared = read_u32_le(bytes, 2).unwrap_or(0) as usize;
    if declared != 0 && declared > bytes.len() {
        return Err(IconError::InvalidBmp("truncated file".into()));
    }
    let header_size = read_u32_le(bytes, 14).unwrap_or(0);
    if header_size < 12 {
        return Err(IconError::InvalidBmp("bad DIB header".into()));
    }
    let (width, height) = if header_size == 12 {
        (
            i32::from(read_u16_le(bytes, 18).unwrap_or(0)),
            i32::from(read_u16_le(bytes, 20).unwrap_or(0)),
        )
    } else {
        if bytes.len() < 26 {
            return Err(IconError::InvalidBmp("truncated DIB header".into()));
        }
        (
            read_u32_le(bytes, 18).unwrap_or(0) as i32,
            read_u32_le(bytes, 22).unwrap_or(0) as i32,
        )
    };
    if width <= 0 || height == 0 || width > 4096 || height.unsigned_abs() > 4096 {
        return Err(IconError::InvalidBmp("dimensions out of range".into()));
    }
    Ok(())
}

fn validate_xpm(bytes: &[u8]) -> Result<(), IconError> {
    let text = std::str::from_utf8(bytes).map_err(|_| IconError::InvalidXpm("not UTF-8".into()))?;
    if !text.trim_start().starts_with("/* XPM */") || !text.contains("static") {
        return Err(IconError::InvalidXpm("missing XPM header".into()));
    }
    if !text.contains('"') {
        return Err(IconError::InvalidXpm("missing XPM rows".into()));
    }
    Ok(())
}

/// Identifies and validates a supported icon payload.
pub fn validate_icon(bytes: &[u8]) -> Result<IconFormat, IconError> {
    if bytes.is_empty() {
        return Err(IconError::Empty);
    }
    if bytes.len() > MAX_ICON_BYTES {
        return Err(IconError::TooLarge);
    }
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        validate_png(bytes)?;
        return Ok(IconFormat::Png);
    }
    if bytes.starts_with(b"\x00\x00\x01\x00") {
        validate_ico(bytes)?;
        return Ok(IconFormat::Ico);
    }
    if bytes.starts_with(b"BM") {
        validate_bmp(bytes)?;
        return Ok(IconFormat::Bmp);
    }
    if bytes.starts_with(b"/* XPM */") {
        validate_xpm(bytes)?;
        return Ok(IconFormat::Xpm);
    }
    if bytes
        .windows(9)
        .take(64)
        .any(|window| window == b"/* XPM */")
    {
        validate_xpm(bytes)?;
        return Ok(IconFormat::Xpm);
    }
    Err(IconError::UnsupportedFormat)
}

/// Sniffs only the container format without running full header checks.
pub fn sniff_format(bytes: &[u8]) -> Option<IconFormat> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some(IconFormat::Png)
    } else if bytes.starts_with(b"\x00\x00\x01\x00") {
        Some(IconFormat::Ico)
    } else if bytes.starts_with(b"BM") {
        Some(IconFormat::Bmp)
    } else if bytes.starts_with(b"/* XPM */") {
        Some(IconFormat::Xpm)
    } else {
        None
    }
}

/// Straight-alpha RGBA8 raster used for the safe fallback icon and for HICON
/// construction on Windows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RgbaImage {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
}

impl RgbaImage {
    /// Returns the RGBA pixel at `(x, y)`, or `None` when out of bounds or when
    /// the pixel buffer is inconsistent with the declared dimensions.
    pub fn pixel(&self, x: u32, y: u32) -> Option<[u8; 4]> {
        if x >= self.width || y >= self.height {
            return None;
        }
        let offset = usize::try_from(y)
            .ok()?
            .checked_mul(usize::try_from(self.width).ok()?)?
            .checked_add(usize::try_from(x).ok()?)?
            .checked_mul(4)?;
        let pixel = self.pixels.get(offset..offset.checked_add(4)?)?;
        Some([pixel[0], pixel[1], pixel[2], pixel[3]])
    }

    pub fn is_valid(&self) -> bool {
        self.width > 0
            && self.height > 0
            && usize::try_from(self.width).ok().and_then(|width| {
                usize::try_from(self.height)
                    .ok()
                    .and_then(|height| width.checked_mul(height))
                    .and_then(|count| count.checked_mul(4))
            }) == Some(self.pixels.len())
    }
}

fn fallback_hash(seed: &str) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in seed.bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

/// Generates a deterministic, safe placeholder icon (rounded tile with a
/// two-tone glyph) for an app when no remote icon can be loaded or converted.
pub fn fallback_raster(seed: &str, size: u32) -> RgbaImage {
    let size = size.clamp(1, MAX_ICON_DIMENSION);
    let hash = fallback_hash(seed);
    let base = [
        (hash & 0xff) as u8,
        ((hash >> 8) & 0xff) as u8,
        ((hash >> 16) & 0xff) as u8,
    ];
    let accent = [
        base[0].wrapping_add(96),
        base[1].wrapping_add(96),
        base[2].wrapping_add(96),
    ];
    let side = usize::try_from(size).expect("clamped icon dimension fits in usize");
    let mut pixels = vec![0u8; side * side * 4];
    let corner = (size as f32 * 0.18).max(1.0);
    let radius = (size as f32 / 2.0 - corner).max(0.0);
    let center = (size as f32 - 1.0) / 2.0;
    let band = (hash >> 24) % 3;
    let inner = size / 4;
    let darken = i16::from(base[0]) + i16::from(base[1]) + i16::from(base[2]) > 620;
    for y in 0..size {
        for x in 0..size {
            let fx = x as f32;
            let fy = y as f32;
            let dx = (fx - center).abs() - radius;
            let dy = (fy - center).abs() - radius;
            let distance = dx.max(0.0).hypot(dy.max(0.0)) + dx.min(0.0).max(dy.min(0.0));
            let offset = (usize::try_from(y).expect("icon y fits in usize") * side
                + usize::try_from(x).expect("icon x fits in usize"))
                * 4;
            if distance > corner {
                continue;
            }
            let mut color = base;
            let in_glyph = x >= inner
                && x < size - inner
                && y >= inner
                && y < size - inner
                && match band {
                    0 => y < size / 2 || x < size / 2,
                    1 => (x + y) % (size.max(2) / 3 + 1) < 2,
                    _ => x < size / 2 || y < size / 2,
                };
            if in_glyph {
                color = accent;
            }
            if darken {
                color = [color[0] / 2, color[1] / 2, color[2] / 2];
            }
            pixels[offset] = color[0];
            pixels[offset + 1] = color[1];
            pixels[offset + 2] = color[2];
            pixels[offset + 3] = 255;
        }
    }
    RgbaImage {
        width: size,
        height: size,
        pixels,
    }
}

/// Reads the newest remote icons from the existing guest-side streaming helper
/// in `omsubsys-core` (`remote::icons`, which runs `remote/icons.py` over the
/// platform SSH command builder). Callers pass the returned map to
/// [`IconCache::store_catalogue`].
pub fn fetch_remote_icons(
    platform: &dyn Platform,
    host: &Host,
    apps: &[App],
) -> Result<omsubsys_core::Task<Icons>, String> {
    remote::icons(platform, host, apps)
}

/// On-disk icon cache payload: magic, format byte and validated icon bytes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CachedIcon {
    pub format: IconFormat,
    pub bytes: Vec<u8>,
}

impl CachedIcon {
    pub fn new(bytes: &[u8]) -> Result<Self, IconError> {
        let format = validate_icon(bytes)?;
        Ok(Self {
            format,
            bytes: bytes.to_vec(),
        })
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut encoded = Vec::with_capacity(CACHE_MAGIC.len() + 1 + self.bytes.len());
        encoded.extend_from_slice(CACHE_MAGIC);
        encoded.push(self.format.as_byte());
        encoded.extend_from_slice(&self.bytes);
        encoded
    }

    pub fn decode(encoded: &[u8]) -> Result<Self, IconError> {
        if encoded.len() < CACHE_MAGIC.len() + 1 || &encoded[..CACHE_MAGIC.len()] != CACHE_MAGIC {
            return Err(IconError::InvalidCache("bad cache magic".into()));
        }
        let format = IconFormat::from_byte(encoded[CACHE_MAGIC.len()])
            .ok_or_else(|| IconError::InvalidCache("unknown cached format".into()))?;
        let bytes = &encoded[CACHE_MAGIC.len() + 1..];
        let validated = validate_icon(bytes)?;
        if validated != format {
            return Err(IconError::InvalidCache("cached format mismatch".into()));
        }
        Ok(Self {
            format,
            bytes: bytes.to_vec(),
        })
    }
}

/// Outcome of storing a remote icon catalogue.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CatalogueStoreReport {
    /// Icons validated and written to the cache.
    pub stored: usize,
    /// Icons rejected as invalid or failed to write.
    pub failed: usize,
    /// First failure with its app id, for diagnostics and logging.
    pub first_error: Option<String>,
}

impl CatalogueStoreReport {
    pub fn is_complete(&self) -> bool {
        self.failed == 0
    }
}

fn store_catalogue_entries(
    icons: &Icons,
    mut store: impl FnMut(&str, &[u8]) -> Result<IconFormat, String>,
) -> CatalogueStoreReport {
    let mut report = CatalogueStoreReport::default();
    for (app_id, bytes) in icons {
        match store(app_id, bytes.as_ref()) {
            Ok(_) => report.stored += 1,
            Err(error) => {
                report.failed += 1;
                if report.first_error.is_none() {
                    report.first_error = Some(format!("{app_id}: {error}"));
                }
            }
        }
    }
    report
}

/// Owner-only icon cache below `%LOCALAPPDATA%\omsubsys\icons`.
pub struct IconCache {
    app_data: AppData,
}

impl IconCache {
    pub fn open() -> io::Result<Self> {
        Ok(Self {
            app_data: AppData::open("omsubsys")?,
        })
    }

    /// Validated relative cache path for machine+app.
    ///
    /// Both identity fields are validated before hashing, so callers cannot
    /// use invalid identity values to address unexpected cache entries. The
    /// filename components are still deterministic hex hashes.
    pub fn relative_path(machine_identity: &str, app_id: &str) -> Result<String, String> {
        crate::taskbar::validate_identity_fields(machine_identity, app_id)?;
        Ok(format!(
            "icons/{}/{}.bin",
            crate::taskbar::machine_key(machine_identity),
            crate::taskbar::app_key(machine_identity, app_id)
        ))
    }

    /// Absolute cache path for tests/diagnostics.
    pub fn path(&self, machine_identity: &str, app_id: &str) -> Result<PathBuf, String> {
        Ok(self
            .app_data
            .root()
            .join(Self::relative_path(machine_identity, app_id)?))
    }

    /// Validates and atomically stores an icon for machine+app.
    pub fn store(
        &self,
        machine_identity: &str,
        app_id: &str,
        bytes: &[u8],
    ) -> Result<IconFormat, String> {
        crate::taskbar::validate_identity_fields(machine_identity, app_id)?;
        let relative = Self::relative_path(machine_identity, app_id)?;
        let cached = CachedIcon::new(bytes).map_err(|error| error.to_string())?;
        self.app_data
            .write_file(relative, &cached.encode())
            .map_err(|error| format!("failed to write icon cache: {error}"))?;
        Ok(cached.format)
    }

    /// Stores every valid icon from a `remote::Icons` map (desktop id -> PNG).
    /// Invalid entries are skipped so the raster fallback applies. Returns a
    /// report with stored/failed counts and the first failure reason so cache
    /// write failures are not silently indistinguishable from invalid icons.
    pub fn store_catalogue(&self, machine_identity: &str, icons: &Icons) -> CatalogueStoreReport {
        store_catalogue_entries(icons, |app_id, bytes| {
            self.store(machine_identity, app_id, bytes)
        })
    }

    /// Loads a cached icon, removing corrupt entries instead of returning them.
    pub fn load(&self, machine_identity: &str, app_id: &str) -> Option<Vec<u8>> {
        let relative = Self::relative_path(machine_identity, app_id).ok()?;
        let encoded = match self.app_data.read_file(&relative) {
            Ok(encoded) => encoded,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return None,
            Err(_) => return None,
        };
        match CachedIcon::decode(&encoded) {
            Ok(cached) => Some(cached.bytes),
            Err(_) => {
                let _ = self.invalidate(machine_identity, app_id);
                None
            }
        }
    }

    /// Removes one cached icon (for refresh/invalidation). Returns whether a
    /// file existed.
    pub fn invalidate(&self, machine_identity: &str, app_id: &str) -> io::Result<bool> {
        let path = self
            .path(machine_identity, app_id)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error))?;
        match std::fs::remove_file(path) {
            Ok(()) => Ok(true),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(error) => Err(error),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tiny_png(width: u32, height: u32) -> Vec<u8> {
        let mut bytes = b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR".to_vec();
        bytes.extend_from_slice(&width.to_be_bytes());
        bytes.extend_from_slice(&height.to_be_bytes());
        bytes.extend_from_slice(&[8, 6, 0, 0, 0]);
        bytes
    }

    #[test]
    fn validates_png_ico_bmp_and_xpm_payloads() {
        assert_eq!(validate_icon(&tiny_png(128, 128)), Ok(IconFormat::Png));
        assert_eq!(validate_icon(&tiny_png(16, 32)), Ok(IconFormat::Png));
        assert!(matches!(
            validate_icon(&tiny_png(300, 128)),
            Err(IconError::InvalidPng(_))
        ));
        let mut bad_depth = tiny_png(32, 32);
        bad_depth[25] = 2;
        bad_depth[24] = 1;
        assert!(validate_icon(&bad_depth).is_err());
        let mut truncated = tiny_png(32, 32);
        truncated.truncate(20);
        assert!(matches!(
            validate_icon(&truncated),
            Err(IconError::InvalidPng(_))
        ));

        let ico = b"\x00\x00\x01\x00\x01\x00\x10\x10\x00\x00\x01\x00\x20\x00\x04\x00\x00\x00\x16\x00\x00\x00data";
        assert_eq!(validate_icon(ico), Ok(IconFormat::Ico));
        let mut bad_ico = ico.to_vec();
        bad_ico[14] = 0xff;
        assert!(validate_icon(&bad_ico).is_err());

        let mut bmp = vec![0u8; 54];
        bmp[..2].copy_from_slice(b"BM");
        bmp[2..6].copy_from_slice(&54u32.to_le_bytes());
        bmp[14..18].copy_from_slice(&40u32.to_le_bytes());
        bmp[18..22].copy_from_slice(&32i32.to_le_bytes());
        bmp[22..26].copy_from_slice(&32i32.to_le_bytes());
        assert_eq!(validate_icon(&bmp), Ok(IconFormat::Bmp));

        let xpm = b"/* XPM */\nstatic char *icon[] = {\n\"16 16 1 1\",\n\"a c #ff0000\",\n\"aaaaaaaaaaaaaaaa\"};\n";
        assert_eq!(validate_icon(xpm), Ok(IconFormat::Xpm));

        assert_eq!(sniff_format(&tiny_png(32, 32)), Some(IconFormat::Png));
        assert_eq!(validate_icon(&[]), Err(IconError::Empty));
        assert_eq!(
            validate_icon(&vec![0u8; MAX_ICON_BYTES + 1]),
            Err(IconError::TooLarge)
        );
        assert_eq!(
            validate_icon(b"not an icon at all"),
            Err(IconError::UnsupportedFormat)
        );
    }

    #[test]
    fn cache_entries_round_trip_and_reject_corruption() {
        let bytes = tiny_png(64, 64);
        let cached = CachedIcon::new(&bytes).expect("valid png");
        assert_eq!(cached.format, IconFormat::Png);
        let encoded = cached.encode();
        let decoded = CachedIcon::decode(&encoded).expect("round trip");
        assert_eq!(decoded, cached);

        let mut wrong_magic = encoded.clone();
        wrong_magic[0] = b'X';
        assert!(CachedIcon::decode(&wrong_magic).is_err());

        let mut wrong_format = encoded.clone();
        wrong_format[8] = IconFormat::Ico.as_byte();
        assert!(CachedIcon::decode(&wrong_format).is_err());

        let mut bad_bytes = encoded;
        bad_bytes.truncate(10);
        assert!(CachedIcon::decode(&bad_bytes).is_err());
        assert!(CachedIcon::new(b"nope").is_err());
    }

    #[test]
    fn fallback_raster_is_deterministic_valid_and_has_transparent_corners() {
        let first = fallback_raster("studio:firefox.desktop", 64);
        let second = fallback_raster("studio:firefox.desktop", 64);
        assert_eq!(first, second);
        assert_eq!(first.width, 64);
        assert_eq!(first.height, 64);
        assert_eq!(first.pixels.len(), 64 * 64 * 4);
        assert_eq!(first.pixel(0, 0), Some([0, 0, 0, 0]));
        assert_eq!(first.pixel(32, 32).map(|pixel| pixel[3]), Some(255));
        assert_eq!(first.pixel(64, 0), None);
        assert_eq!(first.pixel(0, 64), None);
        assert_eq!(first.pixel(u32::MAX, u32::MAX), None);
        assert_ne!(first, fallback_raster("studio:paint.desktop", 64));

        let clamped = fallback_raster("x", 1000);
        assert_eq!(clamped.width, MAX_ICON_DIMENSION);
        let tiny = fallback_raster("x", 1);
        assert_eq!(tiny.pixels.len(), 4);
        assert!(tiny.is_valid());
        assert_eq!(tiny.pixel(0, 0).map(|pixel| pixel[3]), Some(tiny.pixels[3]));

        // A manually constructed image with truncated pixels cannot panic.
        let malformed = RgbaImage {
            width: 4,
            height: 4,
            pixels: vec![0; 4],
        };
        assert!(!malformed.is_valid());
        assert_eq!(malformed.pixel(1, 0), None);
    }

    #[test]
    fn relative_paths_validate_identity_inputs_and_hash_components() {
        let relative = IconCache::relative_path("studio", "firefox.desktop").expect("valid");
        assert!(relative.starts_with("icons/"));
        assert!(relative.ends_with(".bin"));
        assert!(!relative.contains(".."));
        assert!(!relative.contains("firefox"));
        assert!(IconCache::relative_path("../", "firefox.desktop").is_err());
        assert!(IconCache::relative_path("studio", "bad\napp").is_err());
        assert!(IconCache::relative_path("", "firefox.desktop").is_err());
    }

    #[test]
    fn store_catalogue_reports_failures_with_first_error() {
        let mut icons = Icons::new();
        icons.insert("good".into(), std::sync::Arc::from(&tiny_png(16, 16)[..]));
        icons.insert("bad".into(), std::sync::Arc::from(&b"not an icon"[..]));
        let report = store_catalogue_entries(&icons, |app_id, bytes| {
            if app_id == "bad" {
                return Err("invalid payload".into());
            }
            CachedIcon::new(bytes)
                .map(|cached| cached.format)
                .map_err(|error| error.to_string())
        });
        assert_eq!(report.stored, 1);
        assert_eq!(report.failed, 1);
        assert!(!report.is_complete());
        assert!(
            report
                .first_error
                .as_deref()
                .is_some_and(|error| error.contains("bad") && error.contains("invalid payload"))
        );
    }
}
