//! `kohaku admin create`, `admin reset-2fa` and `admin rekey` (users-and-invites: First
//! admin from the command line, Resetting a lost second factor, Recovering from a lost
//! instance secret; change users-and-invites D6). The first two run beside `serve` like
//! the other account commands; `rekey` holds the instance lock.

use std::fmt;

use rusqlite::{OptionalExtension, TransactionBehavior};

use super::{issue_setup_token, reset_two_factor};
use crate::audit::{Action, Actor, Target, audit};
use crate::auth::AuthError;
use crate::auth::password::{normalize_email, valid_email};
use crate::db::current::{OpenCurrentError, open_current};
use crate::db::lock::{InstanceLock, LockError};
use crate::db::migrate::{DbFailure, MIGRATIONS, prepare_for_rekey};
use crate::db::{DataDir, Role, open};
use crate::keys::InstanceSecret;
use crate::routing::urls::Urls;

#[derive(Debug)]
pub enum UserCommandError {
    Open(OpenCurrentError),
    Lock(LockError),
    InvalidEmail,
    AdminExists,
    AccountExists,
    NoAccount,
    Disabled,
    Failed(AuthError),
}

impl From<rusqlite::Error> for UserCommandError {
    fn from(error: rusqlite::Error) -> UserCommandError {
        UserCommandError::Failed(error.into())
    }
}

impl From<AuthError> for UserCommandError {
    fn from(error: AuthError) -> UserCommandError {
        UserCommandError::Failed(error)
    }
}

impl fmt::Display for UserCommandError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            UserCommandError::Open(error) => error.fmt(f),
            UserCommandError::Lock(error) => error.fmt(f),
            UserCommandError::InvalidEmail => {
                f.write_str("the email address is not valid: at most 254 characters, one @")
            }
            UserCommandError::AdminExists => f.write_str(
                "an admin account exists already; use `kohaku admin reset-password` or \
                 `kohaku admin reset-2fa` for it",
            ),
            UserCommandError::AccountExists => f.write_str("an account has that email address"),
            UserCommandError::NoAccount => f.write_str("no account has that email address"),
            UserCommandError::Disabled => f.write_str(
                "the account is disabled; enable it on the users page first, since a \
                 disabled account cannot use a setup link",
            ),
            UserCommandError::Failed(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for UserCommandError {}

/// Creates the one admin account without a password; returns its setup link.
pub fn create_admin(
    data: &DataDir,
    secret: &InstanceSecret,
    urls: &Urls,
    email: &str,
    now: i64,
) -> Result<String, UserCommandError> {
    let email = normalize_email(email);
    if !valid_email(&email) {
        return Err(UserCommandError::InvalidEmail);
    }
    let mut conn = open_current(data, secret).map_err(UserCommandError::Open)?;
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let (admin, account): (bool, bool) = tx.query_row(
        "SELECT EXISTS (SELECT 1 FROM users WHERE role = 'admin'),
             EXISTS (SELECT 1 FROM users WHERE email = ?1)",
        [&email],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    if admin {
        return Err(UserCommandError::AdminExists);
    }
    if account {
        return Err(UserCommandError::AccountExists);
    }
    let id: i64 = tx.query_row(
        "INSERT INTO users (email, role, created_at) VALUES (?1, 'admin', ?2) RETURNING id",
        rusqlite::params![email, now],
        |row| row.get(0),
    )?;
    let link = issue_setup_token(&tx, urls, id, now)?;
    audit(&tx, Actor::Cli, Action::UserCreate, Target::User(id), now)?;
    tx.commit()?;
    Ok(link)
}

/// Resets the second factor of any account; returns its new setup link.
pub fn reset_2fa(
    data: &DataDir,
    secret: &InstanceSecret,
    urls: &Urls,
    email: &str,
    now: i64,
) -> Result<String, UserCommandError> {
    let mut conn = open_current(data, secret).map_err(UserCommandError::Open)?;
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let id: Option<(i64, bool)> = tx
        .query_row(
            "SELECT id, disabled FROM users WHERE email = ?1",
            [normalize_email(email)],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    let (id, disabled): (i64, bool) = id.ok_or(UserCommandError::NoAccount)?;
    if disabled {
        return Err(UserCommandError::Disabled);
    }
    let link = reset_two_factor(&tx, urls, id, Actor::Cli, now)?;
    tx.commit()?;
    Ok(link)
}

/// Replaces the keycheck with the configured secret's and resets everything derived from
/// the old one; returns `(email, setup link)` of each account that had TOTP, by id.
pub fn rekey(
    data: &DataDir,
    secret: &InstanceSecret,
    urls: &Urls,
    now: i64,
) -> Result<Vec<(String, String)>, UserCommandError> {
    let _lock = InstanceLock::acquire(data).map_err(UserCommandError::Lock)?;
    let path = data.database();
    if !path.is_file() {
        return Err(UserCommandError::Open(OpenCurrentError::NoDatabase));
    }
    let open_error = |error: rusqlite::Error| {
        UserCommandError::Open(OpenCurrentError::Database(DbFailure::from(error)))
    };
    let mut conn = open(&path, Role::Writer).map_err(open_error)?;
    prepare_for_rekey(&mut conn, data, secret, MIGRATIONS, now)
        .map_err(|error| UserCommandError::Open(OpenCurrentError::Keycheck(error)))?;
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    // Disabled accounts lose their enrollment too, but a setup link would be unusable.
    let enrolled: Vec<(i64, String)> = tx
        .prepare(
            "SELECT id, email FROM users WHERE totp_nonce IS NOT NULL AND disabled = 0
             ORDER BY id",
        )?
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    tx.execute(
        "UPDATE users SET totp_nonce = NULL, totp_last_step = NULL
         WHERE totp_nonce IS NOT NULL OR totp_last_step IS NOT NULL",
        [],
    )?;
    tx.execute("DELETE FROM recovery_codes", [])?;
    tx.execute("DELETE FROM sessions", [])?;
    // Source keys derive from the old secret; pending reports count from none again.
    tx.execute(
        "UPDATE reports SET source_key = NULL WHERE source_key IS NOT NULL",
        [],
    )?;
    let stored = tx.execute(
        "UPDATE meta SET keycheck = ?1 WHERE id = 1",
        [secret.keycheck().as_slice()],
    )?;
    if stored != 1 {
        return Err(UserCommandError::Open(OpenCurrentError::Keycheck(
            crate::db::migrate::MigrateError::KeycheckMissing,
        )));
    }
    let mut links = Vec::with_capacity(enrolled.len());
    for (id, email) in enrolled {
        links.push((email, issue_setup_token(&tx, urls, id, now)?));
    }
    audit(
        &tx,
        Actor::Cli,
        Action::InstanceRekey,
        Target::Instance,
        now,
    )?;
    tx.commit()?;
    Ok(links)
}
