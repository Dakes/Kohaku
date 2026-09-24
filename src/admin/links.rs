//! Setup and invitation links: GET renders from a reader, POST consumes the token in one
//! conditional write (users-and-invites: Setup links, Invitations; change
//! users-and-invites D2, D4).

use askama::Template;
use axum::Form;
use axum::extract::{Path, State};
use axum::response::Response;
use rusqlite::{OptionalExtension, params};
use serde::Deserialize;

use super::server_error;
use crate::auth::password::{check_password_rule, hash_password};
use crate::auth::totp::{NONCE_BYTES, QrSquares, Seed, key_uri, matching_step, qr_squares};
use crate::auth::{AuthError, Role, recovery, two_factor_required};
use crate::keys::{is_token_text, sha256};
use crate::limits::permits::{Bound, busy};
use crate::pages::{Chrome, html};
use crate::routing::AppState;
use crate::users::{self, Completed, Enrollment};

#[derive(Template)]
#[template(path = "link_form.html")]
struct FormPage {
    chrome: Chrome,
    heading: &'static str,
    intro: &'static str,
    submit: &'static str,
    action: String,
    email: String,
    error: Option<&'static str>,
    /// The enrollment QR code and key, when the account must use two factors.
    qr: Option<QrSquares>,
    seed: String,
}

#[derive(Template)]
#[template(path = "link_invalid.html")]
struct InvalidPage {
    chrome: Chrome,
}

#[derive(Template)]
#[template(path = "link_done.html")]
struct DonePage {
    chrome: Chrome,
    heading: &'static str,
    codes: Vec<String>,
}

/// Which kind of link a page serves.
#[derive(Clone, Copy)]
enum Kind {
    Setup,
    Invite,
}

impl Kind {
    fn path(self, token: &str) -> String {
        match self {
            Kind::Setup => format!("/admin/setup/{token}"),
            Kind::Invite => format!("/admin/invite/{token}"),
        }
    }

    fn texts(self) -> (&'static str, &'static str, &'static str) {
        match self {
            Kind::Setup => (
                "Set up your account",
                "Choose a new password for your Kohaku account.",
                "Set up the account",
            ),
            Kind::Invite => (
                "Accept the invitation",
                "Choose a password for your new Kohaku maintainer account.",
                "Create the account",
            ),
        }
    }
}

/// A valid link as its page needs it.
struct Link {
    /// The account's id; for an invitation the id reserved for it.
    user_id: i64,
    email: String,
    nonce: [u8; NONCE_BYTES],
    two_factor: bool,
}

/// The link of `token`, if valid and unused at `now`; read only.
async fn find(
    app: &AppState,
    kind: Kind,
    token: &str,
    now: i64,
) -> Result<Option<Link>, AuthError> {
    if !is_token_text(token) {
        return Ok(None);
    }
    let hash = sha256(token.as_bytes());
    app.db
        .read(move |conn| {
            let found: Option<(i64, String, Role, Vec<u8>)> = match kind {
                Kind::Setup => conn
                    .query_row(
                        "SELECT t.user_id, u.email, u.role, t.totp_nonce
                         FROM tokens t JOIN users u ON u.id = t.user_id
                         WHERE t.token_hash = ?1 AND t.purpose = 'setup' AND t.used_at IS NULL
                           AND t.expires_at > ?2 AND u.disabled = 0",
                        params![hash.as_slice(), now],
                        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
                    )
                    .optional()?,
                Kind::Invite => conn
                    .query_row(
                        "SELECT invite_user_id, email, 'maintainer', totp_nonce FROM tokens
                         WHERE token_hash = ?1 AND purpose = 'invite' AND used_at IS NULL
                           AND expires_at > ?2",
                        params![hash.as_slice(), now],
                        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
                    )
                    .optional()?,
            };
            let Some((user_id, email, role, nonce)) = found else {
                return Ok(None);
            };
            let nonce = nonce
                .try_into()
                .map_err(|_| rusqlite::Error::InvalidQuery)?;
            Ok(Some(Link {
                user_id,
                email,
                nonce,
                two_factor: two_factor_required(conn, role)?,
            }))
        })
        .await
}

fn invalid() -> Response {
    html(&InvalidPage {
        chrome: Chrome::new(),
    })
}

fn seed(app: &AppState, link: &Link) -> Seed {
    Seed::derive(&app.secret, link.user_id, &link.nonce)
}

fn form_page(
    app: &AppState,
    kind: Kind,
    token: &str,
    link: &Link,
    error: Option<&'static str>,
) -> Response {
    let (heading, intro, submit) = kind.texts();
    let (qr, seed) = if link.two_factor {
        let seed = seed(app, link);
        let uri = key_uri(app.base_url.host().as_str(), &link.email, &seed);
        (Some(qr_squares(&uri)), seed.base32())
    } else {
        (None, String::new())
    };
    html(&FormPage {
        chrome: Chrome::new(),
        heading,
        intro,
        submit,
        action: kind.path(token),
        email: link.email.clone(),
        error,
        qr,
        seed,
    })
}

