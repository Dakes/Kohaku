//! What maintainers do to reports: status transitions, edits, kind changes, notes, bulk
//! rejection and permanent deletion (moderation: Status transitions, Maintainer pages and
//! actions; change moderation D3, D4). Every function binds the project id the access
//! guard found and the report's number within it, and runs in the caller's transaction.

use rusqlite::{Connection, OptionalExtension, Transaction, params};

use super::{Kind, Problem};
use crate::audit::{Action, Actor, Target, audit};
use crate::mail::outbox::Wakeup;
use crate::routing::urls::Urls;

/// What a transition needs to mail the reporter.
#[derive(Clone)]
pub struct Mailing {
    pub wakeup: Wakeup,
    pub urls: Urls,
}

/// Spam is deleted this long after its rejection.
pub const SPAM_KEPT: i64 = 30 * 24 * 60 * 60;

/// Reports one bulk action rejects at most; the page says when more remain.
pub const BULK_MAX: i64 = 1000;

/// Longest close reason, in Unicode scalar values.
pub const CLOSE_REASON_MAX: usize = 200;

/// A report's status.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Pending,
    Open,
    InProgress,
    Fixed,
    Closed,
    Spam,
    Hidden,
}

impl Status {
    pub const ALL: &'static [Status] = &[
        Status::Pending,
        Status::Open,
        Status::InProgress,
        Status::Fixed,
        Status::Closed,
        Status::Spam,
        Status::Hidden,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Status::Pending => "pending",
            Status::Open => "open",
            Status::InProgress => "in_progress",
            Status::Fixed => "fixed",
            Status::Closed => "closed",
            Status::Spam => "spam",
            Status::Hidden => "hidden",
        }
    }

    pub fn parse(text: &str) -> Option<Status> {
        Status::ALL.iter().copied().find(|s| s.as_str() == text)
    }

    /// Whether anyone may read a report in this status (moderation: Visibility).
    pub fn is_public(self) -> bool {
        matches!(
            self,
            Status::Open | Status::InProgress | Status::Fixed | Status::Closed
        )
    }

    /// The name shown on admin pages.
    pub fn label(self) -> &'static str {
        match self {
            Status::Pending => "Pending",
            Status::Open => "Open",
            Status::InProgress => "In progress",
            Status::Fixed => "Fixed",
            Status::Closed => "Closed",
            Status::Spam => "Spam",
            Status::Hidden => "Hidden",
        }
    }
}

/// Every transition of the table (moderation: Status transitions).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Transition {
    Approve,
    Reject,
    /// To open, in_progress, fixed or closed (with its reason).
    Move(Status, Option<String>),
    Hide,
    Unhide,
}

impl Transition {
    /// The statuses it may start from: the board offers exactly these moves.
    pub fn allowed_from(&self) -> &'static [Status] {
        self.rule().0
    }

    /// The statuses it may start from, and the one it ends in.
    fn rule(&self) -> (&'static [Status], Status) {
        use Status::*;
        match self {
            Transition::Approve => (&[Pending], Open),
            Transition::Reject => (&[Pending], Spam),
            Transition::Move(Open, _) => (&[InProgress, Fixed, Closed], Open),
            Transition::Move(InProgress, _) => (&[Open], InProgress),
            Transition::Move(Fixed, _) | Transition::Move(Closed, _) => {
                (&[Open, InProgress], self.target())
            }
            Transition::Move(_, _) => (&[], Pending),
            Transition::Hide => (&[Pending, Open, InProgress, Fixed, Closed, Spam], Hidden),
            Transition::Unhide => (&[Hidden], Open),
        }
    }

    fn target(&self) -> Status {
        match self {
            Transition::Move(to, _) => *to,
            _ => self.rule().1,
        }
    }
}

/// A close reason as entered, trimmed, if it follows the rule.
pub fn parse_close_reason(text: &str) -> Result<String, &'static str> {
    let reason = text.trim();
    let length = reason.chars().count();
    if length == 0 || length > CLOSE_REASON_MAX {
        return Err("A close reason of 1 to 200 characters is required.");
    }
    if !crate::text::is_single_line(reason) {
        return Err("The close reason must be one line without control or invisible characters.");
    }
    Ok(reason.to_owned())
}

