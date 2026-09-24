//! Reporter email verification, contacts, status mail, unsubscribe and erasure
//! (reporter-verification; change reporter-verification D1–D5).

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use rusqlite::{OptionalExtension, Transaction, params};

use crate::keys::{
    KEY_BYTES, PerBootKey, Purpose, RandomSourceError, random_bytes, random_token, sha256,
};
use crate::mail::outbox::{MailKind, NewMail, Priority, Recipient, Wakeup, enqueue};
use crate::routing::urls::Urls;

/// A code works this long.
pub const CODE_LIFETIME: i64 = 10 * 60;

/// Tries per code.
pub const CODE_ATTEMPTS: i64 = 5;

/// A verified-email token works this long.
pub const TOKEN_LIFETIME: i64 = 30 * 60;

/// A contact is kept this long after its report is done.
pub const CONTACT_KEPT: i64 = 30 * 24 * 60 * 60;

/// Bytes of a verification id.
pub const ID_BYTES: usize = 16;

pub static CODE: MailKind = MailKind {
    name: "reporter_code",
    priority: Priority::Normal,
    token: true,
    lifetime: CODE_LIFETIME,
    give_up: Some(expire_code),
    sent: None,
};

pub static STATUS: MailKind = MailKind {
    name: "reporter_status",
    priority: Priority::Normal,
    // Its body and header carry an unsubscribe token.
    token: true,
    lifetime: 24 * 60 * 60,
    give_up: Some(expire_unsubscribe_token),
    sent: None,
};

/// A given-up code mail's code stops working.
fn expire_code(tx: &Transaction<'_>, outbox_id: i64) -> rusqlite::Result<()> {
    tx.execute(
        "DELETE FROM email_codes
         WHERE verification_id = (SELECT secret_ref FROM outbox WHERE id = ?1)",
        [outbox_id],
    )
    .map(drop)
}

/// A given-up status mail's unsubscribe token stops working; the contact's others stay.
fn expire_unsubscribe_token(tx: &Transaction<'_>, outbox_id: i64) -> rusqlite::Result<()> {
    tx.execute(
        "DELETE FROM contact_tokens
         WHERE token_hash = (SELECT secret_ref FROM outbox WHERE id = ?1)",
        [outbox_id],
    )
    .map(drop)
}

/// The per-boot keys: codes and addresses, and verified-email tokens.
pub struct VerifyKeys {
    otp: PerBootKey,
    token: PerBootKey,
}

impl VerifyKeys {
    pub fn new() -> Result<VerifyKeys, RandomSourceError> {
        Ok(VerifyKeys {
            otp: PerBootKey::generate()?,
            token: PerBootKey::generate()?,
        })
    }

    fn email_mac(&self, email: &str) -> [u8; KEY_BYTES] {
        self.otp.mac(Purpose::Otp, &[b"email", email.as_bytes()])
    }

    fn code_mac(&self, id: &[u8; ID_BYTES], code: &str) -> [u8; KEY_BYTES] {
        self.otp.mac(Purpose::Otp, &[b"code", id, code.as_bytes()])
    }
}

/// A six-digit code, uniformly drawn.
fn new_code() -> Result<String, RandomSourceError> {
    loop {
        let mut bytes = [0u8; 4];
        random_bytes(&mut bytes)?;
        let value = u32::from_be_bytes(bytes);
        // Reject the top partial range so every code is equally likely.
        if value < 4_294_000_000 {
            return Ok(format!("{:06}", value % 1_000_000));
        }
    }
}

/// Issues a code for `email` (normalized, valid) in project `project_id` and queues its
/// mail; returns the verification id.
pub fn send_code(
    tx: &Transaction<'_>,
    keys: &VerifyKeys,
    wakeup: &Wakeup,
    project_id: i64,
    email: &str,
    now: i64,
) -> Result<[u8; ID_BYTES], SendError> {
    let mut id = [0u8; ID_BYTES];
    random_bytes(&mut id)?;
    let code = new_code()?;
    tx.execute(
        "INSERT INTO email_codes (verification_id, project_id, email_mac, code_mac, expires_at)
         VALUES (?1, ?2, ?3, ?4, ?5)",
        params![
            id.as_slice(),
            project_id,
            keys.email_mac(email).as_slice(),
            keys.code_mac(&id, &code).as_slice(),
            now + CODE_LIFETIME
        ],
    )?;
    let body = format!(
        "Your code to report a bug: {code}\n\
         \n\
         It works for 10 minutes. If you did not ask for it, ignore this mail.\n"
    );
    let mail_id = enqueue(
        tx,
        wakeup,
        NewMail {
            kind: &CODE,
            recipient: Recipient::Address(email.to_owned()),
            subject: "Your Kohaku code",
            body: &body,
            placeholder: false,
        },
        now,
    )
    .map_err(|error| match error {
        crate::mail::outbox::EnqueueError::Database(error) => SendError::Database(error),
        crate::mail::outbox::EnqueueError::InvalidRecipient => SendError::InvalidAddress,
    })?;
    tx.execute(
        "UPDATE outbox SET secret_ref = ?2 WHERE id = ?1",
        params![mail_id, id.as_slice()],
    )?;
    Ok(id)
}

