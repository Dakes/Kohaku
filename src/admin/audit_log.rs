//! The audit log for the admin: newest first, 50 per page, filtered by action and target,
//! with the accounts and projects it names looked up as they are now (audit-log: Viewing
//! the audit log). Reading it records nothing.

use askama::Template;
use axum::Extension;
use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use rusqlite::{Connection, params};

use super::{Nav, Section};
use crate::audit::{Action, Target};
use crate::auth::session::SessionUser;
use crate::db::migrate::DbFailure;
use crate::pages::{Chrome, html};
use crate::routing::AppState;
use crate::time::format_utc_minute;

/// Entries per page.
pub const PAGE_SIZE: i64 = 50;

/// A filter and position, each field at most once.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Filter {
    action: Option<&'static str>,
    target: Option<&'static str>,
    id: Option<i64>,
    /// The id of the last entry shown: the page continues below it.
    cursor: Option<i64>,
}

/// An id from the query: decimal, from 1, nothing else.
fn parse_id(text: &str) -> Option<i64> {
    if text.is_empty() || text.len() > 18 || !text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    text.parse().ok().filter(|&n| n >= 1)
}

/// `action`, `target`, `id` and `cursor`, each at most once, known values only; `None`
/// answers 400. An empty action, target or id is the form's "any".
fn parse_filter(fields: &[(String, String)]) -> Option<Filter> {
    let (mut action, mut target, mut id, mut cursor) = (None, None, None, None);
    for (name, value) in fields {
        let slot = match name.as_str() {
            "action" => &mut action,
            "target" => &mut target,
            "id" => &mut id,
            "cursor" => &mut cursor,
            _ => return None,
        };
        if slot.replace(value.as_str()).is_some() {
            return None;
        }
    }
    let filter = Filter {
        action: match action.filter(|v| !v.is_empty()) {
            None => None,
            Some(text) => Some(
                Action::ALL
                    .iter()
                    .find(|a| a.identifier() == text)?
                    .identifier(),
            ),
        },
        target: match target.filter(|v| !v.is_empty()) {
            None => None,
            Some(text) => Some(Target::TYPES.iter().copied().find(|t| *t == text)?),
        },
        id: match id.filter(|v| !v.is_empty()) {
            None => None,
            Some(text) => Some(parse_id(text)?),
        },
        cursor: match cursor {
            None => None,
            Some(text) => Some(parse_id(text)?),
        },
    };
    // An id names a record of one type, and the instance has none.
    if filter.id.is_some() && matches!(filter.target, None | Some("instance")) {
        return None;
    }
    Some(filter)
}

/// One entry as the page shows it.
struct Entry {
    id: i64,
    time: String,
    actor: String,
    action: String,
    target: String,
}

/// A stored account or project as it is now: its email or slug in parentheses, or a
/// phrase no email or slug can be, since the record is gone.
fn now_named(kind: &str, id: i64, name: Option<String>) -> String {
    match name {
        Some(name) => format!("{kind} #{id} ({name})"),
        None => format!("{kind} #{id}, no longer exists"),
    }
}

