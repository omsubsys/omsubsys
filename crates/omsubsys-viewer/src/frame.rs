//! Synthetic and streamed RGBA frames plus latest-frame storage.

use crate::geometry::PixelSize;
use std::sync::Arc;

/// A remote window frame: tightly packed straight-alpha RGBA8 rows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Frame {
    width: u32,
    height: u32,
    rgba: Vec<u8>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FrameError {
    InvalidSize,
    InvalidLength { expected: usize, actual: usize },
}

impl std::fmt::Display for FrameError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidSize => f.write_str("frame width and height must be non-zero"),
            Self::InvalidLength { expected, actual } => {
                write!(f, "frame needs {expected} RGBA bytes, got {actual}")
            }
        }
    }
}

impl std::error::Error for FrameError {}

impl Frame {
    /// Wraps straight-alpha RGBA8 pixels, validating dimensions and length.
    pub fn new(width: u32, height: u32, rgba: Vec<u8>) -> Result<Self, FrameError> {
        if width == 0 || height == 0 {
            return Err(FrameError::InvalidSize);
        }
        let expected = (width as usize)
            .checked_mul(height as usize)
            .and_then(|pixels| pixels.checked_mul(4))
            .ok_or(FrameError::InvalidSize)?;
        if rgba.len() != expected {
            return Err(FrameError::InvalidLength {
                expected,
                actual: rgba.len(),
            });
        }
        Ok(Self {
            width,
            height,
            rgba,
        })
    }

    pub fn width(&self) -> u32 {
        self.width
    }

    pub fn height(&self) -> u32 {
        self.height
    }

    pub fn size(&self) -> PixelSize {
        PixelSize::new(self.width, self.height)
    }

    pub fn rgba(&self) -> &[u8] {
        &self.rgba
    }

    /// Returns straight RGBA for one pixel, or `None` when out of bounds.
    pub fn pixel(&self, x: u32, y: u32) -> Option<[u8; 4]> {
        if x >= self.width || y >= self.height {
            return None;
        }
        let index = ((y as usize) * (self.width as usize) + (x as usize)) * 4;
        let px = self.rgba.get(index..index + 4)?;
        Some([px[0], px[1], px[2], px[3]])
    }

    /// Converts RGBA8 to premultiplied BGRA8 (`PBGRA`) for Direct2D.
    ///
    /// Direct2D's `D2D1_ALPHA_MODE_PREMULTIPLIED` bitmaps expect colour
    /// channels already multiplied by alpha and blue before red.
    pub fn to_premultiplied_bgra(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.rgba.len());
        for px in self.rgba.as_chunks::<4>().0 {
            let (r, g, b, a) = (px[0], px[1], px[2], px[3]);
            out.extend_from_slice(&[premultiply(b, a), premultiply(g, a), premultiply(r, a), a]);
        }
        out
    }
}

fn premultiply(channel: u8, alpha: u8) -> u8 {
    let product = u32::from(channel) * u32::from(alpha);
    ((product + 127) / 255) as u8
}

/// Newest frame published to a window, tagged with a monotonic sequence.
#[derive(Clone, Debug, Default)]
pub struct FrameSlot {
    sequence: u64,
    frame: Option<Arc<Frame>>,
}

impl FrameSlot {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn publish(&mut self, frame: Frame) -> u64 {
        self.publish_shared(Arc::new(frame))
    }

    pub fn publish_shared(&mut self, frame: Arc<Frame>) -> u64 {
        self.sequence = self.sequence.saturating_add(1);
        self.frame = Some(frame);
        self.sequence
    }

    pub fn latest(&self) -> Option<&Arc<Frame>> {
        self.frame.as_ref()
    }

    pub fn sequence(&self) -> u64 {
        self.sequence
    }

    pub fn clear(&mut self) {
        self.frame = None;
    }
}

