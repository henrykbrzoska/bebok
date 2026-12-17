//! Coordinate mapping between the vision model, the captured image and the
//! input (pointer) space.
//!
//! Three spaces are involved:
//!
//! * **normalized** - what the vision model (MiniCPM-V) answers: boxes as
//!   `x1,y1,x2,y2` in `0..=1000` relative to the screenshot it saw;
//! * **image pixels** - pixels of the captured JPEG (`Frame::width/height`);
//! * **input space** - absolute desktop coordinates handed to `enigo`.
//!
//! Assumption: `xcap::Monitor::{x, y, width, height}` and `enigo`'s
//! `Coordinate::Abs` share one coordinate space (physical pixels on Windows
//! for a DPI-aware process, logical points on macOS), while
//! `capture_image()` always returns *physical* pixels of the monitor. The
//! DPI factor between image and input space is therefore derived from the
//! two sizes (`image_width / width`) instead of trusting `scale_factor()`:
//! on Windows it is normally 1.0, on a Retina Mac it is 2.0. Normalized
//! coordinates do not depend on that factor at all - they are fractions of
//! the monitor - so a normalized box maps straight onto the monitor rect.

/// Upper bound of the normalized coordinate range used by the vision model.
pub const NORM_MAX: f64 = 1000.0;

/// Geometry of the captured monitor.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Geometry {
    /// Monitor origin in input space (may be negative left/above the primary).
    pub x: i32,
    pub y: i32,
    /// Monitor size in input space.
    pub width: u32,
    pub height: u32,
    /// Size of the captured image (physical pixels).
    pub image_width: u32,
    pub image_height: u32,
}

impl Geometry {
    /// Image pixels per input-space unit (the effective DPI scale).
    pub fn scale(&self) -> (f64, f64) {
        let sx = if self.width == 0 || self.image_width == 0 {
            1.0
        } else {
            self.image_width as f64 / self.width as f64
        };
        let sy = if self.height == 0 || self.image_height == 0 {
            1.0
        } else {
            self.image_height as f64 / self.height as f64
        };
        (sx, sy)
    }

    /// Normalized (0..1000) point -> absolute input coordinates.
    pub fn norm_to_input(&self, nx: f64, ny: f64) -> (f64, f64) {
        norm_point_to_pixels(nx, ny, self.x, self.y, self.width, self.height)
    }

    /// Image pixel -> absolute input coordinates (divides out the DPI scale).
    pub fn image_to_input(&self, px: f64, py: f64) -> (f64, f64) {
        let (sx, sy) = self.scale();
        let px = px.clamp(0.0, self.image_width.max(1) as f64);
        let py = py.clamp(0.0, self.image_height.max(1) as f64);
        (self.x as f64 + px / sx, self.y as f64 + py / sy)
    }

    /// Absolute input coordinates -> normalized (0..1000).
    pub fn input_to_norm(&self, ax: f64, ay: f64) -> (f64, f64) {
        pixels_to_norm(ax, ay, self.x, self.y, self.width, self.height)
    }
}

/// Map a normalized point onto a monitor rect, clamped into the rect.
pub fn norm_point_to_pixels(
    nx: f64,
    ny: f64,
    monitor_x: i32,
    monitor_y: i32,
    width: u32,
    height: u32,
) -> (f64, f64) {
    let fx = (nx / NORM_MAX).clamp(0.0, 1.0);
    let fy = (ny / NORM_MAX).clamp(0.0, 1.0);
    (
        monitor_x as f64 + fx * width as f64,
        monitor_y as f64 + fy * height as f64,
    )
}

