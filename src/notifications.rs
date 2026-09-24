//! "Reports waiting" mail to the admin and maintainers, coalesced per recipient and
//! project, and per-project opt-outs (notifications; change notifications D2, D3).

use rusqlite::{Connection, Transaction, params};

use crate::audit::{Action, Actor, Target, audit};
use crate::mail::outbox::{
    EnqueueError, KINDS, MailKind, NewMail, Priority, Recipient, Wakeup, enqueue, give_up,
};
use crate::routing::urls::Urls;

/// At most one "reports waiting" mail per recipient and project in this time.
pub const COALESCE_SECONDS: i64 = 10 * 60;

/// Given up 24 hours after queuing, like other mail.
const LIFETIME: i64 = 24 * 60 * 60;

pub static REPORTS_WAITING: MailKind = MailKind {
    name: "notify_reports_waiting",
    priority: Priority::Normal,
    token: false,
    lifetime: LIFETIME,
    give_up: None,
    sent: Some(record_sent),
};

/// Remembers when the recipient last got this project's mail, for the 10-minute spacing.
/// A report that arrived while the mail was being sent updated the row too late for this
/// attempt: a copy with the new count is queued for 10 minutes on.
fn record_sent(tx: &Transaction<'_>, outbox_id: i64, at: i64) -> rusqlite::Result<()> {
    tx.execute(
        "INSERT INTO notify_sent (user_id, project_id, last_sent_at)
         SELECT user_id, project_id, ?2 FROM outbox
         WHERE id = ?1 AND user_id IS NOT NULL AND project_id IS NOT NULL
         ON CONFLICT (user_id, project_id) DO UPDATE SET last_sent_at = excluded.last_sent_at",
        params![outbox_id, at],
    )?;
    tx.execute(
        "INSERT INTO outbox (kind, user_id, subject, body, priority, token, placeholder,
             next_attempt_at, queued_at, expires_at, project_id)
         SELECT kind, user_id, subject, body, priority, token, placeholder,
             ?2 + ?3, ?2, ?2 + ?4, project_id
         FROM outbox
         WHERE id = ?1 AND user_id IS NOT NULL AND revision != coalesce(attempted_revision, -1)",
        params![outbox_id, at, COALESCE_SECONDS, LIFETIME],
    )
    .map(drop)
}

/// The mail's subject and body: fixed text, the admin-set project name (quoted), the
/// pending count and the main-host link. Nothing a reporter wrote.
pub fn text(name: &str, pending: i64, link: &str) -> (String, String) {
    let subject = format!(
        "Reports waiting for review in {}",
        crate::mail::quote_for_subject(name)
    );
    let reports = if pending == 1 { "report" } else { "reports" };
    let body = format!(
        "{pending} {reports} in the project \"{name}\" wait for review.\n\
         \n\
         Review them here: {link}\n\
         \n\
         You get this mail at most every {minutes} minutes per project. To stop it for\n\
         this project, switch it off on your account page.\n",
        minutes = COALESCE_SECONDS / 60
    );
    (subject, body)
}

/// The accounts that get project `project_id`'s mail: the admin and the granted
/// maintainers, enabled, with a password, not opted out.
fn recipients(conn: &Connection, project_id: i64) -> rusqlite::Result<Vec<i64>> {
    conn.prepare(
        "SELECT u.id FROM users u
         WHERE u.disabled = 0 AND u.password_hash IS NOT NULL
           AND (u.role = 'admin' OR EXISTS (SELECT 1 FROM project_members m
                WHERE m.user_id = u.id AND m.project_id = ?1))
           AND NOT EXISTS (SELECT 1 FROM notify_optouts o
                WHERE o.user_id = u.id AND o.project_id = ?1)
         ORDER BY u.id",
    )?
    .query_map([project_id], |row| row.get(0))?
    .collect()
}

