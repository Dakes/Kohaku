//! Reports: field rules, the source key, the pending caps and the one insert that
//! enforces them (report-submission; change report-submission D1, D2).

pub mod board;
pub mod moderate;
pub mod pages;
pub mod plus_one;
pub mod pow;
pub mod public;
pub mod submit;
pub mod verification;

use std::net::IpAddr;

use rusqlite::{Connection, OptionalExtension, Transaction, params};

use crate::db::migrate::DbFailure;
use crate::keys::{InstanceSecret, KEY_BYTES, Purpose};
use crate::limits::rate::{Prefix, mail_source};

/// Pending reports one source may have in one project.
pub const PENDING_PER_SOURCE: i64 = 5;

/// Pending reports one project may have.
pub const PENDING_PER_PROJECT: i64 = 500;

/// Longest title, in Unicode scalar values.
pub const TITLE_MAX: usize = 200;

/// Longest body, in bytes of UTF-8.
pub const BODY_MAX_BYTES: usize = 20_480;

/// A report's kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Bug,
    Feature,
}

impl Kind {
    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Bug => "bug",
            Kind::Feature => "feature",
        }
    }
}

/// A submission field.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Field {
    Title,
    Body,
    Kind,
    /// The verified-email token (reporter-verification).
    EmailToken,
}

impl Field {
    pub fn name(self) -> &'static str {
        match self {
            Field::Title => "title",
            Field::Body => "body",
            Field::Kind => "kind",
            Field::EmailToken => "email_token",
        }
    }
}

/// A refused field: which, and a sentence naming it. Never contains the value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Problem {
    pub field: Field,
    pub message: &'static str,
}

/// A submission's fields, validated.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewReport {
    pub kind: Kind,
    pub title: String,
    pub body: String,
}

/// The title with surrounding whitespace removed, if it follows the title rule.
pub fn parse_title(text: &str) -> Result<String, Problem> {
    let title = text.trim();
    let length = title.chars().count();
    if length == 0 || length > TITLE_MAX {
        return Err(Problem {
            field: Field::Title,
            message: "The title must be 1 to 200 characters long.",
        });
    }
    if !crate::text::is_single_line(title) {
        return Err(Problem {
            field: Field::Title,
            message: "The title must be one line without control or invisible characters.",
        });
    }
    Ok(title.to_owned())
}

/// The body with line endings as LF, if within the size rule; the Markdown checks come
/// separately, off the async threads.
pub fn parse_body(text: &str) -> Result<String, Problem> {
    let body = crate::text::normalize_line_endings(text);
    if body.len() > BODY_MAX_BYTES {
        return Err(Problem {
            field: Field::Body,
            message: "The description may have at most 20480 bytes.",
        });
    }
    Ok(body)
}

/// The kind: absent means a bug where only bugs are taken; where feature requests are
/// taken the form must choose (`required`).
pub fn parse_kind(
    text: Option<&str>,
    features_enabled: bool,
    required: bool,
) -> Result<Kind, Problem> {
    let refused = Problem {
        field: Field::Kind,
        message: if features_enabled {
            "Choose whether this is a bug report or a feature request."
        } else {
            "This project takes bug reports only."
        },
    };
    match text {
        None if required && features_enabled => Err(refused),
        None | Some("bug") => Ok(Kind::Bug),
        Some("feature") if features_enabled => Ok(Kind::Feature),
        Some(_) => Err(refused),
    }
}

/// The source key of `client`: its IPv4 /32 or IPv6 /48 under the instance secret, so a
/// copy of the database reveals no network.
pub fn source_key(secret: &InstanceSecret, client: IpAddr) -> [u8; KEY_BYTES] {
    let encoded: Vec<u8> = match mail_source(client) {
        Prefix::V4(bits) => [&[4u8][..], &bits.to_be_bytes()].concat(),
        Prefix::V6Slash48(bits) | Prefix::V6Slash64(bits) => {
            [&[6u8][..], &bits.to_be_bytes()].concat()
        }
    };
    secret.mac(Purpose::Source, &[&encoded])
}

/// Which pending cap refuses a submission.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cap {
    /// The source's 5 pending reports in the project: 429.
    Source,
    /// The project's 500 pending reports: the form closes, posts get 503.
    Project,
}

/// The cap that refuses a submission from `source` to `project_id` now, if any.
pub fn cap_reached(
    conn: &Connection,
    project_id: i64,
    source: &[u8; KEY_BYTES],
) -> rusqlite::Result<Option<Cap>> {
    let (from_source, total): (i64, i64) = conn.query_row(
        "SELECT
             (SELECT count(*) FROM reports
              WHERE project_id = ?1 AND status = 'pending' AND source_key = ?2),
             (SELECT count(*) FROM reports WHERE project_id = ?1 AND status = 'pending')",
        params![project_id, source.as_slice()],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    Ok(if total >= PENDING_PER_PROJECT {
        Some(Cap::Project)
    } else if from_source >= PENDING_PER_SOURCE {
        Some(Cap::Source)
    } else {
        None
    })
}

/// Whether the project has its 500 pending reports: the form closes.
pub fn project_full(conn: &Connection, project_id: i64) -> rusqlite::Result<bool> {
    conn.query_row(
        "SELECT count(*) >= ?2 FROM reports WHERE project_id = ?1 AND status = 'pending'",
        params![project_id, PENDING_PER_PROJECT],
        |row| row.get(0),
    )
}

/// Why an insert did not happen; either way nothing was written.
#[derive(Debug)]
pub enum InsertError {
    Capped(Cap),
    /// The project was deleted meanwhile.
    NoProject,
    Database(DbFailure),
}

impl From<rusqlite::Error> for InsertError {
    fn from(error: rusqlite::Error) -> InsertError {
        InsertError::Database(error.into())
    }
}

/// A new report's id and number.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Inserted {
    pub id: i64,
    pub number: i64,
}

