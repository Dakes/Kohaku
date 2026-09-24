//! Strict Markdown for report bodies and notes: CommonMark with tables and
//! strikethrough, filtered, rendered and then sanitized by an allow-list (markdown;
//! change report-submission D5).

use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;

use pulldown_cmark::{CowStr, Event, LinkType, Options, Parser, Tag, TagEnd};

/// Deepest nesting of block quotes, lists, list items and tables accepted.
pub const MAX_DEPTH: usize = 16;

/// Largest rendered HTML accepted, before sanitizing.
pub const MAX_HTML_BYTES: usize = 262_144;

/// The only `rel` a link carries.
pub const LINK_REL: &str = "nofollow noopener noreferrer ugc";

/// Elements the accepted Markdown renders to; the sanitizer keeps no other.
const TAGS: &[&str] = &[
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

/// Why a document is refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refused {
    TooDeep,
    TooLarge,
}

impl Refused {
    pub fn message(self) -> &'static str {
        match self {
            Refused::TooDeep => "The text nests quotes, lists or tables more than 16 levels deep.",
            Refused::TooLarge => "The text renders to too much HTML; shorten it.",
        }
    }
}

/// How links are shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Links {
    Live,
    /// Text followed by the URL, for pending reports a maintainer reviews.
    Inert,
}

/// Whether a link destination may stay a link: an absolute http or https URL with a
/// host, or a mailto URL. Everything else (relative, `//host`, other schemes) is text.
fn allowed(destination: &str) -> bool {
    // Only characters a URL may hold unescaped (RFC 3986), so the sanitizer's URL parser
    // never drops an `href` and leaves an empty link behind.
    let url_character =
        |c: char| c.is_ascii_alphanumeric() || "-._~:/?#[]@!$&'()*+,;=%".contains(c);
    if !destination.chars().all(url_character) {
        return false;
    }
    let Some((scheme, rest)) = destination.split_once(':') else {
        return false;
    };
    match scheme.to_ascii_lowercase().as_str() {
        "http" | "https" => rest.strip_prefix("//").is_some_and(|rest| {
            valid_authority(&rest[..rest.find(['/', '?', '#']).unwrap_or(rest.len())])
        }),
        "mailto" => !rest.is_empty(),
        _ => false,
    }
}

/// `[userinfo@]host[:port]` with a DNS-style or bracketed IPv6 host and a numeric port:
/// the authorities the sanitizer's URL parser keeps.
fn valid_authority(authority: &str) -> bool {
    let host_port = authority
        .rsplit_once('@')
        .map_or(authority, |(_, host)| host);
    let (host, port) = if let Some(rest) = host_port.strip_prefix('[') {
        let Some((address, after)) = rest.split_once(']') else {
            return false;
        };
        if address.parse::<std::net::Ipv6Addr>().is_err() {
            return false;
        }
        match after {
            "" => ("[", None),
            _ => match after.strip_prefix(':') {
                Some(port) => ("[", Some(port)),
                None => return false,
            },
        }
    } else {
        match host_port.rsplit_once(':') {
            Some((host, port)) => (host, Some(port)),
            None => (host_port, None),
        }
    };
    let host_ok = host == "["
        || (!host.is_empty()
            && host.split('.').all(|label| {
                !label.is_empty() && label.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
            }));
    // A numeric last label makes the whole host an IPv4 address to URL parsers.
    let numeric_ok = host == "["
        || host
            .rsplit('.')
            .next()
            .is_none_or(|last| !last.bytes().all(|b| b.is_ascii_digit()))
        || host.parse::<std::net::Ipv4Addr>().is_ok();
    let port_ok =
        port.is_none_or(|port| !port.is_empty() && port.len() <= 5 && port.parse::<u16>().is_ok());
    host_ok && numeric_ok && port_ok
}

/// A `fmt::Write` that fails once more than [`MAX_HTML_BYTES`] were written.
struct Capped(String);

impl std::fmt::Write for Capped {
    fn write_str(&mut self, text: &str) -> std::fmt::Result {
        if self.0.len() + text.len() > MAX_HTML_BYTES {
            return Err(std::fmt::Error);
        }
        self.0.push_str(text);
        Ok(())
    }
}

