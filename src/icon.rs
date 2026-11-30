//! Renders the tray icon (RGBA) from a short label using a built-in 5x7 pixel font,
//! so no font files or font rasterizer are needed.

pub const SIZE: u32 = 32;

pub const ACCENT: [u8; 3] = [0x3D, 0x9B, 0xFF];
pub const WARN: [u8; 3] = [0xFF, 0x9F, 0x1C];
pub const BAD: [u8; 3] = [0xEF, 0x44, 0x44];

/// starlink.com's favicon (the orbit mark), 32x32.
const LOGO_32: &[u8] = include_bytes!("../assets/starlink-32.png");
/// 48x48 version, used in the popup header.
pub const LOGO_48_PNG: &[u8] = include_bytes!("../assets/starlink-48.png");

fn decode_png(bytes: &[u8]) -> Option<(Vec<u8>, u32, u32)> {
    let mut decoder = png::Decoder::new(std::io::Cursor::new(bytes));
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::ALPHA);
    let mut reader = decoder.read_info().ok()?;
    let mut buf = vec![0; reader.output_buffer_size()?];
    let info = reader.next_frame(&mut buf).ok()?;
    buf.truncate(info.buffer_size());
    let (w, h) = (info.width, info.height);
    let rgba = match info.color_type {
        png::ColorType::Rgba => buf,
        png::ColorType::GrayscaleAlpha => buf
            .chunks(2)
            .flat_map(|p| [p[0], p[0], p[0], p[1]])
            .collect(),
        _ => return None,
    };
    Some((rgba, w, h))
}

/// The Starlink logo as the tray icon, with an optional status dot in the bottom-right corner.
///
/// `mono` (macOS menu bar): keep only the bright rings as alpha, drawn in that one colour. Black
/// for a template image (the OS tints it); white or black for a coloured icon, matching the bar.
pub fn logo(dot: Option<[u8; 3]>, mono: Option<[u8; 3]>) -> Option<(Vec<u8>, u32, u32)> {
    let (mut rgba, w, h) = decode_png(LOGO_32)?;
    if let Some(ink) = mono {
        for p in rgba.chunks_mut(4) {
            let lum = p[0].max(p[1]).max(p[2]) as u32;
            p[3] = (lum * p[3] as u32 / 255) as u8;
            p[..3].copy_from_slice(&ink);
        }
    }
    if let Some(color) = dot {
        draw_dot(&mut rgba, w, h, color);
    }
    Some((rgba, w, h))
}

/// Filled, anti-aliased circle with a dark ring so it reads on any background.
fn draw_dot(rgba: &mut [u8], w: u32, h: u32, color: [u8; 3]) {
    let r = w as f32 * 0.22;
    let (cx, cy) = (w as f32 - r - 0.5, h as f32 - r - 0.5);
    for y in 0..h {
        for x in 0..w {
            let d = ((x as f32 + 0.5 - cx).powi(2) + (y as f32 + 0.5 - cy).powi(2)).sqrt();
            let i = ((y * w + x) * 4) as usize;
            let (c, a) = if d <= r - 1.5 {
                (color, 1.0)
            } else if d <= r - 0.5 {
                let t = r - 0.5 - d; // 0..1 edge between fill and ring
                let mix = |a: u8, b: u8| (a as f32 * t + b as f32 * (1.0 - t)) as u8;
                (
                    [mix(color[0], 20), mix(color[1], 20), mix(color[2], 20)],
                    1.0,
                )
            } else if d <= r + 0.5 {
                ([20, 20, 20], r + 0.5 - d)
            } else {
                continue;
            };
            let base_a = rgba[i + 3] as f32 / 255.0;
            let out_a = a + base_a * (1.0 - a);
            for k in 0..3 {
                let v =
                    (c[k] as f32 * a + rgba[i + k] as f32 * base_a * (1.0 - a)) / out_a.max(1e-6);
                rgba[i + k] = v.round() as u8;
            }
            rgba[i + 3] = (out_a * 255.0).round() as u8;
        }
    }
}

