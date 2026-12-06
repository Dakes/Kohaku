# Dependencies

Every crate, tool and image Kohaku depends on, pinned, with the reason it is needed.
Review this file on every bump (AGENTS.md: New dependency).

## Toolchain

Rust **1.100.1**, pinned in `rust-toolchain.toml` with clippy, rustfmt and the targets
`x86_64-unknown-linux-musl` and `aarch64-unknown-linux-musl`. rustup reads the file
directly; the Nix flake reads the same file through rust-overlay.

## System prerequisites outside Nix

Debian/Ubuntu: `sudo apt install build-essential file`.

- `cc` (build-essential): compiles the bundled SQLite (`rusqlite` `bundled`).
- `file`: checks that release binaries are statically linked.

## Development and CI tools

The Nix devShell provides these from the nixpkgs revision in `flake.lock`. Outside Nix,
install the same versions with
`cargo install --locked just@=1.59.0 watchexec-cli@=2.5.1 cargo-deny@=0.22.2`.
Bump these pins together with `flake.lock`.

| Tool           | Version | Why                                                                                       |
| -------------- | ------- | ----------------------------------------------------------------------------------------- |
| just           | 1.59.0  | Task runner (`just dev`, `just smoke`)                                                    |
| watchexec-cli  | 2.5.1   | Restarts the dev server on source changes (`just dev`)                                    |
| cargo-deny     | 0.22.2  | Advisories, licenses, bans and sources in CI                                              |
| cargo-zigbuild | 0.23.4  | Static musl builds for both architectures (CI and release, `cargo install --locked`)      |
| zig            | 0.17.1  | Cross linker for cargo-zigbuild; CI downloads the official tarball and checks its SHA-256 |
| OpenSpec       | 2.2.0   | Spec workflow; nixpkgs, elsewhere `npm i -g @fission-ai/openspec@2.2.0`; never in CI      |
| sqlite         | nixpkgs | `sqlite3` shell for inspecting databases by hand                                          |

zig 0.17.1 tarballs (from `https://ziglang.org/download/0.17.1/`):

- `zig-x86_64-linux-0.17.1.tar.xz`
  SHA-256 `3581863e3cbcfd0fce0efc682ce7e9e93da96668a977791d356a26d2a7e9b17a`
- `zig-aarch64-linux-0.17.1.tar.xz`
  SHA-256 `a1546d5646eb184437918d6635ca6b762a0e889eac09cef720ee7a1ed3fe7795`

OpenSpec's skills live in `.agents/skills/`, linked from `.claude/skills/`; after a version
bump, `openspec update` refreshes them.

## Crates

All direct dependencies use `default-features = false`, with exactly the features below.
Licenses and build scripts are allowed in `deny.toml` exactly as the tree needed them at
adoption (8 licenses, 22 build scripts); a new one fails CI until someone accepts it there.
"Resolved" is what the whole tree turns on (`cargo tree -e features`, x86_64 musl).

