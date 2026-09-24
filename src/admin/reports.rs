//! Maintainer pages for one project: report lists by status, the report page with its
//! actions, notes, bulk rejection and the admin's permanent deletion (moderation:
//! Maintainer pages and actions; change moderation D4, D5). The project comes only from
//! the access guard; reports are found by number within it.

use askama::Template;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::{Extension, Form};
use rusqlite::{Connection, OptionalExtension, params};
use serde::Deserialize;

use super::Nav;
use crate::audit::Actor;
use crate::auth::access::ProjectAccess;
use crate::auth::session::SessionUser;
use crate::db::migrate::DbFailure;
use crate::http::errors::OwnBody;
use crate::markdown::{Html, Links, render_html};
use crate::pages::{Chrome, html};
use crate::reports::moderate::{
    self, ActionError, BULK_MAX, Selection, Status, Transition, parse_close_reason, parse_note,
};
use crate::reports::{Kind, parse_body, parse_title};
use crate::routing::AppState;
use crate::routing::urls::Urls;
use crate::screenshots::store::{self as screenshots, Shot};
use crate::time::format_date;

/// Rows a list tab shows.
const LIST_MAX: i64 = 200;

fn server_error(failure: &DbFailure) -> Response {
    tracing::error!("moderation failed: {failure}");
    StatusCode::INTERNAL_SERVER_ERROR.into_response()
}

fn mailing(app: &AppState) -> moderate::Mailing {
    moderate::Mailing {
        wakeup: app.outbox.clone(),
        urls: app.urls.clone(),
    }
}

fn actor(user: &SessionUser) -> Actor {
    Actor::User {
        id: user.user_id,
        role: user.role,
    }
}

/// A positive decimal from the path; `None` answers 404.
fn parse_id(text: &str) -> Option<i64> {
    if text.is_empty() || text.len() > 18 || !text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    text.parse().ok().filter(|&n| n >= 1)
}

fn path_id(path: &[(String, String)], name: &str) -> Option<i64> {
    path.iter()
        .find(|(key, _)| key == name)
        .and_then(|(_, value)| parse_id(value))
}

fn see_other(location: String) -> Response {
    match HeaderValue::try_from(location) {
        Ok(location) => (StatusCode::SEE_OTHER, [(header::LOCATION, location)]).into_response(),
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

fn report_path(access: &ProjectAccess, number: i64) -> String {
    format!("/admin/p/{}/r/{number}", access.slug)
}

fn kind_label(kind: &str) -> &'static str {
    match kind {
        "feature" => "Feature",
        _ => "Bug",
    }
}

fn status_label(status: Status, kind: &str) -> &'static str {
    match (status, kind) {
        (Status::Fixed, "feature") => "Implemented",
        _ => status.label(),
    }
}

struct TabLink {
    label: &'static str,
    status: &'static str,
    count: i64,
    current: bool,
}

struct Row {
    number: i64,
    title: String,
    kind: String,
    kind_label: &'static str,
    date: String,
}

#[derive(Template)]
#[template(path = "admin_reports.html")]
struct ListPage {
    chrome: Chrome,
    nav: Nav,
    name: String,
    slug: String,
    public_url: String,
    tabs: Vec<TabLink>,
    pending: bool,
    rows: Vec<Row>,
    status: &'static str,
    /// The last number shown, when older reports follow.
    older: Option<i64>,
}

#[derive(Deserialize)]
pub struct ListQuery {
    status: Option<String>,
    /// Show reports numbered below this one: the next page.
    before: Option<String>,
}

/// The project's name and custom domain.
fn project_info(conn: &Connection, id: i64) -> rusqlite::Result<(String, Option<String>)> {
    conn.query_row(
        "SELECT name, public_host FROM projects WHERE id = ?1",
        [id],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )
}

