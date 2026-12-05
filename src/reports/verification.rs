//! Reporter verification pages and API: the address step, the code step, and one-click
//! unsubscribe (reporter-verification: Verifying an address, Unsubscribe; change
//! reporter-verification D3, D5).

use askama::Template;
use axum::body::Body;
use axum::extract::{FromRequest, Path, RawPathParams, Request, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::{Extension, Form, Json};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde::Deserialize;

use super::pow::{Binding, PowError, PowPurpose};
use super::submit::{
    ProjectHeader, Public, Shown, Uploads, challenge_for, form_page, json_error, project_full,
    read_body, resolve, server_error, uploads,
};
use crate::auth::password::{normalize_email, valid_email};
use crate::db::migrate::DbFailure;
use crate::http::ClientAddr;
use crate::http::errors::OwnBody;
use crate::keys::is_token_text;
use crate::limits::permits::{Bound, busy};
use crate::pages::{Chrome, html};
use crate::routing::AppState;
use crate::routing::hosts::ProjectId;
use crate::verify::{self, Checked, ID_BYTES, SendError, Verified};

#[derive(Template)]
#[template(path = "verify_email.html")]
struct EmailPage<'a> {
    chrome: Chrome,
    header: ProjectHeader,
    name: &'a str,
    base: &'a str,
    error: Option<&'static str>,
    email: &'a str,
    challenge: String,
    difficulty: u8,
    submit_script: &'static str,
    worker_script: &'static str,
    privacy_notice: Option<&'a str>,
    security_contact: Option<&'a str>,
}

#[derive(Template)]
#[template(path = "verify_code.html")]
struct CodePage<'a> {
    chrome: Chrome,
    header: ProjectHeader,
    base: &'a str,
    email: &'a str,
    verification_id: &'a str,
    error: Option<&'static str>,
}

/// An error page shown with its status, the handler's own body.
fn with_status(mut response: Response, status: StatusCode) -> Response {
    if response.status() == StatusCode::OK && status != StatusCode::OK {
        *response.status_mut() = status;
        response.extensions_mut().insert(OwnBody);
    }
    response
}

