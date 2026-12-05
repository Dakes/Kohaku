//! Every public read of reports, notes and screenshots (moderation: Visibility; change
//! moderation D2, D6). The only module that names `public_reports`, `public_notes` and
//! `public_screenshots`, and the only one public routes read reports through; it hands
//! out [`PublicReport`], [`PublicNote`] and [`Shot`] alone.

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use rusqlite::{Connection, OptionalExtension, params};

use crate::screenshots::store::ID_BYTES;
pub use crate::screenshots::store::Shot;

/// Reports per list page.
pub const PAGE_SIZE: usize = 50;

/// A public list tab.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tab {
    Open,
    InProgress,
    Closed,
    Fixed,
}

impl Tab {
    pub const ALL: &'static [Tab] = &[Tab::Open, Tab::InProgress, Tab::Closed, Tab::Fixed];

    pub fn as_str(self) -> &'static str {
        match self {
            Tab::Open => "open",
            Tab::InProgress => "in_progress",
            Tab::Closed => "closed",
            Tab::Fixed => "fixed",
        }
    }

    /// `None` for anything but a public status, pending and spam included.
    pub fn parse(text: &str) -> Option<Tab> {
        Tab::ALL.iter().copied().find(|tab| tab.as_str() == text)
    }
}

/// A list order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sort {
    /// Each tab's own order: by number, or Fixed by when it was fixed.
    Newest,
    /// By "+1" count, then number, on the Open and In progress tabs (plus-one).
    Wanted,
}

/// A report as the public may see it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PublicReport {
    pub number: i64,
    pub kind: String,
    pub title: String,
    pub status: String,
    pub close_reason: Option<String>,
    /// `None` while the project has +1 off.
    pub plus_one_count: Option<i64>,
    pub created_at: i64,
    pub status_changed_at: i64,
}

/// A public note: no author.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PublicNote {
    pub body: String,
    pub created_at: i64,
}

/// A report's detail: the report, its Markdown body, its notes and screenshots, oldest
/// first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PublicDetail {
    pub report: PublicReport,
    pub body: String,
    pub notes: Vec<PublicNote>,
    pub screenshots: Vec<Shot>,
}

/// A page of a list and the cursor of the next, if any.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Page {
    pub items: Vec<PublicReport>,
    pub next: Option<String>,
}

/// A list position: the last row's key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cursor {
    Number(i64),
    Changed(i64, i64),
    /// A most-wanted position: count, then number.
    Wanted(i64, i64),
}

impl Cursor {
    fn encode(self) -> String {
        match self {
            Cursor::Number(number) => URL_SAFE_NO_PAD.encode(number.to_be_bytes()),
            Cursor::Changed(first, number) | Cursor::Wanted(first, number) => {
                URL_SAFE_NO_PAD.encode([first.to_be_bytes(), number.to_be_bytes()].concat())
            }
        }
    }

    /// The cursor of `tab` in `sort` in `text`; `None` for anything malformed.
    pub fn decode(tab: Tab, sort: Sort, text: &str) -> Option<Cursor> {
        if text.len() > 22 {
            return None;
        }
        let bytes = URL_SAFE_NO_PAD.decode(text).ok()?;
        let int = |range: std::ops::Range<usize>| -> Option<i64> {
            Some(i64::from_be_bytes(bytes.get(range)?.try_into().ok()?))
        };
        match (tab, sort, bytes.len()) {
            (Tab::Open | Tab::InProgress, Sort::Wanted, 16) => {
                Some(Cursor::Wanted(int(0..8)?, int(8..16)?))
            }
            (Tab::Fixed, Sort::Newest, 16) => Some(Cursor::Changed(int(0..8)?, int(8..16)?)),
            (Tab::Open | Tab::InProgress | Tab::Closed, Sort::Newest, 8) => {
                Some(Cursor::Number(int(0..8)?))
            }
            _ => None,
        }
    }
}

const COLUMNS: &str = "r.number, r.kind, r.title, r.status, r.close_reason,
    CASE WHEN p.plus_one_enabled THEN r.plus_one_count END, r.created_at, r.status_changed_at";

fn report_of(row: &rusqlite::Row<'_>) -> rusqlite::Result<PublicReport> {
    Ok(PublicReport {
        number: row.get(0)?,
        kind: row.get(1)?,
        title: row.get(2)?,
        status: row.get(3)?,
        close_reason: row.get(4)?,
        plus_one_count: row.get(5)?,
        created_at: row.get(6)?,
        status_changed_at: row.get(7)?,
    })
}

