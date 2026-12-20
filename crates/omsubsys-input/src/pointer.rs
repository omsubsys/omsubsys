//! Pointer geometry, buttons and wheel normalisation.
//!
//! Pointer positions arrive in physical client pixels. Mapping reuses the
//! viewer's centered aspect-fit/letterbox geometry so rendering and input can
//! never disagree about where a frame pixel landed.

pub use omsubsys_viewer::geometry::{PixelPoint, PixelSize, ViewMetrics};

use omsubsys_viewer::geometry::map_dest_to_source;

/// Host pointer buttons mapped to X11 core buttons.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PointerButton {
    Left,
    Middle,
    Right,
    X1,
    X2,
}

impl PointerButton {
    /// X11 core button number for this host button.
    ///
    /// The pinned Linux bridge agent accepts only core buttons 1 through 5,
    /// where 4 and 5 are wheel up/down. Side buttons (`X1`/`X2`) have no
    /// bridge-safe core number and are reported unsupported instead of being
    /// sent as wheel events.
    pub const fn x11_button(self) -> Option<u8> {
        match self {
            Self::Left => Some(1),
            Self::Middle => Some(2),
            Self::Right => Some(3),
            Self::X1 | Self::X2 => None,
        }
    }

    /// Maps a `WM_*BUTTON*` message selector to a host button.
    pub const fn from_windows_message(message: u32) -> Option<Self> {
        // WM_LBUTTONDOWN/UP, WM_RBUTTONDOWN/UP, WM_MBUTTONDOWN/UP,
        // WM_XBUTTONDOWN/UP. The caller passes the low word of wparam for the
        // X buttons using `from_windows_xbutton`.
        match message {
            0x0201 | 0x0202 => Some(Self::Left),
            0x0204 | 0x0205 => Some(Self::Right),
            0x0207 | 0x0208 => Some(Self::Middle),
            0x020b | 0x020c => Some(Self::X1),
            _ => None,
        }
    }

    /// Resolves `XBUTTON1`/`XBUTTON2` from an X-button message's high word.
    pub const fn from_windows_xbutton(button: u16) -> Option<Self> {
        match button {
            1 => Some(Self::X1),
            2 => Some(Self::X2),
            _ => None,
        }
    }
}

/// One wheel notch in Windows `WHEEL_DELTA` units.
pub const WHEEL_DELTA: i32 = 120;
/// Upper bound on wheel notches emitted by a single event to avoid flooding.
pub const MAX_WHEEL_NOTCHES_PER_EVENT: u32 = 10;

/// Maps client pixels through the centered aspect-fit destination rectangle.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PointerMapper {
    frame: PixelSize,
    metrics: ViewMetrics,
}

impl PointerMapper {
    pub const fn new(frame: PixelSize, metrics: ViewMetrics) -> Self {
        Self { frame, metrics }
    }

    pub const fn frame(self) -> PixelSize {
        self.frame
    }

    pub const fn metrics(self) -> ViewMetrics {
        self.metrics
    }

    /// Maps a client pixel inside the fitted frame. Returns `None` for
    /// letterbox/pillarbox margins, negative coordinates, empty geometry or
    /// out-of-range points.
    pub fn map_inside(&self, client_x: i32, client_y: i32) -> Option<PixelPoint> {
        if client_x < 0 || client_y < 0 {
            return None;
        }
        self.metrics.pointer_to_frame(
            self.frame,
            u32::try_from(client_x).ok()?,
            u32::try_from(client_y).ok()?,
        )
    }

