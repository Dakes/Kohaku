# Proposal

## Why

The owner wants a proper agile board (2026-09-25): cards with the title, a bug or feature badge and more, grouped by status. A project's public page should open on the board instead of a plain list. Maintainers also need a priority on reports to decide what comes next.

## What Changes

- **Priority.** A report priority (none, Low, Medium, High, Urgent) that maintainers set from the report page or a board card. It is audited as `report.priority` and visible only on admin pages.
- **Maintainer board.** `/admin/p/{slug}` becomes a board with the columns Pending, Open, In progress, Fixed and Closed.
  - Cards show the number, title, kind, priority, +1 count, screenshot count and age.
  - Moves use a card menu or drag and drop. With JavaScript, the board updates in place: the card's form is posted with `fetch` and `back=none`, which answers `204`. Without JavaScript, the menu posts normally with `back=board`. Closing asks for its reason in a dialog.
  - The status lists stay reachable under `?status=`, as today.
- **Public board.** `{base}/` becomes a read-only board with the columns Open, In progress, Fixed / Implemented and Closed. The tabs stay under `?status=`.
- **Limits.** Each column shows at most 50 cards, with "Show all N" linking to its full list.

## Capabilities

### New Capabilities

- `report-board`: priority, the maintainer board, moving cards and the public board.

### Modified Capabilities

- `moderation`: the board is the default admin and public project view; setting the priority.
- `audit-log`: the `report.priority` action.
- `http-security`: the release CSP gains `connect-src 'self'`, so the board can post moves with `fetch`.
- `distribution`: the `dev` build's CSP equals the release CSP.
- `plus-one`: counts on board cards; `sort=wanted` on the public board.

## Non-goals

- Manual ordering of cards within a column (ranks), swimlanes, assignees, labels beyond kind and priority, WIP limits and search.
- Priority on public pages or in the API: it is admin-only, as decided with the owner.
- A JSON API for admin actions: the board posts the same forms.
- Moving cards on touch screens by dragging. The card menu covers touch.

## Security considerations

- **Attacker: forging moves or priorities.**
  - Every move goes through the existing moderation routes, with their guard, CSRF token, project binding and conditional status write.
  - The new priority route follows the same checklist: `ProjectAccess<Moderate>`, CSRF, the route matrix and a closed value set.
  - `back` is a closed enum, never a URL, so there is no open redirect.
- **Attacker: finding private reports or priorities through the public board.** The public board reads only the public views, and its column counts come from them. Priority never reaches a public struct or view, and public ordering never uses it.
- **Attacker: using `connect-src 'self'`.** An attacker needs script to run on the page first, and `script-src 'self'` with no inline script still prevents that. `connect-src 'self'` allows requests only to the page's own origin, so it opens no way to send data elsewhere. The admin area is still protected by Fetch-Metadata, Origin and CSRF checks on every POST. The owner accepted this change on 2026-09-25.
- **Cost.** A board is at most 5 indexed queries of 51 rows plus one count query, the same order as today's list pages.

No new dependencies.

## Impact

- Migration 12: `reports.priority` and the index `reports_by_priority`.
- Moderation handlers: the board, `priority`, and `back` on the move routes.
- Board templates and `static/board.js`.
- The CSP constant: `DEV_CSP` is removed, and the dev live-reload keeps working under the release policy.
- Public list handler: the board.
- `docs/api.md`: the API is unchanged; this is noted there.
- Tests.

Builds on change `ui-redesign`, whose components and shell the board uses.