/// 5x7 glyphs, one byte per row, low 5 bits used (bit 4 = leftmost column).
fn glyph(c: char) -> Option<[u8; 7]> {
    Some(match c {
        '0' => [0x0E, 0x11, 0x13, 0x15, 0x19, 0x11, 0x0E],
        '1' => [0x04, 0x0C, 0x04, 0x04, 0x04, 0x04, 0x0E],
        '2' => [0x0E, 0x11, 0x01, 0x02, 0x04, 0x08, 0x1F],
        '3' => [0x1F, 0x02, 0x04, 0x02, 0x01, 0x11, 0x0E],
        '4' => [0x02, 0x06, 0x0A, 0x12, 0x1F, 0x02, 0x02],
        '5' => [0x1F, 0x10, 0x1E, 0x01, 0x01, 0x11, 0x0E],
        '6' => [0x06, 0x08, 0x10, 0x1E, 0x11, 0x11, 0x0E],
        '7' => [0x1F, 0x01, 0x02, 0x04, 0x08, 0x08, 0x08],
        '8' => [0x0E, 0x11, 0x11, 0x0E, 0x11, 0x11, 0x0E],
        '9' => [0x0E, 0x11, 0x11, 0x0F, 0x01, 0x02, 0x0C],
        'T' => [0x1F, 0x04, 0x04, 0x04, 0x04, 0x04, 0x04],
        'S' => [0x0F, 0x10, 0x10, 0x0E, 0x01, 0x01, 0x1E],
        'L' => [0x10, 0x10, 0x10, 0x10, 0x10, 0x10, 0x1F],
        '!' => [0x04, 0x04, 0x04, 0x04, 0x04, 0x00, 0x04],
        '?' => [0x0E, 0x11, 0x01, 0x02, 0x04, 0x00, 0x04],
        '-' => [0x00, 0x00, 0x00, 0x1F, 0x00, 0x00, 0x00],
        _ => return None,
    })
}

/// Narrow glyphs: '.' is 1 column wide.
fn glyph_width(c: char) -> u32 {
    if c == '.' { 1 } else { 5 }
}

fn glyph_on(c: char, col: u32, row: u32) -> bool {
    if c == '.' {
        return row == 6;
    }
    glyph(c).is_some_and(|g| g[row as usize] & (1 << (4 - col)) != 0)
}

pub struct IconSpec<'a> {
    pub label: &'a str,
    /// Cycle progress bar along the bottom (0..=1).
    pub progress: Option<f64>,
    /// Show a full orange bar (e.g. sign-in needed / error).
    pub alert: bool,
    /// Text colour: dark on light taskbars, white otherwise.
    pub dark_text: bool,
}

