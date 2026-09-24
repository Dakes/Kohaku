//! The Markdown pipeline against an XSS corpus (markdown: Rendering is sanitized; change
//! report-submission D5). Each corpus entry is separated by a blank line or stands alone
//! on its line; the whole file is also rendered as one document.

use kohaku::markdown::{LINK_REL, Links, render};

const CORPUS: &str = include_str!("fixtures/xss.txt");

/// Every `<tag` in `html`, lowercased.
fn tags(html: &str) -> Vec<String> {
    html.split('<')
        .skip(1)
        .map(|rest| {
            rest.chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == '/')
                .collect::<String>()
                .to_ascii_lowercase()
        })
        .collect()
}

fn assert_safe(input: &str, html: &str) {
    const ALLOWED: &[&str] = &[
        "p",
        "br",
        "hr",
        "h1",
        "h2",
        "h3",
        "h4",
        "h5",
        "h6",
        "blockquote",
        "ul",
        "ol",
        "li",
        "pre",
        "code",
        "em",
        "strong",
        "del",
        "a",
        "table",
        "thead",
        "tbody",
        "tr",
        "th",
        "td",
    ];
    for tag in tags(html) {
        let name = tag.trim_start_matches('/');
        assert!(
            ALLOWED.contains(&name),
            "{input:?} rendered <{tag}>: {html}"
        );
    }
    let lower = html.to_ascii_lowercase();
    for banned in [
        " on",
        "style=",
        "src=",
        "<img",
        "<script",
        "javascript:",
        "vbscript:",
        "data:",
    ] {
        // Text may mention these words; only markup counts, so check inside tags.
        for segment in lower.split('<').skip(1) {
            let inside = segment.split('>').next().unwrap_or_default();
            assert!(
                !inside.contains(banned),
                "{input:?} has {banned:?} in a tag: {html}"
            );
        }
    }
    assert!(
        !html.contains("<a>"),
        "{input:?}: a link without href: {html}"
    );
    for anchor in html.split("<a ").skip(1) {
        let attributes = anchor.split('>').next().unwrap();
        let href = attributes
            .split("href=\"")
            .nth(1)
            .and_then(|rest| rest.split('"').next())
            .unwrap_or_else(|| panic!("{input:?}: a link without href: {html}"));
        assert!(
            href.starts_with("https://")
                || href.starts_with("http://")
                || href.starts_with("mailto:"),
            "{input:?}: link to {href}"
        );
        assert!(
            attributes.contains(&format!("rel=\"{LINK_REL}\"")),
            "{input:?}: {attributes}"
        );
        let names: Vec<&str> = attributes
            .split('"')
            .step_by(2)
            .map(|part| part.trim().trim_end_matches('='))
            .filter(|name| !name.is_empty())
            .collect();
        assert_eq!(names, ["href", "rel"], "{input:?}: {attributes}");
    }
}

#[test]
fn attackers_xss_corpus() {
    let mut entries: Vec<&str> = CORPUS.split("\n\n").collect();
    entries.extend(CORPUS.lines());
    entries.push(CORPUS);
    for input in entries {
        for links in [Links::Live, Links::Inert] {
            let html = render(input, links).unwrap_or_else(|e| panic!("{input:?}: {e:?}"));
            assert_safe(input, &html);
            if links == Links::Inert {
                assert!(!html.contains("<a "), "{input:?}: inert links: {html}");
            }
        }
    }
}

#[test]
fn a_safe_link_survives() {
    let html = render("[ok](https://ok.example/p?q=1&r=2)", Links::Live).unwrap();
    assert_eq!(
        html,
        format!("<p><a href=\"https://ok.example/p?q=1&amp;r=2\" rel=\"{LINK_REL}\">ok</a></p>\n")
    );
}
