//! "+1": one count per network per public report per day, without storing who counted
//! (plus-one: Counting; change plus-one D2, D3). The voter is an HMAC of the report and the
//! client's IPv4 /32 or IPv6 /56 under an epoch key that never leaves memory and is
//! replaced every 24 hours, when the votes of older epochs are deleted.

use std::net::IpAddr;
use std::sync::{Mutex, PoisonError};

use axum::Extension;
use axum::extract::{Path, RawPathParams, Request, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use rusqlite::Transaction;
use serde::Deserialize;

use super::pow::{Binding, PowError, PowPurpose};
use super::submit::{Public, json_error, resolve, server_error};
use super::verification::{form_body, json_body};
use crate::db::migrate::DbFailure;
use crate::http::ClientAddr;
use crate::keys::{KEY_BYTES, PerBootKey, Purpose, RandomSourceError, random_bytes};
use crate::limits::permits::{Bound, busy};
use crate::routing::AppState;
use crate::routing::hosts::ProjectId;

/// How long one epoch key counts votes.
pub const EPOCH: std::time::Duration = std::time::Duration::from_secs(24 * 60 * 60);

/// The current epoch key and the number stored with its votes.
pub struct EpochKey(Mutex<(PerBootKey, i64)>);

fn new_epoch() -> Result<(PerBootKey, i64), RandomSourceError> {
    let mut epoch = [0u8; 8];
    random_bytes(&mut epoch)?;
    Ok((PerBootKey::generate()?, i64::from_be_bytes(epoch)))
}

impl EpochKey {
    pub fn new() -> Result<EpochKey, RandomSourceError> {
        Ok(EpochKey(Mutex::new(new_epoch()?)))
    }

    /// The voter hash of `client` for report `report_id`, and the epoch it counts in.
    fn voter(&self, report_id: i64, client: IpAddr) -> ([u8; KEY_BYTES], i64) {
        // IPv4 /32 or IPv6 /56, with the family, so the two never collide.
        let prefix: Vec<u8> = match client.to_canonical() {
            IpAddr::V4(v4) => [&[4u8][..], &v4.octets()].concat(),
            IpAddr::V6(v6) => [&[6u8][..], &v6.octets()[..7]].concat(),
        };
        let current = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let hash = current
            .0
            .mac(Purpose::PlusOne, &[&report_id.to_be_bytes(), &prefix]);
        (hash, current.1)
    }

    /// Deletes the votes of every epoch but the current one: at startup.
    pub fn purge(&self, tx: &Transaction<'_>) -> rusqlite::Result<usize> {
        let epoch = self.0.lock().unwrap_or_else(PoisonError::into_inner).1;
        tx.execute("DELETE FROM plus_ones WHERE epoch <> ?1", [epoch])
    }

    /// Replaces the key, then deletes the votes of every other epoch in the writer's
    /// transaction. The key goes first: its lifetime is the privacy promise, and rows under
    /// a dropped key match nothing, so a failed delete only waits for the next run.
    pub fn rotate(&self, tx: &Transaction<'_>) -> Result<usize, RotateError> {
        let next = new_epoch().map_err(RotateError::Random)?;
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = next;
        self.purge(tx).map_err(RotateError::Database)
    }
}

#[derive(Debug)]
pub enum RotateError {
    Random(RandomSourceError),
    Database(rusqlite::Error),
}

impl From<rusqlite::Error> for RotateError {
    fn from(error: rusqlite::Error) -> RotateError {
        RotateError::Database(error)
    }
}

impl std::fmt::Display for RotateError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RotateError::Random(error) => write!(f, "{error}"),
            RotateError::Database(error) => write!(f, "{error}"),
        }
    }
}

/// What a vote did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Voted {
    /// The count after the vote; unchanged for a repeated vote.
    Count(i64),
    /// Not a public open or in-progress report of a project with +1 on: the public 404.
    NotFound,
}

/// Counts `client`'s vote for report `number`, once per epoch: one conditional insert,
/// and the count raised only when it added a row.
pub fn vote(
    tx: &Transaction<'_>,
    key: &EpochKey,
    project_id: i64,
    number: i64,
    client: IpAddr,
) -> rusqlite::Result<Voted> {
    let Some(report_id) = super::public::votable(tx, project_id, number)? else {
        return Ok(Voted::NotFound);
    };
    let (voter, epoch) = key.voter(report_id, client);
    super::add_vote(tx, report_id, &voter, epoch).map(Voted::Count)
}

/// Why a vote was not counted.
enum Refusal {
    PowInvalid,
    PowFull,
    Busy,
    NotFound,
    Failed(DbFailure),
}

/// Proof of work, a public-write permit, then the vote.
async fn count(
    app: &AppState,
    public: &Public,
    number: i64,
    pow: &str,
    client: IpAddr,
) -> Result<i64, Refusal> {
    let binding = Binding {
        purpose: PowPurpose::PlusOne,
        project_id: public.project.id,
        report: number,
    };
    match app.pow.verify(pow, binding, app.clock.unix()) {
        Ok(()) => {}
        Err(PowError::Invalid) => return Err(Refusal::PowInvalid),
        Err(PowError::Full) => return Err(Refusal::PowFull),
    }
    let Some(permit) = app.permits.try_public_write() else {
        return Err(Refusal::Busy);
    };
    let (state, project_id) = (app.clone(), public.project.id);
    let voted = app
        .db
        .write(move |tx| {
            let _permit = permit;
            vote(tx, &state.plus_one, project_id, number, client).map_err(DbFailure::from)
        })
        .await;
    match voted {
        Ok(Voted::Count(count)) => Ok(count),
        Ok(Voted::NotFound) => Err(Refusal::NotFound),
        Err(failure) => Err(Refusal::Failed(failure)),
    }
}

