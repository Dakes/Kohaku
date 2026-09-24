//! Peak memory of the screenshot pipeline, per format, in a child process of its own
//! (design §3 memory budget, §12; change screenshots D5).

mod support;

use std::path::{Path, PathBuf};
use std::process::Command;

use kohaku::screenshots::{MAX_CHARGE, MAX_FILE_BYTES, check, encode_webp, reencode};
use support::*;

/// Peak resident memory allowed for one job, and for the two that may run at once.
const ONE_JOB_MIB: u64 = 160;
const TWO_JOBS_MIB: u64 = 320;

/// 24 megapixels, the largest accepted.
const WIDTH: u32 = 6000;
const HEIGHT: u32 = 4000;

/// The largest `4096 × h` image the charge allows at `bytes_per_pixel`, capped at 24 MP.
fn largest(bytes_per_pixel: u64) -> (u32, u32) {
    let pixels = (MAX_CHARGE / bytes_per_pixel).min(24_000_000);
    (4096, u32::try_from(pixels / 4096).unwrap())
}

/// Noisy enough to exercise the codecs, flat enough to stay within 8 MiB.
fn pixels(width: u32, height: u32, alpha: bool) -> image::RgbaImage {
    image::RgbaImage::from_fn(width, height, |x, y| {
        let a = if alpha { (x / 16 % 256) as u8 } else { 255 };
        image::Rgba([(x / 8) as u8, (y / 8) as u8, ((x ^ y) / 32) as u8, a])
    })
}

fn encode(image: image::DynamicImage, format: image::ImageFormat) -> Vec<u8> {
    let mut bytes = Vec::new();
    image
        .write_to(&mut std::io::Cursor::new(&mut bytes), format)
        .unwrap();
    bytes
}

/// A RIFF chunk: fourcc, little-endian size, data, padding to even length.
fn chunk(fourcc: &[u8], data: &[u8]) -> Vec<u8> {
    let mut out = fourcc.to_vec();
    out.extend_from_slice(&u32::try_from(data.len()).unwrap().to_le_bytes());
    out.extend_from_slice(data);
    if data.len() % 2 == 1 {
        out.push(0);
    }
    out
}

fn fixture(name: &str) -> PathBuf {
    PathBuf::from(format!(
        "{}/tests/fixtures/images/{name}",
        env!("CARGO_MANIFEST_DIR")
    ))
}

/// A lossy WebP with an uncompressed alpha plane: `VP8X`, raw `ALPH`, `VP8 `.
fn raw_alpha_webp(width: u32, height: u32) -> Vec<u8> {
    let rgba = pixels(width, height, false);
    let lossy = encode_webp::lossy(rgba.as_raw(), width, height, 80.0).unwrap();
    let vp8 = &lossy[20..];
    assert_eq!(&lossy[12..16], b"VP8 ");
    let mut header = vec![0x10, 0, 0, 0];
    header.extend_from_slice(&(width - 1).to_le_bytes()[..3]);
    header.extend_from_slice(&(height - 1).to_le_bytes()[..3]);
    let mut alpha = vec![0u8];
    alpha.extend((0..width * height).map(|i| (i % 251) as u8));
    let mut body = b"WEBP".to_vec();
    body.extend(chunk(b"VP8X", &header));
    body.extend(chunk(b"ALPH", &alpha));
    body.extend(chunk(b"VP8 ", vp8));
    let mut riff = b"RIFF".to_vec();
    riff.extend_from_slice(&u32::try_from(body.len()).unwrap().to_le_bytes());
    riff.extend(body);
    riff
}

