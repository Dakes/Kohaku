//! Setup links, the first admin, invitations, grants, disabling, 2FA resets and the 2FA
//! requirement, and rekey (users-and-invites; change users-and-invites).

mod support;

use std::ffi::OsString;

use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::routing::get;
use kohaku::auth::access::ProjectAccess;
use kohaku::auth::totp::{Seed, code, step_at};
use kohaku::cli::{Command, execute};
use kohaku::keys::sha256;
use kohaku::routing::table::{Access, Cap, table};
use support::*;

const ORIGIN: &str = "https://kohaku.example.org";

/// Runs a command against the harness's data directory; stdout as text.
fn run(harness: &Harness, command: Command) -> (Result<(), String>, String) {
    run_with(harness, command, TEST_SECRET)
}

fn run_with(harness: &Harness, command: Command, secret: &str) -> (Result<(), String>, String) {
    let vars = [
        ("KOHAKU_SECRET", secret.to_owned()),
        ("KOHAKU_BASE_URL", ORIGIN.to_owned()),
    ];
    let lookup = move |name: &str| {
        vars.iter()
            .find(|(n, _)| *n == name)
            .map(|(_, v)| OsString::from(v))
    };
    let mut stdout = Vec::new();
    let result = tokio::task::block_in_place(|| {
        execute(
            command,
            &lookup,
            &harness.data,
            &mut std::io::empty(),
            &mut stdout,
        )
    })
    .map_err(|e| e.to_string());
    (result, String::from_utf8(stdout).unwrap())
}

fn path_of(link: &str) -> String {
    link.trim_end()
        .strip_prefix(ORIGIN)
        .expect("a main-host link")
        .to_owned()
}

/// `(actor_label actor_id action target_type target_id)` of every audit entry.
async fn audit(harness: &Harness) -> Vec<String> {
    harness
        .app
        .db
        .read(|c| {
            c.prepare(
                "SELECT actor_label || ' ' || coalesce(actor_id, '-') || ' ' || action || ' '
                     || target_type || ' ' || coalesce(target_id, '-')
                 FROM audit_log ORDER BY id",
            )?
            .query_map([], |r| r.get(0))?
            .collect()
        })
        .await
        .unwrap()
}

