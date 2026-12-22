//! The rules for a page function's signature, in one place: the `#[page]` macro checks them at
//! compile time, and the server and runtime read the same classification to call the page.
//!
//! A page function takes, in any order:
//!
//! - **route parameters**, by name: a parameter named like a `{name}` of the route;
//! - **capabilities**: a parameter whose type's last path segment is a capability type
//!   (`OriginHttp`, `&OriginKvStore`, ...; see [`Capability::type_name`]), at most one of each;
//! - **the window and app contexts**: `&mut Window`, `&mut App` or `&mut Context<..>`;
//! - **props**: with a `loader`, exactly one other parameter, which receives the loader's
//!   output. Without a loader, there is no props parameter.
//!
//! Every parameter is a plain identifier pattern. A page is a plain `fn`: not `async`, no
//! `self`, no type or const parameters. Without a loader, every route parameter must be a
//! parameter of the page; with one, the loader receives the route parameters (in route order)
//! and the page may still take any of them by name.
//!
//! The attribute's own grammar, `#[page("/route/{id}", loader = path)]`, is [`PageArgs`].

use std::fmt;

use syn::ext::IdentExt;
use syn::parse::{Parse, ParseStream};

use crate::caps::{Capability, CapabilityMask};
use crate::http::DataKind;
use crate::route::RoutePattern;
pub use crate::server_page::Runs;

/// The arguments of `#[page(..)]`: a route literal, an optional `loader = path` and an
/// optional `runs = guest | server`, as the macro reads them.
#[derive(Clone, Debug)]
pub struct PageArgs {
    /// The route, as written.
    pub route: syn::LitStr,
    /// The loader's path, if any.
    pub loader: Option<syn::Path>,
    /// Where an interactive page's logic runs: `runs = server` keeps it on the server (a
    /// server-driven page); the default, and `runs = guest`, runs it as a guest in the
    /// browser.
    pub runs: Runs,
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
        let mut runs = None;
        while !input.is_empty() {
            input.parse::<syn::Token![,]>()?;
            if input.is_empty() {
                break;
            }
            let key: syn::Ident = input.call(syn::Ident::parse_any)?;
            if key == "runs" {
                if runs.is_some() {
                    return Err(syn::Error::new(key.span(), "`runs` is given twice"));
                }
                input.parse::<syn::Token![=]>()?;
                let place: syn::Ident = input.call(syn::Ident::parse_any)?;
                runs = Some(match place.to_string().as_str() {
                    "guest" => Runs::Guest,
                    "server" => Runs::Server,
                    _ => {
                        return Err(syn::Error::new(
                            place.span(),
                            "a page runs on `guest` (the default) or `server`",
                        ));
                    }
                });
                continue;
            }
            if key != "loader" {
                return Err(syn::Error::new(
                    key.span(),
                    format!(
                        "unknown page option `{key}`; the options are `loader = path` and \
                         `runs = guest | server`"
                    ),
                ));
            }
            if loader.is_some() {
                return Err(syn::Error::new(key.span(), "`loader` is given twice"));
            }
            input.parse::<syn::Token![=]>()?;
            loader = Some(input.parse::<syn::Path>()?);
        }
        Ok(Self {
            route,
            loader,
            runs: runs.unwrap_or_default(),
        })
    }
}

impl PageArgs {
    /// Parses and validates the route literal, with the error on the literal.
    pub fn pattern(&self) -> syn::Result<RoutePattern> {
        RoutePattern::parse(&self.route.value())
            .map_err(|e| syn::Error::new(self.route.span(), format!("invalid route: {e}")))
    }
}

/// How a page parameter is supplied.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PageParam {
    /// The route parameter of this name, parsed from the path.
    Route(String),
    /// A capability value granted by the browser.
    Capability(Capability),
    /// `&mut Window`, `&mut App` or `&mut Context<..>`: the last segment of the type's path.
    Context(String),
    /// The loader's output. `ty` is the parameter's type without references.
    Props {
        /// The type the loader must return (inside its `Result`).
        ty: Box<syn::Type>,
    },
}

