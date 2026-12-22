//! Shared aspect-fit geometry for rendering and pointer mapping.
//!
//! The renderer uses 96 DPI so one Direct2D unit equals one physical client pixel.

/// Width and height in physical pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct PixelSize {
    pub width: u32,
    pub height: u32,
}

impl PixelSize {
    pub const fn new(width: u32, height: u32) -> Self {
        Self { width, height }
    }

    pub const fn is_empty(self) -> bool {
        self.width == 0 || self.height == 0
    }
}

/// Width and height in device-independent logical units (96 per inch).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct LogicalSize {
    pub width: u32,
    pub height: u32,
}

impl LogicalSize {
    pub const fn new(width: u32, height: u32) -> Self {
        Self { width, height }
    }
}

/// An axis-aligned rectangle in a client-area pixel grid.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct PixelRect {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

impl PixelRect {
    pub const fn new(x: u32, y: u32, width: u32, height: u32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    pub const fn right(self) -> u32 {
        self.x.saturating_add(self.width)
    }

    pub const fn bottom(self) -> u32 {
        self.y.saturating_add(self.height)
    }

    pub const fn contains(self, x: u32, y: u32) -> bool {
        x >= self.x && y >= self.y && x < self.right() && y < self.bottom()
    }
}

/// A point in source-frame pixel coordinates.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct PixelPoint {
    pub x: u32,
    pub y: u32,
}

/// Window DPI from `WM_DPICHANGED` or `GetDpiForWindow`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Dpi {
    pub x: u32,
    pub y: u32,
}

impl Default for Dpi {
    fn default() -> Self {
        Self::STANDARD
    }
}

impl Dpi {
    /// 96 DPI is the Windows scaling baseline (100%).
    pub const STANDARD: Self = Self { x: 96, y: 96 };

    pub const fn new(x: u32, y: u32) -> Self {
        Self { x, y }
    }

    pub const fn uniform(dpi: u32) -> Self {
        Self { x: dpi, y: dpi }
    }

    /// Converts logical units to physical client pixels, rounding half up.
    pub fn logical_to_physical(self, logical: LogicalSize) -> PixelSize {
        let width = scale_round(logical.width, self.x);
        let height = scale_round(logical.height, self.y);
        PixelSize::new(width, height)
    }

    /// Converts physical pixels back to logical units, rounding half up.
    pub fn physical_to_logical(self, physical: PixelSize) -> LogicalSize {
        if !self.is_valid() {
            return LogicalSize::new(physical.width, physical.height);
        }
        LogicalSize::new(
            unscale_round(physical.width, self.x),
            unscale_round(physical.height, self.y),
        )
    }

    pub fn scale_x(self) -> f64 {
        f64::from(self.x) / 96.0
    }

    fn is_valid(self) -> bool {
        self.x > 0 && self.y > 0
    }
}

/// Physical client metrics of a host window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ViewMetrics {
    pub client: PixelSize,
    pub dpi: Dpi,
}

impl ViewMetrics {
    pub const fn new(client: PixelSize, dpi: Dpi) -> Self {
        Self { client, dpi }
    }

    /// Builds metrics from the logical client size Windows reports around a
    /// `WM_DPICHANGED` transition.
    pub fn from_logical(logical: LogicalSize, dpi: Dpi) -> Self {
        let dpi = if dpi.is_valid() { dpi } else { Dpi::STANDARD };
        Self {
            client: dpi.logical_to_physical(logical),
            dpi,
        }
    }

    pub fn aspect_fit(self, frame: PixelSize) -> Option<AspectFit> {
        aspect_fit(frame, self.client)
    }

    pub fn pointer_to_frame(self, frame: PixelSize, x: u32, y: u32) -> Option<PixelPoint> {
        pointer_to_frame(frame, self.client, x, y)
    }
}

/// Result of fitting a frame inside a viewport.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AspectFit {
    /// Destination rectangle in viewport pixels, centered with letterbox bars.
    pub dest: PixelRect,
    /// Uniform frame-to-viewport pixel scale (`dest.width / frame.width`).
    pub scale: f64,
}

