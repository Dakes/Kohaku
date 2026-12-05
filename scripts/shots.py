"""Screenshots of a throwaway dev instance for visual review (`just shots`).

Runs inside the pinned Playwright image. `seed DB` fills a fresh database with sample
projects and reports; `capture SETUP_URL OUT [FILTER]` finishes the admin's setup, signs
in and saves every page in light and dark, at 1440 and 320 px wide.
"""

import base64
import hashlib
import hmac
import re
import sqlite3
import struct
import sys
import time
from pathlib import Path

BASE = "http://localhost:8080"
EMAIL = "admin@example.org"
PASSWORD = "correct horse battery staple"
# 320 px: the narrowest width web-ui promises to work at.
VIEWPORTS = {"1440": (1440, 900), "320": (320, 700)}

# (number, kind, status, title, +1 count, age in days)
REPORTS = [
    (1, "bug", "fixed", "Crash when saving an empty draft", 4, 40),
    (2, "feature", "fixed", "Export reports as CSV", 11, 35),
    (3, "bug", "closed", "Button colour looks off in Firefox", 0, 30),
    (4, "bug", "open", "Login page does not remember the email address", 7, 21),
    (5, "feature", "open", "Dark mode for the dashboard", 23, 18),
    (6, "bug", "in_progress", "Search ignores accented characters", 3, 14),
    (7, "bug", "open", "Timezone of due dates is shifted by one hour after the switch to summer time", 1, 9),
    (8, "feature", "in_progress", "Keyboard shortcuts for moving between reports", 5, 7),
    (9, "bug", "open", "x" * 200, 0, 5),
    (10, "bug", "open", "Avatar upload fails for PNGs over 2 MB", 2, 3),
    (11, "bug", "pending", "Sync stops after the laptop wakes from sleep", 0, 2),
    (12, "feature", "pending", "Allow attaching log files", 0, 1),
    (13, "bug", "pending", "Cheap watches best prices click here", 0, 1),
    (14, "bug", "spam", "Buy followers now", 0, 4),
    (15, "bug", "hidden", "Report containing a customer's address", 0, 6),
    (16, "feature", "closed", "Rewrite everything in another language", 0, 12),
]

BODY = """When I open the editor and press **Save** without typing anything, the app closes.

Steps:

1. Open a new draft.
2. Press *Save* right away.
3. The window disappears.

```
thread 'main' panicked at src/draft.rs:42:9
```

Expected: a message that the draft is empty. See https://example.org/docs/drafts for the docs."""


def seed(db: str) -> None:
    now = int(time.time())
    conn = sqlite3.connect(db, timeout=10)
    with conn:
        conn.execute(
            "UPDATE projects SET features_enabled = 1, screenshots_enabled = 1,"
            " privacy_notice = 'We keep reports until they are fixed.' WHERE slug = 'demo'"
        )
        (project,) = conn.execute("SELECT id FROM projects WHERE slug = 'demo'").fetchone()
        for number, kind, status, title, plus, age in REPORTS:
            created = now - age * 86400
            changed = created + 3600 * number
            source = hashlib.sha256(str(number % 2).encode()).digest() if status == "pending" else None
            reason = "Out of scope for this project." if status == "closed" else None
            approved = None if status in ("pending", "spam", "hidden") else created + 600
            conn.execute(
                "INSERT INTO reports (project_id, number, kind, title, body, status, close_reason,"
                " plus_one_count, source_key, approved_at, status_changed_at, created_at, updated_at)"
                " VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
                (project, number, kind, title, BODY, status, reason, plus, source, approved,
                 changed, created, changed),
            )
        (report,) = conn.execute(
            "SELECT id FROM reports WHERE project_id = ? AND number = 4", (project,)
        ).fetchone()
        for text in ("Thanks, we can reproduce it.", "A fix is planned for **1.4**."):
            conn.execute(
                "INSERT INTO report_notes (report_id, body, created_at, updated_at) VALUES (?, ?, ?, ?)",
                (report, text, now - 86400, now - 86400),
            )
        conn.execute(
            "UPDATE projects SET next_number = ? WHERE id = ?", (len(REPORTS) + 1, project)
        )
        for number, priority in ((7, 4), (4, 3), (6, 2), (10, 1)):
            conn.execute(
                "UPDATE reports SET priority = ? WHERE project_id = ? AND number = ?",
                (priority, project, number),
            )
        # The second project shows another theme, and the pages of a project with no reports.
        conn.execute("UPDATE projects SET theme = 'teal' WHERE slug = 'website'")
    conn.close()


