# Kohaku

**Bugs, preserved in amber.** (_kohaku_, 琥珀, is Japanese for amber.)

Kohaku is a tiny, self-hosted bug report inbox for small developers: apps, SaaS,
game mods. Each project gets a public report form, a public list of known bugs with
a permanent **Fixed** section, and a JSON API for in-app reporting. Reporters never
need an account.

## Features

- **Public, moderated reports.** New reports stay private until a maintainer approves
  them. Spam never goes public.
- **Simple lifecycle.** Pending → open → in progress → fixed, or closed (won't fix /
  duplicate) with a public reason. Fixed bugs stay listed forever. Any report can be
  hidden again, edited (audited) or deleted by the admin.
- **Feature requests** (per project, off by default), moderated and listed like bugs.
- **Markdown descriptions**, strictly sanitized (no raw HTML, no remote images).
- **Screenshots** (per project, off by default), re-encoded to WebP with all metadata
  stripped and stored inside the database, with per-project quotas.
- **"+1" counter** so you can see which bugs hurt the most people (per project).
- **Optional reporter email verification** with a one-time code; verified reporters
  get notified when their bug is fixed.
- **Email notifications** for maintainers, batched so a spam wave is one mail, not 500.
- **Admin + invited maintainers** with per-project access, and TOTP two-factor login.
- **JSON API** for reporting from inside your app or mod.
- **Custom domains:** one instance can serve `bugs.pocetude.com` for one project and
  `bugs.reowls.de` for another, with HTTPS certificates obtained automatically.

## Security model

Kohaku accepts input from anyone on the internet, so it is built defensively:

- No reporter accounts. Proof-of-work, honeypot fields and per-IP rate limits stop
  bots without CAPTCHAs or third-party services.
- Server-rendered HTML with compile-time auto-escaping and a strict Content Security
  Policy (no inline scripts, no third-party anything).
- Uploaded images are decoded in memory-safe Rust under strict size and memory limits,
  then re-encoded; original bytes are never stored or served and never reach C code.
- Admin sessions: argon2id passwords, TOTP, `__Host-` cookies, CSRF tokens and
  Origin checks. Lockout after failed logins spares browsers you already logged in
  from, so nobody can lock you out of your own instance.
- A leaked database or backup alone yields no TOTP secrets: they are derived from a
  secret key that lives outside the database.
- Logs never contain emails, IP addresses, tokens or report text.
- Minimal, audited dependencies (`cargo deny` checks advisories, licenses, bans and
  sources in CI; advisories again in every release build); `unsafe` code is forbidden
  in Kohaku itself.
- Official images are published only after the maintainer approves each release, and
  are signed.