/// The address step of a project that requires an address.
pub(crate) fn email_step(
    app: &AppState,
    public: &Public,
    error: Option<(&'static str, &str)>,
    status: StatusCode,
) -> Response {
    let Some(challenge) = challenge_for(app, &public.project, PowPurpose::EmailCode) else {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    let settings = &public.project.settings;
    let page = html(&EmailPage {
        chrome: Chrome::themed(public.project.settings.theme.as_str()),
        header: public.header(None),
        name: &settings.name,
        base: &public.base,
        error: error.map(|(message, _)| message),
        email: error.map_or("", |(_, email)| email),
        challenge,
        difficulty: PowPurpose::EmailCode.difficulty(),
        submit_script: crate::assets::path("submit.js"),
        worker_script: crate::assets::path("pow-worker.js"),
        privacy_notice: settings.privacy_notice.as_deref(),
        security_contact: settings.security_contact.as_deref(),
    });
    with_status(page, status)
}

fn code_page(
    public: &Public,
    email: &str,
    id: &str,
    error: Option<&'static str>,
    status: StatusCode,
) -> Response {
    with_status(
        html(&CodePage {
            chrome: Chrome::themed(public.project.settings.theme.as_str()),
            header: public.header(None),
            base: &public.base,
            email,
            verification_id: id,
            error,
        }),
        status,
    )
}

/// The project of a verification request: only one that requires an address.
async fn project(
    app: &AppState,
    params: &RawPathParams,
    host_project: Option<Extension<ProjectId>>,
) -> Result<Public, Box<Response>> {
    match resolve(app, params, host_project.map(|e| e.0)).await {
        Ok(Some(public)) if public.project.settings.require_email => Ok(public),
        Ok(_) => Err(Box::new(StatusCode::NOT_FOUND.into_response())),
        Err(failure) => Err(Box::new(server_error(&failure))),
    }
}

/// Why sending a code did not happen.
enum Refusal {
    PowInvalid,
    InvalidAddress,
    /// Per-address limit or the public mail budget: 429.
    TooMany,
    Busy,
    /// The project has its 500 pending reports: no code for a report it would refuse.
    Full,
    Failed,
}

/// Proof of work, address, limits and the code, in that order; the verification id.
async fn send(
    app: &AppState,
    project_id: i64,
    client: std::net::IpAddr,
    email: &str,
    pow: &str,
) -> Result<[u8; ID_BYTES], Refusal> {
    match project_full(app, project_id).await {
        Ok(false) => {}
        Ok(true) => return Err(Refusal::Full),
        Err(_) => return Err(Refusal::Failed),
    }
    let binding = Binding {
        purpose: PowPurpose::EmailCode,
        project_id,
        report: 0,
    };
    match app.pow.verify(pow, binding, app.clock.unix()) {
        Ok(()) => {}
        Err(PowError::Invalid) => return Err(Refusal::PowInvalid),
        Err(PowError::Full) => return Err(Refusal::Busy),
    }
    let email = normalize_email(email);
    if !valid_email(&email) {
        return Err(Refusal::InvalidAddress);
    }
    let now = app.clock.now();
    if !app.mail_address.take(&app.limiter, &email, now)
        || !app.mail_budget.take(&app.limiter, client, now)
    {
        return Err(Refusal::TooMany);
    }
    let Some(permit) = app.permits.try_public_write() else {
        return Err(Refusal::Busy);
    };
    let (wakeup, now) = (app.outbox.clone(), app.clock.unix());
    let app_state = std::sync::Arc::clone(app);
    let sent = app
        .db
        .write(move |tx| {
            let _permit = permit;
            verify::send_code(tx, &app_state.verify, &wakeup, project_id, &email, now)
        })
        .await;
    match sent {
        Ok(id) => Ok(id),
        Err(SendError::InvalidAddress) => Err(Refusal::InvalidAddress),
        Err(SendError::Random(_) | SendError::Database(_)) => {
            tracing::error!("cannot send an email code");
            Err(Refusal::Failed)
        }
    }
}

#[derive(Deserialize)]
struct SendForm {
    #[serde(default)]
    email: String,
    #[serde(default)]
    pow: String,
}

/// Reads a form body after the cheap checks; `Err` is the answer.
pub(crate) async fn form_body<T: serde::de::DeserializeOwned>(
    request: Request,
) -> Result<T, Box<Response>> {
    let (parts, body) = request.into_parts();
    let Some(bytes) = read_body(body).await else {
        return Err(Box::new(StatusCode::PAYLOAD_TOO_LARGE.into_response()));
    };
    match Form::<T>::from_request(Request::from_parts(parts, Body::from(bytes)), &()).await {
        Ok(Form(fields)) => Ok(fields),
        Err(axum::extract::rejection::FormRejection::InvalidFormContentType(_)) => {
            Err(Box::new(StatusCode::UNSUPPORTED_MEDIA_TYPE.into_response()))
        }
        Err(_) => Err(Box::new(StatusCode::BAD_REQUEST.into_response())),
    }
}

/// `POST /verify/send`: the code page, whatever the address.
pub async fn send_form(
    State(app): State<AppState>,
    params: RawPathParams,
    host_project: Option<Extension<ProjectId>>,
    Extension(ClientAddr(client)): Extension<ClientAddr>,
    request: Request,
) -> Response {
    let public = match project(&app, &params, host_project).await {
        Ok(public) => public,
        Err(response) => return *response,
    };
    let fields: SendForm = match form_body(request).await {
        Ok(fields) => fields,
        Err(response) => return *response,
    };
    match send(&app, public.project.id, client, &fields.email, &fields.pow).await {
        Ok(id) => code_page(
            &public,
            &normalize_email(&fields.email),
            &URL_SAFE_NO_PAD.encode(id),
            None,
            StatusCode::OK,
        ),
        Err(Refusal::PowInvalid) => email_step(
            &app,
            &public,
            Some((
                "The form expired. It has been prepared again: send it once more.",
                &fields.email,
            )),
            StatusCode::BAD_REQUEST,
        ),
        Err(Refusal::InvalidAddress) => email_step(
            &app,
            &public,
            Some((
                "That is not an email address Kohaku can send to.",
                &fields.email,
            )),
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
        Err(Refusal::TooMany) => email_step(
            &app,
            &public,
            Some((
                "Too many codes were sent recently. Try again later.",
                &fields.email,
            )),
            StatusCode::TOO_MANY_REQUESTS,
        ),
        Err(Refusal::Busy) => busy(Bound::PublicWrites),
        Err(Refusal::Full) => form_page(
            &app,
            &public,
            Shown {
                status: StatusCode::SERVICE_UNAVAILABLE,
                closed: true,
                ..Shown::empty(Uploads::Off)
            },
        ),
        Err(Refusal::Failed) => server_error(&DbFailure(None)),
    }
}

#[derive(Deserialize)]
struct CheckForm {
    #[serde(default)]
    verification_id: String,
    #[serde(default)]
    email: String,
    #[serde(default)]
    code: String,
}

/// A verification id from a field; `None` for anything but 16 bytes of base64url.
fn parse_id(text: &str) -> Option<[u8; ID_BYTES]> {
    if text.len() != 22 {
        return None;
    }
    URL_SAFE_NO_PAD.decode(text).ok()?.try_into().ok()
}

/// Consumes an attempt and, on a match, a token for the project.
async fn check(
    app: &AppState,
    project_id: i64,
    id: [u8; ID_BYTES],
    email: String,
    code: String,
) -> Result<(Checked, Option<String>), DbFailure> {
    let now = app.clock.unix();
    let app_state = std::sync::Arc::clone(app);
    let checked_email = email.clone();
    let checked = app
        .db
        .write(move |tx| {
            verify::check_code(
                tx,
                &app_state.verify,
                project_id,
                &id,
                &checked_email,
                code.trim(),
                now,
            )
            .map_err(DbFailure::from)
        })
        .await?;
    let token = (checked == Checked::Verified).then(|| {
        verify::token(
            &app.verify,
            &Verified {
                project_id,
                id,
                expires_at: now + verify::TOKEN_LIFETIME,
                email,
            },
        )
    });
    Ok((checked, token))
}

/// `POST /verify/check`: the report form with the token, or the code page again.
pub async fn check_form(
    State(app): State<AppState>,
    params: RawPathParams,
    host_project: Option<Extension<ProjectId>>,
    request: Request,
) -> Response {
    let public = match project(&app, &params, host_project).await {
        Ok(public) => public,
        Err(response) => return *response,
    };
    let fields: CheckForm = match form_body(request).await {
        Ok(fields) => fields,
        Err(response) => return *response,
    };
    let email = normalize_email(&fields.email);
    let Some(id) = parse_id(&fields.verification_id) else {
        return email_step(&app, &public, Some((DEAD, &email)), StatusCode::BAD_REQUEST);
    };
    match check(&app, public.project.id, id, email.clone(), fields.code).await {
        Ok((Checked::Verified, Some(token))) => {
            let (full, uploads) = (
                project_full(&app, public.project.id).await,
                uploads(&app, &public.project).await,
            );
            match (full, uploads) {
                (Ok(closed), Ok(uploads)) => form_page(
                    &app,
                    &public,
                    Shown {
                        email_token: Some(&token),
                        closed,
                        ..Shown::empty(uploads)
                    },
                ),
                (Err(failure), _) | (_, Err(failure)) => server_error(&failure),
            }
        }
        Ok((Checked::Wrong, _)) => code_page(
            &public,
            &email,
            &fields.verification_id,
            Some("That code is not right. Check the mail and try again."),
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
        Ok(_) => email_step(&app, &public, Some((DEAD, &email)), StatusCode::BAD_REQUEST),
        Err(failure) => server_error(&failure),
    }
}

const DEAD: &str = "That code expired or was tried too often. Ask for a new one.";

#[derive(Deserialize)]
pub struct SendJson {
    email: String,
    pow: String,
}

/// `POST /api/v1/otp/send`: `{"verification_id"}`.
pub async fn send_json(
    State(app): State<AppState>,
    params: RawPathParams,
    host_project: Option<Extension<ProjectId>>,
    Extension(ClientAddr(client)): Extension<ClientAddr>,
    request: Request,
) -> Response {
    let public = match project(&app, &params, host_project).await {
        Ok(public) => public,
        Err(response) => return *response,
    };
    let fields: SendJson = match json_body(request).await {
        Ok(fields) => fields,
        Err(response) => return *response,
    };
    let fresh = || challenge_for(&app, &public.project, PowPurpose::EmailCode);
    match send(&app, public.project.id, client, &fields.email, &fields.pow).await {
        Ok(id) => Json(serde_json::json!({ "verification_id": URL_SAFE_NO_PAD.encode(id) }))
            .into_response(),
        Err(Refusal::PowInvalid) => json_error(
            StatusCode::BAD_REQUEST,
            "pow_invalid",
            "The proof of work is invalid, expired or used; solve the new challenge.",
            None,
            fresh(),
        ),
        Err(Refusal::InvalidAddress) => json_error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid_field",
            "That is not an email address Kohaku can send to.",
            Some("email"),
            fresh(),
        ),
        Err(Refusal::TooMany) => json_error(
            StatusCode::TOO_MANY_REQUESTS,
            "too_many_codes",
            "Too many codes were sent recently. Try again later.",
            None,
            fresh(),
        ),
        Err(Refusal::Busy) => json_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "busy",
            "The server is busy. Try again in a moment.",
            None,
            fresh(),
        ),
        Err(Refusal::Full) => json_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "project_not_accepting",
            "This project is not accepting reports right now.",
            None,
            None,
        ),
        Err(Refusal::Failed) => server_error(&DbFailure(None)),
    }
}

#[derive(Deserialize)]
pub struct VerifyJson {
    verification_id: String,
    email: String,
    code: String,
}

/// `POST /api/v1/otp/verify`: `{"email_token"}`.
pub async fn verify_json(
    State(app): State<AppState>,
    params: RawPathParams,
    host_project: Option<Extension<ProjectId>>,
    request: Request,
) -> Response {
    let public = match project(&app, &params, host_project).await {
        Ok(public) => public,
        Err(response) => return *response,
    };
    let fields: VerifyJson = match json_body(request).await {
        Ok(fields) => fields,
        Err(response) => return *response,
    };
    let dead = || json_error(StatusCode::BAD_REQUEST, "code_expired", DEAD, None, None);
    let Some(id) = parse_id(&fields.verification_id) else {
        return dead();
    };
    let email = normalize_email(&fields.email);
    match check(&app, public.project.id, id, email, fields.code).await {
        Ok((Checked::Verified, Some(token))) => {
            Json(serde_json::json!({ "email_token": token })).into_response()
        }
        Ok((Checked::Wrong, _)) => json_error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "code_invalid",
            "The code or the address is not right.",
            Some("code"),
            None,
        ),
        Ok(_) => dead(),
        Err(failure) => server_error(&failure),
    }
}

