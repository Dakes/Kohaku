//! "Reports waiting" mail and opt-outs (notifications; users-and-invites: Grants and
//! project access; change notifications).

mod support;

use axum::body::Body;
use axum::http::StatusCode;
use kohaku::mail::outbox::{KINDS, Outcome, Pick, pick, record};
use kohaku::notifications::COALESCE_SECONDS;
use kohaku::reports::pow::{SUBMIT_DIFFICULTY, solve};
use kohaku::reports::{Kind, NewReport};
use support::*;

/// Project demo (id 1), the admin (id 1) and a maintainer granted demo (id 2).
async fn world() -> (Harness, TestAccount, TestAccount) {
    let harness = Harness::new();
    harness
        .exec(
            "INSERT INTO projects (id, slug, name, created_at) VALUES (1, 'demo', 'Demo', 1)",
            vec![],
        )
        .await;
    let admin = harness.account("admin@example.org", "admin", true).await;
    let maintainer = harness.account("m@example.org", "maintainer", false).await;
    harness
        .exec(
            "INSERT INTO project_members (user_id, project_id) VALUES (2, 1)",
            vec![],
        )
        .await;
    (harness, admin, maintainer)
}

/// Adds a pending report as a submission does, at `now`.
async fn arrive(harness: &Harness, now: i64, source: u8) {
    let (wakeup, urls) = (harness.app.outbox.clone(), harness.app.urls.clone());
    harness
        .app
        .db
        .write(move |tx| {
            let report = NewReport {
                kind: Kind::Bug,
                title: "T".to_owned(),
                body: String::new(),
            };
            kohaku::reports::insert(tx, 1, &[source; 32], &report, now).unwrap();
            kohaku::notifications::reports_waiting(tx, &wakeup, &urls, 1, now).unwrap();
            Ok::<_, rusqlite::Error>(())
        })
        .await
        .unwrap();
}

/// `(user_id, next_attempt_at, body)` of every unsent "reports waiting" row.
async fn unsent(harness: &Harness) -> Vec<(i64, i64, String)> {
    harness
        .app
        .db
        .read(|c| {
            c.prepare(
                "SELECT user_id, next_attempt_at, body FROM outbox
                 WHERE kind = 'notify_reports_waiting' AND outcome IS NULL ORDER BY user_id",
            )?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect()
        })
        .await
        .unwrap()
}

