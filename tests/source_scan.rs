//! Source rules clippy cannot express (change foundation D3).

use std::fs;
use std::path::{Path, PathBuf};

/// The only files that may exempt themselves from `clippy.toml`'s `disallowed-methods`.
const EXEMPTION_ALLOWED: &[&str] = &["src/config.rs", "src/routing/build.rs"];

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

/// Every `.rs` file under `dir`, as paths relative to the crate root.
fn rust_files(dir: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    let mut pending = vec![root().join(dir)];
    while let Some(dir) = pending.pop() {
        for entry in fs::read_dir(&dir).expect("read source directory") {
            let path = entry.expect("read directory entry").path();
            if path.is_dir() {
                pending.push(path);
            } else if path.extension().is_some_and(|ext| ext == "rs") {
                files.push(path.strip_prefix(root()).expect("under root").to_path_buf());
            }
        }
    }
    files.sort();
    files
}

/// Files under `src/` containing `needle`, excluding `allowed`.
fn offenders(needle: &str, allowed: &[&str]) -> Vec<String> {
    rust_files(Path::new("src"))
        .into_iter()
        .filter(|file| {
            let text = fs::read_to_string(root().join(file)).expect("read source file");
            text.contains(needle)
        })
        .map(|file| file.to_string_lossy().into_owned())
        .filter(|file| !allowed.contains(&file.as_str()))
        .collect()
}

#[test]
fn disallowed_method_exemptions_only_where_allowed() {
    let found = offenders("disallowed_methods", EXEMPTION_ALLOWED);
    assert!(
        found.is_empty(),
        "clippy.toml exemption outside {EXEMPTION_ALLOWED:?}: {found:?}"
    );
}

/// Every occurrence of `needle` in `src/`, as `file:line`, outside `allowed` files.
fn lines_with(needle: &str, allowed: &[&str]) -> Vec<String> {
    let mut found = Vec::new();
    for file in rust_files(Path::new("src")) {
        let name = file.to_string_lossy().into_owned();
        if allowed.contains(&name.as_str()) {
            continue;
        }
        let text = fs::read_to_string(root().join(&file)).expect("read source file");
        for (number, line) in text.lines().enumerate() {
            if line.contains(needle) {
                found.push(format!("{name}:{}", number + 1));
            }
        }
    }
    found
}

#[test]
fn smtp_is_never_unencrypted() {
    // Clippy cannot ban enum variants.
    for variant in ["Tls::None", "Tls::Opportunistic"] {
        let found = lines_with(variant, &[]);
        assert!(found.is_empty(), "{variant} in {found:?}");
    }
}

#[test]
fn smtp_trusts_only_the_compiled_roots() {
    // `src/mail/smtp.rs` defines SmtpRoots; nothing in src/ may call for_tests or add
    // trust anchors of its own.
    let found = lines_with("SmtpRoots::for_tests", &[]);
    assert!(found.is_empty(), "SmtpRoots::for_tests in {found:?}");
    for anchor in [
        "add_root_certificate",
        "Certificate::from_pem",
        "Certificate::from_der",
        "CertificateStore::Default",
    ] {
        let found = lines_with(anchor, &["src/mail/smtp.rs"]);
        assert!(found.is_empty(), "{anchor} in {found:?}");
    }
}

#[test]
fn only_dev_builds_print_mail() {
    // The printer lives in src/mail/dev.rs, compiled only with `dev`; its one user
    // selects it under cfg(feature = "dev").
    let found = lines_with("PrintMailer", &["src/mail/dev.rs"]);
    for place in &found {
        let (file, line) = place.split_once(':').unwrap();
        let text = fs::read_to_string(root().join(file)).unwrap();
        let line: usize = line.parse().unwrap();
        let before: Vec<&str> = text.lines().take(line - 1).collect();
        let guarded = before
            .iter()
            .rev()
            .take(3)
            .any(|l| l.contains("cfg(feature = \"dev\")"));
        assert!(
            guarded,
            "PrintMailer outside cfg(feature = \"dev\") at {place}"
        );
    }
    let module = fs::read_to_string(root().join("src/mail/mod.rs")).unwrap();
    assert!(module.contains("#[cfg(feature = \"dev\")]\npub mod dev;"));
}

