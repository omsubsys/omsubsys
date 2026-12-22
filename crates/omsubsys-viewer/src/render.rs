//! Platform-neutral reference renderer.
//!
//! The Windows Direct2D renderer and this software compositor both draw the
//! frame into `geometry::aspect_fit`'s integer destination rectangle using
//! nearest-neighbour sampling at texel centres. Tests exercise this reference
//! renderer with synthetic RGBA frames at many viewport sizes and DPI scales.
//! Direct2D output itself must still be validated on Windows hardware.

use crate::frame::Frame;
use crate::geometry::{PixelSize, aspect_fit, map_dest_to_source};

/// Opaque black letterbox background in BGRA order.
pub const LETTERBOX_BGRA: [u8; 4] = [0, 0, 0, 255];

/// Composits `frame` over an opaque `background` (BGRA) into a BGRA buffer.
///
/// The output is opaque (alpha 255), matching a premultiplied Direct2D target
/// cleared to an opaque background. Letterbox pixels receive `background`.
pub fn render_reference(frame: &Frame, viewport: PixelSize, background: [u8; 4]) -> Vec<u8> {
    render_reference_rows(frame, viewport, background).0
}

/// Renders into row order and returns `(bgra, width)` so tests can index.
pub fn render_reference_rows(
    frame: &Frame,
    viewport: PixelSize,
    background: [u8; 4],
) -> (Vec<u8>, usize) {
    let width = viewport.width as usize;
    let height = viewport.height as usize;
    let Some(byte_count) = width
        .checked_mul(height)
        .and_then(|count| count.checked_mul(4))
    else {
        return (Vec::new(), width);
    };
    let mut pixels = Vec::new();
    if pixels.try_reserve_exact(byte_count).is_err() {
        return (pixels, width);
    }
    let pixel_count = byte_count / 4;
    for _ in 0..pixel_count {
        pixels.extend_from_slice(&[background[0], background[1], background[2], 255]);
    }
    if let Some(fit) = aspect_fit(frame.size(), viewport) {
        let frame_size = frame.size();
        for dy in fit.dest.y..fit.dest.bottom() {
            for dx in fit.dest.x..fit.dest.right() {
                let Some(src) = map_dest_to_source(frame_size, fit.dest, dx, dy) else {
                    continue;
                };
                let Some(rgba) = frame.pixel(src.x, src.y) else {
                    continue;
                };
                let out = ((dy as usize) * width + dx as usize) * 4;
                let blended = blend_over(rgba, [background[0], background[1], background[2]]);
                pixels[out..out + 4].copy_from_slice(&blended);
            }
        }
    }
    (pixels, width)
}

/// Returns the BGRA pixel at `(x, y)` from a buffer produced above.
pub fn pixel_bgra(buffer: &[u8], viewport: PixelSize, x: u32, y: u32) -> Option<[u8; 4]> {
    if x >= viewport.width || y >= viewport.height {
        return None;
    }
    let index = (y as usize)
        .checked_mul(viewport.width as usize)?
        .checked_add(x as usize)?
        .checked_mul(4)?;
    let px = buffer.get(index..index.checked_add(4)?)?;
    Some([px[0], px[1], px[2], px[3]])
}