/// Reads a JSON body after the cheap checks; `Err` is the JSON answer.
pub(crate) async fn json_body<T: serde::de::DeserializeOwned>(
    request: Request,
) -> Result<T, Box<Response>> {
    let (parts, body) = request.into_parts();
    let Some(bytes) = read_body(body).await else {
        return Err(Box::new(StatusCode::PAYLOAD_TOO_LARGE.into_response()));
    };
    match Json::<T>::from_request(Request::from_parts(parts, Body::from(bytes)), &()).await {
        Ok(Json(fields)) => Ok(fields),
        Err(axum::extract::rejection::JsonRejection::MissingJsonContentType(_)) => {
            Err(Box::new(json_error(
                StatusCode::UNSUPPORTED_MEDIA_TYPE,
                "unsupported_media_type",
                "Send the request as application/json.",
                None,
                None,
            )))
        }
        Err(_) => Err(Box::new(json_error(
            StatusCode::BAD_REQUEST,
            "invalid_json",
            "The body is not the expected JSON object.",
            None,
            None,
        ))),
    }
}

#[derive(Template)]
#[template(path = "unsubscribe.html")]
struct UnsubscribePage {
    chrome: Chrome,
    heading: &'static str,
    text: &'static str,
    action: Option<String>,
}

fn unsubscribe_page(heading: &'static str, text: &'static str, action: Option<String>) -> Response {
    html(&UnsubscribePage {
        chrome: Chrome::new(),
        heading,
        text,
        action,
    })
}

