//! Report submission: routes, check order, proof of work, field rules and pending caps
//! (report-submission; request-limits: Submit rate-limit class; change
//! report-submission).

mod support;

use axum::body::Body;
use axum::http::StatusCode;
use kohaku::reports::pow::{SUBMIT_DIFFICULTY, solve};
use kohaku::routing::hosts::{HostMap, ProjectId};
use support::*;

const PROJECT_HOST: &str = "bugs.example.net";

/// A harness with project `demo` (id 1) and, optionally, `other` (id 2) on its own
/// domain.
async fn new_harness() -> Harness {
    let harness = Harness::new();
    harness
        .exec(
            "INSERT INTO projects (id, slug, name, created_at) VALUES
                 (1, 'demo', 'Demo app', 1),
                 (2, 'other', 'Other app', 1)",
            vec![],
        )
        .await;
    harness
}

async fn with_domain(harness: &Harness) {
    harness
        .exec(
            "UPDATE projects SET public_host = 'bugs.example.net' WHERE id = 2",
            vec![],
        )
        .await;
    harness.app.host_map.replace(
        HostMap::new(&harness.app.base_url)
            .with_project(PROJECT_HOST, ProjectId(2))
            .with_domain("other", PROJECT_HOST),
    );
}

/// A solved challenge from the JSON endpoint of `base` on `host`.
async fn solved(harness: &Harness, host: &str, base: &str) -> String {
    let response = harness
        .get(host, &format!("{base}/api/v1/challenge?purpose=submit"))
        .await;
    assert_eq!(response.status(), 200);
    let json: serde_json::Value = serde_json::from_str(&body_text(response).await).unwrap();
    solve(json["challenge"].as_str().unwrap(), SUBMIT_DIFFICULTY)
}

/// The challenge embedded in a form page.
fn form_challenge(page: &str) -> String {
    let at = page.find("data-challenge=\"").expect("a challenge") + 16;
    page[at..at + page[at..].find('"').unwrap()].to_owned()
}

/// A form post to `path` on `host` from `peer`.
fn form_post(
    host: &str,
    path: &str,
    peer: &str,
    fields: &[(&str, &str)],
) -> axum::http::Request<Body> {
    from_peer(
        request("POST", host, path)
            .header("origin", format!("https://{host}"))
            .header("content-type", "application/x-www-form-urlencoded")
            .body(Body::from(form_encode(fields)))
            .unwrap(),
        peer,
    )
}

/// A JSON post from a native client (neither Origin nor Sec-Fetch-Site).
fn json_post(
    host: &str,
    path: &str,
    peer: &str,
    body: &serde_json::Value,
) -> axum::http::Request<Body> {
    from_peer(
        request("POST", host, path)
            .header("content-type", "application/json")
            .body(Body::from(body.to_string()))
            .unwrap(),
        peer,
    )
}

async fn json_of(response: axum::http::Response<Body>) -> (StatusCode, serde_json::Value) {
    let status = response.status();
    let text = body_text(response).await;
    (
        status,
        serde_json::from_str(&text).unwrap_or(serde_json::Value::Null),
    )
}

/// Submits a valid bug report to `demo` over JSON from `peer`.
async fn submit(harness: &Harness, peer: &str, title: &str) -> (StatusCode, serde_json::Value) {
    let pow = solved(harness, MAIN_HOST, "/p/demo").await;
    let body = serde_json::json!({ "title": title, "body": "Steps", "pow": pow });
    json_of(
        harness
            .send(json_post(MAIN_HOST, "/p/demo/api/v1/reports", peer, &body))
            .await,
    )
    .await
}

async fn reports(harness: &Harness) -> Vec<(i64, i64, String, String, String)> {
    harness
        .app
        .db
        .read(|c| {
            c.prepare("SELECT project_id, number, kind, title, status FROM reports ORDER BY id")?
                .query_map([], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
                })?
                .collect::<rusqlite::Result<Vec<_>>>()
        })
        .await
        .unwrap()
}

