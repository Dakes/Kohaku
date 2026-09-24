//! Rebuilds an upload from the parts Kohaku recognises before any decoder sees it
//! (change screenshots D2). Metadata, colour profiles, comments and unknown parts are
//! dropped, so decoders never inflate a profile or walk thousands of segments, and the
//! decode charge is computed from exactly the stream they decode.

use super::Refused;

/// Segments a JPEG may keep: tables, frame, scans and restart intervals. A progressive
/// image has a few dozen; the bound keeps decoder work per marker small.
const MAX_JPEG_SEGMENTS: usize = 512;

/// A rebuilt upload and what its decoder holds besides the output buffer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cleaned {
    pub bytes: Vec<u8>,
    /// Bytes per pixel the decoder keeps that `max_alloc` does not see.
    pub extra_per_pixel: u64,
}

/// A PNG keeping only `IHDR`, `PLTE`, `tRNS`, `IDAT` and `IEND`: no compressed profile or
/// text is ever inflated, and an animation becomes its default image.
pub fn png(bytes: &[u8]) -> Result<Cleaned, Refused> {
    let mut out = bytes.get(..8).ok_or(Refused::Broken)?.to_vec();
    let mut at = 8;
    let mut first = true;
    loop {
        let length = u32::from_be_bytes(
            bytes
                .get(at..at + 4)
                .ok_or(Refused::Broken)?
                .try_into()
                .map_err(|_| Refused::Broken)?,
        );
        let end = usize::try_from(length)
            .ok()
            .and_then(|length| (at + 12).checked_add(length))
            .ok_or(Refused::Broken)?;
        let chunk = bytes.get(at..end).ok_or(Refused::Broken)?;
        let kind = &chunk[4..8];
        if first != (kind == b"IHDR") {
            return Err(Refused::Broken);
        }
        first = false;
        match kind {
            b"IHDR" | b"PLTE" | b"tRNS" | b"IDAT" => out.extend_from_slice(chunk),
            b"IEND" => {
                out.extend_from_slice(chunk);
                return Ok(Cleaned {
                    bytes: out,
                    extra_per_pixel: 0,
                });
            }
            // An unknown critical chunk (uppercase first letter) changes how pixels decode.
            _ if kind[0].is_ascii_uppercase() => return Err(Refused::Broken),
            _ => {}
        }
        at = end;
    }
}

/// A JPEG keeping only its tables, frame, scans, `APP0` (JFIF) and `APP14` (Adobe colour
/// transform), in a canonical stream: no fill bytes, nothing between segments. The extra
/// charge is zune-jpeg's i16 coefficient planes of a progressive image.
pub fn jpeg(bytes: &[u8]) -> Result<Cleaned, Refused> {
    if bytes.get(..2) != Some(&[0xFF, 0xD8]) {
        return Err(Refused::Broken);
    }
    let mut out = Vec::with_capacity(bytes.len());
    out.extend_from_slice(&[0xFF, 0xD8]);
    let mut at = 2;
    let mut frame: Option<(bool, u64)> = None;
    // Components of the first scan: fewer than the frame's make a baseline image keep
    // coefficient planes too (zune-jpeg decodes non-interleaved scans that way).
    let mut first_scan: Option<u64> = None;
    let mut segments = 0;
    loop {
        // A file ending inside its last scan has an implied EOI.
        let end_of_image =
            at == bytes.len() || (bytes.get(at) == Some(&0xFF) && bytes.get(at + 1) == Some(&0xD9));
        if end_of_image {
            let (Some((progressive, components)), Some(scanned)) = (frame, first_scan) else {
                return Err(Refused::Broken);
            };
            out.extend_from_slice(&[0xFF, 0xD9]);
            let planes = progressive || scanned < components;
            return Ok(Cleaned {
                bytes: out,
                extra_per_pixel: if planes { 2 * components } else { 0 },
            });
        }
        // Fill bytes: any number of 0xFF before a marker.
        while bytes.get(at) == Some(&0xFF) && bytes.get(at + 1) == Some(&0xFF) {
            at += 1;
        }
        if bytes.get(at) != Some(&0xFF) {
            return Err(Refused::Broken);
        }
        let marker = *bytes.get(at + 1).ok_or(Refused::Broken)?;
        if marker == 0xD9 {
            continue;
        }
        let length = usize::from(u16::from_be_bytes([
            *bytes.get(at + 2).ok_or(Refused::Broken)?,
            *bytes.get(at + 3).ok_or(Refused::Broken)?,
        ]));
        if length < 2 {
            return Err(Refused::Broken);
        }
        let end = at + 2 + length;
        let segment = bytes.get(at..end).ok_or(Refused::Broken)?;
        segments += 1;
        if segments > MAX_JPEG_SEGMENTS {
            return Err(Refused::Broken);
        }
        match marker {
            0xC0..=0xC2 => {
                let components = *segment.get(9).ok_or(Refused::Broken)?;
                if frame.is_some()
                    || !(1..=4).contains(&components)
                    || length != 8 + 3 * usize::from(components)
                {
                    return Err(Refused::Broken);
                }
                frame = Some((marker == 0xC2, u64::from(components)));
                out.extend_from_slice(segment);
            }
            // Any other SOF: lossless, hierarchical, arithmetic.
            0xC3 | 0xC5..=0xC7 | 0xC9..=0xCB | 0xCD..=0xCF => return Err(Refused::JpegType),
            // DHT, DAC, DQT, DRI, APP0, APP14.
            0xC4 | 0xCC | 0xDB | 0xDD | 0xE0 | 0xEE => out.extend_from_slice(segment),
            // Other APPn (EXIF, XMP, ICC profiles, …) and comments.
            0xE1..=0xED | 0xEF | 0xFE => {}
            0xDA => {
                if frame.is_none() {
                    return Err(Refused::Broken);
                }
                let components = *segment.get(4).ok_or(Refused::Broken)?;
                first_scan.get_or_insert(u64::from(components));
                out.extend_from_slice(segment);
                at = scan_end(bytes, end)?;
                out.extend_from_slice(&bytes[end..at]);
                continue;
            }
            _ => return Err(Refused::Broken),
        }
        at = end;
    }
}