| Crate                     | Declared features                                                      | Resolved                                                          | Why                                                                                                                                                                                                                                                                                                                                                                                          |
| ------------------------- | ---------------------------------------------------------------------- | ----------------------------------------------------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| ammonia 4.2.6             | none                                                                   | same; pulls `html5ever` 0.40, `cssparser` 0.38 (MPL-2.0), `url`   | Allow-list HTML sanitizer after Markdown rendering (design §6): a hand-written one is what the design rejects. `html5ever` parses the rendered HTML as browsers do                                                                                                                                                                                                                           |
| argon2 0.6.0              | `alloc`, `password-hash`                                               | same; pulls `password-hash` 0.6.1 (+ `phc`), `blake2`, `base64ct` | argon2id password hashing as PHC strings (RustCrypto, no C); salts come from `getrandom`, so no `getrandom`/`rand_core` feature                                                                                                                                                                                                                                                              |
| askama 0.16.1             | `derive`, `std`                                                        | + `alloc`                                                         | Compile-time HTML templates, escaping on by default                                                                                                                                                                                                                                                                                                                                          |
| axum 0.8.9                | `http1`, `tokio`, `matched-path`, `form`, `json`, `query`, `multipart` | same                                                              | Routing and extractors; `matched-path` gives tracing the route pattern; `form` parses the admin and report forms; `json` the report API body; `query` the challenge's `?purpose=` (pulls `serde_urlencoded` with `ryu`, and `serde_path_to_error`); `multipart` the report form with screenshots, read field by field with `chunk()` (pulls `multer`, `encoding_rs`, `futures-util`, `spin`) |
| base64 0.23.1             | `std`                                                                  | + `alloc`, `default`, `simd-unsafe` (from lettre)                 | Strict padded decoding of `KOHAKU_SECRET`                                                                                                                                                                                                                                                                                                                                                    |
| getrandom 0.4.3           | none                                                                   | none                                                              | The OS random source: per-boot keys, tokens, temporary names                                                                                                                                                                                                                                                                                                                                 |
| hmac 0.13.0               | none                                                                   | none                                                              | HMAC-SHA256 for every derived value, `verify_slice` in constant time                                                                                                                                                                                                                                                                                                                         |
| hyper-util 0.1.21         | `tokio`, `server`, `http1`, `service`                                  | + `default`                                                       | HTTP/1.1 connections with a header read timeout (not `axum::serve`); no `server-auto`, so no h2                                                                                                                                                                                                                                                                                              |
| image 0.25.10             | `png`, `jpeg`, `webp`                                                  | same; pulls `png`, `zune-jpeg`, `image-webp`, `moxcms`, `pxfm`    | Decodes uploaded screenshots in memory-safe Rust with explicit `Limits`, and the one downscale (`thumbnail`); no `rayon`, no other formats (design §6 Screenshots)                                                                                                                                                                                                                           |
| idna_adapter =1.1.0       | none                                                                   | `compiled_data`, `default`                                        | Pins lettre's IDNA backend to unicode-rs: 104 crates instead of 120 with the default 1.2 (no ICU4X: `icu_*`, `zerovec`, `yoke`, `tinystr`, … 21 crates)                                                                                                                                                                                                                                      |
| lettre 0.11.25            | `smtp-transport`, `builder`, `tokio1-rustls`, `ring`, `webpki-roots`   | + `rustls`, `tokio1`                                              | SMTP over rustls (ring) with compiled Mozilla roots; no `pool`, no native TLS                                                                                                                                                                                                                                                                                                                |
| webp 0.3.1                | none                                                                   | none; pulls `libwebp-sys` 0.9.6 (libwebp 1.3.1, vendored C)       | Lossy WebP q80 encoding of decoded pixels; the only lossy WebP encoder (design §6 step 7). Its decoders are banned in `clippy.toml` and by a source scan                                                                                                                                                                                                                                     |
| pulldown-cmark 0.13.6     | `html`                                                                 | + `pulldown-cmark-escape`                                         | CommonMark parser with an event stream Kohaku filters (raw HTML to text, images dropped, link schemes); caps reference-link expansion itself                                                                                                                                                                                                                                                 |
| qrcodegen 1.8.0           | none (it has none)                                                     | none                                                              | The TOTP enrollment QR code (Nayuki; MIT, no dependencies, no build script); Kohaku draws it as inline SVG                                                                                                                                                                                                                                                                                   |
| rusqlite 0.43.0           | `bundled`                                                              | + `modern_sqlite`                                                 | SQLite compiled in (no system library)                                                                                                                                                                                                                                                                                                                                                       |
| serde 1.0.229             | `std`, `derive`                                                        | + `serde_derive`                                                  | JSON bodies                                                                                                                                                                                                                                                                                                                                                                                  |
| serde_json 1.0.154        | `std`                                                                  | same                                                              | JSON bodies                                                                                                                                                                                                                                                                                                                                                                                  |
| sha1 0.11.0               | none                                                                   | none                                                              | HMAC-SHA1 for TOTP (RFC 6238): authenticator apps only support SHA-1                                                                                                                                                                                                                                                                                                                         |
| sha2 0.11.3               | none                                                                   | none                                                              | SHA-256 for HMAC, token hashes and asset names                                                                                                                                                                                                                                                                                                                                               |
| tokio 1.54.1              | `rt-multi-thread`, `net`, `time`, `sync`, `signal`, `macros`           | + `default` (from axum/hyper-util)                                | Runtime, listener, timers, semaphores, SIGTERM; no `io-util`                                                                                                                                                                                                                                                                                                                                 |
| tower 0.5.3               | `util`                                                                 | + `make`, `tokio` (from axum)                                     | The dispatcher and header layer wrap the routers outside axum                                                                                                                                                                                                                                                                                                                                |
| tower-http 0.7.1          | `limit`, `timeout`, `trace`                                            | + `tracing`                                                       | Body caps, the request deadline (408), request tracing                                                                                                                                                                                                                                                                                                                                       |
| tracing 0.1.44            | `std`                                                                  | same                                                              | Structured logs; no `attributes` proc-macro                                                                                                                                                                                                                                                                                                                                                  |
| tracing-subscriber 0.3.23 | `fmt`, `std`                                                           | + `registry`                                                      | Log output; no `env-filter`, so `RUST_LOG` changes nothing                                                                                                                                                                                                                                                                                                                                   |

Dev-dependencies: rustls 0.23.48 (`ring`, `std`, `tls12`), the version lettre uses, for the
local TLS peer of `tests/smtp_tls.rs`; tokio's `test-util` feature, for paused time in the
120-second upload deadline test.

