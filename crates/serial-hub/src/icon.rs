//! Program icon (window, tray): a `>_` prompt on a blue rounded square, drawn in code rather
//! than shipped as an image file.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Style {
    /// Colored: the window and the Windows tray.
    #[cfg_attr(not(any(windows, target_os = "macos")), allow(dead_code))]
    App,
    /// Only a black `>_` on a transparent background: the template icon of the macOS menu bar (the
    /// system tints it for light/dark).
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    Template,
}

const BLUE: [f32; 3] = [0x25 as f32, 0x63 as f32, 0xEB as f32];

/// A `size`×`size` RGBA image (alpha not premultiplied).
pub fn rgba(size: u32, style: Style) -> Vec<u8> {
    let n = size as f32;
    let mut out = Vec::with_capacity((size * size * 4) as usize);
    for y in 0..size {
        for x in 0..size {
            let p = [(x as f32 + 0.5) / n, (y as f32 + 0.5) / n];
            // Convert the distance to pixels, then antialias
            let cover = |d: f32| (0.5 - d * n).clamp(0.0, 1.0);
            let glyph = cover(
                capsule(p, [0.27, 0.31], [0.47, 0.5], 0.065)
                    .min(capsule(p, [0.47, 0.5], [0.27, 0.69], 0.065))
                    .min(capsule(p, [0.56, 0.69], [0.75, 0.69], 0.06)),
            );
            let px = match style {
                Style::App => {
                    let bg = cover(rounded_rect(p, 0.44, 0.2));
                    let c = |i: usize| BLUE[i] + (255.0 - BLUE[i]) * glyph;
                    [c(0), c(1), c(2), 255.0 * bg]
                }
                Style::Template => [0.0, 0.0, 0.0, 255.0 * glyph],
            };
            out.extend(px.map(|v| v.round() as u8));
        }
    }
    out
}

/// The window icon.
pub fn window_icon() -> egui::IconData {
    const SIZE: u32 = 64;
    egui::IconData { rgba: rgba(SIZE, Style::App), width: SIZE, height: SIZE }
}

/// Signed distance from a point to a segment with round caps of radius `r`.
fn capsule(p: [f32; 2], a: [f32; 2], b: [f32; 2], r: f32) -> f32 {
    let (pa, ba) = ([p[0] - a[0], p[1] - a[1]], [b[0] - a[0], b[1] - a[1]]);
    let h = ((pa[0] * ba[0] + pa[1] * ba[1]) / (ba[0] * ba[0] + ba[1] * ba[1])).clamp(0.0, 1.0);
    (pa[0] - ba[0] * h).hypot(pa[1] - ba[1] * h) - r
}

/// Signed distance from a point to a square centered at (0.5, 0.5) with half-width `half` and
/// corner radius `r`.
fn rounded_rect(p: [f32; 2], half: f32, r: f32) -> f32 {
    let q = [(p[0] - 0.5).abs() - half + r, (p[1] - 0.5).abs() - half + r];
    q[0].max(0.0).hypot(q[1].max(0.0)) + q[0].max(q[1]).min(0.0) - r
}

#[cfg(test)]
mod tests {
    use super::*;

    fn px(img: &[u8], size: u32, x: u32, y: u32) -> [u8; 4] {
        let i = ((y * size + x) * 4) as usize;
        [img[i], img[i + 1], img[i + 2], img[i + 3]]
    }

    #[test]
    fn icon_has_transparent_corners_blue_body_and_white_glyph() {
        let img = rgba(64, Style::App);
        assert_eq!(img.len(), 64 * 64 * 4);
        assert_eq!(px(&img, 64, 0, 0)[3], 0, "transparent outside the corner");
        assert_eq!(px(&img, 64, 32, 10), [0x25, 0x63, 0xEB, 255], "blue background");
        assert_eq!(px(&img, 64, 30, 32), [255, 255, 255, 255], "the tip of > is white");
        let t = rgba(32, Style::Template);
        assert_eq!(px(&t, 32, 16, 5)[3], 0, "template is only the glyphs");
        assert_eq!(px(&t, 32, 15, 16)[3], 255);
    }
}
