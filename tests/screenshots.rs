//! Screenshots: uploads, image checks and re-encoding, quotas, serving and deletion
//! (screenshots; change screenshots).

mod support;

use axum::body::Body;
use axum::http::StatusCode;
use kohaku::reports::pow::{SUBMIT_DIFFICULTY, solve};
use kohaku::routing::hosts::{HostMap, ProjectId};
use kohaku::screenshots::SCREENSHOT_CSP;
use support::*;

const PROJECT_HOST: &str = "bugs.example.net";
const BOUNDARY: &str = "kohaku-test-boundary";

/// Project `demo` (id 1) taking screenshots, and `other` (id 2) on its own domain.
async fn world(changes: &[(&str, Option<&str>)]) -> Harness {
    let harness = Harness::with(kohaku::routing::table::table(), changes);
    harness
        .exec(
            "INSERT INTO projects (id, slug, name, public_host, screenshots_enabled, created_at)
             VALUES (1, 'demo', 'Demo app', NULL, 1, 1),
                    (2, 'other', 'Other app', 'bugs.example.net', 1, 1)",
            vec![],
        )
        .await;
    harness.app.host_map.replace(
        HostMap::new(&harness.app.base_url)
            .with_project(PROJECT_HOST, ProjectId(2))
            .with_domain("other", PROJECT_HOST),
    );
    harness
}

fn fixture(name: &str) -> Vec<u8> {
    std::fs::read(format!(
        "{}/tests/fixtures/images/{name}",
        env!("CARGO_MANIFEST_DIR")
    ))
    .unwrap()
}

/// One multipart part: field name, file name (a file part when set), bytes.
type Part<'a> = (&'a str, Option<&'a str>, &'a [u8]);