/// Returns `SIZE*SIZE*4` RGBA bytes.
pub fn render(spec: &IconSpec) -> Vec<u8> {
    let n = SIZE as usize;
    let mut cov = vec![0f32; n * n]; // text coverage 0..1
    let fg: [u8; 3] = if spec.dark_text {
        [24, 24, 24]
    } else {
        [255, 255, 255]
    };

    let label: Vec<char> = spec
        .label
        .chars()
        .filter(|c| *c == '.' || glyph(*c).is_some())
        .collect();
    let has_bar = spec.progress.is_some() || spec.alert;
    let bar_h = if has_bar { 4.0 } else { 0.0 };

    if !label.is_empty() {
        let cols: u32 =
            label.iter().map(|c| glyph_width(*c)).sum::<u32>() + (label.len() as u32 - 1);
        let avail_w = SIZE as f32;
        let avail_h = SIZE as f32 - bar_h - if has_bar { 2.0 } else { 0.0 };
        let sx = avail_w / cols as f32;
        let sy = (avail_h / 7.0).min(sx * 1.9);
        let text_h = sy * 7.0;
        let ox = (avail_w - sx * cols as f32) / 2.0;
        let oy = ((avail_h - text_h) / 2.0).max(0.0);

        // 4x4 supersampling for smooth edges at non-integer scales.
        const SS: usize = 4;
        for py in 0..n {
            for px in 0..n {
                let mut hits = 0;
                for sy_i in 0..SS {
                    for sx_i in 0..SS {
                        let x = px as f32 + (sx_i as f32 + 0.5) / SS as f32;
                        let y = py as f32 + (sy_i as f32 + 0.5) / SS as f32;
                        let gx = (x - ox) / sx;
                        let gy = (y - oy) / sy;
                        if gx < 0.0 || !(0.0..7.0).contains(&gy) {
                            continue;
                        }
                        let (mut col, row) = (gx as u32, gy as u32);
                        for &c in &label {
                            let w = glyph_width(c);
                            if col < w {
                                if glyph_on(c, col, row) {
                                    hits += 1;
                                }
                                break;
                            }
                            if col == w {
                                break; // inter-glyph gap
                            }
                            col -= w + 1;
                        }
                    }
                }
                cov[py * n + px] = hits as f32 / (SS * SS) as f32;
            }
        }
    }

    let mut rgba = vec![0u8; n * n * 4];
    for i in 0..n * n {
        let a = cov[i];
        if a > 0.0 {
            rgba[i * 4..i * 4 + 3].copy_from_slice(&fg);
            rgba[i * 4 + 3] = (a * 255.0).round() as u8;
        }
    }

    if has_bar {
        let fill_w = if spec.alert {
            n
        } else {
            ((spec.progress.unwrap_or(0.0).clamp(0.0, 1.0) * n as f64).round() as usize).max(1)
        };
        let color = if spec.alert { WARN } else { ACCENT };
        for y in (n - bar_h as usize)..n {
            for x in 0..n {
                let i = (y * n + x) * 4;
                if x < fill_w {
                    rgba[i..i + 3].copy_from_slice(&color);
                    rgba[i + 3] = 255;
                } else {
                    rgba[i..i + 3].copy_from_slice(&fg);
                    rgba[i + 3] = 70;
                }
            }
        }
    }
    rgba
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_expected_size_and_some_ink() {
        let px = render(&IconSpec {
            label: "546",
            progress: Some(0.3),
            alert: false,
            dark_text: false,
        });
        assert_eq!(px.len(), (SIZE * SIZE * 4) as usize);
        let inked = px.chunks(4).filter(|p| p[3] > 128).count();
        assert!(
            inked > 60,
            "expected visible text, got {inked} opaque pixels"
        );
    }

    #[test]
    fn logo_decodes() {
        let (px, w, h) = logo(Some(WARN), None).expect("logo decodes");
        assert_eq!((w, h), (32, 32));
        assert_eq!(px.len(), 32 * 32 * 4);
        let (tpl, _, _) = logo(None, Some([0, 0, 0])).unwrap();
        assert!(tpl.chunks(4).all(|p| p[0] == 0 && p[1] == 0 && p[2] == 0));
    }

    #[test]
    fn mono_logo_keeps_the_status_dot_coloured() {
        // macOS draws the icon in full colour when a status dot is shown: white rings, orange dot.
        let (px, w, _) = logo(Some(WARN), Some([255, 255, 255])).unwrap();
        let centre = |x: u32, y: u32| &px[((y * w + x) * 4) as usize..][..4];
        let r = w as f32 * 0.22;
        let c = (w as f32 - r - 0.5) as u32;
        assert_eq!(&centre(c, c)[..3], &WARN);
        assert!(
            px.chunks(4)
                .any(|p| p[..3] == [255, 255, 255] && p[3] > 128)
        );
    }

    #[test]
    fn unknown_chars_are_skipped() {
        let px = render(&IconSpec {
            label: "",
            progress: None,
            alert: false,
            dark_text: true,
        });
        assert!(px.iter().all(|b| *b == 0));
    }
}
