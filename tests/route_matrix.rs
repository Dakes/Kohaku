//! Walks the route table and checks every entry on the wire against its declarations
//! (http-security: Per-route security declarations; change foundation D12). Matches
//! on declaration enums have no wildcard, so a new variant fails to compile here.

mod support;

use axum::body::Body;
use axum::http::StatusCode;
use kohaku::http::headers::{CSP, fixed_headers};
use kohaku::limits::rate::RateClass;
use kohaku::routing::hosts::{HostMap, ProjectId};
use kohaku::routing::table::{
    Access, BodyClass, CacheClass, Cap, Cors, Csp, ErrorFormat, Headerless, HostKind, Multipart,
    Route, RoutePath, table,
};
use support::*;

const PROJECT_HOST: &str = "bugs.example.net";

/// Routes allowed to set their own CSP or Cache-Control: none in this change.
const OWN_HEADER_ALLOWLIST: &[&str] = &[];

/// A harness with project `demo` on [`PROJECT_HOST`], stored and in the host map.
async fn harness() -> Harness {
    let harness = Harness::new();
    harness
        .exec(
            "INSERT INTO projects (id, slug, name, public_host, require_email, created_at)
             VALUES (1, 'demo', 'Demo', 'bugs.example.net', 1, 1)",
            vec![],
        )
        .await;
    // Report 1, public, with note 1 and screenshot `AAAA…` (16 zero bytes): every report
    // route's example names them.
    harness
        .exec(
            "INSERT INTO reports (project_id, number, kind, title, body, status,
                 status_changed_at, created_at, updated_at)
             VALUES (1, 1, 'bug', 'A bug', 'Steps', 'open', 1, 1, 1)",
            vec![],
        )
        .await;
    harness
        .exec(
            "INSERT INTO report_notes (report_id, body, created_at, updated_at)
             VALUES (1, 'A note', 1, 1)",
            vec![],
        )
        .await;
    harness
        .exec(
            "INSERT INTO screenshots (public_id, report_id, width, height, size, bytes)
             VALUES (zeroblob(16), 1, 1, 1, 4, x'52494646')",
            vec![],
        )
        .await;
    harness.app.host_map.replace(
        HostMap::new(&harness.app.base_url)
            .with_project(PROJECT_HOST, ProjectId(1))
            .with_domain("demo", PROJECT_HOST),
    );
    harness
}

/// Hosts an entry is requested on.
fn hosts(kind: HostKind) -> Vec<&'static str> {
    match kind {
        HostKind::Internal => vec![MAIN_HOST, PROJECT_HOST, "evil.example"],
        HostKind::Main => vec![MAIN_HOST],
        HostKind::Project => vec![PROJECT_HOST],
        HostKind::Both => vec![MAIN_HOST, PROJECT_HOST],
    }
}

/// `request` sent to `host` instead of the main host, with that host's origin.
fn on_host(mut request: axum::http::Request<Body>, host: &str) -> axum::http::Request<Body> {
    let headers = request.headers_mut();
    headers.insert("host", host.parse().unwrap());
    headers.insert("origin", origin(host).parse().unwrap());
    request
}

fn origin(host: &str) -> String {
    format!("https://{host}")
}

fn expected_cache(class: CacheClass, status: StatusCode, method: &str) -> &'static str {
    match class {
        CacheClass::NoStore => "no-store",
        CacheClass::NoCache => "no-cache",
        CacheClass::StaticAsset if status == StatusCode::OK && method != "POST" => {
            "public, max-age=31536000, immutable"
        }
        CacheClass::StaticAsset => "no-cache",
        CacheClass::CanonicalRedirect if status == StatusCode::PERMANENT_REDIRECT => "max-age=3600",
        CacheClass::CanonicalRedirect => "no-store",
        CacheClass::PublicPage if status == StatusCode::PERMANENT_REDIRECT => "max-age=3600",
        CacheClass::PublicPage => "no-cache",
    }
}

