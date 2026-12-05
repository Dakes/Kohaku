//! User administration for the admin: accounts, invitations, grants, disabling, 2FA
//! resets and the 2FA requirement (users-and-invites: Users page; change
//! users-and-invites D7).

use std::collections::BTreeMap;

use askama::Template;
use axum::extract::{Path, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::{Extension, Form};
use rusqlite::{Connection, OptionalExtension};

use super::{Nav, Section, server_error};
use crate::audit::Actor;
use crate::auth::password::{normalize_email, valid_email};
use crate::auth::session::{SessionUser, see_other};
use crate::auth::{AuthError, Role};
use crate::http::errors::OwnBody;
use crate::pages::{Chrome, html};
use crate::routing::AppState;
use crate::time::format_utc_minute;
use crate::users::{self, InviteError};

const USERS_PATH: &str = "/admin/users";

/// An account as the pages list it.
pub struct AccountRow {
    pub id: i64,
    pub email: String,
    pub role: &'static str,
    pub totp_enrolled: bool,
    pub disabled: bool,
    has_password: bool,
    /// Names of the granted projects.
    pub projects: Vec<String>,
}

impl AccountRow {
    pub fn state(&self) -> &'static str {
        if self.disabled {
            "disabled"
        } else if !self.has_password {
            "setup pending"
        } else {
            "active"
        }
    }
}

/// A project as a grant checkbox.
pub struct ProjectChoice {
    pub id: i64,
    pub slug: String,
    pub name: String,
    pub checked: bool,
}

pub struct InviteRow {
    pub id: i64,
    pub email: String,
    pub expires: String,
    pub projects: Vec<String>,
}

#[derive(Template)]
#[template(path = "users.html")]
struct UsersPage {
    chrome: Chrome,
    nav: Nav,
    accounts: Vec<AccountRow>,
    invites: Vec<InviteRow>,
    projects: Vec<ProjectChoice>,
    require_2fa: bool,
    email: String,
    error: Option<&'static str>,
}

#[derive(Template)]
#[template(path = "user.html")]
struct UserPage {
    chrome: Chrome,
    nav: Nav,
    account: AccountRow,
    projects: Vec<ProjectChoice>,
}

#[derive(Template)]
#[template(path = "setup_link.html")]
struct SetupLinkPage {
    chrome: Chrome,
    nav: Nav,
    email: String,
    link: String,
}

fn actor(user: &SessionUser) -> Actor {
    Actor::User {
        id: user.user_id,
        role: user.role,
    }
}

/// A user id from the path; `None` for anything but a positive decimal.
fn parse_id(text: &str) -> Option<i64> {
    if text.is_empty() || !text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    text.parse().ok().filter(|&id| id > 0)
}

/// The values of every `project` field that are ids.
fn project_ids(fields: &[(String, String)]) -> Vec<i64> {
    fields
        .iter()
        .filter(|(name, _)| name == "project")
        .filter_map(|(_, value)| parse_id(value))
        .collect()
}

fn field<'a>(fields: &'a [(String, String)], name: &str) -> Option<&'a str> {
    fields
        .iter()
        .find(|(key, _)| key == name)
        .map(|(_, value)| value.as_str())
}

