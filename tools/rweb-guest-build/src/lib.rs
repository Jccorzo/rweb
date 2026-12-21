//! Builds an rweb app's guest module: its library's client build (no `ssr` feature),
//! compiled for `wasm32-unknown-unknown` as a `cdylib` with the workspace's `guest` profile
//! (optimized for size, whole-program, aborting on panic).
//!
//! The app declares its pages with `rweb::guest_pages!`; the module this gives follows
//! `docs/GUEST.md`. A page is identified by its module's BLAKE3 hash, which [`build`] returns
//! with the bytes.

#![forbid(unsafe_code)]
#![deny(missing_docs)]

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// The target a guest is compiled for.
pub const TARGET: &str = "wasm32-unknown-unknown";
/// The cargo profile a guest is compiled with.
pub const PROFILE: &str = "guest";

/// A built guest module.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Built {
    /// Where cargo wrote it.
    pub path: PathBuf,
    /// Its bytes.
    pub bytes: Vec<u8>,
    /// Its BLAKE3 hash, as 64 lowercase hex digits.
    pub hash: String,
}

/// The cargo command that builds `package`'s guest, run in `dir` (a directory of the
/// workspace).
pub fn command(package: &str, dir: &Path) -> Command {
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let mut cmd = Command::new(cargo);
    cmd.current_dir(dir).args([
        "rustc",
        "--quiet",
        "-p",
        package,
        "--lib",
        "--target",
        TARGET,
        "--profile",
        PROFILE,
        "--no-default-features",
        "--crate-type",
        "cdylib",
        "--message-format",
        "json-render-diagnostics",
    ]);
    cmd
}

/// Builds `package`'s guest from `dir` (a directory of its workspace): its bytes, path and
/// hash. Cargo's own output goes to this process's standard error.
pub fn build(package: &str, dir: &Path) -> Result<Built, String> {
    let output = command(package, dir)
        .stderr(Stdio::inherit())
        .output()
        .map_err(|e| format!("cargo cannot run: {e}"))?;
    if !output.status.success() {
        return Err(format!(
            "cargo failed to build `{package}`'s guest ({})",
            output.status
        ));
    }
    let path = wasm_artifact(&String::from_utf8_lossy(&output.stdout))
        .ok_or_else(|| format!("cargo built no WebAssembly module for `{package}`"))?;
    let bytes = std::fs::read(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    let hash = blake3::hash(&bytes).to_hex().to_string();
    Ok(Built { path, bytes, hash })
}

/// The `.wasm` file of the last compiler artifact in cargo's JSON messages.
fn wasm_artifact(messages: &str) -> Option<PathBuf> {
    messages
        .lines()
        .rev()
        .filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
        .filter(|m| m["reason"] == "compiler-artifact")
        .filter_map(|m| {
            m["filenames"]
                .as_array()?
                .iter()
                .filter_map(|f| f.as_str())
                .find(|f| f.ends_with(".wasm"))
                .map(PathBuf::from)
        })
        .next()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_module_is_the_last_artifact_with_a_wasm_file() {
        let messages = r#"{"reason":"compiler-artifact","filenames":["/t/libserde.rlib"]}
not json
{"reason":"compiler-artifact","filenames":["/t/app.d","/t/app.wasm"]}
{"reason":"build-finished","success":true}"#;
        assert_eq!(wasm_artifact(messages), Some(PathBuf::from("/t/app.wasm")));
        assert_eq!(wasm_artifact(r#"{"reason":"build-finished"}"#), None);
    }

    #[test]
    fn the_command_builds_the_client_build_as_a_cdylib_for_wasm() {
        let cmd = command("my-app", Path::new("."));
        let args: Vec<_> = cmd
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        let joined = args.join(" ");
        assert!(joined.contains("-p my-app --lib --target wasm32-unknown-unknown --profile guest"));
        assert!(joined.contains("--no-default-features --crate-type cdylib"));
    }
}