def totp(seed: str, at: float) -> str:
    key = base64.b32decode(seed.replace(" ", "").upper() + "=" * (-len(seed.replace(" ", "")) % 8))
    digest = hmac.new(key, struct.pack(">Q", int(at) // 30), hashlib.sha1).digest()
    offset = digest[-1] & 0x0F
    code = (struct.unpack(">I", digest[offset : offset + 4])[0] & 0x7FFFFFFF) % 1_000_000
    return f"{code:06d}"


def next_step_code(seed: str) -> str:
    """A code of a step not used yet: a step's code works only once."""
    time.sleep(30 - time.time() % 30 + 0.5)
    return totp(seed, time.time())


PUBLIC = [
    ("landing", "/"),
    ("public-home", "/p/demo/"),
    ("public-list-fixed", "/p/demo/?status=fixed"),
    ("public-board-bugs", "/p/demo/?kind=bug&sort=wanted"),
    ("public-report", "/p/demo/r/4"),
    ("public-report-long", "/p/demo/r/9"),
    ("public-new", "/p/demo/new"),
    ("public-404", "/p/demo/r/11"),
    ("public-teal-empty", "/p/website/"),
    ("login", "/admin/login"),
    ("reset", "/admin/reset"),
]

ADMIN = [
    ("dashboard", "/admin"),
    ("project", "/admin/p/demo"),
    ("project-pending", "/admin/p/demo?status=pending"),
    ("project-features", "/admin/p/demo?kind=feature"),
    ("report-open", "/admin/p/demo/r/4"),
    ("report-pending", "/admin/p/demo/r/11"),
    ("settings", "/admin/p/demo/settings"),
    ("project-teal-empty", "/admin/p/website"),
    ("projects", "/admin/projects"),
    ("users", "/admin/users"),
    ("audit", "/admin/audit"),
    ("account", "/admin/account"),
]


def capture(setup_url: str, out: str, only: str) -> None:
    from playwright.sync_api import sync_playwright

    folder = Path(out)
    folder.mkdir(parents=True, exist_ok=True)
    wanted = re.compile(only)
    problems = []
    with sync_playwright() as p:
        browser = p.chromium.launch()
        setup = browser.new_context(viewport={"width": 1440, "height": 900})
        page = setup.new_page()
        page.goto(setup_url)
        if wanted.search("setup"):
            page.screenshot(path=str(folder / "setup-light-1440.png"), full_page=True)
        seed_text = page.locator("code.secret").inner_text()
        page.fill("#password", PASSWORD)
        page.fill("#password_again", PASSWORD)
        page.fill("#code", totp(seed_text, time.time()))
        page.click("button[type=submit]")
        page.wait_for_load_state()
        page.goto(BASE + "/admin/login")
        page.fill("#email", EMAIL)
        page.fill("#password", PASSWORD)
        page.fill("#code", next_step_code(seed_text))
        page.click("button[type=submit]")
        page.wait_for_load_state()
        signed_in = setup.storage_state()
        setup.close()
        for scheme in ("light", "dark"):
            for width, (w, h) in VIEWPORTS.items():
                for state, pages in ((None, PUBLIC), (signed_in, ADMIN)):
                    context = browser.new_context(
                        viewport={"width": w, "height": h}, color_scheme=scheme, storage_state=state
                    )
                    page = context.new_page()
                    for name, path in pages:
                        if wanted.search(name):
                            page.goto(BASE + path)
                            shot = f"{name}-{scheme}-{width}"
                            page.screenshot(path=str(folder / f"{shot}.png"), full_page=True)
                            # web-ui: Layout: no page scrolls sideways.
                            if page.evaluate("document.documentElement.scrollWidth > innerWidth"):
                                problems.append(f"{shot}: the page scrolls sideways")
                    context.close()
        if wanted.search("checks"):
            checks(browser, signed_in, problems)
        browser.close()
    for problem in problems:
        print(problem, file=sys.stderr)
    if problems:
        sys.exit(1)


def checks(browser, signed_in, problems: list) -> None:
    """Behaviour a screenshot cannot show (web-ui: Appearance, Components, Motion)."""
    context = browser.new_context(viewport={"width": 1440, "height": 900}, color_scheme="light")
    page = context.new_page()
    page.goto(BASE + "/p/demo/")
    page.click(".topbar .appearance button[data-choice=dark]")
    page.goto(BASE + "/p/demo/new")
    if page.evaluate("document.documentElement.dataset.appearance") != "dark":
        problems.append("checks: a chosen Dark does not carry to the next page")
    if page.evaluate("getComputedStyle(document.documentElement).colorScheme") != "dark":
        problems.append("checks: Dark does not switch the color scheme")
    if context.cookies():
        problems.append("checks: a public page set a cookie")
    page.evaluate("localStorage.setItem('kohaku-appearance', 'dark\" onload=\"x')")
    page.reload()
    if page.evaluate("document.documentElement.hasAttribute('data-appearance')"):
        problems.append("checks: a planted stored value was applied")
    context.close()

    context = browser.new_context(viewport={"width": 1440, "height": 900}, storage_state=signed_in)
    page = context.new_page()
    page.goto(BASE + "/admin/p/demo/r/11")
    page.click(".topbar details.menu:not(.account) > summary")
    page.keyboard.press("Escape")
    if page.evaluate("document.querySelector('.topbar details.menu[open]') !== null"):
        problems.append("checks: Escape does not close a menu")
    if not page.evaluate("document.activeElement.matches('details.menu > summary')"):
        problems.append("checks: focus does not return to the menu's button")
    # Chrome drops a first submission a quick second one replaces, so a real double click
    # proves nothing; submit twice in the page and see the second stopped.
    submitted = page.evaluate(
        """() => {
            const form = document.querySelector("form[action$='/approve']");
            const button = form.querySelector("button");
            const seen = [];
            form.addEventListener("submit", (event) => {
                seen.push(button.getAttribute("aria-busy"));
                event.preventDefault();
            });
            form.requestSubmit(button);
            form.requestSubmit(button);
            return seen;
        }"""
    )
    if submitted != ["true"]:
        problems.append(f"checks: a second press was not stopped: {submitted}")
    context.close()

    # report-board: Moving cards: drag #10 from Open to In progress, in place.
    context = browser.new_context(viewport={"width": 1440, "height": 900}, storage_state=signed_in)
    page = context.new_page()
    page.goto(BASE + "/admin/p/demo")
    answers = []
    page.on("response", lambda r: answers.append(r.status) if r.request.method == "POST" else None)
    page.drag_and_drop("#ticket-10", ".column[data-status=in_progress]")
    page.wait_for_timeout(700)
    if answers != [204] or page.url != BASE + "/admin/p/demo":
        problems.append(f"checks: a drag was answered {answers} at {page.url}")
    if not page.evaluate("!!document.querySelector('.column[data-status=in_progress] #ticket-10')"):
        problems.append("checks: a dragged card is not in its new column")
    page.reload()
    if not page.evaluate("!!document.querySelector('.column[data-status=in_progress] #ticket-10')"):
        problems.append("checks: a dragged card's move was not stored")
    # A drop on a column the transition table forbids does nothing.
    answers.clear()
    page.drag_and_drop("#ticket-10", ".column[data-status=pending]")
    page.wait_for_timeout(500)
    if answers or not page.evaluate("!!document.querySelector('.column[data-status=in_progress] #ticket-10')"):
        problems.append("checks: a forbidden drop moved a card")
    # Dropping on Closed asks for the reason first.
    page.drag_and_drop("#ticket-10", ".column[data-status=closed]")
    if not page.evaluate("document.getElementById('close-dialog').open"):
        problems.append("checks: a drop on Closed does not ask for the reason")
    page.fill("#close-reason", "Fixed upstream")
    page.click("#close-dialog button[value=close]")
    page.wait_for_timeout(700)
    page.reload()
    if not page.evaluate("!!document.querySelector('.column[data-status=closed] #ticket-10')"):
        problems.append("checks: closing by a drop was not stored")
    # A filtered board moves in place too.
    page.goto(BASE + "/admin/p/demo?kind=bug")
    answers.clear()
    page.drag_and_drop("#ticket-4", ".column[data-status=in_progress]")
    page.wait_for_timeout(700)
    page.reload()
    if answers != [204] or not page.evaluate(
        "!!document.querySelector('.column[data-status=in_progress] #ticket-4')"
    ):
        problems.append(f"checks: a move on a filtered board was answered {answers}")
    # A card someone else moved meanwhile: 409, and the card goes back.
    page.goto(BASE + "/admin/p/demo")
    csrf = page.get_attribute("input[name=csrf]", "value")
    closed = page.request.post(
        BASE + "/admin/p/demo/r/7/status",
        form={"csrf": csrf, "to": "closed", "reason": "Elsewhere", "back": "none"},
        headers={"Origin": BASE},
    )
    if closed.status != 204:
        problems.append(f"checks: closing #7 behind the board's back was answered {closed.status}")
    page.drag_and_drop("#ticket-7", ".column[data-status=in_progress]")
    page.wait_for_timeout(700)
    if not page.evaluate(
        "!!document.querySelector('.column[data-status=open] #ticket-7')"
        " && !document.getElementById('board-refused').hidden"
    ):
        problems.append("checks: a refused move did not put the card back with the alert")
    # An ended session: the move is refused, not taken for done.
    page.goto(BASE + "/admin/p/demo")
    context.clear_cookies()
    page.drag_and_drop("#ticket-5", ".column[data-status=in_progress]")
    page.wait_for_timeout(700)
    if not page.evaluate(
        "!!document.querySelector('.column[data-status=open] #ticket-5')"
        " && !document.getElementById('board-refused').hidden"
    ):
        problems.append("checks: a move without a session was not refused")
    context.close()

    # A change asked for while the card's move is on its way is dropped, and its form must
    # not stay blocked: the move is held back until the second form was sent.
    context = browser.new_context(viewport={"width": 1440, "height": 900}, storage_state=signed_in)
    page = context.new_page()
    page.goto(BASE + "/admin/p/demo")
    left = page.evaluate(
        """async () => {
            const realFetch = window.fetch;
            let open;
            const gate = new Promise((resolve) => { open = resolve; });
            window.fetch = async (...args) => { await gate; return realFetch(...args); };
            const ticket = document.getElementById("ticket-5");
            const start = [...ticket.querySelectorAll(".ticket-moves button:not([hidden])")]
                .find((b) => b.dataset.column === "in_progress");
            start.form.requestSubmit(start);
            const priority = ticket.querySelector("form.ticket-priority");
            priority.requestSubmit(priority.querySelector("button"));
            open();
            await new Promise((resolve) => setTimeout(resolve, 500));
            window.fetch = realFetch;
            return [priority.dataset.busy ?? null,
                    priority.querySelector("button").getAttribute("aria-busy"),
                    ticket.closest(".column").dataset.status];
        }"""
    )
    if left != [None, None, "in_progress"]:
        problems.append(f"checks: a change during a move left its form blocked: {left}")
    context.close()

    # On a phone, where cards cannot be dragged, a card moves by tapping its menu and a move.
    context = browser.new_context(
        viewport={"width": 390, "height": 800}, storage_state=signed_in, is_mobile=True, has_touch=True
    )
    page = context.new_page()
    page.goto(BASE + "/admin/p/demo")
    answers = []
    page.on("response", lambda r: answers.append(r.status) if r.request.method == "POST" else None)
    page.tap("#ticket-13 .ticket-menu > summary")
    page.tap("#ticket-13 .ticket-moves button[formaction$='/approve']")
    page.wait_for_timeout(700)
    if answers != [204] or not page.evaluate(
        "!!document.querySelector('.column[data-status=open] #ticket-13')"
    ):
        problems.append(f"checks: tapping a card's menu did not move it: {answers}")
    context.close()

    # A moved card glides to its new column (a Web Animation), and does not when motion is
    # reduced.
    for motion, glides in (("no-preference", True), ("reduce", False)):
        context = browser.new_context(
            viewport={"width": 1440, "height": 900}, storage_state=signed_in, reduced_motion=motion
        )
        page = context.new_page()
        page.goto(BASE + "/admin/p/demo")
        moving = page.evaluate(
            """() => {
                const ticket = document.querySelector(".column[data-status=pending] .ticket");
                const approve = [...ticket.querySelectorAll(".ticket-moves button:not([hidden])")]
                    .find((b) => b.dataset.column === "open");
                approve.form.requestSubmit(approve);
                return ticket.getAnimations().some((a) => a.constructor === Animation);
            }"""
        )
        page.wait_for_timeout(500)
        if moving != glides:
            problems.append(f"checks: with motion {motion}, a moved card glides: {moving}")
        context.close()

    context = browser.new_context(viewport={"width": 1440, "height": 900}, reduced_motion="reduce")
    page = context.new_page()
    page.goto(BASE + "/p/demo/")
    duration = page.evaluate("parseFloat(getComputedStyle(document.querySelector('.btn')).transitionDuration)")
    if duration > 0.00001:
        problems.append(f"checks: reduced motion leaves a {duration}s transition")
    context.close()


if __name__ == "__main__":
    match sys.argv[1:]:
        case ["seed", db]:
            seed(db)
        case ["capture", setup_url, out, only]:
            capture(setup_url, out, only)
        case _:
            sys.exit("usage: shots.py seed DB | capture SETUP_URL OUT FILTER")