/// A page function's parameters, classified.
#[derive(Clone, Debug)]
pub struct PageSignature {
    /// One entry per parameter, in order, with the parameter's name.
    pub params: Vec<(String, PageParam)>,
    /// The capabilities the page asks for.
    pub capabilities: CapabilityMask,
}

impl PageSignature {
    /// What the server can render the page into itself, natively, from its loader's props: a
    /// [`DataKind::Document`] for a function that returns `Document`, a [`DataKind::Scene`] for
    /// one that returns `Scene3dDesc` (the type's last path segment), when it takes no window
    /// or app context, which only exist in a browser. Such a page's output is data: HTML and
    /// Markdown readers get the document, and a client that draws such pages from data gets
    /// the value instead of the code. Every other page (`None`) is described to HTML and
    /// Markdown readers from its props.
    pub fn data_kind(&self, sig: &syn::Signature) -> Option<DataKind> {
        let kind = match &sig.output {
            syn::ReturnType::Type(_, ty) => match last_segment(ty).as_deref() {
                Some("Document") => DataKind::Document,
                Some("Scene3dDesc") => DataKind::Scene,
                _ => return None,
            },
            syn::ReturnType::Default => return None,
        };
        let browser_only = self
            .params
            .iter()
            .any(|(_, p)| matches!(p, PageParam::Context(_)));
        (!browser_only).then_some(kind)
    }

    /// Whether the server renders the page into its own document (see
    /// [`PageSignature::data_kind`]).
    pub fn renders_document(&self, sig: &syn::Signature) -> bool {
        self.data_kind(sig) == Some(DataKind::Document)
    }

    /// The props parameter's type, if the page has one.
    pub fn props_type(&self) -> Option<&syn::Type> {
        self.params.iter().find_map(|(_, p)| match p {
            PageParam::Props { ty } => Some(&**ty),
            _ => None,
        })
    }
}

/// A broken rule, with the index of the parameter it is about (`None`: the whole signature).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PageSigError {
    /// Index into the function's parameters.
    pub param: Option<usize>,
    /// What is wrong, for a compile error.
    pub message: String,
}

impl fmt::Display for PageSigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for PageSigError {}

const CONTEXT_TYPES: &[&str] = &["Window", "App", "Context"];

/// The type without references, parentheses or invisible groups (`&mut T` is `T`).
pub fn strip_refs(ty: &syn::Type) -> &syn::Type {
    match ty {
        syn::Type::Reference(r) => strip_refs(&r.elem),
        syn::Type::Paren(p) => strip_refs(&p.elem),
        syn::Type::Group(g) => strip_refs(&g.elem),
        other => other,
    }
}

fn last_segment(ty: &syn::Type) -> Option<String> {
    match strip_refs(ty) {
        syn::Type::Path(p) if p.qself.is_none() => {
            p.path.segments.last().map(|s| s.ident.unraw().to_string())
        }
        _ => None,
    }
}

