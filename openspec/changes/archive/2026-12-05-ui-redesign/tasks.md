# Tasks

## 1. Visual review tooling

- [x] 1.1 Add `just shots` (D10): a Playwright image pinned by digest, `scripts/shots.py`, and PNGs in `target/shots/`.
      Verify: the pull works through the firewall; the browser reaches the instance over `--network host`; sign-in succeeds.
      Take "before" screenshots of every listed page.
- [x] 1.2 Document it in the README's development section.

## 2. Foundations

- [x] 2.1 Add the CSP helper to test support and call it from the route matrix test (D11), so every later page change is checked.
- [x] 2.2 Rewrite `static/kohaku.css` into tokens, base, layout and components (D2, D4).
      Add `static/theme.js` and `static/ui.js` (D5, D7) to the asset list, and add the icons (D9) with their licence and a `docs/dependencies.md` line.
      Verify: the contrast test (D11) for `amber` in both appearances; `just shots`.
- [x] 2.3 Add the page shell to `base.html` and `admin_base.html` (D3): skip link, footer with the source link, admin top bar with the project switcher and account menu, and breadcrumbs.
      Verify: "Maintainer finds their way" and "Controls work without JavaScript"; `just shots`.

## 3. Pages

- [x] 3.1 Migrate the public pages: landing, list, report, form, received, verification, unsubscribe and errors.
      Add the public header and "Manage" (D8).
      Verify: "Visitor lands on a filtered list", "Admin moves between the two sides", "Attacker probes for private reports through the admin links" and "Attacker submits an unbroken 200-character title"; `just shots`.
- [x] 3.2 Migrate the admin pages: dashboard, project list, report page (two columns), bulk confirmation, settings, projects, users and user, audit log, account, 2FA and recovery codes.
      Add the links to public pages (D8).
      Verify: "Double submission", "Wide and narrow windows" and "Keyboard-only maintainer"; `just shots`.
- [x] 3.3 Migrate the token and login pages: login, 2FA required, invite, setup, reset and link pages.
      Verify: admin-auth's byte-identical failure responses still hold; `just shots`.

## 4. Appearance, themes and motion

- [x] 4.1 Add the appearance switch (D5).
      Verify: "Dark by choice" and "Attacker plants a stored value" in the Playwright run; no request carries the choice.
- [x] 4.2 Add migration 11 `projects.theme` with the enum, parsing, the settings swatches, and theme blocks for all eight themes (D6).
      Verify: the §12 migration test; "Attacker-controlled theme values", "Defaults of a new project", "Maintainer and visitor see the project's colours" and "Error pages do not reveal the project"; the contrast test for every theme; `just shots` in two themes.
- [x] 4.3 Add motion (D7): transitions, view transitions, `@starting-style` and the reduced-motion block.
      Verify: "Reduced motion" with Playwright's `reducedMotion: 'reduce'`, and by hand in the browser.

## 5. Finish

- [x] 5.1 Update the README: themes and the light and dark appearance.
      Run the final check: the before-finishing commands and a full `just shots` review.
