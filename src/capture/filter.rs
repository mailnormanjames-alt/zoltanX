//! Filter pass from PROJECT.md §11 (step 2.3). Rejected assets keep their
//! state and reason so the UI can badge them; they are never removed.

use crate::constants::MIN_SHORT_EDGE;

/// IAB portrait ad ratios rejected by the spec: 300×600, 320×480, 160×600,
/// 250×300.
const IAB_AD_SIZES: [(u32, u32); 4] = [(300, 600), (320, 480), (160, 600), (250, 300)];

/// Check a URL with no bytes yet. Returns the reject reason, or `None` when
/// the URL looks eligible.
pub fn check_url(url: &str) -> Option<&'static str> {
    let lower = url.trim().to_ascii_lowercase();
    if lower.is_empty() {
        return Some("empty url");
    }
    if lower.starts_with("data:") {
        return Some("data uri");
    }
    let path = lower.split(['?', '#']).next().unwrap_or(&lower);
    if path.ends_with(".svg") || path.ends_with(".svgz") || lower.starts_with("data:image/svg") {
        return Some("svg");
    }
    if path.contains("avatar") || path.contains("/av-") {
        return Some("avatar");
    }
    if path.contains("logo") {
        return Some("site logo");
    }
    if path.contains("spacer") || path.contains("blank.gif") || path.contains("pixel.gif") {
        return Some("spacer");
    }
    if path.contains("smiley") || path.contains("smilies") || path.contains("emoji") {
        return Some("emoji");
    }
    if path.contains("signature") || path.contains("/sig-") {
        return Some("signature");
    }
    if path.contains("/ads/") || path.contains("/advert") || path.contains("/banner") {
        return Some("ad slot");
    }
    None
}

/// Check the first bytes of an image. Unknown types are rejected.
pub fn check_bytes(bytes: &[u8]) -> Option<&'static str> {
    if bytes.is_empty() {
        return Some("empty body");
    }
    let is_jpeg = bytes.starts_with(&[0xFF, 0xD8, 0xFF]);
    let is_png = bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]);
    let is_gif = bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a");
    let is_webp = bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP";
    let is_bmp = bytes.starts_with(b"BM");
    let is_avif = bytes.len() >= 12 && &bytes[4..8] == b"ftyp" && (&bytes[8..12] == b"avif" || &bytes[8..12] == b"avis");
    let head = &bytes[..bytes.len().min(64)];
    let is_svg = head.windows(4).any(|w| w == b"<svg");
    if is_svg {
        return Some("svg");
    }
    if is_jpeg || is_png || is_gif || is_webp || is_bmp || is_avif {
        None
    } else {
        Some("non-image bytes")
    }
}

/// Read width and height from PNG, JPEG or GIF bytes. `None` when unknown.
pub fn image_dims(bytes: &[u8]) -> Option<(u32, u32)> {
    // PNG: IHDR chunk at offset 16.
    if bytes.len() >= 24 && bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]) {
        let w = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
        let h = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
        return Some((w, h));
    }
    // GIF: width and height are little-endian 16-bit at offset 6.
    if bytes.len() >= 10 && (bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a")) {
        let w = u16::from_le_bytes([bytes[6], bytes[7]]) as u32;
        let h = u16::from_le_bytes([bytes[8], bytes[9]]) as u32;
        return Some((w, h));
    }
    // JPEG: walk markers to the first SOF (C0..C3).
    if bytes.len() >= 4 && bytes[0] == 0xFF && bytes[1] == 0xD8 {
        let mut i = 2usize;
        while i + 9 < bytes.len() {
            if bytes[i] != 0xFF {
                i += 1;
                continue;
            }
            let marker = bytes[i + 1];
            if matches!(marker, 0xC0..=0xC3 | 0xC5..=0xC7 | 0xC9..=0xCB | 0xCD..=0xCF) {
                let h = u16::from_be_bytes([bytes[i + 5], bytes[i + 6]]) as u32;
                let w = u16::from_be_bytes([bytes[i + 7], bytes[i + 8]]) as u32;
                return Some((w, h));
            }
            let len = u16::from_be_bytes([bytes[i + 2], bytes[i + 3]]) as usize;
            if len < 2 {
                break;
            }
            i += 2 + len;
        }
    }
    None
}

/// Check image dimensions: IAB portrait ad ratios and the 350 px minimum
/// short edge.
pub fn check_dims(w: u32, h: u32) -> Option<&'static str> {
    if w == 0 || h == 0 {
        return Some("bad size");
    }
    if IAB_AD_SIZES.contains(&(w, h)) || IAB_AD_SIZES.contains(&(h, w)) {
        return Some("ad ratio");
    }
    if w.min(h) < MIN_SHORT_EDGE {
        return Some("too small");
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn url_rules() {
        assert_eq!(check_url("https://fsiblog.dog/wp-content/uploads/a.jpg"), None);
        assert_eq!(check_url("data:image/png;base64,AAA"), Some("data uri"));
        assert_eq!(check_url("https://x.test/a.svg"), Some("svg"));
        assert_eq!(check_url("https://x.test/avatar/u1.png"), Some("avatar"));
        assert_eq!(check_url("https://x.test/logo.png"), Some("site logo"));
        assert_eq!(check_url("https://x.test/spacer.gif"), Some("spacer"));
        assert_eq!(check_url("https://x.test/emoji/happy.png"), Some("emoji"));
        assert_eq!(check_url("https://x.test/ads/banner.jpg"), Some("ad slot"));
    }

    #[test]
    fn magic_bytes_and_dims() {
        let jpg = [0xFFu8, 0xD8, 0xFF, 0xE0, 0, 0];
        let png = [0x89u8, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0];
        assert_eq!(check_bytes(&jpg), None);
        assert_eq!(check_bytes(&png), None);
        assert_eq!(check_bytes(b"<html>nope</html>"), Some("non-image bytes"));
        assert_eq!(check_bytes(b"<svg xmlns=...></svg>"), Some("svg"));
        assert_eq!(check_bytes(b""), Some("empty body"));

        assert_eq!(check_dims(1280, 720), None);
        assert_eq!(check_dims(300, 600), Some("ad ratio"));
        assert_eq!(check_dims(320, 480), Some("ad ratio"));
        assert_eq!(check_dims(160, 600), Some("ad ratio"));
        assert_eq!(check_dims(250, 300), Some("ad ratio"));
        assert_eq!(check_dims(200, 800), Some("too small"));
        assert_eq!(check_dims(350, 350), None);
    }

    #[test]
    fn reads_dims_from_headers() {
        // PNG header with 640x360.
        let mut png = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0, 0, 0, 13];
        png.extend_from_slice(b"IHDR");
        png.extend_from_slice(&640u32.to_be_bytes());
        png.extend_from_slice(&360u32.to_be_bytes());
        assert_eq!(image_dims(&png), Some((640, 360)));

        // GIF with 1280x720.
        let mut gif = b"GIF89a".to_vec();
        gif.extend_from_slice(&1280u16.to_le_bytes());
        gif.extend_from_slice(&720u16.to_le_bytes());
        assert_eq!(image_dims(&gif), Some((1280, 720)));

        // JPEG SOF0 with 800x600.
        let jpg = [
            0xFF, 0xD8, // SOI
            0xFF, 0xC0, 0x00, 0x11, 0x08, 0x02, 0x58, 0x03, 0x20, 0x03, // SOF0 len 17, h=600, w=800
        ];
        assert_eq!(image_dims(&jpg), Some((800, 600)));
        assert_eq!(image_dims(b"not an image"), None);
    }
}
