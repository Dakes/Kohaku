# web-ui Specification

## Purpose
How every HTML page looks and behaves:

- the page shell and navigation, and the links between public and admin pages;
- layout, light and dark appearance, and per-project themes;
- the shared components, motion and accessibility.

All of it lives within the exact Content Security Policy of http-security.

## Requirements

### Requirement: Page shell and navigation

Every HTML page SHALL have:

- a header landmark;
- a `main` landmark;
- a footer landmark that links to Kohaku's source code and names its licence;
- a "Skip to content" link as the first focusable element.

Every admin page except the login, two-factor and token-link pages SHALL have a top bar holding:

- a "Dashboard" link to `/admin`;
- a project switcher listing only the projects the user may open, each linking to its admin project page;
- for the admin only, the links Projects, Users and Audit log;
- an account menu showing the signed-in address and holding the Account link and the "Sign out" button.

The link of the section the page belongs to SHALL carry `aria-current="page"`. Besides "Sign out", the top bar holds no form button: its other controls are the appearance switch and, on narrow screens, a menu of the section links.

Below the top bar, every admin page except the dashboard SHALL show a breadcrumb trail from Dashboard to the current page. Every entry except the last SHALL be a link. Examples:

- Dashboard › {project name} › #{n} {title};
- Dashboard › Projects › {project name} › Settings.

Every public page of a project SHALL have a header with:

- the project name, linking to the project's home;
- a "Report a bug" button linking to the form (it reads "New report" while the project accepts feature requests);
- the appearance switch.

A public report page SHALL start with a link back to the project's home. Every page SHALL reach its parent page in one click.

#### Scenario: Maintainer finds their way

- **WHEN** a signed-in maintainer granted projects A and B opens `/admin/p/a/r/12`
- **THEN** the page shows a Dashboard link, a project switcher listing A and B but no other project, no Projects, Users or Audit log links, and the breadcrumb Dashboard › A › #12 with the first two as links
- **AND** "Sign out" appears only inside the account menu

#### Scenario: Visitor lands on a filtered list

- **WHEN** a visitor opens `{base}/?status=closed&kind=bug` directly
- **THEN** the header links the project name to `{base}/`, the "Report a bug" button links to the form, and the current tab and filter are marked

### Requirement: Links between public and admin pages

An admin project page SHALL link to the project's public home. An admin report page SHALL link to the report's public page while the report is public (open, in progress, fixed or closed). Otherwise it SHALL state that the report is not public, with its status.

These links SHALL use the project's canonical public origin: its custom domain when one is set, otherwise the main host's `/p/{slug}`.

A public project page served on the main host SHALL show a "Manage" link to `/admin/p/{slug}`. A public report page there SHALL link to `/admin/p/{slug}/r/{n}`. The links SHALL be shown to every visitor, because public pages SHALL NOT read the session. A page served on a project's custom domain SHALL NOT show them.

#### Scenario: Admin moves between the two sides

- **WHEN** the admin opens the admin page of public report 12 of project `demo` without a custom domain, follows its public link, then follows "Manage"
- **THEN** the public link is `/p/demo/r/12`, the "Manage" link is `/admin/p/demo/r/12`, and both pages load without signing in again

#### Scenario: Attacker probes for private reports through the admin links

- **WHEN** an attacker without a session follows "Manage" on a public report, and requests the public page of a pending report whose number they guessed
- **THEN** the first gets the `303` to `/admin/login` every unauthenticated admin path gets, and the second gets the public 404
- **AND** no public page differs by whether the requester has a session, and none sets or reads a cookie

### Requirement: Layout

Lists, tables and boards SHALL use the full width of the window minus a side gutter of 16 to 40 px. Prose (report bodies, notes, forms and explanatory text) SHALL be at most 72 characters wide.

From 64rem up, a report page SHALL show:

- the body, screenshots and notes in a main column;
- status, kind, dates and actions in a side column.

Below 64rem the columns SHALL stack.

At every width from 320 px to 2560 px, no page SHALL scroll horizontally, except inside a table or board region that scrolls on its own. No text SHALL overlap other text or be cut off, except titles clamped with an ellipsis whose full text is on the linked page.

#### Scenario: Wide and narrow windows

- **WHEN** the admin project list is shown at 2560 px and at 320 px
- **THEN** at 2560 px its table spans the window minus the gutter; at 320 px the page does not scroll sideways and every control stays reachable

#### Scenario: Attacker submits an unbroken 200-character title

- **WHEN** a report titled with 200 characters and no space is shown on a list, the admin report page and the public report page at 320 px
- **THEN** the title wraps or is clamped with an ellipsis, and no page scrolls sideways

### Requirement: Appearance

Every page SHALL offer an appearance switch with the choices System, Light and Dark.

The choice SHALL be stored only in the browser's `localStorage` under `kohaku-appearance`, per origin, and applied before the first paint. Kohaku SHALL use a stored value only when it is exactly `light` or `dark`; any other value means System. No request SHALL carry the choice.