fn to_user(id: i64) -> Response {
    match HeaderValue::try_from(format!("/admin/users/{id}")) {
        Ok(location) => (StatusCode::SEE_OTHER, [(header::LOCATION, location)]).into_response(),
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

/// Names of the projects granted to each account, by account id.
fn grants(conn: &Connection) -> rusqlite::Result<BTreeMap<i64, Vec<(i64, String)>>> {
    let mut map: BTreeMap<i64, Vec<(i64, String)>> = BTreeMap::new();
    let rows = conn
        .prepare(
            "SELECT m.user_id, p.id, p.name FROM project_members m
             JOIN projects p ON p.id = m.project_id ORDER BY p.slug",
        )?
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?
        .collect::<rusqlite::Result<Vec<(i64, i64, String)>>>()?;
    for (user, project, name) in rows {
        map.entry(user).or_default().push((project, name));
    }
    Ok(map)
}

fn accounts(conn: &Connection, only: Option<i64>) -> rusqlite::Result<Vec<AccountRow>> {
    let mut grants = grants(conn)?;
    conn.prepare(
        "SELECT id, email, role, totp_nonce IS NOT NULL, disabled, password_hash IS NOT NULL
         FROM users WHERE ?1 IS NULL OR id = ?1 ORDER BY id",
    )?
    .query_map([only], |row| {
        let id: i64 = row.get(0)?;
        let role: Role = row.get(2)?;
        Ok(AccountRow {
            id,
            email: row.get(1)?,
            role: role.as_str(),
            totp_enrolled: row.get(3)?,
            disabled: row.get(4)?,
            has_password: row.get(5)?,
            projects: Vec::new(),
        })
    })?
    .map(|row| {
        row.map(|mut account| {
            account.projects = grants
                .remove(&account.id)
                .unwrap_or_default()
                .into_iter()
                .map(|(_, name)| name)
                .collect();
            account
        })
    })
    .collect()
}

fn choices(conn: &Connection, checked: &[i64]) -> rusqlite::Result<Vec<ProjectChoice>> {
    conn.prepare("SELECT id, slug, name FROM projects ORDER BY slug")?
        .query_map([], |row| {
            let id: i64 = row.get(0)?;
            Ok(ProjectChoice {
                id,
                slug: row.get(1)?,
                name: row.get(2)?,
                checked: checked.contains(&id),
            })
        })?
        .collect()
}

fn invites(conn: &Connection, now: i64) -> rusqlite::Result<Vec<InviteRow>> {
    let mut rows: Vec<InviteRow> = conn
        .prepare(
            "SELECT id, email, expires_at FROM tokens
             WHERE purpose = 'invite' AND used_at IS NULL AND expires_at > ?1 ORDER BY id",
        )?
        .query_map([now], |row| {
            Ok(InviteRow {
                id: row.get(0)?,
                email: row.get(1)?,
                expires: format_utc_minute(row.get(2)?),
                projects: Vec::new(),
            })
        })?
        .collect::<rusqlite::Result<_>>()?;
    let mut statement = conn.prepare(
        "SELECT p.name FROM invite_grants g JOIN projects p ON p.id = g.project_id
         WHERE g.token_id = ?1 ORDER BY p.slug",
    )?;
    for row in &mut rows {
        row.projects = statement
            .query_map([row.id], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
    }
    Ok(rows)
}

/// The users page; a refused invitation is shown again with its message and 422.
async fn users_page(
    app: &AppState,
    user: &SessionUser,
    email: String,
    checked: Vec<i64>,
    error: Option<&'static str>,
) -> Response {
    let now = app.clock.unix();
    let read = app
        .db
        .read(move |conn| {
            Ok::<_, AuthError>((
                accounts(conn, None)?,
                invites(conn, now)?,
                choices(conn, &checked)?,
                users::maintainers_need_two_factor(conn)?,
            ))
        })
        .await;
    let (accounts, invites, projects, require_2fa) = match read {
        Ok(read) => read,
        Err(error) => return server_error(&error),
    };
    let nav = match Nav::load(app, user, Section::Users, None).await {
        Ok(nav) => nav,
        Err(response) => return *response,
    };
    let mut response = html(&UsersPage {
        chrome: Chrome::themed(nav.theme()),
        nav,
        accounts,
        invites,
        projects,
        require_2fa,
        email,
        error,
    });
    if error.is_some() && response.status() == StatusCode::OK {
        *response.status_mut() = StatusCode::UNPROCESSABLE_ENTITY;
        response.extensions_mut().insert(OwnBody);
    }
    response
}

/// `GET /admin/users`.
pub async fn list(
    State(app): State<AppState>,
    Extension(user): Extension<SessionUser>,
) -> Response {
    users_page(&app, &user, String::new(), Vec::new(), None).await
}

/// `POST /admin/users/invite`: mails an invitation, replacing a pending one.
pub async fn invite(
    State(app): State<AppState>,
    Extension(user): Extension<SessionUser>,
    Form(fields): Form<Vec<(String, String)>>,
) -> Response {
    let entered = field(&fields, "email").unwrap_or_default().to_owned();
    let checked = project_ids(&fields);
    let email = normalize_email(&entered);
    if !valid_email(&email) {
        let message = "The email address is not valid.";
        return users_page(&app, &user, entered, checked, Some(message)).await;
    }
    let (wakeup, urls) = (app.outbox.clone(), app.urls.clone());
    let (actor, now, grants) = (actor(&user), app.clock.unix(), checked.clone());
    let invited = app
        .db
        .write(move |tx| users::invite(tx, &wakeup, &urls, &email, &grants, actor, now))
        .await;
    match invited {
        Ok(_) => see_other(USERS_PATH),
        Err(InviteError::AccountExists) => {
            let message = "An account has that email address already.";
            users_page(&app, &user, entered, checked, Some(message)).await
        }
        Err(InviteError::Failed(error)) => server_error(&error),
    }
}

/// `POST /admin/users/invites/{id}/revoke`.
pub async fn revoke(
    State(app): State<AppState>,
    Extension(user): Extension<SessionUser>,
    Path(id): Path<String>,
) -> Response {
    let Some(id) = parse_id(&id) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let (actor, now) = (actor(&user), app.clock.unix());
    let revoked = app
        .db
        .write(move |tx| users::revoke(tx, id, actor, now).map_err(AuthError::from))
        .await;
    match revoked {
        Ok(_) => see_other(USERS_PATH),
        Err(error) => server_error(&error),
    }
}

/// `POST /admin/users/require-2fa`: a checked `require` box turns it on.
pub async fn require_two_factor(
    State(app): State<AppState>,
    Extension(user): Extension<SessionUser>,
    Form(fields): Form<Vec<(String, String)>>,
) -> Response {
    let on = field(&fields, "require").is_some();
    let (actor, now) = (actor(&user), app.clock.unix());
    let switched = app
        .db
        .write(move |tx| users::set_require_two_factor(tx, on, actor, now).map_err(AuthError::from))
        .await;
    match switched {
        Ok(_) => see_other(USERS_PATH),
        Err(error) => server_error(&error),
    }
}

/// `GET /admin/users/{id}`.
pub async fn show(
    State(app): State<AppState>,
    Extension(user): Extension<SessionUser>,
    Path(id): Path<String>,
) -> Response {
    let Some(id) = parse_id(&id) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let read = app
        .db
        .read(move |conn| {
            let Some(account) = accounts(conn, Some(id))?.pop() else {
                return Ok::<_, AuthError>(None);
            };
            let granted: Vec<i64> = conn
                .prepare("SELECT project_id FROM project_members WHERE user_id = ?1")?
                .query_map([id], |row| row.get(0))?
                .collect::<rusqlite::Result<_>>()?;
            Ok(Some((account, choices(conn, &granted)?)))
        })
        .await;
    let nav = match Nav::load(&app, &user, Section::Users, None).await {
        Ok(nav) => nav,
        Err(response) => return *response,
    };
    match read {
        Ok(Some((account, projects))) => html(&UserPage {
            chrome: Chrome::themed(nav.theme()),
            nav,
            account,
            projects,
        }),
        Ok(None) => StatusCode::NOT_FOUND.into_response(),
        Err(error) => server_error(&error),
    }
}

/// `POST /admin/users/{id}/grants`: replaces a maintainer's grants.
pub async fn set_grants(
    State(app): State<AppState>,
    Extension(user): Extension<SessionUser>,
    Path(id): Path<String>,
    Form(fields): Form<Vec<(String, String)>>,
) -> Response {
    let Some(id) = parse_id(&id) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let (actor, now, grants) = (actor(&user), app.clock.unix(), project_ids(&fields));
    let set = app
        .db
        .write(move |tx| users::set_grants(tx, id, &grants, actor, now).map_err(AuthError::from))
        .await;
    match set {
        Ok(Some(_)) => to_user(id),
        Ok(None) => StatusCode::NOT_FOUND.into_response(),
        Err(error) => server_error(&error),
    }
}

/// The role of account `id`, if it exists; read in the caller's transaction.
fn role_of(conn: &Connection, id: i64) -> rusqlite::Result<Option<Role>> {
    conn.query_row("SELECT role FROM users WHERE id = ?1", [id], |row| {
        row.get(0)
    })
    .optional()
}

/// `POST /admin/users/{id}/disable` and `…/enable`: maintainers only.
async fn switch(app: &AppState, user: &SessionUser, id: &str, disable: bool) -> Response {
    let Some(id) = parse_id(id) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let (actor, now) = (actor(user), app.clock.unix());
    let switched = app
        .db
        .write(move |tx| {
            if role_of(tx, id)? != Some(Role::Maintainer) {
                return Ok::<_, AuthError>(false);
            }
            if disable {
                users::disable(tx, id, actor, now)?;
            } else {
                users::enable(tx, id, actor, now)?;
            }
            Ok(true)
        })
        .await;
    match switched {
        Ok(true) => to_user(id),
        Ok(false) => StatusCode::NOT_FOUND.into_response(),
        Err(error) => server_error(&error),
    }
}

pub async fn disable(
    State(app): State<AppState>,
    Extension(user): Extension<SessionUser>,
    Path(id): Path<String>,
) -> Response {
    switch(&app, &user, &id, true).await
}

pub async fn enable(
    State(app): State<AppState>,
    Extension(user): Extension<SessionUser>,
    Path(id): Path<String>,
) -> Response {
    switch(&app, &user, &id, false).await
}

/// `POST /admin/users/{id}/reset-2fa`: for maintainers; shows the setup link once.
pub async fn reset_two_factor(
    State(app): State<AppState>,
    Extension(user): Extension<SessionUser>,
    Path(id): Path<String>,
) -> Response {
    let Some(id) = parse_id(&id) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    // Read before the reset: the setup link is shown once and must not be lost.
    let nav = match Nav::load(&app, &user, Section::Users, None).await {
        Ok(nav) => nav,
        Err(response) => return *response,
    };
    let (actor, now, urls) = (actor(&user), app.clock.unix(), app.urls.clone());
    let reset = app
        .db
        .write(move |tx| {
            let email: Option<String> = tx
                .query_row(
                    "SELECT email FROM users
                     WHERE id = ?1 AND role = 'maintainer' AND disabled = 0",
                    [id],
                    |row| row.get(0),
                )
                .optional()?;
            let Some(email) = email else {
                return Ok::<_, AuthError>(None);
            };
            let link = users::reset_two_factor(tx, &urls, id, actor, now)?;
            Ok(Some((email, link)))
        })
        .await;
    match reset {
        Ok(Some((email, link))) => html(&SetupLinkPage {
            chrome: Chrome::themed(nav.theme()),
            nav,
            email,
            link,
        }),
        Ok(None) => StatusCode::NOT_FOUND.into_response(),
        Err(error) => server_error(&error),
    }
}
