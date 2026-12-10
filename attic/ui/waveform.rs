//! Custom media drawing; surrounding controls use GPUI Kit components.

use gpui_kit::{canvas, fill, point, px, rgb, size, Bounds, IntoElement, Styled};

pub(super) fn view(peaks: Vec<[f32; 2]>) -> impl IntoElement {
    canvas(
        move |bounds, _, _| bars(&peaks, bounds.size.width.into(), bounds.size.height.into()),
        |bounds, bars, window, _| {
            for (x, top, bottom) in bars {
                let origin = bounds.origin + point(px(x), px(top));
                let bounds = Bounds::new(origin, size(px(1.0), px((bottom - top).max(1.0))));
                window.paint_quad(fill(bounds, rgb(0x5b8cff)));
            }
        },
    )
    .w_full()
    .h_full()
}

fn bars(peaks: &[[f32; 2]], width: f32, height: f32) -> Vec<(f32, f32, f32)> {
    if peaks.is_empty()
        || !width.is_finite()
        || !height.is_finite()
        || width <= 0.0
        || height <= 0.0
    {
        return Vec::new();
    }
    let middle = height / 2.0;
    let count = width.ceil() as usize;
    let mut bars = Vec::with_capacity(count);
    for x in 0..count {
        let from = (x as f32 * peaks.len() as f32 / width) as usize;
        let to =
            (((x + 1) as f32 * peaks.len() as f32 / width) as usize).max(from + 1).min(peaks.len());
        let mut minimum = 0.0_f32;
        let mut maximum = 0.0_f32;
        for peak in &peaks[from.min(peaks.len())..to] {
            minimum = minimum.min(peak[0].clamp(-1.0, 1.0));
            maximum = maximum.max(peak[1].clamp(-1.0, 1.0));
        }
        bars.push((x as f32, middle - maximum * middle * 0.92, middle - minimum * middle * 0.92));
    }
    bars
}

#[cfg(test)]
mod tests {
    use super::bars;

    #[test]
    fn empty_audio_has_no_waveform_bars() {
        assert!(bars(&[], 100.0, 56.0).is_empty());
    }

    #[test]
    fn a_collapsed_viewport_has_no_waveform_bars() {
        assert!(bars(&[[-1.0, 1.0]], 0.0, 56.0).is_empty());
    }

    #[test]
    fn the_waveform_uses_the_recorded_minimum_and_maximum() {
        let waveform = bars(&[[-0.5, 0.25]], 1.0, 100.0);
        let (_, top, bottom) = waveform[0];

        assert!((top - 38.5).abs() < 0.001);
        assert!((bottom - 73.0).abs() < 0.001);
    }

    #[test]
    fn the_bar_count_is_bounded_by_the_viewport_not_the_recording() {
        assert_eq!(bars(&vec![[-1.0, 1.0]; 30_000], 3.0, 56.0).len(), 3);
    }
}