Without JavaScript, the switch SHALL be absent and pages SHALL follow `prefers-color-scheme`. Form controls and scrollbars SHALL follow the active appearance.

#### Scenario: Dark by choice

- **WHEN** a visitor on a light-mode system picks Dark on a public page and then opens the report form
- **THEN** both pages render dark from the first paint, and no response differs from one to a visitor who picked nothing

#### Scenario: Attacker plants a stored value

- **WHEN** a same-origin page's `localStorage` holds `kohaku-appearance` = `dark" onload="x` or 10 KiB of text
- **THEN** the page follows the system setting and nothing from the value reaches the document

### Requirement: Project themes

A project's `theme` (projects capability) SHALL colour:

- its public pages, report form and verification pages, on the main host and its custom domain;
- its admin pages under `/admin/p/{slug}/…`.

Every other page SHALL use the default theme, `amber`, including error pages, the landing page and the dashboard.

Every theme SHALL define both appearances. In each theme and appearance, the contrast SHALL be:

- at least 4.5:1 for body text, muted text, links and button labels against their backgrounds;
- at least 3:1 for focus rings against the page and card backgrounds.

Badges SHALL carry their meaning in their text, never in their outline alone.

The theme SHALL reach a page only as one attribute value from the closed list.

#### Scenario: Maintainer and visitor see the project's colours

- **WHEN** project `demo` has theme `teal` and a visitor opens its public page while a maintainer opens `/admin/p/demo` and then `/admin`
- **THEN** both project pages use `teal` and the dashboard uses `amber`

#### Scenario: Error pages do not reveal the project

- **WHEN** an attacker requests a pending report and a nonexistent report number of project `demo` with theme `teal`
- **THEN** both 404s are byte-identical and use `amber`

### Requirement: Components

Every action that changes state SHALL be a `<button>` in a form styled as a button:

- primary for the main action of its form;
- danger for deletions, rejections and erasure;
- secondary otherwise.

Navigation SHALL use links. A link may look like a button only when it is the page's main call to action ("Report a bug"). Buttons SHALL have a visible pressed state, and a disabled look while their form is being submitted, so a second press does not submit it again.

Boolean settings SHALL be switches that remain real checkboxes. Kinds SHALL be distinct badges with icons ("Bug", "Feature"), and statuses SHALL be coloured badges. The same thing SHALL look the same on every page.

Deleting a report or a project and rejecting in bulk SHALL keep their confirmation steps. Every destructive action (those, deleting a note or a screenshot, erasing a contact, disabling an account) SHALL be styled as danger and set apart from the actions next to it.

#### Scenario: Double submission

- **WHEN** a maintainer double-clicks "Approve" on a pending report
- **THEN** one approval is sent, the button shows it is working, and the second click does nothing

#### Scenario: Controls work without JavaScript

- **WHEN** a maintainer with JavaScript disabled opens the project switcher, the account menu and a report's actions, and signs out
- **THEN** each menu opens and each action works; only the appearance switch is missing

### Requirement: Motion

Interactive elements SHALL animate state changes (hover, press, focus, open) within 200 ms. Same-origin page navigations SHALL cross-fade within 250 ms where the browser supports cross-document view transitions, and switch instantly elsewhere. Menus and dialogs SHALL animate in within 200 ms.

No content SHALL wait for an animation. The only looping animation SHALL be the busy indicator of a button whose form is being submitted. With `prefers-reduced-motion: reduce`, there SHALL be no animation and no transition longer than 0.01 ms.

#### Scenario: Reduced motion

- **WHEN** a visitor with reduced motion enabled opens a menu and navigates between two pages
- **THEN** nothing slides, fades or scales

### Requirement: Accessibility

Every page SHALL be fully usable with the keyboard alone:

- focus SHALL be visible on every focusable element;
- open menus and dialogs SHALL close with Escape;
- focus SHALL return to the control that opened them.

Every form field SHALL have a label. Errors SHALL be announced (`role="alert"`). On the report form and the project forms, a refusal about one field SHALL mark that field invalid (`aria-invalid`) and point it to the message (`aria-describedby`); other forms show whole-form messages. Icons SHALL be hidden from assistive technology unless they are the only label, and then they SHALL carry one.

#### Scenario: Keyboard-only maintainer

- **WHEN** a maintainer moves with Tab through the admin report page
- **THEN** every link, button and field is reached in reading order with a visible focus ring, and Escape closes an open menu with focus back on its button

### Requirement: Pages stay within the Content Security Policy

No page SHALL contain a `style` attribute, a `<style>` element, a `<script>` without `src`, an event-handler attribute or a `data:` URL. Themes, appearance and motion SHALL come only from the hashed stylesheet and the hashed same-origin scripts. Every response SHALL carry exactly the http-security policy.

#### Scenario: Every rendered page is checked

- **WHEN** the tests render every page of the route matrix, including error pages and pages showing user text with markup in it
- **THEN** none contains any of the forbidden constructs, and each response carries exactly the http-security policy
