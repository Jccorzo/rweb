//! What several of the server's tests share: a server for the orders example with a guest
//! module serving its interactive pages, which every such server needs to start.
//!
//! The module is a minimal WebAssembly binary holding only a self-description: the server
//! reads the bytes and that section, never compiles them.

#![allow(dead_code)]

use rweb_server::AppBundle;
use rweb_server::guest::GuestModule;
use rweb_server::http::{Server, ServerConfig};
use rweb_view::guest::section::{Description, NAME};

pub mod log;

/// The orders example's page of actions.
pub const ACTIONS: &str = "/orders/{id}/actions";
/// The orders example's form page.
pub const DELIVERY: &str = "/orders/{id}/delivery";
/// The orders example's page of text and links.
pub const ABOUT: &str = "/orders/{id}/about";
/// The orders example's page of an order's items.
pub const ITEMS: &str = "/orders/{id}/items";
/// The orders example's page of an order's shipping.
pub const SHIPPING: &str = "/orders/{id}/shipping";
/// The orders example's page with a long list.
pub const ARCHIVE: &str = "/archive";

/// A WebAssembly 1.0 preamble, then the `rweb.guest` section describing a module of the
/// example's build that serves `routes`.
pub fn describing(routes: &[&str]) -> Vec<u8> {
    describing_build(routes, app_build())
}

/// The same, with the build identity `build`.
pub fn describing_build(routes: &[&str], build: Option<Vec<u8>>) -> Vec<u8> {
    describing_level(routes, build, rweb_view::vocab::LEVEL)
}

/// The same, for clients that read level `level` of the view vocabulary.
pub fn describing_level(routes: &[&str], build: Option<Vec<u8>>, level: u32) -> Vec<u8> {
    let payload = Description {
        contract: rweb_view::guest::CONTRACT,
        level: Some(level),
        routes: routes.iter().map(|r| (*r).to_owned()).collect(),
        build,
    }
    .encode();
    let mut m = b"\0asm\x01\0\0\0".to_vec();
    push_section(&mut m, NAME, &payload);
    m
}

/// `module` with a custom section of `n` bytes that compress poorly: another module that says
/// the same of itself.
pub fn padded(mut module: Vec<u8>, n: usize) -> Vec<u8> {
    // xorshift: bytes that do not compress.
    let mut x: u64 = 0x2545_F491_4F6C_DD1D;
    let padding: Vec<u8> = (0..n)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            (x >> 56) as u8
        })
        .collect();
    push_section(&mut module, "padding", &padding);
    module
}

fn push_section(module: &mut Vec<u8>, name: &str, payload: &[u8]) {
    let mut section = Vec::new();
    leb(&mut section, name.len());
    section.extend_from_slice(name.as_bytes());
    section.extend_from_slice(payload);
    module.push(0);
    leb(module, section.len());
    module.extend_from_slice(&section);
}

/// The build identity of the example's pages, as the example's guest module carries it.
pub fn app_build() -> Option<Vec<u8>> {
    rweb_example_orders::manifest()
        .pages()
        .iter()
        .find(|p| p.route == ACTIONS)
        .and_then(|p| p.build)
        .map(|b| b.as_bytes().to_vec())
}

fn leb(out: &mut Vec<u8>, mut v: usize) {
    loop {
        let byte = (v & 0x7f) as u8;
        v >>= 7;
        if v == 0 {
            out.push(byte);
            return;
        }
        out.push(byte | 0x80);
    }
}

/// `config` with a module serving the interactive pages of `bundle`.
pub fn with_guest(config: ServerConfig, bundle: &AppBundle) -> ServerConfig {
    config.with_guest(
        GuestModule::from_bytes(
            describing(&[ACTIONS, DELIVERY, ABOUT, ITEMS, SHIPPING, ARCHIVE]),
            bundle,
        )
        .unwrap(),
    )
}

/// A server for `bundle` (the orders example, or one of its variants) with `config` and a
/// module serving its interactive pages.
pub fn server(bundle: AppBundle, config: ServerConfig) -> Server {
    let config = with_guest(config, &bundle);
    Server::new(bundle, config).unwrap()
}