/// Why an action did not happen; nothing changed.
#[derive(Debug)]
pub enum ActionError {
    /// No such report (or note) in the project: 404.
    NotFound,
    /// Not allowed from the report's current status: 409.
    Conflict,
    Invalid(&'static str),
    /// The reporter's status mail could not be queued (random source, stored address):
    /// the transition rolls back.
    MailFailed,
    Database(rusqlite::Error),
}

impl From<rusqlite::Error> for ActionError {
    fn from(error: rusqlite::Error) -> ActionError {
        ActionError::Database(error)
    }
}

/// The id and status of report `number` in `project_id`.
pub fn find(
    conn: &Connection,
    project_id: i64,
    number: i64,
) -> rusqlite::Result<Option<(i64, Status)>> {
    conn.query_row(
        "SELECT id, status FROM reports WHERE project_id = ?1 AND number = ?2",
        params![project_id, number],
        |row| {
            let status: String = row.get(1)?;
            Ok((
                row.get(0)?,
                Status::parse(&status).expect("a stored status"),
            ))
        },
    )
    .optional()
}

/// Runs `transition` on report `number` by one conditional write on its current status,
/// with its audit entry.
pub fn transition(
    tx: &Transaction<'_>,
    mailing: &Mailing,
    project_id: i64,
    number: i64,
    transition: &Transition,
    actor: Actor,
    now: i64,
) -> Result<(), ActionError> {
    let (from, to) = transition.rule();
    if from.is_empty() {
        return Err(ActionError::Conflict);
    }
    let reason = match transition {
        Transition::Move(Status::Closed, reason) => match reason {
            Some(reason) => Some(reason.as_str()),
            None => return Err(ActionError::Invalid("A close reason is required.")),
        },
        _ => None,
    };
    let allowed: Vec<&str> = from.iter().map(|s| s.as_str()).collect();
    // Read before the write: RETURNING would see the new approval time.
    let never_approved: bool = tx
        .query_row(
            "SELECT approved_at IS NULL FROM reports WHERE project_id = ?1 AND number = ?2",
            params![project_id, number],
            |row| row.get(0),
        )
        .optional()?
        .unwrap_or(false);
    // The statuses a report may be in, bound as one comma-separated parameter.
    let changed: Option<i64> = tx
        .query_row(
            "UPDATE reports SET status = ?3, status_changed_at = ?4, source_key = NULL,
                 close_reason = ?5,
                 approved_at = CASE WHEN ?3 = 'open' AND approved_at IS NULL THEN ?4
                     ELSE approved_at END,
                 updated_at = ?4
             WHERE project_id = ?1 AND number = ?2
               AND instr(',' || ?6 || ',', ',' || status || ',') > 0
             RETURNING id",
            params![
                project_id,
                number,
                to.as_str(),
                now,
                reason,
                allowed.join(",")
            ],
            |row| row.get(0),
        )
        .optional()?;
    let Some(id) = changed else {
        return Err(match find(tx, project_id, number)? {
            Some(_) => ActionError::Conflict,
            None => ActionError::NotFound,
        });
    };
    let action = match transition {
        Transition::Approve => Action::ReportApprove,
        Transition::Reject => Action::ReportReject,
        // Unhiding a report never approved counts as its approval.
        Transition::Unhide if never_approved => Action::ReportApprove,
        _ => Action::ReportStatus,
    };
    audit(tx, actor, action, Target::Report(id), now)?;
    if to == Status::Spam {
        crate::screenshots::store::delete_all(tx, id)?;
    }
    if matches!(
        to,
        Status::Open | Status::InProgress | Status::Fixed | Status::Closed
    ) {
        status_mail(tx, mailing, id, to == Status::Open && never_approved, now)?;
    }
    Ok(())
}

/// The reporter's mail about report `id`'s new status, if they left an address.
fn status_mail(
    tx: &Transaction<'_>,
    mailing: &Mailing,
    id: i64,
    first_approval: bool,
    now: i64,
) -> Result<(), ActionError> {
    let found = tx
        .query_row(
            "SELECT p.name, p.slug, p.public_host, r.number, r.title, r.status, r.kind,
                 r.close_reason
             FROM reports r JOIN projects p ON p.id = r.project_id
             WHERE r.id = ?1 AND EXISTS (SELECT 1 FROM report_contacts WHERE report_id = r.id)",
            [id],
            |row| {
                Ok(Reported {
                    project_name: row.get(0)?,
                    slug: row.get(1)?,
                    host: row.get(2)?,
                    number: row.get(3)?,
                    title: row.get(4)?,
                    status: row.get(5)?,
                    kind: row.get(6)?,
                    close_reason: row.get(7)?,
                })
            },
        )
        .optional()?;
    let Some(r) = found else {
        return Ok(());
    };
    let url = match &r.host {
        Some(host) => format!("{}/r/{}", Urls::project_origin(host), r.number),
        None => mailing.urls.main(&format!("/p/{}/r/{}", r.slug, r.number)),
    };
    let mail = crate::verify::StatusMail {
        project_name: &r.project_name,
        number: r.number,
        title: &r.title,
        status: &r.status,
        first_approval,
        kind: &r.kind,
        close_reason: r.close_reason.as_deref(),
        report_url: &url,
    };
    crate::verify::queue_status_mail(tx, &mailing.wakeup, &mailing.urls, id, &mail, now).map_err(
        |error| match error {
            crate::verify::SendError::Database(error) => ActionError::Database(error),
            crate::verify::SendError::InvalidAddress | crate::verify::SendError::Random(_) => {
                ActionError::MailFailed
            }
        },
    )
}

/// A report as its status mail needs it.
struct Reported {
    project_name: String,
    slug: String,
    host: Option<String>,
    number: i64,
    title: String,
    status: String,
    kind: String,
    close_reason: Option<String>,
}

/// Replaces title and body; records `report.edit` only when either changed.
pub fn edit(
    tx: &Transaction<'_>,
    project_id: i64,
    number: i64,
    title: &str,
    body: &str,
    actor: Actor,
    now: i64,
) -> Result<bool, ActionError> {
    let (id, _) = find(tx, project_id, number)?.ok_or(ActionError::NotFound)?;
    let changed = tx.execute(
        "UPDATE reports SET title = ?2, body = ?3, updated_at = ?4
         WHERE id = ?1 AND (title != ?2 OR body != ?3)",
        params![id, title, body, now],
    )? == 1;
    if changed {
        audit(tx, actor, Action::ReportEdit, Target::Report(id), now)?;
    }
    Ok(changed)
}

/// Sets the kind; `feature` only while the project accepts feature requests.
pub fn change_kind(
    tx: &Transaction<'_>,
    project_id: i64,
    number: i64,
    kind: Kind,
    actor: Actor,
    now: i64,
) -> Result<bool, ActionError> {
    let (id, _) = find(tx, project_id, number)?.ok_or(ActionError::NotFound)?;
    if kind == Kind::Feature {
        let accepts: bool = tx.query_row(
            "SELECT features_enabled FROM projects WHERE id = ?1",
            [project_id],
            |row| row.get(0),
        )?;
        if !accepts {
            return Err(ActionError::Invalid(
                "This project takes bug reports only: turn on feature requests first.",
            ));
        }
    }
    let changed = tx.execute(
        "UPDATE reports SET kind = ?2, updated_at = ?3 WHERE id = ?1 AND kind != ?2",
        params![id, kind.as_str(), now],
    )? == 1;
    if changed {
        audit(tx, actor, Action::ReportKind, Target::Report(id), now)?;
    }
    Ok(changed)
}

/// A note's body as entered, if it follows the body rule: 1 to 20 480 bytes.
pub fn parse_note(text: &str) -> Result<String, Problem> {
    let body = super::parse_body(text)?;
    if body.trim().is_empty() {
        return Err(Problem {
            field: super::Field::Body,
            message: "The note is empty.",
        });
    }
    Ok(body)
}

/// Adds a public note to report `number`; returns its id.
pub fn add_note(
    tx: &Transaction<'_>,
    project_id: i64,
    number: i64,
    body: &str,
    actor: Actor,
    now: i64,
) -> Result<i64, ActionError> {
    let (report_id, _) = find(tx, project_id, number)?.ok_or(ActionError::NotFound)?;
    let id: i64 = tx.query_row(
        "INSERT INTO report_notes (report_id, body, created_at, updated_at)
         VALUES (?1, ?2, ?3, ?3) RETURNING id",
        params![report_id, body, now],
        |row| row.get(0),
    )?;
    audit(tx, actor, Action::NoteCreate, Target::Note(id), now)?;
    Ok(id)
}

/// The id of note `note_id` if it belongs to report `number` of the project.
fn bound_note(
    tx: &Transaction<'_>,
    project_id: i64,
    number: i64,
    note_id: i64,
) -> rusqlite::Result<Option<i64>> {
    tx.query_row(
        "SELECT n.id FROM report_notes n JOIN reports r ON r.id = n.report_id
         WHERE n.id = ?3 AND r.project_id = ?1 AND r.number = ?2",
        params![project_id, number, note_id],
        |row| row.get(0),
    )
    .optional()
}

/// Replaces a note's body; records `note.edit` only when it changed.
pub fn edit_note(
    tx: &Transaction<'_>,
    project_id: i64,
    number: i64,
    note_id: i64,
    body: &str,
    actor: Actor,
    now: i64,
) -> Result<bool, ActionError> {
    let id = bound_note(tx, project_id, number, note_id)?.ok_or(ActionError::NotFound)?;
    let changed = tx.execute(
        "UPDATE report_notes SET body = ?2, updated_at = ?3 WHERE id = ?1 AND body != ?2",
        params![id, body, now],
    )? == 1;
    if changed {
        audit(tx, actor, Action::NoteEdit, Target::Note(id), now)?;
    }
    Ok(changed)
}

pub fn delete_note(
    tx: &Transaction<'_>,
    project_id: i64,
    number: i64,
    note_id: i64,
    actor: Actor,
    now: i64,
) -> Result<(), ActionError> {
    let id = bound_note(tx, project_id, number, note_id)?.ok_or(ActionError::NotFound)?;
    tx.execute("DELETE FROM report_notes WHERE id = ?1", [id])?;
    audit(tx, actor, Action::NoteDelete, Target::Note(id), now)?;
    Ok(())
}

/// Deletes report `number` for good, with everything stored for it (cascades).
pub fn delete(
    tx: &Transaction<'_>,
    project_id: i64,
    number: i64,
    actor: Actor,
    now: i64,
) -> Result<(), ActionError> {
    let id: Option<i64> = tx
        .query_row(
            "DELETE FROM reports WHERE project_id = ?1 AND number = ?2 RETURNING id",
            params![project_id, number],
            |row| row.get(0),
        )
        .optional()?;
    let id = id.ok_or(ActionError::NotFound)?;
    audit(tx, actor, Action::ReportDelete, Target::Report(id), now)?;
    Ok(())
}

/// Which pending reports a bulk rejection covers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Selection {
    /// These numbers, where pending.
    Numbers(Vec<i64>),
    /// Every pending report with the same source as this one.
    SourceOf(i64),
    /// Every pending report of the project.
    All,
}

