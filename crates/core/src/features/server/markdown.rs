//! Safe markdown (contract, docs/dev/SLICES.md): turns a comment or a
//! description into HTML that can never carry script, links to other
//! schemes or raw HTML. A stub until the server slice builds it: it escapes
//! everything and keeps line breaks.

/// HTML for `src`, safe to insert as-is.
pub fn to_safe_html(src: &str) -> String {
    let mut out = String::with_capacity(src.len() + 16);
    out.push_str("<p>");
    for ch in src.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            '\n' => out.push_str("<br>"),
            c => out.push(c),
        }
    }
    out.push_str("</p>");
    out
}

#[cfg(test)]
mod tests {
    #[test]
    fn escapes_html() {
        assert_eq!(
            super::to_safe_html("<b>\"x\" & 'y'</b>"),
            "<p>&lt;b&gt;&quot;x&quot; &amp; &#39;y&#39;&lt;/b&gt;</p>"
        );
    }
}