/// The end of entropy-coded data starting at `at`: the next 0xFF that is neither
/// stuffing (0xFF 0x00) nor a restart marker, or the end of the file.
fn scan_end(bytes: &[u8], mut at: usize) -> Result<usize, Refused> {
    loop {
        match (bytes.get(at), bytes.get(at + 1)) {
            (Some(0xFF), Some(0x00 | 0xD0..=0xD7)) => at += 2,
            (Some(0xFF), Some(_)) => return Ok(at),
            // A lone 0xFF as the last byte: truncated inside a marker.
            (Some(0xFF), None) => return Err(Refused::Broken),
            (Some(_), _) => at += 1,
            (None, _) => return Ok(at),
        }
    }
}

/// A lossy WebP: a simple `VP8 ` file, or a still `VP8X` file keeping only its `VP8 `
/// bitstream and an uncompressed `ALPH`. Lossless data, including compressed alpha,
/// and animations are refused: image-webp sizes their Huffman tables from the file
/// without a bound (a 4 MB file can need over 1 GB).
pub fn webp(bytes: &[u8]) -> Result<Cleaned, Refused> {
    let riff = u32::from_le_bytes(
        bytes
            .get(4..8)
            .ok_or(Refused::Broken)?
            .try_into()
            .map_err(|_| Refused::Broken)?,
    );
    let body_end = usize::try_from(riff)
        .ok()
        .and_then(|riff| riff.checked_add(8))
        .filter(|&end| end <= bytes.len())
        .ok_or(Refused::Broken)?;
    let chunks = webp_chunks(bytes.get(12..body_end).ok_or(Refused::Broken)?)?;
    let (first, first_data) = *chunks.first().ok_or(Refused::Broken)?;
    match first {
        b"VP8 " => {
            vp8_size(first_data)?;
            Ok(Cleaned {
                bytes: riff_webp(&[(b"VP8 ", first_data)]),
                extra_per_pixel: 2,
            })
        }
        b"VP8X" => {
            let header = first_data.get(..10).ok_or(Refused::Broken)?;
            // Bit 1: animation.
            if header[0] & 0x02 != 0 {
                return Err(Refused::WebpType);
            }
            let mut alpha = None;
            let mut image = None;
            for &(kind, data) in &chunks[1..] {
                match kind {
                    b"ALPH" if alpha.is_none() => {
                        // Bits 0–1 of the first byte: compression, 0 for none.
                        if data.first().ok_or(Refused::Broken)? & 0x03 != 0 {
                            return Err(Refused::WebpType);
                        }
                        alpha = Some(data);
                    }
                    b"VP8 " if image.is_none() => image = Some(data),
                    b"VP8L" | b"ANIM" | b"ANMF" => return Err(Refused::WebpType),
                    _ => {}
                }
            }
            let image = image.ok_or(Refused::Broken)?;
            // image-webp decodes the frame at its own size before comparing it with the
            // canvas, which is what the charge counts.
            let canvas =
                |at: usize| u32::from_le_bytes([header[at], header[at + 1], header[at + 2], 0]) + 1;
            if vp8_size(image)? != (canvas(4), canvas(7)) {
                return Err(Refused::Broken);
            }
            let mut extended = header.to_vec();
            // Only the alpha flag (bit 4) stays; profile and metadata chunks are gone.
            extended[0] = if alpha.is_some() { 0x10 } else { 0 };
            extended[1..4].fill(0);
            let mut kept: Vec<Chunk<'_>> = vec![(b"VP8X", &extended)];
            if let Some(alpha) = alpha {
                kept.push((b"ALPH", alpha));
            }
            kept.push((b"VP8 ", image));
            Ok(Cleaned {
                bytes: riff_webp(&kept),
                // YUV planes, the alpha plane and its filter buffers.
                extra_per_pixel: 8,
            })
        }
        b"VP8L" => Err(Refused::WebpType),
        _ => Err(Refused::Broken),
    }
}