/// Alpha-blends straight RGBA over an opaque BGR background.
fn blend_over(rgba: [u8; 4], background_bgr: [u8; 3]) -> [u8; 4] {
    let alpha = u32::from(rgba[3]);
    let inverse = 255 - alpha;
    let channel = |source: u8, dest: u8| -> u8 {
        ((u32::from(source) * alpha + u32::from(dest) * inverse + 127) / 255) as u8
    };
    [
        channel(rgba[2], background_bgr[0]),
        channel(rgba[1], background_bgr[1]),
        channel(rgba[0], background_bgr[2]),
        255,
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frame::synthetic_frame;
    use crate::geometry::{Dpi, LogicalSize, ViewMetrics};

    fn solid_frame(width: u32, height: u32, rgba: [u8; 4]) -> Frame {
        let mut data = Vec::with_capacity(width as usize * height as usize * 4);
        for _ in 0..width * height {
            data.extend_from_slice(&rgba);
        }
        Frame::new(width, height, data).expect("valid solid frame")
    }

    /// 2x2 frame: red, green / blue, yellow (straight RGBA, opaque).
    fn quadrant_frame() -> Frame {
        Frame::new(
            2,
            2,
            vec![
                255, 0, 0, 255, // top-left red
                0, 255, 0, 255, // top-right green
                0, 0, 255, 255, // bottom-left blue
                255, 255, 0, 255, // bottom-right yellow
            ],
        )
        .expect("valid quadrants")
    }

    // Expected BGRA for the quadrant colours.
    const RED_BGRA: [u8; 4] = [0, 0, 255, 255];
    const GREEN_BGRA: [u8; 4] = [0, 255, 0, 255];
    const BLUE_BGRA: [u8; 4] = [255, 0, 0, 255];
    const YELLOW_BGRA: [u8; 4] = [0, 255, 255, 255];

    #[test]
    fn exact_size_is_pixel_identical() {
        let frame = quadrant_frame();
        let viewport = PixelSize::new(2, 2);
        let out = render_reference(&frame, viewport, LETTERBOX_BGRA);
        assert_eq!(pixel_bgra(&out, viewport, 0, 0), Some(RED_BGRA));
        assert_eq!(pixel_bgra(&out, viewport, 1, 0), Some(GREEN_BGRA));
        assert_eq!(pixel_bgra(&out, viewport, 0, 1), Some(BLUE_BGRA));
        assert_eq!(pixel_bgra(&out, viewport, 1, 1), Some(YELLOW_BGRA));
        // Whole buffer equals direct RGBA->BGRA conversion of opaque pixels.
        let expected: Vec<u8> = frame
            .to_premultiplied_bgra()
            .as_chunks::<4>()
            .0
            .iter()
            .flat_map(|p| [p[0], p[1], p[2], 255])
            .collect();
        assert_eq!(out, expected);
    }

    #[test]
    fn integer_upscale_repeats_pixels_in_blocks() {
        let frame = quadrant_frame();
        let viewport = PixelSize::new(6, 6);
        let out = render_reference(&frame, viewport, LETTERBOX_BGRA);
        for y in 0..6 {
            for x in 0..6 {
                let expected = match (x < 3, y < 3) {
                    (true, true) => RED_BGRA,
                    (false, true) => GREEN_BGRA,
                    (true, false) => BLUE_BGRA,
                    (false, false) => YELLOW_BGRA,
                };
                assert_eq!(
                    pixel_bgra(&out, viewport, x, y),
                    Some(expected),
                    "pixel ({x}, {y})"
                );
            }
        }
    }

    #[test]
    fn non_integer_upscale_uses_texel_center_mapping() {
        let frame = quadrant_frame();
        let viewport = PixelSize::new(5, 5);
        let out = render_reference(&frame, viewport, LETTERBOX_BGRA);
        // 2 -> 5 maps columns 0,0,1,1,1 and rows 0,0,1,1,1.
        let columns = [0usize, 0, 1, 1, 1];
        for (y, source_y) in columns.iter().enumerate() {
            for (x, source_x) in columns.iter().enumerate() {
                let expected = match (*source_x, *source_y) {
                    (0, 0) => RED_BGRA,
                    (1, 0) => GREEN_BGRA,
                    (0, 1) => BLUE_BGRA,
                    _ => YELLOW_BGRA,
                };
                assert_eq!(
                    pixel_bgra(&out, viewport, x as u32, y as u32),
                    Some(expected),
                    "pixel ({x}, {y})"
                );
            }
        }
    }

    #[test]
    fn wide_viewport_letterboxes_with_background_colour() {
        let frame = quadrant_frame();
        let viewport = PixelSize::new(10, 4);
        let background = [10, 20, 30, 255];
        let out = render_reference(&frame, viewport, background);
        // dest = x 3..7, y 0..4.
        for y in 0..4 {
            for x in 0..10 {
                let pixel = pixel_bgra(&out, viewport, x, y).expect("inside viewport");
                if !(3..7).contains(&x) {
                    assert_eq!(pixel, background, "letterbox pixel ({x}, {y})");
                } else {
                    assert_ne!(pixel, background, "frame pixel ({x}, {y})");
                }
            }
        }
        assert_eq!(pixel_bgra(&out, viewport, 3, 0), Some(RED_BGRA));
        assert_eq!(pixel_bgra(&out, viewport, 4, 1), Some(RED_BGRA));
        assert_eq!(pixel_bgra(&out, viewport, 5, 0), Some(GREEN_BGRA));
        assert_eq!(pixel_bgra(&out, viewport, 6, 1), Some(GREEN_BGRA));
        assert_eq!(pixel_bgra(&out, viewport, 3, 2), Some(BLUE_BGRA));
        assert_eq!(pixel_bgra(&out, viewport, 4, 3), Some(BLUE_BGRA));
        assert_eq!(pixel_bgra(&out, viewport, 5, 2), Some(YELLOW_BGRA));
        assert_eq!(pixel_bgra(&out, viewport, 6, 3), Some(YELLOW_BGRA));
    }

    #[test]
    fn tall_viewport_letterboxes_with_background_colour() {
        let frame = quadrant_frame();
        let viewport = PixelSize::new(4, 10);
        let out = render_reference(&frame, viewport, LETTERBOX_BGRA);
        // dest = x 0..4, y 3..7.
        for y in 0..10 {
            for x in 0..4 {
                let pixel = pixel_bgra(&out, viewport, x, y).expect("inside viewport");
                if !(3..7).contains(&y) {
                    assert_eq!(pixel, LETTERBOX_BGRA, "letterbox pixel ({x}, {y})");
                }
            }
        }
        assert_eq!(pixel_bgra(&out, viewport, 0, 3), Some(RED_BGRA));
        assert_eq!(pixel_bgra(&out, viewport, 3, 3), Some(GREEN_BGRA));
        assert_eq!(pixel_bgra(&out, viewport, 0, 6), Some(BLUE_BGRA));
        assert_eq!(pixel_bgra(&out, viewport, 3, 6), Some(YELLOW_BGRA));
    }

    #[test]
    fn downscale_samples_frame_consistently() {
        // 4x4 frame: each pixel is unique; fit into 2x2 samples source 1 and 3.
        let mut data = Vec::new();
        for y in 0..4u32 {
            for x in 0..4u32 {
                data.extend_from_slice(&[(x * 60) as u8, (y * 60) as u8, 200, 255]);
            }
        }
        let frame = Frame::new(4, 4, data).expect("valid");
        let viewport = PixelSize::new(2, 2);
        let out = render_reference(&frame, viewport, LETTERBOX_BGRA);
        let expected_at = |sx: u32, sy: u32| -> [u8; 4] {
            // BGRA with R = sx*60, G = sy*60, B = 200.
            [200, (sy * 60) as u8, (sx * 60) as u8, 255]
        };
        assert_eq!(pixel_bgra(&out, viewport, 0, 0), Some(expected_at(1, 1)));
        assert_eq!(pixel_bgra(&out, viewport, 1, 0), Some(expected_at(3, 1)));
        assert_eq!(pixel_bgra(&out, viewport, 0, 1), Some(expected_at(1, 3)));
        assert_eq!(pixel_bgra(&out, viewport, 1, 1), Some(expected_at(3, 3)));
    }

    #[test]
    fn synthetic_frame_renders_correctly_in_letterboxed_viewport() {
        // 64x32 synthetic frame in a 200x200 client area is letterboxed.
        let frame = synthetic_frame(64, 32, 0);
        let viewport = PixelSize::new(200, 200);
        let out = render_reference(&frame, viewport, LETTERBOX_BGRA);
        let fit = aspect_fit(frame.size(), viewport).expect("fits");
        assert_eq!(fit.dest, crate::geometry::PixelRect::new(0, 50, 200, 100));

        for y in 0..200 {
            for x in 0..200 {
                let pixel = pixel_bgra(&out, viewport, x, y).expect("inside");
                let inside = fit.dest.contains(x, y);
                if !inside {
                    assert_eq!(pixel, LETTERBOX_BGRA, "letterbox ({x}, {y})");
                } else {
                    // Every non-letterbox pixel is opaque and matches source mapping.
                    assert_eq!(pixel[3], 255);
                    assert_ne!(pixel, LETTERBOX_BGRA, "frame pixel ({x}, {y})");
                }
            }
        }
    }

    #[test]
    fn dpi_change_scales_rendered_scene_pixel_for_pixel() {
        let frame = quadrant_frame();
        let logical = LogicalSize::new(10, 4);

        let metrics_100 = ViewMetrics::from_logical(logical, Dpi::uniform(96));
        let viewport_100 = metrics_100.client;
        let out_100 = render_reference(&frame, viewport_100, LETTERBOX_BGRA);

        let metrics_200 = ViewMetrics::from_logical(logical, Dpi::uniform(192));
        let viewport_200 = metrics_200.client;
        let out_200 = render_reference(&frame, viewport_200, LETTERBOX_BGRA);

        assert_eq!(viewport_100, PixelSize::new(10, 4));
        assert_eq!(viewport_200, PixelSize::new(20, 8));

        // Borders scale: at 100% dest x 3..7 and letterbox columns 0..3; at
        // 200% dest x 6..14 and letterbox columns 0..6.
        for y in 0..viewport_100.height {
            for x in 0..viewport_100.width {
                let pixel = pixel_bgra(&out_100, viewport_100, x, y).expect("inside");
                if !(3..7).contains(&x) {
                    assert_eq!(pixel, LETTERBOX_BGRA, "100% letterbox ({x}, {y})");
                }
            }
        }
        for y in 0..viewport_200.height {
            for x in 0..viewport_200.width {
                let pixel = pixel_bgra(&out_200, viewport_200, x, y).expect("inside");
                if !(6..14).contains(&x) {
                    assert_eq!(pixel, LETTERBOX_BGRA, "200% letterbox ({x}, {y})");
                }
            }
        }

        // The scaled frame is exactly double the 100% frame: each 100% pixel
        // maps to a 2x2 block at 200%.
        for y in 0..viewport_100.height {
            for x in 0..viewport_100.width {
                let base = pixel_bgra(&out_100, viewport_100, x, y).expect("inside");
                for dy in 0..2 {
                    for dx in 0..2 {
                        assert_eq!(
                            pixel_bgra(&out_200, viewport_200, x * 2 + dx, y * 2 + dy),
                            Some(base),
                            "scaled pixel ({}, {})",
                            x * 2 + dx,
                            y * 2 + dy
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn translucent_pixels_blend_over_background() {
        let frame = solid_frame(1, 1, [200, 100, 50, 128]);
        let viewport = PixelSize::new(1, 1);
        let background = [40, 80, 120, 255];
        let out = render_reference(&frame, viewport, background);
        // B = (50*128 + 40*127 + 127) / 255 = 45
        // G = (100*128 + 80*127 + 127) / 255 = 90
        // R = (200*128 + 120*127 + 127) / 255 = 160
        assert_eq!(pixel_bgra(&out, viewport, 0, 0), Some([45, 90, 160, 255]));
    }

    #[test]
    fn reference_matches_premultiplied_bgra_for_opaque_pixels() {
        let frame = synthetic_frame(17, 9, 5);
        let viewport = frame.size();
        let out = render_reference(&frame, viewport, LETTERBOX_BGRA);
        let expected = frame.to_premultiplied_bgra();
        assert_eq!(out.len(), expected.len());
        for (index, (actual, expected)) in out.iter().zip(expected.iter()).enumerate() {
            if index % 4 == 3 {
                // Alpha channel is 255 in the opaque output buffer.
                assert_eq!(*actual, 255);
            } else {
                assert_eq!(actual, expected, "byte {index}");
            }
        }
    }

    #[test]
    fn empty_viewport_or_small_frame_never_panics() {
        let frame = quadrant_frame();
        let out = render_reference(&frame, PixelSize::new(0, 0), LETTERBOX_BGRA);
        assert!(out.is_empty());
        // Frame larger than viewport still fits (scaled down); the single
        // destination texel centre samples source pixel (1, 1).
        let viewport = PixelSize::new(1, 1);
        let out = render_reference(&frame, viewport, LETTERBOX_BGRA);
        assert_eq!(pixel_bgra(&out, viewport, 0, 0), Some(YELLOW_BGRA));
    }
}
