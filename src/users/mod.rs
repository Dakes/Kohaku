//! How accounts come to exist and who works on which project: setup links, invitations,
//! grants, disabling, 2FA resets and the 2FA requirement (users-and-invites; change
//! users-and-invites). Every function here runs in the caller's write transaction.

pub mod commands;
pub mod mail;

use rusqlite::{Connection, OptionalExtension, Transaction, params};

use crate::audit::{Action, Actor, Target, audit};
use crate::auth::session::end_all;
use crate::auth::totp::NONCE_BYTES;
use crate::auth::{AuthError, Role};
use crate::keys::{random_bytes, random_token, sha256};
use crate::mail::outbox::{KINDS, NewMail, Recipient, Wakeup, enqueue, give_up};
use crate::routing::urls::Urls;

/// Lifetime of a setup link.
pub const SETUP_LIFETIME: i64 = 60 * 60;

/// A new enrollment nonce, drawn when a link is made so its page renders without a write.
fn new_nonce() -> Result<[u8; NONCE_BYTES], AuthError> {
    let mut nonce = [0u8; NONCE_BYTES];
    random_bytes(&mut nonce)?;
    Ok(nonce)
}

/// A new 1-hour setup token of `user_id` after invalidating its other unused ones;
/// returns the link, which is shown or printed and never mailed.
pub fn issue_setup_token(
    tx: &Transaction<'_>,
    urls: &Urls,
    user_id: i64,
    now: i64,
) -> Result<String, AuthError> {
    tx.execute(
        "UPDATE tokens SET used_at = ?2
         WHERE user_id = ?1 AND purpose = 'setup' AND used_at IS NULL",
        params![user_id, now],
    )?;
    let (_, token) = random_token()?;
    tx.execute(
        "INSERT INTO tokens (purpose, token_hash, user_id, totp_nonce, expires_at)
         VALUES ('setup', ?1, ?2, ?3, ?4)",
        params![
            sha256(token.as_bytes()).as_slice(),
            user_id,
            new_nonce()?.as_slice(),
            now + SETUP_LIFETIME
        ],
    )?;
    Ok(urls.token_link(&format!("/admin/setup/{token}")))
}

/// Removes the account's TOTP enrollment and recovery codes, ends its sessions, forgets
/// its devices and makes a setup link, recording `user.totp_reset`.
pub fn reset_two_factor(
    tx: &Transaction<'_>,
    urls: &Urls,
    user_id: i64,
    actor: Actor,
    now: i64,
) -> Result<String, AuthError> {
    tx.execute(
        "UPDATE users SET totp_nonce = NULL, totp_last_step = NULL WHERE id = ?1",
        [user_id],
    )?;
    tx.execute("DELETE FROM recovery_codes WHERE user_id = ?1", [user_id])?;
    end_all(tx, user_id)?;
    let link = issue_setup_token(tx, urls, user_id, now)?;
    audit(tx, actor, Action::UserTotpReset, Target::User(user_id), now)?;
    Ok(link)
}