/// Centered aspect-fit geometry with integer, deterministic pixel boundaries.
///
/// Returns `None` for an empty frame or viewport. The destination rectangle
/// has at least one pixel in each axis and never exceeds the viewport. When
/// the leftover pixels are odd the extra pixel goes on the right or bottom.
pub fn aspect_fit(frame: PixelSize, viewport: PixelSize) -> Option<AspectFit> {
    if frame.is_empty() || viewport.is_empty() {
        return None;
    }
    let fw = u128::from(frame.width);
    let fh = u128::from(frame.height);
    let vw = u128::from(viewport.width);
    let vh = u128::from(viewport.height);

    let (dest_width, dest_height) = if fw * vh <= vw * fh {
        let width = round_div(vh * fw, fh).clamp(1, vw) as u32;
        (width, viewport.height)
    } else {
        let height = round_div(vw * fh, fw).clamp(1, vh) as u32;
        (viewport.width, height)
    };

    let x = (viewport.width - dest_width) / 2;
    let y = (viewport.height - dest_height) / 2;
    Some(AspectFit {
        dest: PixelRect::new(x, y, dest_width, dest_height),
        scale: f64::from(dest_width) / f64::from(frame.width),
    })
}

/// Maps a destination pixel inside `dest` to its nearest source-frame pixel.
///
/// Sampling is at destination texel centers, matching nearest-neighbour
/// rasterisation and avoiding drift at non-integer scales.
pub fn map_dest_to_source(frame: PixelSize, dest: PixelRect, x: u32, y: u32) -> Option<PixelPoint> {
    if frame.is_empty() || dest.width == 0 || dest.height == 0 || !dest.contains(x, y) {
        return None;
    }
    let dx = u128::from(x - dest.x);
    let dy = u128::from(y - dest.y);
    let dest_w = u128::from(dest.width);
    let dest_h = u128::from(dest.height);
    let src_x = ((2 * dx + 1) * u128::from(frame.width)) / (2 * dest_w);
    let src_y = ((2 * dy + 1) * u128::from(frame.height)) / (2 * dest_h);
    Some(PixelPoint {
        x: u32::try_from(src_x)
            .unwrap_or(frame.width - 1)
            .min(frame.width - 1),
        y: u32::try_from(src_y)
            .unwrap_or(frame.height - 1)
            .min(frame.height - 1),
    })
}

/// Maps a physical client pixel to the source-frame pixel shown there.
///
/// Returns `None` for letterbox pixels outside the fitted frame.
pub fn pointer_to_frame(
    frame: PixelSize,
    viewport: PixelSize,
    client_x: u32,
    client_y: u32,
) -> Option<PixelPoint> {
    let fit = aspect_fit(frame, viewport)?;
    map_dest_to_source(frame, fit.dest, client_x, client_y)
}

fn round_div(numerator: u128, denominator: u128) -> u128 {
    (numerator + denominator / 2) / denominator
}

/// Multiplies `value` by `dpi / 96`, rounding half up.
fn scale_round(value: u32, dpi: u32) -> u32 {
    let scaled = (u128::from(value) * u128::from(dpi) + 48) / 96;
    u32::try_from(scaled).unwrap_or(u32::MAX)
}

