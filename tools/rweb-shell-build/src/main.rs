//! Turns the wasm shell's compiled module into the files a server serves.
//!
//! ```text
//! cargo build -p rweb-wasm-shell --target wasm32-unknown-unknown --profile shell
//! cargo run -p rweb-shell-build -- \
//!     target/wasm32-unknown-unknown/shell/rweb_wasm_shell.wasm target/rweb-shell
//! RWEB_SHELL_DIR=target/rweb-shell cargo run -p rweb-example-orders
//! ```
//!
//! The module cargo builds imports its JavaScript side from a placeholder module
//! (`__wbindgen_placeholder__`) that no browser can load. This runs the same step as the
//! `wasm-bindgen` command (`--target web`), as a library: it rewrites those imports and writes
//! the glue that provides them. The output directory then holds exactly the files the server
//! serves:
//!
//! - `rweb_wasm_shell_bg.wasm`, the module;
//! - `rweb_wasm_shell.js`, its glue (an ES module);
//! - `boot.js`, the loader a page a guest runs loads, with the source of the worker the guest
//!   runs in (`js/worker.js`) written into it as a string, so the worker starts from a `blob:`
//!   URL and costs the page no request.
//!
//! The directory is written whole: the files go to a sibling directory first, which then takes
//! its place, so a server never reads a mix of two builds.

#![forbid(unsafe_code)]
#![deny(missing_docs)]

use std::path::{Path, PathBuf};
use std::process::ExitCode;

/// The loader, from the shell's crate.
const BOOT_JS: &str = include_str!("../../../apps/rweb-wasm-shell/js/boot.js");
/// The guest's worker, from the shell's crate: its one source, which [`loader`] writes into the
/// loader.
const WORKER_JS: &str = include_str!("../../../apps/rweb-wasm-shell/js/worker.js");
/// Where the loader takes the worker's source: a string literal, replaced whole.
const WORKER_PLACEHOLDER: &str = "\"@rweb-worker-source@\"";
/// The glue's file stem, which `boot.js` imports.
const STEM: &str = "rweb_wasm_shell";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [input, out] = args.as_slice() else {
        eprintln!("usage: rweb-shell-build <rweb_wasm_shell.wasm> <output directory>");
        return ExitCode::from(2);
    };
    match build(Path::new(input), Path::new(out)) {
        Ok(files) => {
            for (name, len) in files {
                println!("{len:>10}  {}", Path::new(out).join(name).display());
            }
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("rweb-shell-build: {e}");
            ExitCode::FAILURE
        }
    }
}

/// Builds the shell's files from `input` into `out`; returns each file's name and size.
fn build(input: &Path, out: &Path) -> Result<Vec<(String, usize)>, String> {
    let mut output = wasm_bindgen_cli_support::Bindgen::new()
        .input_path(input)
        .out_name(STEM)
        .typescript(false)
        // Function names and the producers' list are for debuggers: the served module goes
        // without them.
        .remove_name_section(true)
        .remove_producers_section(true)
        .web(true)
        .map_err(|e| e.to_string())?
        .generate_output()
        .map_err(|e| format!("{}: {e:#}", input.display()))?;
    if !output.snippets().values().all(Vec::is_empty) || !output.local_modules().is_empty() {
        return Err(
            "the shell has JavaScript snippets, which the server does not serve (it serves one flat directory)"
                .into(),
        );
    }
    let files = vec![
        (format!("{STEM}_bg.wasm"), output.wasm_mut().emit_wasm()),
        (format!("{STEM}.js"), output.js().as_bytes().to_vec()),
        (
            "boot.js".to_owned(),
            loader(BOOT_JS, WORKER_JS)?.into_bytes(),
        ),
    ];
    replace_dir(out, &files)?;
    Ok(files.into_iter().map(|(n, b)| (n, b.len())).collect())
}

/// The loader `boot` with the worker's source `worker` in place of [`WORKER_PLACEHOLDER`],
/// which must be there exactly once.
fn loader(boot: &str, worker: &str) -> Result<String, String> {
    if boot.matches(WORKER_PLACEHOLDER).count() != 1 {
        return Err(format!(
            "the loader must hold {WORKER_PLACEHOLDER} exactly once, for the worker's source"
        ));
    }
    Ok(boot.replace(WORKER_PLACEHOLDER, &js_string(worker)))
}

