# Design

## Context

Builds on `report-submission` (PoW, used set, insert), `moderation` (transitions), the
per-address bucket from `admin-auth`. Design §6 Email OTP and §9 are the source.

## Decisions

**D1. Schema (`migrations/0008_reporter_verification.sql`).** `email_codes(verification_id
BLOB PRIMARY KEY, project_id → projects CASCADE, email_mac, code_mac, attempts, expires_at)`;
`report_contacts(report_id PRIMARY KEY → reports CASCADE, email)`; `contact_tokens(token_hash
PRIMARY KEY, report_id → report_contacts CASCADE)` (D6.1);
`ALTER TABLE outbox ADD COLUMN report_id INTEGER REFERENCES reports ON DELETE CASCADE`.

**D2. Keys.** Per-boot `kohaku/otp` (code and address MACs) and `kohaku/verified-email`
(token: MAC over project id, verification id, address and expiry, plus those fields,
base64url). Both in §5's inventory already (OTP key, verified-email key).

**D3. Pages.** On a `require_email` project `GET /new` shows the address step first
(address, PoW for `email_code`); `/verify/send` renders the code step; `/verify/check`
renders the report form with the token in a hidden field. All forms post normally
(report-submission D6).

**D4. Status mail.** Queued by the transition function when the target status is one of the
four and a contact exists; kind `reporter_status` (mail kinds are lowercase letters and `_`), normal priority, 24 h; subject
`[<project name>] Report #<n> "<title>" is <status>` built with the mail-outbox text rules.

**D5. Unsubscribe.** Main-host routes, `read` class, exempt from rule 3 by declaration, body
not parsed; the token is looked up by SHA-256.

**D6. Deviations found while implementing.**

1. **One unsubscribe token per status mail.** A contact's token is stored only as SHA-256,
   so a later mail cannot repeat it; each status mail gets a new token (`contact_tokens`,
   deleted with the contact), and any of them unsubscribes.
2. **Status mail is token-bearing.** Its body and `List-Unsubscribe` header carry a token,
   so the row is deleted when sent (mail-outbox), like a reset link. The link travels in
   `outbox.unsubscribe_url`, from the URL builder only.
3. **Erasure removes every queued mail to the address,** the report's and an unsent code
   mail alike, so the database holds no copy of it after the checkpoint.
4. **The unsubscribe POST takes its `read` token itself:** the `read` class covers GET and
   HEAD only, and a class of its own would change the request-limits spec.
5. **`Multipart::Ignored`** is the route declaration for "accepted, never parsed".
6. **A token on a project that asks for no address is ignored**, never stored.
7. **Giving up a reporter mail stops its secret**: the row's `secret_ref` names the code's
   verification id or the unsubscribe token's hash, which the kind's give-up deletes.
8. **Code sending spends the per-address token before the budget**, as the password reset
   does: a refused budget still costs that address one of its 3 codes an hour, which only
   the sender's own network can cause.
9. **Status wording**: a reopened or unhidden report reads "open again"; only a first
   approval reads "approved and public".

## Risks / Trade-offs

- [A restart invalidates outstanding codes and tokens] → Intended (§5): no replay after
  restart; the reporter requests a new code.
- [Reporters on shared networks share the `otp` bucket] → 20 per hour per /64.

## Migration Plan

Migration 8. Rollback before a release: revert.
