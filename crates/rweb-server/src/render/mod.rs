//! A page's [`Document`] as HTML and as Markdown.
//!
//! Both are made from the same document, and the document from the same loader result as the
//! frame stream's props, so no reader is told something the others are not.
//!
//! The HTML is semantic HTML5 (`main`, `article`, headings, `figure` ...) with the title,
//! description and OpenGraph tags in its head and a `link rel="alternate"` to the Markdown. An
//! interactive page's `<main>` holds its first frame instead of the document's blocks, written
//! as [`rweb_view::html`] defines. An interactive page also loads the wasm shell, when the
//! server has one ([`ShellAssets`]) and the page has something to run it: the guest module the
//! server serves, or the server itself. Its head preloads the shell's files (and the guest
//! module, when there is one) and loads the shell's entry as a module script, and its body ends
//! with the boot data the shell starts from ([`Boot`]): a `<script type="application/json"
//! id="rweb-boot">` element naming the route, the capabilities, the first frame's exact bytes
//! and what runs the page ([`BootRuns`]). Every other page (a document, a scene, an error, an
//! interactive page whose module the server does not serve, any page without a shell) has no
//! script at all. With scripting off the semantic HTML is the page. Every value goes through
//! [`escape`] for the position it lands in; URLs other than relative, `http`, `https` and
//! `mailto` are dropped.

pub mod escape;

use rweb::doc::{Alignment, DocBlock, Document, InlineSpan};
use rweb_protocol::caps::CapabilityMask;
use rweb_protocol::http::GUEST_PATH_PREFIX;

use escape::{html_attr, html_text, json_string, safe_url};

use crate::shell::ShellAssets;

pub use rweb::doc::markdown::markdown;

/// What the wasm shell needs to take a page over: with one more request, its guest module's or,
/// for a page that runs on the server, its frame stream's.
#[derive(Clone, Copy, Debug)]
pub struct Boot<'a> {
    /// The route pattern (`/orders/{id}/actions`).
    pub route: &'a str,
    /// The capabilities the page asks for.
    pub capabilities: CapabilityMask,
    /// The first frame's snapshot bytes, exactly as `<main>` was written from them (`None`
    /// when it could not be rendered: `<main>` then holds the document).
    pub frame: Option<&'a [u8]>,
    /// What runs the page.
    pub runs: BootRuns<'a>,
}

/// What runs the page a boot data names.
#[derive(Clone, Copy, Debug)]
pub enum BootRuns<'a> {
    /// A guest module, in the browser.
    Guest(BootGuest<'a>),
    /// The server. The HTML names no instance of the page: there is none until the shell asks
    /// for the page's frame stream, which starts it and brings its token.
    Server,
}

/// The guest a page's boot data names: what a frame stream's `GUEST_MODULE` and `GUEST_INPUT`
/// frames carry, but the module's bytes.
#[derive(Clone, Copy, Debug)]
pub struct BootGuest<'a> {
    /// The module's BLAKE3 hash, 64 lowercase hex digits (its address is
    /// `/_rweb/guest/<hash>`).
    pub module: &'a str,
    /// The module's size in bytes.
    pub size: u32,
    /// The contract it was built for.
    pub contract: u32,
    /// The view vocabulary level it needs.
    pub level: u32,
    /// The page's input bytes (what `GUEST_INPUT` carries).
    pub input: &'a [u8],
}

/// The shell a page loads, and what it starts from.
#[derive(Clone, Copy, Debug)]
pub struct ShellPage<'a> {
    /// The shell's files.
    pub assets: &'a ShellAssets,
    /// The boot data.
    pub boot: Boot<'a>,
}

/// Where an HTML page is served.
#[derive(Clone, Copy, Debug)]
pub struct HtmlPage<'a> {
    /// The request path (`/orders/42`).
    pub path: &'a str,
    /// The public origin (`https://example.com`), for `og:url`; without it there is none.
    pub origin: Option<&'a str>,
    /// The shell the page loads, if it loads one: an interactive page a guest module the server
    /// serves runs, or the server itself, on a server with a shell.
    pub shell: Option<ShellPage<'a>>,
    /// An interactive page's first frame: when given, `<main>` holds it, written as
    /// [`rweb_view::html`] defines, in place of the document's blocks; the document still
    /// gives the head.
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
    html_start(doc, page, usize::MAX).0
}

