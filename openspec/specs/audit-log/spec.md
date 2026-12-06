# audit-log Specification

## Purpose

Append-only, ids-only trail of every state-changing admin action and CLI command, kept
for 365 days (design baseline §4 `audit_log`). Viewing it is added by a later change.

## Requirements

### Requirement: Audited actions

Every state-changing admin action (by a signed-in admin or maintainer) and CLI command
SHALL record audit entries whose action identifier, target type and ids the change adding
it defines. The actions so far are listed in the requirements that follow, each with target
type `user` and the account's id unless stated otherwise.

#### Scenario: Default target is the account

- **WHEN** a signed-in user ends their other sessions
- **THEN** one `user.sessions_end` entry is recorded with the user as actor, target type `user` and the user's id

### Requirement: Audited instance actions

These instance-wide actions SHALL be recorded:

- `instance.restore`: `kohaku restore` (target `instance`);
- `instance.require_2fa`: the admin switches "require 2FA for maintainers" (target
  `instance`);
- `instance.rekey`: `kohaku admin rekey` (target `instance`).

#### Scenario: Instance-wide switch recorded

- **WHEN** the admin turns "require 2FA for maintainers" on
- **THEN** one entry is recorded with label `admin`, the admin's id, action `instance.require_2fa`, target type `instance` and no target id

### Requirement: Audited account setup and invitations

These account actions SHALL be recorded:

- `user.create`: `kohaku admin create`;
- `user.setup`: a setup link is used, the account as actor;
- `invite.create`, `invite.revoke`: the admin invites or revokes (target type `invite`, the
  invitation's id);
- `invite.accept`: an invitation is accepted, the new account as actor and target.

#### Scenario: Invitation sent and accepted

- **WHEN** the admin invites an address and the invitation is then accepted
- **THEN** an `invite.create` entry names the admin as actor with target type `invite` and the invitation's id
- **AND** an `invite.accept` entry names the new account as actor (label `maintainer`) and as target (target type `user`)

### Requirement: Audited account management

These account actions SHALL be recorded:

- `user.unlock`: `kohaku admin unlock`;
- `user.reset_link`: `kohaku admin reset-password`;
- `user.totp_reset`: `kohaku admin reset-2fa` or the admin's "Reset 2FA";
- `user.grants`, `user.disable`, `user.enable`: the admin changes a maintainer's grants,
  disables or re-enables the account.

#### Scenario: Admin and CLI manage accounts

- **WHEN** the admin disables maintainer 7, and `kohaku admin unlock` unlocks locked account 8
- **THEN** a `user.disable` entry is recorded with label `admin`, the admin's id, target type `user` and target id 7
- **AND** a `user.unlock` entry with label `cli`, no actor id, target type `user` and target id 8

### Requirement: Audited self-service actions

These account actions SHALL be recorded:

- `user.password_change`: a signed-in user changes their password;
- `user.password_reset`: a password set through a reset link, the account as actor;
- `user.totp_enable`, `user.totp_disable`, `user.recovery_codes`: enrolling or re-enrolling
  TOTP, disabling it, regenerating recovery codes;
- `user.sessions_end`: a user ends their other sessions;
- `user.notify`: a user switches mail for a project on or off.

#### Scenario: Password set through a reset link

- **WHEN** a maintainer sets a new password through a reset link
- **THEN** one `user.password_reset` entry is recorded with the account as actor and as target (target type `user`)

### Requirement: Audited project actions

The project actions SHALL be recorded:

- `project.create`, `project.update`, `project.delete`: the admin or `kohaku project create`
  creates a project, changes any of its fields or deletes it (target type `project`).

#### Scenario: Project created from the command line

- **WHEN** `kohaku project create` creates a project
- **THEN** one entry is recorded with label `cli`, no actor id, action `project.create`, target type `project` and the new project's id

### Requirement: Audited report actions

These report actions SHALL be recorded, each with target type `report`:

- `report.approve`, `report.reject`, `report.status`: approving, rejecting as spam (once per
  report in bulk actions), and every other status transition;
- `report.edit`, `report.kind`, `report.delete`: editing title or body, changing the kind,
  permanent deletion by the admin;
- `report.priority`: setting or clearing a report's priority.

#### Scenario: Bulk rejection

- **WHEN** a maintainer rejects 3 selected pending reports in one bulk action
- **THEN** three `report.reject` entries are recorded, one per report, each with target type `report` and that report's id

### Requirement: Audited note, contact and screenshot actions

These actions SHALL be recorded:

- `note.create`, `note.edit`, `note.delete`: public notes (target type `note`);
- `report.erase_contact`: the admin erases a report's contact (target type `report`);
- `screenshot.delete`: a maintainer deletes a screenshot (target type `screenshot`).

#### Scenario: Screenshot deleted

- **WHEN** a maintainer deletes screenshot 9 of a report
- **THEN** one `screenshot.delete` entry is recorded with the maintainer as actor, target type `screenshot` and target id 9

### Requirement: Unaudited requests

Nothing but the state-changing actions listed above SHALL record an entry, notably not:

- an action that ends without changing stored state (refused, invalid or failed);
- routes needing neither a session nor an invite, reset or setup token (public pages,
  report forms, public JSON API, one-click unsubscribe, landing page, internal endpoints,
  login and reset requests);
- signing in and out, failed logins, locks, lockout mail and recording a session's use.

#### Scenario: Anonymous request flood

- **WHEN** an attacker sends GET and POST requests with arbitrary paths, headers and bodies to every main-host route, `/admin/…`, unknown hosts, `/healthz` and `/.well-known/kohaku/tls-ask`
- **THEN** the number of audit entries is unchanged

### Requirement: Unaudited commands and background work

No entry SHALL be recorded for `kohaku healthcheck`, `backup <file>`, `backup -`,
`restore --list`, `serve` startup and the server's own work (startup migrations, retention,
outbox delivery, DB maintenance).

