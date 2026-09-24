//! What reaches the log (operations: Log content privacy, Health endpoint;
//! http-security: Request tracing records only route pattern and status; D21).

mod support;

use axum::body::Body;
use axum::http::StatusCode;
use axum::routing::get;
use kohaku::assets;
use kohaku::routing::hosts::{HostMap, ProjectId};
use kohaku::routing::table::{HostKind, table};
use support::*;

/// Distinctive values an attacker puts into requests.
const MARKERS: &[&str] = &[
    "alice@example.com",
    "s3cret",
    "c00kie",
    "t0ken",
    "203.0.113.77",
    "agent-x1",
    "r3f",
    "b0dytext",
];

fn marked(method: &str, host: &str, path: &str) -> axum::http::Request<Body> {
    request(method, host, path)
        .header("cookie", "__Host-kohaku_session=c00kie")
        .header("authorization", "Bearer t0ken")
        .header("x-forwarded-for", "203.0.113.77")
        .header("user-agent", "agent-x1")
        .header("referer", "https://evil.example/r3f")
        .header("origin", "https://kohaku.example.org")
        .body(Body::from("b0dytext alice@example.com"))
        .unwrap()
}

fn assert_clean(log: &str) {
    for marker in MARKERS {
        assert!(!log.contains(marker), "log contains {marker}:\n{log}");
    }
    assert!(!log.contains("?"), "log contains a query:\n{log}");
}

#[tokio::test(flavor = "current_thread")]
async fn tracing_records_only_the_pattern_and_status() {
    let capture = LogCapture::default();
    let _guard = capture.install();
    let mut routes = table();
    routes.push(synthetic_route(
        HostKind::Main,
        "/items/{id}",
        get(|| async { "item" }),
    ));
    let harness = Harness::with(routes, &[]);
    let stylesheet = format!(
        "{}?email=alice@example.com&token=s3cret",
        assets::path("kohaku.css")
    );
    let response = harness.send(marked("GET", MAIN_HOST, &stylesheet)).await;
    assert_eq!(response.status(), StatusCode::OK);
    let response = harness
        .send(marked("GET", MAIN_HOST, "/alice@example.com/s3cret"))
        .await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    let response = harness
        .send(marked("GET", MAIN_HOST, "/items/alice@example.com"))
        .await;
    assert_eq!(response.status(), StatusCode::OK);
    let log = capture.text();
    assert_clean(&log);
    assert!(log.contains("/static/{name}"), "{log}");
    assert!(log.contains("/items/{id}"), "{log}");
    assert!(
        log.contains("status=200") && log.contains("status=404"),
        "{log}"
    );
}

#[tokio::test(flavor = "current_thread")]
async fn attacker_data_never_reaches_the_log_on_any_entry() {
    let capture = LogCapture::default();
    let _guard = capture.install();
    let harness = Harness::with(table(), &[("KOHAKU_TRUSTED_PROXIES", Some("10.231.7.2"))]);
    harness.app.host_map.replace(
        HostMap::new(&harness.app.base_url).with_project("bugs.example.net", ProjectId(1)),
    );
    for route in table() {
        let hosts: &[&str] = match route.host {
            HostKind::Internal => &[MAIN_HOST, "evil.example"],
            HostKind::Main => &[MAIN_HOST, "evil.example"],
            HostKind::Project => &["bugs.example.net"],
            HostKind::Both => &[MAIN_HOST, "bugs.example.net"],
        };
        for host in hosts {
            for method in ["GET", "HEAD", "POST", "PUT"] {
                let path = format!("{}?email=alice@example.com&token=s3cret", route.example);
                let path = if path.contains("?domain=") {
                    path.replacen('?', "?x=1&", 1)
                } else {
                    path
                };
                harness.send(marked(method, host, &path)).await;
                harness
                    .send(from_peer(marked(method, host, &path), "10.231.7.2:4000"))
                    .await;
            }
        }
    }
    harness.app.counters.flush();
    assert_clean(&capture.text());
}

