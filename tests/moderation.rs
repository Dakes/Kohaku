//! Moderation: transitions, maintainer pages and actions, visibility, public pages and the
//! read API (moderation; audit-log; data-storage: Retention job; change moderation).

mod support;

use axum::http::StatusCode;
use kohaku::audit::Actor;
use kohaku::auth::Role;
use kohaku::reports::moderate::{self, ActionError, Status, Transition};
use rusqlite::types::Value;
use support::*;

const PROJECT_HOST: &str = "bugs.example.net";

/// Projects a (id 1) and b (id 2), an admin and a maintainer granted only a.
struct World {
    harness: Harness,
    admin: Browser,
    maintainer: Browser,
}

async fn world() -> World {
    let harness = Harness::new();
    harness
        .exec(
            "INSERT INTO projects (id, slug, name, created_at) VALUES
                 (1, 'a', 'Project A', 1), (2, 'b', 'Project B', 1)",
            vec![],
        )
        .await;
    let admin = harness.account("admin@example.org", "admin", true).await;
    let admin = harness.sign_in(&admin).await;
    let maintainer = harness.account("m@example.org", "maintainer", false).await;
    harness
        .exec(
            "INSERT INTO project_members (user_id, project_id) VALUES (?1, 1)",
            vec![maintainer.id.into()],
        )
        .await;
    let maintainer = harness.sign_in(&maintainer).await;
    World {
        harness,
        admin,
        maintainer,
    }
}

/// Inserts report `number` of `project` with `status`, `kind` and a source key byte.
async fn report(
    harness: &Harness,
    project: i64,
    number: i64,
    status: &str,
    kind: &str,
    source: u8,
) {
    let source = (status == "pending").then(|| vec![source; 32]);
    harness
        .exec(
            "INSERT INTO reports (project_id, number, kind, title, body, status, source_key,
                 status_changed_at, created_at, updated_at)
             VALUES (?1, ?2, ?3, 'Report ' || ?2, 'See [the docs](https://docs.example/x)',
                 ?4, ?5, ?2, ?2, ?2)",
            vec![
                project.into(),
                number.into(),
                kind.to_owned().into(),
                status.to_owned().into(),
                source.map_or(Value::Null, Value::Blob),
            ],
        )
        .await;
    harness
        .exec(
            "UPDATE projects SET next_number = max(next_number, ?2 + 1) WHERE id = ?1",
            vec![project.into(), number.into()],
        )
        .await;
}

async fn status_of(harness: &Harness, project: i64, number: i64) -> Option<String> {
    harness
        .app
        .db
        .read(move |c| {
            use rusqlite::OptionalExtension;
            c.query_row(
                "SELECT status FROM reports WHERE project_id = ?1 AND number = ?2",
                [project, number],
                |r| r.get(0),
            )
            .optional()
        })
        .await
        .unwrap()
}

async fn audit(harness: &Harness) -> Vec<String> {
    harness
        .app
        .db
        .read(|c| {
            c.prepare(
                "SELECT actor_label || ' ' || action || ' ' || target_type || ' '
                     || coalesce(target_id, '-')
                 FROM audit_log ORDER BY id",
            )?
            .query_map([], |r| r.get(0))?
            .collect()
        })
        .await
        .unwrap()
}

fn mailing(harness: &Harness) -> moderate::Mailing {
    moderate::Mailing {
        wakeup: harness.app.outbox.clone(),
        urls: harness.app.urls.clone(),
    }
}