/// Rows a selection matches, and the SQL condition with its parameters.
fn selection_filter(selection: &Selection) -> (String, Vec<rusqlite::types::Value>) {
    match selection {
        Selection::Numbers(numbers) => {
            let list = numbers
                .iter()
                .map(i64::to_string)
                .collect::<Vec<_>>()
                .join(",");
            // Numbers are integers the handler parsed, so the list is only digits and commas.
            (
                "AND instr(',' || ?2 || ',', ',' || number || ',') > 0".to_owned(),
                vec![list.into()],
            )
        }
        Selection::SourceOf(number) => (
            "AND source_key IS NOT NULL AND source_key = (SELECT source_key FROM reports
                 WHERE project_id = ?1 AND number = ?2 AND status = 'pending')"
                .to_owned(),
            vec![(*number).into()],
        ),
        Selection::All => (String::new(), Vec::new()),
    }
}

/// How many pending reports a selection matches now.
pub fn count_selection(
    conn: &Connection,
    project_id: i64,
    selection: &Selection,
) -> rusqlite::Result<i64> {
    let (condition, extra) = selection_filter(selection);
    let mut values: Vec<rusqlite::types::Value> = vec![project_id.into()];
    values.extend(extra);
    conn.query_row(
        &format!(
            "SELECT count(*) FROM reports WHERE project_id = ?1 AND status = 'pending' {condition}"
        ),
        rusqlite::params_from_iter(values),
        |row| row.get(0),
    )
}

