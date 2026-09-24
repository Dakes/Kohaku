//! Public report lists, detail pages and the read API, on the main host under
//! `/p/{slug}` and at the root of a project's domain (moderation: Public pages and read
//! API; change moderation D6). Reads only through [`super::public`].

use askama::Template;
use axum::extract::{Path, Query, RawPathParams, State};
use axum::http::{StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::{Extension, Json};

use super::public::{self, Cursor, Page, PublicDetail, PublicReport, Shot, Sort, Tab};
use super::submit::{Public, json_error, redirect, resolve, server_error};
use crate::db::migrate::DbFailure;
use crate::markdown::{Html, Links, render_html};
use crate::pages::{Chrome, html};
use crate::routing::AppState;
use crate::routing::hosts::ProjectId;
use crate::routing::urls::Urls;
use crate::time::{format_date, format_rfc3339};

/// A list request as parsed; `None` answers 400.
struct ListRequest {
    tab: Tab,
    sort: Sort,
    kind: Option<&'static str>,
    cursor: Option<Cursor>,
}

/// A list query, each of `status`, `sort`, `kind` and `cursor` at most once and nothing
/// else; `sort=wanted` only on Open and In progress of a project with +1 on.
fn parse_list(fields: &[(String, String)], plus_one: bool) -> Option<ListRequest> {
    let mut status = None;
    let mut sort = None;
    let mut kind = None;
    let mut cursor = None;
    for (name, value) in fields {
        let slot = match name.as_str() {
            "status" => &mut status,
            "sort" => &mut sort,
            "kind" => &mut kind,
            "cursor" => &mut cursor,
            _ => return None,
        };
        if slot.replace(value.as_str()).is_some() {
            return None;
        }
    }
    let tab = match status {
        None => Tab::Open,
        Some(status) => Tab::parse(status)?,
    };
    let sort = match sort {
        None => Sort::Newest,
        Some("wanted") if plus_one && matches!(tab, Tab::Open | Tab::InProgress) => Sort::Wanted,
        Some(_) => return None,
    };
    let kind = match kind {
        None => None,
        Some("bug") => Some("bug"),
        Some("feature") => Some("feature"),
        Some(_) => return None,
    };
    let cursor = match cursor {
        None => None,
        Some(text) => Some(Cursor::decode(tab, sort, text)?),
    };
    Some(ListRequest {
        tab,
        sort,
        kind,
        cursor,
    })
}

/// A report number from the path: decimal, from 1, nothing else.
pub(crate) fn parse_number(text: &str) -> Option<i64> {
    if text.is_empty() || text.len() > 18 || !text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    text.parse().ok().filter(|&n| n >= 1)
}

fn kind_label(kind: &str) -> &'static str {
    match kind {
        "feature" => "Feature",
        _ => "Bug",
    }
}

/// A public status as shown: a fixed feature request is "Implemented".
fn status_label(status: &str, kind: &str) -> &'static str {
    match (status, kind) {
        ("open", _) => "Open",
        ("in_progress", _) => "In progress",
        ("closed", _) => "Closed",
        ("fixed", "feature") => "Implemented",
        _ => "Fixed",
    }
}

fn tab_label(tab: Tab, kinds: bool) -> &'static str {
    match tab {
        Tab::Open => "Open",
        Tab::InProgress => "In progress",
        Tab::Closed => "Closed",
        Tab::Fixed if kinds => "Fixed / Implemented",
        Tab::Fixed => "Fixed",
    }
}

/// The absolute URL of a report: on the project's domain when it has one.
fn report_url(app: &AppState, public: &Public, number: i64) -> String {
    match &public.project.settings.public_host {
        Some(host) => format!("{}/r/{number}", Urls::project_origin(host)),
        None => app
            .urls
            .main(&format!("/p/{}/r/{number}", public.project.slug)),
    }
}

/// The path of a report's screenshot under the project's base.
fn screenshot_path(number: i64, shot: &Shot) -> String {
    format!("/r/{number}/s/{}", shot.url_id())
}

async fn page_of(
    app: &AppState,
    project_id: i64,
    request: &ListRequest,
) -> Result<(Page, bool), DbFailure> {
    let (tab, sort, kind, cursor) = (request.tab, request.sort, request.kind, request.cursor);
    app.db
        .read(move |conn| {
            let page = public::list(conn, project_id, tab, sort, kind, cursor)?;
            Ok::<_, rusqlite::Error>((page, public::shows_kinds(conn, project_id)?))
        })
        .await
        .map_err(DbFailure::from)
}

