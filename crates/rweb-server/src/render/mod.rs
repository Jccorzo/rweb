//! A page's [`Document`] as HTML and as Markdown.
//!
//! Both are made from the same document, and the document from the same loader result as the
//! frame stream's props, so no reader is told something the others are not.
//!
//! The HTML is semantic HTML5 (`main`, `article`, headings, `figure` ...) with the title,
//! description and OpenGraph tags in its head, a `link rel="alternate"` to the Markdown, and
//! the boot data a wasm shell will start from (an interactive page's `<main>` holds its first
//! frame instead of the document's blocks, written as [`rweb_view::html`] defines, which is
//! what the shell builds from the same frame): a `<script type="application/json"
//! id="rweb-boot">` element holding the route, the entry point, the capability mask and the
//! props (postcard bytes, base64url). With a wasm shell configured ([`ShellAssets`]), a page's
//! head also loads the shell's entry as a module script (and preloads the rest), which enhances
//! the page; with scripting off, or no shell, the semantic HTML is the page. Every value goes
//! through [`escape`] for the position it lands in; URLs other than relative, `http`, `https`
//! and `mailto` are dropped.

pub mod escape;

use rweb::doc::{Alignment, DocBlock, Document, InlineSpan};
use rweb_protocol::caps::CapabilityMask;

use escape::{html_attr, html_text, json_string, safe_url};

use crate::shell::ShellAssets;

pub use rweb::doc::markdown::markdown;

/// What a wasm shell needs to start a page without another request.
#[derive(Clone, Copy, Debug)]
pub struct Boot<'a> {
    /// The route pattern (`/orders/{id}`).
    pub route: &'a str,
    /// The entry module.
    pub module: &'a str,
    /// The entry function.
    pub function: &'a str,
    /// The capabilities the page asks for.
    pub capabilities: CapabilityMask,
    /// The props' postcard bytes.
    pub props: &'a [u8],
}

/// Where an HTML page is served.
#[derive(Clone, Copy, Debug)]
pub struct HtmlPage<'a> {
    /// The request path (`/orders/42`).
    pub path: &'a str,
    /// The public origin (`https://example.com`), for `og:url`; without it there is none.
    pub origin: Option<&'a str>,
    /// The boot data, for a page (not an error page).
    pub boot: Option<Boot<'a>>,
    /// The wasm shell the page loads, if the server has one (only pages with boot data load
    /// it).
    pub shell: Option<&'a ShellAssets>,
    /// An interactive page's first frame: when given, `<main>` holds it, written as
    /// [`rweb_view::html`] defines (what the shell builds from the same frame), in place of
    /// the document's blocks; the document still gives the head.
    pub frame: Option<&'a rweb_view::Tree>,
}

/// The plain text of spans.
fn plain(spans: &[InlineSpan], out: &mut String) {
    for span in spans {
        match span {
            InlineSpan::Text(t) | InlineSpan::Code(t) => out.push_str(t),
            InlineSpan::Emphasis(s) | InlineSpan::Strong(s) | InlineSpan::Strikethrough(s) => {
                plain(s, out)
            }
            InlineSpan::Link { spans, .. } => plain(spans, out),
            InlineSpan::LineBreak => out.push(' '),
        }
    }
}

/// The document's title: its own, else its first heading's text.
pub fn title(doc: &Document) -> Option<String> {
    if let Some(t) = &doc.title {
        return Some(t.clone());
    }
    doc.blocks.iter().find_map(|b| match b {
        DocBlock::Heading { spans, .. } => {
            let mut s = String::new();
            plain(spans, &mut s);
            Some(s)
        }
        _ => None,
    })
}

/// The first paragraph's text, at most 200 characters.
fn description(doc: &Document) -> Option<String> {
    doc.blocks.iter().find_map(|b| match b {
        DocBlock::Paragraph(spans) => {
            let mut s = String::new();
            plain(spans, &mut s);
            let s = s.trim();
            (!s.is_empty()).then(|| s.chars().take(200).collect())
        }
        _ => None,
    })
}

