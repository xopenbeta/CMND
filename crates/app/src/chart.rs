//! Offscreen sparkline rendering for the metric cards.
//!
//! Curves are rasterized with tiny-skia into a transparent BGRA image so the
//! line, the fading area fill and their antialiasing are produced once per
//! sample/size instead of tessellating a GPUI path on every frame.

use gpui::{Hsla, RenderImage};
use std::sync::Arc;

const TOP_PADDING: f32 = 10.0;
const BOTTOM_PADDING: f32 = 8.0;
const STROKE_WIDTH: f32 = 2.0;
const FILL_OPACITY: f32 = 0.30;

/// Rounds a range up to a readable 1/1.2/1.5/2/2.5/3/4/5/6/8/10 step.
pub fn nice_ceiling(value: f64) -> f64 {
    if !value.is_finite() || value <= 0.0 {
        return 1.0;
    }
    let exponent = value.log10().floor();
    let base = 10.0_f64.powf(exponent);
    let fraction = value / base;
    let step = if fraction <= 1.0 {
        1.0
    } else if fraction <= 1.2 {
        1.2
    } else if fraction <= 1.5 {
        1.5
    } else if fraction <= 2.0 {
        2.0
    } else if fraction <= 2.5 {
        2.5
    } else if fraction <= 3.0 {
        3.0
    } else if fraction <= 4.0 {
        4.0
    } else if fraction <= 5.0 {
        5.0
    } else if fraction <= 6.0 {
        6.0
    } else if fraction <= 8.0 {
        8.0
    } else {
        10.0
    };
    step * base
}

/// Keeps a chart's top stable when the data only falls inside the current
/// range, and rescales once the data has fallen well below it.
pub fn stable_ceiling(current: f64, max: f64, cap: Option<f64>) -> f64 {
    let desired = nice_ceiling(max * 1.1);
    let desired = cap.map_or(desired, |cap| desired.min(cap));
    let ceiling = if current <= 0.0 || desired > current || max < current * 0.5 {
        desired
    } else {
        current
    };
    cap.map_or(ceiling, |cap| ceiling.min(cap))
}

/// Rasterizes a line chart with a top-to-bottom fading area fill.
pub fn sparkline_image(
    points: &[(f64, f64)],
    color: Hsla,
    width: f32,
    height: f32,
    density: f32,
    scale: f64,
) -> Option<Arc<RenderImage>> {
    if points.is_empty() || width <= 0.0 || height <= 0.0 || density <= 0.0 {
        return None;
    }
    let scale = if scale.is_finite() && scale > 0.0 {
        scale
    } else {
        1.0
    };
    let top = TOP_PADDING.min(height * 0.25);
    let bottom = (height - BOTTOM_PADDING).max(top + 1.0);
    let plot_height = bottom - top;
    let uniform = points.len() < 2 || points.windows(2).any(|pair| pair[1].0 <= pair[0].0);
    let start = points[0].0;
    let span = points[points.len() - 1].0 - start;

    let mut coordinates: Vec<(f32, f32)> = points
        .iter()
        .enumerate()
        .map(|(index, &(time, value))| {
            let x = if uniform || span <= 1e-9 || points.len() == 1 {
                index as f64 / (points.len().saturating_sub(1).max(1)) as f64 * f64::from(width)
            } else {
                (time - start) / span * f64::from(width)
            };
            let value = if value.is_finite() { value } else { 0.0 };
            let y = f64::from(bottom) - (value / scale).clamp(0.0, 1.0) * f64::from(plot_height);
            (x as f32, y as f32)
        })
        .collect();
    if coordinates.len() == 1 {
        // A single sample is a flat line across the card, like the old
        // vector sparkline did before it had a second point.
        let y = coordinates[0].1;
        coordinates = vec![(0.0, y), (width, y)];
    }

    let tangents = tangents(&coordinates);
    let mut stroke_builder = tiny_skia::PathBuilder::new();
    stroke_builder.move_to(coordinates[0].0, coordinates[0].1);
    let mut fill_builder = tiny_skia::PathBuilder::new();
    fill_builder.move_to(coordinates[0].0, bottom);
    fill_builder.line_to(coordinates[0].0, coordinates[0].1);
    for (index, pair) in coordinates.windows(2).enumerate() {
        let (x0, y0) = pair[0];
        let (x1, y1) = pair[1];
        let third = (x1 - x0) / 3.0;
        let c1 = (x0 + third, y0 + tangents[index] * third);
        let c2 = (x1 - third, y1 - tangents[index + 1] * third);
        stroke_builder.cubic_to(c1.0, c1.1, c2.0, c2.1, x1, y1);
        fill_builder.cubic_to(c1.0, c1.1, c2.0, c2.1, x1, y1);
    }
    let last = *coordinates.last()?;
    fill_builder.line_to(last.0, bottom);
    fill_builder.close();
    let stroke_path = stroke_builder.finish()?;
    let fill_path = fill_builder.finish()?;

    let pixel_width = (width * density).ceil().max(1.0) as u32;
    let pixel_height = (height * density).ceil().max(1.0) as u32;
    let mut pixmap = tiny_skia::Pixmap::new(pixel_width, pixel_height)?;
    let transform =
        tiny_skia::Transform::from_scale(pixel_width as f32 / width, pixel_height as f32 / height);
    let rgba: gpui::Rgba = color.into();
    let line = tiny_skia::Color::from_rgba(rgba.r, rgba.g, rgba.b, rgba.a)?;
    // Fade the area fill with a row mask rather than a gradient shader. This is
    // the same trick Argus uses: the mask is cheap to build and a solid paint
    // through it costs less than evaluating a gradient for every filled pixel.
    let mut mask = tiny_skia::Mask::new(pixel_width, pixel_height)?;
    for row in 0..pixel_height {
        let logical_y = (row as f32 + 0.5) * height / pixel_height as f32;
        let level = ((bottom - logical_y) / (bottom - top)).clamp(0.0, 1.0) * FILL_OPACITY;
        let alpha = (level * 255.0).round().clamp(0.0, 255.0) as u8;
        mask.data_mut()
            [row as usize * pixel_width as usize..(row as usize + 1) * pixel_width as usize]
            .fill(alpha);
    }
    pixmap.fill_path(
        &fill_path,
        &tiny_skia::Paint {
            shader: tiny_skia::Shader::SolidColor(line),
            anti_alias: true,
            ..Default::default()
        },
        tiny_skia::FillRule::Winding,
        transform,
        Some(&mask),
    );
    pixmap.stroke_path(
        &stroke_path,
        &tiny_skia::Paint {
            shader: tiny_skia::Shader::SolidColor(line),
            anti_alias: true,
            ..Default::default()
        },
        &tiny_skia::Stroke {
            width: STROKE_WIDTH,
            line_cap: tiny_skia::LineCap::Round,
            line_join: tiny_skia::LineJoin::Round,
            ..Default::default()
        },
        transform,
        None,
    );

    // tiny-skia returns premultiplied RGBA; GPUI's RenderImage expects straight
    // BGRA (the same conversion its SVG renderer uses).
    let mut pixels = pixmap.take();
    for pixel in pixels.chunks_mut(4) {
        gpui::swap_rgba_pa_to_bgra(pixel);
    }
    let buffer = image::RgbaImage::from_raw(pixel_width, pixel_height, pixels)?;
    Some(Arc::new(RenderImage::new([image::Frame::new(buffer)])))
}

