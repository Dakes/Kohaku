//! "+1": counting once per network per report per epoch, the epoch key, the most-wanted
//! order (plus-one; request-limits: +1 rate-limit class; change plus-one).

mod support;

use axum::body::Body;
use axum::http::StatusCode;
use kohaku::reports::pow::{PLUS_ONE_DIFFICULTY, solve};
use support::*;

/// Project demo (1) with +1 on and project off (2) with +1 off; report `n` of demo is
/// open unless `statuses` says otherwise.
async fn world(reports: i64, statuses: &[(i64, &str)]) -> Harness {
    let harness = Harness::new();
    harness
        .exec(
            "INSERT INTO projects (id, slug, name, plus_one_enabled, created_at)
             VALUES (1, 'demo', 'Demo', 1, 1), (2, 'off', 'Off', 0, 1)",
            vec![],
        )
        .await;
    for project in [1i64, 2] {
        for number in 1..=reports {
            let status = statuses
                .iter()
                .find(|(n, _)| *n == number && project == 1)
                .map_or("open", |(_, status)| *status);
            harness
                .exec(
                    "INSERT INTO reports (project_id, number, kind, title, body, status,
                         status_changed_at, created_at, updated_at)
                     VALUES (?1, ?2, 'bug', 'Report ' || ?2, '', ?3, ?2, ?2, ?2)",
                    vec![project.into(), number.into(), status.to_owned().into()],
                )
                .await;
        }
    }
    harness
}

/// A solved `plus_one` challenge of report `number` in `project`.
async fn solved(harness: &Harness, project: &str, number: i64) -> String {
    let response = harness
        .get(
            MAIN_HOST,
            &format!("/p/{project}/api/v1/challenge?purpose=plus_one&report={number}"),
        )
        .await;
    assert_eq!(response.status(), StatusCode::OK);
    let json: serde_json::Value = serde_json::from_str(&body_text(response).await).unwrap();
    solve(json["challenge"].as_str().unwrap(), PLUS_ONE_DIFFICULTY)
}

/// A JSON "+1" for report `number` of `project` from `peer`, with `pow`.
async fn vote_with(
    harness: &Harness,
    project: &str,
    number: i64,
    peer: &str,
    pow: &str,
) -> (StatusCode, String) {
    let response = harness
        .send(from_peer(
            request(
                "POST",
                MAIN_HOST,
                &format!("/p/{project}/api/v1/reports/{number}/plus-one"),
            )
            .header("content-type", "application/json")
            .body(Body::from(serde_json::json!({ "pow": pow }).to_string()))
            .unwrap(),
            peer,
        ))
        .await;
    let status = response.status();
    (status, body_text(response).await)
}

async fn vote(harness: &Harness, project: &str, number: i64, peer: &str) -> (StatusCode, String) {
    let pow = solved(harness, project, number).await;
    vote_with(harness, project, number, peer, &pow).await
}