/// One page of `tab` in `sort` in project `project_id`, optionally of one kind, after
/// `cursor`. The caller allows [`Sort::Wanted`] only on Open and In progress of a project
/// with +1 on.
pub fn list(
    conn: &Connection,
    project_id: i64,
    tab: Tab,
    sort: Sort,
    kind: Option<&str>,
    cursor: Option<Cursor>,
) -> rusqlite::Result<Page> {
    let limit = i64::try_from(PAGE_SIZE + 1).expect("a small page size");
    let (order, after) = match (tab, sort) {
        (_, Sort::Wanted) => (
            "r.plus_one_count DESC, r.number DESC",
            "(?4 IS NULL OR (r.plus_one_count, r.number) < (?4, ?5))",
        ),
        (Tab::Fixed, Sort::Newest) => (
            "r.status_changed_at DESC, r.number DESC",
            "(?4 IS NULL OR (r.status_changed_at, r.number) < (?4, ?5))",
        ),
        _ => ("r.number DESC", "(?5 IS NULL OR r.number < ?5)"),
    };
    let (first, number) = match cursor {
        Some(Cursor::Changed(first, number) | Cursor::Wanted(first, number)) => {
            (Some(first), Some(number))
        }
        Some(Cursor::Number(number)) => (None, Some(number)),
        None => (None, None),
    };
    let mut items: Vec<PublicReport> = conn
        .prepare(&format!(
            "SELECT {COLUMNS} FROM public_reports r JOIN projects p ON p.id = r.project_id
             WHERE r.project_id = ?1 AND r.status = ?2 AND (?3 IS NULL OR r.kind = ?3)
               AND {after}
             ORDER BY {order} LIMIT ?6"
        ))?
        .query_map(
            params![project_id, tab.as_str(), kind, first, number, limit],
            report_of,
        )?
        .collect::<rusqlite::Result<_>>()?;
    let next = if items.len() > PAGE_SIZE {
        items.truncate(PAGE_SIZE);
        items.last().map(|last| {
            match (tab, sort) {
                // Callers sort by count only with +1 on, where every row has one.
                (_, Sort::Wanted) => Cursor::Wanted(last.plus_one_count.unwrap_or(0), last.number),
                (Tab::Fixed, Sort::Newest) => Cursor::Changed(last.status_changed_at, last.number),
                _ => Cursor::Number(last.number),
            }
            .encode()
        })
    } else {
        None
    };
    Ok(Page { items, next })
}

/// Public report `number` of the project with its notes; `None` for a private or
/// nonexistent one alike.
pub fn detail(
    conn: &Connection,
    project_id: i64,
    number: i64,
) -> rusqlite::Result<Option<PublicDetail>> {
    let found: Option<(i64, PublicReport, String)> = conn
        .query_row(
            &format!(
                "SELECT r.id, r.body, {COLUMNS} FROM public_reports r
                 JOIN projects p ON p.id = r.project_id
                 WHERE r.project_id = ?1 AND r.number = ?2"
            ),
            params![project_id, number],
            |row| {
                let report = PublicReport {
                    number: row.get(2)?,
                    kind: row.get(3)?,
                    title: row.get(4)?,
                    status: row.get(5)?,
                    close_reason: row.get(6)?,
                    plus_one_count: row.get(7)?,
                    created_at: row.get(8)?,
                    status_changed_at: row.get(9)?,
                };
                Ok((row.get(0)?, report, row.get(1)?))
            },
        )
        .optional()?;
    let Some((id, report, body)) = found else {
        return Ok(None);
    };
    let notes = conn
        .prepare("SELECT body, created_at FROM public_notes WHERE report_id = ?1 ORDER BY id")?
        .query_map([id], |row| {
            Ok(PublicNote {
                body: row.get(0)?,
                created_at: row.get(1)?,
            })
        })?
        .collect::<rusqlite::Result<_>>()?;
    let screenshots = conn
        .prepare(
            "SELECT public_id, width, height FROM public_screenshots
             WHERE report_id = ?1 ORDER BY id",
        )?
        .query_map([id], Shot::of)?
        .collect::<rusqlite::Result<_>>()?;
    Ok(Some(PublicDetail {
        report,
        body,
        notes,
        screenshots,
    }))
}

