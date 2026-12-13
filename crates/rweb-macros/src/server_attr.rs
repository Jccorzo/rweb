//! `#[server]` and `#[server(idempotent)]`.

use proc_macro2::TokenStream;
use quote::{format_ident, quote, quote_spanned};
use rweb_protocol::server::{ServerArgs, check_signature};
use syn::ext::IdentExt;
use syn::spanned::Spanned;

use crate::page_attr::meta_vis;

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
    let signature = check_signature(&func.sig)?;
    let (params, ret) = (signature.args, signature.ret);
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
            __rweb_limits: ::rweb::__private::DecodeLimits,
        ) -> ::rweb::__private::BoxFuture<
            ::core::result::Result<::std::vec::Vec<u8>, ::rweb::__private::HandlerError>,
        > {
            ::std::boxed::Box::pin(async move {
                #ret_check;
                let (#(#names,)*): (#(#types,)*) = ::rweb::__private::decode_args(&__rweb_body, __rweb_limits)?;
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
    fn errors_point_at_the_attribute_or_signature() {
        assert!(error("cached", "async fn f() -> R {}").contains("unknown server option `cached`"));
        assert!(error("", "fn f() -> R {}").contains("must be `async`"));
        assert!(error("", "async fn f(name: &str) -> R {}").contains("owned type"));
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