/// The whole HTML document of a page.
pub fn html(doc: &Document, page: &HtmlPage<'_>) -> String {
    let title = title(doc).unwrap_or_else(|| page.path.to_owned());
    let mut out = String::from(
        "<!DOCTYPE html>\n<html lang=\"en\">\n<head>\n<meta charset=\"utf-8\">\n<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n",
    );
    out.push_str(&format!("<title>{}</title>\n", html_text(&title)));
    out.push_str("<meta property=\"og:type\" content=\"website\">\n");
    out.push_str(&format!(
        "<meta property=\"og:title\" content=\"{}\">\n",
        html_attr(&title)
    ));
    if let Some(d) = description(doc) {
        out.push_str(&format!(
            "<meta name=\"description\" content=\"{0}\">\n<meta property=\"og:description\" content=\"{0}\">\n",
            html_attr(&d)
        ));
    }
    if let Some(origin) = page.origin
        && let Some(url) = safe_url(&format!("{origin}{}", page.path))
    {
        out.push_str(&format!(
            "<meta property=\"og:url\" content=\"{}\">\n<link rel=\"canonical\" href=\"{0}\">\n",
            html_attr(&url)
        ));
    }
    if let Some(path) = safe_url(page.path) {
        out.push_str(&format!(
            "<link rel=\"alternate\" type=\"text/markdown\" href=\"{}\">\n",
            html_attr(&path)
        ));
    }
    if let (Some(shell), Some(_)) = (page.shell, &page.boot) {
        shell_tags(shell, &mut out);
    }
    match page.frame {
        Some(frame) => {
            out.push_str("</head>\n<body>\n<main>\n");
            out.push_str(&rweb_view::html::tree(frame));
            out.push_str("\n</main>\n");
        }
        None => {
            out.push_str("</head>\n<body>\n<main>\n<article>\n");
            for block in &doc.blocks {
                html_block(block, &mut out);
            }
            out.push_str("</article>\n</main>\n");
        }
    }
    if let Some(boot) = &page.boot {
        out.push_str(&format!(
            "<script type=\"application/json\" id=\"rweb-boot\">{{\"route\":{},\"entry\":{{\"module\":{},\"function\":{}}},\"capabilities\":{},\"props\":{}}}</script>\n",
            json_string(boot.route),
            json_string(boot.module),
            json_string(boot.function),
            boot.capabilities.bits(),
            json_string(&rweb_protocol::base64::encode(boot.props)),
        ));
    }
    out.push_str("</body>\n</html>\n");
    out
}

/// The shell's entry as a module script (deferred: it runs after the boot data is parsed), the
/// other scripts as module preloads and the WebAssembly as a fetch preload (`crossorigin`, as
/// the loader's `fetch` is a CORS request), so they download while the HTML is still parsed.
fn shell_tags(shell: &ShellAssets, out: &mut String) {
    for file in shell.files() {
        let path = html_attr(&shell.path(file.name()));
        if file.name() == ShellAssets::ENTRY {
            continue;
        } else if file.is_wasm() {
            out.push_str(&format!(
                "<link rel=\"preload\" href=\"{path}\" as=\"fetch\" type=\"application/wasm\" crossorigin>\n"
            ));
        } else {
            out.push_str(&format!("<link rel=\"modulepreload\" href=\"{path}\">\n"));
        }
    }
    out.push_str(&format!(
        "<script type=\"module\" src=\"{}\"></script>\n",
        html_attr(&shell.path(ShellAssets::ENTRY))
    ));
}

fn html_spans(spans: &[InlineSpan], out: &mut String) {
    for span in spans {
        match span {
            InlineSpan::Text(t) => out.push_str(&html_text(t)),
            InlineSpan::Emphasis(s) => wrap("em", s, out),
            InlineSpan::Strong(s) => wrap("strong", s, out),
            InlineSpan::Strikethrough(s) => wrap("del", s, out),
            InlineSpan::Code(t) => {
                out.push_str("<code>");
                out.push_str(&html_text(t));
                out.push_str("</code>");
            }
            InlineSpan::Link { href, spans } => match safe_url(href) {
                Some(url) => {
                    out.push_str(&format!("<a href=\"{}\">", html_attr(&url)));
                    html_spans(spans, out);
                    out.push_str("</a>");
                }
                None => html_spans(spans, out),
            },
            InlineSpan::LineBreak => out.push_str("<br>"),
        }
    }
}

