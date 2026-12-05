# Spec Delta

## MODIFIED Requirements

### Requirement: Exact Content Security Policy

Every response SHALL carry exactly this policy unless its route sets its own under "Per-route
security declarations", on the main host, project hosts and `/admin` alike (separate hosts are
no reason to loosen it):

`default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self'; connect-src 'self'; form-action 'self'; frame-ancestors 'none'; base-uri 'none'`

It SHALL NOT gain `'unsafe-inline'`, `'unsafe-eval'`, a nonce, a hash, a scheme source (such as
`data:`) or a host source, so pages SHALL contain no inline script, `<style>` element, `style`
attribute, event-handler attribute or `data:` URL. Every build, `dev` included, SHALL send
exactly the policy above.

#### Scenario: Attacker-injected markup is not permitted by the policy

- **WHEN** an attacker gets an inline `<script>`, an `onerror` attribute, `<img src="data:…">`
  or `<img src="https://evil.example/pixel">` into any page, a 404, a 421 or `/healthz`
- **THEN** the policy is exactly the one above in every build, which allows none of them and,
  with `X-Frame-Options: DENY`, forbids framing
- **AND** the landing page itself has no inline script, `<style>`, `style` or event-handler
  attribute and references only same-origin paths

#### Scenario: Attacker tries to send data to another origin

- **WHEN** a page's script, or a script an attacker managed to load from the same origin, calls `fetch` or opens a WebSocket to `https://evil.example`
- **THEN** the policy blocks it; only requests to the page's own origin are allowed
