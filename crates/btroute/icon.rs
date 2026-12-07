//! The one BT Route icon: a blue disc with three white bars (a sound level).
//! Used for the window icon, the Linux tray, and the macOS status item.

const BLUE: [u8; 3] = [52, 152, 219];
const WHITE: [u8; 3] = [255, 255, 255];

/// (centre x, bar height), both as fractions of the icon size. Bars are vertically centred.
const BARS: [(f32, f32); 3] = [(0.30, 0.25), (0.50, 0.50), (0.70, 0.35)];
const BAR_WIDTH: f32 = 0.09;

/// Square RGBA8 pixels, `size` by `size`. Outside the disc is transparent.
pub fn rgba(size: u32) -> Vec<u8> {
    let s = size as f32;
    let c = s / 2.0;
    let mut data = Vec::with_capacity((size * size * 4) as usize);
    for y in 0..size {
        for x in 0..size {
            let px = x as f32 + 0.5;
            let py = y as f32 + 0.5;
            let (dx, dy) = (px - c, py - c);
            if dx * dx + dy * dy > c * c {
                data.extend_from_slice(&[0, 0, 0, 0]);
                continue;
            }
            let in_bar = BARS.iter().any(|&(fx, fh)| {
                (px - fx * s).abs() <= BAR_WIDTH * s / 2.0 && (py - c).abs() <= fh * s / 2.0
            });
            let [r, g, b] = if in_bar { WHITE } else { BLUE };
            data.extend_from_slice(&[r, g, b, 255]);
        }
    }
    data
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn has_four_bytes_per_pixel() {
        assert_eq!(rgba(22).len(), 22 * 22 * 4);
    }

    #[test]
    fn corners_are_transparent_and_centre_is_opaque() {
        let size = 32;
        let px = rgba(size);
        assert_eq!(px[3], 0, "top-left corner is outside the disc");
        let centre = ((size / 2) * size + size / 2) as usize * 4;
        assert_eq!(px[centre + 3], 255, "centre is inside the disc");
    }
}