/// Disables a maintainer (D5): ends its sessions, voids its unused links and gives up
/// its unsent mail. `false`, changing nothing, for the admin, an unknown or a disabled
/// account.
pub fn disable(
    tx: &Transaction<'_>,
    user_id: i64,
    actor: Actor,
    now: i64,
) -> rusqlite::Result<bool> {
    let changed = crate::db::consume_one(
        tx,
        "UPDATE users SET disabled = 1 WHERE id = ?1 AND role = 'maintainer' AND disabled = 0",
        [user_id],
    )?;
    if !changed {
        return Ok(false);
    }
    tx.execute("DELETE FROM sessions WHERE user_id = ?1", [user_id])?;
    tx.execute(
        "UPDATE tokens SET used_at = ?2 WHERE user_id = ?1 AND used_at IS NULL",
        params![user_id, now],
    )?;
    let unsent: Vec<i64> = tx
        .prepare("SELECT id FROM outbox WHERE user_id = ?1 AND outcome IS NULL")?
        .query_map([user_id], |row| row.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    for id in unsent {
        give_up(tx, KINDS, id)?;
    }
    audit(tx, actor, Action::UserDisable, Target::User(user_id), now)?;
    Ok(true)
}

/// Re-enables a disabled maintainer; `false`, changing nothing, otherwise.
pub fn enable(
    tx: &Transaction<'_>,
    user_id: i64,
    actor: Actor,
    now: i64,
) -> rusqlite::Result<bool> {
    let changed = crate::db::consume_one(
        tx,
        "UPDATE users SET disabled = 0 WHERE id = ?1 AND role = 'maintainer' AND disabled = 1",
        [user_id],
    )?;
    if changed {
        audit(tx, actor, Action::UserEnable, Target::User(user_id), now)?;
    }
    Ok(changed)
}

/// Replaces a maintainer's grants with those of `project_ids` that exist; records
/// `user.grants` only when the set changed. `None` when the account is not a maintainer.
pub fn set_grants(
    tx: &Transaction<'_>,
    user_id: i64,
    project_ids: &[i64],
    actor: Actor,
    now: i64,
) -> rusqlite::Result<Option<bool>> {
    let role: Option<Role> = tx
        .query_row("SELECT role FROM users WHERE id = ?1", [user_id], |row| {
            row.get(0)
        })
        .optional()?;
    if role != Some(Role::Maintainer) {
        return Ok(None);
    }
    let before = granted_ids(tx, user_id)?;
    tx.execute("DELETE FROM project_members WHERE user_id = ?1", [user_id])?;
    for &project_id in project_ids {
        tx.execute(
            "INSERT OR IGNORE INTO project_members (user_id, project_id)
             SELECT ?1, id FROM projects WHERE id = ?2",
            params![user_id, project_id],
        )?;
    }
    let after = granted_ids(tx, user_id)?;
    // A revoked grant takes the project's unsent mail and opt-out with it.
    for &project_id in before.iter().filter(|id| !after.contains(id)) {
        crate::notifications::drop_unsent(tx, user_id, project_id)?;
        tx.execute(
            "DELETE FROM notify_optouts WHERE user_id = ?1 AND project_id = ?2",
            params![user_id, project_id],
        )?;
    }
    let changed = after != before;
    if changed {
        audit(tx, actor, Action::UserGrants, Target::User(user_id), now)?;
    }
    Ok(Some(changed))
}

fn granted_ids(conn: &Connection, user_id: i64) -> rusqlite::Result<Vec<i64>> {
    conn.prepare("SELECT project_id FROM project_members WHERE user_id = ?1 ORDER BY project_id")?
        .query_map([user_id], |row| row.get(0))?
        .collect()
}

/// Whether maintainers must use two-factor login.
pub fn maintainers_need_two_factor(conn: &Connection) -> rusqlite::Result<bool> {
    crate::auth::two_factor_required(conn, Role::Maintainer)
}

/// Switches "require 2FA for maintainers"; turning it on ends every session of a
/// maintainer without TOTP. Records `instance.require_2fa` only on a change.
pub fn set_require_two_factor(
    tx: &Transaction<'_>,
    on: bool,
    actor: Actor,
    now: i64,
) -> rusqlite::Result<bool> {
    let changed = crate::db::consume_one(
        tx,
        "UPDATE meta SET require_2fa_maintainers = ?1
         WHERE id = 1 AND require_2fa_maintainers != ?1",
        [on],
    )?;
    if !changed {
        return Ok(false);
    }
    if on {
        tx.execute(
            "DELETE FROM sessions WHERE user_id IN (
                 SELECT id FROM users WHERE role = 'maintainer' AND totp_nonce IS NULL)",
            [],
        )?;
    }
    audit(tx, actor, Action::InstanceRequire2fa, Target::Instance, now)?;
    Ok(true)
}

/// Why an invitation was not made.
#[derive(Debug)]
pub enum InviteError {
    /// The address already belongs to an account.
    AccountExists,
    Failed(AuthError),
}

impl<E: Into<AuthError>> From<E> for InviteError {
    fn from(error: E) -> InviteError {
        InviteError::Failed(error.into())
    }
}