/// Delivers every row due at `now`, as the worker would, recording each as sent.
async fn deliver(harness: &Harness, now: i64) -> Vec<(String, String)> {
    let mut sent = Vec::new();
    loop {
        let picked = harness
            .app
            .db
            .write(move |tx| pick(tx, KINDS, now))
            .await
            .unwrap();
        let Pick::Due(row) = picked else {
            return sent;
        };
        let id = row.id;
        harness
            .app
            .db
            .write(move |tx| record(tx, KINDS, id, Outcome::Sent, now))
            .await
            .unwrap();
        sent.push((row.address, row.body));
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn spam_wave_becomes_one_mail() {
    let (harness, _, _) = world().await;
    let start = harness.now();
    // 500 reports in 5 minutes from 100 networks (5 each).
    let mut sent = Vec::new();
    for n in 0..500 {
        let at = start + n * 300 / 500;
        arrive(&harness, at, u8::try_from(n / 5 % 250).unwrap()).await;
        if n == 0 {
            sent.extend(deliver(&harness, at).await);
        }
    }
    assert_eq!(sent.len(), 2, "the first report mails both at once");
    assert!(sent.iter().all(|(_, body)| body.starts_with("1 report in")));
    let waiting = unsent(&harness).await;
    assert_eq!(waiting.len(), 2, "one unsent mail per recipient");
    for (_, due, body) in &waiting {
        assert_eq!(
            *due,
            start + COALESCE_SECONDS,
            "10 minutes after the last one"
        );
        assert!(body.starts_with("500 reports in"), "{body}");
    }
    assert!(
        deliver(&harness, start + COALESCE_SECONDS - 1)
            .await
            .is_empty()
    );
    let second = deliver(&harness, start + COALESCE_SECONDS).await;
    let recipients: Vec<&str> = second.iter().map(|(a, _)| a.as_str()).collect();
    assert_eq!(recipients, ["admin@example.org", "m@example.org"]);
    // Moderation frees a slot; the next report's mail waits another 10 minutes.
    harness
        .exec(
            "UPDATE reports SET status = 'spam', source_key = NULL WHERE number = 1",
            vec![],
        )
        .await;
    arrive(&harness, start + COALESCE_SECONDS + 1, 251).await;
    for (_, due, _) in unsent(&harness).await {
        assert_eq!(due, start + 2 * COALESCE_SECONDS);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn attacker_text_never_reaches_a_mailbox() {
    let (harness, _, _) = world().await;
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
    let title = "Your password expired, log in at https://evil.example";
    let body =
        serde_json::json!({ "title": title, "body": "Click https://evil.example/x", "pow": pow });
    let response = harness
        .send(
            request("POST", MAIN_HOST, "/p/demo/api/v1/reports")
                .header("content-type", "application/json")
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
        .await;
    assert_eq!(response.status(), StatusCode::ACCEPTED);
    let mail: Vec<String> = harness
        .app
        .db
        .read(|c| {
            c.prepare("SELECT subject || '\n' || body FROM outbox")?
                .query_map([], |r| r.get(0))?
                .collect()
        })
        .await
        .unwrap();
    assert_eq!(mail.len(), 2);
    for text in mail {
        for part in ["password", "expired", "evil", "Click"] {
            assert!(!text.contains(part), "{part} in {text}");
        }
        assert!(text.contains("\"Demo\"") && text.contains("/admin/p/demo?status=pending"));
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn recipients_are_enabled_granted_and_opted_in() {
    let (harness, _, _) = world().await;
    let disabled = harness.account("d@example.org", "maintainer", false).await;
    harness.account("u@example.org", "maintainer", false).await;
    harness
        .exec(
            "INSERT INTO project_members (user_id, project_id) VALUES (?1, 1)",
            vec![disabled.id.into()],
        )
        .await;
    harness
        .exec(
            "UPDATE users SET disabled = 1 WHERE id = ?1",
            vec![disabled.id.into()],
        )
        .await;
    // Set up but never finished: no password.
    harness
        .exec(
            "INSERT INTO users (email, role, created_at) VALUES ('p@example.org', 'maintainer', 1)",
            vec![],
        )
        .await;
    harness
        .exec(
            "INSERT INTO project_members (user_id, project_id)
             SELECT id, 1 FROM users WHERE email = 'p@example.org'",
            vec![],
        )
        .await;
    arrive(&harness, harness.now(), 1).await;
    let users: Vec<i64> = unsent(&harness).await.into_iter().map(|r| r.0).collect();
    assert_eq!(users, [1, 2]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn opt_out_while_a_mail_waits() {
    let (harness, _, maintainer) = world().await;
    let browser = harness.sign_in(&maintainer).await;
    arrive(&harness, harness.now(), 1).await;
    assert_eq!(unsent(&harness).await.len(), 2);
    let page = body_text(harness.get_as(&browser, "/admin/account").await).await;
    assert!(
        page.contains(r#"name="project" value="1" checked"#),
        "{page}"
    );
    // Nothing checked: demo off.
    let response = harness
        .post_as(&browser, "/admin/account/notifications", &[])
        .await;
    assert_eq!(response.status(), StatusCode::OK);
    let users: Vec<i64> = unsent(&harness).await.into_iter().map(|r| r.0).collect();
    assert_eq!(users, [1], "the maintainer's waiting mail is gone");
    arrive(&harness, harness.now(), 2).await;
    let users: Vec<i64> = unsent(&harness).await.into_iter().map(|r| r.0).collect();
    assert_eq!(users, [1], "none queued while off");
    // Saving the same state again records nothing; switching on records once.
    harness
        .post_as(&browser, "/admin/account/notifications", &[])
        .await;
    harness
        .post_as(
            &browser,
            "/admin/account/notifications",
            &[("project", "1")],
        )
        .await;
    arrive(&harness, harness.now(), 3).await;
    assert_eq!(unsent(&harness).await.len(), 2);
    assert_eq!(
        harness
            .count("SELECT count(*) FROM audit_log WHERE action = 'user.notify' AND target_id = 2")
            .await,
        2
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn revoked_grants_and_deleted_projects_take_their_mail() {
    let (harness, admin, maintainer) = world().await;
    let admin_browser = harness.sign_in(&admin).await;
    arrive(&harness, harness.now(), 1).await;
    let response = harness
        .post_as(
            &admin_browser,
            &format!("/admin/users/{}/grants", maintainer.id),
            &[],
        )
        .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    let users: Vec<i64> = unsent(&harness).await.into_iter().map(|r| r.0).collect();
    assert_eq!(users, [1]);
    harness
        .exec("DELETE FROM projects WHERE id = 1", vec![])
        .await;
    assert_eq!(
        harness
            .count("SELECT count(*) FROM outbox WHERE outcome IS NULL")
            .await,
        0
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_report_during_sending_gets_its_own_mail() {
    let (harness, _, _) = world().await;
    let now = harness.now();
    arrive(&harness, now, 1).await;
    // The worker picks both rows; a report arrives before the first is recorded sent.
    let picked = harness
        .app
        .db
        .write(move |tx| pick(tx, KINDS, now))
        .await
        .unwrap();
    let Pick::Due(row) = picked else {
        panic!("a row is due");
    };
    arrive(&harness, now + 1, 2).await;
    let id = row.id;
    harness
        .app
        .db
        .write(move |tx| record(tx, KINDS, id, Outcome::Sent, now + 2))
        .await
        .unwrap();
    assert!(row.body.starts_with("1 report in"));
    let waiting = unsent(&harness).await;
    let for_recipient: Vec<_> = waiting.iter().filter(|r| r.0 == 1).collect();
    assert_eq!(for_recipient.len(), 1, "{waiting:?}");
    assert_eq!(for_recipient[0].1, now + 2 + COALESCE_SECONDS);
    assert!(for_recipient[0].2.starts_with("2 reports in"));
    // A failed attempt records no send time.
    let before = harness.count("SELECT count(*) FROM notify_sent").await;
    let now2 = now;
    let picked = harness
        .app
        .db
        .write(move |tx| pick(tx, KINDS, now2))
        .await
        .unwrap();
    let Pick::Due(row) = picked else {
        panic!("the other recipient's row is due");
    };
    let id = row.id;
    harness
        .app
        .db
        .write(move |tx| {
            record(
                tx,
                KINDS,
                id,
                Outcome::Failed(kohaku::mail::Failure {
                    class: kohaku::mail::FailureClass::Connection,
                    code: None,
                }),
                now2 + 3,
            )
        })
        .await
        .unwrap();
    assert_eq!(
        harness.count("SELECT count(*) FROM notify_sent").await,
        before
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn opted_out_admin_regrants_and_disabled_accounts() {
    let (harness, admin, maintainer) = world().await;
    let admin_browser = harness.sign_in(&admin).await;
    harness
        .post_as(&admin_browser, "/admin/account/notifications", &[])
        .await;
    arrive(&harness, harness.now(), 1).await;
    let users: Vec<i64> = unsent(&harness).await.into_iter().map(|r| r.0).collect();
    assert_eq!(users, [2], "the admin opted out");
    // A revoked and re-granted maintainer starts with mail on again.
    harness
        .exec(
            "INSERT INTO notify_optouts (user_id, project_id) VALUES (2, 1)",
            vec![],
        )
        .await;
    let path = format!("/admin/users/{}/grants", maintainer.id);
    harness.post_as(&admin_browser, &path, &[]).await;
    assert_eq!(
        harness
            .count("SELECT count(*) FROM notify_optouts WHERE user_id = 2")
            .await,
        0
    );
    harness
        .post_as(&admin_browser, &path, &[("project", "1")])
        .await;
    arrive(&harness, harness.now(), 2).await;
    let users: Vec<i64> = unsent(&harness).await.into_iter().map(|r| r.0).collect();
    assert_eq!(users, [2]);
    // Disabling gives the waiting mail up.
    harness
        .post_as(
            &admin_browser,
            &format!("/admin/users/{}/disable", maintainer.id),
            &[],
        )
        .await;
    assert!(unsent(&harness).await.is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_form_queues_mail_too() {
    let (harness, _, _) = world().await;
    let page = body_text(harness.get(MAIN_HOST, "/p/demo/new").await).await;
    let at = page.find("data-challenge=\"").unwrap() + 16;
    let challenge = &page[at..at + page[at..].find('"').unwrap()];
    let pow = solve(challenge, SUBMIT_DIFFICULTY);
    let response = harness
        .send(form_request(
            "/p/demo/new",
            &Browser::new(),
            &[("title", "T"), ("pow", &pow)],
        ))
        .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(unsent(&harness).await.len(), 2);
}