/// `s` as a JavaScript string literal between double quotes, on one line: backslash, the
/// quote, every control character and the two line separators JavaScript ends lines at
/// (U+2028, U+2029) escaped.
fn js_string(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() || c == '\u{2028}' || c == '\u{2029}' => {
                out.push_str(&format!("\\u{:04x}", c as u32));
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// Makes `dir` hold exactly `files`: written into a sibling directory, which then takes the
/// place of `dir` (the old one is moved aside and removed).
fn replace_dir(dir: &Path, files: &[(String, Vec<u8>)]) -> Result<(), String> {
    let sibling = |suffix: &str| -> Result<PathBuf, String> {
        let name = dir
            .file_name()
            .ok_or_else(|| format!("`{}` is not a directory name", dir.display()))?;
        let mut name = name.to_os_string();
        name.push(suffix);
        Ok(dir.with_file_name(name))
    };
    let staged = sibling(".partial")?;
    let old = sibling(".old")?;
    let io = |what: &Path, e: std::io::Error| format!("{}: {e}", what.display());
    for leftover in [&staged, &old] {
        if leftover.exists() {
            std::fs::remove_dir_all(leftover).map_err(|e| io(leftover, e))?;
        }
    }
    std::fs::create_dir_all(&staged).map_err(|e| io(&staged, e))?;
    for (name, bytes) in files {
        let path = staged.join(name);
        std::fs::write(&path, bytes).map_err(|e| io(&path, e))?;
    }
    if dir.exists() {
        std::fs::rename(dir, &old).map_err(|e| io(dir, e))?;
    }
    std::fs::rename(&staged, dir).map_err(|e| io(&staged, e))?;
    if old.exists() {
        std::fs::remove_dir_all(&old).map_err(|e| io(&old, e))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(dir: &Path) -> Vec<String> {
        let mut v: Vec<String> = std::fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        v.sort();
        v
    }

    #[test]
    fn the_output_directory_is_replaced_whole() {
        let base = std::env::temp_dir().join(format!("rweb-shell-build-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let out = base.join("shell");
        std::fs::create_dir_all(&out).unwrap();
        std::fs::write(out.join("stale.js"), b"old").unwrap();
        // A partial directory a crashed run left behind is cleared first.
        std::fs::create_dir_all(base.join("shell.partial")).unwrap();
        std::fs::write(base.join("shell.partial/junk"), b"x").unwrap();
        replace_dir(
            &out,
            &[
                ("boot.js".into(), b"a".to_vec()),
                ("x_bg.wasm".into(), b"b".to_vec()),
            ],
        )
        .unwrap();
        assert_eq!(names(&out), ["boot.js", "x_bg.wasm"]);
        assert_eq!(names(&base), ["shell"]);
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn the_loader_imports_the_glue_by_its_name_and_holds_the_worker() {
        assert!(BOOT_JS.contains(&format!("\"./{STEM}.js\"")));
        assert!(BOOT_JS.contains(&format!("\"./{STEM}_bg.wasm\"")));
        // The worker is not a file the loader loads: its source is written in.
        assert!(!BOOT_JS.contains("worker.js\""));
        let built = loader(BOOT_JS, WORKER_JS).unwrap();
        assert!(!built.contains(WORKER_PLACEHOLDER));
        assert!(built.contains(&js_string(WORKER_JS)));
        // The worker answers the messages the shell sends.
        for t in ["\"init\"", "\"ready\"", "\"failed\"", "\"done\""] {
            assert!(WORKER_JS.contains(t), "{t}");
        }
    }

    #[test]
    fn the_worker_s_source_is_one_string_literal() {
        assert_eq!(
            js_string("a\"b\\c\nd\re\tf\u{0}g\u{2028}h\u{2029}é"),
            r#""a\"b\\c\nd\re\tf\u0000g\u2028h\u2029é""#
        );
        let s = js_string(WORKER_JS);
        assert!(!s.contains('\n') && !s.contains('\r'));
        // A loader without the placeholder, or with two, is refused.
        assert!(loader("const x = 1;", "w").is_err());
        let two = format!("{WORKER_PLACEHOLDER}{WORKER_PLACEHOLDER}");
        assert!(loader(&two, "w").is_err());
        assert_eq!(loader(WORKER_PLACEHOLDER, "w").unwrap(), "\"w\"");
    }

    #[test]
    fn a_module_that_is_not_wasm_is_an_error() {
        let base =
            std::env::temp_dir().join(format!("rweb-shell-build-bad-{}", std::process::id()));
        std::fs::create_dir_all(&base).unwrap();
        let input = base.join("not.wasm");
        std::fs::write(&input, b"not wasm").unwrap();
        let err = build(&input, &base.join("out")).unwrap_err();
        assert!(err.contains("not.wasm"), "{err}");
        assert!(!base.join("out").exists());
        std::fs::remove_dir_all(&base).unwrap();
    }
}
