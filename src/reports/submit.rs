//! The public submission routes, on the main host under `/p/{slug}` and at the root of
//! a project's custom domain (report-submission: Submission routes, Order of checks;
//! change report-submission D2, D6–D8).

use askama::Template;
use axum::body::{Body, Bytes};
use axum::extract::{FromRequest, Query, RawPathParams, Request, State};
use axum::http::{HeaderValue, StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};
use axum::{Extension, Form, Json};
use serde::Deserialize;

use super::pow::{Binding, PowError, PowPurpose};
use super::{Cap, InsertError, NewReport, Problem, parse_body, parse_kind, parse_title};
use crate::db::migrate::DbFailure;
use crate::http::ClientAddr;
use crate::http::errors::OwnBody;
use crate::keys::KEY_BYTES;
use crate::pages::{Chrome, html};
use crate::projects::{self, Project, Settings};
use crate::routing::AppState;
use crate::routing::hosts::ProjectId;

/// A project as a public route found it.
pub(crate) struct Public {
    pub(crate) project: Project,
    /// Path prefix of its pages: `/p/{slug}` on the main host, empty on its domain.
    pub(crate) base: String,
}

/// The project of a public request: from the path's slug on the main host, from the
/// host map's entry on a project host. `None` answers 404, like any unknown path.
pub(crate) async fn resolve(
    app: &AppState,
    params: &RawPathParams,
    host_project: Option<ProjectId>,
) -> Result<Option<Public>, DbFailure> {
    let slug = params
        .iter()
        .find(|(name, _)| *name == "slug")
        .map(|(_, value)| value.to_owned());
    match (slug, host_project) {
        (Some(slug), None) => {
            let Ok(slug) = projects::parse_slug(&slug) else {
                return Ok(None);
            };
            let found = app
                .db
                .read(move |conn| projects::find(conn, &slug).map_err(DbFailure::from))
                .await?;
            Ok(found.map(|project| Public {
                base: format!("/p/{}", project.slug),
                project,
            }))
        }
        (None, Some(ProjectId(id))) => {
            let found = app
                .db
                .read(move |conn| projects::get(conn, id).map_err(DbFailure::from))
                .await?;
            Ok(found.map(|project| Public {
                project,
                base: String::new(),
            }))
        }
        _ => Ok(None),
    }
}

pub(crate) fn server_error(failure: &DbFailure) -> Response {
    tracing::error!("submission failed: {failure}");
    StatusCode::INTERNAL_SERVER_ERROR.into_response()
}

fn binding(project: &Project) -> Binding {
    Binding {
        purpose: PowPurpose::Submit,
        project_id: project.id,
        report: 0,
    }
}

/// A fresh `submit` challenge for the project; `None` when the random source failed.
fn challenge(app: &AppState, project: &Project) -> Option<String> {
    challenge_for(app, project, PowPurpose::Submit)
}

/// A fresh challenge of `purpose` for the project.
pub(crate) fn challenge_for(
    app: &AppState,
    project: &Project,
    purpose: PowPurpose,
) -> Option<String> {
    let binding = Binding {
        purpose,
        project_id: project.id,
        report: 0,
    };
    match app.pow.challenge(binding, app.clock.unix()) {
        Ok(challenge) => Some(challenge),
        Err(error) => {
            tracing::error!("cannot issue a challenge: {error}");
            None
        }
    }
}

/// On the main host, a project with a custom domain has its pages there (projects:
/// Canonical redirect); `None` when this request is to be served here.
pub(crate) fn redirect(app: &AppState, public: &Public, uri: Uri) -> Option<Response> {
    if public.base.is_empty()
        || app
            .host_map
            .current()
            .domain(&public.project.slug)
            .is_none()
    {
        return None;
    }
    Some(crate::projects::redirect::canonical_to(app, uri))
}