/// A fresh `plus_one` challenge for report `number`.
pub(crate) fn challenge(app: &AppState, project_id: i64, number: i64) -> Option<String> {
    let binding = Binding {
        purpose: PowPurpose::PlusOne,
        project_id,
        report: number,
    };
    match app.pow.challenge(binding, app.clock.unix()) {
        Ok(challenge) => Some(challenge),
        Err(error) => {
            tracing::error!("cannot issue a challenge: {error}");
            None
        }
    }
}

const PLUS_ONE_AGAIN: &str = "Your +1 could not be counted; press it again.";

#[derive(Deserialize)]
pub struct VoteForm {
    #[serde(default)]
    pow: String,
}

/// `POST /r/{n}/plus-one`: `303` back to the report.
pub async fn vote_form(
    State(app): State<AppState>,
    params: RawPathParams,
    host_project: Option<Extension<ProjectId>>,
    Extension(ClientAddr(client)): Extension<ClientAddr>,
    Path(path): Path<Vec<(String, String)>>,
    request: Request,
) -> Response {
    let public = match resolve(&app, &params, host_project.map(|e| e.0)).await {
        Ok(Some(public)) => public,
        Ok(None) => return StatusCode::NOT_FOUND.into_response(),
        Err(failure) => return server_error(&failure),
    };
    let Some(number) = super::pages::number_param(&path) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    if !public.project.settings.plus_one_enabled {
        return StatusCode::NOT_FOUND.into_response();
    }
    let fields: VoteForm = match form_body(request).await {
        Ok(fields) => fields,
        Err(response) => return *response,
    };
    match count(&app, &public, number, &fields.pow, client).await {
        Ok(_) => match HeaderValue::try_from(format!("{}/r/{number}", public.base)) {
            Ok(location) => (StatusCode::SEE_OTHER, [(header::LOCATION, location)]).into_response(),
            Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
        },
        // The page again with a fresh challenge: most likely it was open over 10 minutes.
        Err(Refusal::PowInvalid) => {
            super::pages::report_response(&app, &public, number, Some(PLUS_ONE_AGAIN)).await
        }
        Err(Refusal::PowFull) => StatusCode::SERVICE_UNAVAILABLE.into_response(),
        Err(Refusal::Busy) => busy(Bound::PublicWrites),
        Err(Refusal::NotFound) => StatusCode::NOT_FOUND.into_response(),
        Err(Refusal::Failed(failure)) => server_error(&failure),
    }
}

#[derive(Deserialize)]
pub struct VoteJson {
    pow: String,
}

/// `POST /api/v1/reports/{n}/plus-one` (`{"pow"}`): `{"plus_one_count"}`.
pub async fn vote_json(
    State(app): State<AppState>,
    params: RawPathParams,
    host_project: Option<Extension<ProjectId>>,
    Extension(ClientAddr(client)): Extension<ClientAddr>,
    Path(path): Path<Vec<(String, String)>>,
    request: Request,
) -> Response {
    // The error layer writes the same public 404 as for any other missing report.
    let not_found = || StatusCode::NOT_FOUND.into_response();
    let public = match resolve(&app, &params, host_project.map(|e| e.0)).await {
        Ok(Some(public)) => public,
        Ok(None) => return not_found(),
        Err(failure) => return server_error(&failure),
    };
    let Some(number) = super::pages::number_param(&path) else {
        return not_found();
    };
    if !public.project.settings.plus_one_enabled {
        return not_found();
    }
    let fields: VoteJson = match json_body(request).await {
        Ok(fields) => fields,
        Err(response) => return *response,
    };
    match count(&app, &public, number, &fields.pow, client).await {
        Ok(count) => axum::Json(serde_json::json!({ "plus_one_count": count })).into_response(),
        Err(Refusal::PowInvalid) => json_error(
            StatusCode::BAD_REQUEST,
            "pow_invalid",
            "The proof of work is invalid, expired or used; solve the new challenge.",
            None,
            challenge(&app, public.project.id, number),
        ),
        Err(Refusal::PowFull | Refusal::Busy) => json_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "busy",
            super::submit::BUSY,
            None,
            challenge(&app, public.project.id, number),
        ),
        Err(Refusal::NotFound) => not_found(),
        Err(Refusal::Failed(failure)) => server_error(&failure),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn voters_are_networks_per_report() {
        let key = EpochKey::new().unwrap();
        let voter = |report: i64, address: &str| key.voter(report, address.parse().unwrap()).0;
        // One IPv6 /56 is one voter; the next /56 and another report are others.
        assert_eq!(
            voter(1, "2001:db8:0:ff00::1"),
            voter(1, "2001:db8:0:ffff:1::9")
        );
        assert_ne!(
            voter(1, "2001:db8:0:ff00::1"),
            voter(1, "2001:db8:0:fe00::1")
        );
        assert_ne!(voter(1, "2001:db8::1"), voter(2, "2001:db8::1"));
        // IPv4 counts per address, and a mapped address is the IPv4 one.
        assert_eq!(voter(1, "192.0.2.1"), voter(1, "::ffff:192.0.2.1"));
        assert_ne!(voter(1, "192.0.2.1"), voter(1, "192.0.2.2"));
        // A new key makes every hash new.
        let other = EpochKey::new().unwrap();
        assert_ne!(
            key.voter(1, "192.0.2.1".parse().unwrap()),
            other.voter(1, "192.0.2.1".parse().unwrap())
        );
    }
}
