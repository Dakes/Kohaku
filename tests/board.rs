//! Priorities and the maintainer and public boards (report-board; moderation; change
//! report-board).

mod support;

use axum::http::StatusCode;
use rusqlite::types::Value;
use support::*;

/// Projects a (1) and b (2), an admin, and a maintainer granted only a.
struct World {
    harness: Harness,
    admin: Browser,
    maintainer: Browser,
}

async fn world() -> World {
    let harness = Harness::new();
    harness
        .exec(
            "INSERT INTO projects (id, slug, name, features_enabled, created_at) VALUES
                 (1, 'a', 'Alpha', 1, 1), (2, 'b', 'Beta', 0, 1)",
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

/// Reports `numbers` of `project` in `status`, each changed at its number.
async fn reports(
    harness: &Harness,
    project: i64,
    numbers: std::ops::RangeInclusive<i64>,
    status: &str,
    kind: &str,
) {
    harness
        .exec(
            "WITH RECURSIVE n(v) AS (SELECT ?2 UNION ALL SELECT v + 1 FROM n WHERE v < ?3)
             INSERT INTO reports (project_id, number, kind, title, body, status, close_reason,
                 source_key, status_changed_at, created_at, updated_at)
             SELECT ?1, v, ?5, 'Report ' || v, '', ?4,
                 CASE WHEN ?4 = 'closed' THEN 'No' END,
                 CASE WHEN ?4 = 'pending' THEN zeroblob(32) END, v, v, v FROM n",
            vec![
                project.into(),
                (*numbers.start()).into(),
                (*numbers.end()).into(),
                Value::Text(status.to_owned()),
                Value::Text(kind.to_owned()),
            ],
        )
        .await;
}

async fn priority_of(harness: &Harness, project: i64, number: i64) -> Option<i64> {
    harness
        .app
        .db
        .read(move |c| {
            c.query_row(
                "SELECT priority FROM reports WHERE project_id = ?1 AND number = ?2",
                [project, number],
                |r| r.get(0),
            )
        })
        .await
        .unwrap()
}

async fn status_of(harness: &Harness, number: i64) -> String {
    harness
        .app
        .db
        .read(move |c| {
            c.query_row(
                "SELECT status FROM reports WHERE project_id = 1 AND number = ?1",
                [number],
                |r| r.get(0),
            )
        })
        .await
        .unwrap()
}

async fn audit_count(harness: &Harness, action: &'static str) -> i64 {
    harness
        .app
        .db
        .read(move |c| {
            c.query_row(
                "SELECT count(*) FROM audit_log WHERE action = ?1",
                [action],
                |r| r.get(0),
            )
        })
        .await
        .unwrap()
}

/// Report numbers in page order: list rows and board cards alike.
fn numbers(page: &str) -> Vec<i64> {
    page.split("<span class=\"num\">#")
        .skip(1)
        .map(|rest| rest[..rest.find('<').unwrap()].parse().unwrap())
        .collect()
}

/// The part of a board page inside column `status`.
fn column<'a>(page: &'a str, status: &str) -> &'a str {
    let start = page
        .find(&format!(
            "<section class=\"column\" data-status=\"{status}\""
        ))
        .unwrap();
    let rest = &page[start..];
    &rest[..rest.find("</section>").unwrap()]
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn setting_a_priority_is_audited_once() {
    let w = world().await;
    reports(&w.harness, 1, 1..=1, "open", "bug").await;
    let path = "/admin/p/a/r/1/priority";
    let set = w
        .harness
        .post_as(&w.maintainer, path, &[("priority", "urgent")])
        .await;
    assert_eq!(set.status(), StatusCode::SEE_OTHER);
    assert_eq!(header_values(&set, "location"), ["/admin/p/a/r/1"]);
    assert_eq!(priority_of(&w.harness, 1, 1).await, Some(4));
    // The same value again changes and records nothing; none clears it.
    w.harness
        .post_as(&w.maintainer, path, &[("priority", "urgent")])
        .await;
    assert_eq!(audit_count(&w.harness, "report.priority").await, 1);
    w.harness
        .post_as(&w.maintainer, path, &[("priority", "none")])
        .await;
    assert_eq!(priority_of(&w.harness, 1, 1).await, None);
    assert_eq!(audit_count(&w.harness, "report.priority").await, 2);
    // The status and its time stay.
    assert_eq!(status_of(&w.harness, 1).await, "open");
    let page = body_text(w.harness.get_as(&w.maintainer, "/admin/p/a/r/1").await).await;
    assert!(page.contains(r#"<option value="none" selected>"#), "{page}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn attacker_forges_a_priority() {
    let w = world().await;
    reports(&w.harness, 1, 1..=1, "open", "bug").await;
    reports(&w.harness, 2, 5..=5, "open", "bug").await;
    let other = w
        .harness
        .post_as(
            &w.maintainer,
            "/admin/p/b/r/5/priority",
            &[("priority", "urgent")],
        )
        .await;
    assert_eq!(other.status(), StatusCode::NOT_FOUND);
    let missing = w
        .harness
        .post_as(
            &w.maintainer,
            "/admin/p/a/r/99/priority",
            &[("priority", "urgent")],
        )
        .await;
    assert_eq!(missing.status(), StatusCode::NOT_FOUND);
    for fields in [
        vec![("priority", "critical")],
        vec![("priority", "URGENT")],
        vec![("priority", "")],
        vec![],
        vec![("priority", "urgent"), ("back", "https://evil.example")],
        vec![("priority", "urgent"), ("back", "report"), ("kind", "bug")],
    ] {
        let response = w
            .harness
            .post_as(&w.maintainer, "/admin/p/a/r/1/priority", &fields)
            .await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{fields:?}");
    }
    for fields in [
        vec![("priority", "urgent"), ("priority", "low")],
        vec![("priority", "urgent"), ("status", "fixed")],
        vec![("priority", "urgent"), ("back", "none"), ("kind", "bug")],
    ] {
        let response = w
            .harness
            .post_as(&w.maintainer, "/admin/p/a/r/1/priority", &fields)
            .await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{fields:?}");
    }
    // Without the CSRF token: refused before the handler.
    let mut browser = w.maintainer.clone();
    browser.csrf = "forged".to_owned();
    let forged = w
        .harness
        .post_as(
            &browser,
            "/admin/p/a/r/1/priority",
            &[("priority", "urgent")],
        )
        .await;
    assert_eq!(forged.status(), StatusCode::FORBIDDEN);
    assert_eq!(priority_of(&w.harness, 1, 1).await, None);
    assert_eq!(priority_of(&w.harness, 2, 5).await, None);
    assert_eq!(audit_count(&w.harness, "report.priority").await, 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn priority_stays_private() {
    let w = world().await;
    reports(&w.harness, 1, 7..=8, "open", "bug").await;
    w.harness
        .post_as(
            &w.admin,
            "/admin/p/a/r/7/priority",
            &[("priority", "urgent")],
        )
        .await;
    assert_eq!(priority_of(&w.harness, 1, 7).await, Some(4));
    // No public view has the column.
    let columns: Vec<String> = w
        .harness
        .app
        .db
        .read(|c| {
            c.prepare("SELECT name FROM pragma_table_info('public_reports')")?
                .query_map([], |r| r.get(0))?
                .collect()
        })
        .await
        .unwrap();
    assert!(!columns.is_empty() && !columns.iter().any(|c| c == "priority"));
    for path in [
        "/p/a/",
        "/p/a/?status=open",
        "/p/a/r/7",
        "/p/a/api/v1/reports?status=open",
        "/p/a/api/v1/reports/7",
    ] {
        let body = body_text(w.harness.get(MAIN_HOST, path).await).await;
        assert!(!body.to_lowercase().contains("urgent"), "{path}");
        assert!(!body.contains("priority"), "{path}");
    }
    // Ordered by number as without priorities: 8 before 7.
    let list = body_text(w.harness.get(MAIN_HOST, "/p/a/?status=open").await).await;
    assert_eq!(numbers(&list), [8, 7]);
    let board = body_text(w.harness.get(MAIN_HOST, "/p/a/").await).await;
    assert_eq!(numbers(column(&board, "open")), [8, 7]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn board_of_a_busy_project() {
    let w = world().await;
    let h = &w.harness;
    reports(h, 1, 1..=3, "pending", "bug").await;
    reports(h, 1, 4..=123, "open", "bug").await;
    reports(h, 1, 124..=125, "in_progress", "feature").await;
    reports(h, 1, 126..=525, "fixed", "bug").await;
    reports(h, 1, 526..=532, "closed", "bug").await;
    h.exec("UPDATE reports SET priority = 4 WHERE number = 10", vec![])
        .await;
    h.exec("UPDATE reports SET priority = 3 WHERE number = 50", vec![])
        .await;
    let board = body_text(h.get_as(&w.maintainer, "/admin/p/a").await).await;
    let open = numbers(column(&board, "open"));
    assert_eq!(open.len(), 50);
    assert_eq!(open[..4], [10, 50, 123, 122]);
    assert!(column(&board, "open").contains("Show all 120"));
    assert!(column(&board, "open").contains(r#"<span class="count column-count">120</span>"#));
    let fixed = numbers(column(&board, "fixed"));
    assert_eq!(fixed.len(), 50);
    assert_eq!(fixed[..2], [525, 524]);
    assert!(column(&board, "fixed").contains("Show all 400"));
    assert_eq!(numbers(column(&board, "pending")), [3, 2, 1]);
    assert!(!column(&board, "pending").contains("Show all"));
    assert_eq!(numbers(column(&board, "closed")).len(), 7);
    assert!(column(&board, "open").contains(r#"class="priority priority-urgent">Urgent<"#));
    // A card offers only the moves its status allows; the rest wait hidden.
    let card = column(&board, "pending");
    assert!(
        card.contains(r#"formaction="/admin/p/a/r/3/approve">Approve"#),
        "{card}"
    );
    assert!(
        card.contains(r#"value="in_progress" hidden>Start work"#),
        "{card}"
    );
    // The kind filter applies to every column.
    let features = body_text(h.get_as(&w.maintainer, "/admin/p/a?kind=feature").await).await;
    assert_eq!(numbers(column(&features, "in_progress")), [125, 124]);
    assert!(numbers(column(&features, "open")).is_empty());
    assert!(features.contains(r#"href="/admin/p/a?status=spam&amp;kind=feature">"#));
    let list = body_text(
        h.get_as(&w.maintainer, "/admin/p/a?status=in_progress&kind=feature")
            .await,
    )
    .await;
    assert_eq!(numbers(&list), [125, 124]);
    let bugs = body_text(
        h.get_as(&w.maintainer, "/admin/p/a?status=in_progress&kind=bug")
            .await,
    )
    .await;
    assert!(numbers(&bugs).is_empty());
    // A maintainer of another project gets the 404 of a nonexistent path.
    let other = h.get_as(&w.maintainer, "/admin/p/b").await;
    assert_eq!(other.status(), StatusCode::NOT_FOUND);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn attacker_sends_crafted_board_parameters() {
    let w = world().await;
    for path in [
        "/admin/p/a?kind=secret",
        "/admin/p/a?kind=bug&kind=feature",
        "/admin/p/a?cursor=x",
        "/admin/p/a?status=",
        "/admin/p/a?before=5",
        "/admin/p/a?kind=bug&before=5",
        "/admin/p/a?status=open&kind=secret",
    ] {
        let response = w.harness.get_as(&w.maintainer, path).await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{path}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn moves_answer_as_back_asks() {
    let w = world().await;
    reports(&w.harness, 1, 1..=3, "open", "bug").await;
    reports(&w.harness, 1, 4..=4, "pending", "bug").await;
    let m = &w.maintainer;
    let board = w
        .harness
        .post_as(
            m,
            "/admin/p/a/r/1/status",
            &[("to", "in_progress"), ("back", "board"), ("kind", "bug")],
        )
        .await;
    assert_eq!(board.status(), StatusCode::SEE_OTHER);
    assert_eq!(header_values(&board, "location"), ["/admin/p/a?kind=bug"]);
    let none = w
        .harness
        .post_as(
            m,
            "/admin/p/a/r/2/status",
            &[("to", "fixed"), ("back", "none")],
        )
        .await;
    assert_eq!(none.status(), StatusCode::NO_CONTENT);
    assert_eq!(status_of(&w.harness, 2).await, "fixed");
    let approve = w
        .harness
        .post_as(m, "/admin/p/a/r/4/approve", &[("back", "none")])
        .await;
    assert_eq!(approve.status(), StatusCode::NO_CONTENT);
    assert_eq!(status_of(&w.harness, 4).await, "open");
    assert_eq!(audit_count(&w.harness, "report.status").await, 2);
    assert_eq!(audit_count(&w.harness, "report.approve").await, 1);
    // Approve, reject and priority take back too; the board keeps its filter.
    reports(&w.harness, 1, 5..=5, "pending", "bug").await;
    let reject = w
        .harness
        .post_as(
            m,
            "/admin/p/a/r/5/reject",
            &[("back", "board"), ("kind", "feature")],
        )
        .await;
    assert_eq!(
        header_values(&reject, "location"),
        ["/admin/p/a?kind=feature"]
    );
    let priority = w
        .harness
        .post_as(
            m,
            "/admin/p/a/r/3/priority",
            &[("priority", "high"), ("back", "none")],
        )
        .await;
    assert_eq!(priority.status(), StatusCode::NO_CONTENT);
    let priority = w
        .harness
        .post_as(
            m,
            "/admin/p/a/r/3/priority",
            &[("priority", "low"), ("back", "board"), ("kind", "bug")],
        )
        .await;
    assert_eq!(
        header_values(&priority, "location"),
        ["/admin/p/a?kind=bug"]
    );
    // The in-place script never sends a kind with none.
    let mixed = w
        .harness
        .post_as(
            m,
            "/admin/p/a/r/3/status",
            &[("to", "fixed"), ("back", "none"), ("kind", "bug")],
        )
        .await;
    assert_eq!(mixed.status(), StatusCode::BAD_REQUEST);
    // Without back: the report page, as before.
    let plain = w
        .harness
        .post_as(m, "/admin/p/a/r/3/status", &[("to", "in_progress")])
        .await;
    assert_eq!(header_values(&plain, "location"), ["/admin/p/a/r/3"]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn stale_or_forged_move() {
    let w = world().await;
    reports(&w.harness, 1, 12..=12, "open", "bug").await;
    let m = &w.maintainer;
    w.harness
        .post_as(
            m,
            "/admin/p/a/r/12/status",
            &[("to", "closed"), ("reason", "Dup"), ("back", "none")],
        )
        .await;
    // A second board still shows 12 open; its drag to Fixed comes too late.
    let stale = w
        .harness
        .post_as(
            m,
            "/admin/p/a/r/12/status",
            &[("to", "fixed"), ("back", "none")],
        )
        .await;
    assert_eq!(stale.status(), StatusCode::CONFLICT);
    // Without the script, the refusal offers the way back.
    let page = w
        .harness
        .post_as(
            m,
            "/admin/p/a/r/12/status",
            &[("to", "fixed"), ("back", "board"), ("kind", "bug")],
        )
        .await;
    assert_eq!(page.status(), StatusCode::CONFLICT);
    assert!(
        body_text(page)
            .await
            .contains(r#"href="/admin/p/a?kind=bug">Back to the board</a>"#)
    );
    for back in ["https://evil.example", "/admin", "BOARD", "none "] {
        let forged = w
            .harness
            .post_as(
                m,
                "/admin/p/a/r/12/status",
                &[("to", "open"), ("back", back)],
            )
            .await;
        assert_eq!(forged.status(), StatusCode::BAD_REQUEST, "{back}");
    }
    let kinded = w
        .harness
        .post_as(
            m,
            "/admin/p/a/r/12/status",
            &[("to", "open"), ("back", "board"), ("kind", "x")],
        )
        .await;
    assert_eq!(kinded.status(), StatusCode::BAD_REQUEST);
    assert_eq!(status_of(&w.harness, 12).await, "closed");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn visitor_opens_the_project() {
    let w = world().await;
    let h = &w.harness;
    reports(h, 1, 1..=4, "open", "bug").await;
    reports(h, 1, 5..=5, "fixed", "feature").await;
    reports(h, 1, 6..=65, "closed", "bug").await;
    reports(h, 1, 66..=70, "pending", "bug").await;
    reports(h, 1, 71..=72, "spam", "bug").await;
    reports(h, 1, 73..=73, "hidden", "bug").await;
    let board = body_text(h.get(MAIN_HOST, "/p/a/").await).await;
    assert_eq!(numbers(column(&board, "open")), [4, 3, 2, 1]);
    assert!(column(&board, "open").contains(r#"<span class="count">4</span>"#));
    let fixed = column(&board, "fixed");
    assert!(fixed.contains("Fixed / Implemented") && fixed.contains(">Implemented</span>"));
    let closed = column(&board, "closed");
    assert_eq!(numbers(closed).len(), 50);
    assert!(
        closed.contains(r#"href="/p/a/?status=closed">Show all 60</a>"#),
        "{closed}"
    );
    // No private report and no count of one.
    for private in 66..=73 {
        assert!(!board.contains(&format!(">#{private}<")), "{private}");
    }
    assert!(!board.contains("data-status=\"pending\""));
    let bugs = body_text(h.get(MAIN_HOST, "/p/a/?kind=bug").await).await;
    assert!(numbers(column(&bugs, "fixed")).is_empty());
    assert!(column(&bugs, "closed").contains("Show all 60"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn attacker_looks_for_private_reports_on_the_board() {
    let w = world().await;
    let h = &w.harness;
    reports(h, 2, 1..=2, "pending", "bug").await;
    reports(h, 2, 3..=3, "spam", "bug").await;
    reports(h, 2, 4..=4, "hidden", "bug").await;
    reports(h, 2, 5..=5, "open", "bug").await;
    h.exec(
        "UPDATE projects SET plus_one_enabled = 0 WHERE id = 2",
        vec![],
    )
    .await;
    for path in ["/p/b/", "/p/b/?kind=bug"] {
        let board = body_text(h.get(MAIN_HOST, path).await).await;
        assert_eq!(numbers(&board), [5], "{path}");
        for status in ["open", "in_progress", "fixed", "closed"] {
            let count = if status == "open" { 1 } else { 0 };
            assert!(
                column(&board, status).contains(&format!(r#"<span class="count">{count}</span>"#)),
                "{path} {status}"
            );
        }
    }
    for path in [
        "/p/b/?sort=wanted",
        "/p/b/?cursor=AAAA",
        "/p/b/?kind=secret",
        "/p/b/?view=all",
    ] {
        let response = h.get(MAIN_HOST, path).await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{path}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn most_wanted_on_the_board() {
    let w = world().await;
    let h = &w.harness;
    reports(h, 1, 1..=9, "open", "bug").await;
    for (number, votes) in [(3, 12), (5, 40), (9, 12)] {
        h.exec(
            "UPDATE reports SET plus_one_count = ?2 WHERE number = ?1",
            vec![i64::from(number).into(), i64::from(votes).into()],
        )
        .await;
    }
    let board = body_text(h.get(MAIN_HOST, "/p/a/?sort=wanted").await).await;
    assert_eq!(numbers(column(&board, "open"))[..3], [5, 9, 3]);
}