fn sanitizer() -> &'static ammonia::Builder<'static> {
    static BUILDER: OnceLock<ammonia::Builder<'static>> = OnceLock::new();
    BUILDER.get_or_init(|| {
        // Every list set outright: `Builder::empty()` clears only the tags and keeps the
        // default attributes and URL schemes, which `add_*` would extend.
        let mut builder = ammonia::Builder::empty();
        builder
            .tags(TAGS.iter().copied().collect())
            .tag_attributes(HashMap::from([
                ("a", HashSet::from(["href"])),
                // An ordered list's first number, as written in the Markdown.
                ("ol", HashSet::from(["start"])),
            ]))
            .tag_attribute_values(HashMap::new())
            .set_tag_attribute_values(HashMap::new())
            .generic_attributes(HashSet::new())
            .allowed_classes(HashMap::new())
            .url_schemes(HashSet::from(["http", "https", "mailto"]))
            .url_relative(ammonia::UrlRelative::Deny)
            .link_rel(Some(LINK_REL))
            .strip_comments(true);
        builder
    })
}

/// What happened to a link being rendered.
enum Open {
    Kept,
    /// Dropped; its text stays, followed by the URL when inert.
    Text(Option<String>),
}

/// Renders `source` to sanitized HTML, or refuses it. Blocking: call it off the async
/// threads.
pub fn render(source: &str, links: Links) -> Result<String, Refused> {
    let parser = Parser::new_ext(
        source,
        Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH,
    );
    let mut depth = 0usize;
    let mut too_deep = false;
    let mut open_links: Vec<Open> = Vec::new();
    let events = parser.filter_map(|event| match event {
        Event::Start(tag) => match tag {
            Tag::BlockQuote(_) | Tag::List(_) | Tag::Item | Tag::Table(_) => {
                depth += 1;
                too_deep |= depth > MAX_DEPTH;
                Some(Event::Start(tag))
            }
            // Raw HTML blocks become paragraphs of their literal text.
            Tag::HtmlBlock => Some(Event::Start(Tag::Paragraph)),
            Tag::Image { .. } => None,
            Tag::Link { dest_url, .. } => {
                if !allowed(&dest_url) {
                    open_links.push(Open::Text(None));
                    None
                } else if links == Links::Inert {
                    open_links.push(Open::Text(Some(dest_url.into_string())));
                    None
                } else {
                    open_links.push(Open::Kept);
                    let (scheme, rest) = dest_url.split_once(':').expect("an allowed URL");
                    let dest_url = format!("{}:{rest}", scheme.to_ascii_lowercase()).into();
                    Some(Event::Start(Tag::Link {
                        link_type: LinkType::Inline,
                        dest_url,
                        title: CowStr::Borrowed(""),
                        id: CowStr::Borrowed(""),
                    }))
                }
            }
            other => Some(Event::Start(other)),
        },
        Event::End(end) => match end {
            TagEnd::BlockQuote(_) | TagEnd::List(_) | TagEnd::Item | TagEnd::Table => {
                depth = depth.saturating_sub(1);
                Some(Event::End(end))
            }
            TagEnd::HtmlBlock => Some(Event::End(TagEnd::Paragraph)),
            TagEnd::Image => None,
            TagEnd::Link => match open_links.pop() {
                Some(Open::Kept) => Some(Event::End(TagEnd::Link)),
                Some(Open::Text(Some(url))) => Some(Event::Text(format!(" ({url})").into())),
                Some(Open::Text(None)) | None => None,
            },
            other => Some(Event::End(other)),
        },
        Event::Html(text) | Event::InlineHtml(text) => Some(Event::Text(text)),
        other => Some(other),
    });
    let mut html = Capped(String::new());
    let written = pulldown_cmark::html::write_html_fmt(&mut html, events);
    if too_deep {
        return Err(Refused::TooDeep);
    }
    written.map_err(|_| Refused::TooLarge)?;
    Ok(sanitizer().clean(&html.0).to_string())
}

/// Sanitized HTML from [`render_html`]: the only value templates may print unescaped,
/// which `tests/source_scan.rs` enforces. Only this module makes one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Html(String);

