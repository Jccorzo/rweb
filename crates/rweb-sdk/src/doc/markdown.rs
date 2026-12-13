//! Markdown: a document as Markdown, and the escapes for every position a value can land in
//! (text, inline code, code blocks, link targets).
//!
//! One definition for every reader: the server answers `text/markdown` with [`markdown`], and
//! the document view copies a selection as the Markdown of the selected part of the document.
//! URLs other than relative, `http`, `https` and `mailto` are dropped ([`safe_url`]).

use super::{Alignment, DocBlock, Document, InlineSpan};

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

/// Characters that mean something anywhere in Markdown text, escaped with a backslash wherever
/// they appear. (`(`, `)` and `!` need no escape: a link or image needs an unescaped `]`.)
pub const MARKDOWN_SPECIAL: &[char] = &['\\', '`', '*', '_', '[', ']', '<', '>', '|', '~', '&'];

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

/// The document as Markdown. When the document has a title and no level-1 heading, the title
/// comes first as one.
pub fn markdown(doc: &Document) -> String {
    let mut blocks = Vec::new();
    let has_h1 = doc
        .blocks
        .iter()
        .any(|b| matches!(b, DocBlock::Heading { level: 1, .. }));
    if let (Some(t), false) = (&doc.title, has_h1) {
        blocks.push(format!("# {}", markdown_inline(t, false)));
    }
    for block in &doc.blocks {
        blocks.push(md_block(block));
    }
    let mut out = blocks
        .into_iter()
        .filter(|b| !b.is_empty())
        .collect::<Vec<_>>()
        .join("\n\n");
    out.push('\n');
    out
}

/// Spans as Markdown; `line_start` when the first one starts a line.
fn md_spans(spans: &[InlineSpan], mut line_start: bool) -> String {
    let mut out = String::new();
    for span in spans {
        let starts = std::mem::replace(&mut line_start, false);
        match span {
            InlineSpan::Text(t) => out.push_str(&markdown_inline(t, starts)),
            InlineSpan::Emphasis(s) => out.push_str(&format!("*{}*", md_spans(s, false))),
            InlineSpan::Strong(s) => out.push_str(&format!("**{}**", md_spans(s, false))),
            InlineSpan::Strikethrough(s) => out.push_str(&format!("~~{}~~", md_spans(s, false))),
            InlineSpan::Code(t) => out.push_str(&markdown_code_span(t)),
            InlineSpan::Link { href, spans } => match markdown_url(href) {
                Some(url) => out.push_str(&format!("[{}]({url})", md_spans(spans, false))),
                None => out.push_str(&md_spans(spans, starts)),
            },
            InlineSpan::LineBreak => {
                out.push_str("\\\n");
                line_start = true;
            }
        }
    }
    out
}

/// Table cells are one line: line breaks become spaces.
fn md_cell(spans: &[InlineSpan]) -> String {
    md_spans(spans, false).replace("\\\n", " ")
}

fn indent(text: &str, first: &str, rest: &str) -> String {
    let mut out = String::new();
    for (i, line) in text.lines().enumerate() {
        if i > 0 {
            out.push('\n');
        }
        if line.is_empty() {
            out.push_str(rest.trim_end());
        } else {
            out.push_str(if i == 0 { first } else { rest });
            out.push_str(line);
        }
    }
    out
}

fn md_block(block: &DocBlock) -> String {
    match block {
        DocBlock::Heading { level, spans } => {
            format!(
                "{} {}",
                "#".repeat((*level).clamp(1, 6).into()),
                md_spans(spans, false).replace("\\\n", " ")
            )
        }
        DocBlock::Paragraph(spans) => md_spans(spans, true),
        DocBlock::Code(code) => markdown_code_block(code.language.as_deref(), &code.code),
        DocBlock::Table(table) => {
            let columns = table
                .header
                .len()
                .max(table.rows.iter().map(Vec::len).max().unwrap_or(0));
            if columns == 0 {
                return String::new();
            }
            let row = |cells: &[Vec<InlineSpan>]| {
                let mut line = String::from("|");
                for i in 0..columns {
                    line.push(' ');
                    line.push_str(&cells.get(i).map(|c| md_cell(c)).unwrap_or_default());
                    line.push_str(" |");
                }
                line
            };
            let mut lines = vec![row(&table.header)];
            let mut rule = String::from("|");
            for i in 0..columns {
                rule.push_str(match table.alignments.get(i) {
                    Some(Alignment::Left) => " :--- |",
                    Some(Alignment::Center) => " :---: |",
                    Some(Alignment::Right) => " ---: |",
                    _ => " --- |",
                });
            }
            lines.push(rule);
            for r in &table.rows {
                lines.push(row(r));
            }
            lines.join("\n")
        }
        DocBlock::List(list) => {
            let mut items = Vec::new();
            for (i, item) in list.items.iter().enumerate() {
                let marker = match list.start {
                    Some(start) => format!("{}. ", u64::from(start) + i as u64),
                    None => "- ".to_owned(),
                };
                let body = item
                    .iter()
                    .map(md_block)
                    .filter(|b| !b.is_empty())
                    .collect::<Vec<_>>()
                    .join("\n\n");
                let pad = " ".repeat(marker.len());
                items.push(if body.is_empty() {
                    marker.trim_end().to_owned()
                } else {
                    indent(&body, &marker, &pad)
                });
            }
            items.join("\n")
        }
        DocBlock::Quote(blocks) => {
            let body = blocks
                .iter()
                .map(md_block)
                .filter(|b| !b.is_empty())
                .collect::<Vec<_>>()
                .join("\n\n");
            indent(&body, "> ", "> ")
        }
        DocBlock::Image(image) => {
            let mut out = match markdown_url(&image.src) {
                Some(url) => format!("![{}]({url})", markdown_inline(&image.alt, false)),
                None => markdown_inline(&image.alt, true),
            };
            if let Some(caption) = &image.caption {
                out.push_str("\\\n");
                out.push_str(&format!("*{}*", markdown_inline(caption, false)));
            }
            out
        }
        DocBlock::Rule => "---".to_owned(),
    }
}

/// Blocks as Markdown, separated by blank lines (no title, no trailing newline).
pub fn blocks_markdown(blocks: &[DocBlock]) -> String {
    blocks
        .iter()
        .map(md_block)
        .filter(|b| !b.is_empty())
        .collect::<Vec<_>>()
        .join("\n\n")
}