/// `GET /admin/p/{slug}?status=…`: pending first.
pub async fn list(
    State(app): State<AppState>,
    Extension(user): Extension<SessionUser>,
    Extension(access): Extension<ProjectAccess>,
    Query(query): Query<ListQuery>,
) -> Response {
    let status = match query.status.as_deref() {
        None => Status::Pending,
        Some(text) => match Status::parse(text) {
            Some(status) => status,
            None => return StatusCode::BAD_REQUEST.into_response(),
        },
    };
    let before = match query.before.as_deref() {
        None => i64::MAX,
        Some(text) => match parse_id(text) {
            Some(number) => number,
            None => return StatusCode::BAD_REQUEST.into_response(),
        },
    };
    let project_id = access.project_id;
    let read = app
        .db
        .read(move |conn| {
            let info = project_info(conn, project_id)?;
            let counts: Vec<i64> = Status::ALL
                .iter()
                .map(|s| {
                    conn.query_row(
                        "SELECT count(*) FROM reports WHERE project_id = ?1 AND status = ?2",
                        params![project_id, s.as_str()],
                        |row| row.get(0),
                    )
                })
                .collect::<rusqlite::Result<_>>()?;
            let rows: Vec<(i64, String, String, i64)> = conn
                .prepare(
                    "SELECT number, title, kind, created_at FROM reports
                     WHERE project_id = ?1 AND status = ?2 AND number < ?4
                     ORDER BY number DESC LIMIT ?3",
                )?
                .query_map(
                    params![project_id, status.as_str(), LIST_MAX + 1, before],
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
                )?
                .collect::<rusqlite::Result<_>>()?;
            Ok::<_, rusqlite::Error>((info, counts, rows))
        })
        .await;
    let ((name, host), counts, mut rows) = match read {
        Ok(read) => read,
        Err(error) => return server_error(&error.into()),
    };
    let more = rows.len() > usize::try_from(LIST_MAX).expect("small");
    rows.truncate(usize::try_from(LIST_MAX).expect("small"));
    let older = more.then(|| rows.last().map(|row| row.0)).flatten();
    let public_url = match host {
        Some(host) => format!("{}/", Urls::project_origin(&host)),
        None => format!("/p/{}/", access.slug),
    };
    html(&ListPage {
        chrome: Chrome::new(),
        nav: Nav::of(&user),
        name,
        slug: access.slug.clone(),
        public_url,
        tabs: Status::ALL
            .iter()
            .zip(counts)
            .map(|(&s, count)| TabLink {
                label: s.label(),
                status: s.as_str(),
                count,
                current: s == status,
            })
            .collect(),
        pending: status == Status::Pending,
        rows: rows
            .into_iter()
            .map(|(number, title, kind, created)| Row {
                kind_label: kind_label(&kind),
                number,
                title,
                kind,
                date: format_date(created),
            })
            .collect(),
        status: status.as_str(),
        older,
    })
}

/// A status button of the report page.
struct ActionButton {
    label: &'static str,
    path: &'static str,
    to: Option<&'static str>,
}

fn actions_for(status: Status) -> Vec<ActionButton> {
    let button = |label, path, to| ActionButton { label, path, to };
    let mut actions = match status {
        Status::Pending => vec![
            button("Approve", "approve", None),
            button("Reject as spam", "reject", None),
        ],
        Status::Open => vec![
            button("Start work", "status", Some("in_progress")),
            button("Mark fixed or implemented", "status", Some("fixed")),
        ],
        Status::InProgress => vec![
            button("Back to open", "status", Some("open")),
            button("Mark fixed or implemented", "status", Some("fixed")),
        ],
        Status::Fixed | Status::Closed => vec![button("Reopen", "status", Some("open"))],
        Status::Spam => Vec::new(),
        Status::Hidden => vec![button("Unhide", "status", Some("unhide"))],
    };
    if status != Status::Hidden {
        actions.push(button("Hide", "status", Some("hidden")));
    }
    actions
}

struct NoteView {
    id: i64,
    body: String,
    html: Html,
}

#[derive(Template)]
#[template(path = "admin_report.html")]
struct ReportPage {
    chrome: Chrome,
    nav: Nav,
    name: String,
    slug: String,
    number: i64,
    title: String,
    body: String,
    body_html: Html,
    kind: String,
    kind_label: &'static str,
    status: &'static str,
    status_label: &'static str,
    close_reason: Option<String>,
    created: String,
    pending: bool,
    from_source: i64,
    actions: Vec<ActionButton>,
    can_close: bool,
    notes: Vec<NoteView>,
    error: Option<&'static str>,
    has_contact: bool,
    /// URL ids of the report's screenshots, with their sizes.
    screenshots: Vec<Shot>,
}

