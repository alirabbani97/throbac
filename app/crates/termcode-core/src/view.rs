//! UI-agnostic view math: default zoom and pixel-smooth scrollback.

/// Default whole-UI zoom in percent (the prototype's autoZoom): from the screen's physical width,
/// interpolate 1366→1, 1920→1.25, 2560→1.5, 3840→2, then ×0.88 and divide out the OS scaling
/// (`dpr`); clamped to 100–200% and rounded to 5%. 1920 px at 100% OS scaling → 110%.
/// shortcut: width stands in for pixel density (winit gives no physical mm); use DPI if it misjudges.
pub fn default_zoom(physical_width: f32, dpr: f32) -> u32 {
    const P: [(f32, f32); 4] = [(1366.0, 1.0), (1920.0, 1.25), (2560.0, 1.5), (3840.0, 2.0)];
    let mut target = if physical_width <= P[0].0 { 1.0 } else { 2.0 };
    for w in P.windows(2) {
        let ((a, ta), (b, tb)) = (w[0], w[1]);
        if physical_width > a && physical_width <= b {
            target = ta + (tb - ta) * (physical_width - a) / (b - a);
            break;
        }
    }
    ((target * 0.88 / dpr.max(0.5)).clamp(1.0, 2.0) * 20.0).round() as u32 * 5
}

/// Zoom steps (percent) for Ctrl+= / Ctrl+-.
pub const ZOOM_STEPS: [u32; 11] = [50, 67, 75, 80, 90, 100, 110, 125, 150, 175, 200];

/// The next zoom step up (`dir` > 0) or down from `zoom`; 200 / 50 at the ends.
pub fn zoom_step(zoom: u32, dir: i32) -> u32 {
    if dir > 0 {
        ZOOM_STEPS.iter().copied().find(|&v| v > zoom).unwrap_or(200)
    } else {
        ZOOM_STEPS.iter().rev().copied().find(|&v| v < zoom).unwrap_or(50)
    }
}

/// Smooth scrollback. The view position is `offset` whole lines into history plus `frac` pixels
/// (0 ≤ frac < cell height). Applies `dy` pixels (positive = towards older lines), clamped to the
/// history, and returns the new (offset, frac).
pub fn scroll_by(offset: usize, history: usize, frac: f32, dy: f32, cell_height: f32) -> (usize, f32) {
    let pos = (offset as f32 * cell_height + frac + dy).clamp(0.0, history as f32 * cell_height);
    let lines = (pos / cell_height).floor();
    (lines as usize, pos - lines * cell_height)
}

/// Terminal font size and cell size (logical px) for a total scale (OS scaling × zoom). The font
/// size is nudged so one cell is a whole number of physical pixels: glyphs then sit on an even grid
/// and the text shaper's advance matches the cell width. `advance` is the font's advance at
/// `font_size`; rows are `line_height` logical px, rounded to whole physical pixels.
pub fn cell_metrics(advance: f32, font_size: f32, line_height: f32, scale: f32) -> (f32, f32, f32) {
    let width_px = (advance * scale).round().max(1.0);
    let size = font_size * width_px / (advance * scale);
    let height_px = (line_height * scale).round().max(1.0);
    (size, width_px / scale, height_px / scale)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zoom_defaults() {
        assert_eq!(default_zoom(1920.0, 1.0), 110);
        assert_eq!(default_zoom(1366.0, 1.0), 100); // never below 100%
        assert_eq!(default_zoom(2560.0, 1.0), 130); // 1440p at 100% OS scaling
        assert_eq!(default_zoom(3840.0, 2.0), 100); // 4K at 200% OS scaling
        assert_eq!(default_zoom(3840.0, 1.0), 175); // 4K at 100%
        assert_eq!(default_zoom(5120.0, 1.0), 175); // beyond the table: 2 × .88
    }

    #[test]
    fn zoom_steps() {
        assert_eq!(zoom_step(110, 1), 125);
        assert_eq!(zoom_step(110, -1), 100);
        assert_eq!(zoom_step(115, -1), 110, "off-step values snap to the next step");
        assert_eq!(zoom_step(200, 1), 200);
        assert_eq!(zoom_step(50, -1), 50);
    }

    #[test]
    fn cells_are_whole_pixels() {
        for scale in [1.0, 1.1, 1.25, 1.5, 2.0, 2.2] {
            let (size, w, h) = cell_metrics(8.43, 14.0, 18.0, scale);
            assert!(((w * scale) - (w * scale).round()).abs() < 1e-3, "width at {scale}");
            assert!(((h * scale) - (h * scale).round()).abs() < 1e-3, "height at {scale}");
            // Font size moves by at most half a pixel of advance.
            assert!((size / 14.0 * 8.43 * scale - w * scale).abs() < 1e-3);
            assert!((size - 14.0).abs() < 14.0 * 0.5 / (8.43 * scale) + 1e-3);
            assert!((h - 18.0).abs() <= 0.5 / scale + 1e-3, "rows stay 18 px");
        }
    }

    #[test]
    fn smooth_scroll() {
        // Half a line up from the bottom: no whole line yet, 8 px shown.
        assert_eq!(scroll_by(0, 100, 0.0, 8.0, 16.0), (0, 8.0));
        // Crossing a line boundary carries the remainder.
        assert_eq!(scroll_by(0, 100, 8.0, 12.0, 16.0), (1, 4.0));
        // Back down past the bottom clamps to 0.
        assert_eq!(scroll_by(1, 100, 4.0, -100.0, 16.0), (0, 0.0));
        // The top of history clamps with no partial line.
        assert_eq!(scroll_by(99, 100, 0.0, 40.0, 16.0), (100, 0.0));
        // No history: nothing moves.
        assert_eq!(scroll_by(0, 0, 0.0, 30.0, 16.0), (0, 0.0));
    }
}
