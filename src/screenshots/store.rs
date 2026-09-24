//! Screenshot rows: quotas, storing with the report, and the maintainer's view and
//! deletion (screenshots: Quotas, Serving screenshots). Public reads are in
//! `reports::public`.

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use rusqlite::{Connection, OptionalExtension, Transaction, params};

use super::Encoded;
use crate::audit::{Action, Actor, Target, audit};
use crate::keys::{RandomSourceError, random_bytes};

/// Bytes of a screenshot's URL id.
pub const ID_BYTES: usize = 16;

/// A screenshot id as its URL shows it: 22 characters of unpadded base64url.
pub fn encode_id(id: &[u8; ID_BYTES]) -> String {
    URL_SAFE_NO_PAD.encode(id)
}

/// The id of a URL segment; `None` for anything but [`encode_id`]'s exact output.
pub fn decode_id(text: &str) -> Option<[u8; ID_BYTES]> {
    if text.len() != 22 {
        return None;
    }
    let id: [u8; ID_BYTES] = URL_SAFE_NO_PAD.decode(text).ok()?.try_into().ok()?;
    // The last character carries 2 spare bits; only the canonical form names the id.
    (encode_id(&id) == text).then_some(id)
}

/// Which quota is full.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Quota {
    Project,
    Instance,
}

/// The full quota, if any, for `project_id`, given the quotas in MiB.
pub fn quota_full(
    conn: &Connection,
    project_id: i64,
    (project_mib, instance_mib): (u32, u32),
) -> rusqlite::Result<Option<Quota>> {
    Ok(if instance_full(conn, instance_mib)? {
        Some(Quota::Instance)
    } else if project_full(conn, project_id, project_mib)? {
        Some(Quota::Project)
    } else {
        None
    })
}

fn mib(n: u32) -> i64 {
    i64::from(n) * 1024 * 1024
}

/// Whether all screenshots together reach the instance quota.
pub fn instance_full(conn: &Connection, instance_mib: u32) -> rusqlite::Result<bool> {
    conn.query_row(
        "SELECT coalesce(sum(size), 0) >= ?1 FROM screenshots",
        [mib(instance_mib)],
        |row| row.get(0),
    )
}

/// Whether project `project_id`'s screenshots reach the project quota.
pub fn project_full(
    conn: &Connection,
    project_id: i64,
    project_mib: u32,
) -> rusqlite::Result<bool> {
    conn.query_row(
        "SELECT coalesce(sum(s.size), 0) >= ?2 FROM screenshots s
         JOIN reports r ON r.id = s.report_id WHERE r.project_id = ?1",
        params![project_id, mib(project_mib)],
        |row| row.get(0),
    )
}

/// Stores `images` with report `report_id`, in the report's transaction.
pub fn insert(tx: &Transaction<'_>, report_id: i64, images: &[Encoded]) -> Result<(), StoreError> {
    for image in images {
        let mut id = [0u8; ID_BYTES];
        random_bytes(&mut id)?;
        tx.execute(
            "INSERT INTO screenshots (public_id, report_id, width, height, size, bytes)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                id.as_slice(),
                report_id,
                image.width,
                image.height,
                i64::try_from(image.webp.len()).unwrap_or(i64::MAX),
                image.webp
            ],
        )?;
    }
    Ok(())
}

#[derive(Debug)]
pub enum StoreError {
    Random(RandomSourceError),
    Database(rusqlite::Error),
}

impl From<RandomSourceError> for StoreError {
    fn from(error: RandomSourceError) -> StoreError {
        StoreError::Random(error)
    }
}

impl From<rusqlite::Error> for StoreError {
    fn from(error: rusqlite::Error) -> StoreError {
        StoreError::Database(error)
    }
}

/// A stored screenshot as a page shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Shot {
    pub id: [u8; ID_BYTES],
    pub width: i64,
    pub height: i64,
}

impl Shot {
    pub fn of(row: &rusqlite::Row<'_>) -> rusqlite::Result<Shot> {
        let id: Vec<u8> = row.get(0)?;
        Ok(Shot {
            id: id.try_into().map_err(|_| rusqlite::Error::InvalidQuery)?,
            width: row.get(1)?,
            height: row.get(2)?,
        })
    }

    /// The id as the URL shows it.
    pub fn url_id(&self) -> String {
        encode_id(&self.id)
    }
}

/// A report's screenshots for its maintainers.
pub fn list(conn: &Connection, project_id: i64, number: i64) -> rusqlite::Result<Vec<Shot>> {
    conn.prepare(
        "SELECT s.public_id, s.width, s.height FROM screenshots s
         JOIN reports r ON r.id = s.report_id
         WHERE r.project_id = ?1 AND r.number = ?2 ORDER BY s.id",
    )?
    .query_map(params![project_id, number], Shot::of)?
    .collect()
}

/// One screenshot's bytes for its maintainers, bound to the project and report.
pub fn bytes(
    conn: &Connection,
    project_id: i64,
    number: i64,
    id: &[u8; ID_BYTES],
) -> rusqlite::Result<Option<Vec<u8>>> {
    conn.query_row(
        "SELECT s.bytes FROM screenshots s JOIN reports r ON r.id = s.report_id
         WHERE r.project_id = ?1 AND r.number = ?2 AND s.public_id = ?3",
        params![project_id, number, id.as_slice()],
        |row| row.get(0),
    )
    .optional()
}

/// Deletes one screenshot of report `number`, audited; `false` when there is none.
pub fn delete(
    tx: &Transaction<'_>,
    project_id: i64,
    number: i64,
    id: &[u8; ID_BYTES],
    actor: Actor,
    now: i64,
) -> rusqlite::Result<bool> {
    let row: Option<i64> = tx
        .query_row(
            "DELETE FROM screenshots WHERE public_id = ?3 AND report_id = (
                 SELECT id FROM reports WHERE project_id = ?1 AND number = ?2)
             RETURNING id",
            params![project_id, number, id.as_slice()],
            |row| row.get(0),
        )
        .optional()?;
    let Some(row) = row else {
        return Ok(false);
    };
    audit(
        tx,
        actor,
        Action::ScreenshotDelete,
        Target::Screenshot(row),
        now,
    )?;
    Ok(true)
}

/// Deletes every screenshot of report `report_id` (rejected as spam).
pub fn delete_all(tx: &Transaction<'_>, report_id: i64) -> rusqlite::Result<()> {
    tx.execute("DELETE FROM screenshots WHERE report_id = ?1", [report_id])
        .map(drop)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_round_trip_only_in_canonical_form() {
        let id = [0xa5u8; ID_BYTES];
        let text = encode_id(&id);
        assert_eq!(text.len(), 22);
        assert_eq!(decode_id(&text), Some(id));
        // "…pQ" ends in 4 spare zero bits; "…pR" names the same bytes non-canonically.
        assert!(text.ends_with("pQ"));
        let altered = format!("{}R", &text[..21]);
        assert_eq!(decode_id(&altered), None);
        for bad in [
            "",
            "AAAA",
            &"A".repeat(23),
            "AAAAAAAAAAAAAAAAAAAAA=",
            "AAAAAAAAAAAAAAAAAAAA+/",
        ] {
            assert_eq!(decode_id(bad), None, "{bad:?}");
        }
    }
}