fn check_headers(response: &axum::http::Response<Body>, route: &Route, method: &str, what: &str) {
    for (name, value) in fixed_headers() {
        assert_eq!(
            header_values(response, name.as_str()),
            [value],
            "{what}: {name}"
        );
    }
    match route.csp {
        Csp::Release => assert_eq!(
            header_values(response, "content-security-policy"),
            [CSP],
            "{what}"
        ),
        Csp::Screenshot => assert_eq!(
            header_values(response, "content-security-policy"),
            [kohaku::screenshots::SCREENSHOT_CSP],
            "{what}"
        ),
    }
    assert_eq!(
        header_values(response, "cache-control"),
        [expected_cache(route.cache, response.status(), method)],
        "{what}"
    );
    assert!(header_values(response, "set-cookie").is_empty(), "{what}");
    let cors: Vec<String> = response
        .headers()
        .keys()
        .filter(|k| k.as_str().starts_with("access-control-"))
        .map(|k| k.as_str().to_owned())
        .collect();
    let read = method == "GET" || method == "HEAD";
    match route.cors {
        Cors::PublicRead if read => {
            assert_eq!(cors, ["access-control-allow-origin"], "{what}");
            assert_eq!(
                header_values(response, "access-control-allow-origin"),
                ["*"],
                "{what}"
            );
        }
        Cors::PublicRead | Cors::None => assert!(cors.is_empty(), "{what}: {cors:?}"),
    }
}

fn error_content_type(format: ErrorFormat) -> &'static str {
    match format {
        ErrorFormat::Html => "text/html; charset=utf-8",
        ErrorFormat::Json => "application/json",
    }
}

