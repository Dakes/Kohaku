# Design

## Context

Builds on `report-submission` (the insert), `users-and-invites` (grants, disable) and the
outbox. Design §9 Maintainers is the source.

## Decisions

**D1. Schema (`migrations/0007_notifications.sql`).** `notify_optouts(user_id → users
CASCADE, project_id → projects CASCADE, PRIMARY KEY (user_id, project_id))`;
`notify_sent(user_id, project_id, last_sent_at, PRIMARY KEY (…))` with both cascades;
`ALTER TABLE outbox ADD COLUMN project_id INTEGER REFERENCES projects ON DELETE CASCADE`
(foundation D31.4).

**D2. Coalescing.** In the submission's transaction, for each recipient: `UPDATE outbox SET
body = :body WHERE kind = 'notify_reports_waiting' AND user_id = :u AND project_id = :p AND
unsent`; if no row changed, `INSERT` one with `next_attempt = max(now, last_sent_at + 600)`.
The worker sets `notify_sent.last_sent_at` in the transaction that records the row as sent.
Recipient selection is one query (admin ∪ granted maintainers, enabled, with a password,
not opted out).

**D4. Removal means giving up.** Opting out, a revoked grant and disabling give the unsent
rows up through mail-outbox's one give-up function, which marks them `given_up` (they hold
no token); retention deletes them. They are never sent, which is what "deleted unsent"
guards.

**D3. Opt-out deviation.** §4 put the switch in `project_members.notify`; the admin has no
grant rows, so opt-outs are their own table (owner requirement: the admin gets mail).

## Risks / Trade-offs

- [The count in a delayed mail is at most as old as the last submission] → It is updated by
  every submission until sent.
- [Updating an unsent row's body races with the worker] → Each update bumps the row's
  `revision`; the attempt records the revision it sent (`attempted_revision`, set by `pick`).
  When the row is recorded as sent with a newer revision, the `sent` hook queues a copy with
  the new count 10 minutes on, so no report goes unannounced.

## Migration Plan

Migration 7 adds two tables and an outbox column. Rollback before a release: revert.