/// Adds a vote row unless the voter has one for this report, and raises the count only
/// when it did (plus-one: Counting); the count after.
pub fn add_vote(
    tx: &Transaction<'_>,
    report_id: i64,
    voter: &[u8; KEY_BYTES],
    epoch: i64,
) -> rusqlite::Result<i64> {
    let added = tx.execute(
        "INSERT OR IGNORE INTO plus_ones (report_id, voter_hash, epoch) VALUES (?1, ?2, ?3)",
        params![report_id, voter.as_slice(), epoch],
    )?;
    let raise = if added == 1 { 1 } else { 0 };
    tx.query_row(
        "UPDATE reports SET plus_one_count = plus_one_count + ?2 WHERE id = ?1
         RETURNING plus_one_count",
        params![report_id, raise],
        |row| row.get(0),
    )
}

/// Takes the project's next number and inserts the pending report only while both caps
/// hold, decided by rows affected; an `Err` rolls the number back with the transaction.
pub fn insert(
    tx: &Transaction<'_>,
    project_id: i64,
    source: &[u8; KEY_BYTES],
    report: &NewReport,
    now: i64,
) -> Result<Inserted, InsertError> {
    let number: i64 = match tx.query_row(
        "UPDATE projects SET next_number = next_number + 1 WHERE id = ?1
         RETURNING next_number - 1",
        [project_id],
        |row| row.get(0),
    ) {
        Ok(number) => number,
        Err(rusqlite::Error::QueryReturnedNoRows) => return Err(InsertError::NoProject),
        Err(error) => return Err(error.into()),
    };
    let inserted: Option<i64> = tx
        .query_row(
            "INSERT INTO reports (project_id, number, kind, title, body, status, source_key,
             status_changed_at, created_at, updated_at)
         SELECT ?1, ?2, ?3, ?4, ?5, 'pending', ?6, ?7, ?7, ?7
         WHERE (SELECT count(*) FROM reports
                WHERE project_id = ?1 AND status = 'pending' AND source_key = ?6) < ?8
           AND (SELECT count(*) FROM reports
                WHERE project_id = ?1 AND status = 'pending') < ?9
         RETURNING id",
            params![
                project_id,
                number,
                report.kind.as_str(),
                report.title,
                report.body,
                source.as_slice(),
                now,
                PENDING_PER_SOURCE,
                PENDING_PER_PROJECT
            ],
            |row| row.get(0),
        )
        .optional()?;
    if let Some(id) = inserted {
        return Ok(Inserted { id, number });
    }
    let cap = cap_reached(tx, project_id, source)?.unwrap_or(Cap::Source);
    Err(InsertError::Capped(cap))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn title_rules() {
        assert_eq!(parse_title("  A crash  ").unwrap(), "A crash");
        assert!(parse_title(&"é".repeat(200)).is_ok());
        for bad in [
            String::new(),
            "   ".to_owned(),
            "é".repeat(201),
            "a\u{202E}b".to_owned(),
            "a\nb".to_owned(),
        ] {
            assert_eq!(
                parse_title(&bad).unwrap_err().field,
                Field::Title,
                "{bad:?}"
            );
        }
    }

    #[test]
    fn body_and_kind_rules() {
        assert_eq!(parse_body("a\r\nb").unwrap(), "a\nb");
        assert!(parse_body(&"x".repeat(20_480)).is_ok());
        assert!(parse_body(&"x".repeat(20_481)).is_err());
        assert_eq!(parse_kind(None, false, true), Ok(Kind::Bug));
        assert!(parse_kind(None, true, true).is_err());
        assert_eq!(parse_kind(None, true, false), Ok(Kind::Bug));
        assert_eq!(parse_kind(Some("feature"), true, true), Ok(Kind::Feature));
        assert!(parse_kind(Some("feature"), false, true).is_err());
        assert!(parse_kind(Some("Bug"), true, true).is_err());
    }

    #[test]
    fn source_keys_group_by_prefix() {
        use crate::test_support::{OTHER_TEST_SECRET, TEST_SECRET};
        let secret = InstanceSecret::from_base64(TEST_SECRET).unwrap();
        let key = |a: &str| source_key(&secret, a.parse().unwrap());
        assert_eq!(key("2001:db8:5:1::1"), key("2001:db8:5:ffff::2"));
        assert_ne!(key("2001:db8:5::1"), key("2001:db8:6::1"));
        assert_ne!(key("203.0.113.5"), key("203.0.113.6"));
        let other = InstanceSecret::from_base64(OTHER_TEST_SECRET).unwrap();
        assert_ne!(
            key("203.0.113.5"),
            source_key(&other, "203.0.113.5".parse().unwrap())
        );
    }
}