/// Multiplies `value` by `96 / dpi`, rounding half up.
fn unscale_round(value: u32, dpi: u32) -> u32 {
    let scaled = (u128::from(value) * 96 + u128::from(dpi) / 2) / u128::from(dpi);
    u32::try_from(scaled).unwrap_or(u32::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fit(frame: (u32, u32), viewport: (u32, u32)) -> AspectFit {
        aspect_fit(
            PixelSize::new(frame.0, frame.1),
            PixelSize::new(viewport.0, viewport.1),
        )
        .expect("non-empty sizes")
    }

    #[test]
    fn exact_size_fills_viewport() {
        let result = fit((320, 200), (320, 200));
        assert_eq!(result.dest, PixelRect::new(0, 0, 320, 200));
        assert_eq!(result.scale, 1.0);
    }

    #[test]
    fn wide_viewport_letterboxes_top_and_bottom() {
        let result = fit((640, 360), (800, 600));
        assert_eq!(result.dest, PixelRect::new(0, 75, 800, 450));
        assert!((result.scale - 1.25).abs() < f64::EPSILON);
    }

    #[test]
    fn wide_frame_in_tall_viewport_letterboxes_top_and_bottom() {
        let result = fit((16, 9), (400, 600));
        // Width-limited: height = round(400 * 9 / 16) = 225.
        assert_eq!(result.dest, PixelRect::new(0, 187, 400, 225));
        assert_eq!(result.dest.bottom(), 412);
        assert_eq!(600 - result.dest.bottom(), 188);
    }

    #[test]
    fn tall_frame_in_wide_viewport_pillarboxes_left_and_right() {
        let result = fit((640, 360), (800, 300));
        // Height-limited: width = round(300 * 640 / 360) = 533.
        assert_eq!(result.dest, PixelRect::new(133, 0, 533, 300));
        assert_eq!(result.dest.right(), 666);
        assert_eq!(800 - result.dest.right(), 134);
    }

    #[test]
    fn narrow_frame_is_height_limited() {
        let result = fit((300, 600), (800, 600));
        assert_eq!(result.dest, PixelRect::new(250, 0, 300, 600));
    }

    #[test]
    fn rounding_is_half_up_without_overflow() {
        let result = fit((3, 2), (5, 5));
        assert_eq!(result.dest, PixelRect::new(0, 1, 5, 3));

        let huge = aspect_fit(
            PixelSize::new(u32::MAX, u32::MAX - 1),
            PixelSize::new(u32::MAX - 7, u32::MAX),
        )
        .expect("huge sizes fit");
        assert!(huge.dest.width <= u32::MAX - 7);
        assert!(huge.dest.height > 0);
    }

    #[test]
    fn empty_frame_or_viewport_has_no_fit() {
        assert!(aspect_fit(PixelSize::new(0, 10), PixelSize::new(10, 10)).is_none());
        assert!(aspect_fit(PixelSize::new(10, 0), PixelSize::new(10, 10)).is_none());
        assert!(aspect_fit(PixelSize::new(10, 10), PixelSize::new(0, 10)).is_none());
        assert!(aspect_fit(PixelSize::new(10, 10), PixelSize::new(10, 0)).is_none());
    }

    #[test]
    fn exact_scale_maps_every_pixel_identity() {
        let frame = PixelSize::new(4, 3);
        let dest = PixelRect::new(2, 1, 4, 3);
        for y in 1..4 {
            for x in 2..6 {
                assert_eq!(
                    map_dest_to_source(frame, dest, x, y),
                    Some(PixelPoint { x: x - 2, y: y - 1 })
                );
            }
        }
    }

    #[test]
    fn mapping_uses_texel_centers_for_upscale_and_downscale() {
        let frame = PixelSize::new(2, 2);
        // 2 -> 5: source column 0,0,1,1,1 at destination 0..5.
        let cols: Vec<u32> = (0..5)
            .map(|x| {
                map_dest_to_source(frame, PixelRect::new(0, 0, 5, 5), x, 0)
                    .expect("inside dest")
                    .x
            })
            .collect();
        assert_eq!(cols, vec![0, 0, 1, 1, 1]);

        // 4 -> 2: source column 1, 3.
        let frame4 = PixelSize::new(4, 4);
        let cols: Vec<u32> = (0..2)
            .map(|x| {
                map_dest_to_source(frame4, PixelRect::new(0, 0, 2, 2), x, 0)
                    .expect("inside dest")
                    .x
            })
            .collect();
        assert_eq!(cols, vec![1, 3]);
    }

    #[test]
    fn mapping_rejects_letterbox_and_out_of_bounds() {
        let frame = PixelSize::new(2, 2);
        let viewport = PixelSize::new(10, 4);
        // dest = x 3..7, y 0..4.
        assert_eq!(pointer_to_frame(frame, viewport, 2, 1), None);
        assert_eq!(pointer_to_frame(frame, viewport, 7, 1), None);
        assert_eq!(pointer_to_frame(frame, viewport, 3, 4), None);
        let inside = pointer_to_frame(frame, viewport, 3, 0).expect("inside frame");
        assert_eq!(inside, PixelPoint { x: 0, y: 0 });
        let inside = pointer_to_frame(frame, viewport, 6, 3).expect("inside frame");
        assert_eq!(inside, PixelPoint { x: 1, y: 1 });
    }

    #[test]
    fn dpi_scales_logical_sizes() {
        assert_eq!(
            Dpi::STANDARD.logical_to_physical(LogicalSize::new(800, 600)),
            PixelSize::new(800, 600)
        );
        assert_eq!(
            Dpi::uniform(120).logical_to_physical(LogicalSize::new(801, 601)),
            PixelSize::new(1001, 751)
        );
        assert_eq!(
            Dpi::uniform(144).logical_to_physical(LogicalSize::new(800, 600)),
            PixelSize::new(1200, 900)
        );
        assert_eq!(
            Dpi::uniform(192).logical_to_physical(LogicalSize::new(800, 600)),
            PixelSize::new(1600, 1200)
        );
        assert_eq!(
            Dpi::uniform(144).physical_to_logical(PixelSize::new(1200, 900)),
            LogicalSize::new(800, 600)
        );
    }

    #[test]
    fn dpi_change_scales_fitted_rect_proportionally() {
        let frame = PixelSize::new(640, 360);
        let logical = LogicalSize::new(800, 600);

        let at_100 = ViewMetrics::from_logical(logical, Dpi::uniform(96));
        let fit_100 = at_100.aspect_fit(frame).expect("fits");
        assert_eq!(fit_100.dest, PixelRect::new(0, 75, 800, 450));

        let at_150 = ViewMetrics::from_logical(logical, Dpi::uniform(144));
        let fit_150 = at_150.aspect_fit(frame).expect("fits");
        // 1200x900 client: dest height = round(1200 * 360 / 640) = 675, y = (900 - 675) / 2 = 112.
        assert_eq!(fit_150.dest, PixelRect::new(0, 112, 1200, 675));
        assert!((fit_150.scale - fit_100.scale * 1.5).abs() < 1e-9);

        let at_200 = ViewMetrics::from_logical(logical, Dpi::uniform(192));
        let fit_200 = at_200.aspect_fit(frame).expect("fits");
        assert_eq!(fit_200.dest, PixelRect::new(0, 150, 1600, 900));
        assert!((fit_200.scale - fit_100.scale * 2.0).abs() < 1e-9);
    }

    #[test]
    fn dpi_change_keeps_pointer_mapping_consistent() {
        let frame = PixelSize::new(2, 2);
        let logical = LogicalSize::new(10, 4);

        let at_100 = ViewMetrics::from_logical(logical, Dpi::uniform(96));
        let at_200 = ViewMetrics::from_logical(logical, Dpi::uniform(192));

        // Letterbox on the left at 100% (dest x 3..7); scaled at 200% (dest x 6..14).
        assert_eq!(at_100.pointer_to_frame(frame, 2, 2), None);
        assert_eq!(
            at_200.pointer_to_frame(frame, 7, 2),
            Some(PixelPoint { x: 0, y: 0 })
        );
        assert_eq!(
            at_200.pointer_to_frame(frame, 12, 2),
            Some(PixelPoint { x: 1, y: 0 })
        );
        assert_eq!(at_200.pointer_to_frame(frame, 14, 2), None);
        assert_eq!(at_200.pointer_to_frame(frame, 5, 2), None);
    }

    #[test]
    fn pointer_mapping_matches_guest_point_at_100_150_200_and_across_monitors() {
        let frame = PixelSize::new(640, 360);
        let logical = LogicalSize::new(800, 600);

        // Tester clicks the centre and a quarter point of the rendered frame
        // on every scaling level; physical client sizes scale with the monitor
        // DPI while the guest point stays the same (no double scaling).
        for dpi in [96u32, 144, 192] {
            let metrics = ViewMetrics::from_logical(logical, Dpi::uniform(dpi));
            let scale = f64::from(dpi) / 96.0;
            assert_eq!(
                metrics.client,
                PixelSize::new(
                    (f64::from(800) * scale).round() as u32,
                    (f64::from(600) * scale).round() as u32
                )
            );
            // Fit at 800x600 logical is (0, 75, 800, 450) at 100%.
            let center_x = (400.0 * scale).round() as u32;
            let center_y = (300.0 * scale).round() as u32;
            let quarter_x = (200.0 * scale).round() as u32;
            let quarter_y = (187.5 * scale).round() as u32;
            assert_eq!(
                metrics.pointer_to_frame(frame, center_x, center_y),
                Some(PixelPoint { x: 320, y: 180 }),
                "centre at {dpi} DPI"
            );
            assert_eq!(
                metrics.pointer_to_frame(frame, quarter_x, quarter_y),
                Some(PixelPoint { x: 160, y: 90 }),
                "quarter point at {dpi} DPI"
            );
            // Top letterbox margin above the fitted frame is rejected.
            let fit = metrics.aspect_fit(frame).expect("fits");
            assert!(fit.dest.y > 0, "letterbox at {dpi} DPI");
            assert_eq!(
                metrics.pointer_to_frame(frame, center_x, fit.dest.y - 1),
                None,
                "top letterbox at {dpi} DPI"
            );
        }

        // Dragging from a 100% monitor to a 150% monitor changes the physical
        // client size; ViewMetrics built from the physical client pixels and
        // the new DPI maps scaled physical points to the identical guest point
        // without applying DPI scaling a second time.
        let on_100 = ViewMetrics::new(PixelSize::new(800, 600), Dpi::uniform(96));
        let on_150 = ViewMetrics::new(PixelSize::new(1200, 900), Dpi::uniform(144));
        let on_200 = ViewMetrics::new(PixelSize::new(1600, 1200), Dpi::uniform(192));
        let cases: [(ViewMetrics, f64); 3] = [(on_100, 1.0), (on_150, 1.5), (on_200, 2.0)];
        for (metrics, scale) in cases {
            let x = (600.0 * scale).round() as u32;
            let y = (300.0 * scale).round() as u32;
            assert_eq!(
                metrics.pointer_to_frame(frame, x, y),
                Some(PixelPoint { x: 480, y: 180 })
            );
        }
    }
}
