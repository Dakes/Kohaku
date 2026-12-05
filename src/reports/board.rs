//! Report priorities and the maintainer board's columns (report-board: Priority,
//! Maintainer board; change report-board D1, D2, D4). The priority is admin data: no public
//! view carries it.

use rusqlite::{Connection, OptionalExtension, Transaction, params};

use super::moderate::{ActionError, Status};
use crate::audit::{Action, Actor, Target, audit};

/// Cards a column shows; the 51st row only tells that more follow.
pub const COLUMN_MAX: usize = 50;

/// A report's priority, stored as 1–4 so it sorts, NULL for none.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Priority {
    None,
    Low,
    Medium,
    High,
    Urgent,
}

impl Priority {
    pub const ALL: [Priority; 5] = [
        Priority::None,
        Priority::Low,
        Priority::Medium,
        Priority::High,
        Priority::Urgent,
    ];

    /// The form value and CSS class name.
    pub fn as_str(self) -> &'static str {
        match self {
            Priority::None => "none",
            Priority::Low => "low",
            Priority::Medium => "medium",
            Priority::High => "high",
            Priority::Urgent => "urgent",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Priority::None => "No priority",
            Priority::Low => "Low",
            Priority::Medium => "Medium",
            Priority::High => "High",
            Priority::Urgent => "Urgent",
        }
    }

    /// Exactly one of the form values.
    pub fn parse(text: &str) -> Option<Priority> {
        Priority::ALL.into_iter().find(|p| p.as_str() == text)
    }

    pub fn is_none(self) -> bool {
        self == Priority::None
    }

    fn stored(self) -> Option<i64> {
        match self {
            Priority::None => None,
            Priority::Low => Some(1),
            Priority::Medium => Some(2),
            Priority::High => Some(3),
            Priority::Urgent => Some(4),
        }
    }

    /// From the column; the CHECK constraint allows nothing else.
    pub fn from_stored(value: Option<i64>) -> Priority {
        match value {
            Some(1) => Priority::Low,
            Some(2) => Priority::Medium,
            Some(3) => Priority::High,
            Some(4) => Priority::Urgent,
            _ => Priority::None,
        }
    }
}

/// Sets report `number`'s priority by one conditional write; an unchanged value writes and
/// records nothing.
pub fn set_priority(
    tx: &Transaction<'_>,
    project_id: i64,
    number: i64,
    priority: Priority,
    actor: Actor,
    now: i64,
) -> Result<(), ActionError> {
    let changed: Option<i64> = tx
        .query_row(
            "UPDATE reports SET priority = ?3
             WHERE project_id = ?1 AND number = ?2 AND priority IS NOT ?3
             RETURNING id",
            params![project_id, number, priority.stored()],
            |row| row.get(0),
        )
        .optional()?;
    match changed {
        Some(id) => Ok(audit(
            tx,
            actor,
            Action::ReportPriority,
            Target::Report(id),
            now,
        )?),
        None if super::moderate::find(tx, project_id, number)?.is_some() => Ok(()),
        None => Err(ActionError::NotFound),
    }
}

/// A card of the maintainer board.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ticket {
    pub number: i64,
    pub title: String,
    pub kind: String,
    pub priority: Priority,
    pub plus_one_count: i64,
    pub screenshots: i64,
    pub created_at: i64,
}

/// One column: its first cards and whether more follow.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Column {
    pub status: Status,
    pub tickets: Vec<Ticket>,
    pub more: bool,
}

/// The board's statuses, left to right.
pub const COLUMNS: [Status; 5] = [
    Status::Pending,
    Status::Open,
    Status::InProgress,
    Status::Fixed,
    Status::Closed,
];

/// The columns of project `project_id`, optionally of one kind: pending newest first,
/// open and in progress by priority (none last) then newest, fixed and closed by when
/// they got there.
pub fn columns(
    conn: &Connection,
    project_id: i64,
    kind: Option<&str>,
) -> rusqlite::Result<Vec<Column>> {
    let limit = i64::try_from(COLUMN_MAX + 1).expect("a small column");
    COLUMNS
        .into_iter()
        .map(|status| {
            let order = match status {
                Status::Open | Status::InProgress => "priority DESC, number DESC",
                Status::Fixed | Status::Closed => "status_changed_at DESC, number DESC",
                _ => "number DESC",
            };
            let mut tickets: Vec<Ticket> = conn
                .prepare(&format!(
                    "SELECT number, title, kind, priority, plus_one_count, created_at,
                         (SELECT count(*) FROM screenshots s WHERE s.report_id = r.id)
                     FROM reports r
                     WHERE project_id = ?1 AND status = ?2 AND (?3 IS NULL OR kind = ?3)
                     ORDER BY {order} LIMIT ?4"
                ))?
                .query_map(params![project_id, status.as_str(), kind, limit], |row| {
                    Ok(Ticket {
                        number: row.get(0)?,
                        title: row.get(1)?,
                        kind: row.get(2)?,
                        priority: Priority::from_stored(row.get(3)?),
                        plus_one_count: row.get(4)?,
                        created_at: row.get(5)?,
                        screenshots: row.get(6)?,
                    })
                })?
                .collect::<rusqlite::Result<_>>()?;
            let more = tickets.len() > COLUMN_MAX;
            tickets.truncate(COLUMN_MAX);
            Ok(Column {
                status,
                tickets,
                more,
            })
        })
        .collect()
}

/// How many reports of each status the project has, optionally of one kind.
pub fn counts(
    conn: &Connection,
    project_id: i64,
    kind: Option<&str>,
) -> rusqlite::Result<Vec<(Status, i64)>> {
    let found: Vec<(String, i64)> = conn
        .prepare(
            "SELECT status, count(*) FROM reports
             WHERE project_id = ?1 AND (?2 IS NULL OR kind = ?2) GROUP BY status",
        )?
        .query_map(params![project_id, kind], |row| {
            Ok((row.get(0)?, row.get(1)?))
        })?
        .collect::<rusqlite::Result<_>>()?;
    Ok(Status::ALL
        .iter()
        .map(|&status| {
            let count = found
                .iter()
                .find(|(s, _)| s == status.as_str())
                .map_or(0, |(_, n)| *n);
            (status, count)
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn priorities_round_trip_and_nothing_else_parses() {
        for priority in Priority::ALL {
            assert_eq!(Priority::parse(priority.as_str()), Some(priority));
            assert_eq!(Priority::from_stored(priority.stored()), priority);
        }
        for bad in ["", "URGENT", "critical", "urgent ", "4", "none\0"] {
            assert_eq!(Priority::parse(bad), None, "{bad:?}");
        }
    }
}
