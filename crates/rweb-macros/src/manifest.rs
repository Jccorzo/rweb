//! `manifest! { pages: [..], server_fns: [..] }`: the explicit registration of an app's pages
//! and server functions.

use proc_macro2::TokenStream;
use quote::{format_ident, quote};
use rweb_protocol::manifest::ManifestArgs;
use syn::ext::IdentExt;

fn meta_path(path: &syn::Path, prefix: &str) -> syn::Path {
    let mut out = path.clone();
    if let Some(last) = out.segments.last_mut() {
        last.ident = format_ident!("{}{}", prefix, last.ident.unraw(), span = last.ident.span());
    }
    out
}

pub(crate) fn expand(input: TokenStream) -> syn::Result<TokenStream> {
    let manifest: ManifestArgs = syn::parse2(input)?;
    let pages = manifest.pages.iter().map(|p| meta_path(p, "__rweb_page_"));
    let server_fns = manifest
        .server_fns
        .iter()
        .map(|p| meta_path(p, "__rweb_server_"));
    Ok(quote! {
        ::rweb::meta::AppManifest::new()
            #(.page(#pages))*
            #(.server_fn(#server_fns))*
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_the_registration_chain() {
        let out = expand(
            "pages: [orders::order_page, home], server_fns: [orders::load_order,]"
                .parse()
                .unwrap(),
        )
        .unwrap()
        .to_string();
        assert_eq!(
            out,
            ":: rweb :: meta :: AppManifest :: new () . page (orders :: __rweb_page_order_page) . page (__rweb_page_home) . server_fn (orders :: __rweb_server_load_order)"
        );
    }

    #[test]
    fn rejects_unknown_and_repeated_keys() {
        let err = |s: &str| expand(s.parse().unwrap()).unwrap_err().to_string();
        assert!(err("routes: [a]").contains("expected `pages"));
        assert!(err("pages: [a], pages: [b]").contains("twice"));
        assert!(expand(TokenStream::new()).is_ok());
    }
}