async fn count(harness: &Harness, number: i64) -> i64 {
    harness
        .app
        .db
        .read(move |c| {
            c.query_row(
                "SELECT plus_one_count FROM reports WHERE project_id = 1 AND number = ?1",
                [number],
                |r| r.get(0),
            )
        })
        .await
        .unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn attacker_inflates_a_count() {
    let harness = world(7, &[]).await;
    let (status, body) = vote(&harness, "demo", 7, "[2001:db8:0:ff00::1]:1000").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body, r#"{"plus_one_count":1}"#);
    // 49 more from the same address: 30 an hour pass the rate limit, each answered with
    // the unchanged count.
    for sent in 2..=50 {
        if sent == 31 {
            harness.advance(3600);
        }
        let (status, body) = vote(&harness, "demo", 7, "[2001:db8:0:ff00::1]:1000").await;
        assert_eq!(status, StatusCode::OK, "vote {sent}: {body}");
        assert_eq!(body, r#"{"plus_one_count":1}"#);
    }
    // 50 more from 50 addresses in 50 /64s inside the same /56.
    for i in 0..50u32 {
        let peer = format!("[2001:db8:0:ff{i:02x}::{:x}]:1000", i + 7);
        let (status, _) = vote(&harness, "demo", 7, &peer).await;
        assert_eq!(status, StatusCode::OK, "{peer}");
    }
    assert_eq!(count(&harness, 7).await, 1);
    // The next /56 and an IPv4 address are other networks; a replayed proof of work is not.
    let (_, body) = vote(&harness, "demo", 7, "[2001:db8:0:fe00::1]:1000").await;
    assert_eq!(body, r#"{"plus_one_count":2}"#);
    let pow = solved(&harness, "demo", 7).await;
    let (_, body) = vote_with(&harness, "demo", 7, "192.0.2.1:1000", &pow).await;
    assert_eq!(body, r#"{"plus_one_count":3}"#);
    let (status, body) = vote_with(&harness, "demo", 7, "192.0.2.2:1000", &pow).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(
        body.contains("pow_invalid") && body.contains("challenge"),
        "{body}"
    );
    // A proof of work for another report does not count here.
    let other = solved(&harness, "demo", 6).await;
    let (status, _) = vote_with(&harness, "demo", 7, "192.0.2.3:1000", &other).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(count(&harness, 7).await, 3);
    assert_eq!(count(&harness, 6).await, 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn closed_reports_take_no_votes() {
    let harness = world(
        5,
        &[
            (1, "fixed"),
            (2, "pending"),
            (3, "closed"),
            (4, "spam"),
            (5, "hidden"),
        ],
    )
    .await;
    harness
        .exec(
            "UPDATE reports SET source_key = zeroblob(32) WHERE status = 'pending'",
            vec![],
        )
        .await;
    let missing = vote(&harness, "demo", 99, "192.0.2.1:1000").await;
    assert_eq!(missing.0, StatusCode::NOT_FOUND);
    for number in 1..=5 {
        let answer = vote(&harness, "demo", number, "192.0.2.1:1000").await;
        assert_eq!(answer, missing, "report {number}");
    }
    // A project with +1 off: no challenge, and no vote even with a challenge of demo's.
    let response = harness
        .get(
            MAIN_HOST,
            "/p/off/api/v1/challenge?purpose=plus_one&report=1",
        )
        .await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let pow = solved(&harness, "demo", 1).await;
    let answer = vote_with(&harness, "off", 1, "192.0.2.1:1000", &pow).await;
    assert_eq!(answer, missing, "the public 404, before any proof of work");
    let response = harness
        .send(form_request(
            "/p/off/r/1/plus-one",
            &Browser::new(),
            &[("pow", "x.1")],
        ))
        .await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    assert_eq!(
        harness
            .count("SELECT sum(plus_one_count) FROM reports")
            .await,
        0
    );
    assert_eq!(harness.count("SELECT count(*) FROM plus_ones").await, 0);
    // The form route: a bad proof of work is 400, a good one for a fixed report the 404.
    let response = harness
        .send(form_request(
            "/p/demo/r/1/plus-one",
            &Browser::new(),
            &[("pow", "x.1")],
        ))
        .await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    // Refused for the other project, this proof of work was not used up.
    let response = harness
        .send(form_request(
            "/p/demo/r/1/plus-one",
            &Browser::new(),
            &[("pow", &pow)],
        ))
        .await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    let challenge = harness
        .get(MAIN_HOST, "/p/demo/api/v1/challenge?purpose=plus_one")
        .await;
    assert_eq!(challenge.status(), StatusCode::BAD_REQUEST);
}

/// The key lives only in memory: a new epoch forgets every voter, and startup deletes
/// the rows of any epoch but its own.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn backup_reveals_no_voters() {
    let harness = world(7, &[]).await;
    let (_, body) = vote(&harness, "demo", 7, "198.51.100.7:1000").await;
    assert_eq!(body, r#"{"plus_one_count":1}"#);
    let stored: Vec<u8> = harness
        .app
        .db
        .read(|c| c.query_row("SELECT voter_hash FROM plus_ones", [], |r| r.get(0)))
        .await
        .unwrap();
    // Neither the address nor its network appears in the row.
    assert_eq!(stored.len(), 32);
    assert!(!stored.windows(4).any(|w| w == [198, 51, 100, 7]));
    kohaku::jobs::plus_one_epoch(&harness.app, true).await;
    assert_eq!(harness.count("SELECT count(*) FROM plus_ones").await, 0);
    let (_, body) = vote(&harness, "demo", 7, "198.51.100.7:1000").await;
    assert_eq!(body, r#"{"plus_one_count":2}"#, "a new day, a new count");
    // At startup, rows of an older epoch go and the current one's stay.
    harness
        .exec(
            "INSERT INTO plus_ones (report_id, voter_hash, epoch)
             SELECT id, zeroblob(32), 12345 FROM reports WHERE number = 1 AND project_id = 1",
            vec![],
        )
        .await;
    kohaku::jobs::plus_one_epoch(&harness.app, false).await;
    assert_eq!(harness.count("SELECT count(*) FROM plus_ones").await, 1);
    let (_, body) = vote(&harness, "demo", 7, "198.51.100.7:1000").await;
    assert_eq!(body, r#"{"plus_one_count":2}"#);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn attacker_sprays_votes_across_reports() {
    let harness = world(31, &[]).await;
    for number in 1..=30 {
        let (status, _) = vote(&harness, "demo", number, "203.0.113.5:1000").await;
        assert_eq!(status, StatusCode::OK, "report {number}");
    }
    let (status, _) = vote(&harness, "demo", 31, "203.0.113.5:1000").await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(count(&harness, 31).await, 0);
}

fn numbers_in(page: &str) -> Vec<i64> {
    // List rows and board cards alike.
    page.split("-title\" href=\"/p/demo/r/")
        .skip(1)
        .map(|rest| rest[..rest.find('"').unwrap()].parse().unwrap())
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn most_wanted() {
    let harness = world(120, &[]).await;
    for (number, votes) in [(3, 12), (5, 40), (9, 12)] {
        harness
            .exec(
                "UPDATE reports SET plus_one_count = ?2 WHERE number = ?1",
                vec![i64::from(number).into(), i64::from(votes).into()],
            )
            .await;
    }
    let page = body_text(harness.get(MAIN_HOST, "/p/demo/?sort=wanted").await).await;
    assert_eq!(numbers_in(&page)[..4], [5, 9, 3, 120]);
    assert!(
        page.contains("sort=wanted\" aria-current=\"page\">"),
        "{page}"
    );
    assert!(page.contains("+40"), "{page}");
    let json = body_text(
        harness
            .get(MAIN_HOST, "/p/demo/api/v1/reports?status=open&sort=wanted")
            .await,
    )
    .await;
    let json: serde_json::Value = serde_json::from_str(&json).unwrap();
    let order: Vec<i64> = json["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["number"].as_i64().unwrap())
        .collect();
    assert_eq!(order[..4], [5, 9, 3, 120]);
    // Paging with the cursor visits every report once while counts stay put.
    let mut seen = order.clone();
    let next = json["next"].as_str().unwrap().to_owned();
    let json = body_text(
        harness
            .get(
                MAIN_HOST,
                &format!("/p/demo/api/v1/reports?sort=wanted&cursor={next}"),
            )
            .await,
    )
    .await;
    let json: serde_json::Value = serde_json::from_str(&json).unwrap();
    seen.extend(
        json["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r["number"].as_i64().unwrap()),
    );
    let next = json["next"].as_str().unwrap().to_owned();
    let page = body_text(
        harness
            .get(
                MAIN_HOST,
                &format!("/p/demo/?status=open&sort=wanted&cursor={next}"),
            )
            .await,
    )
    .await;
    seen.extend(numbers_in(&page));
    seen.sort_unstable();
    assert_eq!(seen, (1..=120).collect::<Vec<_>>());
    // In progress sorts too, with a kind filter.
    harness
        .exec(
            "UPDATE reports SET status = 'in_progress', kind = 'feature' WHERE number IN (4, 8)",
            vec![],
        )
        .await;
    harness
        .exec(
            "UPDATE reports SET plus_one_count = 7 WHERE number = 4",
            vec![],
        )
        .await;
    let page = body_text(
        harness
            .get(
                MAIN_HOST,
                "/p/demo/?status=in_progress&sort=wanted&kind=feature",
            )
            .await,
    )
    .await;
    assert_eq!(numbers_in(&page), [4, 8]);
    // Only Open and In progress sort by count, only with +1 on, and only by "wanted".
    for path in [
        "/p/demo/?status=closed&sort=wanted",
        "/p/demo/?status=fixed&sort=wanted",
        "/p/demo/?sort=newest",
        "/p/demo/?sort=wanted&sort=wanted",
        "/p/off/?sort=wanted",
        "/p/off/api/v1/reports?sort=wanted",
        "/p/demo/api/v1/reports?status=fixed&sort=wanted",
    ] {
        assert_eq!(
            harness.get(MAIN_HOST, path).await.status(),
            StatusCode::BAD_REQUEST,
            "{path}"
        );
    }
    // A number-order cursor is not a wanted one.
    let json = body_text(harness.get(MAIN_HOST, "/p/demo/api/v1/reports").await).await;
    let json: serde_json::Value = serde_json::from_str(&json).unwrap();
    let path = format!(
        "/p/demo/api/v1/reports?sort=wanted&cursor={}",
        json["next"].as_str().unwrap()
    );
    assert_eq!(
        harness.get(MAIN_HOST, &path).await.status(),
        StatusCode::BAD_REQUEST
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn counts_and_the_button_only_where_plus_one_is_on() {
    let harness = world(3, &[(2, "fixed")]).await;
    let page = body_text(harness.get(MAIN_HOST, "/p/demo/r/1").await).await;
    assert!(page.contains("action=\"/p/demo/r/1/plus-one\""), "{page}");
    assert!(page.contains("+0"), "{page}");
    let at = page.find("data-challenge=\"").unwrap() + 16;
    let pow = solve(
        &page[at..at + page[at..].find('"').unwrap()],
        PLUS_ONE_DIFFICULTY,
    );
    let response = harness
        .send(form_request(
            "/p/demo/r/1/plus-one",
            &Browser::new(),
            &[("pow", &pow)],
        ))
        .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(header_values(&response, "location"), ["/p/demo/r/1"]);
    let page = body_text(harness.get(MAIN_HOST, "/p/demo/r/1").await).await;
    assert!(page.contains("+1</span>"), "{page}");
    assert!(page.contains("data-solve=\"submit\""), "{page}");
    // A used or expired proof of work: the page again, with a fresh challenge.
    let response = harness
        .send(form_request(
            "/p/demo/r/1/plus-one",
            &Browser::new(),
            &[("pow", &pow)],
        ))
        .await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let page = body_text(response).await;
    assert!(
        page.contains("press it again") && page.contains("data-challenge"),
        "{page}"
    );
    // A fixed report shows its count but takes no votes.
    let page = body_text(harness.get(MAIN_HOST, "/p/demo/r/2").await).await;
    assert!(
        page.contains("+0") && !page.contains("plus-one\""),
        "{page}"
    );
    let list = body_text(harness.get(MAIN_HOST, "/p/demo/").await).await;
    assert!(
        list.contains("plus-ones") && list.contains("Most wanted"),
        "{list}"
    );
    // With +1 off: no count, no button, no sort, and the API's count is null.
    let page = body_text(harness.get(MAIN_HOST, "/p/off/r/1").await).await;
    assert!(!page.contains("plus-one") && !page.contains("+0"), "{page}");
    let list = body_text(harness.get(MAIN_HOST, "/p/off/").await).await;
    assert!(
        !list.contains("plus-ones") && !list.contains("Most wanted"),
        "{list}"
    );
    let json = body_text(harness.get(MAIN_HOST, "/p/off/api/v1/reports/1").await).await;
    assert!(json.contains(r#""plus_one_count":null"#), "{json}");
}

/// The vote routes on a project's own domain, which the page there uses.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn votes_on_the_project_host() {
    let harness = world(1, &[]).await;
    harness
        .exec(
            "UPDATE projects SET public_host = 'bugs.example.net' WHERE id = 1",
            vec![],
        )
        .await;
    harness.app.host_map.replace(
        kohaku::routing::hosts::HostMap::new(&harness.app.base_url)
            .with_project("bugs.example.net", kohaku::routing::hosts::ProjectId(1))
            .with_domain("demo", "bugs.example.net"),
    );
    let page = body_text(harness.get("bugs.example.net", "/r/1").await).await;
    assert!(page.contains("action=\"/r/1/plus-one\""), "{page}");
    let at = page.find("data-challenge=\"").unwrap() + 16;
    let pow = solve(
        &page[at..at + page[at..].find('"').unwrap()],
        PLUS_ONE_DIFFICULTY,
    );
    let response = harness
        .send(
            request("POST", "bugs.example.net", "/api/v1/reports/1/plus-one")
                .header("content-type", "application/json")
                .body(Body::from(serde_json::json!({ "pow": pow }).to_string()))
                .unwrap(),
        )
        .await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(body_text(response).await, r#"{"plus_one_count":1}"#);
}