/// The HTML document of a page up to the end of the block that makes it `enough` bytes long, and
/// the block that comes next, when there is one: [`html_more`] goes on from there. A page that
/// holds a first frame or loads a shell is written whole.
pub(crate) fn html_start(
    doc: &Document,
    page: &HtmlPage<'_>,
    enough: usize,
) -> (String, Option<usize>) {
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
    if page.frame.is_some() || page.shell.is_some() {
        // What a view tree's elements declare of their look in a state shows by it, whether a
        // script runs or not. It is one text, the same for every page, and holds no `<`.
        out.push_str("<style>\n");
        out.push_str(&rweb_view::html::stylesheet());
        out.push_str("</style>\n");
    }
    if let Some(shell) = &page.shell {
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
            let enough = if page.shell.is_none() {
                enough
            } else {
                usize::MAX
            };
            let next = html_blocks(doc, 0, enough, &mut out);
            if next.is_some() {
                return (out, next);
            }
            out.push_str(ARTICLE_END);
        }
    }
    if let Some(shell) = &page.shell {
        boot_data(&shell.boot, &mut out);
    }
    out.push_str(PAGE_END);
    (out, None)
}

const ARTICLE_END: &str = "</article>\n</main>\n";
const PAGE_END: &str = "</body>\n</html>\n";

/// More of the HTML that [`html_start`] began: the blocks of `doc` from `from` up to the one that
/// makes them `enough` bytes long, and the block that comes next. After the last block it is the
/// document's end.
#[cfg(feature = "http")]
pub(crate) fn html_more(doc: &Document, from: usize, enough: usize) -> (String, Option<usize>) {
    let mut out = String::new();
    let next = html_blocks(doc, from, enough, &mut out);
    if next.is_none() {
        out.push_str(ARTICLE_END);
        out.push_str(PAGE_END);
    }
    (out, next)
}

/// Writes the blocks of `doc` from `from` until `out` is `enough` bytes long. The next one, if
/// there is one.
fn html_blocks(doc: &Document, from: usize, enough: usize, out: &mut String) -> Option<usize> {
    for (i, block) in doc.blocks.iter().enumerate().skip(from) {
        if i > from && out.len() >= enough {
            return Some(i);
        }
        html_block(block, out);
    }
    None
}

/// The boot data element: `{"route":…,"capabilities":…,"frame":…,"guest":{"module":…,
/// "size":…,"contract":…,"level":…,"input":…}}`, or `"runs":"server"` in place of `"guest"` for
/// a page that runs on the server; the bytes as unpadded base64url and `"frame"` left out when
/// there is none.
fn boot_data(boot: &Boot<'_>, out: &mut String) {
    out.push_str("<script type=\"application/json\" id=\"rweb-boot\">{\"route\":");
    out.push_str(&json_string(boot.route));
    out.push_str(&format!(",\"capabilities\":{}", boot.capabilities.bits()));
    if let Some(frame) = boot.frame {
        out.push_str(",\"frame\":");
        out.push_str(&json_string(&rweb_protocol::base64::encode(frame)));
    }
    match &boot.runs {
        BootRuns::Guest(g) => out.push_str(&format!(
            ",\"guest\":{{\"module\":{},\"size\":{},\"contract\":{},\"level\":{},\"input\":{}}}",
            json_string(g.module),
            g.size,
            g.contract,
            g.level,
            json_string(&rweb_protocol::base64::encode(g.input)),
        )),
        BootRuns::Server => out.push_str(",\"runs\":\"server\""),
    }
    out.push_str("}</script>\n");
}

