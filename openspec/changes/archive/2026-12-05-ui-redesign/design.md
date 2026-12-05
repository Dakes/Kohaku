# Design

## Context

Today, `static/kohaku.css` (233 lines) styles pages written as plain documents:

- a centred 44rem column;
- links for most actions;
- unstyled browser buttons;
- one flat navigation row in which "Sign out" is the largest control.

The exact CSP (`style-src 'self'`, `script-src 'self'`, `default-src 'none'`) rules out inline styles, inline scripts, web fonts and `fetch`. Anything dynamic must therefore come from the hashed stylesheet, `data-` attributes and same-origin script files.

## Decisions

**D1. No framework: askama and a real design system.** The dated look comes from the stylesheet, not from server rendering. Server-rendered HTML with a well-built stylesheet looks as modern as any SPA and loads faster. React, or a Rust WASM framework such as Leptos or Yew, would bring:

- a build chain (npm, or WASM with `'wasm-unsafe-eval'` in the CSP);
- a JSON API for every admin action;
- client-side state, which means more XSS and CSRF surface;
- a rewrite of every page.

That contradicts the baseline ("askama server-rendered HTML, no frontend framework, no npm") and principles 1–4. The investment goes into the stylesheet instead. The one place where in-place updates would help, the board, is weighed in change `report-board`.

**D2. Tokens and components (`static/kohaku.css`).**

