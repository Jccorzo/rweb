//! The rows of `vectors/shell.json`: the addresses of a shell's files, and the HTML of a page
//! that loads them to be driven by its server. Every server of the protocol, in any language,
//! must agree with them; the TypeScript server reads the same file.

use rweb::doc::Document;
use rweb_protocol::caps::CapabilityMask;
use rweb_server::render::{Boot, BootRuns, HtmlPage, ShellPage, html};
use rweb_server::shell::ShellAssets;
use rweb_view::{Limits, Tree};
use serde_json::Value;

fn file() -> Value {
    serde_json::from_str(include_str!("../vectors/shell.json")).unwrap()
}

fn text(v: &Value) -> &str {
    v.as_str().unwrap()
}

/// The shell the file describes.
fn assets(file: &Value) -> ShellAssets {
    ShellAssets::from_files(file["files"].as_array().unwrap().iter().map(|f| {
        let times = usize::try_from(f["times"].as_u64().unwrap()).unwrap();
        (
            text(&f["name"]).to_owned(),
            text(&f["text"]).repeat(times).into_bytes(),
        )
    }))
    .unwrap()
}

#[test]
fn a_hash_is_the_one_every_server_computes() {
    let file = file();
    for row in file["hashes"].as_array().unwrap() {
        let n = row["bytes"].as_u64().unwrap();
        let bytes: Vec<u8> = (0..n).map(|i| (i % 251) as u8).collect();
        assert_eq!(
            blake3::hash(&bytes).to_hex().as_str(),
            text(&row["blake3"]),
            "{n}"
        );
    }
}

#[test]
fn a_shell_s_files_have_the_addresses_every_server_gives_them() {
    let file = file();
    let assets = assets(&file);
    assert_eq!(assets.hash(), text(&file["hash"]));
    for row in file["files"].as_array().unwrap() {
        let found = assets.lookup(text(&row["path"])).expect("a file");
        assert_eq!(found.name(), text(&row["name"]));
        assert_eq!(found.etag(), format!("\"{}\"", text(&row["blake3"])));
        assert_eq!(found.content_type(), text(&row["type"]));
    }
}

#[test]
fn the_html_of_a_driven_page_is_the_one_every_server_writes() {
    let file = file();
    let assets = assets(&file);
    for row in file["pages"].as_array().unwrap() {
        let snapshot = row["frame"].as_str().map(|hex| {
            (0..hex.len())
                .step_by(2)
                .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
                .collect::<Vec<u8>>()
        });
        let tree = snapshot.as_ref().map(|bytes| {
            let mut tree = Tree::new();
            tree.apply_snapshot(bytes, &Limits::default()).unwrap();
            tree
        });
        let page = html(
            &Document::default(),
            &HtmlPage {
                path: text(&row["path"]),
                origin: row["origin"].as_str(),
                shell: Some(ShellPage {
                    assets: &assets,
                    boot: Boot {
                        route: text(&row["route"]),
                        capabilities: CapabilityMask::from_bits(
                            u32::try_from(row["capabilities"].as_u64().unwrap()).unwrap(),
                        )
                        .unwrap(),
                        frame: snapshot.as_deref(),
                        runs: BootRuns::Server,
                    },
                }),
                frame: tree.as_ref(),
            },
        );
        let want: String = row["html"]
            .as_array()
            .unwrap()
            .iter()
            .map(|line| format!("{}\n", text(line)))
            .collect();
        assert_eq!(page, want, "{}", row["path"]);
    }
}