#[tokio::test]
async fn route_table_matches_its_declarations() {
    let routes = table();
    assert!(
        routes
            .iter()
            .any(|r| r.path == RoutePath::Fallback && r.host == HostKind::Main)
    );
    assert!(
        routes
            .iter()
            .any(|r| r.path == RoutePath::Fallback && r.host == HostKind::Project)
    );
    for route in &routes {
        let label = format!("{:?} {:?}", route.host, route.path);
        match route.access {
            Access::Public => {}
            Access::Session | Access::Admin => assert_eq!(route.host, HostKind::Main, "{label}"),
            // Every project route binds its project from the path.
            Access::Project(_) => {
                assert_eq!(route.host, HostKind::Main, "{label}");
                assert!(
                    matches!(route.path, RoutePath::Pattern(p)
                        if p == "/admin/p/{slug}" || p.starts_with("/admin/p/{slug}/")),
                    "{label}"
                );
            }
        }
        let pattern = match route.path {
            RoutePath::Pattern(pattern) => pattern,
            RoutePath::Fallback => "",
        };
        match route.csp {
            Csp::Release => {}
            // Only served screenshots, which are never pages.
            Csp::Screenshot => assert!(pattern.ends_with("/s/{id}"), "{label}"),
        }
        assert!(!OWN_HEADER_ALLOWLIST.contains(&label.as_str()));
        match route.body {
            BodyClass::Default => {
                assert_eq!(route.body.cap(), 65_536);
                assert_eq!(route.body.deadline().as_secs(), 15);
            }
            // Only the report form, which takes screenshots.
            BodyClass::Upload => {
                assert_eq!(route.body.cap(), 26_214_400);
                assert_eq!(route.body.deadline().as_secs(), 120);
                assert!(pattern == "/new" || pattern == "/p/{slug}/new", "{label}");
                assert_eq!(route.multipart, Multipart::Accepted, "{label}");
            }
        }
        match route.multipart {
            Multipart::Rejected => {}
            // Only one-click unsubscribe takes multipart, and never parses it.
            Multipart::Ignored => assert_eq!(
                route.path,
                RoutePath::Pattern("/unsubscribe/{token}"),
                "{label}"
            ),
            Multipart::Accepted => assert_eq!(route.body, BodyClass::Upload, "{label}"),
        }
        match route.headerless {
            Headerless::NotExempt => {}
            // Only the JSON API writes, for native clients.
            Headerless::Exempt => {
                let RoutePath::Pattern(pattern) = route.path else {
                    panic!("{label}: a fallback is never exempt");
                };
                let json_write = pattern.ends_with("/api/v1/reports")
                    || pattern.ends_with("/api/v1/reports/{number}/plus-one")
                    || pattern.contains("/api/v1/otp/");
                assert!(json_write || pattern == "/unsubscribe/{token}", "{label}");
                if json_write {
                    assert_eq!(route.errors, ErrorFormat::Json, "{label}");
                }
            }
        }
        match route.cors {
            Cors::None => {}
            Cors::PublicRead => {
                let RoutePath::Pattern(pattern) = route.path else {
                    panic!("{label}: a fallback never allows CORS");
                };
                assert!(pattern.contains("/api/v1/"), "{label}");
                assert_eq!(route.access, Access::Public, "{label}");
            }
        }
        for class in route.rate {
            match class {
                RateClass::Read => {}
                RateClass::Login | RateClass::Reset => {
                    assert_eq!(route.host, HostKind::Main, "{label}")
                }
                RateClass::Otp => {
                    let RoutePath::Pattern(pattern) = route.path else {
                        panic!("{label}: a fallback sends no code");
                    };
                    assert!(
                        pattern.contains("/verify/") || pattern.contains("/otp/"),
                        "{label}"
                    );
                }
                RateClass::PlusOne => {
                    let RoutePath::Pattern(pattern) = route.path else {
                        panic!("{label}: a fallback counts nothing");
                    };
                    assert!(pattern.ends_with("/{number}/plus-one"), "{label}");
                }
                RateClass::Submit => {
                    let RoutePath::Pattern(pattern) = route.path else {
                        panic!("{label}: a fallback submits nothing");
                    };
                    assert!(
                        pattern.ends_with("/new") || pattern.ends_with("/api/v1/reports"),
                        "{label}"
                    );
                }
            }
        }
        for host in hosts(route.host) {
            // Each request gets a fresh app, so buckets start full.
            let harness = harness().await;
            for method in ["GET", "HEAD"] {
                let what = format!("{label} {method} {host}");
                let response = harness
                    .send(
                        request(method, host, &route.example)
                            .body(Body::empty())
                            .unwrap(),
                    )
                    .await;
                check_headers(&response, route, method, &what);
                if response.status().is_client_error() {
                    assert_eq!(
                        header_values(&response, "content-type"),
                        [error_content_type(route.errors)],
                        "{what}"
                    );
                }
                match route.access {
                    Access::Public => assert_ne!(response.status(), 303, "{what}"),
                    Access::Session | Access::Admin | Access::Project(_) => {
                        assert_eq!(response.status(), 303, "{what}");
                        assert_eq!(header_values(&response, "location"), ["/admin/login"]);
                    }
                }
                // Reading an HTML body checks it against the CSP's rules (web-ui).
                body_text(response).await;
            }
            if route.access != Access::Public {
                let maintainer = harness.account("m@example.org", "maintainer", false).await;
                let browser = harness.sign_in(&maintainer).await;
                let what = format!("{label} GET {host} as a maintainer");
                let response = harness.get_as(&browser, &route.example).await;
                check_headers(&response, route, "GET", &what);
                match route.access {
                    Access::Public => unreachable!(),
                    Access::Session => {
                        assert_ne!(response.status(), 303, "{what}");
                        assert!(!response.status().is_server_error(), "{what}");
                    }
                    // Exactly what a nonexistent admin path answers.
                    Access::Admin | Access::Project(Cap::ProjectAdmin) => {
                        let missing = harness.get_as(&browser, "/admin/does-not-exist").await;
                        assert_eq!(response.status(), StatusCode::NOT_FOUND, "{what}");
                        assert_eq!(body_text(response).await, body_text(missing).await);
                    }
                    // Without a grant: the same 404 as a nonexistent project.
                    Access::Project(Cap::Moderate) => {
                        let missing = harness.get_as(&browser, "/admin/does-not-exist").await;
                        assert_eq!(response.status(), StatusCode::NOT_FOUND, "{what}");
                        assert_eq!(body_text(response).await, body_text(missing).await);
                        harness
                            .exec(
                                "INSERT INTO project_members (user_id, project_id) VALUES (?1, 1)",
                                vec![maintainer.id.into()],
                            )
                            .await;
                        let granted = harness.get_as(&browser, &route.example).await;
                        assert_ne!(granted.status(), StatusCode::NOT_FOUND, "{what}");
                        assert!(!granted.status().is_server_error(), "{what}");
                    }
                }
                let admin = harness.account("a@example.org", "admin", true).await;
                let browser = harness.sign_in(&admin).await;
                let what = format!("{label} GET {host} as the admin");
                let response = harness.get_as(&browser, &route.example).await;
                check_headers(&response, route, "GET", &what);
                assert_ne!(response.status(), 303, "{what}");
                assert!(!response.status().is_server_error(), "{what}");
                body_text(response).await;
            }
        }
    }
}