#[derive(Debug)]
pub enum SendError {
    InvalidAddress,
    Random(RandomSourceError),
    Database(rusqlite::Error),
}

impl From<RandomSourceError> for SendError {
    fn from(error: RandomSourceError) -> SendError {
        SendError::Random(error)
    }
}

impl From<rusqlite::Error> for SendError {
    fn from(error: rusqlite::Error) -> SendError {
        SendError::Database(error)
    }
}

/// How a code check ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Checked {
    /// Right code and address: the code is deleted.
    Verified,
    /// Wrong code or address; an attempt was used.
    Wrong,
    /// No attempts left, expired, unknown or another project's.
    Dead,
}

/// Consumes one attempt of verification `id` in one conditional write, then compares.
pub fn check_code(
    tx: &Transaction<'_>,
    keys: &VerifyKeys,
    project_id: i64,
    id: &[u8; ID_BYTES],
    email: &str,
    code: &str,
    now: i64,
) -> rusqlite::Result<Checked> {
    let macs: Option<(Vec<u8>, Vec<u8>)> = tx
        .query_row(
            "UPDATE email_codes SET attempts = attempts + 1
             WHERE verification_id = ?1 AND project_id = ?2 AND attempts < ?3 AND expires_at > ?4
             RETURNING email_mac, code_mac",
            params![id.as_slice(), project_id, CODE_ATTEMPTS, now],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    let Some((email_mac, code_mac)) = macs else {
        return Ok(Checked::Dead);
    };
    let email_ok = keys
        .otp
        .verify(Purpose::Otp, &[b"email", email.as_bytes()], &email_mac);
    let code_ok = keys
        .otp
        .verify(Purpose::Otp, &[b"code", id, code.as_bytes()], &code_mac);
    if email_ok && code_ok {
        tx.execute(
            "DELETE FROM email_codes WHERE verification_id = ?1",
            [id.as_slice()],
        )?;
        Ok(Checked::Verified)
    } else {
        Ok(Checked::Wrong)
    }
}

/// A verified-email token's content.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Verified {
    pub project_id: i64,
    pub id: [u8; ID_BYTES],
    pub expires_at: i64,
    pub email: String,
}

/// The token for `verified`: its fields and their MAC, base64url.
pub fn token(keys: &VerifyKeys, verified: &Verified) -> String {
    let mut bytes = Vec::with_capacity(8 + ID_BYTES + 8 + verified.email.len() + KEY_BYTES);
    bytes.extend_from_slice(&verified.project_id.to_be_bytes());
    bytes.extend_from_slice(&verified.id);
    bytes.extend_from_slice(&verified.expires_at.to_be_bytes());
    bytes.extend_from_slice(verified.email.as_bytes());
    bytes.extend_from_slice(&token_mac(keys, verified));
    URL_SAFE_NO_PAD.encode(bytes)
}

/// The token's MAC: purpose label, then each field length-prefixed.
fn token_mac(keys: &VerifyKeys, verified: &Verified) -> [u8; KEY_BYTES] {
    keys.token.mac(
        Purpose::VerifiedEmail,
        &[
            &verified.project_id.to_be_bytes(),
            &verified.id,
            &verified.expires_at.to_be_bytes(),
            verified.email.as_bytes(),
        ],
    )
}

