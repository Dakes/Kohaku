-- Schema 10 (change plus-one): "+1" votes and the most-wanted order.

-- voter_hash is an HMAC under a key that lives only in memory and changes daily (epoch);
-- rows of other epochs are deleted when it changes.
CREATE TABLE plus_ones (
    report_id INTEGER NOT NULL REFERENCES reports (id) ON DELETE CASCADE,
    voter_hash BLOB NOT NULL CHECK (length(voter_hash) = 32),
    epoch INTEGER NOT NULL,
    PRIMARY KEY (report_id, voter_hash)
) STRICT;

-- kind last, as in the other list indexes, so ?kind= filters inside the index.
CREATE INDEX reports_wanted ON reports (project_id, status, plus_one_count DESC, number DESC,
    kind);
