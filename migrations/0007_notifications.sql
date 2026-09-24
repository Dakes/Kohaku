-- Schema 7 (change notifications): "reports waiting" mail opt-outs, when each was last
-- sent, the outbox rows' project (deleting a project deletes its unsent mail), and a
-- revision so a mail updated while being sent is sent again.

CREATE TABLE notify_optouts (
    user_id INTEGER NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    project_id INTEGER NOT NULL REFERENCES projects (id) ON DELETE CASCADE,
    PRIMARY KEY (user_id, project_id)
) STRICT;

CREATE TABLE notify_sent (
    user_id INTEGER NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    project_id INTEGER NOT NULL REFERENCES projects (id) ON DELETE CASCADE,
    last_sent_at INTEGER NOT NULL,
    PRIMARY KEY (user_id, project_id)
) STRICT;

CREATE INDEX notify_optouts_project ON notify_optouts (project_id);
CREATE INDEX notify_sent_project ON notify_sent (project_id);

ALTER TABLE outbox ADD COLUMN project_id INTEGER REFERENCES projects (id) ON DELETE CASCADE;

CREATE INDEX outbox_project ON outbox (project_id);

-- Bumped by every update of an unsent row; `attempted_revision` is the one an attempt sent.
ALTER TABLE outbox ADD COLUMN revision INTEGER NOT NULL DEFAULT 0;
ALTER TABLE outbox ADD COLUMN attempted_revision INTEGER;
