-- Schema 12 (change report-board): a priority maintainers set, and the board's order.

-- 1 low, 2 medium, 3 high, 4 urgent; NULL none, which sorts last by priority DESC. The
-- labels live in the code. Not in public_reports: the priority never reaches the public.
ALTER TABLE reports ADD COLUMN priority INTEGER CHECK (priority BETWEEN 1 AND 4);

-- The Open and In progress columns of the maintainer board; kind last, as in the other
-- list indexes, so ?kind= filters inside the index.
CREATE INDEX reports_by_priority ON reports (project_id, status, priority DESC, number DESC,
    kind);
