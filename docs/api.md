# Kohaku public API

In-app clients can file reports without a browser. Every path below is relative to a
project's **base**:

- `https://<main domain>/p/<slug>` — always works, also after the project moves to a
  custom domain. Use this one in apps you ship.
- `https://<custom domain>` — the project's own domain, if it has one.

Requests carry no cookies and need no account. JSON writes from a native client send
neither `Origin` nor `Sec-Fetch-Site`; a request from a web page on another origin gets
403 (the API is for apps, not for other websites). GET responses allow cross-origin
reads (`Access-Control-Allow-Origin: *`); preflights never get CORS headers.

## Errors

Every error is the HTTP status plus a JSON object:

```json
{
  "error": "invalid_field",
  "message": "The title must be 1 to 200 characters long.",
  "field": "title",
  "challenge": "…"
}
```

`field` names the refused field; `challenge` is a fresh challenge whenever the one you
sent was used up, so you can retry without asking for a new one.

| Status | `error`                  | Meaning                                                                                                             |
| ------ | ------------------------ | ------------------------------------------------------------------------------------------------------------------- |
| 400    | `invalid_json`           | Not a JSON object with string fields `title` and `pow`                                                              |
| 400    | `pow_invalid`            | Proof of work malformed, for another project, expired (10 minutes), unsolved or already used                        |
| 400    | `invalid_field`          | `purpose` of a challenge request is not `submit`, or a list's `status`, `kind` or `cursor` is not one of its values |
| 403    | `forbidden`              | Sent from a web page on another origin                                                                              |
| 404    | `not_found`              | No such project, or no public report with that number                                                               |
| 413    | `too_large`              | Body over 64 KiB                                                                                                    |
| 415    | `unsupported_media_type` | Not `Content-Type: application/json`                                                                                |
| 422    | `invalid_field`          | A field breaks its rule; see `field`                                                                                |
| 429    | `too_many_requests`      | More than 10 submissions per hour from your network                                                                 |
| 429    | `too_many_pending`       | 5 reports from your network already wait for review in this project                                                 |
| 503    | `project_not_accepting`  | 500 reports wait for review in this project                                                                         |
| 503    | `busy`                   | The server is busy; retry in a moment                                                                               |

## Verified email (projects that ask for an address)

On such a project a report needs an `email_token`:

1. `GET {base}/api/v1/challenge?purpose=email_code` → `{"challenge"}`; solve it as below.
2. `POST {base}/api/v1/otp/send` with `{"email", "pow"}` → `{"verification_id"}`. A
   6-digit code is mailed; it works for 10 minutes and 5 tries. At most 3 codes an hour go
   to one address (`429 too_many_codes`).
3. `POST {base}/api/v1/otp/verify` with `{"verification_id", "email", "code"}` →
   `{"email_token"}`, valid 30 minutes. A wrong code or address is `422 code_invalid`;
   no tries left or expired is `400 code_expired`: send a new code.
4. Add `"email_token"` to `POST {base}/api/v1/reports`. It works once; without it (or
   used, expired, for another project) the report is refused with `422 invalid_field`,
   `"field": "email_token"`.

Code sending and checking share a budget of 20 requests an hour per network.

## Read reports

Only public reports are listed: open, in progress, closed and fixed. A report waiting for
review, rejected as spam or hidden answers 404, like one that does not exist.
The priority maintainers set is not part of the API.

`GET {base}/api/v1/reports?status=open&sort=wanted&kind=bug&cursor=…` → `200`

```json
{
  "items": [
    {
      "number": 12,
      "kind": "bug",
      "title": "Crash when saving",
      "status": "open",
      "close_reason": null,
      "plus_one_count": 3,
      "created_at": "2026-09-24T10:00:00Z",
      "status_changed_at": "2026-09-24T12:00:00Z",
      "url": "https://bugs.example.org/r/12"
    }
  ],
  "next": "AAAAAAAAAAw"
}
```

- `status`: `open` (default), `in_progress`, `closed` or `fixed`; anything else is 400.
- `sort`: optional, only `wanted`: by +1 count, then number, both descending; only for
  `open` and `in_progress` of a project with +1 votes on, else 400. Counts change while you
  page, so in this order a report may appear twice or be skipped.
