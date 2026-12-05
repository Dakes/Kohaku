# Spec Delta

## MODIFIED Requirements

### Requirement: Development live reload

`just dev` SHALL rebuild and restart the `dev` server on every project source change, after which
open HTML pages SHALL reload themselves. A `dev` build SHALL:

- serve `/static/dev-reload.js` and `/dev/boot-id` on the main host and every project host, and
  load the former in every HTML page as an external script that polls the latter on the page's
  origin once per second, keeps polling through failures, and reloads once the identifier differs
  from the first one it got;
- give `/dev/boot-id` an identifier constant for the process lifetime and new after every restart;
- read stylesheets and scripts from the source tree, not the embedded copies;
- use exactly the `http-security` CSP, with no inline script, `'unsafe-inline'`,
  `'unsafe-eval'`, nonces or hashes, and every other security header and `Cache-Control`
  equal to a build without `dev`;
- use `./data`, relative to the working directory, wherever other capabilities name `/data`.

#### Scenario: Page reloads after an edit

- **WHEN** a page under `just dev` is open and a Rust source, template or stylesheet is edited, or the server is down for 60 seconds and restarts
- **THEN** polling continues once per second and the page reloads within 1 second after the restarted server first answers `/dev/boot-id` (Rust recompiles only for Rust or template edits)

#### Scenario: Attacker-injected script stays blocked in development

- **WHEN** an attacker gets an inline `<script>`, or a script fetching another origin, into a page of a `dev` build
- **THEN** the browser refuses both