async fn detail_of(
    app: &AppState,
    project_id: i64,
    number: i64,
) -> Result<Option<(PublicDetail, bool)>, DbFailure> {
    app.db
        .read(move |conn| {
            let Some(detail) = public::detail(conn, project_id, number)? else {
                return Ok::<_, rusqlite::Error>(None);
            };
            Ok(Some((detail, public::shows_kinds(conn, project_id)?)))
        })
        .await
        .map_err(DbFailure::from)
}

/// Renders a body and the notes off the async threads; a stored body always renders,
/// since it passed the same checks when saved.
async fn render_all(body: String, notes: Vec<String>) -> Option<(Html, Vec<Html>)> {
    tokio::task::spawn_blocking(move || {
        let body = render_html(&body, Links::Live).ok()?;
        let notes = notes
            .iter()
            .map(|note| render_html(note, Links::Live).ok())
            .collect::<Option<Vec<_>>>()?;
        Some((body, notes))
    })
    .await
    .ok()
    .flatten()
}

struct TabLink {
    label: &'static str,
    status: &'static str,
    current: bool,
}

struct Row {
    number: i64,
    title: String,
    kind: String,
    kind_label: &'static str,
    status_label: &'static str,
    /// The "+1" count, while the project has +1 on.
    plus_ones: Option<i64>,
}

#[derive(Template)]
#[template(path = "public_list.html")]
struct ListPage<'a> {
    chrome: Chrome,
    name: &'a str,
    base: &'a str,
    features: bool,
    kinds: bool,
    tabs: Vec<TabLink>,
    status: &'static str,
    kind: Option<&'static str>,
    /// The sort links, on tabs that can be sorted by "+1".
    sorts: bool,
    wanted: bool,
    rows: Vec<Row>,
    next: Option<String>,
}

struct NoteView {
    date: String,
    html: Html,
}

struct ShotView {
    src: String,
    width: i64,
    height: i64,
}

#[derive(Template)]
#[template(path = "public_report.html")]
struct ReportPage<'a> {
    chrome: Chrome,
    name: &'a str,
    base: &'a str,
    kinds: bool,
    number: i64,
    title: &'a str,
    kind: &'a str,
    kind_label: &'static str,
    status_label: &'static str,
    close_reason: Option<&'a str>,
    created: String,
    /// Sanitized by the Markdown pipeline.
    body_html: Html,
    notes: Vec<NoteView>,
    screenshots: Vec<ShotView>,
    error: Option<&'static str>,
    /// The "+1" count, while the project has +1 on.
    plus_ones: Option<i64>,
    /// The "+1" form, on open and in-progress reports.
    vote: Option<VoteForm>,
}

/// The "+1" button with its proof-of-work challenge, solved in the background.
struct VoteForm {
    challenge: String,
    difficulty: u8,
    submit_script: &'static str,
    worker_script: &'static str,
}

async fn project(
    app: &AppState,
    params: &RawPathParams,
    host_project: Option<Extension<ProjectId>>,
) -> Result<Option<Public>, DbFailure> {
    resolve(app, params, host_project.map(|e| e.0)).await
}

/// `GET /`: a tab of public reports, 50 per page.
pub async fn list_page(
    State(app): State<AppState>,
    params: RawPathParams,
    host_project: Option<Extension<ProjectId>>,
    uri: Uri,
    Query(query): Query<Vec<(String, String)>>,
) -> Response {
    let public = match project(&app, &params, host_project).await {
        Ok(Some(public)) => public,
        Ok(None) => return StatusCode::NOT_FOUND.into_response(),
        Err(failure) => return server_error(&failure),
    };
    if let Some(response) = redirect(&app, &public, uri) {
        return response;
    }
    let plus_one = public.project.settings.plus_one_enabled;
    let Some(request) = parse_list(&query, plus_one) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    let (page, kinds) = match page_of(&app, public.project.id, &request).await {
        Ok(found) => found,
        Err(failure) => return server_error(&failure),
    };
    let rows = page
        .items
        .into_iter()
        .map(|report| Row {
            kind_label: kind_label(&report.kind),
            status_label: status_label(&report.status, &report.kind),
            number: report.number,
            title: report.title,
            kind: report.kind,
            plus_ones: report.plus_one_count,
        })
        .collect();
    html(&ListPage {
        chrome: Chrome::new(),
        name: &public.project.settings.name,
        base: &public.base,
        features: public.project.settings.features_enabled,
        kinds,
        tabs: Tab::ALL
            .iter()
            .map(|&tab| TabLink {
                label: tab_label(tab, kinds),
                status: tab.as_str(),
                current: tab == request.tab,
            })
            .collect(),
        status: request.tab.as_str(),
        kind: request.kind,
        sorts: plus_one && matches!(request.tab, Tab::Open | Tab::InProgress),
        wanted: request.sort == Sort::Wanted,
        rows,
        next: page.next,
    })
}