/// The size a `VP8 ` key frame declares: frame tag, start code `9D 01 2A`, then 14-bit
/// width and height.
fn vp8_size(data: &[u8]) -> Result<(u32, u32), Refused> {
    let header = data.get(..10).ok_or(Refused::Broken)?;
    // Bit 0 of the frame tag is 0 for a key frame.
    if header[0] & 0x01 != 0 || header[3..6] != [0x9D, 0x01, 0x2A] {
        return Err(Refused::Broken);
    }
    let side = |at: usize| u32::from(u16::from_le_bytes([header[at], header[at + 1]]) & 0x3FFF);
    Ok((side(6), side(8)))
}

/// A RIFF chunk: four-character code and data.
type Chunk<'a> = (&'a [u8; 4], &'a [u8]);

/// The chunks of a RIFF body, padding skipped.
fn webp_chunks(mut body: &[u8]) -> Result<Vec<Chunk<'_>>, Refused> {
    let mut chunks = Vec::new();
    while !body.is_empty() {
        let kind: &[u8; 4] = body
            .get(..4)
            .ok_or(Refused::Broken)?
            .try_into()
            .map_err(|_| Refused::Broken)?;
        let size = u32::from_le_bytes(
            body.get(4..8)
                .ok_or(Refused::Broken)?
                .try_into()
                .map_err(|_| Refused::Broken)?,
        );
        let end = usize::try_from(size)
            .ok()
            .and_then(|size| size.checked_add(8))
            .ok_or(Refused::Broken)?;
        let data = body.get(8..end).ok_or(Refused::Broken)?;
        chunks.push((kind, data));
        body = body.get(end + (end % 2)..).unwrap_or_default();
    }
    Ok(chunks)
}

