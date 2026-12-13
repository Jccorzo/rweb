//! `#[cfg(..)]` and `#[cfg_attr(..)]` as the client sees them.
//!
//! The client is not a Rust target: it has no features, no target and no tests. Its view of a
//! predicate is three-valued: `feature = "ssr"` and `test` are false (the server build is the
//! one with `ssr`; tests are never served), `not`, `all` and `any` combine as usual, and
//! anything else is unknown. An unknown predicate is an error, never a guess: keeping an item
//! that is meant for the server would leak it, dropping one meant for clients would break them.

use syn::Meta;
use syn::punctuated::Punctuated;

/// A predicate's value for the client.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Truth {
    /// Always true for the client.
    True,
    /// Always false for the client.
    False,
    /// Depends on something the client does not have.
    Unknown,
}

impl Truth {
    fn not(self) -> Self {
        match self {
            Self::True => Self::False,
            Self::False => Self::True,
            Self::Unknown => Self::Unknown,
        }
    }
}

/// The feature that marks server-only code.
pub(crate) const SERVER_FEATURE: &str = "ssr";

/// The value of a predicate (the inside of `cfg(..)`), for the client (`ssr` false) or for the
/// server (`ssr` true).
pub(crate) fn eval(meta: &Meta, ssr: bool) -> Result<Truth, syn::Error> {
    Ok(match meta {
        Meta::Path(p) if p.is_ident("test") => Truth::False,
        Meta::Path(_) => Truth::Unknown,
        Meta::NameValue(nv) if nv.path.is_ident("feature") => match &nv.value {
            syn::Expr::Lit(syn::ExprLit {
                lit: syn::Lit::Str(s),
                ..
            }) if s.value() == SERVER_FEATURE => {
                if ssr {
                    Truth::True
                } else {
                    Truth::False
                }
            }
            _ => Truth::Unknown,
        },
        Meta::NameValue(_) => Truth::Unknown,
        Meta::List(list) => {
            let args =
                list.parse_args_with(Punctuated::<Meta, syn::Token![,]>::parse_terminated)?;
            let values = args
                .iter()
                .map(|m| eval(m, ssr))
                .collect::<Result<Vec<_>, _>>()?;
            if list.path.is_ident("not") {
                if values.len() != 1 {
                    return Err(syn::Error::new_spanned(
                        list,
                        "`not` takes exactly one predicate",
                    ));
                }
                values[0].not()
            } else if list.path.is_ident("all") {
                if values.contains(&Truth::False) {
                    Truth::False
                } else if values.contains(&Truth::Unknown) {
                    Truth::Unknown
                } else {
                    Truth::True
                }
            } else if list.path.is_ident("any") {
                if values.contains(&Truth::True) {
                    Truth::True
                } else if values.contains(&Truth::Unknown) {
                    Truth::Unknown
                } else {
                    Truth::False
                }
            } else {
                Truth::Unknown
            }
        }
    })
}

/// The predicate of a `#[cfg(..)]` attribute.
pub(crate) fn predicate(attr: &syn::Attribute) -> Result<Meta, syn::Error> {
    attr.parse_args::<Meta>()
}

/// Whether the client keeps something with these attributes: `Ok(true)` when every `cfg` is
/// true for it, `Ok(false)` when one is false, an error (at the attribute) when one is unknown.
pub(crate) fn keeps(attrs: &[syn::Attribute]) -> Result<bool, syn::Error> {
    for attr in attrs.iter().filter(|a| a.path().is_ident("cfg")) {
        match eval(&predicate(attr)?, false)? {
            Truth::True => {}
            Truth::False => return Ok(false),
            Truth::Unknown => {
                return Err(syn::Error::new_spanned(
                    attr,
                    format!(
                        "this `cfg` cannot be decided for clients: they see only `feature = \"{SERVER_FEATURE}\"` (false) and `test` (false), combined with `not`, `all` and `any`"
                    ),
                ));
            }
        }
    }
    Ok(true)
}

/// A `#[cfg_attr(predicate, attrs..)]`, split.
pub(crate) struct CfgAttr {
    pub(crate) predicate: Meta,
    pub(crate) attrs: Vec<Meta>,
}

pub(crate) fn parse_cfg_attr(attr: &syn::Attribute) -> Result<CfgAttr, syn::Error> {
    attr.parse_args_with(|input: syn::parse::ParseStream<'_>| {
        let predicate: Meta = input.parse()?;
        input.parse::<syn::Token![,]>()?;
        let attrs = Punctuated::<Meta, syn::Token![,]>::parse_terminated(input)?;
        Ok(CfgAttr {
            predicate,
            attrs: attrs.into_iter().collect(),
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn client(src: &str) -> Truth {
        eval(&syn::parse_str(src).unwrap(), false).unwrap()
    }

    #[test]
    fn three_valued() {
        assert_eq!(client("feature = \"ssr\""), Truth::False);
        assert_eq!(client("not(feature = \"ssr\")"), Truth::True);
        assert_eq!(client("test"), Truth::False);
        assert_eq!(client("unix"), Truth::Unknown);
        assert_eq!(client("feature = \"other\""), Truth::Unknown);
        assert_eq!(client("all(unix, feature = \"ssr\")"), Truth::False);
        assert_eq!(client("any(unix, not(test))"), Truth::True);
        assert_eq!(client("any(unix, test)"), Truth::Unknown);
        assert_eq!(client("all()"), Truth::True);
        assert_eq!(client("any()"), Truth::False);
        assert!(eval(&syn::parse_str("not(a, b)").unwrap(), false).is_err());
        let server = eval(&syn::parse_str("feature = \"ssr\"").unwrap(), true).unwrap();
        assert_eq!(server, Truth::True);
    }

    #[test]
    fn keeps_items() {
        let attrs = |src: &str| syn::parse_str::<syn::ItemFn>(src).unwrap().attrs;
        assert!(keeps(&attrs("fn f() {}")).unwrap());
        assert!(!keeps(&attrs("#[cfg(feature = \"ssr\")] fn f() {}")).unwrap());
        assert!(keeps(&attrs("#[cfg(not(test))] fn f() {}")).unwrap());
        let err = keeps(&attrs("#[cfg(target_os = \"linux\")] fn f() {}")).unwrap_err();
        assert!(err.to_string().contains("cannot be decided"));
    }
}
