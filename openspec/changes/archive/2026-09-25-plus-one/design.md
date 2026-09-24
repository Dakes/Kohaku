# Design

## Decisions

**D1. Schema (`migrations/0010_plus_one.sql`).** `plus_ones(report_id → reports CASCADE,
voter_hash BLOB, epoch INTEGER, PRIMARY KEY (report_id, voter_hash))`; index
`(project_id, status, plus_one_count DESC, number DESC)` on `reports` for the sort.

**D2. Vote write.** `INSERT OR IGNORE INTO plus_ones …` then, only if a row was inserted,
`UPDATE reports SET plus_one_count = plus_one_count + 1 WHERE id = :id AND status IN
('open','in_progress') RETURNING plus_one_count`, one transaction through the public view
lookup. The epoch key (`kohaku/plus-one`, §5 "+1 epoch key") is replaced by the scheduler
every 24 h and at startup, followed by `DELETE FROM plus_ones WHERE epoch <> :current`.

**D3. PoW.** Purpose `plus_one` with the report number in the challenge (report-submission
D3); a lighter difficulty constant, measured like `submit`.

**D4. Deviation.** Votes only on open and in-progress reports (§6 is silent): a count on a
fixed or closed report asks for nothing.

**D5. Implementation notes.** The epoch key is replaced first and the other epochs' rows
are then deleted in the writer's transaction; each vote computes its hash inside its own
writer transaction, so no vote is counted under a key whose rows were deleted, and a failed
delete leaves only rows no current hash matches. At startup the job only deletes (the key
made at startup is the first epoch's). `PLUS_ONE_DIFFICULTY` is 17 bits, a quarter of
`submit`'s work: extrapolated from its measurement, a median of 0.16 s and a p95 of 0.56 s
on the same throttled profile, not measured separately. `sort=wanted` is 400 on a project
with +1 off, as is any sort on Closed and Fixed, so counts never leak while hidden. The
challenge endpoint takes `report=n` only with `purpose=plus_one`, and `plus_one` only where
+1 is on; both vote routes answer the public 404 for a project with +1 off before reading
the body. The page solves its challenge only when "+1" is pressed (the submit form's
script, `data-solve="submit"`), so readers who do not vote spend nothing; a refused proof
of work (the page was open over 10 minutes) shows the page again with a fresh one.

## Risks / Trade-offs

- [One /56 may hold many households] → One count per network per day is the design's
  trade-off between abuse and fairness.
- [Wanted-sort paging can repeat or skip] → Stated in the spec; only this sort.
- [Networks larger than a /56] → Whoever holds an IPv6 /48 (tunnel brokers hand them out)
  or a 6to4 prefix counts up to 256 times per report per day, bounded by the /48 rate
  bucket (240 posts an hour across reports); every restart starts a new epoch. Counts are
  a signal, not a guarantee; a per-report rate cap stays under "Later".