/// `GET /r/{n}`.
pub async fn report_page(
    State(app): State<AppState>,
    params: RawPathParams,
    host_project: Option<Extension<ProjectId>>,
    uri: Uri,
    Path(path): Path<Vec<(String, String)>>,
) -> Response {
    let public = match project(&app, &params, host_project).await {
        Ok(Some(public)) => public,
        Ok(None) => return StatusCode::NOT_FOUND.into_response(),
        Err(failure) => return server_error(&failure),
    };
    if let Some(response) = redirect(&app, &public, uri) {
        return response;
    }
    let Some(number) = number_param(&path) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    report_response(&app, &public, number, None).await
}

/// The report page, with a message about a refused "+1" (then 400).
pub(crate) async fn report_response(
    app: &AppState,
    public: &Public,
    number: i64,
    error: Option<&'static str>,
) -> Response {
    let app = app.clone();
    let (detail, kinds) = match detail_of(&app, public.project.id, number).await {
        Ok(Some(found)) => found,
        Ok(None) => return StatusCode::NOT_FOUND.into_response(),
        Err(failure) => return server_error(&failure),
    };
    let notes: Vec<String> = detail.notes.iter().map(|n| n.body.clone()).collect();
    let Some((body_html, notes_html)) = render_all(detail.body.clone(), notes).await else {
        tracing::error!("a stored report did not render");
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    let report = &detail.report;
    let votable =
        report.plus_one_count.is_some() && matches!(report.status.as_str(), "open" | "in_progress");
    let vote = if votable {
        let Some(challenge) = super::plus_one::challenge(&app, public.project.id, report.number)
        else {
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        };
        Some(VoteForm {
            challenge,
            difficulty: super::pow::PowPurpose::PlusOne.difficulty(),
            submit_script: crate::assets::path("submit.js"),
            worker_script: crate::assets::path("pow-worker.js"),
        })
    } else {
        None
    };
    let mut response = html(&ReportPage {
        chrome: Chrome::new(),
        name: &public.project.settings.name,
        base: &public.base,
        kinds,
        number: report.number,
        title: &report.title,
        kind: &report.kind,
        kind_label: kind_label(&report.kind),
        status_label: status_label(&report.status, &report.kind),
        close_reason: report.close_reason.as_deref(),
        created: format_date(report.created_at),
        body_html,
        notes: detail
            .notes
            .iter()
            .zip(notes_html)
            .map(|(note, html)| NoteView {
                date: format_date(note.created_at),
                html,
            })
            .collect(),
        screenshots: detail
            .screenshots
            .iter()
            .map(|shot| ShotView {
                src: format!("{}{}", public.base, screenshot_path(report.number, shot)),
                width: shot.width,
                height: shot.height,
            })
            .collect(),
        error,
        plus_ones: report.plus_one_count,
        vote,
    });
    if error.is_some() && response.status() == StatusCode::OK {
        *response.status_mut() = StatusCode::BAD_REQUEST;
        response
            .extensions_mut()
            .insert(crate::http::errors::OwnBody);
    }
    response
}

/// `GET /r/{n}/s/{id}`: a public report's screenshot, under its own sandbox CSP.
pub async fn screenshot(
    State(app): State<AppState>,
    params: RawPathParams,
    host_project: Option<Extension<ProjectId>>,
    Path(path): Path<Vec<(String, String)>>,
) -> Response {
    let public = match project(&app, &params, host_project).await {
        Ok(Some(public)) => public,
        Ok(None) => return StatusCode::NOT_FOUND.into_response(),
        Err(failure) => return server_error(&failure),
    };
    let number = number_param(&path);
    let id = path
        .iter()
        .find(|(name, _)| name == "id")
        .and_then(|(_, value)| crate::screenshots::store::decode_id(value));
    let (Some(number), Some(id)) = (number, id) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let project_id = public.project.id;
    match app
        .db
        .read(move |conn| public::screenshot(conn, project_id, number, &id))
        .await
    {
        Ok(Some(bytes)) => crate::screenshots::webp_response(bytes),
        Ok(None) => StatusCode::NOT_FOUND.into_response(),
        Err(error) => server_error(&error.into()),
    }
}

pub(crate) fn number_param(path: &[(String, String)]) -> Option<i64> {
    path.iter()
        .find(|(name, _)| name == "number")
        .and_then(|(_, value)| parse_number(value))
}

fn report_json(app: &AppState, public: &Public, report: &PublicReport) -> serde_json::Value {
    serde_json::json!({
        "number": report.number,
        "kind": report.kind,
        "title": report.title,
        "status": report.status,
        "close_reason": report.close_reason,
        "plus_one_count": report.plus_one_count,
        "created_at": format_rfc3339(report.created_at),
        "status_changed_at": format_rfc3339(report.status_changed_at),
        "url": report_url(app, public, report.number),
    })
}

/// `GET /api/v1/reports?status=…&kind=…&cursor=…`.
pub async fn list_json(
    State(app): State<AppState>,
    params: RawPathParams,
    host_project: Option<Extension<ProjectId>>,
    Query(query): Query<Vec<(String, String)>>,
) -> Response {
    let public = match project(&app, &params, host_project).await {
        Ok(Some(public)) => public,
        Ok(None) => return StatusCode::NOT_FOUND.into_response(),
        Err(failure) => return server_error(&failure),
    };
    let Some(request) = parse_list(&query, public.project.settings.plus_one_enabled) else {
        return json_error(
            StatusCode::BAD_REQUEST,
            "invalid_field",
            "status must be open, in_progress, closed or fixed; kind bug or feature; sort \
             wanted, on open and in_progress where the project takes +1; cursor one \
             returned by this list.",
            None,
            None,
        );
    };
    match page_of(&app, public.project.id, &request).await {
        Ok((page, _)) => Json(serde_json::json!({
            "items": page.items.iter().map(|r| report_json(&app, &public, r)).collect::<Vec<_>>(),
            "next": page.next,
        }))
        .into_response(),
        Err(failure) => server_error(&failure),
    }
}

/// `GET /api/v1/reports/{n}`.
pub async fn report_json_route(
    State(app): State<AppState>,
    params: RawPathParams,
    host_project: Option<Extension<ProjectId>>,
    Path(path): Path<Vec<(String, String)>>,
) -> Response {
    let public = match project(&app, &params, host_project).await {
        Ok(Some(public)) => public,
        Ok(None) => return StatusCode::NOT_FOUND.into_response(),
        Err(failure) => return server_error(&failure),
    };
    let Some(number) = number_param(&path) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let detail = match detail_of(&app, public.project.id, number).await {
        Ok(Some((detail, _))) => detail,
        Ok(None) => return StatusCode::NOT_FOUND.into_response(),
        Err(failure) => return server_error(&failure),
    };
    let notes: Vec<String> = detail.notes.iter().map(|n| n.body.clone()).collect();
    let Some((body_html, notes_html)) = render_all(detail.body.clone(), notes).await else {
        tracing::error!("a stored report did not render");
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    let mut json = report_json(&app, &public, &detail.report);
    json["body"] = detail.body.into();
    json["body_html"] = body_html.to_string().into();
    json["screenshots"] = detail
        .screenshots
        .iter()
        .map(|shot| {
            let path = screenshot_path(detail.report.number, shot);
            match &public.project.settings.public_host {
                Some(host) => format!("{}{path}", Urls::project_origin(host)),
                None => app.urls.main(&format!("/p/{}{path}", public.project.slug)),
            }
            .into()
        })
        .collect::<Vec<serde_json::Value>>()
        .into();
    json["notes"] = detail
        .notes
        .iter()
        .zip(notes_html)
        .map(|(note, html)| {
            serde_json::json!({
                "body": note.body,
                "body_html": html.to_string(),
                "created_at": format_rfc3339(note.created_at),
            })
        })
        .collect();
    Json(json).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels_and_numbers() {
        assert_eq!(status_label("fixed", "feature"), "Implemented");
        assert_eq!(status_label("fixed", "bug"), "Fixed");
        assert_eq!(tab_label(Tab::Fixed, true), "Fixed / Implemented");
        assert_eq!(tab_label(Tab::Fixed, false), "Fixed");
        assert_eq!(parse_number("12"), Some(12));
        for bad in ["", "0", "-1", "+1", "1e3", "01x", "99999999999999999999"] {
            assert_eq!(parse_number(bad), None, "{bad}");
        }
    }
}
