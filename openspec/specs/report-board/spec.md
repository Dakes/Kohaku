# report-board Specification

## Purpose
Two board views of a project's reports, plus report priorities:

- a maintainer board with cards grouped in status columns, where cards move between columns through the allowed transitions;
- a read-only public board;
- priorities that maintainers set and that order their board.

## Requirements

### Requirement: Priority

Every report SHALL have a priority: none, Low, Medium, High or Urgent. A new report has none.

A maintainer of the project or the admin SHALL set it with `POST /admin/p/{slug}/r/{n}/priority`. The request carries the CSRF token and `priority`, one of `none`, `low`, `medium`, `high` and `urgent`. The priority can be set whatever the report's status. It SHALL be one conditional write that leaves the status and status-change time untouched. When the value changes, the same transaction SHALL record one `report.priority` audit entry. Setting the current value SHALL change nothing and record nothing.

Any other value, a missing or repeated field, a report of another project or a nonexistent report SHALL change nothing. The value errors get 400 and the report errors get 404.

The priority SHALL appear only on admin pages. No public page, public API response or public view SHALL contain it or reveal it through ordering.

#### Scenario: Attacker forges a priority

- **WHEN** a maintainer granted only project A posts priority `urgent` for report 5 of project B, and forged forms send `priority=critical`, `priority=URGENT`, two `priority` fields, or no CSRF token for a report of A
- **THEN** the first gets 404, the forged forms get 400 or the CSRF refusal, no priority changes and no audit entry is written

#### Scenario: Priority stays private

- **WHEN** open report 7 has priority Urgent and report 8 has none, and a visitor requests the public board, the Open tab, `/r/7` and `/api/v1/reports?status=open`
- **THEN** no response contains the priority, and 7 and 8 are ordered by number as without priorities

### Requirement: Maintainer board

`GET /admin/p/{slug}` SHALL show the project's board with the columns Pending, Open, In progress, Fixed and Closed, each headed by its label and its number of reports.

Order within the columns:

- Pending: by number, newest first.
- Open and In progress: by priority, Urgent first and none last, then by number, newest first.
- Fixed and Closed: by status-change time, newest first, then by number.

Each column SHALL show at most 50 cards. When it holds more, a "Show all N" link SHALL lead to the list of that status (`?status=`) with the same kind filter, which the lists also accept. Spam and hidden reports SHALL NOT be on the board; links to their lists SHALL be, with their counts.

A card SHALL show:

- the number and title (clamped to two lines), linking to the report page;
- the kind badge and the priority (when set);
- the +1 count (when the project has +1 on and the count is above 0);
- the number of screenshots (when above 0);
- the report's age.

`?kind=bug|feature` SHALL filter every column and every count. Any other parameter, or any other value, SHALL get 400.

#### Scenario: Board of a busy project

- **WHEN** a project has 3 pending, 120 open (one Urgent, one High, the rest without priority), 2 in-progress, 400 fixed and 7 closed reports, and a maintainer opens its board
- **THEN** the Open column starts with the Urgent report, then the High one, then the rest newest first, and shows 50 cards and "Show all 120"; Fixed shows the 50 most recently fixed and "Show all 400"

#### Scenario: Attacker sends crafted board parameters

- **WHEN** a maintainer's browser requests the board with `?kind=secret`, `?kind=bug&kind=feature`, `?cursor=x`, `?status=` and `?kind=bug&before=5`
- **THEN** each gets 400 and nothing of another project is shown

### Requirement: Moving cards

Every card on the maintainer board SHALL offer, in a menu, exactly the transitions moderation's "Status transitions" allows from its status:

- approve and reject as spam for pending cards;
- reopen for fixed and closed ones;
- the other allowed moves between Open, In progress, Fixed and Closed.

Each SHALL submit the same POST, with CSRF token, as the report page's buttons, plus a `back` field:

- `back=board` makes the success answer a `303` to the board with the same `kind` filter; the menu uses it without JavaScript;
- `back=none` makes the success answer `204` with no body; the board's script uses it.

A move to Closed SHALL first ask for the public reason in a dialog.

With JavaScript, a move SHALL update the board in place:

- the script posts the card's form with `fetch`;
- on `204` the card stays in its new column and both column counts change;
- on any other answer the card SHALL return to its column and an alert SHALL state that the move was refused, with a link that reloads the board. A redirect (for example an expired session) and a `409` count as refused.

With a mouse, a card SHALL also be dragged onto a column that is an allowed target, which submits that move. Other columns SHALL not accept the drop. The menu SHALL work with the keyboard and without JavaScript.

`back` SHALL accept only `board`, `none` and `report`; its absence means `report`. Any other value SHALL get 400 without change. Without JavaScript, a refused or stale move (409) SHALL show the refusal with a link back to the board.

#### Scenario: Drag to In progress

- **WHEN** a maintainer drags open report 12 onto In progress
- **THEN** report 12 is `in_progress`, one `report.status` entry is recorded, the answer is `204`, and the card sits in In progress without a page load

#### Scenario: Stale or forged move

- **WHEN** a second maintainer drags report 12 to Fixed after the first moved it to Closed, and a forged form posts `back=https://evil.example`
- **THEN** the drag gets 409, changes nothing, and its card returns to Open with an alert offering a reload; the forged form gets 400 without change

### Requirement: Public board

`GET {base}/` SHALL show the columns:

- Open, In progress and Closed, ordered by number, newest first;
- Fixed, labelled as the Fixed tab is (moderation), ordered by status-change time, newest first.

Each column SHALL show the first page of its tab's list (moderation: Public pages and read API), so the board and the tabs never disagree.

Each column SHALL be headed by its label and its number of reports, show at most 50 cards, and link "Show all N" to the tab of its status.

A card SHALL show:

- the number and title, linking to the report page;
- the kind label (under the condition the lists use);
- the +1 count (when +1 is on);
- "Implemented" in the Fixed column for a feature request.

`?kind=` SHALL filter every column. `sort=wanted` SHALL order Open and In progress by count, as the plus-one capability defines, and is allowed only while +1 is on. Any other parameter or value SHALL get 400.

The board SHALL read only through the public views, show only public reports, and be `no-cache` (http-security).

#### Scenario: Visitor opens the project

- **WHEN** a visitor opens `{base}/` of a project with 4 open reports, one fixed feature request and 60 closed reports
- **THEN** the board shows 4 cards in Open, the feature request labelled "Implemented" in Fixed, and 50 cards plus "Show all 60" in Closed

#### Scenario: Attacker looks for private reports on the board

- **WHEN** a project has pending, spam and hidden reports, and an attacker requests `{base}/`, `{base}/?kind=bug`, `{base}/?sort=wanted` with +1 off and `{base}/?cursor=AAAA`
- **THEN** the first two show only public reports, and the counts in the column headers include no private one; the last two get 400