/// After a pending report was added (in the same transaction): each recipient has one
/// unsent mail for the project with the current count, due no earlier than 10 minutes
/// after the last one sent to them for it.
pub fn reports_waiting(
    tx: &Transaction<'_>,
    wakeup: &Wakeup,
    urls: &Urls,
    project_id: i64,
    now: i64,
) -> Result<(), EnqueueError> {
    let (name, slug, pending): (String, String, i64) = tx.query_row(
        "SELECT name, slug, (SELECT count(*) FROM reports
             WHERE project_id = projects.id AND status = 'pending')
         FROM projects WHERE id = ?1",
        [project_id],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    )?;
    let link = urls.main(&format!("/admin/p/{slug}?status=pending"));
    let (subject, body) = text(&name, pending, &link);
    for user_id in recipients(tx, project_id)? {
        let updated = tx.execute(
            "UPDATE outbox SET subject = ?4, body = ?5, revision = revision + 1
             WHERE kind = ?1 AND user_id = ?2 AND project_id = ?3 AND outcome IS NULL",
            params![
                REPORTS_WAITING.name,
                user_id,
                project_id,
                crate::mail::subject(&subject),
                body
            ],
        )?;
        if updated > 0 {
            continue;
        }
        let id = enqueue(
            tx,
            wakeup,
            NewMail {
                kind: &REPORTS_WAITING,
                recipient: Recipient::User(user_id),
                subject: &subject,
                body: &body,
                placeholder: false,
            },
            now,
        )?;
        tx.execute(
            "UPDATE outbox SET project_id = ?2,
                 next_attempt_at = max(?3, coalesce((SELECT last_sent_at + ?4 FROM notify_sent
                     WHERE user_id = ?5 AND project_id = ?2), 0))
             WHERE id = ?1",
            params![id, project_id, now, COALESCE_SECONDS, user_id],
        )?;
    }
    Ok(())
}

/// Gives up `user_id`'s unsent mail about `project_id` (opt-out, revoked grant).
pub fn drop_unsent(tx: &Transaction<'_>, user_id: i64, project_id: i64) -> rusqlite::Result<()> {
    let ids: Vec<i64> = tx
        .prepare(
            "SELECT id FROM outbox
             WHERE user_id = ?1 AND project_id = ?2 AND outcome IS NULL",
        )?
        .query_map(params![user_id, project_id], |row| row.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    for id in ids {
        give_up(tx, KINDS, id)?;
    }
    Ok(())
}

/// A project on the account page: whether its mail is on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Switch {
    pub project_id: i64,
    pub name: String,
    pub on: bool,
}

/// The projects `user_id` may get mail for, by slug, each with its switch.
pub fn switches(conn: &Connection, user_id: i64) -> rusqlite::Result<Vec<Switch>> {
    conn.prepare(
        "SELECT p.id, p.name, NOT EXISTS (SELECT 1 FROM notify_optouts o
                 WHERE o.user_id = ?1 AND o.project_id = p.id)
         FROM projects p
         WHERE (SELECT role FROM users WHERE id = ?1) = 'admin'
            OR EXISTS (SELECT 1 FROM project_members m WHERE m.user_id = ?1 AND m.project_id = p.id)
         ORDER BY p.slug",
    )?
    .query_map([user_id], |row| {
        Ok(Switch {
            project_id: row.get(0)?,
            name: row.get(1)?,
            on: row.get(2)?,
        })
    })?
    .collect()
}

/// Sets `user_id`'s switches to `on` (project ids) among the projects they may get mail
/// for; each change is audited, and switching off drops unsent mail. Returns how many
/// changed.
pub fn set_switches(
    tx: &Transaction<'_>,
    user_id: i64,
    on: &[i64],
    actor: Actor,
    now: i64,
) -> rusqlite::Result<usize> {
    let mut changed = 0;
    for switch in switches(tx, user_id)? {
        let want = on.contains(&switch.project_id);
        if want == switch.on {
            continue;
        }
        if want {
            tx.execute(
                "DELETE FROM notify_optouts WHERE user_id = ?1 AND project_id = ?2",
                params![user_id, switch.project_id],
            )?;
        } else {
            tx.execute(
                "INSERT INTO notify_optouts (user_id, project_id) VALUES (?1, ?2)",
                params![user_id, switch.project_id],
            )?;
            drop_unsent(tx, user_id, switch.project_id)?;
        }
        audit(tx, actor, Action::UserNotify, Target::User(user_id), now)?;
        changed += 1;
    }
    Ok(changed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_mail_holds_only_fixed_text_name_count_and_link() {
        let (subject, body) = text(
            "Demo",
            3,
            "https://kohaku.example.org/admin/p/demo?status=pending",
        );
        assert_eq!(subject, "Reports waiting for review in \"Demo\"");
        assert!(body.starts_with("3 reports in the project \"Demo\" wait for review."));
        assert!(body.contains("\n\nReview them here: https://kohaku.example.org/admin/p/demo"));
        assert!(text("Demo", 1, "x").1.starts_with("1 report in"));
    }
}
