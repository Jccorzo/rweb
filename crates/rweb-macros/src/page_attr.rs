//! `#[page("/route/{id}", loader = path)]`.

use proc_macro2::TokenStream;
use quote::{format_ident, quote, quote_spanned};
use rweb_protocol::page;
use rweb_protocol::route::RoutePattern;
use syn::ext::IdentExt;
use syn::parse::{Parse, ParseStream};
use syn::spanned::Spanned;

/// The attribute's arguments.
pub(crate) struct PageArgs {
    pub(crate) route: syn::LitStr,
    pub(crate) loader: Option<syn::Path>,
}

impl Parse for PageArgs {
    fn parse(input: ParseStream<'_>) -> syn::Result<Self> {
        if input.is_empty() {
            return Err(input.error(
                "expected a route: `#[page(\"/orders/{id}\")]` or `#[page(\"/orders/{id}\", loader = load_order)]`",
            ));
        }
        let route: syn::LitStr = input.parse().map_err(|e| {
            syn::Error::new(
                e.span(),
                "the first argument is the route, a string literal such as \"/orders/{id}\"",
            )
        })?;
        let mut loader = None;
        while !input.is_empty() {
            input.parse::<syn::Token![,]>()?;
            if input.is_empty() {
                break;
            }
            let key: syn::Ident = input.call(syn::Ident::parse_any)?;
            if key != "loader" {
                return Err(syn::Error::new(
                    key.span(),
                    format!("unknown page option `{key}`; the only option is `loader = path`"),
                ));
            }
            if loader.is_some() {
                return Err(syn::Error::new(key.span(), "`loader` is given twice"));
            }
            input.parse::<syn::Token![=]>()?;
            loader = Some(input.parse::<syn::Path>()?);
        }
        Ok(Self { route, loader })
    }
}

/// Parses and validates the route literal, with the error on the literal.
pub(crate) fn parse_route(lit: &syn::LitStr) -> syn::Result<RoutePattern> {
    RoutePattern::parse(&lit.value())
        .map_err(|e| syn::Error::new(lit.span(), format!("invalid route: {e}")))
}