#[tokio::test]
async fn state_changing_requests_need_the_origin() {
    for route in table() {
        let label = format!("{:?} {:?}", route.host, route.path);
        for host in hosts(route.host) {
            let harness = harness().await;
            let cross_site = [
                vec![("origin", "null".to_owned())],
                vec![("sec-fetch-site", "cross-site".to_owned())],
                vec![],
            ];
            for headers in cross_site {
                let mut builder = request("POST", host, &route.example);
                for (name, value) in &headers {
                    builder = builder.header(*name, value);
                }
                let response = harness.send(builder.body(Body::empty()).unwrap()).await;
                let what = format!("{label} POST {host} {headers:?}");
                check_headers(&response, &route, "POST", &what);
                let headerless = headers.is_empty() && route.headerless == Headerless::Exempt;
                match route.host {
                    HostKind::Internal => {
                        assert_eq!(response.status(), StatusCode::METHOD_NOT_ALLOWED, "{what}")
                    }
                    // A native client's request passes the check: the empty body fails,
                    // or (unsubscribe, which reads no body) an unknown token is answered.
                    HostKind::Main | HostKind::Project | HostKind::Both if headerless => {
                        let expected = if route.multipart == Multipart::Ignored {
                            StatusCode::OK
                        } else {
                            StatusCode::UNSUPPORTED_MEDIA_TYPE
                        };
                        assert_eq!(response.status(), expected, "{what}")
                    }
                    HostKind::Main | HostKind::Project | HostKind::Both => {
                        assert_eq!(response.status(), StatusCode::FORBIDDEN, "{what}")
                    }
                }
            }
            let same_origin = harness
                .send(
                    request("POST", host, &route.example)
                        .header("origin", origin(host))
                        .body(Body::empty())
                        .unwrap(),
                )
                .await;
            let status = same_origin.status();
            match route.access {
                // A form route without a form body: 415 from the form extractor; the
                // unsubscribe route reads no body and answers the unknown token.
                Access::Public => assert!(
                    [
                        StatusCode::METHOD_NOT_ALLOWED,
                        StatusCode::NOT_FOUND,
                        StatusCode::UNSUPPORTED_MEDIA_TYPE
                    ]
                    .contains(&status)
                        || (route.multipart == Multipart::Ignored && status == StatusCode::OK),
                    "{label} same-origin POST {host}: {status}"
                ),
                Access::Session | Access::Admin | Access::Project(_) => {
                    assert_eq!(
                        status,
                        StatusCode::FORBIDDEN,
                        "{label} POST without a session"
                    )
                }
            }
        }
    }
}

/// Every state-changing request of a `Session` or `Admin` route needs the session's
/// CSRF token; an `Admin` route answers any other account 404 even with it.
#[tokio::test]
async fn session_posts_need_the_csrf_token() {
    for route in table().into_iter().filter(|r| r.access != Access::Public) {
        let label = format!("{:?}", route.path);
        let harness = harness().await;
        let account = harness.account("m@example.org", "maintainer", false).await;
        let browser = harness.sign_in(&account).await;
        let other = harness.sign_in(&account).await;
        let mut wrong = browser.csrf.clone().into_bytes();
        wrong[0] = if wrong[0] == b'A' { b'B' } else { b'A' };
        let wrong = String::from_utf8(wrong).unwrap();
        for csrf in [
            None,
            Some(other.csrf.as_str()),
            Some(wrong.as_str()),
            Some(""),
        ] {
            let fields: Vec<(&str, &str)> = csrf.map(|c| ("csrf", c)).into_iter().collect();
            let response = harness
                .send(form_request(&route.example, &browser, &fields))
                .await;
            assert_eq!(response.status(), StatusCode::FORBIDDEN, "{label} {csrf:?}");
            check_headers(&response, &route, "POST", &label);
        }
        let response = harness.post_as(&browser, &route.example, &[]).await;
        let status = response.status();
        if matches!(
            route.access,
            Access::Admin | Access::Project(Cap::ProjectAdmin)
        ) {
            assert_eq!(status, StatusCode::NOT_FOUND, "{label}");
            let admin = harness.account("a@example.org", "admin", true).await;
            let browser = harness.sign_in(&admin).await;
            let status = harness
                .post_as(&browser, &route.example, &[])
                .await
                .status();
            assert!(
                status != StatusCode::FORBIDDEN && !status.is_server_error(),
                "{label} as the admin: {status}"
            );
        } else {
            assert!(
                status != StatusCode::FORBIDDEN && !status.is_server_error(),
                "{label}: {status}"
            );
        }
    }
}