#[derive(Template)]
#[template(path = "report_new.html")]
struct FormPage<'a> {
    chrome: Chrome,
    project: &'a Settings,
    base: &'a str,
    closed: bool,
    error: Option<&'static str>,
    challenge: String,
    difficulty: u8,
    submit_script: &'static str,
    worker_script: &'static str,
    title: &'a str,
    body: &'a str,
    kind: &'a str,
    /// On projects that require an address: the verified-email token and its address.
    email_token: Option<&'a str>,
    email: Option<&'a str>,
}

#[derive(Template)]
#[template(path = "report_received.html")]
struct ReceivedPage<'a> {
    chrome: Chrome,
    name: &'a str,
    base: &'a str,
}

/// What the form showed and how it is answered.
pub(crate) struct Shown<'a> {
    pub(crate) status: StatusCode,
    pub(crate) error: Option<&'static str>,
    pub(crate) closed: bool,
    pub(crate) title: &'a str,
    pub(crate) body: &'a str,
    pub(crate) kind: &'a str,
    pub(crate) email_token: Option<&'a str>,
}

impl Shown<'_> {
    pub(crate) fn empty() -> Shown<'static> {
        Shown {
            status: StatusCode::OK,
            error: None,
            closed: false,
            title: "",
            body: "",
            kind: "",
            email_token: None,
        }
    }
}