/// The link's account id (reserved id for an invitation) and enrollment nonce.
async fn link_seed(harness: &Harness, path: &str) -> Seed {
    let token = path.rsplit('/').next().unwrap().to_owned();
    let hash = sha256(token.as_bytes()).to_vec();
    let (id, nonce): (i64, Vec<u8>) = harness
        .app
        .db
        .read(move |c| {
            c.query_row(
                "SELECT coalesce(user_id, invite_user_id), totp_nonce FROM tokens
                 WHERE token_hash = ?1",
                [hash],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
        })
        .await
        .unwrap();
    Seed::derive(&secret(), id, &nonce)
}

/// Posts a link's form from a new browser.
async fn post_link(
    harness: &Harness,
    path: &str,
    password: &str,
    code: &str,
) -> (StatusCode, String) {
    let response = harness
        .send(form_request(
            path,
            &Browser::new(),
            &[
                ("password", password),
                ("password_again", password),
                ("code", code),
            ],
        ))
        .await;
    (response.status(), body_text(response).await)
}

async fn login(harness: &Harness, email: &str, password: &str, code: &str) -> StatusCode {
    harness
        .login_as(&mut Browser::new(), email, password, code)
        .await
        .status()
}

async fn admin(harness: &Harness) -> (TestAccount, Browser) {
    let account = harness.account("admin@example.org", "admin", true).await;
    let browser = harness.sign_in(&account).await;
    (account, browser)
}

async fn project(harness: &Harness, slug: &str) -> i64 {
    let slug = slug.to_owned();
    harness
        .app
        .db
        .write(move |tx| {
            tx.query_row(
                "INSERT INTO projects (slug, name, created_at) VALUES (?1, upper(?1), 1)
                 RETURNING id",
                [slug],
                |r| r.get(0),
            )
        })
        .await
        .unwrap()
}

/// The invitation link in the newest invitation mail to `email`.
async fn invitation_link(harness: &Harness, email: &str) -> String {
    let email = email.to_owned();
    let body: String = harness
        .app
        .db
        .read(move |c| {
            c.query_row(
                "SELECT body FROM outbox WHERE kind = 'account_invite' AND address = ?1
                 ORDER BY id DESC LIMIT 1",
                [email],
                |r| r.get(0),
            )
        })
        .await
        .unwrap();
    let start = body
        .find("https://kohaku.example.org/admin/invite/")
        .unwrap();
    path_of(body[start..].lines().next().unwrap())
}

async fn invite(
    harness: &Harness,
    browser: &Browser,
    email: &str,
    projects: &[i64],
) -> axum::http::Response<axum::body::Body> {
    let ids: Vec<String> = projects.iter().map(i64::to_string).collect();
    let mut fields = vec![("email", email)];
    fields.extend(ids.iter().map(|id| ("project", id.as_str())));
    harness
        .post_as(browser, "/admin/users/invite", &fields)
        .await
}

async fn user_id(harness: &Harness, email: &str) -> Option<i64> {
    let email = email.to_owned();
    harness
        .app
        .db
        .read(move |c| {
            use rusqlite::OptionalExtension;
            c.query_row("SELECT id FROM users WHERE email = ?1", [email], |r| {
                r.get(0)
            })
            .optional()
        })
        .await
        .unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn bootstrapping_twice() {
    let harness = Harness::new();
    let (result, stdout) = run(
        &harness,
        Command::AdminCreate(" Owner@Example.org".to_owned()),
    );
    assert_eq!(result, Ok(()));
    assert_eq!(stdout.lines().count(), 1);
    assert!(
        stdout.starts_with("https://kohaku.example.org/admin/setup/") && stdout.ends_with('\n')
    );
    let path = path_of(&stdout);
    // No password yet: every login fails generically.
    assert_eq!(login(&harness, "owner@example.org", "", "").await, 200);

    let (result, again) = run(
        &harness,
        Command::AdminCreate("other@example.org".to_owned()),
    );
    assert!(
        result
            .unwrap_err()
            .contains("an admin account exists already")
    );
    assert_eq!(again, "");
    let (result, _) = run(&harness, Command::AdminCreate("not an address".to_owned()));
    assert!(result.unwrap_err().contains("not valid"));
    assert_eq!(harness.count("SELECT count(*) FROM users").await, 1);
    // The database itself refuses a second admin.
    let refused = harness
        .app
        .db
        .write(|tx| {
            tx.execute(
                "INSERT INTO users (email, role, created_at) VALUES ('x@example.org', 'admin', 1)",
                [],
            )
        })
        .await;
    assert!(refused.is_err());

    // The setup page asks the admin to enroll.
    let page = body_text(harness.get(MAIN_HOST, &path).await).await;
    assert!(page.contains("owner@example.org"));
    assert!(page.contains(r#"<svg class="qr""#));
    assert!(page.contains(r#"name="code""#));
    let password = "the owner's first password";
    let seed = link_seed(&harness, &path).await;
    let codes = [
        String::new(),
        code(&seed, step_at(harness.now()) + 5),
        "123456".to_owned(),
    ];
    for wrong in &codes {
        let (status, page) = post_link(&harness, &path, password, wrong).await;
        assert_eq!(status, 200);
        assert!(page.contains("That code is not right"), "{wrong:?}");
    }
    assert_eq!(
        harness
            .count("SELECT count(*) FROM users WHERE password_hash IS NOT NULL")
            .await,
        0,
        "no password set while the code is wrong"
    );
    let now_code = code(&seed, step_at(harness.now()));
    let (status, page) = post_link(&harness, &path, password, &now_code).await;
    assert_eq!(status, 200);
    assert!(page.contains("Recovery codes"));
    assert_eq!(page.matches("<li><code>").count(), 10);
    assert_eq!(
        harness.count("SELECT count(*) FROM recovery_codes").await,
        10
    );
    assert_eq!(harness.count("SELECT count(*) FROM sessions").await, 0);
    // Used: the link is gone, and the code of that step cannot sign in again.
    let (_, replay) = post_link(&harness, &path, password, &now_code).await;
    assert!(replay.contains("Link invalid or expired"));
    assert_eq!(
        login(&harness, "owner@example.org", password, &now_code).await,
        200
    );
    harness.advance(30);
    let next = code(&seed, step_at(harness.now()));
    assert_eq!(
        login(&harness, "owner@example.org", password, &next).await,
        303
    );
    assert_eq!(
        audit(&harness).await,
        ["cli - user.create user 1", "admin 1 user.setup user 1"]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn link_holder_races_or_replays() {
    let harness = Harness::new();
    let maintainer = harness.account("m@example.org", "maintainer", false).await;
    let reset = || Command::AdminReset2fa("m@example.org".to_owned());
    let (result, stdout) = run(&harness, reset());
    assert_eq!(result, Ok(()));
    let path = path_of(&stdout);
    // A maintainer need not enroll: no QR code.
    let page = body_text(harness.get(MAIN_HOST, &path).await).await;
    assert!(page.contains("Set up your account") && !page.contains("class=\"qr\""));

    let (first, second) = tokio::join!(
        post_link(&harness, &path, "first new password", ""),
        post_link(&harness, &path, "second new password", "")
    );
    let done = [&first, &second]
        .iter()
        .filter(|(_, page)| page.contains("Account set up"))
        .count();
    assert_eq!(done, 1, "exactly one post sets the password");
    let winner = if first.1.contains("Account set up") {
        "first new password"
    } else {
        "second new password"
    };
    let (_, after) = post_link(&harness, &path, "third new password", "").await;
    assert!(after.contains("Link invalid or expired"));
    assert_eq!(login(&harness, &maintainer.email, winner, "").await, 303);

    // A newer link replaces the older; an hour-old link is dead.
    let (_, older) = run(&harness, reset());
    let (_, newer) = run(&harness, reset());
    let (_, page) = post_link(&harness, &path_of(&older), "fourth new password", "").await;
    assert!(page.contains("Link invalid or expired"));
    // The command stamps real time, a little after the harness clock stopped.
    harness.advance(3600 + 60);
    let (_, page) = post_link(&harness, &path_of(&newer), "fourth new password", "").await;
    assert!(page.contains("Link invalid or expired"));
    let invalid = body_text(harness.get(MAIN_HOST, &path_of(&newer)).await).await;
    assert!(invalid.contains("Link invalid or expired"));
    assert_eq!(login(&harness, &maintainer.email, winner, "").await, 303);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn maintainer_lost_their_phone() {
    let harness = Harness::new();
    let (_, admin_browser) = admin(&harness).await;
    let maintainer = harness.account("m@example.org", "maintainer", true).await;
    let browser = harness.sign_in(&maintainer).await;
    harness
        .exec(
            "INSERT INTO recovery_codes (user_id, code_hash) VALUES (?1, zeroblob(32))",
            vec![maintainer.id.into()],
        )
        .await;
    let response = harness
        .post_as(
            &admin_browser,
            &format!("/admin/users/{}/reset-2fa", maintainer.id),
            &[],
        )
        .await;
    assert_eq!(response.status(), 200);
    let page = body_text(response).await;
    let start = page
        .find("https://kohaku.example.org/admin/setup/")
        .unwrap();
    let path = path_of(&page[start..start + page[start..].find('<').unwrap()]);
    // The old session and codes stop working at once.
    assert_eq!(harness.get_as(&browser, "/admin").await.status(), 303);
    assert_eq!(
        harness
            .count("SELECT count(*) FROM recovery_codes WHERE user_id = 2")
            .await,
        0
    );
    assert_eq!(
        harness
            .count("SELECT count(*) FROM users WHERE id = 2 AND totp_nonce IS NULL")
            .await,
        1
    );
    let (_, done) = post_link(&harness, &path, "a brand new password", "").await;
    assert!(done.contains("Account set up") && !done.contains("Recovery codes"));
    assert_eq!(
        login(&harness, &maintainer.email, PASSWORD, "").await,
        200,
        "the old password is replaced"
    );
    assert_eq!(
        login(&harness, &maintainer.email, "a brand new password", "").await,
        303
    );
    let entries = audit(&harness).await;
    assert_eq!(
        &entries[entries.len() - 2..],
        [
            "admin 1 user.totp_reset user 2",
            "maintainer 2 user.setup user 2"
        ]
    );
    // The admin's own 2FA is reset only from the command line.
    let response = harness
        .post_as(&admin_browser, "/admin/users/1/reset-2fa", &[])
        .await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    let (result, stdout) = run(
        &harness,
        Command::AdminReset2fa("admin@example.org".to_owned()),
    );
    assert_eq!(result, Ok(()));
    assert!(stdout.contains("/admin/setup/"));
    assert_eq!(
        audit(&harness).await.last().unwrap(),
        "cli - user.totp_reset user 1"
    );
    let (result, _) = run(
        &harness,
        Command::AdminReset2fa("nobody@example.org".to_owned()),
    );
    assert_eq!(result.unwrap_err(), "no account has that email address");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn invitations_are_mailed_replaced_and_revoked() {
    let harness = Harness::new();
    let (_, browser) = admin(&harness).await;
    let a = project(&harness, "alpha").await;
    for (email, message) in [
        (
            "admin@example.org",
            "An account has that email address already.",
        ),
        (
            "Admin@Example.org ",
            "An account has that email address already.",
        ),
        ("not an address", "The email address is not valid."),
    ] {
        let response = invite(&harness, &browser, email, &[a]).await;
        assert_eq!(
            response.status(),
            StatusCode::UNPROCESSABLE_ENTITY,
            "{email}"
        );
        assert!(body_text(response).await.contains(message), "{email}");
    }
    assert_eq!(
        harness
            .count("SELECT count(*) FROM tokens WHERE purpose = 'invite'")
            .await,
        0
    );
    let response = invite(&harness, &browser, " New@Example.org", &[a]).await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    let first = invitation_link(&harness, "new@example.org").await;
    let body: String = harness
        .app
        .db
        .read(|c| {
            c.query_row(
                "SELECT subject || '\n' || body FROM outbox WHERE kind = 'account_invite'",
                [],
                |r| r.get(0),
            )
        })
        .await
        .unwrap();
    assert!(body.contains(ORIGIN) && body.contains("48 hours"));
    assert!(
        !body.contains("ALPHA") && !body.contains("alpha"),
        "no project names"
    );
    // Inviting again replaces the pending invitation and its unsent mail.
    let response = invite(&harness, &browser, "new@example.org", &[]).await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    let second = invitation_link(&harness, "new@example.org").await;
    assert_ne!(first, second);
    assert_eq!(
        harness
            .count("SELECT count(*) FROM outbox WHERE kind = 'account_invite'")
            .await,
        1
    );
    let (_, page) = post_link(&harness, &first, "a good long password", "").await;
    assert!(page.contains("Link invalid or expired"));
    let users = body_text(harness.get_as(&browser, "/admin/users").await).await;
    assert!(users.contains("new@example.org"));
    assert_eq!(users.matches(">Revoke<").count(), 1);
    assert!(
        !users.contains(second.rsplit('/').next().unwrap()),
        "no token shown"
    );
    // Revoking makes the link invalid at once and drops the mail.
    let id = harness
        .count("SELECT id FROM tokens WHERE purpose = 'invite' AND used_at IS NULL")
        .await;
    let response = harness
        .post_as(&browser, &format!("/admin/users/invites/{id}/revoke"), &[])
        .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    let page = body_text(harness.get(MAIN_HOST, &second).await).await;
    assert!(page.contains("Link invalid or expired"));
    assert_eq!(
        harness
            .count("SELECT count(*) FROM outbox WHERE kind = 'account_invite'")
            .await,
        0
    );
    assert_eq!(user_id(&harness, "new@example.org").await, None);
    let entries = audit(&harness).await;
    assert_eq!(
        entries,
        [
            "admin 1 invite.create invite 1",
            "admin 1 invite.create invite 2",
            "admin 1 invite.revoke invite 2"
        ]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn granted_project_deleted_before_acceptance() {
    let harness = Harness::new();
    let (_, browser) = admin(&harness).await;
    let a = project(&harness, "alpha").await;
    let b = project(&harness, "beta").await;
    invite(&harness, &browser, "new@example.org", &[a, b]).await;
    let path = invitation_link(&harness, "new@example.org").await;
    let page = body_text(harness.get(MAIN_HOST, &path).await).await;
    assert!(page.contains("Accept the invitation") && !page.contains("class=\"qr\""));
    harness
        .exec("DELETE FROM projects WHERE id = ?1", vec![b.into()])
        .await;
    let (_, done) = post_link(&harness, &path, "a good long password", "").await;
    assert!(done.contains("Account created"), "{done}");
    let id = user_id(&harness, "new@example.org").await.unwrap();
    let grants = harness
        .app
        .db
        .read(move |c| {
            c.prepare("SELECT project_id FROM project_members WHERE user_id = ?1")?
                .query_map([id], |r| r.get::<_, i64>(0))?
                .collect::<rusqlite::Result<Vec<_>>>()
        })
        .await
        .unwrap();
    assert_eq!(grants, [a]);
    // The admin is told, without the address.
    let (to, body): (i64, String) = harness
        .app
        .db
        .read(|c| {
            c.query_row(
                "SELECT user_id, body FROM outbox WHERE kind = 'account_invite_accepted'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
        })
        .await
        .unwrap();
    assert_eq!(to, 1);
    assert!(!body.contains("new@example.org") && body.contains("/admin/users"));
    assert_eq!(
        audit(&harness).await.last().unwrap(),
        &format!("maintainer {id} invite.accept user {id}")
    );
    let mut new = Browser::new();
    let response = harness
        .login_as(&mut new, "new@example.org", "a good long password", "")
        .await;
    assert_eq!(response.status(), 303);
    new.csrf = csrf_of(&body_text(harness.get_as(&new, "/admin").await).await);
    let home = body_text(harness.get_as(&new, "/admin").await).await;
    assert!(
        home.contains(">ALPHA</a></h2>") && !home.contains("beta"),
        "{home}"
    );
    // Used: the link is dead and no second account appears.
    let (_, again) = post_link(&harness, &path, "another long password", "").await;
    assert!(again.contains("Link invalid or expired"));
    assert_eq!(harness.count("SELECT count(*) FROM users").await, 2);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn attacker_holds_an_old_or_revoked_link() {
    let harness = Harness::new();
    let (_, browser) = admin(&harness).await;
    invite(&harness, &browser, "old@example.org", &[]).await;
    let old = invitation_link(&harness, "old@example.org").await;
    harness.advance(48 * 3600);
    let (_, page) = post_link(&harness, &old, "a good long password", "").await;
    assert!(page.contains("Link invalid or expired"));
    let malformed = "/admin/invite/not-a-token";
    let (_, page) = post_link(&harness, malformed, "a good long password", "").await;
    assert!(page.contains("Link invalid or expired"));
    // Sign in again: the admin's session expired with the clock.
    let (_, browser) = admin_again(&harness).await;
    invite(&harness, &browser, "used@example.org", &[]).await;
    let used = invitation_link(&harness, "used@example.org").await;
    post_link(&harness, &used, "a good long password", "").await;
    let (_, page) = post_link(&harness, &used, "a good long password", "").await;
    assert!(page.contains("Link invalid or expired"));
    assert_eq!(harness.count("SELECT count(*) FROM users").await, 2);
    assert_eq!(user_id(&harness, "old@example.org").await, None);
}

async fn admin_again(harness: &Harness) -> (TestAccount, Browser) {
    let account = TestAccount {
        id: 1,
        email: "admin@example.org".to_owned(),
        nonce: harness
            .app
            .db
            .read(|c| {
                c.query_row("SELECT totp_nonce FROM users WHERE id = 1", [], |r| {
                    r.get::<_, Vec<u8>>(0)
                })
            })
            .await
            .unwrap()
            .try_into()
            .ok(),
    };
    let browser = harness.sign_in(&account).await;
    (account, browser)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn invitation_raced_against_revocation() {
    let harness = Harness::new();
    let (_, browser) = admin(&harness).await;
    let mut accepted_before = 0;
    for round in 0..6 {
        let email = format!("race{round}@example.org");
        invite(&harness, &browser, &email, &[]).await;
        let path = invitation_link(&harness, &email).await;
        let id = harness
            .count("SELECT max(id) FROM tokens WHERE purpose = 'invite'")
            .await;
        let revoke = format!("/admin/users/invites/{id}/revoke");
        let (_, _) = tokio::join!(
            post_link(&harness, &path, "a good long password", ""),
            harness.post_as(&browser, &revoke, &[])
        );
        let account = user_id(&harness, &email).await.is_some();
        let live = body_text(harness.get(MAIN_HOST, &path).await)
            .await
            .contains("Accept the invitation");
        assert!(!live, "round {round}: never a live invitation afterwards");
        let revoked = harness
            .count("SELECT count(*) FROM audit_log WHERE action = 'invite.revoke'")
            .await;
        let accepted = harness
            .count("SELECT count(*) FROM audit_log WHERE action = 'invite.accept'")
            .await;
        assert_eq!(
            revoked + accepted,
            round + 1,
            "round {round}: exactly one won"
        );
        assert_eq!(account, accepted > accepted_before, "round {round}");
        accepted_before = accepted;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn invitation_with_required_two_factor() {
    let harness = Harness::new();
    let (_, browser) = admin(&harness).await;
    harness
        .post_as(&browser, "/admin/users/require-2fa", &[("require", "on")])
        .await;
    invite(&harness, &browser, "new@example.org", &[]).await;
    let path = invitation_link(&harness, "new@example.org").await;
    // Another account made meanwhile does not take the invitation's reserved id.
    let other = harness
        .account("other@example.org", "maintainer", false)
        .await;
    let page = body_text(harness.get(MAIN_HOST, &path).await).await;
    assert!(page.contains("<svg class=\"qr\""));
    let (_, again) = post_link(&harness, &path, "a good long password", "").await;
    assert!(again.contains("That code is not right"));
    let seed = link_seed(&harness, &path).await;
    let now = code(&seed, step_at(harness.now()));
    let (_, done) = post_link(&harness, &path, "a good long password", &now).await;
    assert!(done.contains("Recovery codes"), "{done}");
    let id = user_id(&harness, "new@example.org").await.unwrap();
    assert!(id < other.id, "the reserved id");
    harness.advance(30);
    let next = code(&seed, step_at(harness.now()));
    assert_eq!(
        login(&harness, "new@example.org", "a good long password", "").await,
        200
    );
    assert_eq!(
        login(&harness, "new@example.org", "a good long password", &next).await,
        303
    );
}

/// A synthetic `Project(Moderate)` route answering the bound project's id.
fn probe_routes() -> Vec<kohaku::routing::table::Route> {
    let mut routes = table();
    let mut probe = synthetic_route(
        kohaku::routing::table::HostKind::Main,
        "/admin/p/{slug}/probe",
        get(
            |axum::Extension(access): axum::Extension<ProjectAccess>| async move {
                format!("project {} {}", access.project_id, access.slug).into_response()
            },
        ),
    );
    probe.access = Access::Project(Cap::Moderate);
    routes.insert(0, probe);
    routes
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn maintainer_probes_an_ungranted_project() {
    let harness = Harness::with(probe_routes(), &[]);
    let (_, admin_browser) = admin(&harness).await;
    let a = project(&harness, "a").await;
    let b = project(&harness, "b").await;
    let maintainer = harness.account("m@example.org", "maintainer", false).await;
    let response = harness
        .post_as(
            &admin_browser,
            &format!("/admin/users/{}/grants", maintainer.id),
            &[("project", &a.to_string()), ("project", "999")],
        )
        .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    let browser = harness.sign_in(&maintainer).await;
    let granted = harness.get_as(&browser, "/admin/p/a/probe").await;
    assert_eq!(body_text(granted).await, format!("project {a} a"));
    let b_page = harness.get_as(&browser, "/admin/p/b/probe").await;
    let c_page = harness.get_as(&browser, "/admin/p/c/probe").await;
    assert_eq!(b_page.status(), StatusCode::NOT_FOUND);
    assert_eq!(c_page.status(), StatusCode::NOT_FOUND);
    assert_eq!(body_text(b_page).await, body_text(c_page).await);
    // Settings stay admin-only, granted or not.
    for path in ["/admin/p/a/settings", "/admin/p/b/settings"] {
        assert_eq!(
            harness.get_as(&browser, path).await.status(),
            StatusCode::NOT_FOUND
        );
    }
    let admin_probe = harness.get_as(&admin_browser, "/admin/p/b/probe").await;
    assert_eq!(body_text(admin_probe).await, format!("project {b} b"));
    let home = body_text(harness.get_as(&browser, "/admin").await).await;
    assert!(
        home.contains("href=\"/admin/p/a\"") && !home.contains("/admin/p/b"),
        "{home}"
    );

    // Grant revoked mid-session: the next request gets 404.
    let response = harness
        .post_as(
            &admin_browser,
            &format!("/admin/users/{}/grants", maintainer.id),
            &[],
        )
        .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(
        harness.get_as(&browser, "/admin/p/a/probe").await.status(),
        StatusCode::NOT_FOUND
    );
    // An unchanged grant set records nothing; the admin has no grants to edit.
    harness
        .post_as(
            &admin_browser,
            &format!("/admin/users/{}/grants", maintainer.id),
            &[],
        )
        .await;
    let response = harness
        .post_as(&admin_browser, "/admin/users/1/grants", &[])
        .await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    let grants: Vec<String> = audit(&harness)
        .await
        .into_iter()
        .filter(|e| e.contains("user.grants"))
        .collect();
    assert_eq!(
        grants,
        [
            format!("admin 1 user.grants user {}", maintainer.id),
            format!("admin 1 user.grants user {}", maintainer.id)
        ]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn disabled_maintainer_with_a_live_session_and_a_reset_link() {
    let harness = Harness::new();
    let (_, admin_browser) = admin(&harness).await;
    let maintainer = harness.account("m@example.org", "maintainer", false).await;
    let response = harness
        .send(form_request(
            "/admin/reset",
            &Browser::new(),
            &[("email", "m@example.org")],
        ))
        .await;
    assert_eq!(response.status(), 200);
    let body: String = harness
        .app
        .db
        .read(|c| {
            c.query_row(
                "SELECT body FROM outbox WHERE kind = 'account_reset_link' AND placeholder = 0",
                [],
                |r| r.get(0),
            )
        })
        .await
        .unwrap();
    let start = body
        .find("https://kohaku.example.org/admin/reset/")
        .unwrap();
    let reset = path_of(body[start..].lines().next().unwrap());
    let (_, setup) = run(&harness, Command::AdminReset2fa(maintainer.email.clone()));
    let setup = path_of(&setup);
    let browser = harness.sign_in(&maintainer).await;
    let response = harness
        .post_as(
            &admin_browser,
            &format!("/admin/users/{}/disable", maintainer.id),
            &[],
        )
        .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    let page = body_text(harness.get(MAIN_HOST, &setup).await).await;
    assert!(page.contains("Link invalid or expired"));
    let (_, page) = post_link(&harness, &setup, "a password never set", "").await;
    assert!(page.contains("Link invalid or expired"));
    let (result, _) = run(&harness, Command::AdminReset2fa(maintainer.email.clone()));
    assert!(result.unwrap_err().contains("the account is disabled"));
    let response = harness
        .post_as(
            &admin_browser,
            &format!("/admin/users/{}/reset-2fa", maintainer.id),
            &[],
        )
        .await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    let next = harness.get_as(&browser, "/admin").await;
    assert_eq!(next.status(), 303);
    assert_eq!(header_values(&next, "location"), ["/admin/login"]);
    let page = body_text(harness.get(MAIN_HOST, &reset).await).await;
    assert!(page.contains("Link invalid or expired"));
    assert_eq!(login(&harness, &maintainer.email, PASSWORD, "").await, 200);
    assert_eq!(
        harness
            .count("SELECT count(*) FROM outbox WHERE outcome IS NULL AND user_id = 2")
            .await,
        0,
        "the unsent reset mail is gone"
    );
    let users = body_text(harness.get_as(&admin_browser, "/admin/users").await).await;
    assert!(users.contains("disabled"));
    // Enabled again, the account signs in; the admin cannot be disabled.
    let response = harness
        .post_as(
            &admin_browser,
            &format!("/admin/users/{}/enable", maintainer.id),
            &[],
        )
        .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(login(&harness, &maintainer.email, PASSWORD, "").await, 303);
    let response = harness
        .post_as(&admin_browser, "/admin/users/1/disable", &[])
        .await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    let entries = audit(&harness).await;
    assert_eq!(
        entries,
        [
            "cli - user.totp_reset user 2",
            "admin 1 user.disable user 2",
            "admin 1 user.enable user 2"
        ]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn requirement_switched_on() {
    let harness = Harness::new();
    let (_, admin_browser) = admin(&harness).await;
    let plain = harness
        .account("plain@example.org", "maintainer", false)
        .await;
    let enrolled = harness
        .account("totp@example.org", "maintainer", true)
        .await;
    let plain_browser = harness.sign_in(&plain).await;
    let enrolled_browser = harness.sign_in(&enrolled).await;
    let users = body_text(harness.get_as(&admin_browser, "/admin/users").await).await;
    assert!(
        !users.contains(r#"name="require" checked"#),
        "off for a new instance"
    );
    let response = harness
        .post_as(
            &admin_browser,
            "/admin/users/require-2fa",
            &[("require", "on")],
        )
        .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(harness.get_as(&plain_browser, "/admin").await.status(), 303);
    assert_eq!(
        harness.get_as(&enrolled_browser, "/admin").await.status(),
        200
    );
    let response = harness
        .login_as(&mut Browser::new(), &plain.email, PASSWORD, "")
        .await;
    assert!(
        body_text(response)
            .await
            .contains("Two-factor login required")
    );
    // Disabling TOTP is refused while the requirement is on.
    let response = harness
        .post_as(
            &enrolled_browser,
            "/admin/account/totp/disable",
            &[
                ("current_password", PASSWORD),
                ("code", &harness.code(&enrolled, 0)),
            ],
        )
        .await;
    assert!(
        body_text(response)
            .await
            .contains("Your account must use two-factor login.")
    );
    assert_eq!(
        harness
            .count("SELECT count(*) FROM users WHERE id = 3 AND totp_nonce IS NOT NULL")
            .await,
        1
    );
    // Posting the same state again records nothing; turning it off records once.
    harness
        .post_as(
            &admin_browser,
            "/admin/users/require-2fa",
            &[("require", "on")],
        )
        .await;
    harness
        .post_as(&admin_browser, "/admin/users/require-2fa", &[])
        .await;
    assert_eq!(login(&harness, &plain.email, PASSWORD, "").await, 303);
    let switches: Vec<String> = audit(&harness)
        .await
        .into_iter()
        .filter(|e| e.contains("instance.require_2fa"))
        .collect();
    assert_eq!(switches.len(), 2);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn maintainer_probes_user_administration() {
    let harness = Harness::new();
    let (_, admin_browser) = admin(&harness).await;
    let maintainer = harness.account("m@example.org", "maintainer", false).await;
    let other = harness.account("o@example.org", "maintainer", false).await;
    let a = project(&harness, "a").await;
    let browser = harness.sign_in(&maintainer).await;
    let missing = body_text(harness.get_as(&browser, "/admin/does-not-exist").await).await;
    let get = harness.get_as(&browser, "/admin/users").await;
    assert_eq!(get.status(), StatusCode::NOT_FOUND);
    assert_eq!(body_text(get).await, missing);
    let a = a.to_string();
    for (path, fields) in [
        (
            "/admin/users/invite".to_owned(),
            vec![("email", "x@example.org"), ("project", a.as_str())],
        ),
        (
            format!("/admin/users/{}/grants", maintainer.id),
            vec![("project", a.as_str())],
        ),
        (format!("/admin/users/{}/disable", other.id), vec![]),
        (format!("/admin/users/{}/reset-2fa", other.id), vec![]),
        (
            "/admin/users/require-2fa".to_owned(),
            vec![("require", "on")],
        ),
    ] {
        let response = harness.post_as(&browser, &path, &fields).await;
        assert_eq!(response.status(), StatusCode::NOT_FOUND, "{path}");
    }
    assert!(audit(&harness).await.is_empty());
    assert_eq!(harness.count("SELECT count(*) FROM tokens").await, 0);
    assert_eq!(
        harness.count("SELECT count(*) FROM project_members").await,
        0
    );
    // The admin's page lists accounts without secrets.
    let page = body_text(harness.get_as(&admin_browser, "/admin/users").await).await;
    assert!(page.contains("m@example.org") && page.contains("o@example.org"));
    assert!(!page.contains("argon2"));
    let user = harness
        .get_as(&admin_browser, &format!("/admin/users/{}", other.id))
        .await;
    assert_eq!(user.status(), 200);
    for path in ["/admin/users/99", "/admin/users/x", "/admin/users/0"] {
        assert_eq!(
            harness.get_as(&admin_browser, path).await.status(),
            StatusCode::NOT_FOUND,
            "{path}"
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn secret_lost_backup_restored() {
    let harness = Harness::new();
    let (admin_account, admin_browser) = admin(&harness).await;
    let plain = harness
        .account("plain@example.org", "maintainer", false)
        .await;
    let enrolled = harness
        .account("totp@example.org", "maintainer", true)
        .await;
    harness
        .exec(
            "INSERT INTO recovery_codes (user_id, code_hash) VALUES (3, zeroblob(32))",
            vec![],
        )
        .await;
    let other = other_secret_text();
    let (result, stdout) = run_with(&harness, Command::AdminRekey, &other);
    assert_eq!(result, Ok(()), "{stdout}");
    let lines: Vec<&str> = stdout.lines().collect();
    assert_eq!(lines.len(), 2);
    assert!(lines[0].starts_with("admin@example.org\thttps://kohaku.example.org/admin/setup/"));
    assert!(lines[1].starts_with("totp@example.org\thttps://kohaku.example.org/admin/setup/"));
    assert_eq!(harness.count("SELECT count(*) FROM sessions").await, 0);
    assert_eq!(
        harness.count("SELECT count(*) FROM recovery_codes").await,
        0
    );
    assert_eq!(
        harness
            .count("SELECT count(*) FROM users WHERE totp_nonce IS NOT NULL")
            .await,
        0
    );
    assert_eq!(harness.get_as(&admin_browser, "/admin").await.status(), 303);
    harness.advance(30);
    let old_code = harness.code(&admin_account, 0);
    assert_eq!(
        login(&harness, "admin@example.org", PASSWORD, &old_code).await,
        200,
        "no old TOTP code works"
    );
    // The new secret matches; the old one no longer does.
    let (result, _) = run_with(
        &harness,
        Command::AdminReset2fa(plain.email.clone()),
        &other,
    );
    assert_eq!(result, Ok(()));
    let (result, _) = run(&harness, Command::AdminReset2fa(enrolled.email.clone()));
    assert!(result.unwrap_err().contains("KOHAKU_SECRET does not match"));
    assert!(
        audit(&harness)
            .await
            .contains(&"cli - instance.rekey instance -".to_owned())
    );
}

/// Rekey after restoring a schema-3 backup whose secret is lost: it migrates without the
/// keycheck, and the printed link works under the new secret while old codes do not.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn rekey_migrates_an_older_backup() {
    use kohaku::db::migrate::{MIGRATIONS, open_and_prepare};
    let (dir, data) = data_dir();
    let now = 1_800_000_000;
    let old_nonce = [5u8; 16];
    let conn = open_and_prepare(&data, &other_secret(), &MIGRATIONS[..3], now).unwrap();
    let hash = kohaku::auth::password::hash_password(PASSWORD).unwrap();
    conn.execute(
        "INSERT INTO users (email, password_hash, role, totp_nonce, created_at)
         VALUES ('admin@example.org', ?1, 'admin', ?2, 1)",
        rusqlite::params![hash, old_nonce.to_vec()],
    )
    .unwrap();
    drop(conn);
    let lookup = |name: &str| match name {
        "KOHAKU_SECRET" => Some(OsString::from(TEST_SECRET)),
        "KOHAKU_BASE_URL" => Some(OsString::from(ORIGIN)),
        _ => None,
    };
    let mut stdout = Vec::new();
    execute(
        Command::AdminRekey,
        &lookup,
        &data,
        &mut std::io::empty(),
        &mut stdout,
    )
    .unwrap();
    let stdout = String::from_utf8(stdout).unwrap();
    let (email, link) = stdout.trim_end().split_once('\t').unwrap();
    assert_eq!(email, "admin@example.org");
    assert_eq!(fs_names(&data.backups()).len(), 1, "a pre-migration copy");

    let harness = Harness::at(dir, data, table(), &[]);
    let path = path_of(link);
    let old_code = code(
        &Seed::derive(&other_secret(), 1, &old_nonce),
        step_at(harness.now()),
    );
    assert_eq!(
        login(&harness, "admin@example.org", PASSWORD, &old_code).await,
        200
    );
    let seed = link_seed(&harness, &path).await;
    let now_code = code(&seed, step_at(harness.now()));
    let (_, done) = post_link(&harness, &path, "a new admin password", &now_code).await;
    assert!(done.contains("Account set up"), "{done}");
    harness.advance(30);
    let next = code(&seed, step_at(harness.now()));
    assert_eq!(
        login(&harness, "admin@example.org", "a new admin password", &next).await,
        303
    );
}

fn fs_names(dir: &std::path::Path) -> Vec<String> {
    std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect()
}

fn other_secret_text() -> String {
    use base64::Engine as _;
    base64::engine::general_purpose::STANDARD.encode([7u8; 32])
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn rekey_while_the_server_runs() {
    let harness = Harness::new();
    harness.account("admin@example.org", "admin", true).await;
    let _lock = kohaku::db::lock::InstanceLock::acquire(&harness.data).unwrap();
    let before = harness.count("SELECT count(*) FROM audit_log").await;
    let (result, stdout) = run_with(&harness, Command::AdminRekey, &other_secret_text());
    assert!(
        result
            .unwrap_err()
            .contains("another Kohaku process is using /data")
    );
    assert_eq!(stdout, "");
    assert_eq!(
        harness.count("SELECT count(*) FROM audit_log").await,
        before
    );
    assert_eq!(
        harness
            .count("SELECT count(*) FROM users WHERE totp_nonce IS NOT NULL")
            .await,
        1
    );
}
