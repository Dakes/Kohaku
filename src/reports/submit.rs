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
use crate::limits::permits::{Bound, busy};
use crate::pages::{Chrome, html};
use crate::projects::{self, Project, Settings};
use crate::routing::AppState;
use crate::routing::hosts::ProjectId;
use crate::routing::table::BodyClass;

/// A project as a public route found it.
pub(crate) struct Public {
    pub(crate) project: Project,
    /// Path prefix of its pages: `/p/{slug}` on the main host, empty on its domain.
    pub(crate) base: String,
}

/// The top bar of a project's public pages (web-ui: Page shell and navigation).
pub(crate) struct ProjectHeader {
    pub(crate) name: String,
    /// The project's home: its report list.
    pub(crate) home: String,
    /// The report form.
    pub(crate) new: String,
    pub(crate) features: bool,
    /// The matching admin page, only on the main host: from a custom domain the click is
    /// cross-site, so the `SameSite=Strict` session would not come along.
    pub(crate) manage: Option<String>,
}

impl Public {
    /// The header of a page about the whole project, or about report `number`.
    pub(crate) fn header(&self, number: Option<i64>) -> ProjectHeader {
        let slug = &self.project.slug;
        let on_main_host = !self.base.is_empty();
        ProjectHeader {
            name: self.project.settings.name.clone(),
            home: format!("{}/", self.base),
            new: format!("{}/new", self.base),
            features: self.project.settings.features_enabled,
            manage: on_main_host.then(|| match number {
                Some(number) => format!("/admin/p/{slug}/r/{number}"),
                None => format!("/admin/p/{slug}"),
            }),
        }
    }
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
    header: ProjectHeader,
    project: &'a Settings,
    base: &'a str,
    closed: bool,
    error: Option<&'static str>,
    error_field: Option<&'static str>,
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
    /// Screenshot inputs shown; `false` with `uploads_full` for a full quota.
    uploads_open: bool,
    uploads_full: bool,
}

#[derive(Template)]
#[template(path = "report_received.html")]
struct ReceivedPage<'a> {
    chrome: Chrome,
    header: ProjectHeader,
    name: &'a str,
    base: &'a str,
}

/// Whether the form takes screenshots now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Uploads {
    /// The project takes none.
    Off,
    Open,
    /// A quota is full: text only for now.
    Full,
}

/// The project's screenshot state: its switch, then both quotas.
pub(crate) async fn uploads(app: &AppState, project: &Project) -> Result<Uploads, DbFailure> {
    if !project.settings.screenshots_enabled {
        return Ok(Uploads::Off);
    }
    let (id, quotas) = (project.id, app.screenshot_quota_mib);
    let full = app
        .db
        .read(move |conn| {
            crate::screenshots::store::quota_full(conn, id, quotas).map_err(DbFailure::from)
        })
        .await?;
    Ok(if full.is_some() {
        Uploads::Full
    } else {
        Uploads::Open
    })
}

/// What the form showed and how it is answered.
pub(crate) struct Shown<'a> {
    pub(crate) status: StatusCode,
    pub(crate) error: Option<&'static str>,
    /// The form field the error is about, marked for assistive technology.
    pub(crate) error_field: Option<&'static str>,
    pub(crate) closed: bool,
    pub(crate) title: &'a str,
    pub(crate) body: &'a str,
    pub(crate) kind: &'a str,
    pub(crate) email_token: Option<&'a str>,
    pub(crate) uploads: Uploads,
}