/// Rejects up to [`BULK_MAX`] of the matching pending reports as spam, one audit entry
/// each; returns how many.
pub fn reject_selection(
    tx: &Transaction<'_>,
    mailing: &Mailing,
    project_id: i64,
    selection: &Selection,
    actor: Actor,
    now: i64,
) -> Result<usize, ActionError> {
    let (condition, extra) = selection_filter(selection);
    let mut values: Vec<rusqlite::types::Value> = vec![project_id.into()];
    values.extend(extra);
    let limit_index = values.len() + 1;
    values.push(BULK_MAX.into());
    let numbers: Vec<i64> = tx
        .prepare(&format!(
            "SELECT number FROM reports WHERE project_id = ?1 AND status = 'pending' {condition}
             ORDER BY number LIMIT ?{limit_index}"
        ))?
        .query_map(rusqlite::params_from_iter(values), |row| row.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    for &number in &numbers {
        transition(
            tx,
            mailing,
            project_id,
            number,
            &Transition::Reject,
            actor,
            now,
        )?;
    }
    Ok(numbers.len())
}

/// Pending reports sharing report `number`'s source, the report itself included; 0 when
/// it is not pending.
pub fn pending_from_same_source(
    conn: &Connection,
    project_id: i64,
    number: i64,
) -> rusqlite::Result<i64> {
    count_selection(conn, project_id, &Selection::SourceOf(number))
}

/// Deletes spam rejected more than [`SPAM_KEPT`] ago (retention).
pub fn purge_spam(tx: &Transaction<'_>, now: i64) -> rusqlite::Result<usize> {
    tx.execute(
        "DELETE FROM reports WHERE status = 'spam' AND status_changed_at <= ?1",
        [now - SPAM_KEPT],
    )
}

/// Pending, open and in-progress counts of a project.
pub fn counts(conn: &Connection, project_id: i64) -> rusqlite::Result<(i64, i64, i64)> {
    conn.query_row(
        "SELECT
             count(*) FILTER (WHERE status = 'pending'),
             count(*) FILTER (WHERE status = 'open'),
             count(*) FILTER (WHERE status = 'in_progress')
         FROM reports WHERE project_id = ?1",
        [project_id],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_transition_table() {
        use Status::*;
        let allowed = |t: &Transition| {
            let (from, to) = t.rule();
            (from.to_vec(), to)
        };
        assert_eq!(allowed(&Transition::Approve), (vec![Pending], Open));
        assert_eq!(allowed(&Transition::Reject), (vec![Pending], Spam));
        assert_eq!(
            allowed(&Transition::Move(Open, None)),
            (vec![InProgress, Fixed, Closed], Open)
        );
        assert_eq!(
            allowed(&Transition::Move(InProgress, None)),
            (vec![Open], InProgress)
        );
        assert_eq!(
            allowed(&Transition::Move(Fixed, None)),
            (vec![Open, InProgress], Fixed)
        );
        assert_eq!(
            allowed(&Transition::Move(Closed, None)),
            (vec![Open, InProgress], Closed)
        );
        for invalid in [Pending, Spam, Hidden] {
            assert!(allowed(&Transition::Move(invalid, None)).0.is_empty());
        }
        assert_eq!(allowed(&Transition::Hide).0.len(), 6);
        assert_eq!(allowed(&Transition::Unhide), (vec![Hidden], Open));
    }

    #[test]
    fn close_reasons() {
        assert_eq!(
            parse_close_reason(" Duplicate of #3 ").unwrap(),
            "Duplicate of #3"
        );
        assert!(parse_close_reason("").is_err());
        assert!(parse_close_reason(&"x".repeat(201)).is_err());
        assert!(parse_close_reason("a\nb").is_err());
    }
}
