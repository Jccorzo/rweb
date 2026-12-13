//! The grammar of `manifest! { pages: [..], server_fns: [..] }`, shared by the macro that
//! expands it and the server's build step that checks it against the source.

use syn::parse::{Parse, ParseStream};
use syn::punctuated::Punctuated;

/// The arguments of `manifest!`: the paths of every page and every server function, relative to
/// the module the invocation is in.
#[derive(Clone, Debug)]
pub struct ManifestArgs {
    /// `pages: [..]`, in order.
    pub pages: Vec<syn::Path>,
    /// `server_fns: [..]`, in order.
    pub server_fns: Vec<syn::Path>,
}

impl Parse for ManifestArgs {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grammar() {
        let args: ManifestArgs = syn::parse_str("pages: [a::b, c], server_fns: [d,]").unwrap();
        assert_eq!(args.pages.len(), 2);
        assert_eq!(args.server_fns.len(), 1);
        let err = |s: &str| syn::parse_str::<ManifestArgs>(s).unwrap_err().to_string();
        assert!(err("routes: [a]").contains("expected `pages"));
        assert!(err("pages: [a], pages: [b]").contains("twice"));
        assert!(syn::parse_str::<ManifestArgs>("").is_ok());
    }
}