fn wrap(tag: &str, spans: &[InlineSpan], out: &mut String) {
    out.push_str(&format!("<{tag}>"));
    html_spans(spans, out);
    out.push_str(&format!("</{tag}>"));
}

fn align_attr(alignments: &[Alignment], column: usize) -> &'static str {
    match alignments.get(column) {
        Some(Alignment::Left) => " style=\"text-align:left\"",
        Some(Alignment::Center) => " style=\"text-align:center\"",
        Some(Alignment::Right) => " style=\"text-align:right\"",
        _ => "",
    }
}

fn html_block(block: &DocBlock, out: &mut String) {
    match block {
        DocBlock::Heading { level, spans } => {
            let level = (*level).clamp(1, 6);
            out.push_str(&format!("<h{level}>"));
            html_spans(spans, out);
            out.push_str(&format!("</h{level}>\n"));
        }
        DocBlock::Paragraph(spans) => {
            out.push_str("<p>");
            html_spans(spans, out);
            out.push_str("</p>\n");
        }
        DocBlock::Code(code) => {
            match &code.language {
                Some(lang) => out.push_str(&format!(
                    "<pre><code class=\"language-{}\">",
                    html_attr(lang)
                )),
                None => out.push_str("<pre><code>"),
            }
            out.push_str(&html_text(&code.code));
            out.push_str("</code></pre>\n");
        }
        DocBlock::Table(table) => {
            out.push_str("<table>\n<thead>\n<tr>");
            for (i, cell) in table.header.iter().enumerate() {
                out.push_str(&format!("<th{}>", align_attr(&table.alignments, i)));
                html_spans(cell, out);
                out.push_str("</th>");
            }
            out.push_str("</tr>\n</thead>\n<tbody>\n");
            for row in &table.rows {
                out.push_str("<tr>");
                for i in 0..table.header.len().max(row.len()) {
                    out.push_str(&format!("<td{}>", align_attr(&table.alignments, i)));
                    if let Some(cell) = row.get(i) {
                        html_spans(cell, out);
                    }
                    out.push_str("</td>");
                }
                out.push_str("</tr>\n");
            }
            out.push_str("</tbody>\n</table>\n");
        }
        DocBlock::List(list) => {
            let tag = match list.start {
                Some(1) => {
                    out.push_str("<ol>\n");
                    "ol"
                }
                Some(n) => {
                    out.push_str(&format!("<ol start=\"{n}\">\n"));
                    "ol"
                }
                None => {
                    out.push_str("<ul>\n");
                    "ul"
                }
            };
            for item in &list.items {
                out.push_str("<li>");
                for b in item {
                    html_block(b, out);
                }
                out.push_str("</li>\n");
            }
            out.push_str(&format!("</{tag}>\n"));
        }
        DocBlock::Quote(blocks) => {
            out.push_str("<blockquote>\n");
            for b in blocks {
                html_block(b, out);
            }
            out.push_str("</blockquote>\n");
        }
        DocBlock::Image(image) => {
            out.push_str("<figure>");
            if let Some(src) = safe_url(&image.src) {
                out.push_str(&format!(
                    "<img src=\"{}\" alt=\"{}\">",
                    html_attr(&src),
                    html_attr(&image.alt)
                ));
            }
            if let Some(caption) = &image.caption {
                out.push_str(&format!("<figcaption>{}</figcaption>", html_text(caption)));
            }
            out.push_str("</figure>\n");
        }
        DocBlock::Rule => out.push_str("<hr>\n"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rweb::doc::{CodeBlock, ImageBlock, ListBlock, TableBlock};

    fn md_block(block: &DocBlock) -> String {
        rweb::doc::markdown::blocks_markdown(std::slice::from_ref(block))
    }

    const EVIL: &str =
        "</script><script>alert(\"x\")</script> \u{2028} ](javascript:1) ``` | # 1. *";

    fn hostile_doc() -> Document {
        Document::new()
            .title(EVIL)
            .block(DocBlock::heading(2, EVIL))
            .block(DocBlock::paragraph([
                InlineSpan::text(EVIL),
                InlineSpan::link("javascript:alert(1)", EVIL),
                InlineSpan::link(EVIL, "x"),
                InlineSpan::Code(EVIL.into()),
            ]))
            .block(DocBlock::Code(CodeBlock::new(EVIL).language(EVIL)))
            .block(TableBlock::new([EVIL]).row([EVIL]).into())
            .block(ListBlock::bulleted([EVIL]).into())
            .block(ImageBlock::new(EVIL, EVIL).caption(EVIL).into())
            .block(DocBlock::Quote(vec![DocBlock::text(EVIL)]))
    }

    #[test]
    fn html_escapes_every_position() {
        let page = HtmlPage {
            path: "/a\"><script>",
            origin: Some("https://example.com"),
            boot: Some(Boot {
                route: EVIL,
                module: EVIL,
                function: EVIL,
                capabilities: CapabilityMask::EMPTY,
                props: b"\x00<>",
            }),
            shell: None,
            frame: None,
        };
        let out = html(&hostile_doc(), &page);
        assert_eq!(
            out.matches("<script").count(),
            1,
            "only the boot element: {out}"
        );
        assert_eq!(out.matches("</script>").count(), 1, "{out}");
        assert!(!out.contains("href=\"javascript"), "{out}");
        assert!(!out.contains("src=\"javascript"), "{out}");
        assert!(!out.contains("\"><script>"), "{out}");
        let boot =
            &out[out.find("id=\"rweb-boot\">").unwrap() + 15..out.rfind("</script>").unwrap()];
        let value: serde_json::Value = serde_json::from_str(boot).unwrap();
        assert_eq!(value["route"], EVIL);
        assert_eq!(value["props"], "ADw-");
    }

    #[test]
    fn markdown_escapes_every_position() {
        let out = markdown(&hostile_doc());
        // The title is not a level-1 heading in the document, so it comes first as one, on
        // one line, escaped.
        let first = out.lines().next().unwrap();
        assert!(first.starts_with("# \\</script\\>"), "{out}");
        assert_eq!(
            first.matches('#').count(),
            2,
            "one heading marker and one escaped `#`"
        );
        let para = |spans: Vec<InlineSpan>| md_block(&DocBlock::Paragraph(spans));
        assert_eq!(
            para(vec![InlineSpan::link("javascript:alert(1)", "x")]),
            "x"
        );
        let link = para(vec![InlineSpan::link(EVIL, "x")]);
        let dest = &link[link.find("](<").unwrap() + 3..link.len() - 2];
        assert!(
            !dest.contains(['<', '>', '\\', ' ', '\n']),
            "nothing ends the destination early: {link}"
        );
        let code = para(vec![InlineSpan::Code(EVIL.into())]);
        assert!(
            code.starts_with("````<") && code.ends_with("*````"),
            "{code}"
        );
        let block = md_block(&DocBlock::Code(CodeBlock::new(EVIL).language(EVIL)));
        assert!(
            block.starts_with("````") && block.ends_with("\n````"),
            "the fence is longer than the backtick run inside: {block}"
        );
        let table = md_block(&TableBlock::new([EVIL]).row([EVIL]).into());
        for line in table.lines() {
            let bars = line
                .match_indices('|')
                .filter(|(i, _)| *i == 0 || line.as_bytes()[i - 1] != b'\\')
                .count();
            assert_eq!(bars, 2, "one column: {line}");
        }
        let heading = md_block(&DocBlock::heading(2, EVIL));
        assert!(
            heading.starts_with("## \\<") && !heading.contains('\n'),
            "{heading}"
        );
        let image = md_block(&ImageBlock::new("javascript:x", EVIL).into());
        assert!(!image.contains("!["), "{image}");
    }

    #[test]
    fn semantic_html_and_markdown() {
        let doc = Document::new()
            .title("Orders")
            .block(DocBlock::heading(1, "Orders"))
            .block(DocBlock::paragraph([
                InlineSpan::text("Open "),
                InlineSpan::strong("now"),
                InlineSpan::link("/orders/1", "first"),
            ]))
            .block(
                TableBlock::new(["Id", "Total"])
                    .align([Alignment::Left, Alignment::Right])
                    .row(["1", "9.50"])
                    .into(),
            )
            .block(ListBlock::numbered(["a", "b"]).into())
            .block(DocBlock::Rule);
        let page = HtmlPage {
            path: "/orders",
            origin: None,
            boot: None,
            shell: None,
            frame: None,
        };
        let out = html(&doc, &page);
        assert!(out.contains("<title>Orders</title>"));
        assert!(out.contains("<meta name=\"description\" content=\"Open nowfirst\">"));
        assert!(out.contains("<main>\n<article>\n<h1>Orders</h1>"));
        assert!(out.contains("<a href=\"/orders/1\">first</a>"));
        assert!(out.contains("<td style=\"text-align:right\">9.50</td>"));
        assert!(out.contains("<ol>\n<li><p>a</p>\n</li>"));
        assert!(!out.contains("og:url"), "no origin, no og:url");
        assert!(!out.contains("rweb-boot"));
        let md = markdown(&doc);
        assert_eq!(
            md,
            "# Orders\n\nOpen **now**[first](</orders/1>)\n\n| Id | Total |\n| :--- | ---: |\n| 1 | 9.50 |\n\n1. a\n2. b\n\n---\n"
        );
    }

    #[test]
    fn a_page_loads_the_shell_only_when_there_is_one_and_it_has_boot_data() {
        let shell = ShellAssets::from_files([
            ("boot.js".to_owned(), b"import './glue.js';".to_vec()),
            ("glue.js".to_owned(), b"export {}".to_vec()),
            ("glue_bg.wasm".to_owned(), b"\0asm".to_vec()),
        ])
        .unwrap();
        let doc = Document::new().title("Order").block(DocBlock::text("Ada"));
        let boot = Boot {
            route: "/orders/{id}",
            module: "orders",
            function: "order_detail",
            capabilities: CapabilityMask::EMPTY,
            props: b"\x01",
        };
        let page = |boot, shell| HtmlPage {
            path: "/orders/1",
            origin: None,
            boot,
            shell,
            frame: None,
        };
        let base = format!("/_rweb/shell/{}", shell.hash());
        let out = html(&doc, &page(Some(boot), Some(&shell)));
        let head = &out[..out.find("</head>").unwrap()];
        assert!(
            head.contains(&format!(
                "<script type=\"module\" src=\"{base}/boot.js\"></script>\n"
            )),
            "{out}"
        );
        assert!(head.contains(&format!(
            "<link rel=\"modulepreload\" href=\"{base}/glue.js\">"
        )));
        assert!(head.contains(&format!(
            "<link rel=\"preload\" href=\"{base}/glue_bg.wasm\" as=\"fetch\" type=\"application/wasm\" crossorigin>"
        )));
        assert_eq!(
            out.matches("<script").count(),
            2,
            "the shell and the boot data"
        );
        // The content is in the HTML whatever the script does.
        assert!(out.contains("<main>\n<article>\n<p>Ada</p>"));
        // No shell, or no boot data (an error page): no script but the boot data.
        let out = html(&doc, &page(Some(boot), None));
        assert!(!out.contains("/_rweb/shell/"));
        assert_eq!(out.matches("<script").count(), 1);
        let out = html(&doc, &page(None, Some(&shell)));
        assert!(!out.contains("/_rweb/shell/"));
        assert!(!out.contains("<script"));
    }
}