fn entries(conn: &Connection, filter: Filter) -> rusqlite::Result<Vec<Entry>> {
    conn.prepare(
        "SELECT a.id, a.time, a.actor_label, a.actor_id, a.action, a.target_type, a.target_id,
             (SELECT email FROM users WHERE id = a.actor_id),
             CASE a.target_type
                 WHEN 'user' THEN (SELECT email FROM users WHERE id = a.target_id)
                 WHEN 'project' THEN (SELECT slug FROM projects WHERE id = a.target_id)
             END
         FROM audit_log a
         WHERE (?1 IS NULL OR a.action = ?1) AND (?2 IS NULL OR a.target_type = ?2)
           AND (?3 IS NULL OR a.target_id = ?3) AND a.id < ?4
         ORDER BY a.id DESC LIMIT ?5",
    )?
    .query_map(
        params![
            filter.action,
            filter.target,
            filter.id,
            // Always bound, so the page starts at the cursor instead of scanning to it.
            filter.cursor.unwrap_or(i64::MAX),
            PAGE_SIZE + 1
        ],
        |row| {
            let id: i64 = row.get(0)?;
            let label: String = row.get(2)?;
            let actor_id: Option<i64> = row.get(3)?;
            let target_type: String = row.get(5)?;
            let target_id: Option<i64> = row.get(6)?;
            let actor = match actor_id {
                Some(actor_id) => now_named(&label, actor_id, row.get(7)?),
                None => label,
            };
            let target = match (target_type.as_str(), target_id) {
                ("user" | "project", Some(target_id)) => {
                    now_named(&target_type, target_id, row.get(8)?)
                }
                (_, Some(target_id)) => format!("{target_type} #{target_id}"),
                (_, None) => target_type,
            };
            Ok(Entry {
                id,
                time: format_utc_minute(row.get(1)?),
                actor,
                action: row.get(4)?,
                target,
            })
        },
    )?
    .collect()
}

#[derive(Template)]
#[template(path = "audit.html")]
struct AuditPage {
    chrome: Chrome,
    nav: Nav,
    actions: Vec<&'static str>,
    targets: &'static [&'static str],
    action: &'static str,
    target: &'static str,
    id: String,
    entries: Vec<Entry>,
    /// The cursor of the next page, when older entries follow.
    older: Option<i64>,
}

/// `GET /admin/audit?action=…&target=…&id=…&cursor=…`.
pub async fn list(
    State(app): State<AppState>,
    Extension(user): Extension<SessionUser>,
    Query(query): Query<Vec<(String, String)>>,
) -> Response {
    let Some(filter) = parse_filter(&query) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    let found = app
        .db
        .read(move |conn| entries(conn, filter).map_err(DbFailure::from))
        .await;
    let mut rows = match found {
        Ok(rows) => rows,
        Err(failure) => {
            tracing::error!("reading the audit log failed: {failure}");
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        }
    };
    let older = if rows.len() > PAGE_SIZE as usize {
        rows.truncate(PAGE_SIZE as usize);
        rows.last().map(|last| last.id)
    } else {
        None
    };
    let nav = match Nav::load(&app, &user, Section::Audit, None).await {
        Ok(nav) => nav,
        Err(response) => return *response,
    };
    html(&AuditPage {
        chrome: Chrome::themed(nav.theme()),
        nav,
        actions: Action::ALL.iter().map(|a| a.identifier()).collect(),
        targets: Target::TYPES,
        action: filter.action.unwrap_or_default(),
        target: filter.target.unwrap_or_default(),
        id: filter.id.map(|id| id.to_string()).unwrap_or_default(),
        entries: rows,
        older,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(query: &str) -> Option<Filter> {
        let fields: Vec<(String, String)> = query
            .split('&')
            .filter(|p| !p.is_empty())
            .map(|p| {
                let (name, value) = p.split_once('=').unwrap_or((p, ""));
                (name.to_owned(), value.to_owned())
            })
            .collect();
        parse_filter(&fields)
    }

    #[test]
    fn filters_take_known_values_only() {
        assert_eq!(parse(""), Some(Filter::default()));
        assert_eq!(
            parse("action=report.approve&target=report&id=7&cursor=90"),
            Some(Filter {
                action: Some("report.approve"),
                target: Some("report"),
                id: Some(7),
                cursor: Some(90),
            })
        );
        assert_eq!(parse("action=&target=&id="), Some(Filter::default()));
        for bad in [
            "action=<script>",
            "action=report.approve&action=report.reject",
            "target=reports",
            "id=7",
            "target=instance&id=1",
            "target=user&id=0",
            "target=user&id=-1",
            "cursor=",
            "cursor=1&cursor=2",
            "cursor=abc",
            "cursor=99999999999999999999",
            "sort=id",
        ] {
            assert_eq!(parse(bad), None, "{bad}");
        }
    }
}