/// Every template file, the icons in subdirectories included, with its text.
fn templates() -> Vec<(String, String)> {
    let mut files = Vec::new();
    let mut dirs = vec![root().join("templates")];
    while let Some(dir) = dirs.pop() {
        for entry in fs::read_dir(&dir).expect("read templates") {
            let path = entry.expect("template entry").path();
            if path.is_dir() {
                dirs.push(path);
            } else {
                let text = fs::read_to_string(&path).expect("read template");
                files.push((path.display().to_string(), text));
            }
        }
    }
    files.sort();
    files
}

/// Ways a template or template struct could turn off askama's escaping. `|safe` is
/// allowed only on a field named `…html`, which [`html_fields_are_sanitized`] requires
/// to be a `markdown::Html`.
fn escaping_disabled(text: &str) -> Option<&'static str> {
    let squeezed: String = text.chars().filter(|c| !c.is_whitespace()).collect();
    // A template may not bind its own `…html` name, which would dodge the field check.
    if squeezed.contains("{%let")
        && squeezed.split("{%let").skip(1).any(|rest| {
            let name: String = rest
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
                .collect();
            name.ends_with("html")
        })
    {
        return Some("{% let …html");
    }
    let squeezed = sanitized_html_allowed(&squeezed);
    [
        "|safe",
        "|escape(\"none\")",
        "|e(\"none\")",
        "{%autoescapefalse",
        "escape=\"none\"",
        "HtmlSafe",
    ]
    .into_iter()
    .find(|needle| squeezed.contains(needle))
}

#[test]
fn templates_never_disable_escaping() {
    for (name, text) in templates() {
        assert_eq!(escaping_disabled(&text), None, "{name}");
    }
    for file in rust_files(Path::new("src")) {
        let text = fs::read_to_string(root().join(&file)).expect("read source file");
        assert_eq!(escaping_disabled(&text), None, "{}", file.display());
    }
}

#[test]
fn the_escaping_check_catches_a_planted_safe() {
    for planted in [
        "{{ title|safe }}",
        "{{ title | safe }}",
        "{% autoescape false %}",
        "#[template(path = \"x\", escape = \"none\")]",
    ] {
        assert!(escaping_disabled(planted).is_some(), "{planted}");
    }
    assert_eq!(escaping_disabled("{{ title }}"), None);
}

/// `squeezed` with every `{{a.b_html|safe}}` (a field path ending in `html`) made plain.
fn sanitized_html_allowed(squeezed: &str) -> String {
    let mut out = String::new();
    let mut rest = squeezed;
    while let Some(start) = rest.find("{{") {
        out.push_str(&rest[..start]);
        let after = &rest[start + 2..];
        let Some(end) = after.find("}}") else {
            out.push_str(&rest[start..]);
            return out;
        };
        let inner = &after[..end];
        let path = inner.strip_suffix("|safe");
        let allowed = path.is_some_and(|path| {
            path.ends_with("html")
                && path
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '.')
        });
        out.push_str("{{");
        out.push_str(if allowed {
            path.unwrap_or(inner)
        } else {
            inner
        });
        out.push_str("}}");
        rest = &after[end + 2..];
    }
    out.push_str(rest);
    out
}

/// Every struct field named `…html` holds sanitized Markdown output, the one
/// type printed with `|safe`.
#[test]
fn html_fields_are_sanitized() {
    for file in rust_files(Path::new("src")) {
        let text = fs::read_to_string(root().join(&file)).expect("read source file");
        for line in text.lines() {
            let line = line.trim();
            let Some((name, ty)) = line.split_once(':') else {
                continue;
            };
            let name = name.trim_start_matches("pub ").trim();
            let field =
                !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
            if field && name.ends_with("html") && !line.ends_with(';') && !line.contains('=') {
                let ty = ty.trim().trim_end_matches(',');
                assert!(
                    ty == "Html" || ty == "Vec<Html>",
                    "{}: field {name} is {ty}, not markdown::Html",
                    file.display()
                );
            }
        }
    }
}

#[test]
fn a_raw_html_field_is_caught() {
    assert!(escaping_disabled("{{ title|safe }}").is_some());
    assert!(escaping_disabled("{{ body_html|safe }}").is_none());
    assert!(escaping_disabled("{{ note.html|safe }}").is_none());
    assert!(escaping_disabled("{{ title ~ body_html|safe }}").is_some());
    assert!(escaping_disabled("{{ body_html|safe }} {{ title|safe }}").is_some());
    assert!(escaping_disabled("{% let x_html = title %}{{ x_html|safe }}").is_some());
}

