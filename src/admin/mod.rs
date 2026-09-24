//! The admin area on the main host: sign-in, the signed-in home, the account page and
//! password reset (admin-auth; change admin-auth D3, D12).

pub mod account;
pub mod links;
pub mod login;
pub mod projects;
pub mod reports;
pub mod reset;
pub mod users;

use askama::Template;
use axum::Extension;
use axum::extract::State;
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};

use crate::auth::session::{LOGIN_PATH, SessionUser, expired_session_cookie, see_other};
use crate::auth::{AuthError, Role};
use crate::pages::{Chrome, html};
use crate::projects::Project;
use crate::routing::AppState;

/// What `admin_base.html` shows of the signed-in account.
pub struct Nav {
    pub email: String,
    pub csrf: String,
    /// Shows the project administration links.
    pub admin: bool,
}

impl Nav {
    pub fn of(user: &SessionUser) -> Nav {
        Nav {
            email: user.email.clone(),
            csrf: user.csrf_field(),
            admin: user.role == Role::Admin,
        }
    }
}

/// A failure of the server's own: logged without detail, answered 500.
pub fn server_error(error: &AuthError) -> Response {
    tracing::error!("admin request failed: {error}");
    StatusCode::INTERNAL_SERVER_ERROR.into_response()
}

#[derive(Template)]
#[template(path = "home.html")]
struct Home {
    chrome: Chrome,
    nav: Nav,
    role: &'static str,
    totp_enrolled: bool,
    /// The projects the user may work on (every project for the admin), each with its
    /// pending, open and in-progress counts.
    projects: Vec<(Project, (i64, i64, i64))>,
}

/// `GET /admin`: the signed-in home, listing the projects the user may work on.
pub async fn home(
    State(app): State<AppState>,
    Extension(user): Extension<SessionUser>,
) -> Response {
    let (id, role) = (user.user_id, user.role);
    let listed = app
        .db
        .read(move |conn| {
            let projects = match role {
                Role::Admin => crate::projects::list(conn)?,
                Role::Maintainer => crate::projects::granted(conn, id)?,
            };
            projects
                .into_iter()
                .map(|project| {
                    let counts = crate::reports::moderate::counts(conn, project.id)?;
                    Ok((project, counts))
                })
                .collect::<rusqlite::Result<Vec<_>>>()
        })
        .await;
    let projects = match listed {
        Ok(projects) => projects,
        Err(error) => return server_error(&error.into()),
    };
    html(&Home {
        chrome: Chrome::new(),
        nav: Nav::of(&user),
        role: user.role.as_str(),
        totp_enrolled: user.totp_enrolled,
        projects,
    })
}

/// `POST /admin/logout`: deletes the session and expires its cookie.
pub async fn logout(
    State(app): State<AppState>,
    Extension(user): Extension<SessionUser>,
) -> Response {
    let id = user.session_id;
    let deleted = app
        .db
        .write(move |tx| {
            tx.execute("DELETE FROM sessions WHERE id = ?1", [id])
                .map_err(AuthError::from)
        })
        .await;
    if let Err(error) = deleted {
        return server_error(&error);
    }
    let mut response = see_other(LOGIN_PATH);
    response
        .headers_mut()
        .insert(header::SET_COOKIE, expired_session_cookie());
    response
}

/// Every other `/admin` path, reached only with a session.
pub async fn not_found() -> StatusCode {
    StatusCode::NOT_FOUND
}
