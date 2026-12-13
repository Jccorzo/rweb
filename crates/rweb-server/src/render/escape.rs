//! Escaping, written once for every position a value can land in: HTML text, an HTML attribute
//! value, a URL in an attribute, a string inside a JSON document inside a `<script>` element,
//! and Markdown text, code and link targets. The URL and Markdown escapes are the SDK's
//! ([`rweb::doc::markdown`]), so the server and the document view share one definition.

pub use rweb::doc::markdown::{
    MARKDOWN_SPECIAL, markdown_code_block, markdown_code_span, markdown_inline, markdown_text,
    markdown_url, safe_url,
};

/// Text content of an HTML element.
pub fn html_text(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '\0' => out.push('\u{FFFD}'),
            c => out.push(c),
        }
    }
    out
}

/// The value of an HTML attribute written between double quotes.
pub fn html_attr(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            '`' => out.push_str("&#96;"),
            '\0' => out.push('\u{FFFD}'),
            c => out.push(c),
        }
    }
    out
}

/// A string as a JSON string literal that is also safe inside a `<script>` element: besides
/// JSON's own escapes, `<`, `>`, `&`, U+2028 and U+2029 are written as `\uXXXX`, so the text
/// can neither close the element nor start a comment, and parses the same everywhere.
pub fn json_string(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '<' | '>' | '&' | '\u{2028}' | '\u{2029}' => {
                out.push_str(&format!("\\u{:04x}", c as u32));
            }
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOSTILE: &[&str] = &[
        "<script>alert(1)</script>",
        "\"><img src=x onerror=alert(1)>",
        "' onmouseover='x",
        "</script><script>alert(1)</script>",
        "<!--",
        "&amp;&lt;",
        "a\u{2028}b\u{2029}c",
        "](javascript:alert(1))",
        "``` code",
        "| a | b |",
        "# heading",
        "1. list",
        "- item",
        "*emph* _x_ **y**",
        "\\` \u{0}",
        "line\nbreak",
    ];

    #[test]
    fn html_positions() {
        for s in HOSTILE {
            let text = html_text(s);
            assert!(!text.contains('<') && !text.contains('>'), "{text}");
            let attr = html_attr(s);
            assert!(
                !attr.contains('"') && !attr.contains('\'') && !attr.contains('<'),
                "{attr}"
            );
            let json = json_string(s);
            assert!(
                !json.contains('<')
                    && !json.contains('>')
                    && !json.contains('\u{2028}')
                    && !json.contains('\u{2029}'),
                "{json}"
            );
            let back: String = serde_json::from_str(&json).unwrap();
            assert_eq!(back, s.to_string(), "the JSON still means the same string");
        }
        assert_eq!(html_text("a & b"), "a &amp; b");
        assert_eq!(html_attr("\"'`"), "&quot;&#39;&#96;");
    }

    #[test]
    fn urls() {
        for bad in [
            "javascript:alert(1)",
            " JaVaScRiPt:alert(1)",
            "java\tscript:alert(1)",
            "java\nscript:alert(1)",
            "data:text/html,<script>",
            "vbscript:x",
            "file:///etc/passwd",
        ] {
            assert_eq!(safe_url(bad), None, "{bad:?}");
            assert_eq!(markdown_url(bad), None, "{bad:?}");
        }
        for good in [
            "https://example.com/a?b=c#d",
            "http://x",
            "mailto:a@b.c",
            "/orders/1",
            "orders/1",
            "?q=1",
            "#top",
            "/a:b",
        ] {
            assert!(safe_url(good).is_some(), "{good:?}");
        }
        assert_eq!(
            markdown_url("/a<b>\\ \"é").unwrap(),
            "</a%3Cb%3E%5C%22%C3%A9>"
        );
        assert_eq!(safe_url("/x?a=1&b=[2]#f").unwrap(), "/x?a=1&b=[2]#f");
    }

    #[test]
    fn markdown_positions() {
        for s in HOSTILE {
            let text = markdown_text(s);
            assert!(!text.contains('\n'), "{text}");
            for c in MARKDOWN_SPECIAL {
                let unescaped = text
                    .char_indices()
                    .filter(|(_, ch)| ch == c)
                    .any(|(i, _)| i == 0 || text.as_bytes()[i - 1] != b'\\');
                // Every special character is preceded by a backslash (an escaped backslash is
                // itself two characters, so check pairs).
                if *c != '\\' {
                    assert!(!unescaped, "{c:?} unescaped in {text:?}");
                }
            }
        }
        assert_eq!(markdown_text("1. a"), "1\\. a");
        assert_eq!(markdown_text("3)"), "3\\)");
        assert_eq!(markdown_text("9.50 - 1"), "9.50 - 1");
        assert_eq!(markdown_text("- item"), "\\- item");
        assert_eq!(markdown_text("2024 was"), "2024 was");
        assert_eq!(markdown_text("# x"), "\\# x");
        assert_eq!(markdown_inline("#1 - a", false), "#1 - a");
        assert_eq!(markdown_inline("1. a", false), "1. a");
        assert_eq!(markdown_code_span("a`b"), "``a`b``");
        assert_eq!(markdown_code_span("`x`"), "`` `x` ``");
        let block = markdown_code_block(Some("rust`\n"), "```\nfn x() {}");
        assert!(block.starts_with("````rust\n"), "{block}");
        assert!(block.ends_with("\n````"), "{block}");
    }
}