/// The modules serving public report routes: they read reports only through
/// `reports::public` and the submission functions, never by naming a table.
const PUBLIC_HANDLERS: &[&str] = &[
    "src/reports/pages.rs",
    "src/reports/plus_one.rs",
    "src/reports/submit.rs",
];

/// SQL naming a report table directly, or a public view outside `reports::public`.
fn public_read_violations(file: &str, text: &str) -> Vec<String> {
    let mut found = Vec::new();
    for (n, line) in text.lines().enumerate() {
        let lower = line.to_ascii_lowercase();
        let names_table = [
            "from reports",
            "join reports",
            "update reports",
            "into reports",
            "report_notes",
            "from screenshots",
            "join screenshots",
        ]
        .iter()
        .any(|needle| lower.contains(needle));
        if PUBLIC_HANDLERS.contains(&file) && names_table {
            found.push(format!("{file}:{}", n + 1));
        }
        let names_view = ["public_reports", "public_notes", "public_screenshots"]
            .iter()
            .any(|view| lower.contains(view));
        if names_view && file != "src/reports/public.rs" {
            found.push(format!("{file}:{}", n + 1));
        }
    }
    found
}

#[test]
fn public_reads_go_through_the_public_module() {
    let mut found = Vec::new();
    for file in rust_files(Path::new("src")) {
        let name = file.to_string_lossy().into_owned();
        let text = fs::read_to_string(root().join(&file)).expect("read source file");
        found.extend(public_read_violations(&name, &text));
    }
    assert!(
        found.is_empty(),
        "public reads outside reports::public: {found:?}"
    );
}

#[test]
fn a_planted_public_query_is_caught() {
    let planted = "let x = conn.query_row(\"SELECT title FROM reports WHERE number = ?1\");";
    assert_eq!(
        public_read_violations("src/reports/pages.rs", planted),
        ["src/reports/pages.rs:1"]
    );
    let view = "conn.prepare(\"SELECT * FROM public_reports\")";
    assert_eq!(
        public_read_violations("src/admin/reports.rs", view).len(),
        1
    );
    assert!(public_read_violations("src/reports/public.rs", view).is_empty());
    let shots = "conn.query_row(\"SELECT bytes FROM public_screenshots\")";
    assert_eq!(
        public_read_violations("src/reports/pages.rs", shots).len(),
        1
    );
    let table = "conn.query_row(\"SELECT bytes FROM screenshots WHERE id = ?1\")";
    assert_eq!(
        public_read_violations("src/reports/pages.rs", table).len(),
        1
    );
}

/// Where libwebp may be named: the encoder module alone, and never its raw bindings
/// (screenshots: Image checks and re-encoding; change screenshots D3).
fn libwebp_violations(file: &str, text: &str) -> Vec<String> {
    let mut found = Vec::new();
    for (n, line) in text.lines().enumerate() {
        let raw = line.contains("libwebp_sys") || line.contains("libwebp-sys");
        // The `webp` crate as a path root; `image::codecs::webp::…` is image's Rust decoder.
        let wrapper = line.match_indices("webp::").any(|(at, _)| {
            !line[..at].ends_with(|c: char| c == ':' || c == '_' || c.is_ascii_alphanumeric())
        }) && file != "src/screenshots/encode_webp.rs";
        if raw || wrapper {
            found.push(format!("{file}:{}", n + 1));
        }
    }
    found
}

#[test]
fn libwebp_is_reached_only_through_the_encoder_module() {
    let mut found = Vec::new();
    for file in rust_files(Path::new("src")) {
        let name = file.to_string_lossy().into_owned();
        let text = fs::read_to_string(root().join(&file)).expect("read source file");
        found.extend(libwebp_violations(&name, &text));
    }
    assert!(
        found.is_empty(),
        "libwebp outside encode_webp.rs: {found:?}"
    );
}

#[test]
fn a_planted_libwebp_call_is_caught() {
    let raw = "unsafe { libwebp_sys::WebPDecodeRGBA(ptr, len, &mut w, &mut h) };";
    assert_eq!(
        libwebp_violations("src/screenshots/encode_webp.rs", raw),
        ["src/screenshots/encode_webp.rs:1"]
    );
    let wrapper = "let image = webp::Decoder::new(&bytes).decode();";
    assert_eq!(
        libwebp_violations("src/screenshots/mod.rs", wrapper).len(),
        1
    );
    let rust = "use image::codecs::webp::WebPDecoder;";
    assert!(libwebp_violations("src/screenshots/mod.rs", rust).is_empty());
}
