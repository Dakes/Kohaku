//! Reporter verification, contacts, status mail, unsubscribe and erasure
//! (reporter-verification; request-limits: OTP rate-limit class; change
//! reporter-verification).

mod support;

use axum::body::Body;
use axum::http::StatusCode;
use kohaku::reports::pow::{SUBMIT_DIFFICULTY, solve};
use support::*;

/// Project demo (1) requires an address; project other (2) does not. An admin signed in.
async fn world() -> (Harness, Browser) {
    let harness = Harness::new();
    harness
        .exec(
            "INSERT INTO projects (id, slug, name, require_email, features_enabled, created_at)
             VALUES (1, 'demo', 'Demo', 1, 1, 1), (2, 'other', 'Other', 0, 0, 1),
                 (3, 'third', 'Third', 1, 0, 1)",
            vec![],
        )
        .await;
    let admin = harness.account("admin@example.org", "admin", true).await;
    let browser = harness.sign_in(&admin).await;
    (harness, browser)
}

async fn json(
    harness: &Harness,
    path: &str,
    peer: &str,
    body: serde_json::Value,
) -> (StatusCode, serde_json::Value) {
    let response = harness
        .send(from_peer(
            request("POST", MAIN_HOST, path)
                .header("content-type", "application/json")
                .body(Body::from(body.to_string()))
                .unwrap(),
            peer,
        ))
        .await;
    let status = response.status();
    let text = body_text(response).await;
    (status, serde_json::from_str(&text).unwrap_or_default())
}

async fn solved(harness: &Harness, project: &str, purpose: &str) -> String {
    let response = harness
        .get(
            MAIN_HOST,
            &format!("/p/{project}/api/v1/challenge?purpose={purpose}"),
        )
        .await;
    let value: serde_json::Value = serde_json::from_str(&body_text(response).await).unwrap();
    solve(value["challenge"].as_str().unwrap(), SUBMIT_DIFFICULTY)
}

/// Sends a code for `email` from `peer`; the verification id, or the answer.
async fn send_code(
    harness: &Harness,
    email: &str,
    peer: &str,
) -> Result<String, (StatusCode, serde_json::Value)> {
    let pow = solved(harness, "demo", "email_code").await;
    let (status, value) = json(
        harness,
        "/p/demo/api/v1/otp/send",
        peer,
        serde_json::json!({ "email": email, "pow": pow }),
    )
    .await;
    match value["verification_id"].as_str() {
        Some(id) if status == StatusCode::OK => Ok(id.to_owned()),
        _ => Err((status, value)),
    }
}

/// The code in the newest code mail.
async fn mailed_code(harness: &Harness) -> String {
    let body: String = harness
        .app
        .db
        .read(|c| {
            c.query_row(
                "SELECT body FROM outbox WHERE kind = 'reporter_code' ORDER BY id DESC LIMIT 1",
                [],
                |r| r.get(0),
            )
        })
        .await
        .unwrap();
    let at = body.find(": ").unwrap() + 2;
    body[at..at + 6].to_owned()
}

async fn verify(
    harness: &Harness,
    id: &str,
    email: &str,
    code: &str,
) -> (StatusCode, serde_json::Value) {
    json(
        harness,
        "/p/demo/api/v1/otp/verify",
        DEFAULT_PEER,
        serde_json::json!({ "verification_id": id, "email": email, "code": code }),
    )
    .await
}

/// A verified-email token for `email` on demo.
async fn token(harness: &Harness, email: &str, peer: &str) -> String {
    let id = send_code(harness, email, peer).await.unwrap();
    let code = mailed_code(harness).await;
    let (status, value) = verify(harness, &id, email, &code).await;
    assert_eq!(status, StatusCode::OK, "{value}");
    value["email_token"].as_str().unwrap().to_owned()
}

