//! Escaping, written once for every position a value can land in: HTML text, an HTML attribute
//! value, a URL in an attribute, a string inside a JSON document inside a `<script>` element,
//! and Markdown text, code and link targets.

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

/// URL schemes a link or image may use. Anything else (`javascript:`, `data:`, `vbscript:`,
/// `file:` ...) is dropped.
const SAFE_SCHEMES: &[&str] = &["http", "https", "mailto"];

/// Characters a URL keeps as they are (RFC 3986's unreserved and reserved characters, and `%`).
fn url_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || "-._~:/?#[]@!$&'()*+,;=%".contains(c)
}

/// A URL that is safe to follow from a page: relative, or `http:`, `https:` or `mailto:`.
/// Control characters and whitespace are removed first (browsers ignore them inside a scheme, so
/// `java\tscript:` is `javascript:`), and every character a URL cannot hold as is (quotes,
/// `<`, `>`, `\`, non-ASCII ...) is percent-encoded. `None` for any other scheme.
pub fn safe_url(url: &str) -> Option<String> {
    let cleaned: String = url
        .chars()
        .filter(|c| !c.is_control() && !c.is_whitespace())
        .collect();
    let end = cleaned.find(['/', '?', '#']).unwrap_or(cleaned.len());
    if let Some(colon) = cleaned[..end].find(':') {
        let scheme = cleaned[..colon].to_ascii_lowercase();
        if !SAFE_SCHEMES.contains(&scheme.as_str()) {
            return None;
        }
    }
    let mut out = String::with_capacity(cleaned.len());
    for c in cleaned.chars() {
        if url_char(c) {
            out.push(c);
        } else {
            let mut buf = [0u8; 4];
            for b in c.encode_utf8(&mut buf).bytes() {
                out.push_str(&format!("%{b:02X}"));
            }
        }
    }
    Some(out)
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

/// Characters that mean something anywhere in Markdown text, escaped with a backslash wherever
/// they appear. (`(`, `)` and `!` need no escape: a link or image needs an unescaped `]`.)
const MARKDOWN_SPECIAL: &[char] = &['\\', '`', '*', '_', '[', ']', '<', '>', '|', '~', '&'];

/// Characters that mean something at the start of a line (headings, lists, setext headings).
const MARKDOWN_LINE_START: &[char] = &['#', '-', '+', '='];

/// Plain text that may start a line in Markdown: see [`markdown_inline`].
pub fn markdown_text(s: &str) -> String {
    markdown_inline(s, true)
}

/// Plain text inside a Markdown block. Line breaks become spaces (a block's lines are the
/// renderer's to decide). When the text starts a line, a leading `#`, `-`, `+` or `=` is
/// escaped too, and so is the `.` or `)` of a leading number that would start a list (`1. `).
pub fn markdown_inline(s: &str, line_start: bool) -> String {
    let chars: Vec<char> = s.chars().collect();
    let digits = chars.iter().take_while(|c| c.is_ascii_digit()).count();
    let mut out = String::with_capacity(s.len());
    for (i, c) in chars.iter().copied().enumerate() {
        match c {
            '\n' | '\r' | '\u{2028}' | '\u{2029}' => out.push(' '),
            '\0' => out.push('\u{FFFD}'),
            c if MARKDOWN_SPECIAL.contains(&c)
                || (line_start && i == 0 && MARKDOWN_LINE_START.contains(&c)) =>
            {
                out.push('\\');
                out.push(c);
            }
            '.' | ')'
                if line_start
                    && digits > 0
                    && i == digits
                    && chars.get(i + 1).is_none_or(|n| n.is_whitespace()) =>
            {
                out.push('\\');
                out.push(c);
            }
            c => out.push(c),
        }
    }
    out
}

/// The longest run of `c` in `s`.
fn longest_run(s: &str, c: char) -> usize {
    let mut best = 0;
    let mut run = 0;
    for ch in s.chars() {
        if ch == c {
            run += 1;
            best = best.max(run);
        } else {
            run = 0;
        }
    }
    best
}

/// Inline code: delimited by one more backtick than the longest run inside, padded with spaces
/// when it starts or ends with a backtick.
pub fn markdown_code_span(s: &str) -> String {
    let s: String = s
        .chars()
        .map(|c| if c == '\n' || c == '\r' { ' ' } else { c })
        .collect();
    let fence = "`".repeat(longest_run(&s, '`') + 1);
    let pad = if s.starts_with('`') || s.ends_with('`') || s.is_empty() {
        " "
    } else {
        ""
    };
    format!("{fence}{pad}{s}{pad}{fence}")
}

/// A fenced code block: a fence longer than any backtick run inside (at least three), and an
/// info string with only the characters a language name needs.
pub fn markdown_code_block(language: Option<&str>, code: &str) -> String {
    let fence = "`".repeat((longest_run(code, '`') + 1).max(3));
    let info: String = language
        .unwrap_or("")
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '_' | '.' | '#'))
        .collect();
    let mut out = format!("{fence}{info}\n{code}");
    if !code.ends_with('\n') {
        out.push('\n');
    }
    out.push_str(&fence);
    out
}

/// A link or image target: [`safe_url`] in angle brackets (it holds no `<`, `>`, `\` or
/// whitespace, so nothing can end the destination early).
pub fn markdown_url(url: &str) -> Option<String> {
    Some(format!("<{}>", safe_url(url)?))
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
