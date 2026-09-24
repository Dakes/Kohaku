-- Schema 6 (change moderation): public notes, and the views that define "public".

CREATE TABLE report_notes (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    report_id INTEGER NOT NULL REFERENCES reports (id) ON DELETE CASCADE,
    body TEXT NOT NULL CHECK (length(CAST(body AS BLOB)) BETWEEN 1 AND 20480),
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
) STRICT;

CREATE INDEX report_notes_report ON report_notes (report_id);

-- The list orders (public and admin): by number, and Fixed by status-change time; kind
-- last, so an unfiltered list reads the index in order. The last serves the kind labels.
CREATE INDEX reports_by_number ON reports (project_id, status, number DESC, kind);
CREATE INDEX reports_by_change ON reports (project_id, status, status_changed_at DESC,
    number DESC, kind);
CREATE INDEX reports_by_kind ON reports (project_id, kind, status);

-- The one definition of "public" (moderation: Visibility): every public read goes through
-- these views, which carry only public columns.
CREATE VIEW public_reports AS
SELECT id, project_id, number, kind, title, body, status, close_reason, plus_one_count,
    created_at, status_changed_at
FROM reports
WHERE status IN ('open', 'in_progress', 'fixed', 'closed');

CREATE VIEW public_notes AS
SELECT n.id, n.report_id, n.body, n.created_at
FROM report_notes n JOIN public_reports r ON r.id = n.report_id;
