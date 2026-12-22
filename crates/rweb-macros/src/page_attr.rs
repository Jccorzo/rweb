//! `#[page("/route/{id}", loader = path)]`.

use proc_macro2::TokenStream;
use quote::{format_ident, quote, quote_spanned};
use rweb_protocol::http::DataKind;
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
    let data_kind = signature.data_kind(&func.sig);

    let name = func.sig.ident.unraw();
    let ident = &func.sig.ident;
    let name_str = name.to_string();
    let meta_ident = format_ident!("__rweb_page_{}", name);
    let load_ident = format_ident!("__rweb_load_{}", name);
    let vis = meta_vis(&func.vis);
    let route_str = route.as_str();
    let caps = signature.capabilities.bits();
    let has_loader = args.loader.is_some();
    let runs = match args.runs {
        page::Runs::Guest => quote!(::rweb::meta::Runs::Guest),
        page::Runs::Server => quote!(::rweb::meta::Runs::Server),
    };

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

    let rendered = if let Some(kind) = data_kind {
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
                    quote!(::rweb::__private::render_param::<#ty>(&__rweb_params, #route_name)?)
                }
                PageParam::Capability(_) => {
                    quote!(::rweb::__private::server_capability::<#ty>())
                }
                PageParam::Context(_) => {
                    unreachable!("a page that takes a context is not rendered on the server")
                }
            };
            lets.push(quote!(let #var = #value;));
            call_args.push(if by_ref { quote!(&#var) } else { quote!(#var) });
        }
        let rendered = match kind {
            DataKind::Document => {
                quote!(::rweb::__private::Rendered::Document(#ident(#(#call_args),*)))
            }
            DataKind::Scene => quote!(::rweb::__private::Rendered::Scene {
                scene: ::std::boxed::Box::new(#ident(#(#call_args),*)),
                described: ::rweb::__private::describe_props(&__rweb_props),
            }),
        };
        quote!({
            #(#lets)*
            ::core::result::Result::Ok(#rendered)
        })
    } else {
        quote!(::core::result::Result::Ok(
            ::rweb::__private::Rendered::Described(::rweb::__private::describe_props(
                &__rweb_props
            ))
        ))
    };
    let data = match data_kind {
        Some(DataKind::Document) => {
            quote!(::core::option::Option::Some(
                ::rweb::data::DataKind::Document
            ))
        }
        Some(DataKind::Scene) => {
            quote!(::core::option::Option::Some(::rweb::data::DataKind::Scene))
        }
        None => quote!(::core::option::Option::None),
    };

    let (build, tracked) = crate::build_identity::tokens()?;
    let (guest, first_frame) =
        match guest_adapter(&func, &signature, &name, &vis, route_str, &build) {
            Some((tokens, adapter)) => (tokens, quote!(::core::option::Option::Some(#adapter))),
            None => (TokenStream::new(), quote!(::core::option::Option::None)),
        };
    if args.runs == page::Runs::Server && guest.is_empty() {
        return Err(syn::Error::new(
            func.sig.ident.span(),
            "only an interactive page with a body (one that returns `Div`) can run on the server",
        ));
    }
    let line = quote_spanned!(func.sig.ident.span()=> ::core::line!());
    Ok(quote! {
        #func

        #guest

        #tracked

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
                let __rweb_rendered = match __rweb_wants {
                    ::rweb::__private::Wants::Props => ::core::option::Option::None,
                    ::rweb::__private::Wants::PropsAndRender => ::core::option::Option::Some(
                        ::rweb::__private::render_page(|| #rendered),
                    ),
                };
                ::core::result::Result::Ok(::rweb::__private::Loaded {
                    props: __rweb_bytes,
                    rendered: __rweb_rendered,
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
            data: #data,
            load: #load_ident,
            first_frame: #first_frame,
            runs: #runs,
            build: #build,
            file: ::core::file!(),
            line: #line,
        };
    })
}

/// An interactive page (one returning `Div`, taking at most `&mut Window` and `&mut App` as
/// contexts) gets an adapter from page arguments (`rweb::guest::PageArgs`) to its own, and a
/// `rweb::guest::GuestPageDef` constant `__rweb_guest_page_<name>` for `guest_pages!`: a
/// guest renders the page through it, and the server renders its first frame through it.
/// Returns the items and the adapter's name; other pages get nothing (`None`).
fn guest_adapter(
    func: &syn::ItemFn,
    signature: &page::PageSignature,
    name: &syn::Ident,
    vis: &TokenStream,
    route: &str,
    build: &TokenStream,
) -> Option<(TokenStream, syn::Ident)> {
    let returns_div = match &func.sig.output {
        syn::ReturnType::Type(_, ty) => matches!(
            &**ty,
            syn::Type::Path(p) if p.path.segments.last().is_some_and(|s| s.ident == "Div")
        ),
        syn::ReturnType::Default => false,
    };
    if !returns_div {
        return None;
    }
    let ident = &func.sig.ident;
    let adapter = format_ident!("__rweb_guest_{}", name);
    let def = format_ident!("__rweb_guest_page_{}", name);
    let mut lets = Vec::new();
    let mut call_args = Vec::new();
    for (index, (param, input)) in signature.params.iter().zip(&func.sig.inputs).enumerate() {
        let syn::FnArg::Typed(input) = input else {
            return None;
        };
        let by_ref = matches!(&*input.ty, syn::Type::Reference(_));
        let ty = page::strip_refs(&input.ty);
        let var = format_ident!("__rweb_arg_{}", index);
        let value = match &param.1 {
            PageParam::Context(kind) if kind == "Window" => {
                call_args.push(quote!(__rweb_window));
                continue;
            }
            PageParam::Context(kind) if kind == "App" => {
                call_args.push(quote!(__rweb_cx));
                continue;
            }
            PageParam::Context(_) => return None,
            PageParam::Route(route_name) => {
                let ty = match ty {
                    syn::Type::Path(p) if p.path.is_ident("str") => quote!(::std::string::String),
                    other => quote!(#other),
                };
                quote!(__rweb_args.route_param::<#ty>(#route_name)?)
            }
            PageParam::Props { ty } => quote!(__rweb_args.props::<#ty>()?),
            PageParam::Capability(_) => quote!(__rweb_args.capability::<#ty>()?),
        };
        lets.push(quote!(let #var = #value;));
        call_args.push(if by_ref { quote!(&#var) } else { quote!(#var) });
    }
    let tokens = quote! {
        #[doc(hidden)]
        #[allow(missing_docs, dead_code, non_snake_case, unused_variables, clippy::all)]
        fn #adapter(
            __rweb_args: &::rweb::guest::PageArgs,
            __rweb_window: &mut ::rweb::ui::Window,
            __rweb_cx: &mut ::rweb::ui::App,
        ) -> ::core::result::Result<::rweb::ui::Div, ::rweb::guest::PageError> {
            #(#lets)*
            ::core::result::Result::Ok(#ident(#(#call_args),*))
        }

        #[doc(hidden)]
        #[allow(missing_docs, dead_code, non_upper_case_globals, clippy::all)]
        #vis const #def: ::rweb::guest::GuestPageDef = ::rweb::guest::GuestPageDef {
            route: #route,
            render: #adapter,
            build: #build,
        };
    };
    Some((tokens, adapter))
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
        assert!(
            error("\"/\", runs = moon", "fn p() {}").contains("`guest` (the default) or `server`")
        );
        assert!(error("\"/\", runs = server, runs = guest", "fn p() {}").contains("twice"));
    }

    #[test]
    fn a_page_says_where_its_logic_runs() {
        let page = |attr: &str| {
            expand(
                attr.parse().unwrap(),
                "pub fn actions(window: &mut Window, cx: &mut App) -> Div { todo!() }"
                    .parse()
                    .unwrap(),
            )
            .unwrap()
            .to_string()
        };
        assert!(page("\"/a\"").contains("runs : :: rweb :: meta :: Runs :: Guest"));
        assert!(page("\"/a\", runs = guest").contains("runs : :: rweb :: meta :: Runs :: Guest"));
        let server = page("\"/a\", runs = server");
        assert!(server.contains("runs : :: rweb :: meta :: Runs :: Server"));
        // A page with no logic of its own cannot say it runs on the server: a document, and a
        // page without a body, whose guest is written elsewhere.
        for source in ["fn p() -> Document { todo!() }", "fn p() {}"] {
            let e = error("\"/a\", runs = server", source);
            assert!(e.contains("only an interactive page with a body"), "{e}");
        }
        // The same adapter either way: one page source, either place.
        assert!(server.contains("const __rweb_guest_page_actions"));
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
        assert!(out.contains("data : :: core :: option :: Option :: None"));
        assert!(out.contains("describe_props (& __rweb_props)"));
        assert!(out.contains("Wants :: PropsAndRender"));
        assert!(out.contains("render_page"));
        assert_eq!(out.matches("# [cfg (feature = \"ssr\")]").count(), 2);
    }

    #[test]
    fn interactive_pages_get_an_adapter_for_guests_and_the_server_s_first_frame() {
        let out = expand(
            "\"/orders/{id}/actions\"".parse().unwrap(),
            "pub fn actions(id: u64, window: &mut Window, cx: &mut App) -> Div { todo!() }"
                .parse()
                .unwrap(),
        )
        .unwrap()
        .to_string();
        assert!(out.contains("fn __rweb_guest_actions"));
        assert!(out.contains("const __rweb_guest_page_actions"));
        assert!(out.contains("route_param :: < u64 > (\"id\")"));
        assert!(out.contains("actions (__rweb_arg_0 , __rweb_window , __rweb_cx)"));
        // In every build: guests render through it, and so does the server's first frame.
        assert_eq!(out.matches("# [cfg (not (feature = \"ssr\"))]").count(), 0);
        assert!(
            out.contains(
                "first_frame : :: core :: option :: Option :: Some (__rweb_guest_actions)"
            )
        );
        // A document page, and one taking another context, get none.
        for item in [
            "pub fn doc(id: u64) -> Document { todo!() }",
            "pub fn other(id: u64, cx: &mut Context<Foo>) -> Div { todo!() }",
        ] {
            let out = expand("\"/orders/{id}\"".parse().unwrap(), item.parse().unwrap())
                .unwrap()
                .to_string();
            assert!(!out.contains("__rweb_guest"), "{item}");
            assert!(
                out.contains("first_frame : :: core :: option :: Option :: None"),
                "{item}"
            );
        }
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
        assert!(out.contains(
            "data : :: core :: option :: Option :: Some (:: rweb :: data :: DataKind :: Document)"
        ));
        assert!(out.contains(
            "render_param :: < :: std :: string :: String > (& __rweb_params , \"name\")"
        ));
        assert!(out.contains("server_capability :: < Navigator > ()"));
        assert!(out.contains("Rendered :: Document (user (& __rweb_arg_0 , & __rweb_arg_1))"));
    }

    #[test]
    fn scene_pages_are_rendered_on_the_server_too() {
        let out = expand(
            "\"/showroom\"".parse().unwrap(),
            "pub fn showroom() -> Scene3dDesc { todo!() }"
                .parse()
                .unwrap(),
        )
        .unwrap()
        .to_string();
        assert!(out.contains(
            "data : :: core :: option :: Option :: Some (:: rweb :: data :: DataKind :: Scene)"
        ));
        assert!(out.contains("scene : :: std :: boxed :: Box :: new (showroom ())"));
        assert!(
            out.contains("described : :: rweb :: __private :: describe_props (& __rweb_props)")
        );
        assert!(!out.contains("__rweb_guest"));
    }
}
