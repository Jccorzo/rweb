//! `#[server]` and `#[server(idempotent)]`.

use proc_macro2::TokenStream;
use quote::{format_ident, quote, quote_spanned};
use syn::ext::IdentExt;
use syn::parse::{Parse, ParseStream};
use syn::punctuated::Punctuated;
use syn::spanned::Spanned;

use crate::page_attr::meta_vis;

/// The attribute's arguments.
pub(crate) struct ServerArgs {
    pub(crate) idempotent: bool,
}

impl Parse for ServerArgs {
    fn parse(input: ParseStream<'_>) -> syn::Result<Self> {
        let options = Punctuated::<syn::Ident, syn::Token![,]>::parse_terminated_with(
            input,
            syn::Ident::parse_any,
        )?;
        let mut idempotent = false;
        for option in options {
            if option != "idempotent" {
                return Err(syn::Error::new(
                    option.span(),
                    format!("unknown server option `{option}`; the only option is `idempotent`"),
                ));
            }
            if idempotent {
                return Err(syn::Error::new(
                    option.span(),
                    "`idempotent` is given twice",
                ));
            }
            idempotent = true;
        }
        Ok(Self { idempotent })
    }
}

/// One argument of a server function: its name and type.
struct Arg {
    name: syn::Ident,
    ty: syn::Type,
}

fn contains_impl_trait(ty: &syn::Type) -> bool {
    struct Finder(bool);
    impl<'a> syn::visit::Visit<'a> for Finder {
        fn visit_type_impl_trait(&mut self, _: &'a syn::TypeImplTrait) {
            self.0 = true;
        }
    }
    let mut finder = Finder(false);
    syn::visit::Visit::visit_type(&mut finder, ty);
    finder.0
}

/// Checks the signature rules of a server function and returns its arguments.
fn check_signature(sig: &syn::Signature) -> syn::Result<(Vec<Arg>, syn::Type)> {
    if sig.asyncness.is_none() {
        return Err(syn::Error::new(
            sig.fn_token.span(),
            "a server function must be `async`: on the client it is a network call",
        ));
    }
    if let Some(param) = sig.generics.params.first() {
        return Err(syn::Error::new(
            param.span(),
            "a server function cannot be generic: each one is a fixed endpoint with a fixed schema",
        ));
    }
    if let Some(variadic) = &sig.variadic {
        return Err(syn::Error::new(
            variadic.span(),
            "variadic functions are not supported",
        ));
    }
    let ret = match &sig.output {
        syn::ReturnType::Type(_, ty) => (**ty).clone(),
        syn::ReturnType::Default => {
            return Err(syn::Error::new(
                sig.paren_token.span.close(),
                "a server function returns `Result<T, E>` (with `E: From<rweb::rpc::RpcError>`), so a failed call can be reported",
            ));
        }
    };
    if contains_impl_trait(&ret) {
        return Err(syn::Error::new(
            ret.span(),
            "the return type must be a concrete type: it is decoded on the client",
        ));
    }
    let mut args = Vec::new();
    for input in &sig.inputs {
        let arg = match input {
            syn::FnArg::Receiver(r) => {
                return Err(syn::Error::new(
                    r.span(),
                    "a server function is a free function and cannot take `self`",
                ));
            }
            syn::FnArg::Typed(arg) => arg,
        };
        let name = match &*arg.pat {
            syn::Pat::Ident(p) if p.by_ref.is_none() && p.subpat.is_none() => p.ident.clone(),
            other => {
                return Err(syn::Error::new(
                    other.span(),
                    "server function arguments must be plain names (`order_id: u64`)",
                ));
            }
        };
        if matches!(&*arg.ty, syn::Type::Reference(_)) {
            return Err(syn::Error::new(
                arg.ty.span(),
                "server function arguments are sent over the network: take an owned type (`String`, not `&str`)",
            ));
        }
        if contains_impl_trait(&arg.ty) {
            return Err(syn::Error::new(
                arg.ty.span(),
                "server function arguments must be concrete types: they are decoded on the server",
            ));
        }
        args.push(Arg {
            name,
            ty: (*arg.ty).clone(),
        });
    }
    Ok((args, ret))
}

/// Attributes that also belong on the client stub: documentation, lint levels, `cfg`,
/// deprecation. Anything else (instrumentation, other macros) stays on the server function.
fn stub_attrs(attrs: &[syn::Attribute]) -> Vec<&syn::Attribute> {
    const KEEP: &[&str] = &[
        "doc",
        "cfg",
        "allow",
        "warn",
        "deny",
        "expect",
        "deprecated",
    ];
    attrs
        .iter()
        .filter(|a| KEEP.iter().any(|k| a.path().is_ident(k)))
        .collect()
}