fn unknown_link() -> Response {
    unsubscribe_page(
        "Link invalid",
        "This link is not valid: the mail it came from is gone, or you stopped the mail already.",
        None,
    )
}

/// `GET /unsubscribe/{token}`: a confirmation page; changes nothing.
pub async fn unsubscribe_form(State(app): State<AppState>, Path(token): Path<String>) -> Response {
    if !is_token_text(&token) {
        return unknown_link();
    }
    let checked = token.clone();
    let known = app
        .db
        .read(move |conn| verify::token_known(conn, &checked).map_err(DbFailure::from))
        .await;
    match known {
        Ok(true) => unsubscribe_page(
            "Stop the mail about your report",
            "Kohaku sends you a mail when your report changes. Stop it, and your address is deleted.",
            Some(format!("/unsubscribe/{token}")),
        ),
        Ok(false) => unknown_link(),
        Err(failure) => server_error(&failure),
    }
}

/// `POST /unsubscribe/{token}` (also RFC 8058 one-click): deletes the contact; the body
/// is never parsed. Takes a `read` token itself: that class covers only GET routes.
pub async fn unsubscribe(
    State(app): State<AppState>,
    Extension(ClientAddr(client)): Extension<ClientAddr>,
    Path(token): Path<String>,
) -> Response {
    let demand = crate::limits::rate::Demand::class(crate::limits::rate::RateClass::Read, client);
    if !app.limiter.admit(&demand, app.clock.now()) {
        let mut response = StatusCode::TOO_MANY_REQUESTS.into_response();
        response.extensions_mut().insert(crate::logging::Rejected(
            crate::logging::Reason::RateLimited(crate::limits::rate::RateClass::Read),
        ));
        return response;
    }
    if !is_token_text(&token) {
        return unknown_link();
    }
    let done = app
        .db
        .write(move |tx| verify::unsubscribe(tx, &token).map_err(DbFailure::from))
        .await;
    match done {
        Ok(true) => unsubscribe_page(
            "Mail stopped",
            "You get no more mail about this report, and your address is deleted.",
            None,
        ),
        Ok(false) => unknown_link(),
        Err(failure) => server_error(&failure),
    }
}