fn actor() -> Actor {
    Actor::User {
        id: 1,
        role: Role::Admin,
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn every_row_of_the_transition_table() {
    let w = world().await;
    let transitions = [
        Transition::Approve,
        Transition::Reject,
        Transition::Move(Status::Open, None),
        Transition::Move(Status::InProgress, None),
        Transition::Move(Status::Fixed, None),
        Transition::Move(Status::Closed, Some("Duplicate".to_owned())),
        Transition::Hide,
        Transition::Unhide,
    ];
    use Status::*;
    let allowed = |from: Status, t: &Transition| -> Option<Status> {
        match (from, t) {
            (Pending, Transition::Approve) => Some(Open),
            (Pending, Transition::Reject) => Some(Spam),
            (InProgress | Fixed | Closed, Transition::Move(Open, _)) => Some(Open),
            (Open, Transition::Move(InProgress, _)) => Some(InProgress),
            (Open | InProgress, Transition::Move(Fixed, _)) => Some(Fixed),
            (Open | InProgress, Transition::Move(Closed, _)) => Some(Closed),
            (Hidden, Transition::Hide) => None,
            (_, Transition::Hide) => Some(Hidden),
            (Hidden, Transition::Unhide) => Some(Open),
            _ => None,
        }
    };
    let mut number = 0;
    for &from in Status::ALL {
        for t in &transitions {
            number += 1;
            report(&w.harness, 1, number, from.as_str(), "bug", 1).await;
            let t2 = t.clone();
            let m = mailing(&w.harness);
            let result = w
                .harness
                .app
                .db
                .write(move |tx| {
                    Ok::<_, rusqlite::Error>(moderate::transition(
                        tx,
                        &m,
                        1,
                        number,
                        &t2,
                        actor(),
                        5,
                    ))
                })
                .await
                .unwrap();
            let now = status_of(&w.harness, 1, number).await.unwrap();
            match allowed(from, t) {
                Some(to) => {
                    assert!(result.is_ok(), "{from:?} {t:?}: {result:?}");
                    assert_eq!(now, to.as_str(), "{from:?} {t:?}");
                }
                None => {
                    assert!(
                        matches!(result, Err(ActionError::Conflict)),
                        "{from:?} {t:?}"
                    );
                    assert_eq!(now, from.as_str(), "{from:?} {t:?}: unchanged");
                }
            }
        }
    }
    // Leaving pending clears the source key; only pending reports keep one.
    assert_eq!(
        w.harness
            .count(
                "SELECT count(*) FROM reports WHERE source_key IS NOT NULL AND status != 'pending'"
            )
            .await,
        0
    );
    // A missing report is 404, not 409.
    let m = mailing(&w.harness);
    let missing = w
        .harness
        .app
        .db
        .write(move |tx| {
            Ok::<_, rusqlite::Error>(moderate::transition(
                tx,
                &m,
                1,
                9999,
                &Transition::Approve,
                actor(),
                5,
            ))
        })
        .await
        .unwrap();
    assert!(matches!(missing, Err(ActionError::NotFound)));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn stale_or_forged_transitions() {
    let w = world().await;
    report(&w.harness, 1, 1, "pending", "bug", 1).await;
    let (approve, reject) = tokio::join!(
        w.harness
            .post_as(&w.maintainer, "/admin/p/a/r/1/approve", &[]),
        w.harness.post_as(&w.admin, "/admin/p/a/r/1/reject", &[])
    );
    let mut statuses = [approve.status(), reject.status()];
    statuses.sort();
    assert_eq!(statuses, [StatusCode::SEE_OTHER, StatusCode::CONFLICT]);
    report(&w.harness, 1, 2, "fixed", "bug", 1).await;
    let forged = w
        .harness
        .post_as(
            &w.maintainer,
            "/admin/p/a/r/2/status",
            &[("to", "in_progress")],
        )
        .await;
    assert_eq!(forged.status(), StatusCode::CONFLICT);
    assert_eq!(status_of(&w.harness, 1, 2).await.unwrap(), "fixed");
    let bogus = w
        .harness
        .post_as(&w.maintainer, "/admin/p/a/r/2/status", &[("to", "pending")])
        .await;
    assert_eq!(bogus.status(), StatusCode::CONFLICT);
    assert_eq!(audit(&w.harness).await.len(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn close_reasons_and_unhiding() {
    let w = world().await;
    report(&w.harness, 1, 1, "open", "bug", 1).await;
    for reason in ["", "   ", "a\nb"] {
        let response = w
            .harness
            .post_as(
                &w.maintainer,
                "/admin/p/a/r/1/status",
                &[("to", "closed"), ("reason", reason)],
            )
            .await;
        assert_eq!(
            response.status(),
            StatusCode::UNPROCESSABLE_ENTITY,
            "{reason:?}"
        );
    }
    let long = "x".repeat(201);
    let response = w
        .harness
        .post_as(
            &w.maintainer,
            "/admin/p/a/r/1/status",
            &[("to", "closed"), ("reason", &long)],
        )
        .await;
    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    w.harness
        .post_as(
            &w.maintainer,
            "/admin/p/a/r/1/status",
            &[("to", "closed"), ("reason", "Won't fix")],
        )
        .await;
    let page = body_text(w.harness.get(MAIN_HOST, "/p/a/r/1").await).await;
    assert!(
        page.contains("Closed:</strong> Won&#39;t fix")
            || page.contains("Closed:</strong> Won&#x27;t fix"),
        "{page}"
    );
    w.harness
        .post_as(&w.maintainer, "/admin/p/a/r/1/status", &[("to", "open")])
        .await;
    assert_eq!(
        w.harness
            .count("SELECT count(*) FROM reports WHERE close_reason IS NOT NULL")
            .await,
        0,
        "reopening clears the reason"
    );
    // Hidden straight from pending, then unhidden: that is its approval.
    report(&w.harness, 1, 2, "pending", "bug", 1).await;
    w.harness
        .post_as(&w.maintainer, "/admin/p/a/r/2/status", &[("to", "hidden")])
        .await;
    w.harness
        .post_as(&w.maintainer, "/admin/p/a/r/2/status", &[("to", "unhide")])
        .await;
    assert_eq!(status_of(&w.harness, 1, 2).await.unwrap(), "open");
    assert_eq!(
        w.harness
            .count("SELECT count(*) FROM reports WHERE number = 2 AND approved_at IS NOT NULL")
            .await,
        1
    );
    let entries = audit(&w.harness).await;
    assert_eq!(
        &entries[entries.len() - 2..],
        [
            "maintainer report.status report 2",
            "maintainer report.approve report 2"
        ]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn maintainer_reaches_into_another_project() {
    let w = world().await;
    report(&w.harness, 2, 5, "pending", "bug", 1).await;
    let response = w
        .harness
        .post_as(&w.maintainer, "/admin/p/a/r/5/approve", &[])
        .await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    assert_eq!(status_of(&w.harness, 2, 5).await.unwrap(), "pending");
    for path in ["/admin/p/b/r/5", "/admin/p/b", "/admin/p/a/r/5"] {
        let response = w.harness.get_as(&w.maintainer, path).await;
        assert_eq!(response.status(), StatusCode::NOT_FOUND, "{path}");
    }
    let admin = w.harness.get_as(&w.admin, "/admin/p/b/r/5").await;
    assert_eq!(admin.status(), StatusCode::OK);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn maintainer_pages_counts_and_inert_links() {
    let w = world().await;
    report(&w.harness, 1, 1, "pending", "bug", 1).await;
    report(&w.harness, 1, 2, "pending", "bug", 1).await;
    report(&w.harness, 1, 3, "open", "bug", 1).await;
    report(&w.harness, 1, 4, "in_progress", "bug", 1).await;
    let home = body_text(w.harness.get_as(&w.maintainer, "/admin").await).await;
    assert!(
        home.contains("<strong>2</strong><span>Pending</span>")
            && home.contains("<strong>1</strong><span>Open</span>")
            && home.contains("<strong>1</strong><span>In progress</span>"),
        "{home}"
    );
    let list = body_text(
        w.harness
            .get_as(&w.maintainer, "/admin/p/a?status=pending")
            .await,
    )
    .await;
    assert!(
        list.contains("Pending <span class=\"count\">2</span>")
            && list.contains("#2</span> Report 2"),
        "{list}"
    );
    let pending = body_text(w.harness.get_as(&w.maintainer, "/admin/p/a/r/1").await).await;
    assert!(
        pending.contains("the docs (https://docs.example/x)"),
        "{pending}"
    );
    assert!(!pending.contains("href=\"https://docs.example/x\""));
    assert!(pending.contains("2 pending from this network"));
    let open = body_text(w.harness.get_as(&w.maintainer, "/admin/p/a/r/3").await).await;
    assert!(open.contains("href=\"https://docs.example/x\""));
    assert_eq!(
        w.harness
            .get_as(&w.maintainer, "/admin/p/a?status=nope")
            .await
            .status(),
        StatusCode::BAD_REQUEST
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn edits_kinds_and_notes_are_audited() {
    let w = world().await;
    report(&w.harness, 1, 1, "open", "bug", 1).await;
    let m = &w.maintainer;
    let h = &w.harness;
    let edit = h
        .post_as(
            m,
            "/admin/p/a/r/1/edit",
            &[("title", "Better title"), ("body", "New *body*")],
        )
        .await;
    assert_eq!(edit.status(), StatusCode::SEE_OTHER);
    // The same again records nothing; a bad title is refused.
    h.post_as(
        m,
        "/admin/p/a/r/1/edit",
        &[("title", "Better title"), ("body", "New *body*")],
    )
    .await;
    let bad = h
        .post_as(
            m,
            "/admin/p/a/r/1/edit",
            &[("title", "a\u{202E}b"), ("body", "")],
        )
        .await;
    assert_eq!(bad.status(), StatusCode::UNPROCESSABLE_ENTITY);
    // Feature only while the project takes feature requests.
    let refused = h
        .post_as(m, "/admin/p/a/r/1/kind", &[("kind", "feature")])
        .await;
    assert_eq!(refused.status(), StatusCode::UNPROCESSABLE_ENTITY);
    h.exec(
        "UPDATE projects SET features_enabled = 1 WHERE id = 1",
        vec![],
    )
    .await;
    let kind = h
        .post_as(m, "/admin/p/a/r/1/kind", &[("kind", "feature")])
        .await;
    assert_eq!(kind.status(), StatusCode::SEE_OTHER);
    let note = h
        .post_as(m, "/admin/p/a/r/1/notes", &[("body", "Looking into it")])
        .await;
    assert_eq!(note.status(), StatusCode::SEE_OTHER);
    let empty = h
        .post_as(m, "/admin/p/a/r/1/notes", &[("body", "  ")])
        .await;
    assert_eq!(empty.status(), StatusCode::UNPROCESSABLE_ENTITY);
    h.post_as(
        m,
        "/admin/p/a/r/1/notes/1/edit",
        &[("body", "Fixed in 1.2")],
    )
    .await;
    // A note of another report is not reachable through this one.
    report(h, 1, 2, "open", "bug", 1).await;
    let wrong = h.post_as(m, "/admin/p/a/r/2/notes/1/delete", &[]).await;
    assert_eq!(wrong.status(), StatusCode::NOT_FOUND);
    let public = body_text(h.get(MAIN_HOST, "/p/a/r/1").await).await;
    assert!(public.contains("Fixed in 1.2") && !public.contains("m@example.org"));
    h.post_as(m, "/admin/p/a/r/1/notes/1/delete", &[]).await;
    let actions: Vec<String> = audit(h)
        .await
        .into_iter()
        .map(|e| e.split(' ').nth(1).unwrap().to_owned())
        .collect();
    assert_eq!(
        actions,
        [
            "report.edit",
            "report.kind",
            "note.create",
            "note.edit",
            "note.delete"
        ]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn bulk_reject_by_source() {
    let w = world().await;
    for n in 1..=40 {
        report(&w.harness, 1, n, "pending", "bug", 7).await;
    }
    for n in 41..=43 {
        report(&w.harness, 1, n, "pending", "bug", u8::try_from(n).unwrap()).await;
    }
    let confirm = w
        .harness
        .get_as(&w.maintainer, "/admin/p/a/bulk?action=source&n=12")
        .await;
    let page = body_text(confirm).await;
    assert!(page.contains("<strong>40</strong>"), "{page}");
    let response = w
        .harness
        .post_as(
            &w.maintainer,
            "/admin/p/a/bulk",
            &[("action", "source"), ("n", "12")],
        )
        .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(
        w.harness
            .count("SELECT count(*) FROM reports WHERE status = 'spam'")
            .await,
        40
    );
    assert_eq!(
        w.harness
            .count("SELECT count(*) FROM reports WHERE status = 'pending'")
            .await,
        3
    );
    assert_eq!(
        w.harness
            .count("SELECT count(*) FROM audit_log WHERE action = 'report.reject'")
            .await,
        40
    );
    // Selected numbers, and a crafted selection.
    let response = w
        .harness
        .post_as(
            &w.maintainer,
            "/admin/p/a/bulk",
            &[("action", "selected"), ("n", "41"), ("n", "42")],
        )
        .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(status_of(&w.harness, 1, 43).await.unwrap(), "pending");
    for fields in [
        vec![("action", "selected")],
        vec![("action", "source")],
        vec![("action", "all"), ("n", "1")],
        vec![("action", "selected"), ("n", "1,2")],
        vec![("action", "nope")],
    ] {
        let response = w
            .harness
            .post_as(&w.maintainer, "/admin/p/a/bulk", &fields)
            .await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{fields:?}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn bulk_rejection_is_capped() {
    let w = world().await;
    w.harness
        .exec(
            "WITH RECURSIVE n(v) AS (SELECT 1 UNION ALL SELECT v + 1 FROM n WHERE v < 1005)
             INSERT INTO reports (project_id, number, kind, title, body, status, source_key,
                 status_changed_at, created_at, updated_at)
             SELECT 1, v, 'bug', 't', '', 'pending', zeroblob(32), 1, 1, 1 FROM n",
            vec![],
        )
        .await;
    let page = body_text(
        w.harness
            .get_as(&w.admin, "/admin/p/a/bulk?action=all")
            .await,
    )
    .await;
    assert!(
        page.contains("<strong>1005</strong>") && page.contains("first 1000"),
        "{page}"
    );
    w.harness
        .post_as(&w.admin, "/admin/p/a/bulk", &[("action", "all")])
        .await;
    assert_eq!(
        w.harness
            .count("SELECT count(*) FROM reports WHERE status = 'pending'")
            .await,
        5
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn maintainer_cannot_hard_delete() {
    let w = world().await;
    report(&w.harness, 1, 1, "open", "bug", 1).await;
    w.harness
        .exec(
            "INSERT INTO report_notes (report_id, body, created_at, updated_at)
             SELECT id, 'n', 1, 1 FROM reports",
            vec![],
        )
        .await;
    let response = w
        .harness
        .post_as(
            &w.maintainer,
            "/admin/p/a/r/1/delete",
            &[("confirm", "yes")],
        )
        .await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    assert!(status_of(&w.harness, 1, 1).await.is_some());
    let unconfirmed = w
        .harness
        .post_as(&w.admin, "/admin/p/a/r/1/delete", &[])
        .await;
    assert_eq!(unconfirmed.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let response = w
        .harness
        .post_as(&w.admin, "/admin/p/a/r/1/delete", &[("confirm", "yes")])
        .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert!(status_of(&w.harness, 1, 1).await.is_none());
    assert_eq!(
        w.harness.count("SELECT count(*) FROM report_notes").await,
        0
    );
    assert_eq!(
        audit(&w.harness).await.last().unwrap(),
        "admin report.delete report 1"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn spam_is_purged() {
    let w = world().await;
    report(&w.harness, 1, 1, "pending", "bug", 1).await;
    report(&w.harness, 1, 2, "hidden", "bug", 1).await;
    w.harness
        .post_as(&w.maintainer, "/admin/p/a/r/1/reject", &[])
        .await;
    let now = w.harness.now();
    kohaku::jobs::retention(
        &w.harness.app.db,
        &w.harness.data,
        kohaku::mail::outbox::KINDS,
        now + 29 * 86_400,
    )
    .await;
    assert!(status_of(&w.harness, 1, 1).await.is_some());
    kohaku::jobs::retention(
        &w.harness.app.db,
        &w.harness.data,
        kohaku::mail::outbox::KINDS,
        now + 30 * 86_400,
    )
    .await;
    assert!(status_of(&w.harness, 1, 1).await.is_none());
    assert!(
        status_of(&w.harness, 1, 2).await.is_some(),
        "hidden is never purged"
    );
    // The number is not reused.
    assert_eq!(
        w.harness
            .count("SELECT next_number FROM projects WHERE id = 1")
            .await,
        3
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn public_labels_and_tabs() {
    let w = world().await;
    report(&w.harness, 1, 1, "fixed", "bug", 1).await;
    report(&w.harness, 1, 2, "open", "bug", 1).await;
    // Bugs only: no kind labels, the tab says "Fixed".
    let list = body_text(w.harness.get(MAIN_HOST, "/p/a/?status=fixed").await).await;
    assert!(
        list.contains(">Fixed<") && !list.contains("Fixed / Implemented"),
        "{list}"
    );
    assert!(!list.contains("kind-bug"));
    // A public feature request turns the labels on, and a fixed one is "Implemented".
    report(&w.harness, 1, 3, "fixed", "feature", 1).await;
    let list = body_text(w.harness.get(MAIN_HOST, "/p/a/?status=fixed").await).await;
    assert!(list.contains("Fixed / Implemented"));
    assert!(list.contains("kind-feature") && list.contains("kind-bug"));
    let row = &list[list.find(">#3<").unwrap()..];
    let row = &row[..row.find("</li>").unwrap()];
    assert!(
        row.contains("status-fixed\">Implemented</span>") && row.contains("kind-feature"),
        "{row}"
    );
    assert!(list.contains("status-fixed\">Fixed</span>"));
    let features = body_text(
        w.harness
            .get(MAIN_HOST, "/p/a/?status=fixed&kind=feature")
            .await,
    )
    .await;
    assert!(features.contains(">#3<") && !features.contains(">#1<"));
    // The board is the default and shows every public column; the Open tab only open.
    let board = body_text(w.harness.get(MAIN_HOST, "/p/a").await).await;
    assert!(board.contains("#2</span> Report 2") && board.contains(">#1<"));
    let open = body_text(w.harness.get(MAIN_HOST, "/p/a/?status=open").await).await;
    assert!(open.contains("#2</span> Report 2") && !open.contains(">#1<"));
    // An empty project with feature requests on also shows the labels.
    w.harness
        .exec(
            "UPDATE projects SET features_enabled = 1 WHERE id = 2",
            vec![],
        )
        .await;
    let b = body_text(w.harness.get(MAIN_HOST, "/p/b/?status=fixed").await).await;
    assert!(b.contains("Fixed / Implemented"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn paging_while_reports_change() {
    let w = world().await;
    w.harness
        .exec(
            "WITH RECURSIVE n(v) AS (SELECT 1 UNION ALL SELECT v + 1 FROM n WHERE v < 120)
             INSERT INTO reports (project_id, number, kind, title, body, status,
                 status_changed_at, created_at, updated_at)
             SELECT 1, v, 'bug', 'Report ' || v, '', 'open', v, v, v FROM n",
            vec![],
        )
        .await;
    let page = |cursor: Option<String>| {
        let path = match cursor {
            Some(cursor) => format!("/p/a/api/v1/reports?cursor={cursor}"),
            None => "/p/a/api/v1/reports".to_owned(),
        };
        let harness = &w.harness;
        async move {
            let json: serde_json::Value =
                serde_json::from_str(&body_text(harness.get(MAIN_HOST, &path).await).await)
                    .unwrap();
            let numbers: Vec<i64> = json["items"]
                .as_array()
                .unwrap()
                .iter()
                .map(|i| i["number"].as_i64().unwrap())
                .collect();
            (numbers, json["next"].as_str().map(str::to_owned))
        }
    };
    let (first, next) = page(None).await;
    assert_eq!(first.len(), 50);
    // Meanwhile: 3 new reports approved, 2 listed ones fixed (one seen, one not yet).
    for n in 121..=123 {
        report(&w.harness, 1, n, "pending", "bug", 1).await;
        w.harness
            .post_as(&w.maintainer, &format!("/admin/p/a/r/{n}/approve"), &[])
            .await;
    }
    for n in [100, 40] {
        w.harness
            .post_as(
                &w.maintainer,
                &format!("/admin/p/a/r/{n}/status"),
                &[("to", "fixed")],
            )
            .await;
    }
    let (second, next) = page(next).await;
    let (third, next) = page(next).await;
    assert!(next.is_none());
    let mut seen = first.clone();
    seen.extend(&second);
    seen.extend(&third);
    let unique: std::collections::BTreeSet<i64> = seen.iter().copied().collect();
    assert_eq!(unique.len(), seen.len(), "no report twice");
    for n in 1..=120 {
        if n != 40 && n != 100 {
            assert!(unique.contains(&n), "#{n} stayed open and was not skipped");
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn attacker_sends_crafted_list_parameters() {
    let w = world().await;
    report(&w.harness, 1, 1, "pending", "bug", 1).await;
    let long = format!("/p/a/api/v1/reports?cursor={}", "A".repeat(10_240));
    for path in [
        "/p/a/api/v1/reports?cursor=%00%ff",
        long.as_str(),
        "/p/a/api/v1/reports?status=pending",
        "/p/a/api/v1/reports?status=spam",
        "/p/a/api/v1/reports?kind=secret",
    ] {
        let response = w.harness.get(MAIN_HOST, path).await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{path}");
        assert!(!body_text(response).await.contains("Report 1"));
    }
    for path in [
        "/p/a/?status=pending",
        "/p/a/?cursor=x",
        "/p/a/?kind=secret",
    ] {
        assert_eq!(
            w.harness.get(MAIN_HOST, path).await.status(),
            StatusCode::BAD_REQUEST,
            "{path}"
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn attacker_probes_private_reports() {
    let w = world().await;
    report(&w.harness, 1, 1, "pending", "bug", 1).await;
    report(&w.harness, 1, 2, "spam", "bug", 1).await;
    report(&w.harness, 1, 3, "hidden", "bug", 1).await;
    report(&w.harness, 1, 5, "open", "bug", 1).await;
    for prefix in ["/p/a/r/", "/p/a/api/v1/reports/"] {
        let mut bodies = std::collections::BTreeSet::new();
        for number in [1, 2, 3, 4] {
            let response = w.harness.get(MAIN_HOST, &format!("{prefix}{number}")).await;
            assert_eq!(response.status(), StatusCode::NOT_FOUND, "{prefix}{number}");
            bodies.insert(body_text(response).await);
        }
        assert_eq!(bodies.len(), 1, "{prefix}");
    }
    for tab in ["open", "in_progress", "closed", "fixed"] {
        let list = body_text(
            w.harness
                .get(MAIN_HOST, &format!("/p/a/api/v1/reports?status={tab}"))
                .await,
        )
        .await;
        for private in ["Report 1", "Report 2", "Report 3"] {
            assert!(!list.contains(private), "{tab}: {list}");
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_read_api_fields() {
    let w = world().await;
    report(&w.harness, 1, 1, "closed", "bug", 1).await;
    w.harness
        .exec(
            "UPDATE reports SET close_reason = 'Duplicate' WHERE number = 1",
            vec![],
        )
        .await;
    w.harness
        .exec(
            "INSERT INTO report_notes (report_id, body, created_at, updated_at)
             SELECT id, 'A **note**', 60, 60 FROM reports",
            vec![],
        )
        .await;
    let response = w.harness.get(MAIN_HOST, "/p/a/api/v1/reports/1").await;
    assert_eq!(
        header_values(&response, "access-control-allow-origin"),
        ["*"]
    );
    let json: serde_json::Value = serde_json::from_str(&body_text(response).await).unwrap();
    assert_eq!(
        json,
        serde_json::json!({
            "number": 1,
            "kind": "bug",
            "title": "Report 1",
            "status": "closed",
            "close_reason": "Duplicate",
            "plus_one_count": 0,
            "created_at": "1970-01-01T00:00:01Z",
            "status_changed_at": "1970-01-01T00:00:01Z",
            "url": "https://kohaku.example.org/p/a/r/1",
            "body": "See [the docs](https://docs.example/x)",
            "body_html": "<p>See <a href=\"https://docs.example/x\" rel=\"nofollow noopener noreferrer ugc\">the docs</a></p>\n",
            "notes": [{
                "body": "A **note**",
                "body_html": "<p>A <strong>note</strong></p>\n",
                "created_at": "1970-01-01T00:01:00Z",
            }],
            "screenshots": [],
        })
    );
    // +1 off: its count is null. A custom domain moves the URL and the page there.
    w.harness
        .exec(
            "UPDATE projects SET plus_one_enabled = 0, public_host = 'bugs.example.net' WHERE id = 1",
            vec![],
        )
        .await;
    kohaku::routing::hosts::refresh(&w.harness.app)
        .await
        .unwrap();
    let json: serde_json::Value = serde_json::from_str(
        &body_text(
            w.harness
                .get(PROJECT_HOST, "/api/v1/reports?status=closed")
                .await,
        )
        .await,
    )
    .unwrap();
    assert_eq!(json["items"][0]["plus_one_count"], serde_json::Value::Null);
    assert_eq!(json["items"][0]["url"], "https://bugs.example.net/r/1");
    assert_eq!(json["next"], serde_json::Value::Null);
    let redirect = w.harness.get(MAIN_HOST, "/p/a/r/1").await;
    assert_eq!(redirect.status(), StatusCode::PERMANENT_REDIRECT);
    let api = w.harness.get(MAIN_HOST, "/p/a/api/v1/reports/1").await;
    assert_eq!(api.status(), StatusCode::OK, "the API is never redirected");
    let page = body_text(w.harness.get(PROJECT_HOST, "/r/1").await).await;
    assert!(page.contains("Report 1") && page.contains("<strong>note</strong>"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_views_expose_only_public_rows_and_columns() {
    let w = world().await;
    for (n, status) in Status::ALL.iter().enumerate() {
        report(
            &w.harness,
            1,
            i64::try_from(n).unwrap() + 1,
            status.as_str(),
            "bug",
            1,
        )
        .await;
    }
    let (statuses, columns) = w
        .harness
        .app
        .db
        .read(|c| {
            let statuses: Vec<String> = c
                .prepare("SELECT status FROM public_reports ORDER BY status")?
                .query_map([], |r| r.get(0))?
                .collect::<rusqlite::Result<_>>()?;
            let columns: Vec<String> = c
                .prepare("SELECT name FROM pragma_table_info('public_reports')")?
                .query_map([], |r| r.get(0))?
                .collect::<rusqlite::Result<_>>()?;
            Ok::<_, rusqlite::Error>((statuses, columns))
        })
        .await
        .unwrap();
    assert_eq!(statuses, ["closed", "fixed", "in_progress", "open"]);
    for private in ["source_key", "approved_at", "updated_at"] {
        assert!(!columns.contains(&private.to_owned()), "{private}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn bulk_and_report_actions_stay_in_their_project() {
    let w = world().await;
    // The same network in projects a and b.
    report(&w.harness, 1, 1, "pending", "bug", 9).await;
    report(&w.harness, 2, 1, "pending", "bug", 9).await;
    report(&w.harness, 2, 7, "pending", "bug", 9).await;
    let page = body_text(w.harness.get_as(&w.maintainer, "/admin/p/a/r/1").await).await;
    assert!(page.contains("1 pending from this network"), "{page}");
    // No page shows the network or its key.
    assert!(!page.contains("0909090909") && !page.contains("source_key"));
    w.harness
        .post_as(
            &w.maintainer,
            "/admin/p/a/bulk",
            &[("action", "source"), ("n", "1")],
        )
        .await;
    assert_eq!(status_of(&w.harness, 2, 1).await.unwrap(), "pending");
    assert_eq!(status_of(&w.harness, 2, 7).await.unwrap(), "pending");
    // Numbers that exist only in b select nothing in a.
    let confirm = body_text(
        w.harness
            .get_as(&w.maintainer, "/admin/p/a/bulk?action=selected&n=7")
            .await,
    )
    .await;
    assert!(confirm.contains("<strong>0</strong>"), "{confirm}");
    w.harness
        .post_as(
            &w.maintainer,
            "/admin/p/a/bulk",
            &[("action", "selected"), ("n", "7")],
        )
        .await;
    assert_eq!(status_of(&w.harness, 2, 7).await.unwrap(), "pending");
    for (path, fields) in [
        ("/admin/p/a/r/7/status", vec![("to", "hidden")]),
        ("/admin/p/a/r/7/edit", vec![("title", "x"), ("body", "")]),
        ("/admin/p/a/r/7/kind", vec![("kind", "bug")]),
        ("/admin/p/a/r/7/notes", vec![("body", "x")]),
        ("/admin/p/a/r/7/reject", vec![]),
    ] {
        let response = w.harness.post_as(&w.maintainer, path, &fields).await;
        assert_eq!(response.status(), StatusCode::NOT_FOUND, "{path}");
    }
    let delete = w
        .harness
        .post_as(&w.admin, "/admin/p/a/r/7/delete", &[("confirm", "yes")])
        .await;
    assert_eq!(delete.status(), StatusCode::NOT_FOUND);
    // Only a's own report was rejected.
    assert_eq!(
        audit(&w.harness).await,
        ["maintainer report.reject report 1"]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn fixed_tab_pages_by_fix_time() {
    let w = world().await;
    // 60 fixed reports; pairs share a fix time, so the number breaks the tie.
    w.harness
        .exec(
            "WITH RECURSIVE n(v) AS (SELECT 1 UNION ALL SELECT v + 1 FROM n WHERE v < 60)
             INSERT INTO reports (project_id, number, kind, title, body, status,
                 status_changed_at, created_at, updated_at)
             SELECT 1, v, 'bug', 'R' || v, '', 'fixed', 1000 + v / 2, v, v FROM n",
            vec![],
        )
        .await;
    let get = |path: String| {
        let harness = &w.harness;
        async move {
            let json: serde_json::Value =
                serde_json::from_str(&body_text(harness.get(MAIN_HOST, &path).await).await)
                    .unwrap();
            let numbers: Vec<i64> = json["items"]
                .as_array()
                .unwrap()
                .iter()
                .map(|i| i["number"].as_i64().unwrap())
                .collect();
            (numbers, json["next"].as_str().map(str::to_owned))
        }
    };
    let (first, next) = get("/p/a/api/v1/reports?status=fixed".to_owned()).await;
    let next = next.unwrap();
    let (second, last) = get(format!("/p/a/api/v1/reports?status=fixed&cursor={next}")).await;
    assert!(last.is_none());
    let mut all = first;
    all.extend(second);
    let expected: Vec<i64> = (1..=60).rev().collect();
    assert_eq!(all, expected, "fix time, then number, newest first");
    // A fixed-tab cursor is refused on another tab, and a duplicate parameter too.
    for path in [
        format!("/p/a/api/v1/reports?status=open&cursor={next}"),
        "/p/a/api/v1/reports?status=open&status=fixed".to_owned(),
        "/p/a/api/v1/reports?page=2".to_owned(),
    ] {
        let (status, json) = {
            let response = w.harness.get(MAIN_HOST, &path).await;
            let status = response.status();
            let json: serde_json::Value = serde_json::from_str(&body_text(response).await).unwrap();
            (status, json)
        };
        assert_eq!(status, StatusCode::BAD_REQUEST, "{path}");
        assert_eq!(json["error"], "invalid_field", "{path}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn smaller_transition_cases() {
    let w = world().await;
    report(&w.harness, 1, 1, "open", "bug", 1).await;
    let h = &w.harness;
    let m = &w.maintainer;
    // 200 multi-byte characters are allowed, 201 are not.
    let ok = "é".repeat(200);
    let long = "é".repeat(201);
    let refused = h
        .post_as(
            m,
            "/admin/p/a/r/1/status",
            &[("to", "closed"), ("reason", &long)],
        )
        .await;
    assert_eq!(refused.status(), StatusCode::UNPROCESSABLE_ENTITY);
    h.post_as(
        m,
        "/admin/p/a/r/1/status",
        &[("to", "closed"), ("reason", &ok)],
    )
    .await;
    // Hiding a closed report clears its reason; unhiding an approved one is a status change.
    h.exec("UPDATE reports SET approved_at = 1", vec![]).await;
    h.post_as(m, "/admin/p/a/r/1/status", &[("to", "hidden")])
        .await;
    assert_eq!(
        h.count("SELECT count(*) FROM reports WHERE close_reason IS NOT NULL")
            .await,
        0
    );
    h.post_as(m, "/admin/p/a/r/1/status", &[("to", "unhide")])
        .await;
    assert_eq!(
        audit(h).await.last().unwrap(),
        "maintainer report.status report 1"
    );
    // Admin lists page by number.
    for n in 10..=215 {
        report(h, 1, n, "open", "bug", 1).await;
    }
    let first = body_text(h.get_as(m, "/admin/p/a?status=open").await).await;
    assert!(
        first.contains("before=16") && !first.contains(">#15<"),
        "{first}"
    );
    let older = body_text(h.get_as(m, "/admin/p/a?status=open&before=16").await).await;
    assert!(older.contains(">#15<") && older.contains(">#10<") && !older.contains("before="));
    // Spam takes its notes with it.
    report(h, 1, 2, "pending", "bug", 1).await;
    h.exec(
        "INSERT INTO report_notes (report_id, body, created_at, updated_at)
         SELECT id, 'n', 1, 1 FROM reports WHERE number = 2",
        vec![],
    )
    .await;
    h.post_as(m, "/admin/p/a/r/2/reject", &[]).await;
    kohaku::jobs::retention(
        &h.app.db,
        &h.data,
        kohaku::mail::outbox::KINDS,
        h.now() + 30 * 86_400,
    )
    .await;
    assert_eq!(h.count("SELECT count(*) FROM report_notes").await, 0);
}
