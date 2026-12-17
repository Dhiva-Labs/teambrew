//! Safe markdown (contract, docs/dev/SLICES.md; plan, section 10): turns a
//! comment or a description into HTML that can never carry script, raw
//! HTML or links to other schemes, because guests can write task text.
//!
//! - Raw HTML, block or inline, is shown as text, escaped.
//! - Links keep only http, https and mailto, and same-site paths (`/t/WEB-12`,
//!   `#part`); any other link shows as its text. Links open with
//!   `rel="nofollow noopener noreferrer"`.
//! - Images never load: an image becomes a link to it (with the same rule),
//!   showing its alt text.
//! - Tables, strikethrough and task lists are on.

use pulldown_cmark::{CowStr, Event, Options, Parser, Tag, TagEnd, html};

/// Is this link target allowed? Checked on the target with whitespace and
/// control characters removed, as browsers read it.
pub fn safe_href(dest: &str) -> bool {
    let norm: String =
        dest.chars().filter(|c| !c.is_ascii_whitespace() && !c.is_control()).collect::<String>().to_ascii_lowercase();
    norm.starts_with("https://")
        || norm.starts_with("http://")
        || norm.starts_with("mailto:")
        || (norm.starts_with('/') && !norm.starts_with("//") && !norm.starts_with("/\\"))
        || norm.starts_with('#')
}

fn escape_attr(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out
}

fn open_link(dest: &str, title: &str) -> String {
    let mut a = format!("<a href=\"{}\" rel=\"nofollow noopener noreferrer\"", escape_attr(dest.trim()));
    if !title.is_empty() {
        a.push_str(&format!(" title=\"{}\"", escape_attr(title)));
    }
    a.push('>');
    a
}

/// HTML for `src`, safe to insert as-is.
pub fn to_safe_html(src: &str) -> String {
    let mut opts = Options::empty();
    opts.insert(Options::ENABLE_TABLES);
    opts.insert(Options::ENABLE_STRIKETHROUGH);
    opts.insert(Options::ENABLE_TASKLISTS);
    // Each link or image start pushes whether it was kept, for its end.
    let mut kept: Vec<bool> = Vec::new();
    let events = Parser::new_ext(src, opts).filter_map(|ev| match ev {
        Event::Html(s) | Event::InlineHtml(s) => Some(Event::Text(s)),
        Event::Start(Tag::Link { dest_url, title, .. }) | Event::Start(Tag::Image { dest_url, title, .. }) => {
            let ok = safe_href(&dest_url);
            kept.push(ok);
            ok.then(|| Event::Html(CowStr::from(open_link(&dest_url, &title))))
        }
        Event::End(TagEnd::Link) | Event::End(TagEnd::Image) => {
            kept.pop().unwrap_or(false).then_some(Event::Html(CowStr::Borrowed("</a>")))
        }
        // Footnotes and metadata are off; anything else renders as usual.
        other => Some(other),
    });
    let mut out = String::with_capacity(src.len() * 3 / 2 + 16);
    html::push_html(&mut out, events);
    out
}

#[cfg(test)]
mod tests {
    use super::to_safe_html as md;

    #[test]
    fn escapes_html() {
        let h = md("<b>\"x\" & 'y'</b>");
        assert!(!h.contains("<b>"), "{h}");
        assert!(h.contains("&lt;b&gt;"), "{h}");
        let h = md("<script>alert(1)</script>\n\nok");
        assert!(!h.contains("<script"), "{h}");
        let h = md("a <img src=x onerror=alert(1)> b");
        assert!(!h.contains("<img"), "{h}");
    }

    #[test]
    fn keeps_markdown() {
        assert_eq!(md("**bold** and _it_"), "<p><strong>bold</strong> and <em>it</em></p>\n");
        assert!(md("- [x] done").contains("checkbox"));
        assert!(md("~~gone~~").contains("<del>"));
    }

    #[test]
    fn only_safe_links() {
        let h = md("[site](https://example.com/a?b=1&c=2)");
        assert!(h.contains("href=\"https://example.com/a?b=1&amp;c=2\""), "{h}");
        assert!(h.contains("rel=\"nofollow noopener noreferrer\""));
        for bad in [
            "[x](javascript:alert(1))",
            "[x](JaVaScRiPt:alert(1))",
            "[x](java\tscript:alert(1))",
            "[x](data:text/html;base64,PHNjcmlwdD4=)",
            "[x](vbscript:msgbox)",
            "[x](//evil.example)",
            "<javascript:alert(1)>",
        ] {
            let h = md(bad);
            assert!(!h.contains("href"), "{bad} -> {h}");
            assert!(!h.to_ascii_lowercase().contains("<a "), "{bad} -> {h}");
        }
        assert!(md("[task](/t/WEB-12)").contains("href=\"/t/WEB-12\""));
        assert!(md("<https://example.com>").contains("href=\"https://example.com\""));
        assert!(md("[mail](mailto:a@example.com)").contains("href=\"mailto:a@example.com\""));
    }

    #[test]
    fn images_never_load() {
        let h = md("![a cat](https://example.com/cat.png)");
        assert!(!h.contains("<img"), "{h}");
        assert!(h.contains("a cat"), "{h}");
        let h = md("![x](javascript:alert(1))");
        assert!(!h.contains("<img") && !h.contains("href"), "{h}");
    }

    #[test]
    fn attribute_breakouts_are_escaped() {
        let h = md("[x](https://e.example/\"onmouseover=\"alert(1) \"t\")");
        assert!(!h.contains("\"onmouseover"), "{h}");
    }
}