fn tangents(points: &[(f32, f32)]) -> Vec<f32> {
    if points.len() < 2 {
        return vec![0.0; points.len()];
    }
    let slopes: Vec<Slope> = points
        .windows(2)
        .map(|pair| Slope::between(pair[0], pair[1]))
        .collect();
    (0..points.len())
        .map(|index| {
            if index == 0 {
                slopes[0].value
            } else if index == slopes.len() {
                slopes[slopes.len() - 1].value
            } else {
                slopes[index - 1].tangent(slopes[index])
            }
        })
        .collect()
}

#[derive(Clone, Copy)]
struct Slope {
    span: f32,
    value: f32,
}

impl Slope {
    fn between(left: (f32, f32), right: (f32, f32)) -> Self {
        let span = right.0 - left.0;
        Self {
            span,
            value: if span.abs() > f32::EPSILON {
                (right.1 - left.1) / span
            } else {
                0.0
            },
        }
    }

    fn tangent(self, next: Self) -> f32 {
        if self.value * next.value <= 0.0 {
            return 0.0;
        }
        let left = 2.0 * next.span + self.span;
        let right = next.span + 2.0 * self.span;
        (left + right) / (left / self.value + right / next.value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ceilings_are_readable_steps() {
        assert_eq!(nice_ceiling(0.0), 1.0);
        assert_eq!(nice_ceiling(3.0), 3.0);
        assert_eq!(nice_ceiling(3.4), 4.0);
        assert_eq!(nice_ceiling(110.0), 120.0);
        assert_eq!(nice_ceiling(0.08), 0.08);
    }

    #[test]
    fn stable_ceiling_holds_a_range_until_data_falls_below_half() {
        assert_eq!(stable_ceiling(0.0, 30.0, None), 40.0);
        assert_eq!(stable_ceiling(40.0, 30.0, None), 40.0);
        assert_eq!(stable_ceiling(40.0, 25.0, None), 40.0);
        assert_eq!(stable_ceiling(40.0, 12.0, None), 15.0);
        assert_eq!(stable_ceiling(40.0, 8.0, None), 10.0);
        assert_eq!(stable_ceiling(100.0, 99.0, Some(100.0)), 100.0);
    }

    #[test]
    fn sparkline_renders_opaque_pixels_at_the_requested_density() {
        let image = sparkline_image(
            &[(0.0, 2.0), (1.0, 8.0), (2.0, 4.0)],
            gpui::rgb(0x3e7bd6).into(),
            100.0,
            50.0,
            2.0,
            10.0,
        )
        .expect("image");
        assert_eq!(image.size(0).width.0, 200);
        assert_eq!(image.size(0).height.0, 100);
        let bytes = image.as_bytes(0).expect("frame");
        assert!(bytes.chunks(4).any(|pixel| pixel[3] > 0));
    }

    #[test]
    fn a_single_sample_and_irregular_times_render() {
        assert!(sparkline_image(
            &[(0.0, 1.0)],
            gpui::rgb(0xdd7733).into(),
            100.0,
            50.0,
            2.0,
            10.0,
        )
        .is_some());
        assert!(sparkline_image(
            &[(10.0, 3.0), (10.0, 5.0), (11.0, 7.0)],
            gpui::rgb(0xdd7733).into(),
            100.0,
            50.0,
            2.0,
            10.0,
        )
        .is_some());
    }
}