#### Scenario: Read-only commands and background work

- **WHEN** an operator runs each read-only command above, `kohaku serve` starts and migrates an existing database, and the outbox worker sends a mail or gives up on one
- **THEN** the number of entries in the live database is unchanged

### Requirement: Entry fields

Each entry SHALL have exactly these fields:

- actor label `cli`, `admin` or `maintainer`, and actor id, an integer absent if and only
  if the label is `cli`;
- action and target type (`instance` for the whole instance): one or more `.`-joined
  segments, each a lowercase ASCII letter then zero or more lowercase ASCII letters, digits or `_`;
- target id: integer, absent if and only if the target type is `instance`;
- time: UTC commit time of the change, one-second resolution.

#### Scenario: Entry read back

- **WHEN** an entry is recorded for user 7 as `maintainer`, action `sample.update`, target type `sample`, target id 42
- **THEN** it reads back with exactly those values plus the UTC commit time, and no other field

### Requirement: Entry actor

A CLI command SHALL record the label `cli`, an admin action the acting user's id and role at
that time; neither SHALL change afterwards, whatever happens to the user.

#### Scenario: Actor kept after the account is disabled

- **WHEN** maintainer 7 approves a report and the admin then disables their account
- **THEN** the `report.approve` entry still reads label `maintainer` and actor id 7

### Requirement: Entries checked by the database

The database itself SHALL refuse an entry that breaks any rule of Entry fields or Entry
actor, failing the recording action without changing stored state.

#### Scenario: Malformed, inconsistent or attacker-supplied values refused

- **WHEN** the action or target type is empty or has `@`, whitespace, an uppercase letter or a segment starting with a digit or `_`; the label is another value; actor id presence contradicts the label; target id presence contradicts the target type; an id is not an integer; or a code path passes attacker text such as `victim@example.com`, `203.0.113.7` or `Crash on start` as action, target type or target id
- **THEN** the database refuses the entry and the action fails without changing stored state

### Requirement: Ids only

Entries SHALL identify actors and targets by id only and record that a change happened,
never the values before or after it. They SHALL NOT contain email addresses, IP addresses,
network prefixes or values derived from them, report titles, bodies, notes or close
reasons, project names or slugs, host names, tokens, passwords, codes, or any part of a
request (path, query string, header value, body).

#### Scenario: Restore entry carries no file name or content

- **WHEN** an operator restores `victim@example.com-203.0.113.7.db`, whose rows contain the attacker-supplied text `Crash on start`
- **THEN** no entry the restore records contains those strings or any part of the file's path

### Requirement: Recorded together with the change

