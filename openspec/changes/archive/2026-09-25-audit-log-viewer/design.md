# Design

## Context

Design §8 lists the audit log page for the admin; `audit_log` exists since `foundation`
with ids only and a one-year retention. This change only reads it.

## Decisions

**D1. One query, keyset on the id.** Newest first, 51 rows fetched for 50 shown, the cursor
the last id shown and always bound (`i64::MAX` on the first page), so SQLite starts each
page at the cursor through the primary key. Filters are bound parameters from fixed lists
(known action identifiers and target types) or decimal ids.

**D2. Names at render time.** Actor and target accounts show their current email, target
projects their current slug, in parentheses; a record that no longer exists reads
"no longer exists", which no email or slug can be. Nothing looked up is stored.

**D3. No index for filters.** `audit_log` keeps only its primary key: a filter matching
few entries reads the whole table, about 70 ms per million entries measured. The page is
admin-only and rate limited, and a year of entries is far below that for this kind of
instance; an index would cost every audited write instead.

## Risks / Trade-offs

- [Slow rare filters on a very busy instance] → Measured bound above; indexes can follow
  with a migration if a deployment needs them.