/// Classifies the parameters of a page function for `route`, with or without a loader.
pub fn analyze(
    sig: &syn::Signature,
    route: &RoutePattern,
    has_loader: bool,
) -> Result<PageSignature, PageSigError> {
    let whole = |message: String| PageSigError {
        param: None,
        message,
    };
    if sig.asyncness.is_some() {
        return Err(whole(
            "a page renders synchronously and cannot be `async`; load data in a `loader`".into(),
        ));
    }
    if sig
        .generics
        .params
        .iter()
        .any(|p| !matches!(p, syn::GenericParam::Lifetime(_)))
    {
        return Err(whole("a page cannot have type or const parameters".into()));
    }
    let route_params: Vec<&str> = route.param_names().collect();
    let mut params = Vec::new();
    let mut capabilities = CapabilityMask::EMPTY;
    for (index, input) in sig.inputs.iter().enumerate() {
        let at = |message: String| PageSigError {
            param: Some(index),
            message,
        };
        let syn::FnArg::Typed(arg) = input else {
            return Err(at("a page is a free function and cannot take `self`".into()));
        };
        let syn::Pat::Ident(pat) = &*arg.pat else {
            return Err(at("page parameters must be plain identifiers".into()));
        };
        if pat.subpat.is_some() || pat.by_ref.is_some() {
            return Err(at("page parameters must be plain identifiers".into()));
        }
        let name = pat.ident.unraw().to_string();
        let segment = last_segment(&arg.ty);
        let is_mut_ref = matches!(&*arg.ty, syn::Type::Reference(r) if r.mutability.is_some());
        let param = if let Some(cap) = segment.as_deref().and_then(Capability::from_type_name) {
            if capabilities.contains(cap) {
                return Err(at(format!("the page already takes a `{cap}` capability")));
            }
            capabilities.insert(cap);
            PageParam::Capability(cap)
        } else if let Some(ctx) = segment
            .as_deref()
            .filter(|s| is_mut_ref && CONTEXT_TYPES.contains(s))
        {
            PageParam::Context(ctx.to_owned())
        } else if route_params.contains(&name.as_str()) {
            PageParam::Route(name.clone())
        } else if !has_loader {
            return Err(at(format!(
                "`{name}` is not a parameter of route `{route}`, a capability, or the window or app context; to give the page data, add a loader: `#[page(\"{route}\", loader = path)]`"
            )));
        } else if params
            .iter()
            .any(|(_, p): &(String, PageParam)| matches!(p, PageParam::Props { .. }))
        {
            return Err(at(format!(
                "`{name}` would be a second props parameter; a page takes one value from its loader"
            )));
        } else {
            PageParam::Props {
                ty: Box::new(strip_refs(&arg.ty).clone()),
            }
        };
        params.push((name, param));
    }
    let signature = PageSignature {
        params,
        capabilities,
    };
    if has_loader {
        if signature.props_type().is_none() {
            return Err(whole(
                "the page has a loader but no parameter to receive its output".into(),
            ));
        }
    } else {
        for name in route_params {
            if !signature
                .params
                .iter()
                .any(|(_, p)| matches!(p, PageParam::Route(n) if n == name))
            {
                return Err(whole(format!(
                    "route parameter `{name}` is not a parameter of the page; add `{name}: T` (any `T: FromStr`) or a loader"
                )));
            }
        }
    }
    Ok(signature)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check(route: &str, has_loader: bool, f: &str) -> Result<PageSignature, PageSigError> {
        let f: syn::ItemFn = syn::parse_str(f).unwrap();
        analyze(&f.sig, &RoutePattern::parse(route).unwrap(), has_loader)
    }

    #[test]
    fn classifies_a_full_page() {
        let sig = check(
            "/orders/{id}",
            true,
            "fn order_page(initial: &Order, id: u64, net: OriginHttp, store: rweb::caps::OriginKvStore, window: &mut Window, cx: &mut App) -> AnyElement { todo!() }",
        )
        .unwrap();
        assert_eq!(sig.params.len(), 6);
        assert!(matches!(&sig.params[0].1, PageParam::Props { .. }));
        assert_eq!(sig.params[1].1, PageParam::Route("id".into()));
        assert_eq!(
            sig.params[2].1,
            PageParam::Capability(Capability::OriginHttp)
        );
        assert_eq!(
            sig.params[3].1,
            PageParam::Capability(Capability::OriginKvStore)
        );
        assert_eq!(sig.params[4].1, PageParam::Context("Window".into()));
        assert_eq!(
            quote::ToTokens::to_token_stream(sig.props_type().unwrap()).to_string(),
            "Order"
        );
        assert_eq!(
            sig.capabilities.iter().collect::<Vec<_>>(),
            [Capability::OriginHttp, Capability::OriginKvStore]
        );
    }

    #[test]
    fn route_parameters_without_a_loader() {
        assert!(check("/u/{name}", false, "fn p(name: String) {}").is_ok());
        let missing = check("/u/{name}/{tab}", false, "fn p(name: String) {}").unwrap_err();
        assert_eq!(missing.param, None);
        assert!(missing.message.contains("`tab`"), "{}", missing.message);
        assert!(check("/u/{name}/{tab}", true, "fn p(props: P) {}").is_ok());
    }

    #[test]
    fn document_pages() {
        let f: syn::ItemFn =
            syn::parse_str("fn p(id: u64, net: OriginHttp) -> rweb::doc::Document { todo!() }")
                .unwrap();
        let route = RoutePattern::parse("/{id}").unwrap();
        let sig = analyze(&f.sig, &route, false).unwrap();
        assert!(sig.renders_document(&f.sig));
        for other in [
            "fn p(id: u64, w: &mut Window) -> Document { todo!() }",
            "fn p(id: u64) -> AnyElement { todo!() }",
            "fn p(id: u64) {}",
        ] {
            let f: syn::ItemFn = syn::parse_str(other).unwrap();
            let sig = analyze(&f.sig, &route, false).unwrap();
            assert!(!sig.renders_document(&f.sig), "{other}");
        }
    }

    #[test]
    fn data_kinds() {
        let route = RoutePattern::parse("/{id}").unwrap();
        for (src, kind) in [
            (
                "fn p(id: u64) -> rweb::doc::Document { todo!() }",
                Some(DataKind::Document),
            ),
            (
                "fn p(id: u64) -> rweb::scene::Scene3dDesc { todo!() }",
                Some(DataKind::Scene),
            ),
            (
                "fn p(id: u64) -> Scene3dDesc { todo!() }",
                Some(DataKind::Scene),
            ),
            (
                "fn p(id: u64, cx: &mut App) -> Scene3dDesc { todo!() }",
                None,
            ),
            ("fn p(id: u64) -> Div { todo!() }", None),
            ("fn p(id: u64) {}", None),
        ] {
            let f: syn::ItemFn = syn::parse_str(src).unwrap();
            let sig = analyze(&f.sig, &route, false).unwrap();
            assert_eq!(sig.data_kind(&f.sig), kind, "{src}");
        }
    }

    #[test]
    fn attribute_arguments() {
        let args: PageArgs = syn::parse_str("\"/orders/{id}\", loader = crate::load").unwrap();
        assert_eq!(args.pattern().unwrap().as_str(), "/orders/{id}");
        assert!(args.loader.is_some());
        let err = |s: &str| syn::parse_str::<PageArgs>(s).unwrap_err().to_string();
        assert!(err("").contains("expected a route"));
        assert!(err("42").contains("string literal"));
        assert!(err("\"/\", title = \"x\"").contains("unknown page option `title`"));
        assert!(err("\"/\", loader = a, loader = b").contains("twice"));
        let bad: PageArgs = syn::parse_str("\"orders\"").unwrap();
        assert!(
            bad.pattern()
                .unwrap_err()
                .to_string()
                .contains("starts with `/`")
        );
    }

    #[test]
    fn rejects_bad_signatures() {
        let e = check("/", false, "fn p(data: Data) {}").unwrap_err();
        assert_eq!(e.param, Some(0));
        assert!(e.message.contains("loader"));
        let e = check("/", true, "fn p(a: A, b: B) {}").unwrap_err();
        assert_eq!(e.param, Some(1));
        assert!(check("/", true, "fn p(net: OriginHttp) {}").is_err());
        assert_eq!(
            check("/", false, "fn p(a: OriginHttp, b: &OriginHttp) {}")
                .unwrap_err()
                .param,
            Some(1)
        );
        assert!(check("/", false, "async fn p() {}").is_err());
        assert!(check("/", false, "fn p<T>() {}").is_err());
        assert!(check("/", false, "fn p<'a>(w: &'a mut Window) {}").is_ok());
        assert_eq!(
            check("/{id}", false, "fn p((id, x): (u8, u8)) {}")
                .unwrap_err()
                .param,
            Some(0)
        );
        // `Window` by value is not the context.
        assert!(check("/", false, "fn p(w: Window) {}").is_err());
    }
}