impl std::fmt::Display for Html {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// [`render`], typed for templates.
pub fn render_html(source: &str, links: Links) -> Result<Html, Refused> {
    render(source, links).map(Html)
}

/// Checks `source` as a submission does, rendering it once.
pub fn check(source: &str) -> Result<(), Refused> {
    render(source, Links::Live).map(drop)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepted_syntax() {
        assert_eq!(
            render("~~x~~ **b** _e_ `c`", Links::Live).unwrap(),
            "<p><del>x</del> <strong>b</strong> <em>e</em> <code>c</code></p>\n"
        );
        let table = render("| a | b |\n|:-|-:|\n| 1 | 2 |", Links::Live).unwrap();
        assert!(table.starts_with("<table><thead><tr><th>a</th>"), "{table}");
        assert!(!table.contains("style"), "alignment styles are dropped");
        assert_eq!(
            render("[ok](https://ok.example/x \"t\")", Links::Live).unwrap(),
            "<p><a href=\"https://ok.example/x\" rel=\"nofollow noopener noreferrer ugc\">ok</a></p>\n"
        );
        assert_eq!(
            render("[x](hTtPs://a.example)", Links::Live).unwrap(),
            "<p><a href=\"https://a.example\" rel=\"nofollow noopener noreferrer ugc\">x</a></p>\n"
        );
        assert_eq!(
            render("<mailto:a@b.example>", Links::Inert).unwrap(),
            "<p>mailto:a@b.example (mailto:a@b.example)</p>\n"
        );
    }

    #[test]
    fn nesting_limit() {
        assert!(render(&">".repeat(MAX_DEPTH), Links::Live).is_ok());
        assert_eq!(
            render(&">".repeat(MAX_DEPTH + 1), Links::Live),
            Err(Refused::TooDeep)
        );
        let lists: String = (0..17)
            .map(|i| format!("{}- x\n", "  ".repeat(i)))
            .collect();
        assert_eq!(render(&lists, Links::Live), Err(Refused::TooDeep));
    }

    #[test]
    fn render_size_limit() {
        // A 100-column table whose short rows are padded with empty cells.
        let mut table = format!("{}|\n{}|\n", "|a".repeat(100), "|-".repeat(100));
        while table.len() < 20_000 {
            table.push_str("x\n");
        }
        assert_eq!(render(&table, Links::Live), Err(Refused::TooLarge));
    }

    #[test]
    fn sanitizer_keeps_nothing_else() {
        let html = sanitizer()
            .clean(
                "<p lang=\"en\" title=\"t\" class=\"c\" id=\"i\">x</p><ol start=\"3\" type=\"a\">\
                 <li>y</li></ol><a href=\"ftp://x\">f</a><a href=\"tel:1\">t</a><abbr>z</abbr>",
            )
            .to_string();
        assert_eq!(
            html,
            "<p>x</p><ol start=\"3\"><li>y</li></ol>\
             <a rel=\"nofollow noopener noreferrer ugc\">f</a>\
             <a rel=\"nofollow noopener noreferrer ugc\">t</a>z"
        );
    }

    #[test]
    fn schemes() {
        for (destination, kept) in [
            ("https://a.example", true),
            ("HTTP://a.example", true),
            ("mailto:a@b.example", true),
            ("http:", false),
            ("https:/a", false),
            ("//a.example", false),
            ("/relative", false),
            ("javascript:alert(1)", false),
            ("tel:1", false),
            ("data:text/html,x", false),
            ("mailto:", false),
            ("https://a.example<", false),
            ("https://a.example/ b", false),
            ("https://ä.example", false),
            ("https://a.example/p?q=1&r=%20#x", true),
            ("https://ok.examplxJAVASCRIPT:alert(1)", false),
            ("https://a.example:99999", false),
            ("https://a..example", false),
            ("https://user@a.example:8443/x", true),
            ("https://[2001:db8::1]:443/", true),
            ("https://[nonsense]/", false),
            ("https://ok.1", false),
            ("https://192.0.2.1/", true),
            ("https://1.2.3.999", false),
        ] {
            assert_eq!(allowed(destination), kept, "{destination}");
        }
    }
}
