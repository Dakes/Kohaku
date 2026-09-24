//! The one place Kohaku calls libwebp: its lossy encoder on raw RGBA pixels. Uploaded
//! bytes never reach C; libwebp's decoders are banned in `clippy.toml` and by
//! `tests/source_scan.rs` (design §6 Screenshots step 7; change screenshots D3).

/// Lossy WebP of `rgba` (`width` × `height` × 4 bytes); `None` when libwebp fails.
pub fn lossy(rgba: &[u8], width: u32, height: u32, quality: f32) -> Option<Vec<u8>> {
    let expected = usize::try_from(u64::from(width) * u64::from(height) * 4).ok()?;
    if rgba.len() != expected || width == 0 || height == 0 {
        return None;
    }
    let encoder = webp::Encoder::from_rgba(rgba, width, height);
    let memory = encoder.encode_simple(false, quality).ok()?;
    Some(memory.to_vec())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_lossy_webp() {
        let rgba = vec![200u8; 16 * 8 * 4];
        let webp = lossy(&rgba, 16, 8, 80.0).unwrap();
        assert_eq!(&webp[..4], b"RIFF");
        assert_eq!(&webp[8..12], b"WEBP");
        assert_eq!(&webp[12..16], b"VP8X", "extended format, as alpha is kept");
        assert_eq!(
            lossy(&rgba, 16, 9, 80.0),
            None,
            "a size mismatch is refused"
        );
    }
}