- **Custom properties.** Surfaces: `--bg`, `--surface`, `--surface-2`, `--surface-3`, `--raised`, `--lane` (board columns), `--track` (behind segmented controls), `--border`, `--border-strong`. Text: `--text`, `--muted`, `--faint`. Accent: `--accent`, `--accent-solid`, `--accent-solid-hover`, `--on-accent`, `--accent-soft`, `--accent-soft-text`, and the derived `--glow`, `--halo` and `--ring`. Semantic: `--danger`, `--success`, `--warning`, `--info`. Also `--focus`. Every colour the contrast test checks is a plain hex value.
- **Space and shape.** A 4 px spacing scale; radii that grow with the thing (6 px badges, 8 px controls, 10 px board cards and alerts, 14 px cards and board columns, 18 px dialogs and sign-in cards); four shadow levels, plus `--edge`, a hairline highlight that lifts dark surfaces.
- **Type.** A system font stack (no `system-ui`, see D10), with 12/13/14/15/16/17 px UI sizes and headings up to 34 px (44 px on Kohaku's own landing and error pages), tight letter-spacing on headings, tabular numerals for numbers, and no all-caps labels.
- **Component classes.** Components are class-based: `.btn` (`-primary`, `-quiet`, `-danger`, `-danger-solid`, `-sm`, `-icon`, `-full`), `.badge`, `.card`, `.table`, `.field`, `.switch`, `.tabs`, `.chip`, `.menu`, `.dialog`, `.alert`, `.empty` and `.crumbs`. The primary button is the accent lit from above: a hairline highlight and a glow in its own colour.
- **Status colours.** pending is orange, open green, in progress blue, fixed violet, closed grey, spam red, and hidden grey with a dashed border.
- **Badges.** Tinted and borderless; the text carries the meaning. A bug is red with a bug icon, a feature teal with a lightbulb icon.
- **Kohaku's own pages.** The sign-in and token pages, the landing page and error pages show the gem with a soft halo in the accent colour behind it: the one decorative element.
- **Organisation.** The file keeps sections in this order: palettes, tokens, base, layout, components, board, pages, motion. One file means one request, cached immutably.

**D3. Page shell.** `base.html` gains the header, skip link and footer blocks, and the templates fill them.

- **Admin shell (`admin_base.html`).** From left to right:
  - the brand mark plus "Dashboard";
  - the project switcher;
  - Projects, Users and Audit log, for the admin only;
  - the appearance switch;
  - the account menu, an initial in a circle that opens email, role, Account and "Sign out".
- **Menus.** Menus are `<details>` elements, so they work without JavaScript. `ui.js` closes them on Escape or an outside click, and returns focus.
- **Narrow screens.** Below 48rem, the section links move into a "Menu" `<details>`.
- **Data.** The project switcher uses the membership-filtered project list the dashboard already reads: one indexed query per admin page, at most the user's granted projects.
- **Breadcrumbs.** Each handler builds its trail as a list of (label, optional href) pairs.

**D4. Layout.**

- **Frame.** The main area is `width: 100%` with a gutter of `clamp(1rem, 3vw, 2.5rem)`.
- **Prose.** Prose blocks carry `max-width: 72ch`.
- **Report page.** A two-column CSS grid from 64rem (`minmax(0, 1fr) 20rem`).
- **Project settings.** One group per topic (General, Reporting, Theme, Privacy notice), each with its name and purpose on the left of its fields from 64rem (`15rem minmax(0, 46rem)`), stacked below. Deleting the project is the last group, set apart.
- **Account and user pages.** Cards in a responsive grid (`repeat(auto-fill, minmax(26rem, 1fr))`), so wide windows use the width without stretching fields to 2000 px.
- **Tables.** Tables that could overflow sit in a region with `overflow-x: auto`.

**D5. Appearance.**

- **`theme.js`.** It is under 1 KiB, loaded in `<head>` without `defer`, so it runs before the first paint. It reads `localStorage["kohaku-appearance"]` inside `try` and sets `<html data-appearance="light|dark">` only for exactly those values.
- **CSS.** Light tokens sit on `:root`. The dark tokens apply under two selectors: `@media (prefers-color-scheme: dark) { :root:not([data-appearance=light]) }` and `[data-appearance=dark]`. `color-scheme` follows the active appearance.
- **The switch.** It lives in `ui.js`: three radio-like buttons (System, Light, Dark), rendered with `hidden` and shown by the script.
- **Scope.** Storage is per origin: the main host (admin and main-host public pages) shares one choice, and each custom domain has its own. This is documented, not worked around.

**D6. Project themes.**

- **Schema.** Migration 11 adds `projects.theme TEXT NOT NULL DEFAULT 'amber' CHECK (theme IN ('amber','green','teal','blue','indigo','violet','pink','graphite'))`.
- **Code.** A Rust enum mirrors the list. It parses the form field strictly and renders `data-theme="…"` on `<html>`.
- **CSS.** Each theme is one block per appearance that sets the accent tokens and a slight tint of the neutrals. For example, `graphite` is monochrome and `amber` stays Kohaku's warm palette.
- **Settings form.** The form shows a radio group of swatches with no inline style. Each swatch's label carries `data-theme`, so its own palette variables apply inside it, and its colour shows the light and dark accents side by side.
- **Why a closed list.** Eight hues cover most brand colours well enough. Arbitrary colours would need inline styles, which the CSP forbids, or a per-project stylesheet route (new surface), so they are a non-goal.
- **Where the theme applies.** Error pages always use `amber`, so a 404 never depends on the project, which keeps the identical-404 guarantees of moderation.
- **Audit.** Changing the theme is part of `project.update`; no new action.

**D7. Motion.**

- **Durations.** 120 ms for hover and press, 180 ms for menus, dialogs and alerts, 200 ms for page transitions, with the easing `cubic-bezier(.2,.8,.2,1)`.
- **Page transitions.** `@view-transition { navigation: auto; }` gives cross-document cross-fades in Chromium and Safari; Firefox navigates instantly. The top bar has its own `view-transition-name`, so it stays put while the content fades.
- **Entry animations.** Menus, dialogs (with a blurred backdrop) and alerts animate in with `@starting-style`.
- **Feedback.** Buttons scale to 0.97 when pressed; the primary button's glow grows on hover. Project cards lift on hover, the gem in the top bar tilts, and a back link's arrow nudges left. Board moves glide (report-board D5).
- **Reduced motion.** A single `prefers-reduced-motion` block sets every duration to 0.01 ms.
- **Speed.** Pages are small and server-rendered, and the CSS and JS are hashed and cached for good. `ui.js` marks a pressed submit button busy (`aria-busy`, disabled after the event) to stop double submissions.

**D8. Admin and public links.**

- **Admin to public.** Admin pages build public URLs with the canonical-origin helper that the project redirect already uses.
- **Public to admin.** Public pages on the main host link to `/admin/p/{slug}…` with a quiet "Manage" button.
- **Custom domains.** Pages on a custom domain omit the link. From there the click is cross-site, so the `SameSite=Strict` session cookie is not sent. A signed-in maintainer would then land on the login form. admin-auth forbids sending them back to a target taken from the request, so they could not continue where they wanted. See open question 1.

**D9. Icons.**

- **Source.** 37 Lucide icons (ISC), among them bug, lightbulb, chevrons, check, x, menu, sun, moon, monitor, external link, shield, trash, image, plus and message.
- **Delivery.** They are stored as `templates/icons/*.svg` and included inline, with `aria-hidden="true"` and `focusable="false"`. They use presentation attributes only, no `style`.
- **Licence.** The notice sits in `templates/icons/LICENSE`, and `docs/dependencies.md` gets a line.

**D10. Screenshot review (`just shots`).**

- **Instance.** The recipe builds the `dev` binary and starts a throwaway instance in `target/shots/instance`, with its own secret and data. Port 8080 must be free, so `just dev` has to be stopped first; the port is fixed and there is no setting for it.
- **Seed.** `kohaku admin create` and `kohaku project create` make the account and two projects. `scripts/shots.py seed` then inserts sample reports of every status and kind, priorities and notes into the first, straight into the database, and gives the second, empty project the `teal` theme.
- **Runner.** Chromium runs in `scripts/shots.Dockerfile`: the Playwright Python image pinned by digest, plus the Playwright client installed with `--require-hashes` from `scripts/shots-requirements.txt`. The image itself ships no client.
- **Sign-in.** The script completes the setup link, computing the TOTP code from the key on the page, then signs in once and reuses that session for every admin page.
- **Output.** A fixed page list goes to `target/shots/png/{page}-{light|dark}-{1440|320}.png`, filtered by a regex argument.
- **Checks.** The run fails when:
  - a page scrolls sideways;
  - Dark does not carry to the next page;
  - a planted stored value is applied;
  - Escape does not close a menu or return focus;
  - a second submit is not stopped;
  - reduced motion leaves a transition;
  - a board check of report-board fails (moves, refusals, the close dialog, a tap on a card's menu on a phone, a change sent while a move is on its way, the glide).
- **Networking.** With `--network host`, the browser reaches `http://localhost:8080`. That is a secure context, so the `__Host-` cookies work, and `Origin` matches `KOHAKU_BASE_URL`. In this setup Chromium may report `hover: none` after the first page although a desktop context is emulated, so no check, and no style, depends on hover being detected.
- **Fonts.** The image's `system-ui` is a CJK font without bold. The stylesheet's font stack avoids `system-ui` for that reason, which also protects Linux desktops with the same setup.
- **Placement.** This is development-only and in no build. AGENTS.md ("Anything needing a browser runs in Docker") covers it.

**D11. Tests.**

- **Existing tests.** Tests that match markup are updated alongside each template.
- **CSP helper.** `body_text` in test support checks every HTML body a test reads for the constructs web-ui "Pages stay within the Content Security Policy" forbids. The route matrix reads every route's page, anonymous and as the admin, a unit test plants each construct to show the check catches it, and a test renders every page of a project whose every user string is hostile markup.
- **Contrast.** A unit test parses the theme blocks of `kohaku.css` and checks the WCAG contrast pairs in web-ui "Project themes" for every theme and appearance.
- **Visual checks.** Every task that changes pages is also reviewed with `just shots` in light and dark, at 1440 and 320 px. Its checks cover what `cargo test` cannot run: scripts, layout and motion in a real browser.

## Deviations from the design baseline

- **Section 3.** "One CSS + small vanilla JS" still holds: `theme.js` and `ui.js` are small, dependency-free progressive enhancements.
- **Themes and appearance.** The baseline says nothing about themes or appearance. They are additions and do not replace anything.
- **Section 8, Pages.** The page list is unchanged. Only the page layout and chrome change.

## Risks / Trade-offs

- [Rewriting every template breaks many string-matching tests] → Each template is migrated together with its tests. Tests assert on stable hooks (ids, `data-` attributes, text) rather than exact markup.
- [View transitions and `@starting-style` are not in every browser] → Both are pure enhancements. Without them, pages simply switch instantly.
- [Per-origin appearance: choosing Dark on the main host does not carry over to a custom domain] → The alternative is a cookie or server-side state, and project hosts never set cookies.
- [A "Manage" link visible to every visitor] → The admin area's address is not secret. Public pages must not read sessions, so they cannot hide the link from visitors.

## Decisions taken with the owner (2026-09-25)

1. **Admin link on custom domains:** "Manage" appears only on main-host public pages, and admin-auth keeps never redirecting to a location taken from the request.
2. **Themes:** the eight names stand: `amber` (default), `green`, `teal`, `blue`, `indigo`, `violet`, `pink` and `graphite`.
3. **Admin pages in the project theme:** yes. `/admin/p/{slug}/…` uses the project's theme, and every other admin page uses `amber`.