/// The visibility of a generated metadata item: the function's own, or `pub(crate)` for a
/// private function, so the crate's manifest can always name it.
pub(crate) fn meta_vis(vis: &syn::Visibility) -> TokenStream {
    match vis {
        syn::Visibility::Inherited => quote!(pub(crate)),
        other => quote!(#other),
    }
}

pub(crate) fn expand(attr: TokenStream, item: TokenStream) -> syn::Result<TokenStream> {
    let args: PageArgs = syn::parse2(attr)?;
    let func: syn::ItemFn = syn::parse2(item)?;
    let route = parse_route(&args.route)?;
    let signature = page::analyze(&func.sig, &route, args.loader.is_some()).map_err(|e| {
        let span = match e.param {
            Some(i) => func
                .sig
                .inputs
                .iter()
                .nth(i)
                .map_or(func.sig.ident.span(), Spanned::span),
            None => func.sig.ident.span(),
        };
        syn::Error::new(span, e.message)
    })?;

    let name = func.sig.ident.unraw();
    let name_str = name.to_string();
    let meta_ident = format_ident!("__rweb_page_{}", name);
    let loader_ident = format_ident!("__rweb_loader_{}", name);
    let vis = meta_vis(&func.vis);
    let route_str = route.as_str();
    let caps = signature.capabilities.bits();

    let (loader_fn, loader_field) = match &args.loader {
        None => (quote!(), quote!(::core::option::Option::None)),
        Some(loader) => {
            let props_ty = signature
                .props_type()
                .expect("analyze guarantees a props parameter when there is a loader");
            let params: Vec<syn::Ident> = route
                .param_names()
                .map(|p| format_ident!("__rweb_param_{}", p))
                .collect();
            let names: Vec<&str> = route.param_names().collect();
            let span = loader.span();
            let call = quote_spanned!(span=> #loader(#(#params),*).await);
            (
                quote! {
                    #[cfg(feature = "ssr")]
                    #[doc(hidden)]
                    #[allow(missing_docs, dead_code, non_snake_case, clippy::all)]
                    fn #loader_ident(
                        __rweb_params: ::rweb::__private::RouteParams,
                    ) -> ::rweb::__private::BoxFuture<
                        ::core::result::Result<::std::vec::Vec<u8>, ::rweb::__private::LoadError>,
                    > {
                        ::std::boxed::Box::pin(async move {
                            #(let #params = ::rweb::__private::route_param(&__rweb_params, #names)?;)*
                            let __rweb_props: #props_ty = ::rweb::__private::loader_output(#call)?;
                            ::rweb::__private::encode_props(&__rweb_props)
                        })
                    }
                },
                quote!(::core::option::Option::Some(#loader_ident)),
            )
        }
    };

    let line = quote_spanned!(func.sig.ident.span()=> ::core::line!());
    Ok(quote! {
        #func

        #loader_fn

        #[cfg(feature = "ssr")]
        #[doc(hidden)]
        #[allow(missing_docs, dead_code, non_upper_case_globals, clippy::all)]
        #vis const #meta_ident: ::rweb::meta::PageMeta = ::rweb::meta::PageMeta {
            route: #route_str,
            module_path: ::core::module_path!(),
            function: #name_str,
            capabilities: ::rweb::__private::capability_mask(#caps),
            loader: #loader_field,
            file: ::core::file!(),
            line: #line,
        };
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn error(attr: &str, item: &str) -> String {
        expand(attr.parse().unwrap(), item.parse().unwrap())
            .unwrap_err()
            .to_string()
    }

    #[test]
    fn route_errors() {
        assert!(error("\"orders\"", "fn p() {}").contains("starts with `/`"));
        assert!(error("\"/a/{id}/{id}\"", "fn p(id: u8) {}").contains("appears twice"));
        assert!(error("\"/item-{id}\"", "fn p() {}").contains("whole segment"));
        assert!(error("\"/a b\"", "fn p() {}").contains("not allowed"));
        assert!(error("\"/_rweb/x\"", "fn p() {}").contains("reserved"));
    }

    #[test]
    fn argument_errors() {
        assert!(error("", "fn p() {}").contains("expected a route"));
        assert!(error("42", "fn p() {}").contains("string literal"));
        assert!(error("\"/\", title = \"x\"", "fn p() {}").contains("unknown page option `title`"));
        assert!(error("\"/\", loader = a, loader = b", "fn p(x: X) {}").contains("twice"));
    }

    #[test]
    fn signature_errors() {
        assert!(error("\"/u/{name}\"", "fn p() {}").contains("route parameter `name`"));
        assert!(error("\"/\"", "fn p(data: Data) {}").contains("add a loader"));
        assert!(error("\"/\", loader = load", "fn p() {}").contains("no parameter to receive"));
        assert!(error("\"/\"", "async fn p() {}").contains("synchronously"));
    }

    #[test]
    fn expansion_keeps_the_function_and_adds_server_metadata() {
        let out = expand(
            "\"/orders/{id}\", loader = load_order".parse().unwrap(),
            "pub fn order_page(order: &Order, net: OriginHttp) -> Element { todo!() }"
                .parse()
                .unwrap(),
        )
        .unwrap()
        .to_string();
        assert!(out.contains("pub fn order_page"));
        assert!(out.contains("const __rweb_page_order_page"));
        assert!(out.contains("fn __rweb_loader_order_page"));
        assert!(out.contains("route_param (& __rweb_params , \"id\")"));
        assert!(out.contains("let __rweb_props : Order"));
        assert!(out.contains("capability_mask (1u32)"));
        assert_eq!(out.matches("# [cfg (feature = \"ssr\")]").count(), 2);
    }

    #[test]
    fn private_functions_get_crate_visible_metadata() {
        let out = expand("\"/\"".parse().unwrap(), "fn home() {}".parse().unwrap())
            .unwrap()
            .to_string();
        assert!(out.contains("pub (crate) const __rweb_page_home"));
        assert!(out.contains("loader : :: core :: option :: Option :: None"));
    }
}