Found a vulnerability? Please report it privately via
[GitHub security advisories](https://github.com/Dakes/Kohaku/security/advisories/new),
not as a public issue.

## Deployment

Kohaku ships as a single static binary in a distroless Docker image (amd64 and arm64),
published to Docker Hub as `dakes/kohaku` for every release. Everything, screenshots
included, lives in one SQLite database in a single volume. **Docker Compose is the
supported way to run it**, and the repo ships a ready, hardened setup with Caddy for
automatic HTTPS. It needs Docker Engine 27 or newer.

First point your main domain's A/AAAA records at the server and open ports 80 and 443.

```sh
V=1.0.0                                       # the release you install
R=https://raw.githubusercontent.com/Dakes/Kohaku/refs/tags/$V
mkdir kohaku && cd kohaku
curl -fsSLO $R/docker-compose.yml
curl -fsSLO $R/Caddyfile
curl -fsSL  $R/.env.example -o .env
chmod 600 .env                                # it holds your secrets
mkdir data                                    # Kohaku runs as uid 65532 in the container:
docker run --rm -v "$PWD/data:/data" alpine:3 sh -c 'chown 65532:65532 /data && chmod 700 /data'

head -c 32 /dev/urandom | base64              # your new KOHAKU_SECRET
$EDITOR .env                                  # domain, KOHAKU_SECRET, mail sender, SMTP

docker compose up -d
docker compose exec kohaku kohaku admin create --email you@example.org
```

Kohaku sends mail through your provider's SMTP server (TLS required); it needs no mail
server of its own. Put the SMTP password in single quotes (`KOHAKU_SMTP_PASSWORD='…'`)
so Compose takes it literally. Both secrets are visible to anyone who can run `docker
inspect` on the host, which only root and the `docker` group can, and they control the
host anyway.

**The data folder must belong to Kohaku before the first start.** Kohaku runs as uid
65532 without any privileges, so it cannot take over a folder Docker created. The
`docker run … chown` line above does that, and works with rootless Docker too. To keep
the data elsewhere, change `./data` in the volume line of `docker-compose.yml` and run
the same line with your folder in place of `$PWD/data`. If the step was skipped, Kohaku
exits with `cannot lock /data/kohaku.lock (permission denied)`. On the host the folder
then shows a foreign owner (65532, or a subordinate uid with rootless Docker) and needs
root to read.

`admin create` prints a single-use setup link, valid for one hour. Open it to set your
password and enroll two-factor authentication; no password ever goes on the command
line.

The install files come from the release tag, not `main`. `docker compose pull` updates
the image but never these files; release notes say when they changed.

**Keep `KOHAKU_SECRET` safe and back it up separately** (e.g. in a password manager).
Kohaku refuses to start without it. If it is lost, create a new one and run `docker compose run --rm
kohaku kohaku admin rekey` with Kohaku stopped; everyone re-enrolls two-factor login.
A backup only starts with the secret it was made with.

**Verify the image** (optional) with [cosign](https://docs.sigstore.dev/): every
release is signed from the GitHub release workflow. The exact command is in
[docs/releasing.md](docs/releasing.md#verifying-an-image).

**Custom domains per project:** first point a DNS record (e.g. `bugs.example.org`) at
the server, then enter it in the project settings. Caddy gets the certificate on the
first visit; Kohaku tells it which domains are allowed, so nobody else can make your
server request certificates. Remove domains whose DNS no longer points at the server.
The admin area stays on your main domain only; ideally put it on a domain that no
project domain or other service shares. In-app clients should use the main-domain API
base `https://<main domain>/p/<slug>/api/v1`, which keeps working if a project's domain
changes.

What the shipped `docker-compose.yml` does for you:

- **Only Caddy is exposed** (ports 80/443). Kohaku sits on a private dual-stack
  network that only it and Caddy join, and trusts forwarded client IPs only from that
  network. (It is not a Compose `internal: true` network, which would cut off mail and
  certificates.) The subnets and `KOHAKU_TRUSTED_PROXIES` sit next to each other in
  `docker-compose.yml` and change together.
- **Data beside the file:** Kohaku's database and backups in `./data`, Caddy's
  certificates in `./caddy`.
- **Hardened containers:** read-only root filesystems, all capabilities dropped (Caddy
  keeps only the right to bind 80/443), `no-new-privileges`, non-root Kohaku, memory
  limits, healthcheck, size-capped logs. Certificates live in named volumes.
- **No empty secrets:** `docker compose up` stops with a hint while `KOHAKU_SECRET` or
  `KOHAKU_SMTP_PASSWORD` is empty.
- **Safe updates:** the image is pinned to the major version (e.g. `dakes/kohaku:1`), so
  `docker compose pull && docker compose up -d` brings fixes but never a breaking
  release. Migrations run automatically at startup, after Kohaku saves a copy of the
  database in `/data/backups/`.
- **No insecure defaults:** Kohaku refuses to start while a required setting is
  missing or still has its example value.

**Already running Traefik, nginx or another proxy?** Remove the `caddy` service, attach
`kohaku` to your proxy's network, set `KOHAKU_TRUSTED_PROXIES` to your proxy's exact
address, and make the proxy pass the client address. For nginx:

```nginx
proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;
```

(NixOS: `recommendedProxySettings = true;`). Never publish Kohaku's port beyond the
proxy network, and don't let the proxy or a CDN cache `/admin`, `/p`, `/api` or
screenshots. Proxy access logs contain one-time links and IP addresses; keep their
retention short.

**Backups:** one database file is the whole backup (keep `KOHAKU_SECRET` alongside it,
stored separately). Kohaku streams a consistent snapshot while running;
copy the file off the host:

```sh
(umask 077; docker compose exec -T kohaku kohaku backup - > kohaku-$(date +%F).db)
```

**Restore** with the service stopped:

```sh
docker compose stop kohaku
docker compose run --rm -T kohaku kohaku restore - < kohaku-2026-09-23.db
docker compose start kohaku
```

**Rolling back an update:** stop Kohaku, list the `pre-migrate-…` copies with
`docker compose run --rm kohaku kohaku restore --list`, restore one with
`docker compose run --rm kohaku kohaku restore /data/backups/pre-migrate-…`, pin the
previous exact version in `docker-compose.yml` (e.g. `dakes/kohaku:1.2.3`) and start it.
A newer database refuses to run on an older Kohaku. Erased data can survive in older
backups and volume snapshots.

`restore --list` prints the file names in `/data/backups`, one per line: the
`pre-migrate-v{version}-{unixtime}.db` copies Kohaku keeps (the two newest) and any backups
you wrote there. Every backup and pre-migration copy keeps whatever was deleted after it
was made, until you delete that file.

Caddy publishes ports 80 and 443; set `KOHAKU_HTTP_PORT` and `KOHAKU_HTTPS_PORT` in `.env`
to use others (rootless Docker cannot publish ports below 1024).

Everything lives in `./data` (database, backups) and `./caddy` (certificates) next to
`docker-compose.yml`; back up or delete those folders to back up or delete the instance.

## First start and users

After the first `docker compose up -d`, create the admin account. The command prints a
setup link that works once, for one hour; it is never mailed:

```sh
docker compose exec kohaku kohaku admin create --email you@example.org
```

Open the link, choose a password and set up two-factor login, which the admin must use.
There is exactly one admin; the command refuses to make a second one.

**Maintainers** join by invitation: under **Users**, enter their address and tick the
projects they may work on. They get a mail with a link valid for 48 hours, choose a
password and can sign in; you get a mail when an invitation is accepted. Pending
invitations are listed there and can be revoked; inviting the same address again
replaces the earlier invitation. A maintainer sees only the projects granted to them;
change their projects on their page under **Users**. The same page disables an account
(signing it out at once) and enables it again. **Users** also has the switch
"Maintainers must use two-factor login", off at first: turning it on signs out every
maintainer without it, who then needs a 2FA reset (below) to set it up.

**Lost authenticator app:** for a maintainer, press **Reset 2FA** on their page and hand
them the setup link it shows; for the admin (or anyone), on the server:

```sh
docker compose exec kohaku kohaku admin reset-2fa --email you@example.org
```

Either signs the account out, removes its two-factor login and recovery codes and makes
a one-hour setup link, with which they choose a new password (and set up the app again
where required).

**Lost `KOHAKU_SECRET`:** two-factor login derives from it, so a backup only runs with
the secret it was made with. With a lost secret, set a new one in `.env` and, with
Kohaku stopped, run

```sh
docker compose stop kohaku
docker compose run --rm kohaku kohaku admin rekey
docker compose start kohaku
```

It signs everyone out, removes every two-factor login and prints, for each account that
had one, its address and a setup link, one per line.

## Signing in

The admin area is at `https://<main domain>/admin`, on the main domain only. One form
takes your email address, password and, once two-factor login is on, the code from your
authenticator app (or a recovery code). Every failed sign-in gets the same message,
whatever was wrong. Sessions end after 12 hours without use and after 7 days at the
latest.

**Two-factor login** is required for the admin and optional for maintainers, unless the
admin requires it for them too. Turn it on
under **Account**: scan the QR code with any authenticator app (FreeOTP+, Aegis, Google
Authenticator, …) and type back a code. You then get 10 recovery codes, shown once; each
works once in place of a code. Keep them somewhere safe. Turning two-factor login on
signs out your other sessions. Changing your password, setting up a new app, turning
two-factor login off and making new recovery codes all ask for your current password
and code again.

**Lockout:** after 10 failed sign-ins from browsers that never signed in to the account,
it is locked for 15 minutes and you get one mail about it (at most one a day). Browsers
you signed in with before carry a cookie that exempts them, so nobody can lock you out
of your own account; they have their own limit of 20 failures per hour.

**Forgot your password?** Maintainers can ask for a reset link on the sign-in page; it
arrives by mail, works once and expires after one hour. It never turns off two-factor
login and signs out every session. The admin, and anyone locked out, recovers from the
command line:

```sh
docker compose exec kohaku kohaku admin unlock --email you@example.org          # ends the lock
docker compose exec kohaku kohaku admin reset-password --email you@example.org  # prints a reset link
```

`reset-password` prints a one-hour link and mails nothing; open it to set a new
password. Both commands are recorded in the audit log.

## Projects

Every report belongs to a project. The admin creates, changes and deletes projects under
**Projects** in the admin area; maintainers never see these pages. A project has:

- a **slug** (`a-z`, `0-9` and `-`, at most 40 characters) used in its paths. It cannot
  be changed later, because links and API clients depend on it;
- a **name**, shown to reporters;
- optionally a **custom domain**, a privacy notice and a security contact;
- **switches**: screenshots, feature requests, required email verification (all off at
  first) and +1 votes (on at first).
- a **theme**: one of eight colour themes (amber at first) for its public pages and its
  pages in the admin area. Every theme has a light and a dark look; each visitor picks
  System, Light or Dark at the top of any page, remembered in their browser only.

Projects can also be created from the command line, for scripted setups:

```sh
docker compose exec kohaku kohaku project create demo --name "Demo app" --host bugs.example.org
```

`--host` is optional. The command refuses a taken slug or domain and exits 1.

**Custom domains:** point the domain's DNS at the server first, then enter it in the
project settings (or pass `--host`). It works as soon as the change is saved, or within
2 seconds when made from the command line. Caddy gets its certificate on the first
visit. Links to `https://<main domain>/p/<slug>/…` then redirect to the project's domain,
except the API under `/p/<slug>/api/`. Browsers may cache that redirect for an hour, so
after moving a project to another domain, old links can take up to an hour to follow.

**Deleting a project** deletes its reports and everything else stored for it. To
confirm, you type its slug. Only restoring a backup brings a deleted project back.

## Reporting

Anyone can report a bug without an account at `https://<main domain>/p/<slug>/new`, or
`https://<custom domain>/new` for a project with its own domain. Where the project takes
feature requests, the form asks whether it is a bug or a feature request. The form shows
the project's privacy notice and security contact, if set.

The form needs JavaScript: while the reporter types, the browser does a few seconds of
work (a proof of work) that makes mass spam expensive. Reports stay private until a
maintainer reviews them. Each network may have 5 reports waiting for review per project
and send 10 reports an hour; a project with 500 waiting reports closes its form until
the queue shrinks. Kohaku stores no email or IP address with a report.

Apps can file reports through the JSON API; see [docs/api.md](docs/api.md).

### +1 votes

Where a project has **+1 votes** on (the default), visitors can press "+1" on open and
in-progress reports to say they are affected too, and the Open and In progress lists can
be ordered by "most wanted". Kohaku counts one +1 per network (an IPv4 address or an IPv6
/56) per report per day, without storing who voted: it keeps a keyed hash under a key that
exists only in memory and is replaced every day, when the old votes are deleted. The button
needs JavaScript for a brief proof of work. Counts are a signal, not a guarantee.

### Screenshots

Switch **screenshots** on in a project's settings to let reporters attach up to 3 PNG,
JPEG or WebP images of at most 8 MB each to a report (the web form only, not the API).
Kohaku decodes each image in memory-safe code, scales it down to 2560 pixels on the
longest side if it is larger, and stores it as a new WebP inside the database. The
uploaded file and all of its metadata (camera, location, …) are discarded. Very large or
unusual images are refused: more than 24 megapixels, progressive JPEGs above about
11 megapixels, lossless, animated or transparent WebPs (save those as PNG), and lossy
WebPs above about 20 megapixels.

Screenshots become public with their report; rejecting a report as spam deletes them at
once, and maintainers can delete single screenshots on the report page. Storage is
limited per project and for the whole instance (`KOHAKU_SCREENSHOT_QUOTA_PROJECT_MIB`,
`KOHAKU_SCREENSHOT_QUOTA_INSTANCE_MIB`, see [Configuration](#configuration)). When a
quota is full, the form takes text only and the admin area says which quota is full.

## Moderation

Maintainers see the projects granted to them on `/admin`, with their pending, open and
in-progress counts. A project's page is a **board**: columns Pending, Open, In progress,
Fixed and Closed, each with up to 50 cards and a link to the full list. Drag a card to
another column to move it, or use its menu (which also works from the keyboard, on
touch screens and without JavaScript); closing asks for the public reason. **List** shows
one status at a time, spam and hidden reports included. A pending report shows its links
as plain text, and how many pending reports came from the same network (never the
network itself).

- **Priority:** None, Low, Medium, High or Urgent, set on the report page or a card. The
  Open and In progress columns sort by it. It is for maintainers only: no public page or
  API shows it, and public order ignores it.

- **Approve** makes a report public; **Reject as spam** keeps it private and deletes it
  after 30 days. Spam floods go away in bulk: the selected reports, every pending report
  from one report's network, or every pending report, after a page that states the count.
- Public reports move between **Open**, **In progress**, **Fixed** and **Closed** (with a
  public reason, such as "duplicate of #12"), and can be reopened. **Hide** takes any
  report out of public view; hidden reports are never deleted automatically.
- Maintainers can fix up the title and description, turn a bug report into a feature
  request and back (where the project takes feature requests), and add public notes. The
  audit log records who did what; the public sees notes without an author.
- Only the admin deletes a report for good. Its number is never used again.

The public sees the approved reports at `https://<main domain>/p/<slug>/` (or the
project's own domain) as a read-only board, and under **List** in tabs Open, In progress,
Closed and Fixed — "Fixed / Implemented" where the project takes feature requests, which
then show a Bug or Feature label. On the main domain, a **Manage** link there leads maintainers to
the same project or report in the admin area.

**Audit log:** the admin reads every recorded change (by the admin, maintainers and the
command line) under **Audit log** in the admin area (`/admin/audit`), newest first, and can
filter it by action and by target. Entries hold ids only and are kept for a year; accounts
and projects they name are shown as they are now, or as no longer existing.

## Reporter email

A project can ask reporters for an email address (**Reporters must verify an email
address** in its settings). The form then first sends a 6-digit code, which works for 10
minutes and 5 tries; after that the reporter fills in the report. Each address gets at most
3 codes an hour. The verified reporter gets a mail when the report is approved, in
progress, fixed (or implemented) and closed, each with a link that stops the mail and
deletes the address; mail programs offer it as a one-click "unsubscribe".

Kohaku keeps the address only while it serves the reporter: it is deleted 30 days after
the report is fixed, closed, hidden or rejected, when the reporter unsubscribes, and with
the report. On a reporter's request the admin erases it at once from the report's page.
Backups and volume snapshots made before still hold it until they are deleted, so keep
backups only as long as you need them.

## Mail to the admin and maintainers

When reports wait for review, the admin and every maintainer granted the project get a
"reports waiting" mail with the project's name, how many reports wait and a link to them.
It carries nothing a reporter wrote. A spam wave becomes one mail: each person gets at
most one per project every 10 minutes, with the count as of the latest report.

Switch it off per project under **Account → Mail**. A maintainer whose grant is removed
stops getting it at once. Kohaku also mails account warnings (password changed, sign-in
locked, invitation accepted); those cannot be switched off.

## Configuration

Kohaku reads its settings only from environment variables (with Compose: `.env`). There
is no configuration file and no setting on the command line. Values are used exactly as
written, never trimmed or corrected. On a problem Kohaku lists every broken setting and
exits before touching the data directory. A required setting set to the empty string
counts as missing. Commands other than `serve` read only what they need: `backup` and
`admin unlock` only `KOHAKU_SECRET`; `project create` and the other `admin` commands
(`reset-password`, `create`, `reset-2fa`, `rekey`) also `KOHAKU_BASE_URL`.

| Setting                                |                          | Format                                                                                                                                                                                                                                                                    |
| -------------------------------------- | ------------------------ | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `KOHAKU_BASE_URL`                      | required                 | `https://host` or `https://host:port`: lowercase DNS name (punycode for international names), no IP address, no path or trailing `/`, port not 443. Compose builds it from `KOHAKU_DOMAIN`.                                                                               |
| `KOHAKU_TRUSTED_PROXIES`               | required                 | `none`, or a comma-separated list without spaces of your reverse proxy's **exact addresses** (e.g. `10.231.7.2,fd4b:7a1c:2e90:1::2`, set by Compose). CIDR blocks such as `10.231.7.0/29` only as a last resort: every address in the block may claim any client address. |
| `KOHAKU_SECRET`                        | required, secret         | Standard base64 with `=` padding of at least 32 random bytes: `head -c 32 /dev/urandom \| base64`.                                                                                                                                                                        |
| `KOHAKU_SMTP_HOST`                     | required                 | Your provider's SMTP server name (no IP address, port or scheme). Its certificate is verified.                                                                                                                                                                            |
| `KOHAKU_SMTP_PORT`                     | required                 | 1-65535, usually 587 (`starttls`) or 465 (`implicit`).                                                                                                                                                                                                                    |
| `KOHAKU_SMTP_TLS`                      | required                 | `starttls` or `implicit`. Mail is never sent without verified TLS.                                                                                                                                                                                                        |
| `KOHAKU_SMTP_USERNAME`                 | required                 | No control characters.                                                                                                                                                                                                                                                    |
| `KOHAKU_SMTP_PASSWORD`                 | required, secret         | No control characters.                                                                                                                                                                                                                                                    |
| `KOHAKU_SMTP_FROM`                     | required                 | Sender address, bare `name@domain` (no display name).                                                                                                                                                                                                                     |
| `KOHAKU_PUBLIC_MAIL_PER_HOUR`          | optional, default `60`   | Mails per hour that unauthenticated visitors may cause, instance-wide. 1-4294967295, no leading zeros. Raise it if your SMTP provider allows more.                                                                                                                        |
| `KOHAKU_SCREENSHOT_QUOTA_PROJECT_MIB`  | optional, default `256`  | Screenshot storage per project, in MiB. 1-1048576, no leading zeros.                                                                                                                                                                                                      |
| `KOHAKU_SCREENSHOT_QUOTA_INSTANCE_MIB` | optional, default `1024` | Screenshot storage for all projects together, in MiB. 1-1048576, no leading zeros. Size your disk and backups for it.                                                                                                                                                     |

Development builds (`just dev`) print mail instead of sending it: there, only
`KOHAKU_SMTP_FROM` is read and the other SMTP settings must be unset.

## Development

Two supported setups, both using the toolchain pinned in `rust-toolchain.toml`:

```sh
# Nix (flake devShell, includes all dev tools)
nix develop -c $SHELL   # your own shell (zsh, fish, ...) with the dev tools
direnv allow            # or: load them automatically on cd (direnv + nix-direnv)

# Anywhere else
rustup toolchain install                 # the toolchain from rust-toolchain.toml
npm i -g @fission-ai/openspec@2.2.0      # the OpenSpec version the flake pins
```

Elsewhere, also install `just`, `watchexec-cli` and `cargo-deny` with
`cargo install --locked <crate>@=<version>` at the versions listed in
`docs/dependencies.md` (the ones the flake provides).

`just dev` runs Kohaku on http://localhost:8080 and reloads open pages after every
change. It needs no mail server: development builds print every mail to the terminal
instead of sending it. Its data lives in `./data`, its secret in `.env.dev`.

`just kohaku <command>` runs any `kohaku` command against that dev instance, in a second
terminal while `just dev` runs. To get an admin account:

```sh
just kohaku admin create --email you@example.org
```

Open the printed link, choose a password and scan the QR code with an authenticator app,
then sign in at http://localhost:8080/admin/login. `just kohaku project create demo --name
Demo` makes a project; the report form is then at http://localhost:8080/p/demo/new.

`just shots` takes screenshots for visual review. It starts a throwaway instance with sample projects and reports, then saves every page in light and dark, at 1440 and 320 px wide, to `target/shots/png`. It needs Docker and a free port 8080, so stop `just dev` first. To capture only some pages, pass a regex on page names: `just shots 'report|login'`. Chromium runs in a Docker image built from `scripts/shots.Dockerfile`, pinned by digest and hashes.

Specs come before code. To work on a feature:

```sh
openspec list        # changes in flight
openspec view        # dashboard of specs and changes
```

Contributor and AI-agent guidelines: [AGENTS.md](AGENTS.md).

## License

[AGPL-3.0-or-later](LICENSE). If you run a modified Kohaku as a service for
others, you must offer them its source.