pub(crate) fn form_page(app: &AppState, public: &Public, shown: Shown<'_>) -> Response {
    let Some(challenge) = challenge(app, &public.project) else {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    // The address shown next to the form comes from the token alone.
    let verified = shown.email_token.and_then(|token| {
        crate::verify::read_token(&app.verify, token, public.project.id, app.clock.unix())
    });
    let mut response = html(&FormPage {
        chrome: Chrome::new(),
        project: &public.project.settings,
        base: &public.base,
        closed: shown.closed,
        error: shown.error,
        challenge,
        difficulty: PowPurpose::Submit.difficulty(),
        submit_script: crate::assets::path("submit.js"),
        worker_script: crate::assets::path("pow-worker.js"),
        title: shown.title,
        body: shown.body,
        kind: shown.kind,
        email_token: verified.as_ref().and(shown.email_token),
        email: verified.as_ref().map(|v| v.email.as_str()),
    });
    if response.status() == StatusCode::OK && shown.status != StatusCode::OK {
        *response.status_mut() = shown.status;
        response.extensions_mut().insert(OwnBody);
    }
    response
}

/// Whether the project's 500 pending reports close the form now.
pub(crate) async fn project_full(app: &AppState, project_id: i64) -> Result<bool, DbFailure> {
    app.db
        .read(move |conn| super::project_full(conn, project_id).map_err(DbFailure::from))
        .await
}

/// `GET /new`.
pub async fn form(
    State(app): State<AppState>,
    params: RawPathParams,
    host_project: Option<Extension<ProjectId>>,
    uri: Uri,
) -> Response {
    let public = match resolve(&app, &params, host_project.map(|e| e.0)).await {
        Ok(Some(public)) => public,
        Ok(None) => return StatusCode::NOT_FOUND.into_response(),
        Err(failure) => return server_error(&failure),
    };
    if let Some(response) = redirect(&app, &public, uri) {
        return response;
    }
    let full = project_full(&app, public.project.id).await;
    if public.project.settings.require_email && full == Ok(false) {
        return super::verification::email_step(&app, &public, None, StatusCode::OK);
    }
    match full {
        Ok(closed) => form_page(
            &app,
            &public,
            Shown {
                closed,
                ..Shown::empty()
            },
        ),
        Err(failure) => server_error(&failure),
    }
}

/// `GET /received`.
pub async fn received(
    State(app): State<AppState>,
    params: RawPathParams,
    host_project: Option<Extension<ProjectId>>,
    uri: Uri,
) -> Response {
    let public = match resolve(&app, &params, host_project.map(|e| e.0)).await {
        Ok(Some(public)) => public,
        Ok(None) => return StatusCode::NOT_FOUND.into_response(),
        Err(failure) => return server_error(&failure),
    };
    if let Some(response) = redirect(&app, &public, uri) {
        return response;
    }
    html(&ReceivedPage {
        chrome: Chrome::new(),
        name: &public.project.settings.name,
        base: &public.base,
    })
}

/// A submission's fields as sent, before validation.
struct Sent {
    title: String,
    body: String,
    kind: Option<String>,
    pow: String,
    email_token: Option<String>,
}

/// How a submission ended after the body was read.
enum Outcome {
    Created,
    PowInvalid,
    PowFull,
    Invalid(Problem),
    Capped(Cap),
    /// The project was deleted meanwhile: 404 like any unknown project.
    NoProject,
    Busy,
    Failed(DbFailure),
}

/// Steps 5 and 6 of the check order, after the honeypot: proof of work (consumed),
/// fields, Markdown, then the capped insert under a public-write permit.
async fn process(
    app: &AppState,
    project: &Project,
    source: [u8; KEY_BYTES],
    sent: &Sent,
    kind_required: bool,
) -> Outcome {
    match app
        .pow
        .verify(&sent.pow, binding(project), app.clock.unix())
    {
        Ok(()) => {}
        Err(PowError::Invalid) => return Outcome::PowInvalid,
        Err(PowError::Full) => return Outcome::PowFull,
    }
    // The address comes only from the token, which is used once.
    let verified = if project.settings.require_email {
        let now = app.clock.unix();
        let Some(verified) = sent
            .email_token
            .as_deref()
            .and_then(|token| crate::verify::read_token(&app.verify, token, project.id, now))
        else {
            return Outcome::Invalid(Problem {
                field: super::Field::EmailToken,
                message: "Verify your email address first; a verification lasts 30 minutes.",
            });
        };
        match app.pow.reserve(verified.id, verified.expires_at, now) {
            Ok(()) => Some(verified),
            Err(PowError::Full) => return Outcome::PowFull,
            Err(PowError::Invalid) => {
                return Outcome::Invalid(Problem {
                    field: super::Field::EmailToken,
                    message: "This verification was used already. Verify your address again.",
                });
            }
        }
    } else {
        None
    };
    let outcome =
        checked_insert(app, project, source, sent, kind_required, verified.as_ref()).await;
    // A failed insert gives the verification back for another try.
    if let Some(verified) = &verified
        && !matches!(outcome, Outcome::Created)
    {
        app.pow.release(verified.id);
    }
    outcome
}

/// Fields, Markdown, then the capped insert with the contact, under a public-write permit.
async fn checked_insert(
    app: &AppState,
    project: &Project,
    source: [u8; KEY_BYTES],
    sent: &Sent,
    kind_required: bool,
    verified: Option<&crate::verify::Verified>,
) -> Outcome {
    let fields = parse_title(&sent.title).and_then(|title| {
        let body = parse_body(&sent.body)?;
        let kind = parse_kind(
            sent.kind.as_deref(),
            project.settings.features_enabled,
            kind_required,
        )?;
        Ok(NewReport { kind, title, body })
    });
    let report = match fields {
        Ok(report) => report,
        Err(problem) => return Outcome::Invalid(problem),
    };
    let source_text = report.body.clone();
    match tokio::task::spawn_blocking(move || crate::markdown::check(&source_text)).await {
        Ok(Ok(())) => {}
        Ok(Err(refused)) => {
            return Outcome::Invalid(Problem {
                field: super::Field::Body,
                message: refused.message(),
            });
        }
        Err(_) => {
            tracing::error!("rendering a report body panicked");
            return Outcome::Failed(DbFailure(None));
        }
    }
    let Some(permit) = app.permits.try_public_write() else {
        return Outcome::Busy;
    };
    let (project_id, now) = (project.id, app.clock.unix());
    let (wakeup, urls) = (app.outbox.clone(), app.urls.clone());
    let email = verified.map(|v| v.email.clone());
    let inserted =
        app.db
            .write(move |tx| {
                let _permit = permit;
                let inserted = super::insert(tx, project_id, &source, &report, now)?;
                if let Some(email) = &email {
                    crate::verify::add_contact(tx, inserted.id, email)?;
                }
                crate::notifications::reports_waiting(tx, &wakeup, &urls, project_id, now)
                    .map_err(|error| match error {
                        crate::mail::outbox::EnqueueError::Database(error) => error.into(),
                        // Account recipients are never refused; roll back rather than lose it.
                        crate::mail::outbox::EnqueueError::InvalidRecipient => {
                            InsertError::Database(DbFailure(None))
                        }
                    })?;
                Ok(inserted)
            })
            .await;
    match inserted {
        Ok(_) => Outcome::Created,
        Err(InsertError::Capped(cap)) => Outcome::Capped(cap),
        Err(InsertError::NoProject) => Outcome::NoProject,
        Err(InsertError::Database(failure)) => Outcome::Failed(failure),
    }
}

/// Steps 3 of the check order for a resolved project: the source key and the pending
/// caps from a reader, before the body is read.
async fn early_cap(
    app: &AppState,
    project_id: i64,
    client: std::net::IpAddr,
) -> Result<([u8; KEY_BYTES], Option<Cap>), DbFailure> {
    let source = super::source_key(&app.secret, client);
    let cap = app
        .db
        .read(move |conn| super::cap_reached(conn, project_id, &source).map_err(DbFailure::from))
        .await?;
    Ok((source, cap))
}

/// The body under the route's cap; `None` when the body-limit layer ended it (413).
pub(crate) async fn read_body(body: Body) -> Option<Bytes> {
    axum::body::to_bytes(body, usize::MAX).await.ok()
}

const TOO_MANY_PENDING: &str =
    "Too many reports from your network are waiting for review. Try again later.";
const POW_INVALID: &str =
    "The form expired or was already sent. It has been prepared again: send it once more.";
const BUSY: &str = "The server is busy. Try again in a moment.";

#[derive(Deserialize)]
struct FormFields {
    #[serde(default)]
    title: String,
    #[serde(default)]
    body: String,
    kind: Option<String>,
    #[serde(default)]
    website: String,
    #[serde(default)]
    pow: String,
    email_token: Option<String>,
}

/// `POST /new` (form-urlencoded): `303` to `received`, or the form again with the
/// reason, a fresh challenge and the entered title and body.
pub async fn submit_form(
    State(app): State<AppState>,
    params: RawPathParams,
    host_project: Option<Extension<ProjectId>>,
    Extension(ClientAddr(client)): Extension<ClientAddr>,
    request: Request,
) -> Response {
    let public = match resolve(&app, &params, host_project.map(|e| e.0)).await {
        Ok(Some(public)) => public,
        Ok(None) => return StatusCode::NOT_FOUND.into_response(),
        Err(failure) => return server_error(&failure),
    };
    let (source, cap) = match early_cap(&app, public.project.id, client).await {
        Ok(checked) => checked,
        Err(failure) => return server_error(&failure),
    };
    match cap {
        Some(Cap::Source) => {
            let shown = Shown {
                status: StatusCode::TOO_MANY_REQUESTS,
                error: Some(TOO_MANY_PENDING),
                ..Shown::empty()
            };
            return form_page(&app, &public, shown);
        }
        Some(Cap::Project) => {
            let shown = Shown {
                status: StatusCode::SERVICE_UNAVAILABLE,
                closed: true,
                ..Shown::empty()
            };
            return form_page(&app, &public, shown);
        }
        None => {}
    }
    let (parts, body) = request.into_parts();
    let Some(bytes) = read_body(body).await else {
        return StatusCode::PAYLOAD_TOO_LARGE.into_response();
    };
    let request = Request::from_parts(parts, Body::from(bytes));
    let fields = match Form::<FormFields>::from_request(request, &()).await {
        Ok(Form(fields)) => fields,
        // The error layer writes the body: 415 for another content type, else 400.
        Err(axum::extract::rejection::FormRejection::InvalidFormContentType(_)) => {
            return StatusCode::UNSUPPORTED_MEDIA_TYPE.into_response();
        }
        Err(_) => return StatusCode::BAD_REQUEST.into_response(),
    };
    let received_path = format!("{}/received", public.base);
    if !fields.website.is_empty() {
        return see_other(&received_path);
    }
    let sent = Sent {
        title: fields.title,
        body: fields.body,
        kind: fields.kind,
        pow: fields.pow,
        email_token: fields.email_token,
    };
    let outcome = process(&app, &public.project, source, &sent, true).await;
    let again = |status: StatusCode, error: &'static str| {
        let shown = Shown {
            status,
            error: Some(error),
            closed: false,
            title: &sent.title,
            body: &sent.body,
            kind: sent.kind.as_deref().unwrap_or_default(),
            email_token: sent.email_token.as_deref(),
        };
        form_page(&app, &public, shown)
    };
    match outcome {
        Outcome::Created => see_other(&received_path),
        Outcome::PowInvalid => again(StatusCode::BAD_REQUEST, POW_INVALID),
        Outcome::PowFull | Outcome::Busy => again(StatusCode::SERVICE_UNAVAILABLE, BUSY),
        Outcome::Invalid(problem) => again(StatusCode::UNPROCESSABLE_ENTITY, problem.message),
        Outcome::Capped(Cap::Source) => again(StatusCode::TOO_MANY_REQUESTS, TOO_MANY_PENDING),
        Outcome::Capped(Cap::Project) => {
            let shown = Shown {
                status: StatusCode::SERVICE_UNAVAILABLE,
                closed: true,
                ..Shown::empty()
            };
            form_page(&app, &public, shown)
        }
        Outcome::NoProject => StatusCode::NOT_FOUND.into_response(),
        Outcome::Failed(failure) => server_error(&failure),
    }
}