fn riff_webp(chunks: &[Chunk<'_>]) -> Vec<u8> {
    let mut body = b"WEBP".to_vec();
    for (kind, data) in chunks {
        body.extend_from_slice(*kind);
        body.extend_from_slice(&u32::try_from(data.len()).unwrap_or(u32::MAX).to_le_bytes());
        body.extend_from_slice(data);
        if data.len() % 2 == 1 {
            body.push(0);
        }
    }
    let mut out = b"RIFF".to_vec();
    out.extend_from_slice(&u32::try_from(body.len()).unwrap_or(u32::MAX).to_le_bytes());
    out.extend(body);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png_chunk(kind: &[u8; 4], data: &[u8]) -> Vec<u8> {
        let mut chunk = u32::try_from(data.len()).unwrap().to_be_bytes().to_vec();
        chunk.extend_from_slice(kind);
        chunk.extend_from_slice(data);
        chunk.extend_from_slice(&[0, 0, 0, 0]);
        chunk
    }

    #[test]
    fn png_keeps_only_pixel_chunks() {
        let mut file = b"\x89PNG\r\n\x1a\n".to_vec();
        for (kind, data) in [
            (b"IHDR", &[1u8; 13][..]),
            (b"iCCP", b"profile\0\0zlib"),
            (b"PLTE", b"rgb"),
            (b"eXIf", b"gps"),
            (b"IDAT", b"pixels"),
            (b"IEND", b""),
        ] {
            file.extend(png_chunk(kind, data));
        }
        file.extend_from_slice(b"trailing");
        let cleaned = png(&file).unwrap();
        let text = String::from_utf8_lossy(&cleaned.bytes);
        for kept in ["IHDR", "PLTE", "IDAT", "IEND"] {
            assert!(text.contains(kept), "{kept}");
        }
        for dropped in ["iCCP", "profile", "eXIf", "gps", "trailing"] {
            assert!(!text.contains(dropped), "{dropped}");
        }
        assert_eq!(cleaned.extra_per_pixel, 0);
    }

    #[test]
    fn png_structure_is_enforced() {
        let sig = b"\x89PNG\r\n\x1a\n".to_vec();
        // IDAT first, an unknown critical chunk, a length past the end, no IEND.
        let cases: [Vec<Vec<u8>>; 4] = [
            vec![png_chunk(b"IDAT", b"x")],
            vec![png_chunk(b"IHDR", &[0; 13]), png_chunk(b"ABCD", b"")],
            vec![png_chunk(b"IHDR", &[0; 13]), vec![0xFF, 0xFF, 0xFF, 0xF0]],
            vec![png_chunk(b"IHDR", &[0; 13]), png_chunk(b"IDAT", b"x")],
        ];
        for chunks in cases {
            let file = [sig.clone(), chunks.concat()].concat();
            assert_eq!(png(&file), Err(Refused::Broken));
        }
    }

    fn segment(marker: u8, data: &[u8]) -> Vec<u8> {
        let mut out = vec![0xFF, marker];
        out.extend_from_slice(&u16::try_from(data.len() + 2).unwrap().to_be_bytes());
        out.extend_from_slice(data);
        out
    }

    fn sof(marker: u8, components: u8) -> Vec<u8> {
        let mut data = vec![8, 0, 16, 0, 16, components];
        for c in 0..components {
            data.extend_from_slice(&[c + 1, 0x11, 0]);
        }
        segment(marker, &data)
    }

    fn jpeg_file(parts: &[Vec<u8>]) -> Vec<u8> {
        [vec![0xFF, 0xD8], parts.concat(), vec![0xFF, 0xD9]].concat()
    }

    #[test]
    fn jpeg_drops_metadata_and_charges_progressive_planes() {
        let scan = [
            segment(0xDA, &[1, 1, 0, 0, 63, 0]),
            vec![1, 0xFF, 0x00, 2, 0xFF, 0xD3, 3],
        ]
        .concat();
        let file = jpeg_file(&[
            segment(0xE0, b"JFIF\0"),
            segment(0xE1, b"Exif\0\0SecretName"),
            segment(0xE2, b"ICC_PROFILE\0"),
            segment(0xFE, b"comment"),
            segment(0xDB, &[0; 65]),
            sof(0xC2, 3),
            scan.clone(),
        ]);
        let cleaned = jpeg(&file).unwrap();
        assert_eq!(cleaned.extra_per_pixel, 6);
        let text = String::from_utf8_lossy(&cleaned.bytes);
        for dropped in ["Exif", "SecretName", "ICC_PROFILE", "comment"] {
            assert!(!text.contains(dropped), "{dropped}");
        }
        assert!(text.contains("JFIF"));
        assert!(
            cleaned
                .bytes
                .windows(scan.len())
                .any(|w| w == scan.as_slice())
        );
        let baseline = jpeg(&jpeg_file(&[sof(0xC0, 1), scan.clone()])).unwrap();
        assert_eq!(baseline.extra_per_pixel, 0);
        // A baseline frame whose first scan holds fewer components keeps planes too.
        let interleaved = segment(0xDA, &[3, 1, 0, 2, 0x11, 3, 0x11, 0, 63, 0]);
        let whole = jpeg(&jpeg_file(&[sof(0xC0, 3), interleaved])).unwrap();
        assert_eq!(whole.extra_per_pixel, 0);
        let split = jpeg(&jpeg_file(&[sof(0xC0, 3), scan.clone(), scan.clone()])).unwrap();
        assert_eq!(split.extra_per_pixel, 6);
    }

    #[test]
    fn jpeg_tricks_are_refused() {
        let scan = [segment(0xDA, &[1, 1, 0, 0, 63, 0]), vec![1, 2, 3]].concat();
        // A progressive frame hidden behind a bogus 0x00 marker, as zune-jpeg reads it.
        let hidden = jpeg_file(&[vec![0xFF, 0x00, 0x00, 0x19], sof(0xC2, 3), scan.clone()]);
        assert_eq!(jpeg(&hidden), Err(Refused::Broken));
        let two_frames = jpeg_file(&[sof(0xC0, 3), sof(0xC2, 3), scan.clone()]);
        assert_eq!(jpeg(&two_frames), Err(Refused::Broken));
        let no_frame = jpeg_file(std::slice::from_ref(&scan));
        assert_eq!(jpeg(&no_frame), Err(Refused::Broken));
        let many: Vec<Vec<u8>> = (0..MAX_JPEG_SEGMENTS)
            .map(|_| segment(0xDB, &[0; 65]))
            .collect();
        let crowded = jpeg_file(&[many.concat(), sof(0xC0, 1), scan.clone()]);
        assert_eq!(jpeg(&crowded), Err(Refused::Broken));
        for marker in [0xC3, 0xC5, 0xC9, 0xCF] {
            assert_eq!(
                jpeg(&jpeg_file(&[sof(marker, 3), scan.clone()])),
                Err(Refused::JpegType)
            );
        }
        assert_eq!(
            jpeg(&jpeg_file(&[sof(0xC0, 5), scan.clone()])),
            Err(Refused::Broken)
        );
        let cut_in_segment = [vec![0xFF, 0xD8], sof(0xC0, 1)[..5].to_vec()].concat();
        assert_eq!(jpeg(&cut_in_segment), Err(Refused::Broken));
        // A file ending inside its scan has an implied EOI.
        let no_eoi = [vec![0xFF, 0xD8], sof(0xC0, 1), scan].concat();
        let cleaned = jpeg(&no_eoi).unwrap();
        assert!(cleaned.bytes.ends_with(&[3, 0xFF, 0xD9]));
    }

    fn riff(chunks: &[Chunk<'_>]) -> Vec<u8> {
        riff_webp(chunks)
    }

    /// A key frame header declaring 10 × 10.
    const FRAME: &[u8] = &[0x10, 0, 0, 0x9D, 0x01, 0x2A, 10, 0, 10, 0, 1, 2];

    #[test]
    fn webp_keeps_only_lossy_data() {
        let simple = riff(&[(b"VP8 ", FRAME), (b"EXIF", b"gps")]);
        let cleaned = webp(&simple).unwrap();
        assert_eq!(cleaned.bytes, riff(&[(b"VP8 ", FRAME)]));
        assert_eq!(cleaned.extra_per_pixel, 2);

        let header = [0x3C, 0, 0, 0, 9, 0, 0, 9, 0, 0];
        // A canvas other than the frame's size: the frame would decode uncharged.
        let small_canvas = [0x10, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        assert_eq!(
            webp(&riff(&[(b"VP8X", &small_canvas), (b"VP8 ", FRAME)])),
            Err(Refused::Broken)
        );
        assert_eq!(
            webp(&riff(&[(b"VP8 ", b"no key frame")])),
            Err(Refused::Broken)
        );
        let extended = riff(&[
            (b"VP8X", &header),
            (b"ICCP", b"profile"),
            (b"ALPH", &[0, 1, 2, 3]),
            (b"VP8 ", FRAME),
            (b"XMP ", b"xmp"),
        ]);
        let cleaned = webp(&extended).unwrap();
        let mut kept_header = header;
        kept_header[0] = 0x10;
        assert_eq!(
            cleaned.bytes,
            riff(&[
                (b"VP8X", &kept_header),
                (b"ALPH", &[0, 1, 2, 3]),
                (b"VP8 ", FRAME)
            ])
        );
        assert_eq!(cleaned.extra_per_pixel, 8);
    }

    #[test]
    fn webp_lossless_animated_and_compressed_alpha_are_refused() {
        let still = [0x10, 0, 0, 0, 9, 0, 0, 9, 0, 0];
        let animated = [0x12, 0, 0, 0, 9, 0, 0, 9, 0, 0];
        for file in [
            riff(&[(b"VP8L", b"lossless")]),
            riff(&[(b"VP8X", &still), (b"VP8L", b"lossless")]),
            riff(&[(b"VP8X", &still), (b"ALPH", &[1, 0]), (b"VP8 ", FRAME)]),
            riff(&[(b"VP8X", &animated), (b"ANIM", &[0; 6])]),
            riff(&[(b"VP8X", &[0; 10]), (b"ANMF", &[0; 16])]),
        ] {
            assert_eq!(webp(&file), Err(Refused::WebpType));
        }
        for file in [
            riff(&[(b"ALPH", &[0])]),
            riff(&[(b"VP8X", &still)]),
            riff(&[(b"VP8X", &[0; 4])]),
            b"RIFF\xff\xff\xff\xffWEBPVP8 ".to_vec(),
            [
                riff(&[(b"VP8 ", FRAME)])[..16].to_vec(),
                vec![0xFF, 0xFF, 0xFF, 0x7F],
            ]
            .concat(),
        ] {
            assert!(webp(&file).is_err());
        }
    }
}
