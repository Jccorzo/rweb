//! `#[page("/route/{id}", loader = path)]`.

use proc_macro2::TokenStream;
use quote::{format_ident, quote, quote_spanned};
use rweb_protocol::page::{self, PageArgs, PageParam};
use syn::ext::IdentExt;
use syn::spanned::Spanned;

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
    let route = args.pattern()?;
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
    let renders_document = signature.renders_document(&func.sig);

    let name = func.sig.ident.unraw();
    let ident = &func.sig.ident;
    let name_str = name.to_string();
    let meta_ident = format_ident!("__rweb_page_{}", name);
    let load_ident = format_ident!("__rweb_load_{}", name);
    let vis = meta_vis(&func.vis);
    let route_str = route.as_str();
    let caps = signature.capabilities.bits();
    let has_loader = args.loader.is_some();

    let props = match &args.loader {
        None => quote!(let __rweb_props = ();),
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
            quote! {
                #(let #params = ::rweb::__private::route_param(&__rweb_params, #names)?;)*
                let __rweb_props: #props_ty = ::rweb::__private::loader_output(#call)?;
            }
        }
    };

    let document = if renders_document {
        let mut lets = Vec::new();
        let mut call_args = Vec::new();
        for (index, (param, input)) in signature.params.iter().zip(&func.sig.inputs).enumerate() {
            let syn::FnArg::Typed(input) = input else {
                unreachable!("analyze refuses receivers")
            };
            let by_ref = matches!(&*input.ty, syn::Type::Reference(_));
            let ty = page::strip_refs(&input.ty);
            let var = format_ident!("__rweb_arg_{}", index);
            let value = match &param.1 {
                PageParam::Props { .. } => {
                    call_args.push(if by_ref {
                        quote!(&__rweb_props)
                    } else {
                        quote!(__rweb_props)
                    });
                    continue;
                }
                PageParam::Route(route_name) => {
                    let ty = match ty {
                        syn::Type::Path(p) if p.path.is_ident("str") => {
                            quote!(::std::string::String)
                        }
                        other => quote!(#other),
                    };
                    quote!(::rweb::__private::route_param::<#ty>(&__rweb_params, #route_name)?)
                }
                PageParam::Capability(_) => {
                    quote!(::rweb::__private::server_capability::<#ty>())
                }
                PageParam::Context(_) => {
                    unreachable!("a page that takes a context does not render its document")
                }
            };
            lets.push(quote!(let #var = #value;));
            call_args.push(if by_ref { quote!(&#var) } else { quote!(#var) });
        }
        quote!({
            #(#lets)*
            #ident(#(#call_args),*)
        })
    } else {
        quote!(::rweb::__private::describe_props(&__rweb_props))
    };

    let line = quote_spanned!(func.sig.ident.span()=> ::core::line!());
    Ok(quote! {
        #func

        #[cfg(feature = "ssr")]
        #[doc(hidden)]
        #[allow(missing_docs, dead_code, non_snake_case, unused_variables, clippy::all)]
        fn #load_ident(
            __rweb_params: ::rweb::__private::RouteParams,
            __rweb_wants: ::rweb::__private::Wants,
        ) -> ::rweb::__private::BoxFuture<
            ::core::result::Result<::rweb::__private::Loaded, ::rweb::__private::LoadError>,
        > {
            ::std::boxed::Box::pin(async move {
                #props
                let __rweb_bytes = ::rweb::__private::encode_props(&__rweb_props)?;
                let __rweb_document = match __rweb_wants {
                    ::rweb::__private::Wants::Props => ::core::option::Option::None,
                    ::rweb::__private::Wants::PropsAndDocument => {
                        ::core::option::Option::Some(#document)
                    }
                };
                ::core::result::Result::Ok(::rweb::__private::Loaded {
                    props: __rweb_bytes,
                    document: __rweb_document,
                })
            })
        }

        #[cfg(feature = "ssr")]
        #[doc(hidden)]
        #[allow(missing_docs, dead_code, non_upper_case_globals, clippy::all)]
        #vis const #meta_ident: ::rweb::meta::PageMeta = ::rweb::meta::PageMeta {
            route: #route_str,
            module_path: ::core::module_path!(),
            function: #name_str,
            capabilities: ::rweb::__private::capability_mask(#caps),
            has_loader: #has_loader,
            renders_document: #renders_document,
            load: #load_ident,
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
        assert!(out.contains("fn __rweb_load_order_page"));
        assert!(out.contains("route_param (& __rweb_params , \"id\")"));
        assert!(out.contains("let __rweb_props : Order"));
        assert!(out.contains("capability_mask (1u32)"));
        assert!(out.contains("has_loader : true"));
        assert!(out.contains("renders_document : false"));
        assert!(out.contains("describe_props (& __rweb_props)"));
        assert_eq!(out.matches("# [cfg (feature = \"ssr\")]").count(), 2);
    }

    #[test]
    fn private_functions_get_crate_visible_metadata() {
        let out = expand("\"/\"".parse().unwrap(), "fn home() {}".parse().unwrap())
            .unwrap()
            .to_string();
        assert!(out.contains("pub (crate) const __rweb_page_home"));
        assert!(out.contains("has_loader : false"));
    }

    #[test]
    fn document_pages_are_run_with_inert_capabilities() {
        let out = expand(
            "\"/users/{name}\"".parse().unwrap(),
            "pub fn user(name: &str, nav: &Navigator) -> Document { todo!() }"
                .parse()
                .unwrap(),
        )
        .unwrap()
        .to_string();
        assert!(out.contains("renders_document : true"));
        assert!(out.contains(
            "route_param :: < :: std :: string :: String > (& __rweb_params , \"name\")"
        ));
        assert!(out.contains("server_capability :: < Navigator > ()"));
        assert!(out.contains("user (& __rweb_arg_0 , & __rweb_arg_1)"));
    }
}