async fn show(app: &AppState, kind: Kind, token: &str) -> Response {
    show_with(app, kind, token, None).await
}

/// The form read afresh, so a requirement switched on meanwhile shows the QR code.
async fn show_with(
    app: &AppState,
    kind: Kind,
    token: &str,
    error: Option<&'static str>,
) -> Response {
    match find(app, kind, token, app.clock.unix()).await {
        Ok(Some(link)) => form_page(app, kind, token, &link, error),
        Ok(None) => invalid(),
        Err(error) => server_error(&error),
    }
}

/// `GET /admin/setup/{token}`: renders only.
pub async fn setup_form(State(app): State<AppState>, Path(token): Path<String>) -> Response {
    show(&app, Kind::Setup, &token).await
}

/// `GET /admin/invite/{token}`: renders only.
pub async fn invite_form(State(app): State<AppState>, Path(token): Path<String>) -> Response {
    show(&app, Kind::Invite, &token).await
}

#[derive(Deserialize)]
pub struct LinkForm {
    #[serde(default)]
    password: String,
    #[serde(default)]
    password_again: String,
    #[serde(default)]
    code: String,
}

/// The 2FA requirement was switched on after the form was loaded.
const ENROLLMENT_REQUIRED: &str =
    "This account must now use two-factor login: scan the code and enter the one it shows.";

/// Another account took the invited address after the invitation was made.
const ACCOUNT_EXISTS: &str =
    "An account with this address exists already. Ask the admin for access to it.";

/// Wrong or missing code while enrolling.
const WRONG_CODE: &str =
    "That code is not right. Check the time on your phone and try the current code.";

async fn submit(app: &AppState, kind: Kind, token: String, form: LinkForm) -> Response {
    let link = match find(app, kind, &token, app.clock.unix()).await {
        Ok(Some(link)) => link,
        Ok(None) => return invalid(),
        Err(error) => return server_error(&error),
    };
    if let Err(rule) = check_password_rule(&form.password) {
        return form_page(app, kind, &token, &link, Some(rule.message()));
    }
    if form.password != form.password_again {
        return form_page(app, kind, &token, &link, Some("The two passwords differ."));
    }
    let enrollment = if link.two_factor {
        match matching_step(&seed(app, &link), form.code.trim(), app.clock.unix()) {
            Some(step) => Some(Enrollment {
                nonce: link.nonce,
                step,
            }),
            None => return form_page(app, kind, &token, &link, Some(WRONG_CODE)),
        }
    } else {
        None
    };
    let Some(permit) = app.permits.hashing(false).await else {
        return busy(Bound::Hashing);
    };
    let password = form.password;
    let hashed = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        hash_password(&password)
    })
    .await
    .expect("hashing does not panic");
    let hash = match hashed {
        Ok(hash) => hash,
        Err(error) => return server_error(&error.into()),
    };
    let token_hash = sha256(token.as_bytes());
    let (wakeup, origin) = (app.outbox.clone(), app.urls.main_origin().to_owned());
    let now = app.clock.unix();
    let completed = app
        .db
        .write(move |tx| match kind {
            Kind::Setup => users::complete_setup(tx, &token_hash, &hash, enrollment, now),
            Kind::Invite => {
                users::accept_invitation(tx, &wakeup, &origin, &token_hash, &hash, enrollment, now)
            }
        })
        .await;
    match completed {
        Ok(Completed::Done(codes)) => html(&DonePage {
            chrome: Chrome::new(),
            heading: match kind {
                Kind::Setup => "Account set up",
                Kind::Invite => "Account created",
            },
            codes: codes
                .unwrap_or_default()
                .iter()
                .map(|code| recovery::display(code))
                .collect(),
        }),
        Ok(Completed::Invalid) => invalid(),
        Ok(Completed::EnrollmentRequired) => {
            show_with(app, kind, &token, Some(ENROLLMENT_REQUIRED)).await
        }
        Ok(Completed::AccountExists) => show_with(app, kind, &token, Some(ACCOUNT_EXISTS)).await,
        Err(error) => server_error(&error),
    }
}

/// `POST /admin/setup/{token}`.
pub async fn setup_submit(
    State(app): State<AppState>,
    Path(token): Path<String>,
    Form(form): Form<LinkForm>,
) -> Response {
    submit(&app, Kind::Setup, token, form).await
}

/// `POST /admin/invite/{token}`.
pub async fn invite_submit(
    State(app): State<AppState>,
    Path(token): Path<String>,
    Form(form): Form<LinkForm>,
) -> Response {
    submit(&app, Kind::Invite, token, form).await
}
