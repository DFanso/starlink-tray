//! Renders the dish's obstruction map (a polar sky plot: zenith in the centre, north up) as a PNG.

use crate::dish::ObstructionMap;

/// Clear sky (high SNR) and obstructed (low SNR) colours.
const CLEAR: [f32; 3] = [56.0, 132.0, 255.0];
const BLOCKED: [f32; 3] = [239.0, 68.0, 68.0];

/// RGBA pixels, `map.cols` x `map.rows`; cells without data are transparent.
pub fn render_rgba(map: &ObstructionMap) -> Vec<u8> {
    let mut out = Vec::with_capacity(map.snr.len() * 4);
    for &v in &map.snr {
        if v < 0.0 {
            out.extend_from_slice(&[0, 0, 0, 0]);
            continue;
        }
        let t = v.clamp(0.0, 1.0);
        // Anything not clearly clear reads as an obstruction.
        let k = ((t - 0.2) / 0.7).clamp(0.0, 1.0);
        let c: Vec<u8> = (0..3)
            .map(|i| (BLOCKED[i] + (CLEAR[i] - BLOCKED[i]) * k).round() as u8)
            .collect();
        out.extend_from_slice(&[c[0], c[1], c[2], 255]);
    }
    out
}

pub fn render_png(map: &ObstructionMap) -> Vec<u8> {
    let rgba = render_rgba(map);
    let mut png = Vec::new();
    {
        let mut enc = png::Encoder::new(&mut png, map.cols as u32, map.rows as u32);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        if let Ok(mut w) = enc.write_header() {
            let _ = w.write_image_data(&rgba);
        }
    }
    png
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colours_cells() {
        let map = ObstructionMap {
            rows: 1,
            cols: 3,
            snr: vec![-1.0, 0.0, 1.0],
            max_theta_deg: 80.0,
        };
        let px = render_rgba(&map);
        assert_eq!(&px[0..4], &[0, 0, 0, 0]);
        assert_eq!(&px[4..8], &[239, 68, 68, 255]);
        assert_eq!(&px[8..12], &[56, 132, 255, 255]);
        assert!(render_png(&map).starts_with(&[0x89, b'P', b'N', b'G']));
    }
}
