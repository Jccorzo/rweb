//! `manifest! { pages: [..], server_fns: [..] }`: the explicit registration of an app's pages
//! and server functions.

use proc_macro2::TokenStream;
use quote::{format_ident, quote};
use syn::ext::IdentExt;
use syn::parse::{Parse, ParseStream};
use syn::punctuated::Punctuated;

struct Manifest {
    pages: Vec<syn::Path>,
    server_fns: Vec<syn::Path>,
}

impl Parse for Manifest {
    fn parse(input: ParseStream<'_>) -> syn::Result<Self> {
        let mut pages = None;
        let mut server_fns = None;
        while !input.is_empty() {
            let key: syn::Ident = input.parse()?;
            input.parse::<syn::Token![:]>()?;
            let content;
            syn::bracketed!(content in input);
            let paths: Vec<syn::Path> =
                Punctuated::<syn::Path, syn::Token![,]>::parse_terminated(&content)?
                    .into_iter()
                    .collect();
            let slot = match key.to_string().as_str() {
                "pages" => &mut pages,
                "server_fns" => &mut server_fns,
                _ => {
                    return Err(syn::Error::new(
                        key.span(),
                        "expected `pages: [..]` or `server_fns: [..]`",
                    ));
                }
            };
            if slot.replace(paths).is_some() {
                return Err(syn::Error::new(
                    key.span(),
                    format!("`{key}` is given twice"),
                ));
            }
            if !input.is_empty() {
                input.parse::<syn::Token![,]>()?;
            }
        }
        Ok(Self {
            pages: pages.unwrap_or_default(),
            server_fns: server_fns.unwrap_or_default(),
        })
    }
}

/// `a::b::name` → `a::b::<prefix>name`.
fn meta_path(path: &syn::Path, prefix: &str) -> syn::Path {
    let mut out = path.clone();
    if let Some(last) = out.segments.last_mut() {
        last.ident = format_ident!("{}{}", prefix, last.ident.unraw(), span = last.ident.span());
    }
    out
}

pub(crate) fn expand(input: TokenStream) -> syn::Result<TokenStream> {
    let manifest: Manifest = syn::parse2(input)?;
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