argon2 and blake2 are built with `opt-level = 3` in the dev profile too (`Cargo.toml`):
unoptimized, one hash takes about 0.5 s, and the tests hash hundreds of times. sha2 too:
the tests solve real proofs of work (about 2^19 digests each). And the image codecs
(`image`, `png`, `zune-jpeg`, `image-webp`, `fdeflate`, `miniz_oxide`, `libwebp-sys`):
the screenshot tests decode and encode images of up to 24 megapixels.

**Bundled libwebp:** 1.3.1 (`libwebp-sys` 0.9.6). Only its encoder is reachable: the
decoders are compiled in but banned, so uploaded bytes never reach C. CVE-2023-4863,
fixed in 1.3.2, is in the lossless decoder and therefore unreachable; the owner chose to
keep this version (change screenshots). Review it on every `webp` bump.

**Bundled SQLite:** 3.54.1 (`libsqlite3-sys` 0.40.0). Review it on every rusqlite bump.

**rustls with ring:** rustls 0.23.48 deprecates its ring provider, which has no
post-quantum key exchange. lettre's `ring` feature still uses it for SMTP, and
`tests/smtp_tls.rs` mirrors it. Moving to the aws-lc-rs provider would bring post-quantum
key exchange, at the cost of a large C build; that is the owner's decision.

Build scripts allowed (`deny.toml`): `getrandom`, `libc`, `httparse`, `serde`, `serde_core`,
`serde_json`, `zmij`, `unicode-joining-type` (target and feature detection, table
generation), `ring`, `rustls` (crypto assembly, feature detection), `proc-macro2`, `quote`
(proc-macro support), `libsqlite3-sys` (compiles the bundled SQLite with `cc`),
`pulldown-cmark` (empty unless its `gen-tests` feature is on), `web_atoms` (generates
html5ever's atom tables), `parking_lot_core` (sanitizer detection), `libwebp-sys` (compiles
the vendored libwebp with `cc`), `crc32fast`, `num-traits`, `encoding_rs`, `multer` (compiler
version and feature detection), `rustversion` (compiler version, for `encoding_rs`).

**MPL-2.0** is allowed for `cssparser` and `dtoa-short`, which `ammonia` needs: file-level
copyleft, compatible with Kohaku's AGPL-3.0-or-later.

## Copied assets

**Lucide icons** (ISC, <https://lucide.dev>): 37 icons copied into `templates/icons/` and
included as inline SVG (change ui-redesign), so pages load no icon font or file. The notice
is in `templates/icons/LICENSE`; `kohaku.svg` there is Kohaku's own mark.

## Images, actions and release tools

| Pin                          | Version                                                                                                                               | Why                                               |
| ---------------------------- | ------------------------------------------------------------------------------------------------------------------------------------- | ------------------------------------------------- |
| Base image                   | `gcr.io/distroless/static-debian13:nonroot@sha256:8ce6dd87e9823c5b48dcfb2c8604714ccb351ce59607327bcc4957448da279b5`                   | Runtime image: no shell, nonroot uid 65532        |
| Caddy                        | `caddy:2.11` (2.11.9 when pinned)                                                                                                     | TLS in `docker-compose.yml` and the smoke test    |
| Docker Engine                | 27 or newer                                                                                                                           | `enable_ipv6` networks with fixed addresses (§14) |
| cosign                       | v3.1.6, via `sigstore/cosign-installer` v4.1.4                                                                                        | Keyless signing, Sigstore bundle as OCI referrer  |
| `actions/checkout`           | v7.0.1 `3d3c42e5aac5ba805825da76410c181273ba90b1`                                                                                     | CI and release                                    |
| `actions/upload-artifact`    | v7.0.2 `cf430e030ddbb5b0abf93d22962f4752f3646cd9`                                                                                     | Binaries between jobs                             |
| `actions/download-artifact`  | v8.0.2 `9000827ccba6bdab643e8b6fd33ac0654aef8333`                                                                                     | Binaries between jobs                             |
| `docker/setup-buildx-action` | v4.4.1 `f87e5991a6d7451dcb8d9637bfbc97413f497069`                                                                                     | Multi-arch index with provenance                  |
| `sigstore/cosign-installer`  | v4.1.4 `881c63bd87e38389154debd8331404ce7ca8a3ab`                                                                                     | Installs cosign                                   |
| actionlint                   | `rhysd/actionlint:1.7.12` (Docker)                                                                                                    | Workflow lint, by hand                            |
| Playwright                   | `mcr.microsoft.com/playwright/python:v1.65.3-noble@sha256:480ed466…` and the client wheels hashed in `scripts/shots-requirements.txt` | Chromium for `just shots` visual review           |