- `kind`: `bug` or `feature`, optional.
- `cursor`: the `next` of the previous page; `null` means there is no further page. Pages
  hold 50 reports: open, in progress and closed by number, newest first; fixed by when they
  were fixed, newest first. A report never appears twice while you page (except with
  `sort=wanted`).
- `close_reason` is set only for closed reports; `plus_one_count` is `null` when the
  project has +1 votes off. A fixed feature request is shown as "Implemented" on the pages;
  its `status` is `fixed` too.

`GET {base}/api/v1/reports/{number}` adds `body` (Markdown), `body_html` (sanitized HTML, as
on the page), `notes`, each `{"body", "body_html", "created_at"}`, oldest first, and
`screenshots`, the absolute URLs of its WebP screenshots, oldest first. Screenshots can only
be attached through the web form.

## Get a challenge

`GET {base}/api/v1/challenge?purpose=submit` → `200 {"challenge": "<text>"}`

`purpose` is `submit`, `email_code` (see above) or `plus_one` with `&report=<number>` for a
+1 on that report; any other combination is 400.

## Proof of work

A challenge is 99 characters of base64url. Find the smallest decimal counter `n` (0, 1,
2, …) such that SHA-256 of the challenge text immediately followed by `n` written in
ASCII digits starts with at least **19 zero bits**. The solution you send is
`<challenge>.<n>`. It takes 2^19 hashes on average: well under a second in native code.
Each challenge works once, for 10 minutes, for the project it was issued for; a server
restart invalidates outstanding ones (you then get `pow_invalid` and a new challenge).

## Submit a report

`POST {base}/api/v1/reports` with `Content-Type: application/json`:

```json
{
  "title": "Crash when saving",
  "body": "Steps:\n1. …",
  "kind": "bug",
  "pow": "<challenge>.<n>"
}
```

- `title`: 1–200 characters after trimming, one line, no control or invisible characters.
- `body`: optional, Markdown, at most 20 480 bytes; no HTML or images.
- `kind`: optional, `bug` (default) or `feature` where the project takes feature requests.

Success is `202 {}`. The report is private until a maintainer reviews it.

## +1 a report

Where the project has +1 votes on, an open or in-progress report takes one +1 per network
(an IPv4 address or an IPv6 /56) per day. Solve a `plus_one` challenge for the report
(**17 zero bits**; otherwise as above), then:

`POST {base}/api/v1/reports/{number}/plus-one` with `{"pow": "<challenge>.<n>"}` →
`200 {"plus_one_count": 4}`

A repeated +1 from the same network answers the unchanged count. Any other report, status
or project is 404. A network may post 30 +1s an hour, across all projects.

## Example client (Python 3, standard library only)

```python
import hashlib, itertools, json, urllib.request

BASE = "https://kohaku.example.org/p/demo"

def solve(challenge, bits=19):
    for n in itertools.count():
        digest = hashlib.sha256(f"{challenge}{n}".encode()).digest()
        if int.from_bytes(digest, "big") >> (256 - bits) == 0:
            return f"{challenge}.{n}"

with urllib.request.urlopen(f"{BASE}/api/v1/challenge?purpose=submit") as r:
    challenge = json.load(r)["challenge"]
report = {"title": "Crash when saving", "body": "Steps: …", "pow": solve(challenge)}
request = urllib.request.Request(
    f"{BASE}/api/v1/reports",
    data=json.dumps(report).encode(),
    headers={"Content-Type": "application/json"},
)
with urllib.request.urlopen(request) as r:
    print(r.status)  # 202
```

## The web form and its difficulty

The HTML form at `{base}/new` solves the same challenge in a web worker
(`static/pow-worker.js`, a small synchronous SHA-256) while the reporter types. The
difficulty was measured once in headless Chrome 151 on the development machine with 6×
CPU throttling (Lighthouse's low-end phone profile), over 200 challenges each:

| Bits        | Median | p95    | Max    |
| ----------- | ------ | ------ | ------ |
| 18          | 0.31 s | 1.18 s | 2.29 s |
| 19 (chosen) | 0.64 s | 2.23 s | 3.63 s |

20 bits would double the times and miss the p95 target of 4 s. The form script runs
under the release Content-Security-Policy without violations (no inline script;
`worker-src` falls back to `script-src 'self'`).