impl Shown<'_> {
    /// A form without text or message; `uploads` as the project's settings and quotas say.
    pub(crate) fn empty(uploads: Uploads) -> Shown<'static> {
        Shown {
            status: StatusCode::OK,
            error: None,
            error_field: None,
            closed: false,
            title: "",
            body: "",
            kind: "",
            email_token: None,
            uploads,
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
        chrome: Chrome::themed(public.project.settings.theme.as_str()),
        header: public.header(None),
        project: &public.project.settings,
        base: &public.base,
        closed: shown.closed,
        error: shown.error,
        error_field: shown.error_field,
        challenge,
        difficulty: PowPurpose::Submit.difficulty(),
        submit_script: crate::assets::path("submit.js"),
        worker_script: crate::assets::path("pow-worker.js"),
        title: shown.title,
        body: shown.body,
        kind: shown.kind,
        email_token: verified.as_ref().and(shown.email_token),
        email: verified.as_ref().map(|v| v.email.as_str()),
        uploads_open: shown.uploads == Uploads::Open,
        uploads_full: shown.uploads == Uploads::Full,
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
    let state = uploads(&app, &public.project).await;
    match (full, state) {
        (Ok(closed), Ok(uploads)) => form_page(
            &app,
            &public,
            Shown {
                closed,
                ..Shown::empty(uploads)
            },
        ),
        (Err(failure), _) | (_, Err(failure)) => server_error(&failure),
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
        chrome: Chrome::themed(public.project.settings.theme.as_str()),
        header: public.header(None),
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

/// A submission whose text passed every check: proof of work consumed, token reserved.
pub(crate) struct Ready {
    report: NewReport,
    verified: Option<Reservation>,
}

/// A verified address reserved for one submission. Dropped before [`Reservation::disarm`]
/// (a refusal, a timed-out or abandoned request), it is given back so the reporter can
/// submit again with the same verification.
struct Reservation {
    app: AppState,
    verified: crate::verify::Verified,
    kept: bool,
}

impl Reservation {
    /// Hands the verification over to a write that may commit even if this request is
    /// dropped meanwhile: from now on only an explicit release gives it back.
    fn disarm(mut self) -> crate::verify::Verified {
        self.kept = true;
        self.verified.clone()
    }
}

impl Drop for Reservation {
    fn drop(&mut self) {
        if !self.kept {
            self.app.pow.release(self.verified.id);
        }
    }
}

/// Steps 5 of the check order for the text: proof of work (consumed), the verified-email
/// token (reserved), fields, Markdown. Nothing is stored.
async fn precheck(
    app: &AppState,
    project: &Project,
    sent: &Sent,
    kind_required: bool,
) -> Result<Ready, Outcome> {
    match app
        .pow
        .verify(&sent.pow, binding(project), app.clock.unix())
    {
        Ok(()) => {}
        Err(PowError::Invalid) => return Err(Outcome::PowInvalid),
        Err(PowError::Full) => return Err(Outcome::PowFull),
    }
    // The address comes only from the token, which is used once.
    let verified = if project.settings.require_email {
        let now = app.clock.unix();
        let Some(verified) = sent
            .email_token
            .as_deref()
            .and_then(|token| crate::verify::read_token(&app.verify, token, project.id, now))
        else {
            return Err(Outcome::Invalid(Problem {
                field: super::Field::EmailToken,
                message: "Verify your email address first; a verification lasts 30 minutes.",
            }));
        };
        match app.pow.reserve(verified.id, verified.expires_at, now) {
            Ok(()) => Some(Reservation {
                app: app.clone(),
                verified,
                kept: false,
            }),
            Err(PowError::Full) => return Err(Outcome::PowFull),
            Err(PowError::Invalid) => {
                return Err(Outcome::Invalid(Problem {
                    field: super::Field::EmailToken,
                    message: "This verification was used already. Verify your address again.",
                }));
            }
        }
    } else {
        None
    };
    let ready = Ready {
        report: NewReport {
            kind: super::Kind::Bug,
            title: String::new(),
            body: String::new(),
        },
        verified,
    };
    let report = checked_fields(project, sent, kind_required).await?;
    Ok(Ready { report, ..ready })
}

/// Fields, then Markdown.
async fn checked_fields(
    project: &Project,
    sent: &Sent,
    kind_required: bool,
) -> Result<NewReport, Outcome> {
    let report = parse_title(&sent.title)
        .and_then(|title| {
            let body = parse_body(&sent.body)?;
            let kind = parse_kind(
                sent.kind.as_deref(),
                project.settings.features_enabled,
                kind_required,
            )?;
            Ok(NewReport { kind, title, body })
        })
        .map_err(Outcome::Invalid)?;
    let source_text = report.body.clone();
    match tokio::task::spawn_blocking(move || crate::markdown::check(&source_text)).await {
        Ok(Ok(())) => Ok(report),
        Ok(Err(refused)) => Err(Outcome::Invalid(Problem {
            field: super::Field::Body,
            message: refused.message(),
        })),
        Err(_) => {
            tracing::error!("rendering a report body panicked");
            Err(Outcome::Failed(DbFailure(None)))
        }
    }
}

/// Step 6: the capped insert with the contact and the screenshots, under a public-write
/// permit; only a stored report keeps the verification.
async fn store(
    app: &AppState,
    project: &Project,
    source: [u8; KEY_BYTES],
    ready: Ready,
    images: Vec<crate::screenshots::Encoded>,
) -> Outcome {
    let Some(permit) = app.permits.try_public_write() else {
        return Outcome::Busy;
    };
    let (project_id, now) = (project.id, app.clock.unix());
    let (wakeup, urls) = (app.outbox.clone(), app.urls.clone());
    // A cancelled request cannot stop the write, so a dropped handler keeps it used.
    let verified = ready.verified.map(Reservation::disarm);
    let email = verified.as_ref().map(|v| v.email.clone());
    let report = ready.report.clone();
    let inserted =
        app.db
            .write(move |tx| {
                let _permit = permit;
                let inserted = super::insert(tx, project_id, &source, &report, now)?;
                if let Some(email) = &email {
                    crate::verify::add_contact(tx, inserted.id, email)?;
                }
                crate::screenshots::store::insert(tx, inserted.id, &images).map_err(|error| {
                    match error {
                        crate::screenshots::store::StoreError::Database(error) => error.into(),
                        crate::screenshots::store::StoreError::Random(_) => {
                            InsertError::Database(DbFailure(None))
                        }
                    }
                })?;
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
    let outcome = match inserted {
        Ok(_) => return Outcome::Created,
        Err(InsertError::Capped(cap)) => Outcome::Capped(cap),
        Err(InsertError::NoProject) => Outcome::NoProject,
        Err(InsertError::Database(failure)) => Outcome::Failed(failure),
    };
    if let Some(verified) = verified {
        app.pow.release(verified.id);
    }
    outcome
}

/// Steps 5 and 6 for a submission without screenshots.
async fn process(
    app: &AppState,
    project: &Project,
    source: [u8; KEY_BYTES],
    sent: &Sent,
    kind_required: bool,
) -> Outcome {
    match precheck(app, project, sent, kind_required).await {
        Ok(ready) => store(app, project, source, ready, Vec::new()).await,
        Err(outcome) => outcome,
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
pub(crate) const BUSY: &str = "The server is busy. Try again in a moment.";

#[derive(Deserialize, Default, Clone)]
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

impl FormFields {
    /// One multipart text field; unknown names are ignored, as in the urlencoded form.
    fn set(&mut self, name: &str, value: String) {
        match name {
            "title" => self.title = value,
            "body" => self.body = value,
            "kind" => self.kind = Some(value),
            "website" => self.website = value,
            "pow" => self.pow = value,
            "email_token" => self.email_token = Some(value),
            _ => {}
        }
    }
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
    let uploads = match uploads(&app, &public.project).await {
        Ok(uploads) => uploads,
        Err(failure) => return server_error(&failure),
    };
    match cap {
        Some(Cap::Source) => {
            let shown = Shown {
                status: StatusCode::TOO_MANY_REQUESTS,
                error: Some(TOO_MANY_PENDING),
                ..Shown::empty(uploads)
            };
            return form_page(&app, &public, shown);
        }
        Some(Cap::Project) => {
            let shown = Shown {
                status: StatusCode::SERVICE_UNAVAILABLE,
                closed: true,
                ..Shown::empty(Uploads::Off)
            };
            return form_page(&app, &public, shown);
        }
        None => {}
    }
    let received_path = format!("{}/received", public.base);
    // Held while a multipart body is read and its images processed.
    let mut _upload_permit = None;
    let parsed = if crate::http::body::is_multipart(request.headers()) {
        if uploads == Uploads::Off {
            return StatusCode::UNSUPPORTED_MEDIA_TYPE.into_response();
        }
        let Some(permit) = app.permits.try_upload() else {
            return busy(Bound::Uploads);
        };
        _upload_permit = Some(permit);
        read_upload(&app, &public.project, request, uploads).await
    } else {
        read_form(request).await
    };
    let Received {
        sent,
        checked,
        files,
        refusal,
    } = match parsed {
        Parsed::Honeypot => return see_other(&received_path),
        Parsed::Refused(response) => return response,
        Parsed::Form(received) => *received,
    };
    let again = |status: StatusCode, error: &'static str, field: Option<&'static str>| {
        let shown = Shown {
            status,
            error: Some(error),
            error_field: field,
            closed: false,
            title: &sent.title,
            body: &sent.body,
            kind: sent.kind.as_deref().unwrap_or_default(),
            email_token: sent.email_token.as_deref(),
            uploads,
        };
        form_page(&app, &public, shown)
    };
    if let Some(message) = refusal {
        return again(
            StatusCode::UNPROCESSABLE_ENTITY,
            message,
            Some("screenshot"),
        );
    }
    let checked = match checked {
        Some(checked) => checked,
        None => precheck(&app, &public.project, &sent, true).await,
    };
    let outcome = match checked {
        Err(outcome) => outcome,
        Ok(ready) => {
            let mut images = Vec::with_capacity(files.len());
            for file in files {
                let Some(permit) = app.image_jobs.try_take() else {
                    let mut response = busy(Bound::Images);
                    response
                        .headers_mut()
                        .insert(header::RETRY_AFTER, HeaderValue::from_static("5"));
                    return response;
                };
                match crate::screenshots::process(permit, file).await {
                    Ok(image) => images.push(image),
                    Err(refused) => {
                        let field = Some("screenshot");
                        return again(StatusCode::UNPROCESSABLE_ENTITY, refused.message(), field);
                    }
                }
            }
            store(&app, &public.project, source, ready, images).await
        }
    };
    match outcome {
        Outcome::Created => see_other(&received_path),
        Outcome::PowInvalid => again(StatusCode::BAD_REQUEST, POW_INVALID, None),
        Outcome::PowFull | Outcome::Busy => again(StatusCode::SERVICE_UNAVAILABLE, BUSY, None),
        Outcome::Invalid(problem) => again(
            StatusCode::UNPROCESSABLE_ENTITY,
            problem.message,
            Some(problem.field.name()),
        ),
        Outcome::Capped(Cap::Source) => {
            again(StatusCode::TOO_MANY_REQUESTS, TOO_MANY_PENDING, None)
        }
        Outcome::Capped(Cap::Project) => {
            let shown = Shown {
                status: StatusCode::SERVICE_UNAVAILABLE,
                closed: true,
                ..Shown::empty(Uploads::Off)
            };
            form_page(&app, &public, shown)
        }
        Outcome::NoProject => StatusCode::NOT_FOUND.into_response(),
        Outcome::Failed(failure) => server_error(&failure),
    }
}

/// Text fields of a form body, at most this many bytes together.
const TEXT_MAX: usize = 64 * 1024;

/// Parts of a multipart body at most.
const PARTS_MAX: usize = 12;

/// A form body as read.
enum Parsed {
    /// The honeypot was filled: answered as a success, nothing more read.
    Honeypot,
    /// The answer already (413, 400, 422 for files).
    Refused(Response),
    Form(Box<Received>),
}

/// A form body as read, with what the upload path already checked.
struct Received {
    sent: Sent,
    /// The text checks, when an upload ran them before its first file.
    checked: Option<Result<Ready, Outcome>>,
    files: Vec<Vec<u8>>,
    /// Why the upload's files were refused (422, the form shown again).
    refusal: Option<&'static str>,
}

const TOO_MANY_FILES: &str = "At most 3 screenshots per report.";
const FILE_TOO_LARGE: &str = "A screenshot is larger than 8 MB.";
const UPLOADS_FULL: &str = "Screenshots cannot be added right now: the storage for them is full.";

fn sent_of(fields: FormFields) -> Sent {
    Sent {
        title: fields.title,
        body: fields.body,
        kind: fields.kind,
        pow: fields.pow,
        email_token: fields.email_token,
    }
}

/// A form-urlencoded body of at most 64 KiB.
async fn read_form(request: Request) -> Parsed {
    let refused = |status: StatusCode| Parsed::Refused(status.into_response());
    let (parts, body) = request.into_parts();
    // The route's 120 s deadline is for uploads; a plain form keeps the default one.
    let read = tokio::time::timeout(
        BodyClass::Default.deadline(),
        axum::body::to_bytes(body, TEXT_MAX),
    );
    let bytes = match read.await {
        Ok(Ok(bytes)) => bytes,
        Ok(Err(_)) => return refused(StatusCode::PAYLOAD_TOO_LARGE),
        Err(_) => return refused(StatusCode::REQUEST_TIMEOUT),
    };
    let request = Request::from_parts(parts, Body::from(bytes));
    let fields = match Form::<FormFields>::from_request(request, &()).await {
        Ok(Form(fields)) => fields,
        // The error layer writes the body: 415 for another content type, else 400.
        Err(axum::extract::rejection::FormRejection::InvalidFormContentType(_)) => {
            return refused(StatusCode::UNSUPPORTED_MEDIA_TYPE);
        }
        Err(_) => return refused(StatusCode::BAD_REQUEST),
    };
    if !fields.website.is_empty() {
        return Parsed::Honeypot;
    }
    Parsed::Form(Box::new(Received {
        sent: sent_of(fields),
        checked: None,
        files: Vec::new(),
        refusal: None,
    }))
}

/// A multipart body: text fields first (64 KiB together), then up to 3 files of 8 MiB,
/// at most 12 parts. The text is checked before the first file byte is read.
async fn read_upload(
    app: &AppState,
    project: &Project,
    request: Request,
    uploads: Uploads,
) -> Parsed {
    let refused = |status: StatusCode| Parsed::Refused(status.into_response());
    let Ok(mut multipart) = axum::extract::Multipart::from_request(request, &()).await else {
        return refused(StatusCode::BAD_REQUEST);
    };
    let mut fields = FormFields::default();
    let (mut pow_seen, mut title_seen) = (false, false);
    let (mut text_bytes, mut parts) = (0usize, 0usize);
    let mut checked: Option<Result<Ready, Outcome>> = None;
    let mut files = Vec::new();
    // After the text checks, a refused file shows the form again with the text.
    let with_form = |fields: &FormFields, message: &'static str| {
        Parsed::Form(Box::new(Received {
            sent: sent_of(fields.clone()),
            checked: None,
            files: Vec::new(),
            refusal: Some(message),
        }))
    };
    loop {
        let mut field = match multipart.next_field().await {
            Ok(Some(field)) => field,
            Ok(None) => break,
            Err(_) => return refused(StatusCode::BAD_REQUEST),
        };
        parts += 1;
        if parts > PARTS_MAX {
            return refused(StatusCode::UNPROCESSABLE_ENTITY);
        }
        let name = field.name().unwrap_or_default().to_owned();
        if name != "screenshot" {
            if checked.is_some() {
                // Text after a file: the order the form guarantees is broken.
                return refused(StatusCode::BAD_REQUEST);
            }
            let mut value = Vec::new();
            loop {
                match field.chunk().await {
                    Ok(Some(chunk)) => {
                        text_bytes += chunk.len();
                        if text_bytes > TEXT_MAX {
                            return refused(StatusCode::PAYLOAD_TOO_LARGE);
                        }
                        value.extend_from_slice(&chunk);
                    }
                    Ok(None) => break,
                    Err(_) => return refused(StatusCode::BAD_REQUEST),
                }
            }
            let Ok(value) = String::from_utf8(value) else {
                return refused(StatusCode::BAD_REQUEST);
            };
            pow_seen |= name == "pow";
            title_seen |= name == "title";
            fields.set(&name, value);
            continue;
        }
        if checked.is_none() {
            // The first file: every text check runs now, before its first byte.
            if !(pow_seen && title_seen) {
                return refused(StatusCode::BAD_REQUEST);
            }
            if !fields.website.is_empty() {
                return Parsed::Honeypot;
            }
            let sent = sent_of(fields.clone());
            let result = precheck(app, project, &sent, true).await;
            if result.is_err() {
                return Parsed::Form(Box::new(Received {
                    sent,
                    checked: Some(result),
                    files,
                    refusal: None,
                }));
            }
            checked = Some(result);
        }
        let mut file = Vec::new();
        loop {
            let chunk = match field.chunk().await {
                Ok(Some(chunk)) => chunk,
                Ok(None) => break,
                Err(_) => return refused(StatusCode::BAD_REQUEST),
            };
            // Checked at the first byte: a file input left empty sends an empty part.
            if file.is_empty() && !chunk.is_empty() {
                if uploads == Uploads::Full {
                    return with_form(&fields, UPLOADS_FULL);
                }
                if files.len() == crate::screenshots::MAX_FILES {
                    return with_form(&fields, TOO_MANY_FILES);
                }
            }
            if file.len() + chunk.len() > crate::screenshots::MAX_FILE_BYTES {
                return with_form(&fields, FILE_TOO_LARGE);
            }
            file.extend_from_slice(&chunk);
        }
        if !file.is_empty() {
            files.push(file);
        }
    }
    if checked.is_none() && !fields.website.is_empty() {
        return Parsed::Honeypot;
    }
    Parsed::Form(Box::new(Received {
        sent: sent_of(fields),
        checked,
        files,
        refusal: None,
    }))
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
    /// The report number of a `plus_one` challenge.
    report: Option<String>,
}

/// `GET /api/v1/challenge?purpose=submit|email_code|plus_one[&report=n]`.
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
    let report = query.report.as_deref().and_then(super::pages::parse_number);
    let challenge = match query.purpose.as_deref().and_then(PowPurpose::parse) {
        Some(PowPurpose::Submit) if query.report.is_none() => {
            challenge_for(&app, &public.project, PowPurpose::Submit)
        }
        Some(PowPurpose::EmailCode)
            if public.project.settings.require_email && query.report.is_none() =>
        {
            challenge_for(&app, &public.project, PowPurpose::EmailCode)
        }
        Some(PowPurpose::PlusOne) if public.project.settings.plus_one_enabled => {
            let Some(number) = report else {
                return json_error(
                    StatusCode::BAD_REQUEST,
                    "invalid_field",
                    "A plus_one challenge needs the report number: report=n.",
                    Some("report"),
                    None,
                );
            };
            super::plus_one::challenge(&app, public.project.id, number)
        }
        _ => {
            return json_error(
                StatusCode::BAD_REQUEST,
                "invalid_field",
                "The purpose must be submit, email_code where the project asks for an \
                 address, or plus_one with report=n where it takes +1.",
                Some("purpose"),
                None,
            );
        }
    };
    match challenge {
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