/// Deterministic synthetic frame with four coloured quadrants and a tick
/// shade, used by the demo source and host tests.
pub fn synthetic_frame(width: u32, height: u32, tick: u32) -> Frame {
    let width = width.max(1);
    let height = height.max(1);
    let shade = ((tick % 32) * 2) as u8;
    let quadrants: [[u8; 3]; 4] = [[220, 50, 50], [50, 190, 70], [60, 90, 220], [225, 200, 60]];
    let mut rgba = Vec::with_capacity(width as usize * height as usize * 4);
    for y in 0..height {
        let bottom = y >= height / 2;
        for x in 0..width {
            let right = x >= width / 2;
            let index = usize::from(bottom) * 2 + usize::from(right);
            let color = quadrants[index];
            let border = x == 0 || y == 0 || x + 1 == width || y + 1 == height;
            let (r, g, b) = if border {
                (240, 240, 240)
            } else {
                (
                    color[0].saturating_add(shade),
                    color[1].saturating_add(shade),
                    color[2].saturating_add(shade),
                )
            };
            rgba.extend_from_slice(&[r, g, b, 255]);
        }
    }
    Frame::new(width, height, rgba).expect("non-empty synthetic frame")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_validates_dimensions_and_length() {
        assert_eq!(Frame::new(0, 1, Vec::new()), Err(FrameError::InvalidSize));
        assert_eq!(Frame::new(1, 0, Vec::new()), Err(FrameError::InvalidSize));
        assert_eq!(
            Frame::new(2, 2, vec![0; 15]),
            Err(FrameError::InvalidLength {
                expected: 16,
                actual: 15
            })
        );
        let frame = Frame::new(2, 2, vec![0; 16]).expect("valid frame");
        assert_eq!(frame.size(), PixelSize::new(2, 2));
        assert_eq!(frame.pixel(1, 1), Some([0, 0, 0, 0]));
        assert_eq!(frame.pixel(2, 0), None);
    }

    #[test]
    fn rgba_converts_to_premultiplied_bgra() {
        let frame = Frame::new(
            3,
            1,
            vec![
                255, 0, 0, 255, // opaque red -> B,G,R,A = 0,0,255,255
                255, 255, 255, 0, // transparent white -> all zero
                200, 100, 50, 128, // straight -> premultiplied BGRA
            ],
        )
        .expect("valid");
        let bgra = frame.to_premultiplied_bgra();
        assert_eq!(&bgra[0..4], &[0, 0, 255, 255]);
        assert_eq!(&bgra[4..8], &[0, 0, 0, 0]);
        // b = round(50*128/255) = 25, g = round(100*128/255) = 50,
        // r = round(200*128/255) = 100, a = 128.
        assert_eq!(&bgra[8..12], &[25, 50, 100, 128]);
    }

    #[test]
    fn premultiplied_channels_never_exceed_alpha() {
        for channel in 0..=255u8 {
            for alpha in 0..=255u8 {
                assert!(premultiply(channel, alpha) <= alpha);
            }
        }
    }

    #[test]
    fn latest_frame_slot_keeps_only_newest() {
        let mut slot = FrameSlot::new();
        assert_eq!(slot.sequence(), 0);
        assert!(slot.latest().is_none());
        let first = Frame::new(1, 1, vec![1, 2, 3, 255]).expect("valid");
        let second = Frame::new(1, 1, vec![9, 8, 7, 255]).expect("valid");
        assert_eq!(slot.publish(first), 1);
        assert_eq!(slot.publish(second.clone()), 2);
        assert_eq!(slot.latest().map(|f| f.as_ref()), Some(&second));
        slot.clear();
        assert!(slot.latest().is_none());
        assert_eq!(slot.sequence(), 2);
        assert_eq!(slot.publish(second), 3);
    }

    #[test]
    fn synthetic_frame_is_deterministic_and_shaded() {
        let a = synthetic_frame(64, 32, 0);
        let b = synthetic_frame(64, 32, 0);
        assert_eq!(a, b);
        assert_eq!(a.size(), PixelSize::new(64, 32));
        // Border is white, interior quadrants are distinct.
        assert_eq!(a.pixel(0, 0), Some([240, 240, 240, 255]));
        assert_eq!(a.pixel(5, 5), Some([220, 50, 50, 255]));
        assert_eq!(a.pixel(40, 5), Some([50, 190, 70, 255]));
        assert_eq!(a.pixel(5, 20), Some([60, 90, 220, 255]));
        assert_eq!(a.pixel(40, 20), Some([225, 200, 60, 255]));
        let later = synthetic_frame(64, 32, 3);
        assert_eq!(later.pixel(5, 5), Some([226, 56, 56, 255]));
    }
}
