# Spec Delta

## MODIFIED Requirements

### Requirement: Showing counts and most wanted

When `plus_one_enabled` is on, list rows, board cards and detail pages SHALL show each report's count and
the report page SHALL offer the "+1" button on open and in-progress reports; when off,
neither appears and the API's count is null. The Open and In progress tabs, the public board's
Open and In progress columns and their API lists SHALL accept `sort=wanted`, ordering by count descending, then number descending, with
a keyset cursor of both; because counts change while paging, a report may then appear on two
pages or be skipped, which only this sort permits.

#### Scenario: Most wanted

- **WHEN** open reports 3, 5 and 9 have counts 12, 40 and 12 and a client requests the Open tab with `sort=wanted`
- **THEN** the order is 5, 9, 3
