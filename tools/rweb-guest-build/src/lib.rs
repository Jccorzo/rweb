//! Builds an rweb app's guest module: its library's client build (no `ssr` feature),
//! compiled for `wasm32-unknown-unknown` as a `cdylib` with the workspace's `guest` profile
//! (optimized for size, whole-program, aborting on panic).
//!
//! The app declares its pages with `rweb::guest_pages!`; the module this gives follows
//! `docs/GUEST.md`. A page is identified by its module's BLAKE3 hash, which [`build`] returns
//! with the bytes, and the module by the identity of the app build it belongs to (from its
//! self-description), which a server compares with its own.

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
    /// The identity of the app build it belongs to, as its self-description carries it, in
    /// lowercase hex (`None` when it carries none).
    pub build: Option<String>,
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
    let build = build_identity(&bytes).map_err(|e| {
        format!(
            "{}: the self-description cannot be read: {e}",
            path.display()
        )
    })?;
    Ok(Built {
        path,
        bytes,
        hash,
        build,
    })
}

/// The build identity a module's self-description carries, in lowercase hex: `None` when it
/// has no self-description or the description no identity.
pub fn build_identity(module: &[u8]) -> Result<Option<String>, String> {
    use rweb_view::guest::section::{Description, find};
    let Some(payload) = find(module).map_err(|e| e.to_string())? else {
        return Ok(None);
    };
    let description = Description::decode(payload).map_err(|e| e.to_string())?;
    Ok(description
        .build
        .map(|b| b.iter().map(|byte| format!("{byte:02x}")).collect()))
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
    fn the_build_identity_is_read_from_the_self_description() {
        use rweb_view::guest::section::{Description, NAME};
        let module = |payload: &[u8]| {
            let mut section = vec![u8::try_from(NAME.len()).unwrap()];
            section.extend_from_slice(NAME.as_bytes());
            section.extend_from_slice(payload);
            let mut m = b"\0asm\x01\0\0\0".to_vec();
            m.push(0);
            m.push(u8::try_from(section.len()).unwrap());
            m.extend_from_slice(&section);
            m
        };
        let described = |build: Option<Vec<u8>>| {
            module(
                &Description {
                    contract: 1,
                    level: Some(2),
                    routes: vec!["/".into()],
                    build,
                }
                .encode(),
            )
        };
        assert_eq!(
            build_identity(&described(Some(vec![0xab, 0x01]))),
            Ok(Some("ab01".to_owned()))
        );
        assert_eq!(build_identity(&described(None)), Ok(None));
        assert_eq!(build_identity(b"\0asm\x01\0\0\0"), Ok(None));
        assert!(build_identity(&module(&[1, 5, 0])).is_err());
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
