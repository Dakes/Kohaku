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

use super::{Nav, Section};
use crate::audit::Actor;
use crate::auth::access::ProjectAccess;
use crate::auth::session::SessionUser;
use crate::db::migrate::DbFailure;
use crate::http::errors::OwnBody;
use crate::markdown::{Html, Links, render_html};
use crate::pages::{Chrome, html};
use crate::reports::board::{self, Priority};
use crate::reports::moderate::{
    self, ActionError, BULK_MAX, Selection, Status, Transition, parse_close_reason, parse_note,
};
use crate::reports::{Kind, parse_body, parse_title};
use crate::routing::AppState;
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

fn board_path(access: &ProjectAccess, kind: Option<&str>) -> String {
    match kind {
        Some(kind) => format!("/admin/p/{}?kind={kind}", access.slug),
        None => format!("/admin/p/{}", access.slug),
    }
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
    kind: Option<&'static str>,
    /// The last number shown, when older reports follow.
    older: Option<i64>,
}

/// What `/admin/p/{slug}` shows: the board, or one status as a list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum View {
    Board(Option<&'static str>),
    /// A status, the number the page continues below, and a kind filter.
    List(Status, i64, Option<&'static str>),
}

/// `status`, `before` and `kind`, each at most once and nothing else; `before` only on a
/// list. `None` answers 400.
fn parse_view(fields: &[(String, String)]) -> Option<View> {
    let (mut status, mut before, mut kind) = (None, None, None);
    for (name, value) in fields {
        let slot = match name.as_str() {
            "status" => &mut status,
            "before" => &mut before,
            "kind" => &mut kind,
            _ => return None,
        };
        if slot.replace(value.as_str()).is_some() {
            return None;
        }
    }
    let kind = match kind {
        None => None,
        Some("bug") => Some("bug"),
        Some("feature") => Some("feature"),
        Some(_) => return None,
    };
    match (status, before) {
        (None, None) => Some(View::Board(kind)),
        (None, Some(_)) => None,
        (Some(status), before) => {
            let before = match before {
                None => i64::MAX,
                Some(text) => parse_id(text)?,
            };
            Some(View::List(Status::parse(status)?, before, kind))
        }
    }
}

/// The project's name and custom domain.
fn project_info(conn: &Connection, id: i64) -> rusqlite::Result<(String, Option<String>)> {
    conn.query_row(
        "SELECT name, public_host FROM projects WHERE id = ?1",
        [id],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )
}

/// `GET /admin/p/{slug}`: the board; with `?status=…` that status as a list.
pub async fn list(
    State(app): State<AppState>,
    Extension(user): Extension<SessionUser>,
    Extension(access): Extension<ProjectAccess>,
    Query(query): Query<Vec<(String, String)>>,
) -> Response {
    match parse_view(&query) {
        Some(View::Board(kind)) => board_page(&app, &user, &access, kind).await,
        Some(View::List(status, before, kind)) => {
            list_page(&app, &user, &access, status, before, kind).await
        }
        None => StatusCode::BAD_REQUEST.into_response(),
    }
}

async fn list_page(
    app: &AppState,
    user: &SessionUser,
    access: &ProjectAccess,
    status: Status,
    before: i64,
    kind: Option<&'static str>,
) -> Response {
    let project_id = access.project_id;
    let read = app
        .db
        .read(move |conn| {
            let info = project_info(conn, project_id)?;
            let counts: Vec<i64> = Status::ALL
                .iter()
                .map(|s| {
                    conn.query_row(
                        "SELECT count(*) FROM reports
                         WHERE project_id = ?1 AND status = ?2 AND (?3 IS NULL OR kind = ?3)",
                        params![project_id, s.as_str(), kind],
                        |row| row.get(0),
                    )
                })
                .collect::<rusqlite::Result<_>>()?;
            let rows: Vec<(i64, String, String, i64)> = conn
                .prepare(
                    "SELECT number, title, kind, created_at FROM reports
                     WHERE project_id = ?1 AND status = ?2 AND number < ?4
                       AND (?5 IS NULL OR kind = ?5)
                     ORDER BY number DESC LIMIT ?3",
                )?
                .query_map(
                    params![project_id, status.as_str(), LIST_MAX + 1, before, kind],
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
    let public_url = crate::projects::public_home(&access.slug, host.as_deref());
    let nav = match Nav::load(app, user, Section::Project, Some(&access.slug)).await {
        Ok(nav) => nav,
        Err(response) => return *response,
    };
    html(&ListPage {
        chrome: Chrome::themed(nav.theme()),
        nav,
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
        kind,
        older,
    })
}

/// A move a board card offers: a status button (or the close form) shown only on cards
/// whose status allows it, so the board's script can re-show them after a move.
struct BoardMove {
    label: &'static str,
    /// The route after `/r/{n}/`: approve, reject or status.
    path: &'static str,
    to: Option<&'static str>,
    /// The column the card ends in; empty when it leaves the board.
    column: &'static str,
    /// The statuses it moves from, space-separated, from the transition table.
    from: String,
    danger: bool,
}

impl BoardMove {
    fn allows(&self, status: &str) -> bool {
        self.from.split(' ').any(|s| s == status)
    }
}

/// Every move of the board, the close move last (it has its own form, for the reason).
fn board_moves() -> Vec<BoardMove> {
    let from = |transition: Transition| -> String {
        let statuses: Vec<&str> = transition
            .allowed_from()
            .iter()
            .map(|s| s.as_str())
            .collect();
        statuses.join(" ")
    };
    let step = |label, path, to, column, transition, danger| BoardMove {
        label,
        path,
        to,
        column,
        from: from(transition),
        danger,
    };
    vec![
        step(
            "Approve",
            "approve",
            None,
            "open",
            Transition::Approve,
            false,
        ),
        step(
            "Start work",
            "status",
            Some("in_progress"),
            "in_progress",
            Transition::Move(Status::InProgress, None),
            false,
        ),
        step(
            "Mark fixed or implemented",
            "status",
            Some("fixed"),
            "fixed",
            Transition::Move(Status::Fixed, None),
            false,
        ),
        step(
            "Move to open",
            "status",
            Some("open"),
            "open",
            Transition::Move(Status::Open, None),
            false,
        ),
        step(
            "Hide",
            "status",
            Some("hidden"),
            "",
            Transition::Hide,
            false,
        ),
        step(
            "Reject as spam",
            "reject",
            None,
            "",
            Transition::Reject,
            true,
        ),
        step(
            "Close",
            "status",
            Some("closed"),
            "closed",
            Transition::Move(Status::Closed, None),
            false,
        ),
    ]
}

/// A card as the board shows it.
struct TicketView {
    number: i64,
    title: String,
    kind: String,
    kind_label: &'static str,
    priority: Priority,
    /// The "+1" count, while the project has +1 on and it is above 0.
    plus_ones: Option<i64>,
    screenshots: i64,
    age: String,
}

struct BoardColumn {
    status: &'static str,
    label: &'static str,
    count: i64,
    tickets: Vec<TicketView>,
    more: bool,
}

#[derive(Template)]
#[template(path = "admin_board.html")]
struct BoardPage {
    chrome: Chrome,
    nav: Nav,
    name: String,
    slug: String,
    public_url: String,
    kind: Option<&'static str>,
    columns: Vec<BoardColumn>,
    spam: i64,
    hidden: i64,
    moves: Vec<BoardMove>,
    priorities: [Priority; 5],
    board_script: &'static str,
}

/// How long ago, for a card: minutes, hours or days, then the date.
fn age(now: i64, then: i64) -> String {
    let seconds = (now - then).max(0);
    match seconds {
        0..3_600 => format!("{} min", seconds / 60),
        3_600..86_400 => format!("{} h", seconds / 3_600),
        86_400..5_184_000 => format!("{} d", seconds / 86_400),
        _ => format_date(then),
    }
}

/// The board (report-board: Maintainer board).
async fn board_page(
    app: &AppState,
    user: &SessionUser,
    access: &ProjectAccess,
    kind: Option<&'static str>,
) -> Response {
    let project_id = access.project_id;
    let read = app
        .db
        .read(move |conn| {
            let project = crate::projects::get(conn, project_id)?;
            let columns = board::columns(conn, project_id, kind)?;
            let counts = board::counts(conn, project_id, kind)?;
            Ok::<_, rusqlite::Error>((project, columns, counts))
        })
        .await;
    let (project, columns, counts) = match read {
        Ok((Some(project), columns, counts)) => (project, columns, counts),
        Ok((None, _, _)) => return StatusCode::NOT_FOUND.into_response(),
        Err(error) => return server_error(&error.into()),
    };
    let nav = match Nav::load(app, user, Section::Project, Some(&access.slug)).await {
        Ok(nav) => nav,
        Err(response) => return *response,
    };
    let count_of = |status: Status| {
        counts
            .iter()
            .find(|(s, _)| *s == status)
            .map_or(0, |(_, n)| *n)
    };
    let (now, plus_one) = (app.clock.unix(), project.settings.plus_one_enabled);
    html(&BoardPage {
        chrome: Chrome::themed(nav.theme()),
        nav,
        public_url: project.public_home(),
        name: project.settings.name,
        slug: access.slug.clone(),
        kind,
        columns: columns
            .into_iter()
            .map(|column| BoardColumn {
                status: column.status.as_str(),
                label: column.status.label(),
                count: count_of(column.status),
                more: column.more,
                tickets: column
                    .tickets
                    .into_iter()
                    .map(|ticket| TicketView {
                        kind_label: kind_label(&ticket.kind),
                        number: ticket.number,
                        title: ticket.title,
                        kind: ticket.kind,
                        priority: ticket.priority,
                        plus_ones: (plus_one && ticket.plus_one_count > 0)
                            .then_some(ticket.plus_one_count),
                        screenshots: ticket.screenshots,
                        age: age(now, ticket.created_at),
                    })
                    .collect(),
            })
            .collect(),
        spam: count_of(Status::Spam),
        hidden: count_of(Status::Hidden),
        moves: board_moves(),
        priorities: Priority::ALL,
        board_script: crate::assets::path("board.js"),
    })
}

/// A status button of the report page, with its button class.
struct ActionButton {
    label: &'static str,
    path: &'static str,
    to: Option<&'static str>,
    style: &'static str,
}

/// The status buttons of a report: the usual next step primary, spam rejection danger,
/// hiding quiet.
fn actions_for(status: Status) -> Vec<ActionButton> {
    let button = |label, path, to, style| ActionButton {
        label,
        path,
        to,
        style,
    };
    let mut actions = match status {
        Status::Pending => vec![
            button("Approve", "approve", None, "btn-primary"),
            button("Reject as spam", "reject", None, "btn-danger"),
        ],
        Status::Open => vec![
            button("Start work", "status", Some("in_progress"), "btn-primary"),
            button("Mark fixed or implemented", "status", Some("fixed"), ""),
        ],
        Status::InProgress => vec![
            button(
                "Mark fixed or implemented",
                "status",
                Some("fixed"),
                "btn-primary",
            ),
            button("Back to open", "status", Some("open"), ""),
        ],
        Status::Fixed | Status::Closed => {
            vec![button("Reopen", "status", Some("open"), "btn-primary")]
        }
        Status::Spam => Vec::new(),
        Status::Hidden => vec![button("Unhide", "status", Some("unhide"), "btn-primary")],
    };
    if status != Status::Hidden {
        actions.push(button("Hide", "status", Some("hidden"), "btn-quiet"));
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
    /// The report's public page, while it is public.
    public_url: Option<String>,
    priority: Priority,
    priorities: [Priority; 5],
}

/// A report as the maintainer page reads it.
struct Stored {
    title: String,
    body: String,
    kind: String,
    status: Status,
    close_reason: Option<String>,
    created_at: i64,
    priority: Priority,
    notes: Vec<(i64, String)>,
    from_source: i64,
    project_name: String,
    public_host: Option<String>,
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
            "SELECT id, title, body, kind, status, close_reason, created_at, priority
             FROM reports WHERE project_id = ?1 AND number = ?2",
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
                        priority: Priority::from_stored(row.get(7)?),
                        notes: Vec::new(),
                        from_source: 0,
                        project_name: String::new(),
                        public_host: None,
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
    (stored.project_name, stored.public_host) = project_info(conn, project_id)?;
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
    let nav = match Nav::load(app, user, Section::Project, Some(&access.slug)).await {
        Ok(nav) => nav,
        Err(response) => return *response,
    };
    let public_url = status.is_public().then(|| {
        let home = crate::projects::public_home(&access.slug, stored.public_host.as_deref());
        format!("{}r/{number}", home)
    });
    let mut response = html(&ReportPage {
        chrome: Chrome::themed(nav.theme()),
        nav,
        public_url,
        priority: stored.priority,
        priorities: Priority::ALL,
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

/// Where a successful move answers (report-board: Moving cards).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Back {
    /// `303` to the report page: the default.
    Report,
    /// `303` to the board, keeping its kind filter.
    Board(Option<&'static str>),
    /// `204`: the board's script moved the card already.
    Nothing,
}

/// The fields of a move's form: each of `names` (and the `csrf` the guard checked) at
/// most once, nothing else; `None` answers 400 (report-board: Invalid priority requests,
/// Move requests).
fn move_fields<'a>(pairs: &'a [(String, String)], names: &[&str]) -> Option<MoveFields<'a>> {
    let mut found: Vec<(&str, &str)> = Vec::new();
    for (name, value) in pairs {
        let name = name.as_str();
        let known = name == "csrf" || names.contains(&name);
        if !known || found.iter().any(|(n, _)| *n == name) {
            return None;
        }
        found.push((name, value.as_str()));
    }
    Some(MoveFields(found))
}

struct MoveFields<'a>(Vec<(&'a str, &'a str)>);

impl MoveFields<'_> {
    /// A field's value; empty when absent.
    fn get(&self, name: &str) -> &str {
        self.0
            .iter()
            .find(|(n, _)| *n == name)
            .map_or("", |(_, v)| v)
    }

    /// `back`: only `report`, `board` and `none`, empty meaning `report`; `kind` (bug or
    /// feature) only with `board`.
    fn back(&self) -> Option<Back> {
        let kind = match self.get("kind") {
            "" => None,
            "bug" => Some("bug"),
            "feature" => Some("feature"),
            _ => return None,
        };
        match (self.get("back"), kind) {
            ("" | "report", None) => Some(Back::Report),
            ("board", kind) => Some(Back::Board(kind)),
            ("none", None) => Some(Back::Nothing),
            _ => None,
        }
    }
}

#[derive(Template)]
#[template(path = "refused.html")]
struct RefusedPage {
    chrome: Chrome,
    back: String,
    label: &'static str,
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
    act_to(app, user, access, number, Back::Report, work).await
}

/// [`act`], answering a success as `back` asks.
async fn act_to<F>(
    app: &AppState,
    user: &SessionUser,
    access: &ProjectAccess,
    number: i64,
    back: Back,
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
        Ok(()) => match back {
            Back::Report => see_other(report_path(access, number)),
            Back::Board(kind) => see_other(board_path(access, kind)),
            Back::Nothing => StatusCode::NO_CONTENT.into_response(),
        },
        Err(ActionError::NotFound) => StatusCode::NOT_FOUND.into_response(),
        // Without the board's script the maintainer sees this page: give a way back.
        Err(ActionError::Conflict) => {
            let (back, label) = match back {
                Back::Nothing => return StatusCode::CONFLICT.into_response(),
                Back::Report => (report_path(access, number), "Back to the report"),
                Back::Board(kind) => (board_path(access, kind), "Back to the board"),
            };
            let mut response = html(&RefusedPage {
                chrome: Chrome::new(),
                back,
                label,
            });
            *response.status_mut() = StatusCode::CONFLICT;
            response.extensions_mut().insert(OwnBody);
            response
        }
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
    Form(pairs): Form<Vec<(String, String)>>,
) -> Response {
    let Some(number) = number_of(&path) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let Some(back) = move_fields(&pairs, &["back", "kind"]).and_then(|f| f.back()) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    let mailing = mailing(&app);
    act_to(&app, &user, &access, number, back, move |tx, p, a, now| {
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
    Form(pairs): Form<Vec<(String, String)>>,
) -> Response {
    let Some(number) = number_of(&path) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let Some(back) = move_fields(&pairs, &["back", "kind"]).and_then(|f| f.back()) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    let mailing = mailing(&app);
    act_to(&app, &user, &access, number, back, move |tx, p, a, now| {
        moderate::transition(tx, &mailing, p, number, &Transition::Reject, a, now)
    })
    .await
}

/// `POST …/status`: `to` = open, in_progress, fixed, closed (with `reason`), hidden or
/// unhide.
pub async fn change_status(
    State(app): State<AppState>,
    Extension(user): Extension<SessionUser>,
    Extension(access): Extension<ProjectAccess>,
    Path(path): Path<Vec<(String, String)>>,
    Form(pairs): Form<Vec<(String, String)>>,
) -> Response {
    let Some(number) = number_of(&path) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let Some(form) = move_fields(&pairs, &["to", "reason", "back", "kind"]) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    let Some(back) = form.back() else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    let transition = match form.get("to") {
        "hidden" => Transition::Hide,
        "unhide" => Transition::Unhide,
        "closed" => match parse_close_reason(form.get("reason")) {
            Ok(reason) => Transition::Move(Status::Closed, Some(reason)),
            Err(message) => return report_page(&app, &user, &access, number, Some(message)).await,
        },
        other => match Status::parse(other) {
            Some(status) => Transition::Move(status, None),
            None => return StatusCode::BAD_REQUEST.into_response(),
        },
    };
    let mailing = mailing(&app);
    act_to(&app, &user, &access, number, back, move |tx, p, a, now| {
        moderate::transition(tx, &mailing, p, number, &transition, a, now)
    })
    .await
}

/// `POST …/priority`: none, low, medium, high or urgent (report-board: Setting the priority).
pub async fn set_priority(
    State(app): State<AppState>,
    Extension(user): Extension<SessionUser>,
    Extension(access): Extension<ProjectAccess>,
    Path(path): Path<Vec<(String, String)>>,
    Form(pairs): Form<Vec<(String, String)>>,
) -> Response {
    let Some(number) = number_of(&path) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let Some(form) = move_fields(&pairs, &["priority", "back", "kind"]) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    let (Some(priority), Some(back)) = (Priority::parse(form.get("priority")), form.back()) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    act_to(&app, &user, &access, number, back, move |tx, p, a, now| {
        board::set_priority(tx, p, number, priority, a, now)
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
    let nav = match Nav::load(&app, &user, Section::Project, Some(&access.slug)).await {
        Ok(nav) => nav,
        Err(response) => return *response,
    };
    html(&BulkPage {
        chrome: Chrome::themed(nav.theme()),
        nav,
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