/// The shell's entry as a module script (deferred: it runs after the boot data is parsed); its
/// glue as a module preload; its WebAssembly and the guest module as fetch preloads
/// (`crossorigin`, as the loaders' `fetch` is a CORS request), so they download while the HTML
/// is still parsed. A page that runs on the server has no module to preload. The worker script is not preloaded (no preload destination matches a
/// worker in every browser); the entry starts the worker first.
fn shell_tags(shell: &ShellPage<'_>, out: &mut String) {
    let wasm = |path: &str, out: &mut String| {
        out.push_str(&format!(
            "<link rel=\"preload\" href=\"{}\" as=\"fetch\" type=\"application/wasm\" crossorigin>\n",
            html_attr(path)
        ));
    };
    if let BootRuns::Guest(guest) = &shell.boot.runs {
        wasm(&format!("{GUEST_PATH_PREFIX}{}", guest.module), out);
    }
    for file in shell.assets.files() {
        let path = shell.assets.path(file.name());
        if file.name() == ShellAssets::ENTRY {
            continue;
        } else if file.is_wasm() {
            wasm(&path, out);
        } else {
            out.push_str(&format!(
                "<link rel=\"modulepreload\" href=\"{}\">\n",
                html_attr(&path)
            ));
        }
    }
    out.push_str(&format!(
        "<script type=\"module\" src=\"{}\"></script>\n",
        html_attr(&shell.assets.path(ShellAssets::ENTRY))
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

    /// A shell of three files.
    fn test_shell() -> ShellAssets {
        ShellAssets::from_files([
            ("boot.js".to_owned(), b"import './glue.js';".to_vec()),
            ("glue.js".to_owned(), b"export {}".to_vec()),
            ("glue_bg.wasm".to_owned(), b"\0asm".to_vec()),
        ])
        .unwrap()
    }

    const MODULE: &str = "7f9118011d82c4fd32e9b62a80cc565a2ce1f4d740d6ecf1b2ea4526111935d5";

    fn boot<'a>(route: &'a str, frame: Option<&'a [u8]>, input: &'a [u8]) -> Boot<'a> {
        Boot {
            route,
            capabilities: CapabilityMask::EMPTY,
            frame,
            runs: BootRuns::Guest(BootGuest {
                module: MODULE,
                size: 1234,
                contract: 1,
                level: 2,
                input,
            }),
        }
    }

    /// The boot element's JSON.
    fn boot_json(out: &str) -> serde_json::Value {
        let start = out.find("id=\"rweb-boot\">").unwrap() + 15;
        let end = out[start..].find("</script>").unwrap() + start;
        serde_json::from_str(&out[start..end]).unwrap()
    }

    #[test]
    fn html_escapes_every_position() {
        let shell = test_shell();
        let page = HtmlPage {
            path: "/a\"><script>",
            origin: Some("https://example.com"),
            shell: Some(ShellPage {
                assets: &shell,
                boot: boot(EVIL, Some(b"\x00<>"), b"</script>"),
            }),
            frame: None,
        };
        let out = html(&hostile_doc(), &page);
        assert_eq!(
            out.matches("<script").count(),
            2,
            "only the shell's entry and the boot element: {out}"
        );
        assert_eq!(out.matches("</script>").count(), 2, "{out}");
        assert!(!out.contains("href=\"javascript"), "{out}");
        assert!(!out.contains("src=\"javascript"), "{out}");
        assert!(!out.contains("\"><script>"), "{out}");
        let value = boot_json(&out);
        assert_eq!(value["route"], EVIL);
        assert_eq!(value["frame"], "ADw-");
        assert_eq!(value["guest"]["input"], "PC9zY3JpcHQ-");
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
    fn a_page_with_a_shell_preloads_it_and_the_module_and_ends_with_its_boot_data() {
        let shell = test_shell();
        let doc = Document::new().title("Order").block(DocBlock::text("Ada"));
        let mut tree = rweb_view::Tree::new();
        let frame = rweb_view::Producer::new(rweb_view::Limits::DEFAULT)
            .render(&rweb_view::Desc::boxed(
                rweb_view::Props::new(),
                vec![rweb_view::Desc::text("Ada")],
            ))
            .unwrap()
            .encode();
        tree.apply_snapshot(&frame, &rweb_view::Limits::DEFAULT)
            .unwrap();
        let page = HtmlPage {
            path: "/orders/1/actions",
            origin: None,
            shell: Some(ShellPage {
                assets: &shell,
                boot: boot("/orders/{id}/actions", Some(&frame), b"\x01\x02"),
            }),
            frame: Some(&tree),
        };
        let base = format!("/_rweb/shell/{}", shell.hash());
        let out = html(&doc, &page);
        let head = &out[..out.find("</head>").unwrap()];
        let tags: Vec<&str> = head
            .lines()
            .filter(|l| {
                l.starts_with("<link rel=\"preload")
                    || l.starts_with("<link rel=\"modulepreload")
                    || l.starts_with("<script")
            })
            .collect();
        assert_eq!(
            tags,
            [
                format!(
                    "<link rel=\"preload\" href=\"/_rweb/guest/{MODULE}\" as=\"fetch\" type=\"application/wasm\" crossorigin>"
                ),
                format!("<link rel=\"modulepreload\" href=\"{base}/glue.js\">"),
                format!(
                    "<link rel=\"preload\" href=\"{base}/glue_bg.wasm\" as=\"fetch\" type=\"application/wasm\" crossorigin>"
                ),
                format!("<script type=\"module\" src=\"{base}/boot.js\"></script>"),
            ],
            "the module first, then the shell: {head}"
        );
        assert_eq!(
            out.matches("<script").count(),
            2,
            "the shell and the boot data"
        );
        // The frame is in the HTML whatever the script does; the boot data comes after it,
        // in exactly this shape.
        assert!(
            out.contains("<main>\n<div data-rweb-node=\"1\" class=\"rweb-box\">Ada</div>"),
            "{out}"
        );
        let main_end = out.find("</main>").unwrap();
        let boot_at = out.find("id=\"rweb-boot\"").unwrap();
        assert!(main_end < boot_at);
        let expected = format!(
            "<script type=\"application/json\" id=\"rweb-boot\">{{\"route\":\"/orders/{{id}}/actions\",\"capabilities\":0,\"frame\":\"{}\",\"guest\":{{\"module\":\"{MODULE}\",\"size\":1234,\"contract\":1,\"level\":2,\"input\":\"AQI\"}}}}</script>\n</body>",
            rweb_protocol::base64::encode(&frame)
        );
        assert!(out.contains(&expected), "{out}");
        // Without a frame (its render failed), the boot data has no `frame`.
        let page = HtmlPage {
            frame: None,
            shell: Some(ShellPage {
                assets: &shell,
                boot: boot("/orders/{id}/actions", None, b""),
            }),
            ..page
        };
        let out = html(&doc, &page);
        assert!(out.contains("<main>\n<article>\n<p>Ada</p>"));
        let value = boot_json(&out);
        assert!(value.get("frame").is_none(), "{value}");
        assert_eq!(value["guest"]["input"], "");
    }

    #[test]
    fn a_page_that_runs_on_the_server_loads_the_shell_and_names_no_module() {
        let shell = test_shell();
        let doc = Document::new().title("Order").block(DocBlock::text("Ada"));
        let page = HtmlPage {
            path: "/orders/1/actions",
            origin: None,
            shell: Some(ShellPage {
                assets: &shell,
                boot: Boot {
                    route: "/orders/{id}/actions",
                    capabilities: CapabilityMask::EMPTY,
                    frame: Some(b"\x01"),
                    runs: BootRuns::Server,
                },
            }),
            frame: None,
        };
        let out = html(&doc, &page);
        let base = format!("/_rweb/shell/{}", shell.hash());
        assert!(
            out.contains(&format!(
                "<script type=\"module\" src=\"{base}/boot.js\"></script>"
            )),
            "{out}"
        );
        assert_eq!(out.matches("rel=\"preload\"").count(), 1, "{out}");
        assert!(
            out.contains(&format!("href=\"{base}/glue_bg.wasm\"")),
            "{out}"
        );
        assert!(!out.contains(GUEST_PATH_PREFIX), "{out}");
        assert!(
            out.contains(
                "<script type=\"application/json\" id=\"rweb-boot\">{\"route\":\"/orders/{id}/actions\",\"capabilities\":0,\"frame\":\"AQ\",\"runs\":\"server\"}</script>\n</body>"
            ),
            "{out}"
        );
    }

    #[test]
    fn a_page_of_a_view_tree_carries_its_style_sheet_and_a_document_has_none() {
        let shell = test_shell();
        let doc = Document::new().title("Order").block(DocBlock::text("Ada"));
        let sheet = format!("<style>\n{}</style>\n", rweb_view::html::stylesheet());
        let tree = rweb_view::Tree::new();
        let page = |frame, shell| HtmlPage {
            path: "/orders/1",
            origin: None,
            shell,
            frame,
        };
        let with_shell = ShellPage {
            assets: &shell,
            boot: boot("/orders/{id}", None, b""),
        };
        // With a frame, with the shell that will build one, or both.
        for page in [page(Some(&tree), None), page(None, Some(with_shell))] {
            let out = html(&doc, &page);
            assert_eq!(out.matches("<style").count(), 1, "{out}");
            assert!(out[..out.find("</head>").unwrap()].contains(&sheet));
        }
        assert!(!html(&doc, &page(None, None)).contains("<style"));
    }

    #[test]
    fn a_page_without_a_shell_has_no_script_at_all() {
        let doc = Document::new().title("Order").block(DocBlock::text("Ada"));
        let out = html(
            &doc,
            &HtmlPage {
                path: "/orders/1",
                origin: None,
                shell: None,
                frame: None,
            },
        );
        assert!(!out.contains("<script"), "{out}");
        assert!(!out.contains("/_rweb/"), "{out}");
        assert!(!out.contains("rweb-boot"), "{out}");
        assert!(out.contains("<main>\n<article>\n<p>Ada</p>"));
    }
}