/// A report as the maintainer page reads it.
struct Stored {
    title: String,
    body: String,
    kind: String,
    status: Status,
    close_reason: Option<String>,
    created_at: i64,
    notes: Vec<(i64, String)>,
    from_source: i64,
    project_name: String,
    has_contact: bool,
    screenshots: Vec<Shot>,
}

fn read_report(
    conn: &Connection,
    project_id: i64,
    number: i64,
) -> rusqlite::Result<Option<Stored>> {
    let found = conn
        .query_row(
            "SELECT id, title, body, kind, status, close_reason, created_at FROM reports
             WHERE project_id = ?1 AND number = ?2",
            params![project_id, number],
            |row| {
                let status: String = row.get(4)?;
                Ok((
                    row.get::<_, i64>(0)?,
                    Stored {
                        title: row.get(1)?,
                        body: row.get(2)?,
                        kind: row.get(3)?,
                        status: Status::parse(&status).expect("a stored status"),
                        close_reason: row.get(5)?,
                        created_at: row.get(6)?,
                        notes: Vec::new(),
                        from_source: 0,
                        project_name: String::new(),
                        has_contact: false,
                        screenshots: Vec::new(),
                    },
                ))
            },
        )
        .optional()?;
    let Some((id, mut stored)) = found else {
        return Ok(None);
    };
    stored.notes = conn
        .prepare("SELECT id, body FROM report_notes WHERE report_id = ?1 ORDER BY id")?
        .query_map([id], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    stored.from_source = moderate::pending_from_same_source(conn, project_id, number)?;
    stored.project_name = project_info(conn, project_id)?.0;
    stored.has_contact = crate::verify::has_contact(conn, id)?;
    stored.screenshots = screenshots::list(conn, project_id, number)?;
    Ok(Some(stored))
}

/// The report page, with an optional message; 422 with one.
async fn report_page(
    app: &AppState,
    user: &SessionUser,
    access: &ProjectAccess,
    number: i64,
    error: Option<&'static str>,
) -> Response {
    let project_id = access.project_id;
    let stored = match app
        .db
        .read(move |conn| read_report(conn, project_id, number))
        .await
    {
        Ok(Some(stored)) => stored,
        Ok(None) => return StatusCode::NOT_FOUND.into_response(),
        Err(error) => return server_error(&error.into()),
    };
    // A pending report's links are text: a maintainer reviews it before anyone follows them.
    let links = if stored.status == Status::Pending {
        Links::Inert
    } else {
        Links::Live
    };
    let body = stored.body.clone();
    let notes: Vec<String> = stored.notes.iter().map(|(_, b)| b.clone()).collect();
    let rendered = tokio::task::spawn_blocking(move || {
        let body = render_html(&body, links).ok()?;
        let notes = notes
            .iter()
            .map(|n| render_html(n, links).ok())
            .collect::<Option<Vec<_>>>()?;
        Some((body, notes))
    })
    .await
    .ok()
    .flatten();
    let Some((body_html, notes_html)) = rendered else {
        tracing::error!("a stored report did not render");
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    let status = stored.status;
    let mut response = html(&ReportPage {
        chrome: Chrome::new(),
        nav: Nav::of(user),
        name: stored.project_name,
        slug: access.slug.clone(),
        number,
        kind_label: kind_label(&stored.kind),
        status: status.as_str(),
        status_label: status_label(status, &stored.kind),
        title: stored.title,
        body: stored.body,
        body_html,
        kind: stored.kind,
        close_reason: stored.close_reason,
        created: format_date(stored.created_at),
        pending: status == Status::Pending,
        from_source: stored.from_source,
        has_contact: stored.has_contact,
        actions: actions_for(status),
        can_close: matches!(status, Status::Open | Status::InProgress),
        notes: stored
            .notes
            .into_iter()
            .zip(notes_html)
            .map(|((id, body), html)| NoteView { id, body, html })
            .collect(),
        error,
        screenshots: stored.screenshots,
    });
    if error.is_some() && response.status() == StatusCode::OK {
        *response.status_mut() = StatusCode::UNPROCESSABLE_ENTITY;
        response.extensions_mut().insert(OwnBody);
    }
    response
}

/// `GET /admin/p/{slug}/r/{number}`.
pub async fn show(
    State(app): State<AppState>,
    Extension(user): Extension<SessionUser>,
    Extension(access): Extension<ProjectAccess>,
    Path(path): Path<Vec<(String, String)>>,
) -> Response {
    let Some(number) = path_id(&path, "number") else {
        return StatusCode::NOT_FOUND.into_response();
    };
    report_page(&app, &user, &access, number, None).await
}

/// The report number and screenshot id of a screenshot path.
fn screenshot_of(path: &[(String, String)]) -> Option<(i64, [u8; screenshots::ID_BYTES])> {
    let id = path
        .iter()
        .find(|(key, _)| key == "id")
        .and_then(|(_, value)| screenshots::decode_id(value))?;
    Some((number_of(path)?, id))
}

/// `GET …/s/{id}`: a screenshot of any report of the project, pending ones included.
pub async fn screenshot(
    State(app): State<AppState>,
    Extension(access): Extension<ProjectAccess>,
    Path(path): Path<Vec<(String, String)>>,
) -> Response {
    let Some((number, id)) = screenshot_of(&path) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let project_id = access.project_id;
    match app
        .db
        .read(move |conn| screenshots::bytes(conn, project_id, number, &id))
        .await
    {
        Ok(Some(bytes)) => crate::screenshots::webp_response(bytes),
        Ok(None) => StatusCode::NOT_FOUND.into_response(),
        Err(error) => server_error(&error.into()),
    }
}

/// `POST …/s/{id}/delete`.
pub async fn delete_screenshot(
    State(app): State<AppState>,
    Extension(user): Extension<SessionUser>,
    Extension(access): Extension<ProjectAccess>,
    Path(path): Path<Vec<(String, String)>>,
) -> Response {
    let Some((number, id)) = screenshot_of(&path) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    act(&app, &user, &access, number, move |tx, p, a, now| {
        if screenshots::delete(tx, p, number, &id, a, now)? {
            Ok(())
        } else {
            Err(ActionError::NotFound)
        }
    })
    .await
}

/// Runs `work` in one write transaction and answers: `303` to the report page, 404, 409
/// or the page again with the message.
async fn act<F>(
    app: &AppState,
    user: &SessionUser,
    access: &ProjectAccess,
    number: i64,
    work: F,
) -> Response
where
    F: FnOnce(&rusqlite::Transaction<'_>, i64, Actor, i64) -> Result<(), ActionError>
        + Send
        + 'static,
{
    let (project_id, actor, now) = (access.project_id, actor(user), app.clock.unix());
    let done = app
        .db
        .write(move |tx| work(tx, project_id, actor, now))
        .await;
    match done {
        Ok(()) => see_other(report_path(access, number)),
        Err(ActionError::NotFound) => StatusCode::NOT_FOUND.into_response(),
        Err(ActionError::Conflict) => StatusCode::CONFLICT.into_response(),
        Err(ActionError::Invalid(message)) => {
            report_page(app, user, access, number, Some(message)).await
        }
        Err(ActionError::Database(error)) => server_error(&error.into()),
        Err(ActionError::MailFailed) => {
            tracing::error!("cannot queue a reporter's status mail");
            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }
    }
}

/// Which report a POST names, from the path.
fn number_of(path: &[(String, String)]) -> Option<i64> {
    path_id(path, "number")
}

/// `POST …/approve`.
pub async fn approve(
    State(app): State<AppState>,
    Extension(user): Extension<SessionUser>,
    Extension(access): Extension<ProjectAccess>,
    Path(path): Path<Vec<(String, String)>>,
) -> Response {
    let Some(number) = number_of(&path) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let mailing = mailing(&app);
    act(&app, &user, &access, number, move |tx, p, a, now| {
        moderate::transition(tx, &mailing, p, number, &Transition::Approve, a, now)
    })
    .await
}

/// `POST …/reject`.
pub async fn reject(
    State(app): State<AppState>,
    Extension(user): Extension<SessionUser>,
    Extension(access): Extension<ProjectAccess>,
    Path(path): Path<Vec<(String, String)>>,
) -> Response {
    let Some(number) = number_of(&path) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let mailing = mailing(&app);
    act(&app, &user, &access, number, move |tx, p, a, now| {
        moderate::transition(tx, &mailing, p, number, &Transition::Reject, a, now)
    })
    .await
}

#[derive(Deserialize)]
pub struct StatusForm {
    #[serde(default)]
    to: String,
    #[serde(default)]
    reason: String,
}

/// `POST …/status`: `to` = open, in_progress, fixed, closed (with `reason`), hidden or
/// unhide.
pub async fn change_status(
    State(app): State<AppState>,
    Extension(user): Extension<SessionUser>,
    Extension(access): Extension<ProjectAccess>,
    Path(path): Path<Vec<(String, String)>>,
    Form(form): Form<StatusForm>,
) -> Response {
    let Some(number) = number_of(&path) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let transition = match form.to.as_str() {
        "hidden" => Transition::Hide,
        "unhide" => Transition::Unhide,
        "closed" => match parse_close_reason(&form.reason) {
            Ok(reason) => Transition::Move(Status::Closed, Some(reason)),
            Err(message) => return report_page(&app, &user, &access, number, Some(message)).await,
        },
        other => match Status::parse(other) {
            Some(status) => Transition::Move(status, None),
            None => return StatusCode::BAD_REQUEST.into_response(),
        },
    };
    let mailing = mailing(&app);
    act(&app, &user, &access, number, move |tx, p, a, now| {
        moderate::transition(tx, &mailing, p, number, &transition, a, now)
    })
    .await
}

#[derive(Deserialize)]
pub struct EditForm {
    #[serde(default)]
    title: String,
    #[serde(default)]
    body: String,
}

/// Checks a body as a submission does, off the async threads.
async fn check_markdown(body: String) -> Result<String, &'static str> {
    match tokio::task::spawn_blocking(move || crate::markdown::check(&body).map(|()| body)).await {
        Ok(Ok(body)) => Ok(body),
        Ok(Err(refused)) => Err(refused.message()),
        Err(_) => Err("The text could not be checked."),
    }
}

/// `POST …/edit`: title and body under the submission rules.
pub async fn edit(
    State(app): State<AppState>,
    Extension(user): Extension<SessionUser>,
    Extension(access): Extension<ProjectAccess>,
    Path(path): Path<Vec<(String, String)>>,
    Form(form): Form<EditForm>,
) -> Response {
    let Some(number) = number_of(&path) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let parsed = parse_title(&form.title).and_then(|title| Ok((title, parse_body(&form.body)?)));
    let (title, body) = match parsed {
        Ok(parsed) => parsed,
        Err(problem) => {
            return report_page(&app, &user, &access, number, Some(problem.message)).await;
        }
    };
    let body = match check_markdown(body).await {
        Ok(body) => body,
        Err(message) => return report_page(&app, &user, &access, number, Some(message)).await,
    };
    act(&app, &user, &access, number, move |tx, p, a, now| {
        moderate::edit(tx, p, number, &title, &body, a, now).map(drop)
    })
    .await
}

#[derive(Deserialize)]
pub struct KindForm {
    #[serde(default)]
    kind: String,
}

/// `POST …/kind`.
pub async fn change_kind(
    State(app): State<AppState>,
    Extension(user): Extension<SessionUser>,
    Extension(access): Extension<ProjectAccess>,
    Path(path): Path<Vec<(String, String)>>,
    Form(form): Form<KindForm>,
) -> Response {
    let Some(number) = number_of(&path) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let kind = match form.kind.as_str() {
        "bug" => Kind::Bug,
        "feature" => Kind::Feature,
        _ => return StatusCode::BAD_REQUEST.into_response(),
    };
    act(&app, &user, &access, number, move |tx, p, a, now| {
        moderate::change_kind(tx, p, number, kind, a, now).map(drop)
    })
    .await
}

#[derive(Deserialize)]
pub struct NoteForm {
    #[serde(default)]
    body: String,
}

async fn checked_note(text: &str) -> Result<String, &'static str> {
    let body = parse_note(text).map_err(|problem| problem.message)?;
    check_markdown(body).await
}

/// `POST …/notes`.
pub async fn add_note(
    State(app): State<AppState>,
    Extension(user): Extension<SessionUser>,
    Extension(access): Extension<ProjectAccess>,
    Path(path): Path<Vec<(String, String)>>,
    Form(form): Form<NoteForm>,
) -> Response {
    let Some(number) = number_of(&path) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let body = match checked_note(&form.body).await {
        Ok(body) => body,
        Err(message) => return report_page(&app, &user, &access, number, Some(message)).await,
    };
    act(&app, &user, &access, number, move |tx, p, a, now| {
        moderate::add_note(tx, p, number, &body, a, now).map(drop)
    })
    .await
}

/// `POST …/notes/{note}/edit`.
pub async fn edit_note(
    State(app): State<AppState>,
    Extension(user): Extension<SessionUser>,
    Extension(access): Extension<ProjectAccess>,
    Path(path): Path<Vec<(String, String)>>,
    Form(form): Form<NoteForm>,
) -> Response {
    let (Some(number), Some(note)) = (number_of(&path), path_id(&path, "note")) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let body = match checked_note(&form.body).await {
        Ok(body) => body,
        Err(message) => return report_page(&app, &user, &access, number, Some(message)).await,
    };
    act(&app, &user, &access, number, move |tx, p, a, now| {
        moderate::edit_note(tx, p, number, note, &body, a, now).map(drop)
    })
    .await
}

/// `POST …/notes/{note}/delete`.
pub async fn delete_note(
    State(app): State<AppState>,
    Extension(user): Extension<SessionUser>,
    Extension(access): Extension<ProjectAccess>,
    Path(path): Path<Vec<(String, String)>>,
) -> Response {
    let (Some(number), Some(note)) = (number_of(&path), path_id(&path, "note")) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    act(&app, &user, &access, number, move |tx, p, a, now| {
        moderate::delete_note(tx, p, number, note, a, now)
    })
    .await
}

#[derive(Deserialize)]
pub struct DeleteForm {
    #[serde(default)]
    confirm: String,
}

/// `POST …/delete` (admin only): the report and everything stored for it.
pub async fn delete(
    State(app): State<AppState>,
    Extension(user): Extension<SessionUser>,
    Extension(access): Extension<ProjectAccess>,
    Path(path): Path<Vec<(String, String)>>,
    Form(form): Form<DeleteForm>,
) -> Response {
    let Some(number) = number_of(&path) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    if form.confirm != "yes" {
        let message = "Tick the box to confirm the deletion.";
        return report_page(&app, &user, &access, number, Some(message)).await;
    }
    let (project_id, actor, now) = (access.project_id, actor(&user), app.clock.unix());
    let deleted = app
        .db
        .write(move |tx| moderate::delete(tx, project_id, number, actor, now))
        .await;
    match deleted {
        Ok(()) => see_other(format!("/admin/p/{}", access.slug)),
        Err(ActionError::NotFound) => StatusCode::NOT_FOUND.into_response(),
        Err(ActionError::Conflict | ActionError::Invalid(_) | ActionError::MailFailed) => {
            StatusCode::CONFLICT.into_response()
        }
        Err(ActionError::Database(error)) => server_error(&error.into()),
    }
}

/// A bulk rejection as requested; `None` answers 400.
fn parse_selection(fields: &[(String, String)]) -> Option<(Selection, &'static str)> {
    let action = fields
        .iter()
        .find(|(k, _)| k == "action")
        .map(|(_, v)| v.as_str());
    let numbers: Vec<i64> = fields
        .iter()
        .filter(|(k, _)| k == "n")
        .map(|(_, v)| parse_id(v))
        .collect::<Option<_>>()?;
    match action? {
        "selected" if !numbers.is_empty() && numbers.len() <= usize::try_from(BULK_MAX).ok()? => {
            Some((Selection::Numbers(numbers), "selected"))
        }
        "source" if numbers.len() == 1 => Some((Selection::SourceOf(numbers[0]), "source")),
        "all" if numbers.is_empty() => Some((Selection::All, "all")),
        _ => None,
    }
}

#[derive(Template)]
#[template(path = "admin_bulk.html")]
struct BulkPage {
    chrome: Chrome,
    nav: Nav,
    slug: String,
    action: &'static str,
    description: &'static str,
    numbers: Vec<i64>,
    count: i64,
    max: i64,
}

/// `GET /admin/p/{slug}/bulk`: the confirmation, stating the count.
pub async fn bulk_confirm(
    State(app): State<AppState>,
    Extension(user): Extension<SessionUser>,
    Extension(access): Extension<ProjectAccess>,
    Query(fields): Query<Vec<(String, String)>>,
) -> Response {
    let Some((selection, action)) = parse_selection(&fields) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    let project_id = access.project_id;
    let counted = selection.clone();
    let count = match app
        .db
        .read(move |conn| moderate::count_selection(conn, project_id, &counted))
        .await
    {
        Ok(count) => count,
        Err(error) => return server_error(&error.into()),
    };
    let (numbers, description) = match &selection {
        Selection::Numbers(numbers) => (numbers.clone(), "The selected reports"),
        Selection::SourceOf(number) => (vec![*number], "All pending from this report's network"),
        Selection::All => (Vec::new(), "All pending reports of the project"),
    };
    html(&BulkPage {
        chrome: Chrome::new(),
        nav: Nav::of(&user),
        slug: access.slug.clone(),
        action,
        description,
        numbers,
        count,
        max: BULK_MAX,
    })
}

/// `POST /admin/p/{slug}/bulk`: rejects the matching pending reports as spam.
pub async fn bulk_reject(
    State(app): State<AppState>,
    Extension(user): Extension<SessionUser>,
    Extension(access): Extension<ProjectAccess>,
    Form(fields): Form<Vec<(String, String)>>,
) -> Response {
    let Some((selection, _)) = parse_selection(&fields) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    let (project_id, actor, now) = (access.project_id, actor(&user), app.clock.unix());
    let mailing = mailing(&app);
    let rejected = app
        .db
        .write(move |tx| {
            moderate::reject_selection(tx, &mailing, project_id, &selection, actor, now)
        })
        .await;
    match rejected {
        Ok(_) => see_other(format!("/admin/p/{}?status=pending", access.slug)),
        Err(ActionError::Database(error)) => server_error(&error.into()),
        Err(_) => StatusCode::CONFLICT.into_response(),
    }
}

/// `POST …/erase-contact` (admin only): the reporter's address and its queued mail, then
/// a checkpoint so the WAL keeps no copy.
pub async fn erase_contact(
    State(app): State<AppState>,
    Extension(user): Extension<SessionUser>,
    Extension(access): Extension<ProjectAccess>,
    Path(path): Path<Vec<(String, String)>>,
) -> Response {
    let Some(number) = number_of(&path) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let (project_id, actor, now) = (access.project_id, actor(&user), app.clock.unix());
    let erased = app
        .db
        .write(move |tx| {
            let Some((id, _)) = moderate::find(tx, project_id, number)? else {
                return Ok::<_, rusqlite::Error>(None);
            };
            let erased = crate::verify::erase(tx, id)?;
            if erased {
                crate::audit::audit(
                    tx,
                    actor,
                    crate::audit::Action::ReportEraseContact,
                    crate::audit::Target::Report(id),
                    now,
                )?;
            }
            Ok(Some(erased))
        })
        .await;
    match erased {
        Ok(Some(_)) => {
            crate::jobs::checkpoint(&app.db).await;
            see_other(report_path(&access, number))
        }
        Ok(None) => StatusCode::NOT_FOUND.into_response(),
        Err(error) => server_error(&error.into()),
    }
}