/// `303 See Other` to a path built from a validated slug.
fn see_other(path: &str) -> Response {
    match HeaderValue::try_from(path) {
        Ok(location) => (StatusCode::SEE_OTHER, [(header::LOCATION, location)]).into_response(),
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

/// A JSON error: `{"error", "message"}`, plus the field or a fresh challenge.
pub(crate) fn json_error(
    status: StatusCode,
    code: &str,
    message: &str,
    field: Option<&str>,
    challenge: Option<String>,
) -> Response {
    let mut body = serde_json::json!({ "error": code, "message": message });
    if let Some(field) = field {
        body["field"] = field.into();
    }
    if let Some(challenge) = challenge {
        body["challenge"] = challenge.into();
    }
    let mut response = (status, Json(body)).into_response();
    response.extensions_mut().insert(OwnBody);
    response
}

#[derive(Deserialize)]
pub struct ChallengeQuery {
    purpose: Option<String>,
}

/// `GET /api/v1/challenge?purpose=submit`.
pub async fn challenge_json(
    State(app): State<AppState>,
    params: RawPathParams,
    host_project: Option<Extension<ProjectId>>,
    Query(query): Query<ChallengeQuery>,
) -> Response {
    let public = match resolve(&app, &params, host_project.map(|e| e.0)).await {
        Ok(Some(public)) => public,
        Ok(None) => return StatusCode::NOT_FOUND.into_response(),
        Err(failure) => return server_error(&failure),
    };
    let purpose = match query.purpose.as_deref().and_then(PowPurpose::parse) {
        Some(PowPurpose::Submit) => PowPurpose::Submit,
        Some(PowPurpose::EmailCode) if public.project.settings.require_email => {
            PowPurpose::EmailCode
        }
        _ => {
            return json_error(
                StatusCode::BAD_REQUEST,
                "invalid_field",
                "The purpose must be submit, or email_code where the project asks for an \
                 address.",
                Some("purpose"),
                None,
            );
        }
    };
    match challenge_for(&app, &public.project, purpose) {
        Some(challenge) => Json(serde_json::json!({ "challenge": challenge })).into_response(),
        None => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

#[derive(Deserialize)]
struct JsonFields {
    title: String,
    #[serde(default)]
    body: String,
    kind: Option<String>,
    pow: String,
    email_token: Option<String>,
}

/// `POST /api/v1/reports` (`application/json`): `202 {}`, or a JSON error.
pub async fn submit_json(
    State(app): State<AppState>,
    params: RawPathParams,
    host_project: Option<Extension<ProjectId>>,
    Extension(ClientAddr(client)): Extension<ClientAddr>,
    request: Request,
) -> Response {
    let public = match resolve(&app, &params, host_project.map(|e| e.0)).await {
        Ok(Some(public)) => public,
        Ok(None) => return StatusCode::NOT_FOUND.into_response(),
        Err(failure) => return server_error(&failure),
    };
    let fresh = || challenge(&app, &public.project);
    let (source, cap) = match early_cap(&app, public.project.id, client).await {
        Ok(checked) => checked,
        Err(failure) => return server_error(&failure),
    };
    match cap {
        Some(Cap::Source) => {
            return json_error(
                StatusCode::TOO_MANY_REQUESTS,
                "too_many_pending",
                TOO_MANY_PENDING,
                None,
                None,
            );
        }
        Some(Cap::Project) => {
            return json_error(
                StatusCode::SERVICE_UNAVAILABLE,
                "project_not_accepting",
                "This project is not accepting reports right now.",
                None,
                None,
            );
        }
        None => {}
    }
    let (parts, body) = request.into_parts();
    let Some(bytes) = read_body(body).await else {
        return StatusCode::PAYLOAD_TOO_LARGE.into_response();
    };
    let request = Request::from_parts(parts, Body::from(bytes));
    let fields = match Json::<JsonFields>::from_request(request, &()).await {
        Ok(Json(fields)) => fields,
        Err(axum::extract::rejection::JsonRejection::MissingJsonContentType(_)) => {
            return json_error(
                StatusCode::UNSUPPORTED_MEDIA_TYPE,
                "unsupported_media_type",
                "Send the report as application/json.",
                None,
                None,
            );
        }
        Err(_) => {
            return json_error(
                StatusCode::BAD_REQUEST,
                "invalid_json",
                "The body must be a JSON object with the string fields title and pow.",
                None,
                None,
            );
        }
    };
    let sent = Sent {
        title: fields.title,
        body: fields.body,
        kind: fields.kind,
        pow: fields.pow,
        email_token: fields.email_token,
    };
    match process(&app, &public.project, source, &sent, false).await {
        Outcome::Created => (StatusCode::ACCEPTED, Json(serde_json::json!({}))).into_response(),
        Outcome::PowInvalid => json_error(
            StatusCode::BAD_REQUEST,
            "pow_invalid",
            "The proof of work is invalid, expired or used; solve the new challenge.",
            None,
            fresh(),
        ),
        Outcome::PowFull | Outcome::Busy => {
            json_error(StatusCode::SERVICE_UNAVAILABLE, "busy", BUSY, None, fresh())
        }
        Outcome::Invalid(problem) => json_error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid_field",
            problem.message,
            Some(problem.field.name()),
            fresh(),
        ),
        Outcome::Capped(Cap::Source) => json_error(
            StatusCode::TOO_MANY_REQUESTS,
            "too_many_pending",
            TOO_MANY_PENDING,
            None,
            None,
        ),
        Outcome::Capped(Cap::Project) => json_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "project_not_accepting",
            "This project is not accepting reports right now.",
            None,
            None,
        ),
        Outcome::NoProject => StatusCode::NOT_FOUND.into_response(),
        Outcome::Failed(failure) => server_error(&failure),
    }
}
