# Design

## Context

Design §6 Screenshots specifies the pipeline step by step; this change implements it as
written. Builds on `report-submission` (check order, insert) and `moderation` (views,
spam rejection).

## Decisions

**D1. Schema (`migrations/0009_screenshots.sql`).** `screenshots(id INTEGER PRIMARY KEY,
public_id BLOB UNIQUE (16 random bytes, the URL id), report_id → reports CASCADE, width,
height, size, bytes BLOB)` with `bytes` the last column and `size = length(bytes)` for the
quota sums; `public_screenshots` view joined through `public_reports`. Deviation from the
first draft (the random id as primary key): audit entries name targets by integer id, so
the row id stays an integer and the random id only appears in URLs, as base64url (22
characters, canonical form only).

**D2. Pipeline.** Exactly §6 steps 1–9: magic bytes; `ImageReader::with_format(…)
.into_decoder()` for dimensions and colour type; the JPEG SOF marker walk (~20 lines) for the
progressive charge; `image::Limits` (16 384 px, `max_alloc` 96 MiB); first frame;
`thumbnail(2560, 2560)` only when larger, the full-size image dropped before `into_rgba8()`;
`webp::Encoder::from_rgba(…).encode_simple(false, 80.0)`. The image semaphore (2,
`try_acquire`) is held from decode through encode in `spawn_blocking`.

Deviation: every upload is rebuilt before any decoder sees it (`screenshots::clean`), and
the charge is computed on the rebuilt stream. Review found decoder memory and time that
neither the header nor `max_alloc` bounds: png inflates an `iCCP` profile in `read_info`
(a 500 KB file, 512 MiB); image-webp sizes lossless Huffman tables from the file (a 4 MB
file, 1.3 GB); zune-jpeg handles extended-XMP segments in quadratic time (an 8 MiB file,
minutes); and a lax marker walk let a hidden progressive frame skip its charge.

- PNG keeps only `IHDR`, `PLTE`, `tRNS`, `IDAT`, `IEND` (an APNG becomes its default image);
  an unknown critical chunk is refused.
- JPEG keeps only its tables, frame, scans, `APP0` and `APP14`, re-emitted without fill
  bytes; a marker the walk does not expect, a second frame or more than 512 segments is
  refused. The coefficient-plane charge uses the components of the one frame kept, and
  applies to progressive frames and to baseline frames whose first scan holds fewer
  components than the frame (zune-jpeg decodes non-interleaved scans through planes). A
  file ending inside its last scan gets its implied EOI.
- WebP keeps a simple `VP8 ` file, or a still `VP8X` with its `VP8 ` bitstream and an
  uncompressed `ALPH`, whose key frame must declare exactly the canvas size (image-webp
  decodes the frame at its own size before comparing). Lossless data (`VP8L`, or alpha compressed losslessly, libwebp's
  default) and animations are refused with "save it as PNG": their decoder cannot be
  bounded without an upstream change. The charge adds 2 bytes per pixel for `VP8 ` (YUV
  planes) and 8 for `VP8X` (with the alpha plane and its filter buffers).
- The plain form on `/new` reads its body under the default 15-second deadline itself;
  the route's 120 seconds are for uploads.
- A reserved email verification is given back when the request is refused or dropped, but
  handed to the insert before it starts: a write cannot be cancelled, so a request dropped
  while it runs keeps the verification used; only a failed insert releases it.

**D3. libwebp isolation.** All `webp` use in `encode_webp.rs`; `clippy.toml`
`disallowed-types` `webp::Decoder`, `webp::AnimDecoder`, `webp::BitstreamFeatures` and
`disallowed-methods` `webp::Encoder::encode`, `encode_lossless`; the source scan fails on any
`libwebp_sys` path and on `webp::` outside `encode_webp.rs`. `webp` 0.3.1 vendors libwebp
1.3.1 (`libwebp-sys` 0.9.6), older than the CVE-2023-4863 fix in 1.3.2; that bug is in the
lossless decoder, which Kohaku never calls. The owner chose to keep this version rather than
bind libwebp another way.

**D4. Multipart.** The route's own body class (25 MiB, 120 s, multipart accepted); axum
`multipart` feature (brings `multer`); every field read with `field.chunk()` and running
counters; the 4-permit semaphore.

**D5. Memory.** Peak per job measured per format and recorded (§12); the §3 budget (522 MiB
peak under `mem_limit: 640m`) is re-checked with those numbers. `tests/screenshot_memory.rs`
measures `VmHWM` above the child's baseline for the largest input each format allows, and a
400 MB `iCCP` bomb. Recorded: PNG RGBA8 24 MP 124 MiB, interlaced PNG 24 MP 108 MiB, the
`iCCP` bomb 1 MiB, baseline JPEG 24 MP 83 MiB, progressive JPEG 11 MP 96 MiB, baseline
JPEG with one scan per component 11 MP 96 MiB (YCCK 9 MP 96 MiB), lossy WebP 20 MP 87 MiB,
lossy WebP with raw alpha 8 MP 114 MiB; the two heaviest at once 202 MiB. All
within 160 MiB per job and 320 MiB for two, so the §3 budget stands.

**D6. Fuzzing.** `fuzz/` gains `image_pipeline` (rebuilding, header checks and re-encoding
on arbitrary bytes) and `multipart` (arbitrary bodies to a screenshot-taking form through the
router; never a 5xx other than 503, nothing stored). Recorded 10-minute runs on nightly with
`-rss_limit_mb=300`, after the rebuild step: `image_pipeline` 1 021 527 inputs, `multipart`
1 825 979 inputs, no findings.

## Risks / Trade-offs

- [libwebp is C] → Encoder only on raw pixels; advisories via `cargo deny`.
- [Quota overshoot under concurrency] → Bounded (4 × 3 files), documented.

## Migration Plan

Migration 9. Rollback before a release: revert.