/// A baseline JPEG of flat blocks with one scan per component, which zune-jpeg decodes
/// through full coefficient planes; `adobe` adds an APP14 colour transform (2: YCCK).
fn multiscan_jpeg(width: u16, height: u16, components: u8, adobe: Option<u8>) -> Vec<u8> {
    let segment = |marker: u8, data: &[u8]| {
        let mut out = vec![0xFF, marker];
        out.extend_from_slice(&u16::try_from(data.len() + 2).unwrap().to_be_bytes());
        out.extend_from_slice(data);
        out
    };
    let mut out = vec![0xFF, 0xD8];
    if let Some(transform) = adobe {
        out.extend(segment(
            0xEE,
            &[b"Adobe".as_slice(), &[0, 100, 0, 0, 0, 0, transform]].concat(),
        ));
    }
    out.extend(segment(0xDB, &[[0u8].as_slice(), &[1; 64]].concat()));
    // One-symbol DC and AC tables: every block is zero.
    let table = |class: u8| [&[class, 1][..], &[0; 15], &[0]].concat();
    out.extend(segment(0xC4, &table(0x00)));
    out.extend(segment(0xC4, &table(0x10)));
    let mut frame = vec![8];
    frame.extend_from_slice(&height.to_be_bytes());
    frame.extend_from_slice(&width.to_be_bytes());
    frame.push(components);
    for c in 1..=components {
        frame.extend_from_slice(&[c, 0x11, 0]);
    }
    out.extend(segment(0xC0, &frame));
    let blocks = usize::from(width).div_ceil(8) * usize::from(height).div_ceil(8);
    for c in 1..=components {
        out.extend(segment(0xDA, &[1, c, 0, 0, 63, 0]));
        out.extend(vec![0u8; (blocks * 2).div_ceil(8)]);
    }
    out.extend_from_slice(&[0xFF, 0xD9]);
    out
}

/// Bits of a DEFLATE stream, least significant first.
#[derive(Default)]
struct Bits {
    out: Vec<u8>,
    used: u32,
}

impl Bits {
    fn put(&mut self, value: u32, count: u32) {
        for bit in 0..count {
            if self.used.is_multiple_of(8) {
                self.out.push(0);
            }
            *self.out.last_mut().unwrap() |= (((value >> bit) & 1) as u8) << (self.used % 8);
            self.used += 1;
        }
    }

    /// A Huffman code, most significant bit first.
    fn code(&mut self, code: u32, length: u32) {
        for bit in (0..length).rev() {
            self.put((code >> bit) & 1, 1);
        }
    }
}

/// A zlib stream of `1 + 258 × copies` zero bytes in one fixed-Huffman block.
fn zlib_zeros(copies: u32) -> (Vec<u8>, u64) {
    let mut bits = Bits::default();
    bits.put(1, 1);
    bits.put(1, 2);
    // Literal 0 (0x30), then length 258 (code 285: 0b1100_0101) at distance 1 (code 0).
    bits.code(0x30, 8);
    for _ in 0..copies {
        bits.code(0b1100_0101, 8);
        bits.code(0, 5);
    }
    bits.code(0, 7);
    let length = 1 + 258 * u64::from(copies);
    let adler = ((length % 65521) << 16) | 1;
    let mut stream = vec![0x78, 0x01];
    stream.extend(bits.out);
    stream.extend_from_slice(&u32::try_from(adler).unwrap().to_be_bytes());
    (stream, length)
}

fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &byte in data {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            crc = if crc & 1 == 1 {
                (crc >> 1) ^ 0xEDB8_8320
            } else {
                crc >> 1
            };
        }
    }
    !crc
}

/// A 16 × 16 PNG whose `iCCP` profile inflates to about 400 MB.
fn iccp_bomb() -> Vec<u8> {
    let png = encode(pixels(16, 16, false).into(), image::ImageFormat::Png);
    let (stream, length) = zlib_zeros(1_600_000);
    assert!(length > 400_000_000);
    let mut data = b"bomb\0\0".to_vec();
    data.extend(stream);
    let mut body = b"iCCP".to_vec();
    body.extend_from_slice(&data);
    let mut iccp = u32::try_from(data.len()).unwrap().to_be_bytes().to_vec();
    iccp.extend_from_slice(&body);
    iccp.extend_from_slice(&crc32(&body).to_be_bytes());
    // After the signature and IHDR (8 + 25 bytes).
    [&png[..33], &iccp, &png[33..]].concat()
}

