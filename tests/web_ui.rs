//! The page shell, navigation and the links between public and admin pages (web-ui;
//! change ui-redesign). Every HTML body read here is also checked against the CSP's rules
//! by `body_text`.

mod support;

use axum::http::StatusCode;
use support::*;

/// Projects a (1), b (2) and c (3); report 12 of a is open, 13 is pending.
async fn world(harness: &Harness) {
    harness
        .exec(
            "INSERT INTO projects (id, slug, name, created_at) VALUES
                 (1, 'a', 'Alpha', 1), (2, 'b', 'Beta', 1), (3, 'c', 'Gamma', 1)",
            vec![],
        )
        .await;
    harness
        .exec(
            "INSERT INTO reports (project_id, number, kind, title, body, status, source_key,
                 status_changed_at, created_at, updated_at)
             VALUES (1, 12, 'bug', 'Crash on save', 'Body', 'open', NULL, 1, 1, 1),
                    (1, 13, 'bug', 'Secret pending', 'Body', 'pending', zeroblob(32), 1, 1, 1)",
            vec![],
        )
        .await;
}

async fn page(harness: &Harness, browser: &Browser, path: &str) -> String {
    let response = harness.get_as(browser, path).await;
    assert_eq!(response.status(), StatusCode::OK, "{path}");
    body_text(response).await
}