#[tokio::test(flavor = "current_thread")]
async fn health_endpoint_reflects_nothing() {
    let capture = LogCapture::default();
    let _guard = capture.install();
    let harness = Harness::new();
    for host in [MAIN_HOST, "unknown.example", ""] {
        for method in ["GET", "HEAD"] {
            let response = harness
                .send(
                    request(method, host, "/healthz?probe=%3Cscript%3Ex%3C/script%3E")
                        .header("x-forwarded-for", "203.0.113.77")
                        .header("cookie", "c00kie")
                        .body(Body::empty())
                        .unwrap(),
                )
                .await;
            assert_eq!(response.status(), StatusCode::OK);
            assert_eq!(
                header_values(&response, "content-type"),
                ["application/json"]
            );
            let headers = format!("{:?}", response.headers());
            let body = body_text(response).await;
            match method {
                "GET" => assert_eq!(body, r#"{"status":"ok"}"#),
                _ => assert!(body.is_empty()),
            }
            for text in [&headers, &body] {
                for marker in [
                    "<script",
                    "x</script",
                    "203.0.113.77",
                    "c00kie",
                    "unknown.example",
                    kohaku::cli::VERSION,
                ] {
                    assert!(!text.contains(marker), "{text}");
                }
            }
        }
    }
    assert!(capture.text().is_empty(), "{}", capture.text());
}

#[tokio::test(flavor = "current_thread")]
async fn flood_produces_one_line_per_reason() {
    let capture = LogCapture::default();
    let _guard = capture.install();
    let harness = Harness::new();
    for n in 0..1000 {
        harness.get(&format!("u{n}.example"), "/").await;
    }
    harness.app.counters.flush();
    let log = capture.text();
    assert_eq!(log.lines().count(), 1, "{log}");
    assert!(log.contains("unknown host (421): 1000"), "{log}");
    assert!(!log.contains("u1.example"));
}

#[tokio::test(flavor = "current_thread")]
async fn sign_in_flows_log_no_credentials() {
    let capture = LogCapture::default();
    let _guard = capture.install();
    let harness = Harness::new();
    let account = harness
        .account("alice@example.com", "maintainer", false)
        .await;
    let browser = harness.sign_in(&account).await;
    let (password, code) = ("s3cret-marker-passw0rd", "ZZZZ-YYYY-XXXX-WWWW");
    for _ in 0..11 {
        harness
            .login_as(&mut Browser::new(), "alice@example.com", password, code)
            .await;
    }
    harness
        .post_as(
            &browser,
            "/admin/account/password",
            &[
                ("current_password", password),
                ("new_password", "n3w-marker-passw0rd"),
                ("new_password_again", "n3w-marker-passw0rd"),
            ],
        )
        .await;
    harness
        .post_as(
            &browser,
            "/admin/account/totp",
            &[("current_password", PASSWORD)],
        )
        .await;
    harness
        .post_as(
            &browser,
            "/admin/account/totp/confirm",
            &[("code", "123456")],
        )
        .await;
    harness
        .send(form_request(
            "/admin/reset",
            &Browser::new(),
            &[("email", "alice@example.com")],
        ))
        .await;
    let token = "t0kenMarkerAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";
    harness
        .get(MAIN_HOST, &format!("/admin/reset/{token}"))
        .await;
    harness
        .send(form_request(
            &format!("/admin/reset/{token}"),
            &Browser::new(),
            &[("password", password), ("password_again", password)],
        ))
        .await;
    harness.app.counters.flush();
    let log = capture.text();
    for marker in [
        "alice",
        password,
        "n3w-marker",
        code,
        "t0kenMarker",
        browser.session.as_deref().unwrap(),
        browser.device.as_deref().unwrap(),
        &browser.csrf,
        "198.18.",
    ] {
        assert!(!log.contains(marker), "log contains {marker}:\n{log}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn submissions_log_no_report_text() {
    use kohaku::reports::pow::{SUBMIT_DIFFICULTY, solve};
    let capture = LogCapture::default();
    let _guard = capture.install();
    let harness = Harness::new();
    harness
        .exec(
            "INSERT INTO projects (id, slug, name, created_at) VALUES (1, 'demo', 'Demo', 1)",
            vec![],
        )
        .await;
    let (title, body) = ("t1tleMarker alice@example.com", "b0dyMarker s3cret");
    for (kind, text) in [
        ("feature", body),
        ("bug", body),
        ("bug", "b0dyMarker\n>>>>>>>>>>>>>>>>>"),
    ] {
        let page = body_text(harness.get(MAIN_HOST, "/p/demo/new").await).await;
        let at = page.find("data-challenge=\"").unwrap() + 16;
        let challenge = &page[at..at + page[at..].find('"').unwrap()];
        let pow = solve(challenge, SUBMIT_DIFFICULTY);
        let request = from_peer(
            request("POST", MAIN_HOST, "/p/demo/new")
                .header("origin", format!("https://{MAIN_HOST}"))
                .header("content-type", "application/x-www-form-urlencoded")
                .body(Body::from(form_encode(&[
                    ("title", title),
                    ("body", text),
                    ("kind", kind),
                    ("pow", &pow),
                ])))
                .unwrap(),
            "203.0.113.77:1",
        );
        harness.send(request).await;
    }
    let json = serde_json::json!({ "title": title, "body": body, "pow": "x.1" });
    harness
        .send(
            request("POST", MAIN_HOST, "/p/demo/api/v1/reports")
                .header("content-type", "application/json")
                .body(Body::from(json.to_string()))
                .unwrap(),
        )
        .await;
    assert_eq!(harness.count("SELECT count(*) FROM reports").await, 1);
    harness.app.counters.flush();
    let log = capture.text();
    for marker in [
        "t1tleMarker",
        "b0dyMarker",
        "alice",
        "s3cret",
        "203.0.113.77",
        "x.1",
    ] {
        assert!(!log.contains(marker), "log contains {marker}:\n{log}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn verification_logs_no_address_or_code() {
    use kohaku::reports::pow::{SUBMIT_DIFFICULTY, solve};
    let capture = LogCapture::default();
    let _guard = capture.install();
    let harness = Harness::new();
    harness
        .exec(
            "INSERT INTO projects (id, slug, name, require_email, created_at)
             VALUES (1, 'demo', 'Demo', 1, 1)",
            vec![],
        )
        .await;
    let challenge: serde_json::Value = serde_json::from_str(
        &body_text(
            harness
                .get(MAIN_HOST, "/p/demo/api/v1/challenge?purpose=email_code")
                .await,
        )
        .await,
    )
    .unwrap();
    let pow = solve(challenge["challenge"].as_str().unwrap(), SUBMIT_DIFFICULTY);
    let send = serde_json::json!({ "email": "alice@example.com", "pow": pow });
    let response = harness
        .send(
            request("POST", MAIN_HOST, "/p/demo/api/v1/otp/send")
                .header("content-type", "application/json")
                .body(Body::from(send.to_string()))
                .unwrap(),
        )
        .await;
    let id: serde_json::Value = serde_json::from_str(&body_text(response).await).unwrap();
    let id = id["verification_id"].as_str().unwrap().to_owned();
    let body: String = harness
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
    let at = body.find(": ").unwrap() + 2;
    let real = body[at..at + 6].to_owned();
    let mut token = String::new();
    for code in ["987654", real.as_str()] {
        let check = serde_json::json!({
            "verification_id": id, "email": "alice@example.com", "code": code
        });
        let response = harness
            .send(
                request("POST", MAIN_HOST, "/p/demo/api/v1/otp/verify")
                    .header("content-type", "application/json")
                    .body(Body::from(check.to_string()))
                    .unwrap(),
            )
            .await;
        let value: serde_json::Value =
            serde_json::from_str(&body_text(response).await).unwrap_or_default();
        if let Some(t) = value["email_token"].as_str() {
            token = t.to_owned();
        }
    }
    assert!(!token.is_empty());
    let challenge: serde_json::Value = serde_json::from_str(
        &body_text(
            harness
                .get(MAIN_HOST, "/p/demo/api/v1/challenge?purpose=submit")
                .await,
        )
        .await,
    )
    .unwrap();
    let pow = solve(challenge["challenge"].as_str().unwrap(), SUBMIT_DIFFICULTY);
    let report = serde_json::json!({ "title": "T", "pow": pow, "email_token": token });
    harness
        .send(
            request("POST", MAIN_HOST, "/p/demo/api/v1/reports")
                .header("content-type", "application/json")
                .body(Body::from(report.to_string()))
                .unwrap(),
        )
        .await;
    let admin = harness.account("admin@example.org", "admin", true).await;
    let browser = harness.sign_in(&admin).await;
    harness
        .post_as(&browser, "/admin/p/demo/r/1/approve", &[])
        .await;
    let link: String = harness
        .app
        .db
        .read(|c| {
            c.query_row(
                "SELECT unsubscribe_url FROM outbox WHERE kind = 'reporter_status'",
                [],
                |r| r.get(0),
            )
        })
        .await
        .unwrap();
    let path = link
        .strip_prefix("https://kohaku.example.org")
        .unwrap()
        .to_owned();
    harness.get(MAIN_HOST, &path).await;
    harness
        .send(
            request("POST", MAIN_HOST, &path)
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    harness.app.counters.flush();
    let log = capture.text();
    let unsubscribe_token = path.rsplit('/').next().unwrap();
    for marker in ["alice", "987654", &real, &id, &token, unsubscribe_token] {
        assert!(!log.contains(marker), "log contains {marker}:\n{log}");
    }
}
