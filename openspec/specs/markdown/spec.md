# markdown Specification

## Purpose

Strict Markdown for report bodies and maintainer notes: what is accepted, how it is rendered
to HTML, and why nothing a reporter writes can run script, load a resource or break the page
(design §6 Markdown).

## Requirements

### Requirement: Accepted Markdown

Kohaku SHALL accept CommonMark with tables and strikethrough. Raw HTML (blocks and inline)
SHALL render as literal text, images SHALL be dropped (alt text kept as text), and a link SHALL
stay a link only when its destination is an absolute `http`, `https` or `mailto` URL, else it
becomes its text. A submitted document nesting block quotes, lists, list items or tables
deeper than 16 levels, or rendering to more than 262 144 bytes of HTML, SHALL be rejected (422).

#### Scenario: Attacker nests or amplifies

- **WHEN** an attacker submits 17 nested block quotes, and a 20 KiB body that would render past 256 KiB (a 100-column table of one-cell rows, padded with empty cells; the parser itself caps reference-link expansion)
- **THEN** both get 422 and nothing is stored

### Requirement: Rendering is sanitized

Rendered HTML SHALL pass an allow-list sanitizer: only the elements the accepted Markdown
produces, `href` as the only attribute of `a`, no `style` or event attribute anywhere, link
schemes `http`, `https` and `mailto` only, no relative URLs, and every link with
`rel="nofollow noopener noreferrer ugc"`. A body SHALL be rendered each time it is shown, never
cached, so a sanitizer fix applies to old reports.

#### Scenario: Attacker's XSS corpus

- **WHEN** bodies contain `<script>`, `<img src=x onerror=…>`, `[a](javascript:alert(1))`, `[a](JaVaScRiPt:…)`, `[a](//evil.example)`, `[a](data:text/html,…)`, `![x](https://evil.example/p.png)`, `[a](tel:1)`, `<a href="https://x" style="…">`, an autolink `<javascript:alert(1)>` and entity-encoded variants
- **THEN** the rendered HTML contains no script, event attribute, `style`, image, or link with a scheme other than http, https or mailto, and every remaining link has the fixed `rel`

### Requirement: Inert links in pending reports

Where a pending report is shown to a maintainer, its links SHALL be inert text showing their
URL.

#### Scenario: Maintainer reviews a pending report with a link

- **WHEN** a maintainer opens a pending report whose body contains `[Reset your password](https://evil.example/login)`
- **THEN** the page shows `https://evil.example/login` as text and has no `a` element for it