/// The worst accepted input of each format and kind, written under `dir`.
fn inputs(dir: &Path) -> Vec<(&'static str, PathBuf)> {
    let write = |name: &str, bytes: Vec<u8>| {
        assert!(
            bytes.len() <= MAX_FILE_BYTES,
            "{name}: {} bytes",
            bytes.len()
        );
        let path = dir.join(name);
        std::fs::write(&path, bytes).unwrap();
        path
    };
    let lossy = |(width, height): (u32, u32)| {
        let rgba = pixels(width, height, false);
        encode_webp::lossy(rgba.as_raw(), width, height, 80.0).unwrap()
    };
    let inputs = vec![
        (
            "png-rgba8-24mp",
            write(
                "a.png",
                encode(pixels(WIDTH, HEIGHT, true).into(), image::ImageFormat::Png),
            ),
        ),
        ("png-interlaced-24mp", fixture("interlaced-24mp.png")),
        ("png-iccp-bomb", write("b.png", iccp_bomb())),
        (
            "jpeg-baseline-24mp",
            write(
                "c.jpg",
                encode(
                    image::DynamicImage::ImageRgba8(pixels(WIDTH, HEIGHT, false))
                        .to_rgb8()
                        .into(),
                    image::ImageFormat::Jpeg,
                ),
            ),
        ),
        ("jpeg-progressive-11mp", fixture("progressive-11mp.jpg")),
        (
            "jpeg-multiscan-11mp",
            write("f.jpg", multiscan_jpeg(4000, 2790, 3, None)),
        ),
        (
            "jpeg-multiscan-ycck-9mp",
            write("g.jpg", multiscan_jpeg(3500, 2600, 4, Some(2))),
        ),
        ("webp-lossy", write("d.webp", lossy(largest(5)))),
        (
            "webp-raw-alpha",
            write("e.webp", raw_alpha_webp(4096, 2000)),
        ),
    ];
    for (name, path) in &inputs {
        let bytes = std::fs::read(path).unwrap();
        let header = check(&bytes)
            .unwrap_or_else(|r| panic!("{name}: {r:?}"))
            .header;
        println!(
            "{name}: {}×{}, {} bytes",
            header.width,
            header.height,
            bytes.len()
        );
    }
    inputs
}

/// Runs the child with `paths` (one job per path, all at once) and returns its peak
/// resident memory above its baseline (the inputs read, nothing decoded) in KiB.
fn peak_kib(paths: &[&Path]) -> u64 {
    let argument = paths
        .iter()
        .map(|p| p.to_str().unwrap())
        .collect::<Vec<_>>()
        .join("\n");
    let output = Command::new(std::env::current_exe().unwrap())
        .args([
            "pipeline_child",
            "--exact",
            "--ignored",
            "--nocapture",
            "--test-threads=1",
        ])
        .env(CHILD_ENV, argument)
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(output.status.success(), "{stdout}");
    let value = |key: &str| -> u64 {
        let at = stdout.find(key).expect("the child reports its peak") + key.len();
        stdout[at..]
            .split(|c: char| !c.is_ascii_digit())
            .next()
            .unwrap()
            .parse()
            .unwrap()
    };
    value("peak-kib=") - value("baseline-kib=")
}

#[test]
fn peak_memory_per_job_is_within_the_budget() {
    let dir = TempDir::new();
    let inputs = inputs(dir.path());
    for (name, path) in &inputs {
        let kib = peak_kib(&[path]);
        println!("{name}: peak {} MiB", kib / 1024);
        assert!(kib <= ONE_JOB_MIB * 1024, "{name}: {kib} KiB");
    }
    // The two permits: the two heaviest jobs at once.
    let kib = peak_kib(&[&inputs[0].1, &inputs[1].1]);
    println!("two jobs: peak {} MiB", kib / 1024);
    assert!(kib <= TWO_JOBS_MIB * 1024, "two jobs: {kib} KiB");
}

/// Helper process: re-encodes each file of the argument on its own thread and prints
/// the peak resident memory.
#[test]
#[ignore = "runs only as the child of peak_memory_per_job_is_within_the_budget"]
fn pipeline_child() {
    let Some(argument) = child_argument() else {
        return;
    };
    let files: Vec<Vec<u8>> = argument
        .lines()
        .map(|path| std::fs::read(path).unwrap())
        .collect();
    println!("baseline-kib={}", vm_hwm_kib());
    std::thread::scope(|scope| {
        for bytes in &files {
            scope.spawn(move || {
                let encoded = reencode(&check(bytes).unwrap()).unwrap();
                assert!(encoded.width.max(encoded.height) <= 2560);
            });
        }
    });
    println!("peak-kib={}", vm_hwm_kib());
}

fn vm_hwm_kib() -> u64 {
    let status = std::fs::read_to_string("/proc/self/status").unwrap();
    let line = status.lines().find(|l| l.starts_with("VmHWM:")).unwrap();
    line.split_whitespace().nth(1).unwrap().parse().unwrap()
}