#[test]
fn the_csp_check_catches_planted_markup() {
    assert_within_csp(r#"<p class="x">ok</p><script src="/static/a.js" defer></script>"#);
    for planted in [
        r#"<p style="color:red">x</p>"#,
        r#"<P STYLE='color:red'>x</P>"#,
        "<style>p{}</style>",
        "<script>alert(1)</script>",
        r#"<img src="x" onerror="alert(1)">"#,
        r#"<img src="data:image/png;base64,AAAA">"#,
        r#"<a href=" javascript:alert(1)">x</a>"#,
    ] {
        let caught = std::panic::catch_unwind(|| assert_within_csp(planted));
        assert!(caught.is_err(), "{planted}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn maintainer_finds_their_way() {
    let harness = Harness::new();
    world(&harness).await;
    let maintainer = harness.account("m@example.org", "maintainer", false).await;
    harness
        .exec(
            "INSERT INTO project_members (user_id, project_id) VALUES (?1, 1), (?1, 2)",
            vec![maintainer.id.into()],
        )
        .await;
    let browser = harness.sign_in(&maintainer).await;
    let report = page(&harness, &browser, "/admin/p/a/r/12").await;
    // The top bar: the dashboard, a switcher with A and B only, no admin sections.
    assert!(report.contains(r#"<a class="nav-link" href="/admin">Dashboard</a>"#));
    assert!(
        report.contains(r#"href="/admin/p/a" aria-current="page">Alpha"#)
            && report.contains(r#"href="/admin/p/b">Beta"#)
            && !report.contains("/admin/p/c"),
        "{report}"
    );
    for admin_only in ["/admin/projects", "/admin/users", "/admin/audit"] {
        assert!(!report.contains(admin_only), "{admin_only}");
    }
    // The breadcrumbs: Dashboard, then the project, both links, then the report.
    assert!(report.contains(
        r#"<ol class="crumbs"><li><a href="/admin">Dashboard</a></li><li><a href="/admin/p/a?status=open">Alpha</a></li><li aria-current="page">#12</li></ol>"#
    ));
    // "Sign out" only inside the account menu.
    assert_eq!(report.matches("Sign out").count(), 1);
    let menu = &report[report
        .find(r#"<details class="menu menu-end account">"#)
        .unwrap()..];
    assert!(menu[..menu.find("</details>").unwrap()].contains("Sign out"));
    // Each admin section marks itself.
    let admin = harness.account("admin@example.org", "admin", true).await;
    let browser = harness.sign_in(&admin).await;
    for (path, link) in [
        ("/admin", r#"href="/admin" aria-current="page">Dashboard"#),
        (
            "/admin/projects",
            r#"href="/admin/projects" aria-current="page">Projects"#,
        ),
        (
            "/admin/users",
            r#"href="/admin/users" aria-current="page">Users"#,
        ),
        (
            "/admin/audit",
            r#"href="/admin/audit" aria-current="page">Audit log"#,
        ),
    ] {
        let body = page(&harness, &browser, path).await;
        assert!(body.contains(link), "{path}");
        assert!(body.contains(r#"href="/admin/p/c">Gamma"#), "{path}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn visitor_lands_on_a_filtered_list() {
    let harness = Harness::new();
    world(&harness).await;
    harness
        .exec(
            "UPDATE projects SET features_enabled = 1 WHERE id = 1",
            vec![],
        )
        .await;
    let list = body_text(harness.get(MAIN_HOST, "/p/a/?status=closed&kind=bug").await).await;
    assert!(list.contains(r#"<a class="brand" href="/p/a/">"#), "{list}");
    assert!(list.contains(r#"href="/p/a/new">"#) && list.contains("New report"));
    assert!(list.contains(r#"href="/p/a/?status=closed&amp;kind=bug" aria-current="page">Closed"#));
    assert!(list.contains(r#"kind=bug" aria-current="page"><svg"#) && list.contains("Bugs</a>"));
    // A report page leads back home.
    let report = body_text(harness.get(MAIN_HOST, "/p/a/r/12").await).await;
    assert!(
        report.contains(r#"<a class="back" href="/p/a/">"#),
        "{report}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn admin_moves_between_the_two_sides() {
    let harness = Harness::new();
    world(&harness).await;
    let admin = harness.account("admin@example.org", "admin", true).await;
    let browser = harness.sign_in(&admin).await;
    let report = page(&harness, &browser, "/admin/p/a/r/12").await;
    assert!(report.contains(r#"href="/p/a/r/12">"#), "{report}");
    let list = page(&harness, &browser, "/admin/p/a").await;
    assert!(list.contains(r#"href="/p/a/">"#), "{list}");
    // A pending report has no public page to link to.
    let pending = page(&harness, &browser, "/admin/p/a/r/13").await;
    assert!(!pending.contains(r#"href="/p/a/r/13""#) && pending.contains("Not public"));
    // The public side links back, for every visitor alike.
    let public = body_text(harness.get(MAIN_HOST, "/p/a/r/12").await).await;
    assert!(public.contains(r#"href="/admin/p/a/r/12""#), "{public}");
    let home = body_text(harness.get(MAIN_HOST, "/p/a/").await).await;
    assert!(home.contains(r#"href="/admin/p/a""#), "{home}");
    // Without +1, whose challenge is fresh per request, a session changes no byte.
    harness
        .exec(
            "UPDATE projects SET plus_one_enabled = 0 WHERE id = 1",
            vec![],
        )
        .await;
    let anonymous = body_text(harness.get(MAIN_HOST, "/p/a/r/12").await).await;
    let signed_in = body_text(harness.get_as(&browser, "/p/a/r/12").await).await;
    assert_eq!(signed_in, anonymous);
    // On its own domain, the click would be cross-site: no admin link there.
    harness
        .exec(
            "UPDATE projects SET public_host = 'bugs.example.net' WHERE id = 1",
            vec![],
        )
        .await;
    kohaku::routing::hosts::refresh(&harness.app).await.unwrap();
    let report = page(&harness, &browser, "/admin/p/a/r/12").await;
    assert!(
        report.contains(r#"href="https://bugs.example.net/r/12">"#),
        "{report}"
    );
    let public = body_text(harness.get("bugs.example.net", "/r/12").await).await;
    assert!(!public.contains("/admin"), "{public}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn attacker_probes_for_private_reports_through_the_admin_links() {
    let harness = Harness::new();
    world(&harness).await;
    let manage = harness.get(MAIN_HOST, "/admin/p/a/r/12").await;
    assert_eq!(manage.status(), StatusCode::SEE_OTHER);
    assert_eq!(header_values(&manage, "location"), ["/admin/login"]);
    let pending = harness.get(MAIN_HOST, "/p/a/r/13").await;
    let missing = harness.get(MAIN_HOST, "/p/a/r/99").await;
    assert_eq!(pending.status(), StatusCode::NOT_FOUND);
    assert!(header_values(&pending, "set-cookie").is_empty());
    assert_eq!(body_text(pending).await, body_text(missing).await);
    // A session changes nothing on public pages.
    let admin = harness.account("admin@example.org", "admin", true).await;
    let browser = harness.sign_in(&admin).await;
    let anonymous = harness.get(MAIN_HOST, "/p/a/").await;
    let with_session = harness.get_as(&browser, "/p/a/").await;
    assert!(header_values(&with_session, "set-cookie").is_empty());
    assert_eq!(body_text(anonymous).await, body_text(with_session).await);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn every_page_offers_the_appearance_switch() {
    let harness = Harness::new();
    world(&harness).await;
    let admin = harness.account("admin@example.org", "admin", true).await;
    let browser = harness.sign_in(&admin).await;
    for path in [
        "/",
        "/admin/login",
        "/p/a/",
        "/p/a/r/12",
        "/p/a/new",
        "/does-not-exist",
    ] {
        let body = body_text(harness.get(MAIN_HOST, path).await).await;
        assert!(
            body.contains(r#"<div class="appearance" role="group""#),
            "{path}"
        );
        assert!(
            body.contains(r##"<a class="skip" href="#main">"##),
            "{path}"
        );
        assert!(body.contains("https://github.com/Dakes/Kohaku"), "{path}");
        // The choice lives in the browser: no page is rendered with one.
        assert!(!body.contains("data-appearance="), "{path}");
    }
    let body = page(&harness, &browser, "/admin/account").await;
    assert!(body.contains(r#"<div class="appearance" role="group""#));
}

/// The innermost rule blocks of a stylesheet: (selector, declarations).
fn rules(css: &str) -> Vec<(String, String)> {
    let mut text = String::new();
    let mut rest = css;
    while let Some(start) = rest.find("/*") {
        text.push_str(&rest[..start]);
        rest = &rest[start + rest[start..].find("*/").unwrap() + 2..];
    }
    text.push_str(rest);
    let mut found = Vec::new();
    let mut selector_start = 0;
    for (at, c) in text.char_indices() {
        match c {
            '{' => {
                let body_start = at + 1;
                let body_end = body_start + text[body_start..].find(['{', '}']).unwrap();
                if text[body_end..].starts_with('}') {
                    let selector = text[selector_start..at].trim().to_owned();
                    found.push((selector, text[body_start..body_end].to_owned()));
                }
                selector_start = body_start;
            }
            '}' | ';' => selector_start = at + 1,
            _ => {}
        }
    }
    found
}

fn declarations(body: &str) -> Vec<(String, String)> {
    body.split(';')
        .filter_map(|d| d.split_once(':'))
        .map(|(name, value)| (name.trim().to_owned(), value.trim().to_owned()))
        .filter(|(name, _)| name.starts_with("--"))
        .collect()
}

fn luminance(hex: &str) -> f64 {
    let hex = hex.strip_prefix('#').unwrap();
    assert_eq!(hex.len(), 6, "{hex}");
    let channel = |i: usize| {
        let c = f64::from(u8::from_str_radix(&hex[i..i + 2], 16).unwrap()) / 255.0;
        if c <= 0.03928 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * channel(0) + 0.7152 * channel(2) + 0.0722 * channel(4)
}

fn contrast(a: &str, b: &str) -> f64 {
    let (a, b) = (luminance(a), luminance(b));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

const THEMES: [&str; 8] = [
    "amber", "green", "teal", "blue", "indigo", "violet", "pink", "graphite",
];

#[test]
fn every_theme_meets_the_contrast_minimums() {
    let css =
        std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/static/kohaku.css")).unwrap();
    let rules = rules(&css);
    let block = |selector: &str| -> Vec<(String, String)> {
        let found: Vec<_> = rules.iter().filter(|(s, _)| s == selector).collect();
        assert_eq!(found.len(), 1, "{selector}");
        declarations(&found[0].1)
    };
    let light: Vec<_> = rules
        .iter()
        .filter(|(s, body)| s == ":root" && body.contains("--bg:"))
        .flat_map(|(_, body)| declarations(body))
        .collect();
    let dark = block(r#":root[data-appearance="dark"]"#);
    // The system's dark mode applies the very same tokens.
    assert_eq!(block(r#":root:not([data-appearance="light"])"#), dark);
    for theme in THEMES {
        let own = format!(r#"[data-theme="{theme}"]"#);
        let palette: Vec<(String, String)> = rules
            .iter()
            .filter(|(s, _)| s.split(',').any(|part| part.trim() == own))
            .flat_map(|(_, body)| declarations(body))
            .collect();
        for (appearance, mapping) in [("light", &light), ("dark", &dark)] {
            let resolve = |name: &str| -> String {
                let mut value = name.to_owned();
                for _ in 0..4 {
                    let Some(var) = value.strip_prefix("var(").and_then(|v| v.strip_suffix(')'))
                    else {
                        break;
                    };
                    value = mapping
                        .iter()
                        .chain(palette.iter())
                        .rev()
                        .find(|(n, _)| n == var)
                        .map(|(_, v)| v.clone())
                        .unwrap_or_else(|| panic!("{theme} {appearance}: {var}"));
                }
                value
            };
            let token = |name: &str| resolve(&format!("var({name})"));
            let text_pairs = [
                ("--text", "--bg"),
                ("--text", "--surface"),
                ("--text", "--surface-2"),
                ("--muted", "--bg"),
                ("--muted", "--surface"),
                ("--muted", "--surface-2"),
                ("--faint", "--bg"),
                ("--faint", "--surface"),
                ("--faint", "--surface-2"),
                ("--accent", "--bg"),
                ("--accent", "--surface"),
                ("--on-accent", "--accent-solid"),
                ("--on-accent", "--accent-solid-hover"),
                ("--accent-soft-text", "--accent-soft"),
                ("--danger", "--surface"),
                ("--danger", "--danger-soft"),
                ("--on-danger", "--danger-solid"),
                ("--success", "--success-soft"),
                ("--warning", "--warning-soft"),
                ("--info", "--info-soft"),
                ("--st-pending", "--st-pending-soft"),
                ("--st-open", "--st-open-soft"),
                ("--st-progress", "--st-progress-soft"),
                ("--st-fixed", "--st-fixed-soft"),
                ("--st-closed", "--st-closed-soft"),
                ("--st-spam", "--st-spam-soft"),
                ("--kind-bug", "--kind-bug-soft"),
                ("--kind-feature", "--kind-feature-soft"),
            ];
            for (fg, bg) in text_pairs {
                let ratio = contrast(&token(fg), &token(bg));
                assert!(
                    ratio >= 4.5,
                    "{theme} {appearance}: {fg} on {bg} is {ratio:.2}"
                );
            }
            for bg in ["--bg", "--surface"] {
                let ratio = contrast(&token("--focus"), &token(bg));
                assert!(
                    ratio >= 3.0,
                    "{theme} {appearance}: --focus on {bg} is {ratio:.2}"
                );
            }
        }
    }
}

fn theme_of(page: &str) -> &str {
    let start = page.find("data-theme=\"").unwrap() + 12;
    &page[start..start + page[start..].find('"').unwrap()]
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn maintainer_and_visitor_see_the_project_colours() {
    let harness = Harness::new();
    world(&harness).await;
    harness
        .exec("UPDATE projects SET theme = 'teal' WHERE id = 1", vec![])
        .await;
    let admin = harness.account("admin@example.org", "admin", true).await;
    let browser = harness.sign_in(&admin).await;
    for path in ["/p/a/", "/p/a/r/12", "/p/a/new"] {
        let page = body_text(harness.get(MAIN_HOST, path).await).await;
        assert_eq!(theme_of(&page), "teal", "{path}");
    }
    for path in ["/admin/p/a", "/admin/p/a/r/12", "/admin/p/a/settings"] {
        assert_eq!(
            theme_of(&page(&harness, &browser, path).await),
            "teal",
            "{path}"
        );
    }
    for path in ["/admin", "/admin/users", "/admin/p/b"] {
        assert_eq!(
            theme_of(&page(&harness, &browser, path).await),
            "amber",
            "{path}"
        );
    }
    // The settings page offers every theme, the current one checked.
    let settings = page(&harness, &browser, "/admin/p/a/settings").await;
    for theme in THEMES {
        assert!(settings.contains(&format!(r#"value="{theme}""#)), "{theme}");
    }
    assert!(settings.contains(r#"value="teal" required checked>"#));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn error_pages_do_not_reveal_the_project() {
    let harness = Harness::new();
    world(&harness).await;
    harness
        .exec("UPDATE projects SET theme = 'teal' WHERE id = 1", vec![])
        .await;
    let pending = harness.get(MAIN_HOST, "/p/a/r/13").await;
    let missing = harness.get(MAIN_HOST, "/p/a/r/99").await;
    assert_eq!(pending.status(), StatusCode::NOT_FOUND);
    let (pending, missing) = (body_text(pending).await, body_text(missing).await);
    assert_eq!(pending, missing);
    assert_eq!(theme_of(&pending), "amber");
}

/// web-ui "Every rendered page is checked", with markup in every user string: a
/// main-host project, so its public pages carry the public header and "Manage".
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn pages_with_hostile_user_text_stay_within_the_csp() {
    const HOSTILE: &str = r#"<script>x</script><img src=x onerror=alert(1)>" onload="x' style='a"#;
    let harness = Harness::new();
    let text = |s: &str| rusqlite::types::Value::Text(s.to_owned());
    harness
        .exec(
            "INSERT INTO projects (id, slug, name, security_contact, privacy_notice,
                 features_enabled, created_at)
             VALUES (1, 'a', ?1, ?1, ?1, 1, 1)",
            vec![text(HOSTILE)],
        )
        .await;
    harness
        .exec(
            "INSERT INTO reports (project_id, number, kind, title, body, status, close_reason,
                 source_key, status_changed_at, created_at, updated_at)
             VALUES (1, 1, 'bug', ?1, ?1, 'open', NULL, NULL, 1, 1, 1),
                    (1, 2, 'feature', ?1, ?1, 'closed', ?1, NULL, 1, 1, 1),
                    (1, 3, 'bug', ?1, ?1, 'pending', NULL, zeroblob(32), 1, 1, 1)",
            vec![text(HOSTILE)],
        )
        .await;
    harness
        .exec(
            "INSERT INTO report_notes (report_id, body, created_at, updated_at)
             SELECT id, ?1, 1, 1 FROM reports",
            vec![text(HOSTILE)],
        )
        .await;
    let admin = harness.account("admin@example.org", "admin", true).await;
    let browser = harness.sign_in(&admin).await;
    let mut pages = Vec::new();
    for path in [
        "/p/a/",
        "/p/a/?status=closed",
        "/p/a/r/1",
        "/p/a/r/2",
        "/p/a/new",
        "/p/a/r/3",
    ] {
        pages.push((path, body_text(harness.get(MAIN_HOST, path).await).await));
    }
    for path in [
        "/admin",
        "/admin/p/a",
        "/admin/p/a?status=pending",
        "/admin/p/a/r/1",
        "/admin/p/a/r/2",
        "/admin/p/a/r/3",
        "/admin/p/a/settings",
        "/admin/projects",
        "/admin/audit",
        "/admin/users",
    ] {
        pages.push((path, page(&harness, &browser, path).await));
    }
    for (path, body) in pages {
        assert!(!body.contains("<script>x"), "{path}");
        assert!(!body.contains("<img src=x"), "{path}");
        // An attribute breakout would show as a handler, which body_text refuses.
    }
}
