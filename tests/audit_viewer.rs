//! The admin's audit log page (audit-log: Viewing the audit log; change
//! audit-log-viewer).

mod support;

use axum::http::StatusCode;
use support::*;

/// Adds `count` entries of `action` on `target_type` `target_id`, by account `actor`.
async fn entries(
    harness: &Harness,
    count: i64,
    actor: i64,
    action: &str,
    target_type: &str,
    target_id: Option<i64>,
) {
    for _ in 0..count {
        harness
            .exec(
                "INSERT INTO audit_log (actor_label, actor_id, action, target_type, target_id,
                     time)
                 VALUES ('admin', ?1, ?2, ?3, ?4, ?5)",
                vec![
                    actor.into(),
                    action.to_owned().into(),
                    target_type.to_owned().into(),
                    target_id.into(),
                    harness.now().into(),
                ],
            )
            .await;
    }
}

async fn page(harness: &Harness, browser: &Browser, path: &str) -> (StatusCode, String) {
    let response = harness.get_as(browser, path).await;
    let status = response.status();
    (status, body_text(response).await)
}

/// Entry ids on a page, top to bottom.
fn ids(page: &str) -> Vec<i64> {
    page.split("<tr><td>")
        .skip(1)
        .map(|row| row[..row.find('<').unwrap()].parse().unwrap())
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn entries_survive_deleted_records() {
    let harness = Harness::new();
    let admin = harness.account("admin@example.org", "admin", true).await;
    let maintainer = harness.account("m@example.org", "maintainer", false).await;
    let browser = harness.sign_in(&admin).await;
    harness
        .exec(
            "INSERT INTO projects (id, slug, name, created_at)
             VALUES (4, 'gone', 'Gone', 1), (5, 'kept', 'Kept', 1), (6, 'deleted', 'Live', 1)",
            vec![],
        )
        .await;
    entries(&harness, 1, admin.id, "project.create", "project", Some(4)).await;
    entries(&harness, 1, admin.id, "project.update", "project", Some(5)).await;
    entries(&harness, 1, admin.id, "project.update", "project", Some(6)).await;
    entries(
        &harness,
        1,
        admin.id,
        "user.disable",
        "user",
        Some(maintainer.id),
    )
    .await;
    entries(&harness, 1, admin.id, "instance.rekey", "instance", None).await;
    harness
        .exec(
            "INSERT INTO audit_log (actor_label, actor_id, action, target_type, target_id, time)
             VALUES ('cli', NULL, 'report.delete', 'report', 17, 1)",
            vec![],
        )
        .await;
    // Deleting the project leaves its entries.
    harness
        .exec("DELETE FROM projects WHERE id = 4", vec![])
        .await;
    harness
        .exec(
            "UPDATE users SET disabled = 1 WHERE id = ?1",
            vec![maintainer.id.into()],
        )
        .await;
    let before = harness.count("SELECT count(*) FROM audit_log").await;
    let (status, page) = page(&harness, &browser, "/admin/audit").await;
    assert_eq!(status, StatusCode::OK);
    assert!(page.contains("project #4, no longer exists"), "{page}");
    // A live project whose slug is "deleted" reads differently.
    assert!(page.contains("project #6 (deleted)"), "{page}");
    assert!(page.contains("project #5 (kept)"), "{page}");
    assert!(
        page.contains(&format!("user #{} (m@example.org)", maintainer.id)),
        "{page}"
    );
    assert!(
        page.contains(&format!("admin #{} (admin@example.org)", admin.id)),
        "{page}"
    );
    assert!(page.contains("<td>instance</td>") && page.contains("report #17"));
    assert!(page.contains("<td>cli</td>"), "{page}");
    assert!(page.contains("1970-01-01 00:00"), "{page}");
    assert_eq!(ids(&page), [6, 5, 4, 3, 2, 1]);
    assert_eq!(
        harness.count("SELECT count(*) FROM audit_log").await,
        before
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn maintainer_or_attacker_probes_the_log() {
    let harness = Harness::new();
    let admin = harness.account("admin@example.org", "admin", true).await;
    let maintainer = harness.account("m@example.org", "maintainer", false).await;
    entries(
        &harness,
        3,
        admin.id,
        "user.unlock",
        "user",
        Some(maintainer.id),
    )
    .await;
    let before = harness.count("SELECT count(*) FROM audit_log").await;
    let browser = harness.sign_in(&maintainer).await;
    let missing = page(&harness, &browser, "/admin/does-not-exist").await;
    assert_eq!(page(&harness, &browser, "/admin/audit").await, missing);
    assert_eq!(missing.0, StatusCode::NOT_FOUND);
    let (_, home) = page(&harness, &browser, "/admin").await;
    assert!(!home.contains("/admin/audit"), "{home}");
    let browser = harness.sign_in(&admin).await;
    for path in [
        "/admin/audit?cursor=%ff&action=%3Cscript%3E",
        "/admin/audit?action=%3Cscript%3E",
        "/admin/audit?cursor=%ff",
        "/admin/audit?target=user&target=user",
        "/admin/audit?id=3",
        "/admin/audit?q=x",
    ] {
        let (status, body) = page(&harness, &browser, path).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{path}");
        assert!(!body.contains("<script>"), "{path}");
    }
    assert_eq!(
        harness.count("SELECT count(*) FROM audit_log").await,
        before
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn pages_and_filters() {
    let harness = Harness::new();
    let admin = harness.account("admin@example.org", "admin", true).await;
    entries(&harness, 70, admin.id, "report.approve", "report", Some(1)).await;
    entries(&harness, 50, admin.id, "report.edit", "report", Some(2)).await;
    let browser = harness.sign_in(&admin).await;
    let (_, first) = page(&harness, &browser, "/admin/audit").await;
    assert_eq!(ids(&first), (71..=120).rev().collect::<Vec<_>>());
    assert!(
        first.contains("/admin/audit?action=&amp;target=&amp;cursor=71"),
        "{first}"
    );
    let (_, second) = page(&harness, &browser, "/admin/audit?cursor=71").await;
    assert_eq!(ids(&second), (21..=70).rev().collect::<Vec<_>>());
    let (_, third) = page(&harness, &browser, "/admin/audit?cursor=21").await;
    assert_eq!(ids(&third), (1..=20).rev().collect::<Vec<_>>());
    assert!(!third.contains("Older"), "{third}");
    // Filters keep to their entries and carry over to the next page.
    let (_, approvals) = page(&harness, &browser, "/admin/audit?action=report.approve").await;
    assert_eq!(ids(&approvals), (21..=70).rev().collect::<Vec<_>>());
    assert!(approvals.contains("action=report.approve&amp;target=&amp;cursor=21"));
    assert!(approvals.contains("<option selected>report.approve</option>"));
    entries(&harness, 5, admin.id, "report.edit", "report", Some(2)).await;
    let (_, edits) = page(&harness, &browser, "/admin/audit?target=report&id=2").await;
    assert!(
        edits.contains("action=&amp;target=report&amp;id=2&amp;cursor="),
        "{edits}"
    );
    let at = edits.find("&amp;cursor=").unwrap() + 12;
    let cursor = &edits[at..at + edits[at..].find('"').unwrap()];
    let (_, rest) = page(
        &harness,
        &browser,
        &format!("/admin/audit?target=report&id=2&cursor={cursor}"),
    )
    .await;
    let mut all = ids(&edits);
    all.extend(ids(&rest));
    assert_eq!(all, (71..=125).rev().collect::<Vec<_>>());
    assert!(!rest.contains("Older"), "{rest}");
    let (_, none) = page(&harness, &browser, "/admin/audit?target=note").await;
    assert!(none.contains("No entries."), "{none}");
}
