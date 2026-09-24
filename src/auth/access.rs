//! Project access: the project of a route's `{slug}` and the user's grant, bound in one
//! lookup (users-and-invites: Grants and project access; change users-and-invites D3).

use axum::extract::{RawPathParams, Request, State};
use axum::http::StatusCode;
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use rusqlite::{OptionalExtension, params};

use super::Role;
use super::session::SessionUser;
use crate::db::migrate::DbFailure;
use crate::routing::AppState;
use crate::routing::table::Cap;

/// The project a `Project` route acts on, set by [`project_layer`]. Handlers take the
/// project from here only, never from the path again.
#[derive(Debug, Clone)]
pub struct ProjectAccess {
    pub project_id: i64,
    pub slug: String,
}

/// The id of project `slug` if `user_id` may work on it: the admin on every project,
/// anyone else only with a grant.
pub fn granted_project(
    conn: &rusqlite::Connection,
    slug: &str,
    user_id: i64,
    is_admin: bool,
) -> rusqlite::Result<Option<i64>> {
    conn.query_row(
        "SELECT p.id FROM projects p
         LEFT JOIN project_members m ON m.project_id = p.id AND m.user_id = ?2
         WHERE p.slug = ?1 AND (?3 OR m.user_id IS NOT NULL)",
        params![slug, user_id, is_admin],
        |row| row.get(0),
    )
    .optional()
}

/// Per-entry layer of every `Project` route, inside the session layer: a missing
/// project, a missing grant and a maintainer on an admin-only route all get the 404 of a
/// nonexistent path.
pub async fn project_layer(
    State((app, cap)): State<(AppState, Cap)>,
    params: RawPathParams,
    mut request: Request,
    next: Next,
) -> Response {
    let Some(user) = request.extensions().get::<SessionUser>().cloned() else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let is_admin = user.role == Role::Admin;
    let slug = params
        .iter()
        .find(|(name, _)| *name == "slug")
        .map(|(_, value)| value.to_owned());
    let Some(slug) = slug else {
        return StatusCode::NOT_FOUND.into_response();
    };
    if cap == Cap::ProjectAdmin && !is_admin {
        return StatusCode::NOT_FOUND.into_response();
    }
    let lookup = slug.clone();
    let found = app
        .db
        .read(move |conn| {
            granted_project(conn, &lookup, user.user_id, is_admin).map_err(DbFailure::from)
        })
        .await;
    match found {
        Ok(Some(project_id)) => {
            request
                .extensions_mut()
                .insert(ProjectAccess { project_id, slug });
            next.run(request).await
        }
        Ok(None) => StatusCode::NOT_FOUND.into_response(),
        Err(failure) => {
            tracing::error!("cannot check project access: {failure}");
            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }
    }
}
