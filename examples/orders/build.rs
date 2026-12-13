//! Runs the rweb build on the app's sources (so a problem fails `cargo build` at its file, line
//! and column) and embeds them for the server.

fn main() {
    if let Err(e) = rweb_server::build::prepare("src/lib.rs") {
        eprintln!("{e}");
        std::process::exit(1);
    }
}