async fn next_number(harness: &Harness, project: i64) -> i64 {
    harness
        .app
        .db
        .read(move |c| {
            c.query_row(
                "SELECT next_number FROM projects WHERE id = ?1",
                [project],
                |r| r.get(0),
            )
        })
        .await
        .unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_form_submits_on_both_hosts() {
    let harness = new_harness().await;
    harness
        .exec(
            "UPDATE projects SET privacy_notice = 'We keep <b>nothing</b>.',
                 security_contact = 'security@example.net', features_enabled = 1
             WHERE id = 1",
            vec![],
        )
        .await;
    let page = body_text(harness.get(MAIN_HOST, "/p/demo/new").await).await;
    assert!(
        page.contains("We keep &#60;b&#62;nothing&#60;/b&#62;."),
        "escaped notice"
    );
    assert!(page.contains("security@example.net"));
    assert!(page.contains(r#"name="kind" value="feature""#));
    assert!(page.contains("<noscript>"));
    assert!(page.contains(r#"class="hp""#) && page.contains(r#"name="website""#));
    assert!(!page.contains("<script>"), "no inline script");
    let pow = solve(&form_challenge(&page), SUBMIT_DIFFICULTY);
    let response = harness
        .send(form_post(
            MAIN_HOST,
            "/p/demo/new",
            DEFAULT_PEER,
            &[
                ("title", " A crash "),
                ("body", "It *crashes*"),
                ("kind", "feature"),
                ("pow", &pow),
            ],
        ))
        .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(header_values(&response, "location"), ["/p/demo/received"]);
    let received = body_text(harness.get(MAIN_HOST, "/p/demo/received").await).await;
    assert!(received.contains("Demo app") && received.contains("public once"));

    // The kind choice is required where it is offered.
    let page = body_text(harness.get(MAIN_HOST, "/p/demo/new").await).await;
    let pow = solve(&form_challenge(&page), SUBMIT_DIFFICULTY);
    let response = harness
        .send(form_post(
            MAIN_HOST,
            "/p/demo/new",
            DEFAULT_PEER,
            &[
                ("title", "No kind"),
                ("body", "\nKept <body>"),
                ("website", ""),
                ("pow", &pow),
            ],
        ))
        .await;
    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let page = body_text(response).await;
    assert!(page.contains("Choose whether") && page.contains(r#"value="No kind""#));
    // The refused field points at the message (web-ui: Accessibility).
    assert!(page.contains(r#"<fieldset aria-invalid="true" aria-describedby="form-error">"#));
    assert!(page.contains(r#"role="alert" id="form-error""#));
    // The body comes back whole (its leading newline too), with a fresh challenge.
    assert!(
        page.contains("rows=\"12\">\n\nKept &#60;body&#62;</textarea>"),
        "{page}"
    );
    assert_ne!(form_challenge(&page), pow.split('.').next().unwrap());

    // A project on its own domain: the form lives there; the main host redirects.
    with_domain(&harness).await;
    let redirect = harness.get(MAIN_HOST, "/p/other/new").await;
    assert_eq!(redirect.status(), StatusCode::PERMANENT_REDIRECT);
    assert_eq!(
        header_values(&redirect, "location"),
        ["https://bugs.example.net/new"]
    );
    let page = body_text(harness.get(PROJECT_HOST, "/new").await).await;
    assert!(page.contains(r#"action="/new""#) && !page.contains(r#"name="kind""#));
    let pow = solve(&form_challenge(&page), SUBMIT_DIFFICULTY);
    let response = harness
        .send(form_post(
            PROJECT_HOST,
            "/new",
            DEFAULT_PEER,
            &[("title", "On the domain"), ("pow", &pow)],
        ))
        .await;
    assert_eq!(header_values(&response, "location"), ["/received"]);
    // Form POSTs to the main host are still served there.
    let page = body_text(harness.get(PROJECT_HOST, "/new").await).await;
    let pow = solve(&form_challenge(&page), SUBMIT_DIFFICULTY);
    let response = harness
        .send(form_post(
            MAIN_HOST,
            "/p/other/new",
            DEFAULT_PEER,
            &[("title", "Via main"), ("pow", &pow)],
        ))
        .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(
        reports(&harness).await,
        [
            (1, 1, "feature".into(), "A crash".into(), "pending".into()),
            (2, 1, "bug".into(), "On the domain".into(), "pending".into()),
            (2, 2, "bug".into(), "Via main".into(), "pending".into()),
        ]
    );
    // Unknown projects are 404 everywhere; project hosts serve no slug paths.
    for path in [
        "/p/nope/new",
        "/p/nope/received",
        "/p/nope/api/v1/challenge?purpose=submit",
        "/p/NOPE/new",
    ] {
        assert_eq!(harness.get(MAIN_HOST, path).await.status(), 404, "{path}");
    }
    assert_eq!(
        harness.get(PROJECT_HOST, "/p/other/new").await.status(),
        404
    );
    assert_eq!(harness.count("SELECT count(*) FROM audit_log").await, 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn numbers_survive_deletion() {
    let harness = new_harness().await;
    for n in 1..=3 {
        let (status, _) = submit(&harness, &format!("198.51.100.{n}:1"), "Report").await;
        assert_eq!(status, StatusCode::ACCEPTED);
    }
    harness
        .exec("DELETE FROM reports WHERE number = 3", vec![])
        .await;
    submit(&harness, "198.51.100.9:1", "Report").await;
    let numbers: Vec<i64> = reports(&harness).await.into_iter().map(|r| r.1).collect();
    assert_eq!(numbers, [1, 2, 4]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn honeypot_hit_looks_like_success() {
    let harness = new_harness().await;
    let page = body_text(harness.get(MAIN_HOST, "/p/demo/new").await).await;
    let pow = solve(&form_challenge(&page), SUBMIT_DIFFICULTY);
    let response = harness
        .send(form_post(
            MAIN_HOST,
            "/p/demo/new",
            DEFAULT_PEER,
            &[
                ("title", "Buy now"),
                ("website", "https://spam.example"),
                ("pow", &pow),
            ],
        ))
        .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(header_values(&response, "location"), ["/p/demo/received"]);
    assert!(reports(&harness).await.is_empty());
    assert_eq!(next_number(&harness, 1).await, 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn attacker_replays_forges_or_reuses_challenges() {
    let harness = new_harness().await;
    let submit_with = |pow: String, project: &'static str| {
        let body = serde_json::json!({ "title": "T", "pow": pow });
        harness.send(json_post(
            MAIN_HOST,
            &format!("/p/{project}/api/v1/reports"),
            DEFAULT_PEER,
            &body,
        ))
    };
    let first = solved(&harness, MAIN_HOST, "/p/demo").await;
    let (status, _) = json_of(submit_with(first.clone(), "demo").await).await;
    assert_eq!(status, StatusCode::ACCEPTED);
    let (status, json) = json_of(submit_with(first, "demo").await).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(json["error"], "pow_invalid");
    assert!(json["challenge"].is_string(), "a fresh challenge");
    let for_other = solved(&harness, MAIN_HOST, "/p/other").await;
    let (status, _) = json_of(submit_with(for_other, "demo").await).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    // A flipped MAC bit, and an 11-minute-old solution.
    let good = solved(&harness, MAIN_HOST, "/p/demo").await;
    let (challenge, counter) = good.split_once('.').unwrap();
    let mut flipped = challenge.to_owned().into_bytes();
    let last = flipped.len() - 2;
    flipped[last] = if flipped[last] == b'A' { b'B' } else { b'A' };
    let flipped = format!("{}.{counter}", String::from_utf8(flipped).unwrap());
    let (status, _) = json_of(submit_with(flipped, "demo").await).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    harness.advance(11 * 60);
    let (status, _) = json_of(submit_with(good, "demo").await).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    // A lowered difficulty byte: the MAC no longer matches.
    let fresh = solved(&harness, MAIN_HOST, "/p/demo").await;
    let challenge = fresh.split('.').next().unwrap();
    use base64::Engine as _;
    let engine = base64::engine::general_purpose::URL_SAFE_NO_PAD;
    let mut bytes = engine.decode(challenge).unwrap();
    bytes[33] = 1;
    let lowered = solve(&engine.encode(&bytes), 1);
    let (status, _) = json_of(submit_with(lowered, "demo").await).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    // A challenge from before a restart: another boot's key.
    let restarted = new_harness().await;
    let old = solved(&restarted, MAIN_HOST, "/p/demo").await;
    let (status, _) = json_of(submit_with(old, "demo").await).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(reports(&harness).await.len(), 1);
    assert_eq!(next_number(&harness, 1).await, 2);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn attacker_hides_or_overflows_text() {
    let harness = new_harness().await;
    let long_title = "a".repeat(201);
    let long_body = "a".repeat(20_481);
    let deep = ">".repeat(17);
    for (title, body, kind, field) in [
        ("a\u{202E}b", "", None, "title"),
        ("a\nb", "", None, "title"),
        (long_title.as_str(), "", None, "title"),
        ("T", long_body.as_str(), None, "body"),
        ("T", deep.as_str(), None, "body"),
        ("T", "", Some("feature"), "kind"),
    ] {
        let pow = solved(&harness, MAIN_HOST, "/p/demo").await;
        let mut json = serde_json::json!({ "title": title, "body": body, "pow": pow });
        if let Some(kind) = kind {
            json["kind"] = kind.into();
        }
        let (status, answer) = json_of(
            harness
                .send(json_post(
                    MAIN_HOST,
                    "/p/demo/api/v1/reports",
                    DEFAULT_PEER,
                    &json,
                ))
                .await,
        )
        .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{field}");
        assert_eq!(answer["error"], "invalid_field");
        assert_eq!(answer["field"], field);
    }
    // 20 KiB that would render past 256 KiB: a wide table of padded one-cell rows.
    let mut refs = format!("{}|\n{}|\n", "|a".repeat(100), "|-".repeat(100));
    while refs.len() < 20_000 {
        refs.push_str("x\n");
    }
    let pow = solved(&harness, MAIN_HOST, "/p/demo").await;
    let json = serde_json::json!({ "title": "T", "body": refs, "pow": pow });
    let (status, answer) = json_of(
        harness
            .send(json_post(
                MAIN_HOST,
                "/p/demo/api/v1/reports",
                DEFAULT_PEER,
                &json,
            ))
            .await,
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(answer["field"], "body");
    assert!(reports(&harness).await.is_empty());
    assert_eq!(next_number(&harness, 1).await, 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn json_errors_and_cors() {
    let harness = new_harness().await;
    let challenge = harness
        .get(MAIN_HOST, "/p/demo/api/v1/challenge?purpose=submit")
        .await;
    assert_eq!(
        header_values(&challenge, "access-control-allow-origin"),
        ["*"]
    );
    let (status, json) = json_of(
        harness
            .get(MAIN_HOST, "/p/demo/api/v1/challenge?purpose=x")
            .await,
    )
    .await;
    assert_eq!(
        (status, json["error"].as_str()),
        (StatusCode::BAD_REQUEST, Some("invalid_field"))
    );
    let post = |content_type: &'static str, body: &'static str| {
        harness.send(from_peer(
            request("POST", MAIN_HOST, "/p/demo/api/v1/reports")
                .header("content-type", content_type)
                .body(Body::from(body))
                .unwrap(),
            DEFAULT_PEER,
        ))
    };
    let (status, json) = json_of(post("text/plain", "{}").await).await;
    assert_eq!(
        (status, json["error"].as_str()),
        (
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            Some("unsupported_media_type")
        )
    );
    let (status, json) = json_of(post("application/json", "{not json").await).await;
    assert_eq!(
        (status, json["error"].as_str()),
        (StatusCode::BAD_REQUEST, Some("invalid_json"))
    );
    let (status, json) = json_of(post("application/json", r#"{"title": "T"}"#).await).await;
    assert_eq!(
        (status, json["error"].as_str()),
        (StatusCode::BAD_REQUEST, Some("invalid_json"))
    );
    // Preflights get no CORS; writes carry none either.
    let preflight = harness
        .send(
            request("OPTIONS", MAIN_HOST, "/p/demo/api/v1/reports")
                .header("origin", "https://evil.example")
                .header("access-control-request-method", "POST")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert!(
        !preflight
            .headers()
            .keys()
            .any(|k| k.as_str().starts_with("access-control-")),
        "{:?}",
        preflight.headers()
    );
    let (status, _) = submit(&harness, DEFAULT_PEER, "Native").await;
    assert_eq!(status, StatusCode::ACCEPTED);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn attackers_page_posts_cross_site() {
    let harness = new_harness().await;
    let page = body_text(harness.get(MAIN_HOST, "/p/demo/new").await).await;
    let pow = solve(&form_challenge(&page), SUBMIT_DIFFICULTY);
    let form = harness
        .send(from_peer(
            request("POST", MAIN_HOST, "/p/demo/new")
                .header("origin", "https://evil.example")
                .header("sec-fetch-site", "cross-site")
                .header("content-type", "application/x-www-form-urlencoded")
                .body(Body::from(form_encode(&[("title", "X"), ("pow", &pow)])))
                .unwrap(),
            DEFAULT_PEER,
        ))
        .await;
    assert_eq!(form.status(), StatusCode::FORBIDDEN);
    let pow = solved(&harness, MAIN_HOST, "/p/demo").await;
    let json = harness
        .send(from_peer(
            request("POST", MAIN_HOST, "/p/demo/api/v1/reports")
                .header("origin", "https://evil.example")
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({"title": "X", "pow": pow}).to_string(),
                ))
                .unwrap(),
            DEFAULT_PEER,
        ))
        .await;
    assert_eq!(json.status(), StatusCode::FORBIDDEN);
    assert!(reports(&harness).await.is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn parallel_flood_from_one_network() {
    let harness = new_harness().await;
    for n in 0..3 {
        let (status, _) = submit(&harness, &format!("[2001:db8:5:{n}::1]:1"), "Earlier").await;
        assert_eq!(status, StatusCode::ACCEPTED);
    }
    let mut solutions = Vec::new();
    for _ in 0..10 {
        solutions.push(solved(&harness, MAIN_HOST, "/p/demo").await);
    }
    let sends = solutions.into_iter().enumerate().map(|(n, pow)| {
        let body = serde_json::json!({ "title": "Flood", "pow": pow });
        let request = json_post(
            MAIN_HOST,
            "/p/demo/api/v1/reports",
            &format!("[2001:db8:5:{:x}::7]:1", 100 + n),
            &body,
        );
        harness.send(request)
    });
    let statuses: Vec<StatusCode> = join_all(sends.collect())
        .await
        .iter()
        .map(|r| r.status())
        .collect();
    let created = statuses
        .iter()
        .filter(|s| **s == StatusCode::ACCEPTED)
        .count();
    // Past the 8 public-write permits a submission gets 503 instead of 429.
    let refused = statuses
        .iter()
        .filter(|s| {
            [
                StatusCode::TOO_MANY_REQUESTS,
                StatusCode::SERVICE_UNAVAILABLE,
            ]
            .contains(s)
        })
        .count();
    assert_eq!((created, refused), (2, 8), "{statuses:?}");
    assert_eq!(reports(&harness).await.len(), 5);
    // Another network, and another project, are unaffected.
    let (status, _) = submit(&harness, "[2001:db8:6::1]:1", "Other network").await;
    assert_eq!(status, StatusCode::ACCEPTED);
}

/// Polls every future at once until all finished; their outputs in order.
async fn join_all<F: std::future::Future>(futures: Vec<F>) -> Vec<F::Output> {
    let mut pinned: Vec<_> = futures.into_iter().map(Box::pin).collect();
    let mut outputs: Vec<Option<F::Output>> = (0..pinned.len()).map(|_| None).collect();
    std::future::poll_fn(|cx| {
        let mut pending = false;
        for (future, output) in pinned.iter_mut().zip(outputs.iter_mut()) {
            if output.is_none() {
                match future.as_mut().poll(cx) {
                    std::task::Poll::Ready(value) => *output = Some(value),
                    std::task::Poll::Pending => pending = true,
                }
            }
        }
        if pending {
            std::task::Poll::Pending
        } else {
            std::task::Poll::Ready(())
        }
    })
    .await;
    outputs
        .into_iter()
        .map(|o| o.expect("every future finished"))
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn rejected_early_without_reading_the_body() {
    let harness = new_harness().await;
    // The server sees the test socket's own address, 127.0.0.1.
    for _ in 0..5 {
        let (status, _) = submit(&harness, "127.0.0.1:1", "Pending").await;
        assert_eq!(status, StatusCode::ACCEPTED);
    }
    // Over a real connection, headers announcing 64 KiB and no body byte sent: the
    // answer comes before the server waits for the body.
    let server = Server::start(harness).await;
    let origin = format!("https://{MAIN_HOST}");
    // The form says the same, with a 429 and no form to fill.
    let response = server
        .harness
        .send(form_post(
            MAIN_HOST,
            "/p/demo/new",
            "127.0.0.1:1",
            &[("title", "More")],
        ))
        .await;
    assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
    assert!(
        body_text(response)
            .await
            .contains("Too many reports from your network")
    );
    let status = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        wire_request(
            server.addr,
            "POST",
            MAIN_HOST,
            "/p/demo/new",
            &[
                ("origin", origin.as_str()),
                ("content-type", "application/x-www-form-urlencoded"),
                ("content-length", "65536"),
            ],
        ),
    )
    .await
    .expect("answered without waiting for the body");
    assert_eq!(status, Some(429));
    let harness = &server.harness;
    // The project cap closes the form, and posts get 503.
    harness
        .exec(
            "INSERT INTO reports (project_id, number, kind, title, body, status,
                 status_changed_at, created_at, updated_at)
             SELECT 1, 100 + value, 'bug', 't', '', 'pending', 1, 1, 1
             FROM (WITH RECURSIVE n(value) AS (
                 SELECT 1 UNION ALL SELECT value + 1 FROM n WHERE value < 495)
                 SELECT value FROM n)",
            vec![],
        )
        .await;
    let page = body_text(harness.get(MAIN_HOST, "/p/demo/new").await).await;
    assert!(page.contains("not accepting reports right now") && !page.contains("<form"));
    let (status, json) = submit(harness, "198.51.100.200:1", "Full").await;
    assert_eq!(
        (status, json["error"].as_str()),
        (
            StatusCode::SERVICE_UNAVAILABLE,
            Some("project_not_accepting")
        )
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn attacker_submits_across_projects() {
    let harness = new_harness().await;
    let mut statuses = Vec::new();
    for (project, count) in [("demo", 6), ("other", 5)] {
        for _ in 0..count {
            let pow = solved(&harness, MAIN_HOST, &format!("/p/{project}")).await;
            let body = serde_json::json!({ "title": "T", "pow": pow });
            let response = harness
                .send(json_post(
                    MAIN_HOST,
                    &format!("/p/{project}/api/v1/reports"),
                    "203.0.113.5:1",
                    &body,
                ))
                .await;
            statuses.push(response.status());
        }
    }
    // The 6th to demo is the per-source cap (429 too); the 11th is the rate limit.
    assert_eq!(statuses[..5], [StatusCode::ACCEPTED; 5]);
    assert_eq!(statuses[5], StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(statuses[6..10], [StatusCode::ACCEPTED; 4]);
    assert_eq!(statuses[10], StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(reports(&harness).await.len(), 9);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn leaked_backup_reveals_no_networks() {
    let harness = new_harness().await;
    let (status, _) = submit(&harness, "203.0.113.5:1", "From a known address").await;
    assert_eq!(status, StatusCode::ACCEPTED);
    let stored: Vec<u8> = harness
        .app
        .db
        .read(|c| c.query_row("SELECT source_key FROM reports", [], |r| r.get(0)))
        .await
        .unwrap();
    assert_eq!(stored.len(), 32);
    // Only the secret reproduces it: a plain hash of the address or prefix does not,
    // nor the same MAC under another secret.
    use kohaku::keys::sha256;
    let address = "203.0.113.5".parse().unwrap();
    assert_eq!(stored, kohaku::reports::source_key(&secret(), address));
    assert_ne!(
        stored,
        kohaku::reports::source_key(&other_secret(), address)
    );
    for guess in [&b"203.0.113.5"[..], &[203, 0, 113, 5], &[4, 203, 0, 113, 5]] {
        assert_ne!(stored, sha256(guess));
    }
    // The report table holds no address in any column.
    let dump: String = harness
        .app
        .db
        .read(|c| {
            c.query_row(
                "SELECT quote(project_id) || quote(number) || kind || title || body || status
                     || coalesce(hex(source_key), '')
                 FROM reports",
                [],
                |r| r.get(0),
            )
        })
        .await
        .unwrap();
    assert!(
        !dump.contains("203.0.113.5") && !dump.contains("CB007105"),
        "{dump}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn rekey_clears_source_keys() {
    let harness = new_harness().await;
    submit(&harness, "203.0.113.5:1", "Pending").await;
    let lookup = |name: &str| match name {
        "KOHAKU_SECRET" => Some(std::ffi::OsString::from(OTHER_TEST_SECRET)),
        "KOHAKU_BASE_URL" => Some("https://kohaku.example.org".into()),
        _ => None,
    };
    tokio::task::block_in_place(|| {
        kohaku::cli::execute(
            kohaku::cli::Command::AdminRekey,
            &lookup,
            &harness.data,
            &mut std::io::empty(),
            &mut Vec::new(),
        )
    })
    .unwrap();
    assert_eq!(
        harness
            .count("SELECT count(*) FROM reports WHERE source_key IS NOT NULL")
            .await,
        0
    );
    assert_eq!(harness.count("SELECT count(*) FROM reports").await, 1);
}
