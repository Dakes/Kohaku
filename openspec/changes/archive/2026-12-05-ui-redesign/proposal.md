# Proposal

## Why

The owner's review of the running app (2026-09-25) found these problems:

- The UI looks like a 2010s project.
- Actions are plain links and plain browser buttons.
- The navigation gives no sense of place. The top-left "Kohaku" link does not say where it goes, "Sign out" is the largest control on every admin page, and a page such as `/p/{slug}/?status=open` has no way home or back.
- Every page is squeezed into a 44rem column.
- The colours only follow the system setting: there is no light or dark choice, and a project cannot carry its own colours.
- Nothing moves: pages and controls change without any transition.
- There is no quick way between a project's admin pages and its public pages.

The redesign must be modern, polished, fast and animated, without giving up the security model: the exact CSP, no inline styles or scripts, and no framework.

## What Changes

- A design system in the one stylesheet: colour, space, type, radius and shadow tokens.
  Components: buttons (primary, secondary, quiet, danger), badges, cards, tables, form fields, switches, segmented tabs, menus, dialogs, alerts, empty states and breadcrumbs.
- A page shell for every page:
  - **Admin top bar:** a Dashboard link, a project switcher, the admin sections with the current one marked, and an account menu that holds Account and Sign out.
  - **Admin breadcrumbs:** a trail on every admin page.
  - **Public header:** the project name linking to the project home, a primary "Report a bug" button, and a "Manage" link.
- Links between the two sides:
  - Admin project and report pages link to their public pages.
  - Public project and report pages link to their admin pages.
- A full-width fluid layout. Lists, tables and boards use the whole window, and prose keeps a readable line length. Pages work from 320 px to 2560 px wide.
- Light, dark and system appearance, switchable on every page and remembered per browser in `localStorage`. No cookie is used, and without JavaScript the page follows the system setting.
- Project themes. The admin picks one of eight named colour themes per project. The project's public pages and its admin pages use it.
- Motion:
  - short transitions on every control;
  - page cross-fades through cross-document view transitions;
  - menus and dialogs that animate in.

  All of it is off under `prefers-reduced-motion`, and no content ever waits for an animation.

- A development tool, `just shots`, that captures screenshots of the running dev server in light and dark, at desktop and phone widths. It runs Chromium in a pinned Docker image, so agents and the maintainer can review pages visually.

## Capabilities

### New Capabilities

- `web-ui`: the page shell and navigation, the links between public and admin pages, layout, appearance, project themes, components, motion and accessibility.

### Modified Capabilities

- `projects`: the `theme` field.

## Non-goals

- A frontend framework, a single-page app, client-side routing or an npm build. The design baseline stays: server-rendered HTML, one stylesheet and small vanilla scripts.
- Arbitrary colours, logos or custom CSS per project. The CSP forbids inline styles, and a per-project stylesheet would be new attack surface. This could come in a later change.
- Web fonts: `default-src 'none'` blocks them, and a font file costs about 100 KiB. The system font stack is used.
- Any change to the Content Security Policy, the cookies or the plain-text emails.
- Any new report field or the board view: see change `report-board`.
- Returning to a requested admin page after login. admin-auth deliberately never redirects to a location taken from the request (see the design's open question 1).

## Security considerations

- **Attacker: injecting markup through project data.**
  - Names, titles and every other user string are still escaped by askama.
  - The theme reaches pages only as a `data-` attribute value from a closed list of eight names. Anything else is refused with 422 and blocked by a `CHECK` constraint.
  - The CSP stays byte-identical, so pages still carry no `style` attribute, `<style>`, inline script or event handler. A test checks every rendered page for them.
- **Attacker: tampering with the stored appearance.** Only same-origin scripts can write it, and it is used only when it is exactly `light` or `dark`.
- **Revealing the admin URL.** The "Manage" link on public pages points to `/admin/…` on the main host, which is already public: the login page, lockout and rate limits apply. It carries only the slug and number that are already public.
- **Session on public pages.** Public pages never read the session. The "Manage" link is shown to every visitor, so public HTML stays cacheable (`no-cache`) and project hosts stay cookie-free.
- **Screenshot tool.** It is development-only and runs outside the binary. It starts its own throwaway instance with sample data and a fixed dev password, and never touches the developer's `just dev` data.

No new dependencies.

- **Icons:** a subset of Lucide icons (ISC licence) is copied into the templates as inline SVG, with the licence notice kept. `docs/dependencies.md` lists it.
- **Screenshot tool:** it uses a Chromium Docker image pinned by digest, a development tool outside the build.

## Impact

- Migration 11: `projects.theme`.
- Every template.
- `static/kohaku.css`, rewritten.
- New `static/theme.js` and `static/ui.js`, and the asset list.
- The project settings form, handler and validation.
- Tests that match markup, updated with each template.
- The README's screenshots and configuration notes and development section, and a `justfile` recipe.
