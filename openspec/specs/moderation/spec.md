# moderation Specification

## Purpose

What maintainers do with reports and what the public sees: the status lifecycle, single and
bulk moderation, audited edits, notes, deletion, and the public lists, detail pages and read
API with their Fixed / Implemented section (design §4 Lifecycle and Visibility, §6 Public
reads, §8 Moderation and Pages).

## Requirements

### Requirement: Status transitions

Only these transitions SHALL exist, each done by a maintainer of the project or the admin:

- pending to open (approve) or spam (reject);
- open to in_progress, fixed or closed;
- in_progress to open, fixed or closed;
- fixed or closed to open (reopen);
- any status to hidden;
- hidden to open (unhide).

Any other transition SHALL be refused (409) without change.

#### Scenario: Stale or forged transitions

- **WHEN** two maintainers approve and reject the same pending report at once, and a forged form moves a `fixed` report to `in_progress`
- **THEN** exactly one of the first two takes effect, the other gets 409, and the forged transition gets 409 without change

### Requirement: Transition writes

Every transition SHALL be one conditional write on the report's current status, set the
status-change time, clear the source key when leaving `pending`, and record an audit entry in
the same transaction. Approving SHALL set the first-approval time; unhiding a report never
approved counts as its approval.

#### Scenario: Pending report hidden, then unhidden

- **WHEN** a maintainer hides a pending report and later unhides it
- **THEN** hiding clears its source key, unhiding sets its first-approval time, and each transition sets the status-change time and records one audit entry

### Requirement: Close reason

Closing SHALL require a reason of 1–200 Unicode scalar values, single line, shown publicly;
leaving `closed` clears it.

#### Scenario: Closing with and without a valid reason

- **WHEN** a maintainer closes an open report with an empty reason, a two-line reason and a reason of 201 Unicode scalar values, then with "Duplicate of #3", and later reopens it
- **THEN** the first three are refused and the report stays open; the fourth closes it with "Duplicate of #3" shown on its public page, and reopening clears the reason

### Requirement: Spam and hidden reports

Rejecting as spam SHALL delete the report's screenshots at once; spam reports SHALL be deleted
30 days after rejection. Hidden reports SHALL never be purged and SHALL NOT count toward
pending caps.

#### Scenario: Spam is purged

- **WHEN** a report is rejected as spam and 30 days pass
- **THEN** the report and everything stored for it are gone, and its number is not reused

### Requirement: Maintainer pages and actions

Under `/admin/p/{slug}/` (grant required, users-and-invites), a maintainer SHALL see the
project's board (report-board) at `/admin/p/{slug}` and the project's reports by status with
`?status=` (pending first, spam and hidden included), and open a report with its full body,
source grouping for pending reports ("N pending from this network", never the network itself)
and its notes. While a report is pending, its body and notes SHALL render with inert
links.

#### Scenario: Maintainer opens a pending report

- **WHEN** 4 pending reports came from one network and a maintainer opens one whose body and note contain links
- **THEN** the page shows the full body and the note with inert links and "4 pending from this network", and nothing on it reveals the network

### Requirement: Report actions

On a report, a maintainer SHALL be able to:

- approve, reject as spam, change status, close with a reason, reopen, hide and unhide;
- edit the title and body, change the kind between bug and feature (to feature only
  while the project accepts feature requests), and set the priority (report-board), each
  audited;
- add, edit and delete public notes (Markdown, at most 20 480 bytes), whose author is
  recorded only in the audit log.

#### Scenario: Kind and note limits

- **WHEN** a maintainer of a project that does not accept feature requests changes a bug's kind to feature, adds a note of 20 481 bytes and adds a note of 20 480 bytes
- **THEN** the first two are refused without change, and the third note is added with its author recorded only in its audit entry

### Requirement: Bulk rejection

A maintainer SHALL be able to reject selected pending reports, all pending reports from one
report's source, or all pending reports of the project, after a confirmation page stating the
count.

#### Scenario: Bulk reject by source

- **WHEN** 40 pending reports came from one network and 3 from others, and a maintainer confirms "reject all pending from this source" on one of the 40
- **THEN** those 40 become spam with one audit entry each, the other 3 stay pending, and no page shows the network

### Requirement: Permanent deletion

Only the admin SHALL delete a report permanently, which removes its notes, screenshots and
queued mail.

#### Scenario: Maintainer cannot hard-delete

- **WHEN** a maintainer posts a permanent deletion with a valid CSRF token
- **THEN** it gets 404 and the report remains

