//! The Markdown pipeline on arbitrary input: never panics, and nothing it keeps is
//! markup the sanitizer should have removed.
#![no_main]

use kohaku::markdown::{LINK_REL, Links, render};
use libfuzzer_sys::fuzz_target;

const ALLOWED: &[&str] = &[
    "p", "br", "hr", "h1", "h2", "h3", "h4", "h5", "h6", "blockquote", "ul", "ol", "li", "pre",
    "code", "em", "strong", "del", "a", "table", "thead", "tbody", "tr", "th", "td",
];

fuzz_target!(|data: &[u8]| {
    let Ok(source) = std::str::from_utf8(data) else {
        return;
    };
    for links in [Links::Live, Links::Inert] {
        let Ok(html) = render(source, links) else {
            continue;
        };
        for segment in html.split('<').skip(1) {
            let inside = segment.split('>').next().unwrap_or_default();
            let name: String = inside
                .trim_start_matches('/')
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric())
                .collect();
            assert!(ALLOWED.contains(&name.as_str()), "tag {inside:?}");
            if name == "a" && !inside.starts_with('/') {
                assert!(links == Links::Live, "a link in inert mode");
                let href = inside.split("href=\"").nth(1).expect("href");
                assert!(
                    href.starts_with("http://")
                        || href.starts_with("https://")
                        || href.starts_with("mailto:"),
                    "href {href:?}"
                );
                assert!(inside.ends_with(&format!("rel=\"{LINK_REL}\"")), "{inside:?}");
            } else if name == "ol" && !inside.starts_with('/') {
                let rest = inside.strip_prefix("ol").unwrap();
                let digits = rest
                    .strip_prefix(" start=\"")
                    .and_then(|r| r.strip_suffix('"'))
                    .unwrap_or("0");
                assert!(
                    rest.is_empty() || digits.bytes().all(|b| b.is_ascii_digit()),
                    "{inside:?}"
                );
            } else if name != "a" {
                assert!(!inside.contains('='), "attribute in {inside:?}");
            }
        }
    }
});
