//! The rules for a server function, in one place: the `#[server]` macro checks them at compile
//! time and the server's source projector checks them again on the parsed source, with the
//! same messages.
//!
//! A server function is a free `async fn` without type, const or lifetime parameters, whose
//! arguments are owned (not references), concrete (no `impl Trait`) and bound to plain names,
//! and which returns a concrete type (in practice `Result<T, E>`, which the SDK checks with a
//! trait bound). The attribute takes one optional flag: `#[server(idempotent)]` marks a
//! function that is safe to run twice, which the browser may retry by itself after the server
//! was updated.

use syn::ext::IdentExt;
use syn::parse::{Parse, ParseStream};
use syn::punctuated::Punctuated;
use syn::spanned::Spanned;

/// The arguments of `#[server(..)]`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ServerArgs {
    /// `#[server(idempotent)]`.
    pub idempotent: bool,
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

impl ServerArgs {
    /// Reads the arguments of a `#[server]` attribute (`#[server]` alone has none).
    pub fn from_attribute(attr: &syn::Attribute) -> syn::Result<Self> {
        match &attr.meta {
            syn::Meta::Path(_) => Ok(Self::default()),
            syn::Meta::List(list) => list.parse_args(),
            syn::Meta::NameValue(nv) => Err(syn::Error::new(
                nv.eq_token.span,
                "write `#[server]` or `#[server(idempotent)]`",
            )),
        }
    }
}

/// One argument of a server function.
#[derive(Clone, Debug)]
pub struct ServerArg {
    /// Its name (without `mut`).
    pub name: syn::Ident,
    /// Its type.
    pub ty: syn::Type,
}

/// A server function's signature, checked.
#[derive(Clone, Debug)]
pub struct ServerSignature {
    /// The arguments, in order.
    pub args: Vec<ServerArg>,
    /// The return type.
    pub ret: syn::Type,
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

/// Checks the signature rules of a server function. The error is placed on the offending part
/// of the signature.
pub fn check_signature(sig: &syn::Signature) -> syn::Result<ServerSignature> {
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
    if let Some(unsafety) = &sig.unsafety {
        return Err(syn::Error::new(
            unsafety.span(),
            "a server function cannot be `unsafe`",
        ));
    }
    if let Some(abi) = &sig.abi {
        return Err(syn::Error::new(
            abi.span(),
            "a server function cannot have an ABI",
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
        args.push(ServerArg {
            name,
            ty: (*arg.ty).clone(),
        });
    }
    Ok(ServerSignature { args, ret })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn error(f: &str) -> String {
        let f: syn::ItemFn = syn::parse_str(f).unwrap();
        check_signature(&f.sig).unwrap_err().to_string()
    }

    #[test]
    fn option_errors() {
        let err = |s: &str| syn::parse_str::<ServerArgs>(s).unwrap_err().to_string();
        assert!(err("cached").contains("unknown server option `cached`"));
        assert!(err("idempotent, idempotent").contains("twice"));
        assert_eq!(
            syn::parse_str::<ServerArgs>("idempotent").unwrap(),
            ServerArgs { idempotent: true }
        );
        let attr: syn::Attribute = syn::parse_quote!(#[server]);
        assert_eq!(
            ServerArgs::from_attribute(&attr).unwrap(),
            ServerArgs::default()
        );
        let attr: syn::Attribute = syn::parse_quote!(#[rweb::server(idempotent)]);
        assert!(ServerArgs::from_attribute(&attr).unwrap().idempotent);
        let attr: syn::Attribute = syn::parse_quote!(#[server = "x"]);
        assert!(ServerArgs::from_attribute(&attr).is_err());
    }

    #[test]
    fn signature_errors() {
        assert!(error("fn f() -> R {}").contains("must be `async`"));
        assert!(error("async fn f<T>() -> R {}").contains("cannot be generic"));
        assert!(error("async fn f<'a>() -> R {}").contains("cannot be generic"));
        assert!(error("async fn f() {}").contains("returns `Result<T, E>`"));
        assert!(error("async fn f() -> impl Sized {}").contains("concrete"));
        assert!(error("async fn f(&self) -> R {}").contains("cannot take `self`"));
        assert!(error("async fn f((a, b): (u8, u8)) -> R {}").contains("plain names"));
        assert!(error("async fn f(name: &str) -> R {}").contains("owned type"));
        assert!(error("async fn f(it: Vec<impl Sized>) -> R {}").contains("concrete"));
        assert!(error("async unsafe fn f() -> R {}").contains("`unsafe`"));
        assert!(error("async extern \"C\" fn f() -> R {}").contains("ABI"));
    }

    #[test]
    fn accepted_signature() {
        let f: syn::ItemFn =
            syn::parse_str("pub async fn rename(id: u64, mut note: String) -> Result<(), E> {}")
                .unwrap();
        let sig = check_signature(&f.sig).unwrap();
        let names: Vec<String> = sig.args.iter().map(|a| a.name.to_string()).collect();
        assert_eq!(names, ["id", "note"]);
    }
}
