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
//! - `boot.js`, the loader a page a guest runs loads;
//! - `worker.js`, the worker the guest runs in.
//!
//! The directory is written whole: the files go to a sibling directory first, which then takes
//! its place, so a server never reads a mix of two builds.

#![forbid(unsafe_code)]
#![deny(missing_docs)]

use std::path::{Path, PathBuf};
use std::process::ExitCode;

/// The loader, from the shell's crate.
const BOOT_JS: &str = include_str!("../../../apps/rweb-wasm-shell/js/boot.js");
/// The guest's worker, from the shell's crate.
const WORKER_JS: &str = include_str!("../../../apps/rweb-wasm-shell/js/worker.js");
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
        ("boot.js".to_owned(), BOOT_JS.as_bytes().to_vec()),
        ("worker.js".to_owned(), WORKER_JS.as_bytes().to_vec()),
    ];
    replace_dir(out, &files)?;
    Ok(files.into_iter().map(|(n, b)| (n, b.len())).collect())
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
    fn the_loader_imports_the_glue_and_the_worker_by_their_names() {
        assert!(BOOT_JS.contains(&format!("\"./{STEM}.js\"")));
        assert!(BOOT_JS.contains(&format!("\"./{STEM}_bg.wasm\"")));
        assert!(BOOT_JS.contains("\"./worker.js\""));
        // The worker answers the messages the shell sends.
        for t in ["\"init\"", "\"ready\"", "\"failed\"", "\"done\""] {
            assert!(WORKER_JS.contains(t), "{t}");
        }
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
