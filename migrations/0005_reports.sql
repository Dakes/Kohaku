-- Schema 5 (change report-submission): reports. The table is final here, so later
-- changes (moderation, plus-one) need no rebuild.

-- AUTOINCREMENT: audit entries name report ids, which are never reused. source_key is
-- set only while pending.
CREATE TABLE reports (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    project_id INTEGER NOT NULL REFERENCES projects (id) ON DELETE CASCADE,
    number INTEGER NOT NULL CHECK (number >= 1),
    kind TEXT NOT NULL CHECK (kind IN ('bug', 'feature')),
    title TEXT NOT NULL CHECK (length(title) BETWEEN 1 AND 200),
    body TEXT NOT NULL CHECK (length(CAST(body AS BLOB)) <= 20480),
    status TEXT NOT NULL CHECK (status IN ('pending', 'open', 'in_progress', 'fixed',
        'closed', 'spam', 'hidden')),
    close_reason TEXT CHECK (close_reason IS NULL OR length(close_reason) BETWEEN 1 AND 200),
    plus_one_count INTEGER NOT NULL DEFAULT 0 CHECK (plus_one_count >= 0),
    source_key BLOB CHECK (source_key IS NULL OR length(source_key) = 32),
    approved_at INTEGER,
    status_changed_at INTEGER NOT NULL,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    UNIQUE (project_id, number),
    CHECK (status = 'pending' OR source_key IS NULL)
) STRICT;

CREATE INDEX reports_pending ON reports (project_id, status, source_key);
