//! Builds an rweb app's guest module and prints its hash, the identity of the app build it
//! belongs to, its size and its path.
//!
//! ```text
//! cargo run -p rweb-guest-build -- rweb-example-orders-guest
//! ```

#![forbid(unsafe_code)]
#![deny(missing_docs)]

use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [package] = args.as_slice() else {
        eprintln!("usage: rweb-guest-build <package>");
        return ExitCode::from(2);
    };
    let dir = match std::env::current_dir() {
        Ok(d) => d,
        Err(e) => {
            eprintln!("rweb-guest-build: {e}");
            return ExitCode::FAILURE;
        }
    };
    match rweb_guest_build::build(package, &dir) {
        Ok(built) => {
            println!("hash  {}", built.hash);
            println!("build {}", built.build.as_deref().unwrap_or("none"));
            println!("size  {} bytes", built.bytes.len());
            println!("path  {}", built.path.display());
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("rweb-guest-build: {e}");
            ExitCode::FAILURE
        }
    }
}