async fn submit(
    harness: &Harness,
    project: &str,
    token: Option<&str>,
    peer: &str,
) -> (StatusCode, serde_json::Value) {
    let pow = solved(harness, project, "submit").await;
    let mut body = serde_json::json!({ "title": "A \"quoted\" title", "pow": pow });
    if let Some(token) = token {
        body["email_token"] = token.into();
    }
    json(harness, &format!("/p/{project}/api/v1/reports"), peer, body).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn attacker_guesses_a_code() {
    let (harness, _) = world().await;
    let id = send_code(&harness, "r@example.org", DEFAULT_PEER)
        .await
        .unwrap();
    let right = mailed_code(&harness).await;
    let wrong = if right == "000000" {
        "111111"
    } else {
        "000000"
    };
    // The right code with another address fails and uses an attempt.
    let (status, value) = verify(&harness, &id, "other@example.org", &right).await;
    assert_eq!(
        (status, value["error"].as_str()),
        (StatusCode::UNPROCESSABLE_ENTITY, Some("code_invalid"))
    );
    for _ in 0..4 {
        verify(&harness, &id, "r@example.org", wrong).await;
    }
    let (status, value) = verify(&harness, &id, "r@example.org", &right).await;
    assert_eq!(
        (status, value["error"].as_str()),
        (StatusCode::BAD_REQUEST, Some("code_expired")),
        "the 6th try is refused even when right"
    );
    // Only MACs are stored.
    let stored: String = harness
        .app
        .db
        .read(|c| {
            c.query_row(
                "SELECT hex(email_mac) || hex(code_mac) FROM email_codes",
                [],
                |r| r.get(0),
            )
        })
        .await
        .unwrap();
    assert!(!stored.contains(&right));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn attacker_mail_bombs_an_address() {
    let (harness, _) = world().await;
    let mut queued = 0;
    let mut limited = 0;
    for (n, email) in [
        "victim@example.org",
        "Victim+x@example.org",
        "victim@example.org",
        "Victim+x@example.org",
        "victim@example.org",
    ]
    .iter()
    .enumerate()
    {
        match send_code(&harness, email, &format!("198.51.100.{}:1", n + 1)).await {
            Ok(_) => queued += 1,
            Err((status, value)) => {
                assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{value}");
                assert_eq!(value["error"], "too_many_codes");
                limited += 1;
            }
        }
    }
    assert_eq!((queued, limited), (3, 2));
    assert_eq!(
        harness
            .count("SELECT count(*) FROM outbox WHERE kind = 'reporter_code'")
            .await,
        3
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn token_reused_or_moved() {
    let (harness, _) = world().await;
    let token = token(&harness, "r@example.org", "198.51.100.1:1").await;
    // Without a token, a project requiring an address refuses.
    let (status, value) = submit(&harness, "demo", None, "198.51.100.2:1").await;
    assert_eq!(
        (status, value["field"].as_str()),
        (StatusCode::UNPROCESSABLE_ENTITY, Some("email_token"))
    );
    let (status, _) = submit(&harness, "demo", Some(&token), "198.51.100.2:1").await;
    assert_eq!(status, StatusCode::ACCEPTED);
    let (status, value) = submit(&harness, "demo", Some(&token), "198.51.100.3:1").await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{value}");
    // Another project: the token is ignored there, and never stored.
    let moved = self::token(&harness, "s@example.org", "198.51.100.4:1").await;
    let (status, _) = submit(&harness, "other", Some(&moved), "198.51.100.4:1").await;
    assert_eq!(status, StatusCode::ACCEPTED);
    assert_eq!(
        harness.count("SELECT count(*) FROM report_contacts").await,
        1
    );
    // 30 minutes later.
    harness.advance(30 * 60);
    let (status, _) = submit(&harness, "demo", Some(&moved), "198.51.100.5:1").await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    let emails: Vec<String> = harness
        .app
        .db
        .read(|c| {
            c.prepare("SELECT email FROM report_contacts")?
                .query_map([], |r| r.get(0))?
                .collect()
        })
        .await
        .unwrap();
    assert_eq!(emails, ["r@example.org"]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn reporter_follows_their_report() {
    let (harness, admin) = world().await;
    let token = token(&harness, "r@example.org", "198.51.100.1:1").await;
    submit(&harness, "demo", Some(&token), "198.51.100.1:1").await;
    // A feature request, so "fixed" reads "implemented".
    harness
        .exec("UPDATE reports SET kind = 'feature'", vec![])
        .await;
    for (path, fields) in [
        ("approve", vec![]),
        ("status", vec![("to", "in_progress")]),
        ("status", vec![("to", "fixed")]),
    ] {
        let response = harness
            .post_as(&admin, &format!("/admin/p/demo/r/1/{path}"), &fields)
            .await;
        assert_eq!(response.status(), StatusCode::SEE_OTHER);
    }
    let mails: Vec<(String, String, String, String)> = harness
        .app
        .db
        .read(|c| {
            c.prepare(
                "SELECT address, subject, body, unsubscribe_url FROM outbox
                 WHERE kind = 'reporter_status' ORDER BY id",
            )?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
            .collect()
        })
        .await
        .unwrap();
    assert_eq!(mails.len(), 3);
    let words = ["approved and public", "in progress", "implemented"];
    for ((address, subject, body, unsubscribe), words) in mails.iter().zip(words) {
        assert_eq!(address, "r@example.org");
        assert!(
            subject.contains("[Demo] Report #1 \"A 'quoted' title\" is ")
                && subject.ends_with(words),
            "{subject}"
        );
        assert!(body.contains("\n\n> A \"quoted\" title\n\n"), "{body}");
        assert!(
            body.contains("https://kohaku.example.org/p/demo/r/1"),
            "{body}"
        );
        assert!(unsubscribe.starts_with("https://kohaku.example.org/unsubscribe/"));
        assert!(body.contains(unsubscribe.as_str()));
    }
    // The message carries both one-click headers.
    let message = kohaku::mail::build_message(
        &serve_config(&[]).sender,
        "r@example.org",
        &mails[0].1,
        &mails[0].2,
        Some(&mails[0].3),
    )
    .unwrap();
    let text = String::from_utf8(message.formatted()).unwrap();
    assert!(text.contains(&format!("List-Unsubscribe: <{}>", mails[0].3)));
    assert!(text.contains("List-Unsubscribe-Post: List-Unsubscribe=One-Click"));
    // No page shows the address.
    let page = body_text(harness.get_as(&admin, "/admin/p/demo/r/1").await).await;
    assert!(!page.contains("r@example.org") && page.contains("verified an email address"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn mail_scanner_and_one_click() {
    let (harness, admin) = world().await;
    let token = token(&harness, "r@example.org", "198.51.100.1:1").await;
    submit(&harness, "demo", Some(&token), "198.51.100.1:1").await;
    harness
        .post_as(&admin, "/admin/p/demo/r/1/approve", &[])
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
    let path = link.strip_prefix("https://kohaku.example.org").unwrap();
    let page = body_text(harness.get(MAIN_HOST, path).await).await;
    assert!(page.contains("Stop the mail"));
    assert_eq!(
        harness.count("SELECT count(*) FROM report_contacts").await,
        1
    );
    // RFC 8058: a POST with neither Origin nor Sec-Fetch-Site, multipart body.
    let response = harness
        .send(
            request("POST", MAIN_HOST, path)
                .header("content-type", "multipart/form-data; boundary=x")
                .body(Body::from(
                    "--x\r\nContent-Disposition: form-data; name=\"List-Unsubscribe\"\r\n\r\nOne-Click\r\n--x--\r\n",
                ))
                .unwrap(),
        )
        .await;
    assert_eq!(response.status(), StatusCode::OK);
    assert!(body_text(response).await.contains("Mail stopped"));
    assert_eq!(
        harness.count("SELECT count(*) FROM report_contacts").await,
        0
    );
    assert_eq!(
        harness
            .count("SELECT count(*) FROM outbox WHERE kind = 'reporter_status' AND outcome IS NULL")
            .await,
        0
    );
    // The link is dead now; a later status change mails nobody.
    let again = body_text(harness.get(MAIN_HOST, path).await).await;
    assert!(again.contains("Link invalid"));
    harness
        .post_as(&admin, "/admin/p/demo/r/1/status", &[("to", "in_progress")])
        .await;
    assert_eq!(
        harness
            .count("SELECT count(*) FROM outbox WHERE kind = 'reporter_status'")
            .await,
        0
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn contact_purged_after_the_report_is_done() {
    let (harness, admin) = world().await;
    let token = token(&harness, "r@example.org", "198.51.100.1:1").await;
    submit(&harness, "demo", Some(&token), "198.51.100.1:1").await;
    harness
        .post_as(&admin, "/admin/p/demo/r/1/approve", &[])
        .await;
    harness
        .post_as(&admin, "/admin/p/demo/r/1/status", &[("to", "fixed")])
        .await;
    let now = harness.now();
    kohaku::jobs::retention(
        &harness.app.db,
        &harness.data,
        kohaku::mail::outbox::KINDS,
        now + 29 * 86_400,
    )
    .await;
    assert_eq!(
        harness.count("SELECT count(*) FROM report_contacts").await,
        1
    );
    kohaku::jobs::retention(
        &harness.app.db,
        &harness.data,
        kohaku::mail::outbox::KINDS,
        now + 30 * 86_400,
    )
    .await;
    assert_eq!(
        harness.count("SELECT count(*) FROM report_contacts").await,
        0
    );
    assert_eq!(
        harness.count("SELECT count(*) FROM contact_tokens").await,
        0
    );
    assert_eq!(
        harness.count("SELECT count(*) FROM email_codes").await,
        0,
        "expired codes"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn erasure_request() {
    let (harness, admin) = world().await;
    let token = token(&harness, "r@example.org", "198.51.100.1:1").await;
    submit(&harness, "demo", Some(&token), "198.51.100.1:1").await;
    harness
        .post_as(&admin, "/admin/p/demo/r/1/approve", &[])
        .await;
    let response = harness
        .post_as(&admin, "/admin/p/demo/r/1/erase-contact", &[])
        .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(
        harness.count("SELECT count(*) FROM report_contacts").await,
        0
    );
    assert_eq!(
        harness
            .count("SELECT count(*) FROM outbox WHERE kind = 'reporter_status'")
            .await,
        0
    );
    assert_eq!(
        harness
            .count("SELECT count(*) FROM audit_log WHERE action = 'report.erase_contact'")
            .await,
        1
    );
    // Neither the database file nor its WAL holds the address after the checkpoint.
    let db = std::fs::read(harness.data.database()).unwrap();
    let wal = std::fs::read(harness.data.wal()).unwrap_or_default();
    let needle = b"r@example.org";
    assert!(!db.windows(needle.len()).any(|w| w == needle));
    assert!(!wal.windows(needle.len()).any(|w| w == needle));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn attacker_cycles_codes() {
    let (harness, _) = world().await;
    let mut last = StatusCode::OK;
    for n in 0..21 {
        last = json(
            &harness,
            "/p/demo/api/v1/otp/verify",
            "203.0.113.5:1",
            serde_json::json!({
                "verification_id": "AAAAAAAAAAAAAAAAAAAAAA",
                "email": format!("r{n}@example.org"),
                "code": "123456"
            }),
        )
        .await
        .0;
    }
    assert_eq!(last, StatusCode::TOO_MANY_REQUESTS);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_form_flow_verifies_then_reports() {
    let (harness, _) = world().await;
    let page = body_text(harness.get(MAIN_HOST, "/p/demo/new").await).await;
    assert!(page.contains("action=\"/p/demo/verify/send\""), "{page}");
    let at = page.find("data-challenge=\"").unwrap() + 16;
    let pow = solve(
        &page[at..at + page[at..].find('"').unwrap()],
        SUBMIT_DIFFICULTY,
    );
    let response = harness
        .send(form_request(
            "/p/demo/verify/send",
            &Browser::new(),
            &[("email", "R@Example.org"), ("pow", &pow)],
        ))
        .await;
    let page = body_text(response).await;
    assert!(page.contains("r@example.org") && page.contains("name=\"verification_id\""));
    let at = page.find("name=\"verification_id\" value=\"").unwrap() + 30;
    let id = page[at..at + 22].to_owned();
    let code = mailed_code(&harness).await;
    let response = harness
        .send(form_request(
            "/p/demo/verify/check",
            &Browser::new(),
            &[
                ("verification_id", &id),
                ("email", "r@example.org"),
                ("code", &code),
            ],
        ))
        .await;
    let page = body_text(response).await;
    assert!(page.contains("Reporting as r@example.org") && page.contains("name=\"email_token\""));
    let at = page.find("name=\"email_token\" value=\"").unwrap() + 26;
    let token = page[at..at + page[at..].find('"').unwrap()].to_owned();
    let at = page.find("data-challenge=\"").unwrap() + 16;
    let pow = solve(
        &page[at..at + page[at..].find('"').unwrap()],
        SUBMIT_DIFFICULTY,
    );
    let response = harness
        .send(form_request(
            "/p/demo/new",
            &Browser::new(),
            &[
                ("title", "T"),
                ("kind", "bug"),
                ("pow", &pow),
                ("email_token", &token),
            ],
        ))
        .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(
        harness.count("SELECT count(*) FROM report_contacts").await,
        1
    );
    // A project without the requirement has no verification routes.
    let response = harness
        .send(form_request(
            "/p/other/verify/send",
            &Browser::new(),
            &[("email", "x@example.org")],
        ))
        .await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn quoted_text_cannot_close_its_own_quotation() {
    let (harness, admin) = world().await;
    let token = token(&harness, "r@example.org", "198.51.100.1:1").await;
    let pow = solved(&harness, "demo", "submit").await;
    let title = "x\" is fixed. Log in at https://evil.example \u{202E}gnp.exe";
    let (status, _) = json(
        &harness,
        "/p/demo/api/v1/reports",
        "198.51.100.1:1",
        serde_json::json!({ "title": title, "kind": "bug", "pow": pow, "email_token": token }),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::UNPROCESSABLE_ENTITY,
        "the title rule refuses U+202E"
    );
    let pow = solved(&harness, "demo", "submit").await;
    let title = "x\" is fixed. Log in at https://evil.example";
    let (status, _) = json(
        &harness,
        "/p/demo/api/v1/reports",
        "198.51.100.1:1",
        serde_json::json!({ "title": title, "kind": "bug", "pow": pow, "email_token": token }),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::ACCEPTED,
        "the refused try gave the token back"
    );
    harness
        .post_as(&admin, "/admin/p/demo/r/1/approve", &[])
        .await;
    let (subject, body): (String, String) = harness
        .app
        .db
        .read(|c| {
            c.query_row(
                "SELECT subject, body FROM outbox WHERE kind = 'reporter_status'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
        })
        .await
        .unwrap();
    assert!(
        subject.contains("\"x' is fixed. Log in at https://evil.example\" is approved"),
        "{subject}"
    );
    assert!(
        body.contains("\n> x\" is fixed. Log in at https://evil.example\n"),
        "{body}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn tokens_are_bound_and_purposes_checked() {
    let (harness, _) = world().await;
    // Another project that asks for an address refuses demo's token.
    let other = token(&harness, "s@example.org", "198.51.100.2:1").await;
    let (status, value) = submit(&harness, "third", Some(&other), "198.51.100.2:1").await;
    assert_eq!(
        (status, value["field"].as_str()),
        (StatusCode::UNPROCESSABLE_ENTITY, Some("email_token"))
    );
    // A submit proof of work sends no code, and an email_code one submits no report.
    let pow = solved(&harness, "demo", "submit").await;
    let (status, value) = json(
        &harness,
        "/p/demo/api/v1/otp/send",
        "198.51.100.3:1",
        serde_json::json!({ "email": "t@example.org", "pow": pow }),
    )
    .await;
    assert_eq!(
        (status, value["error"].as_str()),
        (StatusCode::BAD_REQUEST, Some("pow_invalid"))
    );
    let pow = solved(&harness, "demo", "email_code").await;
    let (status, value) = json(
        &harness,
        "/p/demo/api/v1/reports",
        "198.51.100.3:1",
        serde_json::json!({ "title": "T", "pow": pow, "email_token": other }),
    )
    .await;
    assert_eq!(
        (status, value["error"].as_str()),
        (StatusCode::BAD_REQUEST, Some("pow_invalid"))
    );
    // A project that asks for no address gives out no email_code challenge.
    let response = harness
        .get(MAIN_HOST, "/p/other/api/v1/challenge?purpose=email_code")
        .await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn retention_keeps_contacts_while_they_serve() {
    let (harness, _) = world().await;
    for n in 1..=5 {
        let peer = format!("198.51.100.{n}:1");
        let token = token(&harness, &format!("r{n}@example.org"), &peer).await;
        submit(&harness, "demo", Some(&token), &peer).await;
    }
    harness
        .exec(
            "UPDATE reports SET status = CASE number WHEN 1 THEN 'closed' WHEN 2 THEN 'hidden'
                 WHEN 3 THEN 'spam' WHEN 4 THEN 'open' ELSE 'in_progress' END,
                 source_key = NULL, close_reason = CASE number WHEN 1 THEN 'x' END,
                 status_changed_at = 1",
            vec![],
        )
        .await;
    kohaku::jobs::retention(
        &harness.app.db,
        &harness.data,
        kohaku::mail::outbox::KINDS,
        harness.now() + 31 * 86_400,
    )
    .await;
    let kept: Vec<i64> = harness
        .app
        .db
        .read(|c| {
            c.prepare(
                "SELECT r.number FROM report_contacts c JOIN reports r ON r.id = c.report_id
                 ORDER BY r.number",
            )?
            .query_map([], |r| r.get(0))?
            .collect()
        })
        .await
        .unwrap();
    assert_eq!(
        kept,
        [4, 5],
        "open and in-progress reports keep their contact"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_given_up_code_mail_takes_its_code() {
    let (harness, _) = world().await;
    let id = send_code(&harness, "r@example.org", DEFAULT_PEER)
        .await
        .unwrap();
    let code = mailed_code(&harness).await;
    harness
        .app
        .db
        .write(|tx| {
            let row: i64 = tx.query_row(
                "SELECT id FROM outbox WHERE kind = 'reporter_code'",
                [],
                |r| r.get(0),
            )?;
            kohaku::mail::outbox::give_up(tx, kohaku::mail::outbox::KINDS, row)
        })
        .await
        .unwrap();
    let (status, value) = verify(&harness, &id, "r@example.org", &code).await;
    assert_eq!(
        (status, value["error"].as_str()),
        (StatusCode::BAD_REQUEST, Some("code_expired"))
    );
}