/// Gives up the unsent invitation mail of `email` (a replaced or revoked invitation).
fn give_up_invite_mail(tx: &Transaction<'_>, email: &str) -> rusqlite::Result<()> {
    let unsent: Vec<i64> = tx
        .prepare(
            "SELECT id FROM outbox
             WHERE kind = ?1 AND address = ?2 AND outcome IS NULL",
        )?
        .query_map(params![mail::INVITE.name, email], |row| row.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    for id in unsent {
        give_up(tx, KINDS, id)?;
    }
    Ok(())
}

/// The next account id, taken from the users sequence so no later account gets it.
fn reserve_user_id(tx: &Transaction<'_>) -> rusqlite::Result<i64> {
    tx.execute(
        "INSERT INTO sqlite_sequence (name, seq)
         SELECT 'users', coalesce((SELECT max(id) FROM users), 0)
         WHERE NOT EXISTS (SELECT 1 FROM sqlite_sequence WHERE name = 'users')",
        [],
    )?;
    tx.query_row(
        "UPDATE sqlite_sequence SET seq = seq + 1 WHERE name = 'users' RETURNING seq",
        [],
        |row| row.get(0),
    )
}

/// Invites a normalized, valid `email` as a maintainer with grants on those of
/// `project_ids` that exist (D4): replaces its pending invitation and queues the mail.
/// Returns the invitation's id.
pub fn invite(
    tx: &Transaction<'_>,
    wakeup: &Wakeup,
    urls: &Urls,
    email: &str,
    project_ids: &[i64],
    actor: Actor,
    now: i64,
) -> Result<i64, InviteError> {
    let exists: bool = tx.query_row(
        "SELECT EXISTS (SELECT 1 FROM users WHERE email = ?1)",
        [email],
        |row| row.get(0),
    )?;
    if exists {
        return Err(InviteError::AccountExists);
    }
    tx.execute(
        "DELETE FROM tokens WHERE purpose = 'invite' AND email = ?1 AND used_at IS NULL",
        [email],
    )?;
    give_up_invite_mail(tx, email)?;
    let (_, token) = random_token()?;
    let user_id = reserve_user_id(tx)?;
    let id: i64 = tx.query_row(
        "INSERT INTO tokens (purpose, token_hash, email, totp_nonce, expires_at,
             invite_user_id)
         VALUES ('invite', ?1, ?2, ?3, ?4, ?5) RETURNING id",
        params![
            sha256(token.as_bytes()).as_slice(),
            email,
            new_nonce()?.as_slice(),
            now + mail::INVITE_LIFETIME,
            user_id
        ],
        |row| row.get(0),
    )?;
    for &project_id in project_ids {
        tx.execute(
            "INSERT OR IGNORE INTO invite_grants (token_id, project_id)
             SELECT ?1, id FROM projects WHERE id = ?2",
            params![id, project_id],
        )?;
    }
    let link = urls.token_link(&format!("/admin/invite/{token}"));
    let text = mail::invite(urls.main_origin(), now, &link);
    enqueue(
        tx,
        wakeup,
        NewMail {
            kind: &mail::INVITE,
            recipient: Recipient::Address(email.to_owned()),
            subject: text.subject,
            body: &text.body,
            placeholder: false,
        },
        now,
    )?;
    audit(tx, actor, Action::InviteCreate, Target::Invite(id), now)?;
    Ok(id)
}

/// Revokes a pending invitation: deletes it with its grants and unsent mail. `false`
/// when it is not pending (used, revoked or unknown).
pub fn revoke(tx: &Transaction<'_>, id: i64, actor: Actor, now: i64) -> rusqlite::Result<bool> {
    let email: Option<String> = tx
        .query_row(
            "DELETE FROM tokens WHERE id = ?1 AND purpose = 'invite' AND used_at IS NULL
             RETURNING email",
            [id],
            |row| row.get(0),
        )
        .optional()?;
    let Some(email) = email else {
        return Ok(false);
    };
    give_up_invite_mail(tx, &email)?;
    audit(tx, actor, Action::InviteRevoke, Target::Invite(id), now)?;
    Ok(true)
}

/// A TOTP enrollment made on a setup or invitation page: the link's nonce and the step
/// of the code typed back, recorded as the last accepted one.
#[derive(Debug, Clone, Copy)]
pub struct Enrollment {
    pub nonce: [u8; NONCE_BYTES],
    pub step: i64,
}

/// How using a link ended.
#[derive(Debug)]
pub enum Completed {
    /// Done; new recovery codes when TOTP was enrolled.
    Done(Option<Vec<String>>),
    /// The link is not valid (anymore): nothing changed.
    Invalid,
    /// The account must enroll TOTP but the form made no enrollment: nothing changed.
    EnrollmentRequired,
    /// An account with the invited address exists meanwhile: nothing changed.
    AccountExists,
}

fn enroll(
    tx: &Transaction<'_>,
    user_id: i64,
    enrollment: Option<Enrollment>,
) -> Result<Option<Vec<String>>, AuthError> {
    let Some(enrollment) = enrollment else {
        return Ok(None);
    };
    tx.execute(
        "UPDATE users SET totp_nonce = ?2, totp_last_step = ?3 WHERE id = ?1",
        params![user_id, enrollment.nonce.as_slice(), enrollment.step],
    )?;
    Ok(Some(crate::auth::recovery::replace(tx, user_id)?))
}