An entry SHALL be committed in the same database transaction as the change it records: a
committed change always has its entries, a rolled-back change leaves none, and if an entry
cannot be recorded the action SHALL fail and its change be rolled back.

#### Scenario: Entry and change are atomic

- **WHEN** an audited action commits, fails after recording its entry but before committing, or fails to record its entry (e.g. the database refuses it)
- **THEN** no reader ever sees the change without its entries; on failure the action reports it and neither change nor entry is stored

### Requirement: Entries outlive actors and targets

Entries SHALL hold no reference the database checks or cascades: an entry naming an actor
or target id that does not or no longer exists is stored and kept, and deleting, disabling
or changing any record never removes or alters an entry. An id that can appear in an entry
SHALL never be given to a different record of the same kind, even after deletion; in this
change no entry names a record, so the rule binds every kind later changes' entries name.

#### Scenario: Entry naming a missing record is kept

- **WHEN** an entry names actor and target id 999 that never existed, or 7 and 42 whose records (test-suite tables here) are then deleted
- **THEN** it is stored and reads back unchanged

#### Scenario: New record after deleting the newest one

- **WHEN** the highest-id record of a kind that entries name (a test-suite table here) is deleted and a new one is created
- **THEN** the new id was never used by that kind and no existing entry names the new record

### Requirement: Append-only

A committed entry SHALL never be modified and SHALL leave the live database only with the
whole database on `kohaku restore`, or through retention runs (see data-storage), which
delete exactly the entries whose time is more than 365 days before the run and record no
entry about it. No route on any host and no CLI command SHALL modify or delete individual
entries; the database itself SHALL refuse any field change and any deletion of an entry
≤ 365 days old.

#### Scenario: Retention purges only old entries

- **WHEN** the retention job runs with one entry 366 days old and one 364 days old
- **THEN** only the 366-day-old entry is deleted and no new entry is created

#### Scenario: Attacker tries to rewrite or erase a recent entry

- **WHEN** every route and CLI command other than `kohaku restore` is exercised, and an attacker who can make the application run statements on the audit log (e.g. through a bug) changes any field of an entry, such as its actor, or deletes one 364 days old
- **THEN** no entry is modified or deleted; the database refuses the attacker's statements

### Requirement: Restore is audited

A successful `kohaku restore <file>` or `kohaku restore -` SHALL leave the live database
holding exactly the restored file's entries, unchanged (none carried over from the
replaced database), plus one new entry committed with the restored data: label `cli`, no
actor id, action `instance.restore`, target type `instance`, no target id, restore time.

#### Scenario: Restore leaves a trace

- **WHEN** an operator restores a backup whose audit log holds 12 entries
- **THEN** the live database holds exactly those 12, unchanged, plus the one `instance.restore` entry

### Requirement: Restore entry recorded first

The `instance.restore` entry SHALL be recorded in the restored database before that replaces
the live one; a restore that fails for any reason, this recording included, SHALL keep the
live database in place and record no entry anywhere.

#### Scenario: Failed restore records nothing

- **WHEN** the instance lock is held, an attacker-supplied file fails the integrity check, or the file passes it but cannot take the entry (e.g. an SQLite database without an audit log)
- **THEN** the restore exits non-zero, the live database is unchanged and no entry is recorded in it or in any other file

### Requirement: Viewing the audit log

The admin SHALL read the audit log at `/admin/audit` (404 for maintainers), newest first, 50
entries per page with a keyset cursor on the entry id, filterable by action and by target
type and id. Viewing SHALL change nothing and record no entry. A malformed cursor or filter
SHALL get 400.

#### Scenario: Maintainer or attacker probes the log

- **WHEN** a maintainer requests `/admin/audit`, and the admin's browser requests `?cursor=%ff&action=<script>`
- **THEN** the maintainer gets 404, the admin gets 400, and neither request adds an entry

### Requirement: Audit log entry display

Each entry SHALL show its time (UTC), actor label, action and target as stored, plus, looked
up when the page renders and never stored, the current email of an account or the current
slug of a project it names, or "deleted" when that record no longer exists.

#### Scenario: Entries survive deleted records

- **WHEN** the admin views entries naming a project that was since deleted and a maintainer who was since disabled
- **THEN** both entries are listed with their ids, the project shown as "deleted" and the maintainer with their current address