/// Map a normalized `x1,y1,x2,y2` box onto a monitor rect (absolute input
/// coordinates). The corners are re-ordered so `x1 <= x2`, `y1 <= y2`.
#[allow(clippy::too_many_arguments)]
pub fn norm_bbox_to_pixels(
    x1: f64,
    y1: f64,
    x2: f64,
    y2: f64,
    monitor_x: i32,
    monitor_y: i32,
    width: u32,
    height: u32,
) -> (f64, f64, f64, f64) {
    let (ax, ay) = norm_point_to_pixels(x1, y1, monitor_x, monitor_y, width, height);
    let (bx, by) = norm_point_to_pixels(x2, y2, monitor_x, monitor_y, width, height);
    (ax.min(bx), ay.min(by), ax.max(bx), ay.max(by))
}

/// Center of a box.
pub fn center(b: (f64, f64, f64, f64)) -> (f64, f64) {
    ((b.0 + b.2) / 2.0, (b.1 + b.3) / 2.0)
}

/// Reverse mapping: absolute input coordinates -> normalized (0..1000),
/// clamped into range.
pub fn pixels_to_norm(
    ax: f64,
    ay: f64,
    monitor_x: i32,
    monitor_y: i32,
    width: u32,
    height: u32,
) -> (f64, f64) {
    let w = width.max(1) as f64;
    let h = height.max(1) as f64;
    (
        ((ax - monitor_x as f64) / w * NORM_MAX).clamp(0.0, NORM_MAX),
        ((ay - monitor_y as f64) / h * NORM_MAX).clamp(0.0, NORM_MAX),
    )
}

/// Round an input coordinate for the pointer API.
pub fn to_i32(v: f64) -> i32 {
    v.round().clamp(i32::MIN as f64, i32::MAX as f64) as i32
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: (f64, f64), b: (f64, f64)) {
        assert!(
            (a.0 - b.0).abs() < 1e-6 && (a.1 - b.1).abs() < 1e-6,
            "{a:?} != {b:?}"
        );
    }

    #[test]
    fn bbox_maps_onto_primary_monitor() {
        let b = norm_bbox_to_pixels(100.0, 200.0, 300.0, 400.0, 0, 0, 1920, 1080);
        assert_eq!(b, (192.0, 216.0, 576.0, 432.0));
        close(center(b), (384.0, 324.0));
    }

    #[test]
    fn bbox_honours_monitor_origin_and_order() {
        // Secondary monitor left of the primary (negative origin).
        let b = norm_bbox_to_pixels(500.0, 1000.0, 0.0, 0.0, -2560, -200, 2560, 1440);
        assert_eq!(b, (-2560.0, -200.0, -1280.0, 1240.0));
    }

    #[test]
    fn out_of_range_is_clamped() {
        close(
            norm_point_to_pixels(-50.0, 1500.0, 10, 20, 100, 100),
            (10.0, 120.0),
        );
    }

    #[test]
    fn reverse_mapping_round_trips() {
        let (ax, ay) = norm_point_to_pixels(250.0, 750.0, 1920, 0, 1280, 1024);
        close(pixels_to_norm(ax, ay, 1920, 0, 1280, 1024), (250.0, 750.0));
    }

    #[test]
    fn hidpi_image_pixels_divide_out_scale() {
        // Retina-style: monitor 1440x900 points captured as 2880x1800 px.
        let g = Geometry {
            x: 100,
            y: 50,
            width: 1440,
            height: 900,
            image_width: 2880,
            image_height: 1800,
        };
        assert_eq!(g.scale(), (2.0, 2.0));
        close(
            g.image_to_input(2880.0, 900.0),
            (100.0 + 1440.0, 50.0 + 450.0),
        );
        // Normalized coordinates are independent of the DPI scale.
        close(g.norm_to_input(500.0, 500.0), (100.0 + 720.0, 50.0 + 450.0));
        close(g.input_to_norm(820.0, 500.0), (500.0, 500.0));
        // Unknown image size falls back to 1:1.
        let flat = Geometry {
            image_width: 0,
            image_height: 0,
            ..g
        };
        assert_eq!(flat.scale(), (1.0, 1.0));
    }

    #[test]
    fn rounding_to_pointer_ints() {
        assert_eq!(to_i32(10.5), 11);
        assert_eq!(to_i32(-10.4), -10);
    }
}