/// Uses setup token `token_hash` (D2): consumes it by one conditional write, then sets
/// the password, replaces any enrollment, ends sessions and forgets devices.
/// `enrollment` must use the token's own nonce.
pub fn complete_setup(
    tx: &Transaction<'_>,
    token_hash: &[u8; 32],
    password_hash: &str,
    enrollment: Option<Enrollment>,
    now: i64,
) -> Result<Completed, AuthError> {
    let found: Option<(i64, Role, Vec<u8>)> = tx
        .query_row(
            "SELECT t.user_id, u.role, t.totp_nonce FROM tokens t JOIN users u ON u.id = t.user_id
             WHERE t.token_hash = ?1 AND t.purpose = 'setup' AND t.used_at IS NULL
               AND t.expires_at > ?2 AND u.disabled = 0",
            params![token_hash.as_slice(), now],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()?;
    let Some((user_id, role, nonce)) = found else {
        return Ok(Completed::Invalid);
    };
    if enrollment.is_some_and(|e| e.nonce.as_slice() != nonce) {
        return Ok(Completed::Invalid);
    }
    if enrollment.is_none() && crate::auth::two_factor_required(tx, role)? {
        return Ok(Completed::EnrollmentRequired);
    }
    let consumed = crate::db::consume_one(
        tx,
        "UPDATE tokens SET used_at = ?2
         WHERE token_hash = ?1 AND purpose = 'setup' AND used_at IS NULL AND expires_at > ?2",
        params![token_hash.as_slice(), now],
    )?;
    if !consumed {
        return Ok(Completed::Invalid);
    }
    tx.execute(
        "UPDATE users SET password_hash = ?2 WHERE id = ?1",
        params![user_id, password_hash],
    )?;
    let codes = enroll(tx, user_id, enrollment)?;
    end_all(tx, user_id)?;
    tx.execute(
        "UPDATE tokens SET used_at = ?2
         WHERE user_id = ?1 AND purpose IN ('setup', 'reset') AND used_at IS NULL",
        params![user_id, now],
    )?;
    audit(
        tx,
        Actor::User { id: user_id, role },
        Action::UserSetup,
        Target::User(user_id),
        now,
    )?;
    Ok(Completed::Done(codes))
}

/// Accepts invitation `token_hash` (D4): consumes it, creates the maintainer with its
/// reserved id and the grants whose projects still exist, and mails the admin.
pub fn accept_invitation(
    tx: &Transaction<'_>,
    wakeup: &Wakeup,
    origin: &str,
    token_hash: &[u8; 32],
    password_hash: &str,
    enrollment: Option<Enrollment>,
    now: i64,
) -> Result<Completed, AuthError> {
    let found: Option<(i64, String, Vec<u8>, i64)> = tx
        .query_row(
            "SELECT id, email, totp_nonce, invite_user_id FROM tokens
             WHERE token_hash = ?1 AND purpose = 'invite' AND used_at IS NULL
               AND expires_at > ?2",
            params![token_hash.as_slice(), now],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .optional()?;
    let Some((invite_id, email, nonce, user_id)) = found else {
        return Ok(Completed::Invalid);
    };
    let taken: bool = tx.query_row(
        "SELECT EXISTS (SELECT 1 FROM users WHERE email = ?1 OR id = ?2)",
        params![email, user_id],
        |row| row.get(0),
    )?;
    if taken {
        return Ok(Completed::AccountExists);
    }
    if enrollment.is_some_and(|e| e.nonce.as_slice() != nonce) {
        return Ok(Completed::Invalid);
    }
    if enrollment.is_none() && maintainers_need_two_factor(tx)? {
        return Ok(Completed::EnrollmentRequired);
    }
    let consumed = crate::db::consume_one(
        tx,
        "UPDATE tokens SET used_at = ?2 WHERE id = ?1 AND used_at IS NULL AND expires_at > ?2",
        params![invite_id, now],
    )?;
    if !consumed {
        return Ok(Completed::Invalid);
    }
    tx.execute(
        "INSERT INTO users (id, email, password_hash, role, created_at)
         VALUES (?1, ?2, ?3, 'maintainer', ?4)",
        params![user_id, email, password_hash, now],
    )?;
    tx.execute(
        "INSERT INTO project_members (user_id, project_id)
         SELECT ?1, g.project_id FROM invite_grants g JOIN projects p ON p.id = g.project_id
         WHERE g.token_id = ?2",
        params![user_id, invite_id],
    )?;
    let codes = enroll(tx, user_id, enrollment)?;
    let admin: Option<i64> = tx
        .query_row(
            "SELECT id FROM users WHERE role = 'admin' AND disabled = 0",
            [],
            |row| row.get(0),
        )
        .optional()?;
    if let Some(admin) = admin {
        let text = mail::invite_accepted(origin, now);
        enqueue(
            tx,
            wakeup,
            NewMail {
                kind: &mail::INVITE_ACCEPTED,
                recipient: Recipient::User(admin),
                subject: text.subject,
                body: &text.body,
                placeholder: false,
            },
            now,
        )?;
    }
    audit(
        tx,
        Actor::User {
            id: user_id,
            role: Role::Maintainer,
        },
        Action::InviteAccept,
        Target::User(user_id),
        now,
    )?;
    Ok(Completed::Done(codes))
}
