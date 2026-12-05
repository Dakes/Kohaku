# Tasks

## 1. Priority

- [x] 1.1 Add migration 12 (D1): the `priority` column and `reports_by_priority`.
      Verify: the §12 migration test, and that `public_reports` does not expose the column.
- [x] 1.2 Add the priority route, parsing, audit action `report.priority` and the report-page control (D2).
      Add the route to the route matrix.
      Verify: "Attacker forges a priority", an unchanged value writes no audit entry, and "Priority stays private".

## 2. Maintainer board

- [x] 2.1 Add the board queries and the template for `/admin/p/{slug}` (D4, D7), keeping the lists under `?status=`.
      Verify: "Board of a busy project", "Attacker sends crafted board parameters", and that a maintainer of another project gets 404; `just shots`.
- [x] 2.2 Add `back=board|report` on the move and priority routes (D3), and the card menus.
      Verify: "Stale or forged move", and moves without JavaScript.
- [x] 2.3 Add `connect-src 'self'` to the release CSP, remove `DEV_CSP`, and add `back=none` → `204` (D5; http-security, distribution).
      Verify: the CSP scenario and dev live reload.
- [x] 2.4 Add `static/board.js` with drag and drop, in-place moves and the close dialog (D5).
      Verify: "Drag to In progress" and "Stale or forged move" in the Playwright run, the reason dialog, that disallowed columns refuse the drop, and the rollback after an expired session; `just shots`.

## 3. Public board

- [x] 3.1 Serve the public board at `{base}/` (D6), keeping the tabs under `?status=`.
      Verify: "Visitor opens the project", "Attacker looks for private reports on the board", "Most wanted" on the board, and moderation's crafted-parameter scenario; `just shots` at 1440 and 390 px.

## 4. Finish

- [x] 4.1 Update the README and `docs/api.md` (the API is unchanged; priority is not public).
      Run the final check: the before-finishing commands and a full `just shots` review.