#[tokio::test]
async fn caps_multipart_rate_and_unknown_hosts() {
    for route in table() {
        let label = format!("{:?} {:?}", route.host, route.path);
        if route.host == HostKind::Internal {
            continue;
        }
        for host in hosts(route.host) {
            let harness = harness().await;
            let oversize = harness
                .send(
                    request("POST", host, &route.example)
                        .header("origin", origin(host))
                        .header("content-length", (route.body.cap() + 1).to_string())
                        .body(Body::empty())
                        .unwrap(),
                )
                .await;
            assert_eq!(
                oversize.status(),
                StatusCode::PAYLOAD_TOO_LARGE,
                "{label} {host}"
            );
            check_headers(&oversize, &route, "POST", &label);

            let multipart = harness
                .send(
                    request("GET", host, &route.example)
                        .header("content-type", "multipart/form-data; boundary=x")
                        .body(Body::empty())
                        .unwrap(),
                )
                .await;
            if route.multipart == Multipart::Rejected {
                assert_eq!(
                    multipart.status(),
                    StatusCode::UNSUPPORTED_MEDIA_TYPE,
                    "{label} {host}"
                );
            } else {
                assert_ne!(
                    multipart.status(),
                    StatusCode::UNSUPPORTED_MEDIA_TYPE,
                    "{label}"
                );
            }
            check_headers(&multipart, &route, "GET", &label);

            let unknown = harness.get("evil.example", &route.example).await;
            assert_eq!(unknown.status(), StatusCode::MISDIRECTED_REQUEST, "{label}");

            // Empty each POST class bucket of one peer; the next POST gets 429 unread.
            for class in route.rate.iter().filter(|c| **c != RateClass::Read) {
                let budget = match class {
                    RateClass::Login | RateClass::Submit => 10,
                    RateClass::Otp => 20,
                    RateClass::PlusOne => 30,
                    RateClass::Reset => 5,
                    RateClass::Read => unreachable!(),
                };
                let browser = Browser::new();
                for _ in 0..budget {
                    let response = harness
                        .send(on_host(form_request(&route.example, &browser, &[]), host))
                        .await;
                    assert_ne!(response.status(), StatusCode::TOO_MANY_REQUESTS, "{label}");
                }
                let checks = harness
                    .app
                    .password_checks
                    .load(std::sync::atomic::Ordering::SeqCst);
                let response = harness
                    .send(on_host(
                        form_request(&route.example, &browser, &[("password", "x")]),
                        host,
                    ))
                    .await;
                assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS, "{label}");
                check_headers(&response, &route, "POST", &label);
                let after = harness
                    .app
                    .password_checks
                    .load(std::sync::atomic::Ordering::SeqCst);
                assert_eq!(after, checks, "{label}: a limited request hashes nothing");
            }

            // Empty the read bucket of the default peer, then request once more.
            let limited = route.rate.contains(&RateClass::Read);
            let mut last = StatusCode::OK;
            for _ in 0..301 {
                last = harness.get(host, &route.example).await.status();
            }
            if limited {
                assert_eq!(last, StatusCode::TOO_MANY_REQUESTS, "{label} {host}");
                let response = harness.get(host, &route.example).await;
                check_headers(&response, &route, "GET", &label);
            } else {
                assert_ne!(last, StatusCode::TOO_MANY_REQUESTS, "{label} {host}");
            }
        }
    }
}