    /// Maps any client coordinate to the nearest frame pixel, clamping
    /// letterbox margins and out-of-window drag coordinates to the fitted
    /// destination rectangle. Used while a pointer button is held so a drag
    /// continues to the frame edge.
    pub fn map_clamped(&self, client_x: i32, client_y: i32) -> Option<PixelPoint> {
        let fit = self.metrics.aspect_fit(self.frame)?;
        let dest = fit.dest;
        let max_x = i64::from(dest.right().checked_sub(1)?);
        let max_y = i64::from(dest.bottom().checked_sub(1)?);
        let x = i64::from(client_x).clamp(i64::from(dest.x), max_x);
        let y = i64::from(client_y).clamp(i64::from(dest.y), max_y);
        map_dest_to_source(self.frame, dest, x as u32, y as u32)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use omsubsys_viewer::geometry::{Dpi, LogicalSize};

    fn mapper(frame: (u32, u32), client: (u32, u32)) -> PointerMapper {
        PointerMapper::new(
            PixelSize::new(frame.0, frame.1),
            ViewMetrics::new(PixelSize::new(client.0, client.1), Dpi::STANDARD),
        )
    }

    #[test]
    fn exact_fit_maps_pixels_identity() {
        let map = mapper((320, 200), (320, 200));
        assert_eq!(map.map_inside(0, 0), Some(PixelPoint { x: 0, y: 0 }));
        assert_eq!(
            map.map_inside(319, 199),
            Some(PixelPoint { x: 319, y: 199 })
        );
        assert_eq!(map.map_clamped(-5, -5), Some(PixelPoint { x: 0, y: 0 }));
        assert_eq!(
            map.map_clamped(1000, 1000),
            Some(PixelPoint { x: 319, y: 199 })
        );
    }

    #[test]
    fn wide_frame_letterboxes_and_rejects_margins() {
        // 640x360 frame in 800x600 client: dest (0, 75, 800, 450).
        let map = mapper((640, 360), (800, 600));
        assert_eq!(
            map.map_inside(400, 300),
            Some(PixelPoint { x: 320, y: 180 })
        );
        assert_eq!(map.map_inside(0, 75), Some(PixelPoint { x: 0, y: 0 }));
        assert_eq!(
            map.map_inside(799, 524),
            Some(PixelPoint { x: 639, y: 359 })
        );
        assert_eq!(map.map_inside(400, 74), None);
        assert_eq!(map.map_inside(400, 525), None);
        assert_eq!(map.map_inside(-1, 300), None);
        // Drag coordinates clamp to the frame edge instead of being dropped.
        assert_eq!(
            map.map_clamped(400, -100),
            Some(PixelPoint { x: 320, y: 0 })
        );
        assert_eq!(
            map.map_clamped(400, 900),
            Some(PixelPoint { x: 320, y: 359 })
        );
        assert_eq!(map.map_clamped(-50, 300), Some(PixelPoint { x: 0, y: 180 }));
    }

    #[test]
    fn tall_frame_pillarboxes_and_clamps_horizontally() {
        // 300x600 frame in 800x600 client: dest (250, 0, 300, 600).
        let map = mapper((300, 600), (800, 600));
        assert_eq!(map.map_inside(249, 100), None);
        assert_eq!(map.map_inside(250, 0), Some(PixelPoint { x: 0, y: 0 }));
        assert_eq!(
            map.map_inside(549, 599),
            Some(PixelPoint { x: 299, y: 599 })
        );
        assert_eq!(map.map_inside(550, 100), None);
        assert_eq!(
            map.map_clamped(-100, 100),
            Some(PixelPoint { x: 0, y: 100 })
        );
        assert_eq!(
            map.map_clamped(2000, 100),
            Some(PixelPoint { x: 299, y: 100 })
        );
    }

    #[test]
    fn dpi_metrics_scale_pointer_mapping_consistently() {
        let frame = PixelSize::new(640, 360);
        let logical = LogicalSize::new(800, 600);

        let at_100 =
            PointerMapper::new(frame, ViewMetrics::from_logical(logical, Dpi::uniform(96)));
        let at_200 =
            PointerMapper::new(frame, ViewMetrics::from_logical(logical, Dpi::uniform(192)));
        assert_eq!(
            at_100.map_inside(400, 300),
            Some(PixelPoint { x: 320, y: 180 })
        );
        assert_eq!(
            at_200.map_inside(800, 600),
            Some(PixelPoint { x: 320, y: 180 })
        );
        // The extra top letterbox doubles at 200% (y 150..1050).
        assert_eq!(at_200.map_inside(800, 149), None);
        assert_eq!(
            at_200.map_clamped(800, 0),
            Some(PixelPoint { x: 320, y: 0 })
        );
    }

    #[test]
    fn empty_geometry_never_maps() {
        let map = mapper((0, 360), (800, 600));
        assert_eq!(map.map_inside(400, 300), None);
        assert_eq!(map.map_clamped(400, 300), None);

        let map = mapper((640, 360), (0, 0));
        assert_eq!(map.map_inside(0, 0), None);
        assert_eq!(map.map_clamped(0, 0), None);
    }

    #[test]
    fn side_buttons_are_not_mapped_to_wheel_buttons() {
        assert_eq!(PointerButton::Left.x11_button(), Some(1));
        assert_eq!(PointerButton::Middle.x11_button(), Some(2));
        assert_eq!(PointerButton::Right.x11_button(), Some(3));
        assert_eq!(PointerButton::X1.x11_button(), None);
        assert_eq!(PointerButton::X2.x11_button(), None);
        assert_eq!(
            PointerButton::from_windows_message(0x0201),
            Some(PointerButton::Left)
        );
        assert_eq!(
            PointerButton::from_windows_xbutton(2),
            Some(PointerButton::X2)
        );
    }
}