/// The token's content if it is authentic, for `project_id` and unexpired at `now`.
pub fn read_token(keys: &VerifyKeys, text: &str, project_id: i64, now: i64) -> Option<Verified> {
    if text.len() > 512 {
        return None;
    }
    let bytes = URL_SAFE_NO_PAD.decode(text).ok()?;
    let fixed = 8 + ID_BYTES + 8;
    if bytes.len() < fixed + 3 + KEY_BYTES {
        return None;
    }
    let (signed, mac) = bytes.split_at(bytes.len() - KEY_BYTES);
    let verified = Verified {
        project_id: i64::from_be_bytes(signed[..8].try_into().ok()?),
        id: signed[8..8 + ID_BYTES].try_into().ok()?,
        expires_at: i64::from_be_bytes(signed[8 + ID_BYTES..fixed].try_into().ok()?),
        email: String::from_utf8(signed[fixed..].to_vec()).ok()?,
    };
    let fields: [&[u8]; 4] = [
        &verified.project_id.to_be_bytes(),
        &verified.id,
        &verified.expires_at.to_be_bytes(),
        verified.email.as_bytes(),
    ];
    if !keys.token.verify(Purpose::VerifiedEmail, &fields, mac) {
        return None;
    }
    (verified.project_id == project_id && verified.expires_at > now).then_some(verified)
}

/// Stores the reporter's address with report `report_id`.
pub fn add_contact(tx: &Transaction<'_>, report_id: i64, email: &str) -> rusqlite::Result<()> {
    tx.execute(
        "INSERT INTO report_contacts (report_id, email) VALUES (?1, ?2)",
        params![report_id, email],
    )
    .map(drop)
}

/// Whether report `report_id` has a contact.
pub fn has_contact(conn: &rusqlite::Connection, report_id: i64) -> rusqlite::Result<bool> {
    conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM report_contacts WHERE report_id = ?1)",
        [report_id],
        |row| row.get(0),
    )
}

/// What a status mail says.
pub struct StatusMail<'a> {
    pub project_name: &'a str,
    pub number: i64,
    pub title: &'a str,
    /// `open`, `in_progress`, `fixed` or `closed`.
    pub status: &'a str,
    /// Whether this move to `open` is the first approval (else a reopening).
    pub first_approval: bool,
    pub kind: &'a str,
    pub close_reason: Option<&'a str>,
    pub report_url: &'a str,
}

fn status_words(status: &str, kind: &str, first_approval: bool) -> &'static str {
    match (status, kind) {
        ("open", _) if first_approval => "approved and public",
        ("open", _) => "open again",
        ("in_progress", _) => "in progress",
        ("fixed", "feature") => "implemented",
        ("fixed", _) => "fixed",
        _ => "closed",
    }
}

/// Queues the status mail of report `report_id` to its contact, if it has one, with a new
/// unsubscribe token.
pub fn queue_status_mail(
    tx: &Transaction<'_>,
    wakeup: &Wakeup,
    urls: &Urls,
    report_id: i64,
    mail: &StatusMail<'_>,
    now: i64,
) -> Result<(), SendError> {
    let email: Option<String> = tx
        .query_row(
            "SELECT email FROM report_contacts WHERE report_id = ?1",
            [report_id],
            |row| row.get(0),
        )
        .optional()?;
    let Some(email) = email else {
        return Ok(());
    };
    let (_, token) = random_token()?;
    tx.execute(
        "INSERT INTO contact_tokens (token_hash, report_id) VALUES (?1, ?2)",
        params![sha256(token.as_bytes()).as_slice(), report_id],
    )?;
    let unsubscribe = urls.token_link(&format!("/unsubscribe/{token}"));
    let words = status_words(mail.status, mail.kind, mail.first_approval);
    let subject = format!(
        "[{}] Report #{} {} is {words}",
        mail.project_name,
        mail.number,
        crate::mail::quote_for_subject(mail.title)
    );
    let reason = mail
        .close_reason
        .map(|reason| format!("Reason:\n{}\n\n", crate::mail::quote_for_body(reason)))
        .unwrap_or_default();
    let body = format!(
        "Your report #{number} to the project {project} is now {words}:\n\
         \n\
         {title}\n\
         \n\
         {reason}See it here: {url}\n\
         \n\
         You get this mail because you verified your address when reporting. To get no\n\
         more mail about this report, open: {unsubscribe}\n",
        number = mail.number,
        project = crate::mail::quote_for_subject(mail.project_name),
        title = crate::mail::quote_for_body(mail.title),
        url = mail.report_url,
    );
    let id = enqueue(
        tx,
        wakeup,
        NewMail {
            kind: &STATUS,
            recipient: Recipient::Address(email),
            subject: &subject,
            body: &body,
            placeholder: false,
        },
        now,
    )
    .map_err(|error| match error {
        crate::mail::outbox::EnqueueError::Database(error) => SendError::Database(error),
        crate::mail::outbox::EnqueueError::InvalidRecipient => SendError::InvalidAddress,
    })?;
    tx.execute(
        "UPDATE outbox SET report_id = ?2, unsubscribe_url = ?3, secret_ref = ?4 WHERE id = ?1",
        params![
            id,
            report_id,
            unsubscribe,
            sha256(token.as_bytes()).as_slice()
        ],
    )?;
    Ok(())
}