fn multipart_body(parts: &[Part<'_>]) -> Vec<u8> {
    let mut body = Vec::new();
    for (name, file, bytes) in parts {
        body.extend_from_slice(format!("--{BOUNDARY}\r\n").as_bytes());
        match file {
            Some(file) => body.extend_from_slice(
                format!(
                    "Content-Disposition: form-data; name=\"{name}\"; filename=\"{file}\"\r\n\
                     Content-Type: application/octet-stream\r\n\r\n"
                )
                .as_bytes(),
            ),
            None => body.extend_from_slice(
                format!("Content-Disposition: form-data; name=\"{name}\"\r\n\r\n").as_bytes(),
            ),
        }
        body.extend_from_slice(bytes);
        body.extend_from_slice(b"\r\n");
    }
    body.extend_from_slice(format!("--{BOUNDARY}--\r\n").as_bytes());
    body
}

fn multipart_post(host: &str, path: &str, parts: &[Part<'_>]) -> axum::http::Request<Body> {
    request("POST", host, path)
        .header("origin", format!("https://{host}"))
        .header(
            "content-type",
            format!("multipart/form-data; boundary={BOUNDARY}"),
        )
        .body(Body::from(multipart_body(parts)))
        .unwrap()
}

/// A solved submit challenge of project `demo` on the main host.
async fn solved(harness: &Harness) -> String {
    solved_for(harness, "submit").await
}

async fn solved_for(harness: &Harness, purpose: &str) -> String {
    let response = harness
        .get(
            MAIN_HOST,
            &format!("/p/demo/api/v1/challenge?purpose={purpose}"),
        )
        .await;
    assert_eq!(response.status(), 200);
    let json: serde_json::Value = serde_json::from_str(&body_text(response).await).unwrap();
    solve(json["challenge"].as_str().unwrap(), SUBMIT_DIFFICULTY)
}

/// A report of `demo` with `files`, as the form sends it.
async fn submit(harness: &Harness, files: &[(&str, &[u8])]) -> axum::http::Response<Body> {
    submit_verified(harness, None, files).await
}

async fn submit_verified(
    harness: &Harness,
    token: Option<&str>,
    files: &[(&str, &[u8])],
) -> axum::http::Response<Body> {
    let pow = solved(harness).await;
    let mut parts: Vec<Part<'_>> = vec![
        ("pow", None, pow.as_bytes()),
        ("website", None, b""),
        ("title", None, b"The button is broken"),
        ("body", None, b"Click it twice."),
    ];
    if let Some(token) = token {
        parts.push(("email_token", None, token.as_bytes()));
    }
    for (file, bytes) in files {
        parts.push(("screenshot", Some(file), bytes));
    }
    harness
        .send(multipart_post(MAIN_HOST, "/p/demo/new", &parts))
        .await
}

/// A PNG of `width` × `height` RGBA8 pixels in a gradient.
fn png(width: u32, height: u32) -> Vec<u8> {
    let image = image::RgbaImage::from_fn(width, height, |x, y| {
        image::Rgba([(x % 256) as u8, (y % 256) as u8, 128, 255])
    });
    let mut bytes = Vec::new();
    image
        .write_to(
            &mut std::io::Cursor::new(&mut bytes),
            image::ImageFormat::Png,
        )
        .unwrap();
    bytes
}

/// A PNG that declares `width` × `height` RGB8 pixels and carries no image data.
fn png_bomb(width: u32, height: u32) -> Vec<u8> {
    fn chunk(png: &mut Vec<u8>, kind: &[u8], data: &[u8]) {
        png.extend_from_slice(&u32::try_from(data.len()).unwrap().to_be_bytes());
        let mut body = kind.to_vec();
        body.extend_from_slice(data);
        png.extend_from_slice(&body);
        png.extend_from_slice(&crc32(&body).to_be_bytes());
    }
    let mut ihdr = width.to_be_bytes().to_vec();
    ihdr.extend_from_slice(&height.to_be_bytes());
    ihdr.extend_from_slice(&[8, 2, 0, 0, 0]);
    let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
    chunk(&mut png, b"IHDR", &ihdr);
    chunk(&mut png, b"IDAT", &[0u8; 1000]);
    chunk(&mut png, b"IEND", &[]);
    png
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

/// Every stored screenshot: URL id, width, height, bytes.
async fn stored(harness: &Harness) -> Vec<(String, i64, i64, Vec<u8>)> {
    harness
        .app
        .db
        .read(|conn| {
            conn.prepare("SELECT public_id, width, height, bytes FROM screenshots ORDER BY id")?
                .query_map([], |row| {
                    let id: Vec<u8> = row.get(0)?;
                    Ok((
                        kohaku::screenshots::store::encode_id(&id.try_into().unwrap()),
                        row.get(1)?,
                        row.get(2)?,
                        row.get(3)?,
                    ))
                })?
                .collect::<rusqlite::Result<Vec<_>>>()
        })
        .await
        .unwrap()
}

fn is_webp(bytes: &[u8]) -> bool {
    bytes.len() > 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP"
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.windows(needle.len()).any(|w| w == needle)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn reporter_attaches_screenshots() {
    let harness = world(&[]).await;
    let page = body_text(harness.get(MAIN_HOST, "/p/demo/new").await).await;
    assert!(page.contains("enctype=\"multipart/form-data\""), "{page}");
    assert!(page.contains("type=\"file\""), "{page}");
    // Text fields come before the file input, as the upload rules require.
    assert!(page.find("name=\"body\"").unwrap() < page.find("type=\"file\"").unwrap());

    let (gps_png, gps_jpg, small, wide) = (
        fixture("gps.png"),
        fixture("gps.jpg"),
        png(640, 480),
        png(3000, 1000),
    );
    let response = submit(&harness, &[("a.png", &gps_png), ("b.jpg", &gps_jpg)]).await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(header_values(&response, "location"), ["/p/demo/received"]);
    let response = submit(&harness, &[("c.png", &small), ("d.png", &wide), ("", b"")]).await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);

    let shots = stored(&harness).await;
    assert_eq!(shots.len(), 4);
    for (_, _, _, bytes) in &shots {
        assert!(is_webp(bytes));
        // No metadata survives: neither the EXIF block nor its text.
        for marker in [&b"SecretName"[..], b"Exif", b"EXIF", b"XMP ", b"ICCP"] {
            assert!(!contains(bytes, marker), "{marker:?}");
        }
    }
    let size = |bytes: &[u8]| {
        let header = kohaku::screenshots::check(bytes).unwrap().header;
        (i64::from(header.width), i64::from(header.height))
    };
    assert_eq!((shots[0].1, shots[0].2), size(&gps_png));
    assert_eq!((shots[1].1, shots[1].2), size(&gps_jpg));
    // Never scaled up; scaled down to 2560 on the longest side.
    assert_eq!((shots[2].1, shots[2].2), (640, 480));
    assert_eq!(shots[3].1, 2560);
    assert!((853..=854).contains(&shots[3].2), "{}", shots[3].2);
    assert_eq!(size(&shots[2].3), (640, 480));

    // Pending: not public yet.
    let url = format!("/p/demo/r/1/s/{}", shots[0].0);
    assert_eq!(harness.get(MAIN_HOST, &url).await.status(), 404);
    harness
        .exec(
            "UPDATE reports SET status = 'open', source_key = NULL WHERE number = 1",
            vec![],
        )
        .await;
    let response = harness.get(MAIN_HOST, &url).await;
    assert_eq!(response.status(), 200);
    assert_eq!(header_values(&response, "content-type"), ["image/webp"]);
    assert_eq!(
        header_values(&response, "content-security-policy"),
        [SCREENSHOT_CSP]
    );
    assert_eq!(
        header_values(&response, "x-content-type-options"),
        ["nosniff"]
    );
    assert_eq!(header_values(&response, "cache-control"), ["no-cache"]);
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    assert_eq!(body.as_ref(), shots[0].3.as_slice());

    let page = body_text(harness.get(MAIN_HOST, "/p/demo/r/1").await).await;
    assert!(page.contains(&format!("src=\"{url}\"")), "{page}");
    assert!(page.contains(&format!("/p/demo/r/1/s/{}", shots[1].0)));
    let json = body_text(harness.get(MAIN_HOST, "/p/demo/api/v1/reports/1").await).await;
    let json: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert_eq!(
        json["screenshots"],
        serde_json::json!([
            format!("https://{MAIN_HOST}{url}"),
            format!("https://{MAIN_HOST}/p/demo/r/1/s/{}", shots[1].0),
        ])
    );
}

/// `before`, then the form's text with a fresh proof of work, then `after`.
async fn send_around(
    harness: &Harness,
    before: &[Part<'_>],
    after: &[Part<'_>],
) -> axum::http::Response<Body> {
    let pow = solved(harness).await;
    let mut parts = before.to_vec();
    parts.extend_from_slice(&[
        ("pow", None, pow.as_bytes()),
        ("title", None, b"Title"),
        ("body", None, b"Body"),
    ]);
    parts.extend_from_slice(after);
    harness
        .send(multipart_post(MAIN_HOST, "/p/demo/new", &parts))
        .await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn attacker_front_loads_a_file() {
    let harness = world(&[]).await;
    let big = vec![0u8; 9 * 1024 * 1024];
    let png = png(8, 8);
    let file: Part<'_> = ("screenshot", Some("a.png"), &png);

    // A file before the text: 400, whatever follows.
    let response = send_around(&harness, &[file], &[]).await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    // Four files and one of 9 MiB: 422 with the form and the text kept.
    let response = send_around(&harness, &[], &[file; 4]).await;
    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let page = body_text(response).await;
    assert!(page.contains("At most 3 screenshots"), "{page}");
    assert!(page.contains("value=\"Title\""), "{page}");
    let response = send_around(&harness, &[], &[("screenshot", Some("b.png"), &big)]).await;
    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert!(body_text(response).await.contains("larger than 8 MB"));
    // More than 12 parts: 422.
    let response = send_around(&harness, &[], &[("extra", None, &b"x"[..]); 10]).await;
    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    // Text after a file breaks the order the form guarantees.
    let response = send_around(&harness, &[], &[file, ("body", None, b"late")]).await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    // A file after a body that names no title: the text never arrived.
    let parts: Vec<Part<'_>> = vec![("body", None, b"B"), file];
    let response = harness
        .send(multipart_post(MAIN_HOST, "/p/demo/new", &parts))
        .await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    // More than 64 KiB of text.
    let long = vec![b'a'; 65 * 1024];
    let response = send_around(&harness, &[], &[("body", None, &long)]).await;
    assert_eq!(response.status(), StatusCode::PAYLOAD_TOO_LARGE);

    assert_eq!(harness.count("SELECT count(*) FROM reports").await, 0);
    assert_eq!(harness.count("SELECT count(*) FROM screenshots").await, 0);
    // The refused proofs of work were not what stopped them: a clean one goes through.
    let response = send_around(&harness, &[], &[file]).await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
}

/// A 24 MiB file part first: the server answers 400 while the client still holds the
/// rest of the body back, so it never waited for a file byte.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_front_loaded_file_is_refused_before_it_is_read() {
    let server = Server::start(world(&[]).await).await;
    let head = format!(
        "--{BOUNDARY}\r\nContent-Disposition: form-data; name=\"screenshot\"; \
         filename=\"a.png\"\r\nContent-Type: image/png\r\n\r\n"
    );
    let length = 24 * 1024 * 1024;
    let request = format!(
        "POST /p/demo/new HTTP/1.1\r\nHost: {MAIN_HOST}\r\nOrigin: https://{MAIN_HOST}\r\n\
         Content-Type: multipart/form-data; boundary={BOUNDARY}\r\n\
         Content-Length: {length}\r\n\r\n{head}"
    );
    let stream = tokio::net::TcpStream::connect(server.addr).await.unwrap();
    write_all(&stream, request.as_bytes()).await.unwrap();
    write_all(&stream, &[0u8; 1024]).await.unwrap();
    let mut buf = [0u8; 4096];
    let read = tokio::time::timeout(
        std::time::Duration::from_secs(10),
        read_some(&stream, &mut buf),
    )
    .await
    .expect("answered without the rest of the body")
    .unwrap();
    let text = String::from_utf8_lossy(&buf[..read]);
    assert!(text.starts_with("HTTP/1.1 400 "), "{text}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn attackers_decompression_bomb() {
    let harness = world(&[]).await;
    let bomb = png_bomb(16_384, 16_384);
    assert!(bomb.len() < 1100);
    // 12 MP progressive: its coefficient planes push the charge past 96 MiB.
    let progressive = fixture("progressive-12mp.jpg");
    let gif = fixture("anim.gif");
    for (name, bytes, message) in [
        ("bomb.png", &bomb, "too large"),
        ("big.jpg", &progressive, "too large"),
        ("anim.png", &gif, "must be PNG, JPEG or WebP"),
    ] {
        let response = submit(&harness, &[(name, bytes)]).await;
        assert_eq!(
            response.status(),
            StatusCode::UNPROCESSABLE_ENTITY,
            "{name}"
        );
        let page = body_text(response).await;
        assert!(page.contains(message), "{name}: {page}");
        // The text survives for another try.
        assert!(page.contains("The button is broken"), "{name}");
    }
    // The largest progressive JPEG within the charge: 11 MP.
    let response = submit(&harness, &[("ok.jpg", &fixture("progressive-11mp.jpg"))]).await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    let shots = stored(&harness).await;
    assert_eq!(shots.len(), 1);
    assert_eq!(shots[0].1, 2560);
    assert!((1785..=1786).contains(&shots[0].2), "{}", shots[0].2);
    assert_eq!(harness.count("SELECT count(*) FROM reports").await, 1);
}

/// Inputs whose decoders would hold far more than the charge, or hide what they are.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn attackers_unusual_images() {
    let harness = world(&[]).await;
    // A progressive frame behind a bogus 0x00 marker, where a lax walk sees none.
    let progressive = fixture("progressive-12mp.jpg");
    let at = progressive
        .windows(2)
        .position(|w| w == [0xFF, 0xC2])
        .unwrap();
    let hidden = [
        &progressive[..at],
        &[0xFF, 0x00, 0x00, 0x19][..],
        &[0u8; 23],
        &progressive[at..],
    ]
    .concat();
    // Thousands of metadata segments, which zune-jpeg handles in quadratic time.
    let baseline = fixture("gps.jpg");
    let segment = [0xFF, 0xE1, 0x00, 0x04, 0x00, 0x00];
    let crowded = [&baseline[..2], &segment.repeat(5000)[..], &baseline[2..]].concat();
    let rgba = image::RgbaImage::from_fn(64, 48, |x, _| image::Rgba([1, 2, 3, (x * 4) as u8]));
    let lossless = {
        let mut bytes = Vec::new();
        image::DynamicImage::ImageRgba8(rgba.clone())
            .write_to(
                &mut std::io::Cursor::new(&mut bytes),
                image::ImageFormat::WebP,
            )
            .unwrap();
        bytes
    };
    // libwebp compresses alpha losslessly by default.
    let compressed_alpha =
        kohaku::screenshots::encode_webp::lossy(rgba.as_raw(), 64, 48, 80.0).unwrap();
    for (name, bytes, message) in [
        ("hidden.jpg", &hidden, "could not be read"),
        ("crowded.jpg", &crowded, "could not be read"),
        ("lossless.webp", &lossless, "WebP images are not supported"),
        (
            "alpha.webp",
            &compressed_alpha,
            "WebP images are not supported",
        ),
    ] {
        let response = submit(&harness, &[(name, bytes)]).await;
        assert_eq!(
            response.status(),
            StatusCode::UNPROCESSABLE_ENTITY,
            "{name}"
        );
        let page = body_text(response).await;
        assert!(page.contains(message), "{name}: {page}");
    }
    assert_eq!(harness.count("SELECT count(*) FROM reports").await, 0);
    // An opaque lossy WebP is taken.
    let opaque = image::RgbaImage::from_pixel(64, 48, image::Rgba([1, 2, 3, 255]));
    let opaque = kohaku::screenshots::encode_webp::lossy(opaque.as_raw(), 64, 48, 80.0).unwrap();
    let response = submit(&harness, &[("opaque.webp", &opaque)]).await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn uploads_only_where_enabled() {
    let harness = world(&[]).await;
    harness
        .exec(
            "UPDATE projects SET screenshots_enabled = 0 WHERE id = 1",
            vec![],
        )
        .await;
    let page = body_text(harness.get(MAIN_HOST, "/p/demo/new").await).await;
    assert!(!page.contains("multipart"), "{page}");
    assert!(!page.contains("type=\"file\""), "{page}");
    let response = submit(&harness, &[]).await;
    assert_eq!(response.status(), StatusCode::UNSUPPORTED_MEDIA_TYPE);
    // The JSON API never takes them, even where the form does.
    let response = harness
        .send(
            request("POST", PROJECT_HOST, "/api/v1/reports")
                .header(
                    "content-type",
                    format!("multipart/form-data; boundary={BOUNDARY}"),
                )
                .body(Body::from(multipart_body(&[("title", None, b"x")])))
                .unwrap(),
        )
        .await;
    assert_eq!(response.status(), StatusCode::UNSUPPORTED_MEDIA_TYPE);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn project_over_quota() {
    let harness = world(&[("KOHAKU_SCREENSHOT_QUOTA_PROJECT_MIB", Some("1"))]).await;
    harness
        .exec(
            "INSERT INTO reports (project_id, number, kind, title, body, status,
                 status_changed_at, created_at, updated_at)
             VALUES (1, 99, 'bug', 'Old', 'Old', 'open', 1, 1, 1)",
            vec![],
        )
        .await;
    harness
        .exec(
            "INSERT INTO screenshots (public_id, report_id, width, height, size, bytes)
             VALUES (randomblob(16), 1, 1, 1, 1048576, zeroblob(1048576))",
            vec![],
        )
        .await;
    let page = body_text(harness.get(MAIN_HOST, "/p/demo/new").await).await;
    assert!(!page.contains("type=\"file\""), "{page}");
    assert!(page.contains("storage for them is full"), "{page}");
    let small = png(8, 8);
    let response = submit(&harness, &[("a.png", &small)]).await;
    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert!(
        body_text(response)
            .await
            .contains("storage for them is full")
    );
    // Text alone still goes through, also with the empty part an untouched input sends.
    let response = submit(&harness, &[]).await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    let response = submit(&harness, &[("", b"")]).await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(harness.count("SELECT count(*) FROM screenshots").await, 1);
    // The other project still takes screenshots.
    let page = body_text(harness.get(PROJECT_HOST, "/new").await).await;
    assert!(page.contains("type=\"file\""), "{page}");

    let admin = harness.account("a@example.org", "admin", true).await;
    let browser = harness.sign_in(&admin).await;
    let home = body_text(harness.get_as(&browser, "/admin").await).await;
    assert!(
        home.contains("The screenshot storage of Demo app is full"),
        "{home}"
    );
    assert!(!home.contains("instance's screenshot storage is full"));
    let maintainer = harness.account("m@example.org", "maintainer", false).await;
    harness
        .exec(
            "INSERT INTO project_members (user_id, project_id) VALUES (?1, 1)",
            vec![maintainer.id.into()],
        )
        .await;
    let browser = harness.sign_in(&maintainer).await;
    let home = body_text(harness.get_as(&browser, "/admin").await).await;
    assert!(!home.contains("screenshot storage"), "{home}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn instance_over_quota() {
    let harness = world(&[("KOHAKU_SCREENSHOT_QUOTA_INSTANCE_MIB", Some("1"))]).await;
    harness
        .exec(
            "INSERT INTO reports (project_id, number, kind, title, body, status,
                 status_changed_at, created_at, updated_at)
             VALUES (2, 99, 'bug', 'Old', 'Old', 'open', 1, 1, 1)",
            vec![],
        )
        .await;
    harness
        .exec(
            "INSERT INTO screenshots (public_id, report_id, width, height, size, bytes)
             VALUES (randomblob(16), 1, 1, 1, 1048576, zeroblob(1048576))",
            vec![],
        )
        .await;
    let page = body_text(harness.get(MAIN_HOST, "/p/demo/new").await).await;
    assert!(!page.contains("type=\"file\""), "{page}");
    let admin = harness.account("a@example.org", "admin", true).await;
    let browser = harness.sign_in(&admin).await;
    let home = body_text(harness.get_as(&browser, "/admin").await).await;
    assert!(
        home.contains("instance's screenshot storage is full"),
        "{home}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn busy_uploads_and_images_get_503() {
    let harness = world(&[]).await;
    let small = png(8, 8);
    let jobs: Vec<_> = (0..2)
        .map(|_| harness.app.image_jobs.try_take().unwrap())
        .collect();
    let response = submit(&harness, &[("a.png", &small)]).await;
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(header_values(&response, "retry-after"), ["5"]);
    drop(jobs);
    let uploads: Vec<_> = (0..4)
        .map(|_| harness.app.permits.try_upload().unwrap())
        .collect();
    let response = submit(&harness, &[("a.png", &small)]).await;
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    drop(uploads);
    assert_eq!(harness.count("SELECT count(*) FROM reports").await, 0);
    let response = submit(&harness, &[("a.png", &small)]).await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(harness.count("SELECT count(*) FROM screenshots").await, 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn attacker_guesses_screenshot_urls() {
    let harness = world(&[]).await;
    let small = png(8, 8);
    // Report 1 of demo stays pending; report 2 is public.
    for _ in 0..2 {
        let response = submit(&harness, &[("a.png", &small)]).await;
        assert_eq!(response.status(), StatusCode::SEE_OTHER);
    }
    harness
        .exec(
            "UPDATE reports SET status = 'open', source_key = NULL WHERE number = 2",
            vec![],
        )
        .await;
    // Report 1 of `other`, public, with a screenshot.
    harness
        .exec(
            "INSERT INTO reports (project_id, number, kind, title, body, status,
                 status_changed_at, created_at, updated_at)
             VALUES (2, 1, 'bug', 'Other', 'Other', 'open', 1, 1, 1)",
            vec![],
        )
        .await;
    harness
        .exec(
            "INSERT INTO screenshots (public_id, report_id, width, height, size, bytes)
             SELECT randomblob(16), id, 1, 1, 4, x'52494646' FROM reports WHERE project_id = 2",
            vec![],
        )
        .await;
    let shots = stored(&harness).await;
    let (pending, public, other) = (&shots[0].0, &shots[1].0, &shots[2].0);
    assert_eq!(
        harness
            .get(MAIN_HOST, &format!("/p/demo/r/2/s/{public}"))
            .await
            .status(),
        200
    );
    assert_eq!(
        harness
            .get(PROJECT_HOST, &format!("/r/1/s/{other}"))
            .await
            .status(),
        200
    );
    let missing = body_text(
        harness
            .get(MAIN_HOST, "/p/demo/r/9/s/AAAAAAAAAAAAAAAAAAAAAA")
            .await,
    )
    .await;
    for (host, path) in [
        (MAIN_HOST, format!("/p/demo/r/1/s/{pending}")),
        (MAIN_HOST, format!("/p/demo/r/1/s/{public}")),
        (MAIN_HOST, format!("/p/demo/r/2/s/{pending}")),
        (MAIN_HOST, format!("/p/demo/r/2/s/{other}")),
        (MAIN_HOST, format!("/p/other/r/2/s/{public}")),
        (PROJECT_HOST, format!("/r/2/s/{public}")),
        (PROJECT_HOST, format!("/r/1/s/{public}")),
        (MAIN_HOST, format!("/p/demo/r/2/s/{public}x")),
        (MAIN_HOST, format!("/p/demo/r/2/s/{}", &public[..21])),
        (MAIN_HOST, "/p/demo/r/2/s/AAAAAAAAAAAAAAAAAAAAAB".to_owned()),
        (MAIN_HOST, "/p/nope/r/2/s/AAAAAAAAAAAAAAAAAAAAAA".to_owned()),
    ] {
        let response = harness.get(host, &path).await;
        assert_eq!(response.status(), 404, "{host}{path}");
        assert_eq!(
            header_values(&response, "content-security-policy"),
            [SCREENSHOT_CSP]
        );
        assert_eq!(body_text(response).await, missing, "{host}{path}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn maintainers_view_and_delete_screenshots() {
    let harness = world(&[]).await;
    let small = png(8, 8);
    for _ in 0..2 {
        let response = submit(&harness, &[("a.png", &small), ("b.png", &small)]).await;
        assert_eq!(response.status(), StatusCode::SEE_OTHER);
    }
    let shots = stored(&harness).await;
    let maintainer = harness.account("m@example.org", "maintainer", false).await;
    harness
        .exec(
            "INSERT INTO project_members (user_id, project_id) VALUES (?1, 1)",
            vec![maintainer.id.into()],
        )
        .await;
    let browser = harness.sign_in(&maintainer).await;
    let page = body_text(harness.get_as(&browser, "/admin/p/demo/r/1").await).await;
    let path = format!("/admin/p/demo/r/1/s/{}", shots[0].0);
    assert!(page.contains(&format!("src=\"{path}\"")), "{page}");
    // A pending report's screenshot, for its maintainers only.
    let response = harness.get_as(&browser, &path).await;
    assert_eq!(response.status(), 200);
    assert_eq!(header_values(&response, "content-type"), ["image/webp"]);
    assert_eq!(
        header_values(&response, "content-security-policy"),
        [SCREENSHOT_CSP]
    );
    assert_eq!(header_values(&response, "cache-control"), ["no-store"]);
    let wrong = format!("/admin/p/demo/r/2/s/{}", shots[0].0);
    assert_eq!(harness.get_as(&browser, &wrong).await.status(), 404);

    let response = harness
        .post_as(&browser, &format!("{path}/delete"), &[])
        .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(header_values(&response, "location"), ["/admin/p/demo/r/1"]);
    assert_eq!(harness.get_as(&browser, &path).await.status(), 404);
    let response = harness
        .post_as(&browser, &format!("{path}/delete"), &[])
        .await;
    assert_eq!(response.status(), 404);
    assert_eq!(
        harness
            .count(
                "SELECT count(*) FROM audit_log WHERE action = 'screenshot.delete'
                 AND target_type = 'screenshot'"
            )
            .await,
        1
    );
    assert_eq!(harness.count("SELECT count(*) FROM screenshots").await, 3);

    // Rejecting as spam deletes the rest with it.
    let response = harness
        .post_as(&browser, "/admin/p/demo/r/1/reject", &[])
        .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(harness.count("SELECT count(*) FROM screenshots").await, 2);
    assert_eq!(
        harness
            .count(
                "SELECT count(*) FROM screenshots s JOIN reports r ON r.id = s.report_id
                 WHERE r.number = 2"
            )
            .await,
        2
    );
}

/// A trickled upload is cut at its 120-second deadline with 408, and its upload permit
/// is free again (design §12 Timeouts). Paused time jumps over the waits.
#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn a_trickled_upload_is_cut_at_the_deadline() {
    let server = Server::start(world(&[]).await).await;
    let stream = tokio::net::TcpStream::connect(server.addr).await.unwrap();
    let head = format!(
        "POST /p/demo/new HTTP/1.1\r\nHost: {MAIN_HOST}\r\nOrigin: https://{MAIN_HOST}\r\n\
         Content-Type: multipart/form-data; boundary={BOUNDARY}\r\n\
         Content-Length: 100000\r\n\r\n--{BOUNDARY}\r\n\
         Content-Disposition: form-data; name=\"pow\"\r\n\r\n"
    );
    write_all(&stream, head.as_bytes()).await.unwrap();
    let started = tokio::time::Instant::now();
    let mut response = [0u8; 12];
    let mut ticks = 0;
    let read = loop {
        tokio::select! {
            read = read_some(&stream, &mut response) => break read.unwrap(),
            () = tokio::time::sleep(std::time::Duration::from_secs(1)) => {
                let _ = write_all(&stream, b"x").await;
                ticks += 1;
                if ticks == 10 {
                    // The handler holds one of the 4 upload permits while it reads.
                    let held: Vec<_> = (0..4)
                        .filter_map(|_| server.harness.app.permits.try_upload())
                        .collect();
                    assert_eq!(held.len(), 3);
                }
            }
        }
    };
    let elapsed = started.elapsed();
    assert_eq!(&response[..read], b"HTTP/1.1 408");
    assert!((120..122).contains(&elapsed.as_secs()), "{elapsed:?}");
    let permits: Vec<_> = (0..4)
        .map(|_| server.harness.app.permits.try_upload())
        .collect();
    assert!(permits.iter().all(Option::is_some));
}

/// A verified address survives a refused image and an abandoned upload: each gives its
/// reservation back, and the form after verifying offers screenshots.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_verification_survives_refused_and_abandoned_uploads() {
    let harness = world(&[]).await;
    harness
        .exec("UPDATE projects SET require_email = 1 WHERE id = 1", vec![])
        .await;
    let pow = solved_for(&harness, "email_code").await;
    let response = harness
        .send(
            request("POST", MAIN_HOST, "/p/demo/api/v1/otp/send")
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({ "email": "r@example.org", "pow": pow }).to_string(),
                ))
                .unwrap(),
        )
        .await;
    let sent: serde_json::Value = serde_json::from_str(&body_text(response).await).unwrap();
    let id = sent["verification_id"].as_str().unwrap().to_owned();
    let mail: String = harness
        .app
        .db
        .read(|c| {
            c.query_row(
                "SELECT body FROM outbox WHERE kind = 'reporter_code'",
                [],
                |r| r.get(0),
            )
        })
        .await
        .unwrap();
    let at = mail.find(": ").unwrap() + 2;
    let page = body_text(
        harness
            .send(form_request(
                "/p/demo/verify/check",
                &Browser::new(),
                &[
                    ("verification_id", &id),
                    ("email", "r@example.org"),
                    ("code", &mail[at..at + 6]),
                ],
            ))
            .await,
    )
    .await;
    assert!(page.contains("enctype=\"multipart/form-data\""), "{page}");
    assert!(page.contains("type=\"file\""), "{page}");
    let at = page.find("name=\"email_token\" value=\"").unwrap() + 26;
    let token = page[at..at + page[at..].find('"').unwrap()].to_owned();

    let gif = fixture("anim.gif");
    let response = submit_verified(&harness, Some(&token), &[("a.png", &gif)]).await;
    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);

    // An upload that stops after its text and first file bytes holds the verification.
    let server = Server::start(harness).await;
    let pow = solved(&server.harness).await;
    let text = multipart_body(&[
        ("pow", None, pow.as_bytes()),
        ("title", None, b"Hanging"),
        ("email_token", None, token.as_bytes()),
    ]);
    let head = format!(
        "POST /p/demo/new HTTP/1.1\r\nHost: {MAIN_HOST}\r\nOrigin: https://{MAIN_HOST}\r\n\
         Content-Type: multipart/form-data; boundary={BOUNDARY}\r\n\
         Content-Length: 1000000\r\n\r\n"
    );
    // The text parts without the closing boundary, then a file part's first bytes.
    let text = &text[..text.len() - BOUNDARY.len() - 6];
    let file = format!(
        "--{BOUNDARY}\r\nContent-Disposition: form-data; name=\"screenshot\"; \
         filename=\"a.png\"\r\n\r\nPNG"
    );
    let stream = tokio::net::TcpStream::connect(server.addr).await.unwrap();
    write_all(&stream, head.as_bytes()).await.unwrap();
    write_all(&stream, text).await.unwrap();
    write_all(&stream, file.as_bytes()).await.unwrap();
    let used = |peer: &'static str| {
        let harness = &server.harness;
        let token = token.clone();
        async move {
            let pow = solved(harness).await;
            let response = harness
                .send(from_peer(
                    request("POST", MAIN_HOST, "/p/demo/api/v1/reports")
                        .header("content-type", "application/json")
                        .body(Body::from(
                            serde_json::json!({
                                "title": "Probe", "pow": pow, "email_token": token
                            })
                            .to_string(),
                        ))
                        .unwrap(),
                    peer,
                ))
                .await;
            (response.status(), body_text(response).await)
        }
    };
    let mut held = false;
    for _ in 0..50 {
        let (status, body) = used("198.51.100.1:1000").await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
        if body.contains("used already") {
            held = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    assert!(held, "the hanging upload never reserved the verification");
    drop(stream);
    let mut stored = false;
    for _ in 0..50 {
        let (status, body) = used("198.51.100.2:1000").await;
        if status == StatusCode::ACCEPTED {
            stored = true;
            break;
        }
        assert!(body.contains("used already"), "{body}");
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    assert!(stored, "the abandoned upload kept the verification");
}
