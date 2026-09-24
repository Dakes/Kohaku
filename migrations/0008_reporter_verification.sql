-- Schema 8 (change reporter-verification): email codes, reporter contacts with their
-- unsubscribe tokens, and the outbox rows' report and unsubscribe link.

-- Only MACs under a per-boot key: a restart makes every code useless, as intended.
CREATE TABLE email_codes (
    verification_id BLOB PRIMARY KEY CHECK (length(verification_id) = 16),
    project_id INTEGER NOT NULL REFERENCES projects (id) ON DELETE CASCADE,
    email_mac BLOB NOT NULL CHECK (length(email_mac) = 32),
    code_mac BLOB NOT NULL CHECK (length(code_mac) = 32),
    attempts INTEGER NOT NULL DEFAULT 0 CHECK (attempts BETWEEN 0 AND 5),
    expires_at INTEGER NOT NULL
) STRICT;

CREATE INDEX email_codes_expiry ON email_codes (expires_at);

-- The one place a reporter's address is stored, while it serves them.
CREATE TABLE report_contacts (
    report_id INTEGER PRIMARY KEY REFERENCES reports (id) ON DELETE CASCADE,
    email TEXT NOT NULL CHECK (length(email) BETWEEN 3 AND 254)
) STRICT;

-- One token per status mail, each stored as SHA-256; any unsubscribes.
CREATE TABLE contact_tokens (
    token_hash BLOB PRIMARY KEY CHECK (length(token_hash) = 32),
    report_id INTEGER NOT NULL REFERENCES report_contacts (report_id) ON DELETE CASCADE
) STRICT;

CREATE INDEX contact_tokens_report ON contact_tokens (report_id);

ALTER TABLE outbox ADD COLUMN report_id INTEGER REFERENCES reports (id) ON DELETE CASCADE;
ALTER TABLE outbox ADD COLUMN unsubscribe_url TEXT CHECK (length(unsubscribe_url) <= 512);
-- What a token-bearing reporter mail carries, so giving it up stops that secret: the
-- verification id of a code mail, the unsubscribe token hash of a status mail.
ALTER TABLE outbox ADD COLUMN secret_ref BLOB;

CREATE INDEX outbox_report ON outbox (report_id);