### Requirement: Action forms and lookups

Every action form SHALL carry the CSRF token; every lookup SHALL bind the project from the
guard and the report by its number within it, never by a global id.

#### Scenario: Maintainer reaches into another project

- **WHEN** a maintainer granted only project A posts an approval to `/admin/p/a/r/5` where 5 exists only in project B, and requests `/admin/p/b/r/5`
- **THEN** the approval gets 404 and changes nothing, and the page gets 404

### Requirement: Dashboard counts

`/admin` SHALL show per project the counts of pending, open and in-progress reports.

#### Scenario: Counts per project

- **WHEN** project A holds 2 pending, 3 open and 1 in-progress report, and a maintainer granted A opens `/admin`
- **THEN** A is shown with 2 pending, 3 open and 1 in progress

### Requirement: Visibility

Public means status `open`, `in_progress`, `fixed` or `closed`. Every public page, public API
response and public screenshot SHALL read reports and notes only through database views that
apply this rule. A pending, spam, hidden or nonexistent report SHALL get the same 404.

#### Scenario: Attacker probes private reports

- **WHEN** an attacker requests the page and API detail of a pending, a spam, a hidden and a nonexistent report number
- **THEN** all eight responses are 404 with identical bodies per route kind, and no list or count reveals them

### Requirement: Public fields

Every public page, public API response and public screenshot SHALL serialize only public
fields: number, kind, title, status, close reason, +1 count (null when the project has +1
off), creation and status-change times, the report's URL, and on detail the Markdown body,
its rendered HTML, the screenshot URLs and the notes (body, rendered HTML, time; no author).

#### Scenario: Detail with a note

- **WHEN** a client fetches the API detail of a public report with a note, in a project with +1 off
- **THEN** the response holds only the public fields, its +1 count is null, and the note carries its body, rendered HTML and time but no author

### Requirement: Public pages and read API

Relative to the project base:

- `GET /` SHALL show the public board (report-board);
- `GET /r/{n}` SHALL show the report with its rendered body and notes;
- `GET /api/v1/reports?status=…&kind=…&cursor=…` and `GET /api/v1/reports/{n}` SHALL return
  the public fields as JSON, with `Access-Control-Allow-Origin: *`.

Pages are `no-cache` (http-security).

#### Scenario: Another site reads the API

- **WHEN** a script on another origin fetches the API detail of public report 12
- **THEN** it gets the report's public fields as JSON with `Access-Control-Allow-Origin: *`

### Requirement: Public report lists

Relative to the project base, `GET /?status=…` SHALL list public reports with tabs Open, In
progress, Closed and Fixed (labelled "Fixed / Implemented" when the project accepts feature
requests or has any public feature request, else "Fixed"), 50 per page, titles only, each row
showing its number, status and, under the same condition, a visible kind label ("Bug" or
"Feature") styled distinctly. `?kind=bug|feature` SHALL filter the board and any tab.

#### Scenario: Project with one public feature request

- **WHEN** a project that does not accept feature requests has one public feature request, and a visitor opens `{base}/?status=fixed&kind=bug`
- **THEN** the Fixed tab reads "Fixed / Implemented", only bugs are listed, at most 50, and each row shows its number, status and kind label

### Requirement: Implemented label

A fixed report SHALL be labelled "Implemented" when it is a feature request, "Fixed" when a
bug; the stored status is `fixed` for both.

#### Scenario: Fixed feature request and fixed bug

- **WHEN** a feature request and a bug are both moved to fixed and shown publicly
- **THEN** the feature request is labelled "Implemented" and the bug "Fixed", while both are stored with status `fixed`

### Requirement: Public list pagination

Lists SHALL use keyset pagination with a base64url `cursor` of the last row's key: open, in
progress and closed by number descending; fixed by status-change time descending, then
number, or by `sort=wanted` as the plus-one capability defines. A malformed cursor or unknown
`status`, `kind` or `sort` value SHALL get 400.

#### Scenario: Paging while reports change

- **WHEN** a client pages through 120 open reports while 3 new reports are approved and 2 listed ones move to fixed
- **THEN** no report appears twice across the pages it fetched and no report that stayed open is skipped

#### Scenario: Attacker sends crafted list parameters

- **WHEN** an attacker requests `?cursor=%00%ff`, `?cursor=` plus 10 KiB of base64url, `?status=pending`, `?status=spam` and `?kind=secret`
- **THEN** each gets 400 and no private report is listed