/// Screenshot `id` of public report `number`, as WebP; `None` for any other id, report
/// or project alike.
pub fn screenshot(
    conn: &Connection,
    project_id: i64,
    number: i64,
    id: &[u8; ID_BYTES],
) -> rusqlite::Result<Option<Vec<u8>>> {
    conn.query_row(
        "SELECT s.bytes FROM public_screenshots s JOIN public_reports r ON r.id = s.report_id
         WHERE r.project_id = ?1 AND r.number = ?2 AND s.public_id = ?3",
        params![project_id, number, id.as_slice()],
        |row| row.get(0),
    )
    .optional()
}

/// The id of report `number` if it takes "+1": public, open or in progress, in a project
/// with +1 on; `None` for any other report alike (plus-one: Counting).
pub fn votable(conn: &Connection, project_id: i64, number: i64) -> rusqlite::Result<Option<i64>> {
    conn.query_row(
        "SELECT r.id FROM public_reports r JOIN projects p ON p.id = r.project_id
         WHERE r.project_id = ?1 AND r.number = ?2 AND r.status IN ('open', 'in_progress')
           AND p.plus_one_enabled",
        params![project_id, number],
        |row| row.get(0),
    )
    .optional()
}

/// How many public reports each tab holds, optionally of one kind (report-board: Public
/// board): counted through the public view, so private reports never show.
pub fn counts(
    conn: &Connection,
    project_id: i64,
    kind: Option<&str>,
) -> rusqlite::Result<Vec<(Tab, i64)>> {
    let found: Vec<(String, i64)> = conn
        .prepare(
            "SELECT status, count(*) FROM public_reports
             WHERE project_id = ?1 AND (?2 IS NULL OR kind = ?2) GROUP BY status",
        )?
        .query_map(params![project_id, kind], |row| {
            Ok((row.get(0)?, row.get(1)?))
        })?
        .collect::<rusqlite::Result<_>>()?;
    Ok(Tab::ALL
        .iter()
        .map(|&tab| {
            let count = found
                .iter()
                .find(|(status, _)| status == tab.as_str())
                .map_or(0, |(_, n)| *n);
            (tab, count)
        })
        .collect())
}

/// Whether the project's pages tell bugs and feature requests apart: it takes feature
/// requests, or has a public one.
pub fn shows_kinds(conn: &Connection, project_id: i64) -> rusqlite::Result<bool> {
    conn.query_row(
        "SELECT (SELECT features_enabled FROM projects WHERE id = ?1)
             OR EXISTS (SELECT 1 FROM public_reports WHERE project_id = ?1 AND kind = 'feature')",
        [project_id],
        |row| row.get(0),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cursors_round_trip_and_reject_everything_else() {
        let number = Cursor::Number(120);
        assert_eq!(
            Cursor::decode(Tab::Open, Sort::Newest, &number.encode()),
            Some(number)
        );
        let changed = Cursor::Changed(1_800_000_000, 7);
        assert_eq!(
            Cursor::decode(Tab::Fixed, Sort::Newest, &changed.encode()),
            Some(changed)
        );
        assert_eq!(
            Cursor::decode(Tab::Fixed, Sort::Newest, &number.encode()),
            None
        );
        assert_eq!(
            Cursor::decode(Tab::Open, Sort::Newest, &changed.encode()),
            None
        );
        for bad in ["", "%00%ff", "AAAA", "AAAAAAAAAAA=", &"A".repeat(10_240)] {
            assert_eq!(
                Cursor::decode(Tab::Open, Sort::Newest, bad),
                None,
                "{bad:?}"
            );
        }
        let wanted = Cursor::Wanted(40, 5);
        assert_eq!(
            Cursor::decode(Tab::Open, Sort::Wanted, &wanted.encode()),
            Some(wanted)
        );
        assert_eq!(
            Cursor::decode(Tab::InProgress, Sort::Wanted, &wanted.encode()),
            Some(wanted)
        );
        assert_eq!(
            Cursor::decode(Tab::Fixed, Sort::Wanted, &wanted.encode()),
            None
        );
        assert_eq!(
            Cursor::decode(Tab::Closed, Sort::Wanted, &wanted.encode()),
            None
        );
        assert_eq!(
            Cursor::decode(Tab::Open, Sort::Wanted, &number.encode()),
            None
        );
        assert_eq!(Tab::parse("pending"), None);
        assert_eq!(Tab::parse("spam"), None);
        assert_eq!(Tab::parse("hidden"), None);
    }
}