pub(crate) fn expand(attr: TokenStream, item: TokenStream) -> syn::Result<TokenStream> {
    let args: ServerArgs = syn::parse2(attr)?;
    let func: syn::ItemFn = syn::parse2(item)?;
    let (params, ret) = check_signature(&func.sig)?;
    let idempotent = args.idempotent;

    let ident = &func.sig.ident;
    let name = ident.unraw();
    let name_str = name.to_string();
    let meta_ident = format_ident!("__rweb_server_{}", name);
    let handler_ident = format_ident!("__rweb_server_handler_{}", name);
    let meta_vis = meta_vis(&func.vis);
    let vis = &func.vis;
    let names: Vec<&syn::Ident> = params.iter().map(|a| &a.name).collect();
    let types: Vec<&syn::Type> = params.iter().map(|a| &a.ty).collect();
    let attrs = stub_attrs(&func.attrs);
    let line = quote_spanned!(ident.span()=> ::core::line!());
    let ret_span = ret.span();
    let ret_check = quote_spanned!(ret_span=> ::rweb::__private::assert_rpc_return::<#ret>());

    Ok(quote! {
        #[cfg(feature = "ssr")]
        #func

        #[cfg(not(feature = "ssr"))]
        #(#attrs)*
        #vis async fn #ident(#(#names: #types),*) -> #ret {
            ::rweb::__private::call_server::<(#(#types,)*), #ret>(
                ::core::module_path!(),
                #name_str,
                #idempotent,
                (#(#names,)*),
            )
            .await
        }

        #[cfg(feature = "ssr")]
        #[doc(hidden)]
        #[allow(missing_docs, dead_code, non_snake_case, clippy::all)]
        fn #handler_ident(
            __rweb_body: ::std::vec::Vec<u8>,
        ) -> ::rweb::__private::BoxFuture<
            ::core::result::Result<::std::vec::Vec<u8>, ::rweb::rpc::RpcError>,
        > {
            ::std::boxed::Box::pin(async move {
                #ret_check;
                let (#(#names,)*): (#(#types,)*) = ::rweb::__private::decode_args(&__rweb_body)?;
                let __rweb_out: #ret = #ident(#(#names),*).await;
                ::rweb::__private::encode_result(&__rweb_out)
            })
        }

        #[cfg(feature = "ssr")]
        #[doc(hidden)]
        #[allow(missing_docs, dead_code, non_upper_case_globals, clippy::all)]
        #meta_vis const #meta_ident: ::rweb::meta::ServerFnMeta = ::rweb::meta::ServerFnMeta {
            module_path: ::core::module_path!(),
            function: #name_str,
            idempotent: #idempotent,
            handler: #handler_ident,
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
    fn option_errors() {
        assert!(error("cached", "async fn f() -> R {}").contains("unknown server option `cached`"));
        assert!(error("idempotent, idempotent", "async fn f() -> R {}").contains("twice"));
    }

    #[test]
    fn signature_errors() {
        assert!(error("", "fn f() -> R {}").contains("must be `async`"));
        assert!(error("", "async fn f<T>() -> R {}").contains("cannot be generic"));
        assert!(error("", "async fn f<'a>() -> R {}").contains("cannot be generic"));
        assert!(error("", "async fn f() {}").contains("returns `Result<T, E>`"));
        assert!(error("", "async fn f() -> impl Sized {}").contains("concrete"));
        assert!(error("", "async fn f(&self) -> R {}").contains("cannot take `self`"));
        assert!(error("", "async fn f((a, b): (u8, u8)) -> R {}").contains("plain names"));
        assert!(error("", "async fn f(name: &str) -> R {}").contains("owned type"));
        assert!(error("", "async fn f(it: Vec<impl Sized>) -> R {}").contains("concrete"));
    }

    #[test]
    fn expansion_has_both_builds() {
        let out = expand(
            "idempotent".parse().unwrap(),
            "/// Loads.\n#[tracing::instrument] pub async fn load_order(mut id: u64, tag: String) -> Result<Order, RpcError> { db().await }"
                .parse()
                .unwrap(),
        )
        .unwrap()
        .to_string();
        // Server build: the function as written, a handler, the metadata.
        assert!(out.contains("db () . await"));
        assert!(out.contains("const __rweb_server_load_order"));
        assert!(out.contains("idempotent : true"));
        // Client build: a stub without the body, `mut`, or non-documentation attributes.
        let stub_at = out.find("# [cfg (not (feature = \"ssr\"))]").unwrap();
        let stub = &out[stub_at..out[stub_at..].find("call_server").unwrap() + stub_at];
        assert!(stub.contains("# [doc = \" Loads.\"]"));
        assert!(!stub.contains("tracing"));
        assert!(stub.contains("pub async fn load_order (id : u64 , tag : String)"));
        assert_eq!(
            out.matches("db ()").count(),
            1,
            "the body appears once, in the server build"
        );
    }
}
