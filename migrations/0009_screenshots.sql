-- Schema 9 (change screenshots): re-encoded screenshots, and the public view of them.

-- `public_id` (16 random bytes) is the URL's id; `id` names a screenshot in the audit
-- log. The WebP bytes come last, so reading the other columns skips them.
CREATE TABLE screenshots (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    public_id BLOB NOT NULL UNIQUE CHECK (length(public_id) = 16),
    report_id INTEGER NOT NULL REFERENCES reports (id) ON DELETE CASCADE,
    width INTEGER NOT NULL CHECK (width BETWEEN 1 AND 2560),
    height INTEGER NOT NULL CHECK (height BETWEEN 1 AND 2560),
    size INTEGER NOT NULL CHECK (size >= 1),
    bytes BLOB NOT NULL CHECK (length(bytes) = size)
) STRICT;

CREATE INDEX screenshots_report ON screenshots (report_id);

CREATE VIEW public_screenshots AS
SELECT s.id, s.public_id, s.report_id, s.width, s.height, s.bytes
FROM screenshots s JOIN public_reports r ON r.id = s.report_id;
