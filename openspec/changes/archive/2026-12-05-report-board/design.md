# Design

## Decisions

**D1. Schema (migration 12).**

- **Column.** `reports.priority INTEGER CHECK (priority BETWEEN 1 AND 4)`, NULL meaning none, where 1 is Low, 2 Medium, 3 High and 4 Urgent.
- **Why integers.** They sort correctly with `ORDER BY priority DESC`, where SQLite puts NULLs last. They also keep the labels out of the schema, so renaming a label never needs a migration.
- **Index.** `reports_by_priority ON reports (project_id, status, priority DESC, number DESC, kind)` serves the admin board's Open and In progress columns, with `kind` last as in the other list indexes.
- **Other columns.** Pending uses `reports_by_number`, and Fixed and Closed use `reports_by_change`.
- **Views.** The public views do not select `priority`.

**D2. Setting the priority.**

- **Route.** `POST /admin/p/{slug}/r/{n}/priority` with `ProjectAccess<Moderate>`, the CSRF token, a 64 KiB body cap and no-store.
- **Parsing.** The form is parsed strictly, as the audit viewer's filter is: known names only, each field at most once.
- **Write.** `UPDATE reports SET priority = ?3 WHERE project_id = ?1 AND number = ?2 AND priority IS NOT ?3 RETURNING id`. It writes the audit entry only when a row is returned, and tells an unchanged value apart from a missing report with a second lookup in the same transaction.
- **Where it is set.** On the report page, a select and a Save button in the side column. On a card, a submenu.

**D3. The `back` field.** The approve, reject, status, reopen and priority routes accept `back=board|report`.

- `board` answers `303` to `/admin/p/{slug}`, keeping `kind`, which comes from the same form as a checked hidden field.
- `report` keeps today's target.
- It is parsed as an enum; anything else gets 400. This extends the existing routes rather than adding board-only copies of them.

**D4. Board queries.**

- **Per column.** One query for each column, `LIMIT 51`, where the 51st row only signals more.
- **Counts.** The column counts come from the `GROUP BY status` count query the tabs already run.
- **Card data.**
  - The admin card's screenshot count is a correlated `count(*)` on `screenshots_report`.
  - Public cards read `public_reports` only.
  - The +1 count is already a report column.

**D5. Moving cards in place.**

- **Menu.** Each card has a `<details>` menu of forms, one per allowed transition, each with `back=board`. It works with the keyboard, on touch screens and without JavaScript.
- **Drag and drop.** `static/board.js` adds HTML5 drag and drop for mouse users.
  - Columns and cards carry `data-status`. Each move in a card's menu carries the statuses it starts from (`data-from`) and the column it leads to (`data-column`), which the server computes from the same transition table the handlers enforce.
  - A drop on an allowed column, or a menu choice, moves the card in the DOM at once. The script then posts the card's matching form with `fetch(…, {redirect: "manual"})`, overriding `back` with `none`.
  - Only `204` is success. Anything else (409, 403, 400, a redirect such as an expired session's, or a network error) puts the card back in its column and shows an alert with a reload link.
  - Closed opens a `<dialog>` holding the close form with its reason field.
  - A card takes one change at a time. A form sent while the card's move is on its way is dropped, and the script clears the busy mark `ui.js` put on it, so the form works again.
  - **Motion.** A moved card, and the cards it pushes aside, glide from their old place to the new one in 200 ms (measured before and after the DOM change, animated with the Web Animations API, so no inline style); a rollback glides back. The column counts pulse once. While a card is dragged, the columns it may go to are outlined and the others fade. With reduced motion nothing animates.
  - **The card menu** is always shown, quiet until the card is pointed at: touch and keyboard users move cards with it.
- **Why `204` and not the `303`.** A redirect is also what an expired session produces, and `fetch` cannot tell one opaque redirect from another. A distinct success status keeps the check exact without a JSON API.
- **CSP.** The release CSP gains `connect-src 'self'`, and the `dev` policy becomes the same, so `DEV_CSP` and its separate test go away. This was the owner's decision on 2026-09-25.

**D6. Public board.**

- **Routing.** `{base}/` without `status` renders the board, and with `status` today's list. Both handlers share the parameter parser, which now knows which parameters each view allows.
- **Columns.** Each column is the first page of its tab: the same `public::list` query, with no cursor, plus the tab counts from one `GROUP BY status` over `public_reports`. With `sort=wanted`, Open and In progress order by count, as the list does. The board has no pages; "Show all N" leads to the tab.
- **Layout.** On narrow screens the columns scroll horizontally with scroll-snap, inside their own region, not the page.

**D7. Layout.**

- **Wide windows.** Five columns of at least 18rem fill 1440 px. Wider windows grow the columns, and narrower ones scroll the board region.
- **Column headers.** Headers stick to the top while a column scrolls.
- **Cards.** Cards use the ui-redesign `.card` component with the status colour as a left edge.

## Deviations from the design baseline

- **Section 8, Pages.** The "project report list" becomes a board, with the list kept behind `?status=`.
- **Section 6, Public reads.** The baseline says the CSP has no `connect-src`. The board's in-place moves add `connect-src 'self'` (D5). Public pages still never call the JSON API.
- **Section 11.** The dev CSP no longer differs from the release CSP.
- **Section 4.** Priority is a new report field. It is not public and appears in no public struct.

## Risks / Trade-offs

- [An in-place board drifts from the database while other maintainers work] → Every page load is fresh, and a refused move offers a reload.
- [Reports beyond 50 in a column are only in the list] → "Show all N" links to the paginated list. A board is for triage, not archives.
- [Two maintainers moving the same card] → The conditional status write decides. The loser sees the 409 with a link back, as on the report page.

## Decisions taken with the owner (2026-09-25)

1. **Priority is admin-only.**
2. **Moves update in place.** The release CSP gains `connect-src 'self'` (D5).
3. **Priority names:** None, Low, Medium, High and Urgent, stored as 1–4. The audit action is `report.priority`.