/// Deletes the contact that `token` names and its unsent mail; `false` for an unknown
/// token (the same page either way).
pub fn unsubscribe(tx: &Transaction<'_>, token: &str) -> rusqlite::Result<bool> {
    let report_id: Option<i64> = tx
        .query_row(
            "DELETE FROM report_contacts
             WHERE report_id = (SELECT report_id FROM contact_tokens WHERE token_hash = ?1)
             RETURNING report_id",
            [sha256(token.as_bytes()).as_slice()],
            |row| row.get(0),
        )
        .optional()?;
    let Some(report_id) = report_id else {
        return Ok(false);
    };
    tx.execute(
        "DELETE FROM outbox WHERE report_id = ?1 AND outcome IS NULL",
        [report_id],
    )?;
    Ok(true)
}

/// Whether `token` names a contact now; read only.
pub fn token_known(conn: &rusqlite::Connection, token: &str) -> rusqlite::Result<bool> {
    conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM contact_tokens WHERE token_hash = ?1)",
        [sha256(token.as_bytes()).as_slice()],
        |row| row.get(0),
    )
}

/// Erases report `report_id`'s contact and every queued mail about the report or to its
/// address (a code mail not yet sent included); `false` when it had none.
pub fn erase(tx: &Transaction<'_>, report_id: i64) -> rusqlite::Result<bool> {
    let email: Option<String> = tx
        .query_row(
            "DELETE FROM report_contacts WHERE report_id = ?1 RETURNING email",
            [report_id],
            |row| row.get(0),
        )
        .optional()?;
    tx.execute("DELETE FROM outbox WHERE report_id = ?1", [report_id])?;
    if let Some(email) = &email {
        tx.execute("DELETE FROM outbox WHERE address = ?1", [email])?;
    }
    Ok(email.is_some())
}

/// Retention: contacts of reports done more than 30 days ago, and expired codes.
pub fn purge(tx: &Transaction<'_>, now: i64) -> rusqlite::Result<()> {
    tx.execute(
        "DELETE FROM report_contacts WHERE report_id IN (
             SELECT id FROM reports WHERE status IN ('fixed', 'closed', 'hidden', 'spam')
               AND status_changed_at <= ?1)",
        [now - CONTACT_KEPT],
    )?;
    tx.execute("DELETE FROM email_codes WHERE expires_at <= ?1", [now])?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_bind_project_expiry_and_key() {
        let keys = VerifyKeys::new().unwrap();
        let verified = Verified {
            project_id: 3,
            id: [7; ID_BYTES],
            expires_at: 1_000,
            email: "r@example.org".to_owned(),
        };
        let text = token(&keys, &verified);
        assert_eq!(read_token(&keys, &text, 3, 999), Some(verified));
        assert_eq!(read_token(&keys, &text, 4, 999), None);
        assert_eq!(read_token(&keys, &text, 3, 1_000), None);
        assert_eq!(read_token(&VerifyKeys::new().unwrap(), &text, 3, 999), None);
        let mut bytes = URL_SAFE_NO_PAD.decode(&text).unwrap();
        let last = bytes.len() - 40;
        bytes[last] ^= 1;
        assert_eq!(
            read_token(&keys, &URL_SAFE_NO_PAD.encode(bytes), 3, 999),
            None
        );
    }

    #[test]
    fn codes_are_six_digits_and_texts_are_quoted() {
        for _ in 0..100 {
            let code = new_code().unwrap();
            assert!(code.len() == 6 && code.bytes().all(|b| b.is_ascii_digit()));
        }
        assert_eq!(status_words("fixed", "feature", false), "implemented");
        assert_eq!(status_words("fixed", "bug", false), "fixed");
        assert_eq!(status_words("open", "bug", true), "approved and public");
        assert_eq!(status_words("open", "bug", false), "open again");
    }
}
