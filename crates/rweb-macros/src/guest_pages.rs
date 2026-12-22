//! `guest_pages!(path::to::page, ...)`.

use proc_macro2::TokenStream;
use quote::{format_ident, quote};
use syn::punctuated::Punctuated;
use syn::spanned::Spanned;

pub(crate) fn expand(input: TokenStream) -> syn::Result<TokenStream> {
    let paths = syn::parse::Parser::parse2(
        Punctuated::<syn::Path, syn::Token![,]>::parse_terminated,
        input,
    )?;
    if paths.is_empty() {
        return Err(syn::Error::new(
            proc_macro2::Span::call_site(),
            "name at least one page: `rweb::guest_pages!(orders::order_actions)`",
        ));
    }
    let defs = paths
        .iter()
        .map(|p| {
            let span = p.span();
            let mut p = p.clone();
            let last = p
                .segments
                .last_mut()
                .ok_or_else(|| syn::Error::new(span, "expected a path to a page"))?;
            last.ident = format_ident!("__rweb_guest_page_{}", last.ident);
            Ok(p)
        })
        .collect::<syn::Result<Vec<_>>>()?;
    Ok(quote! {
        /// The pages this guest exposes.
        #[doc(hidden)]
        pub static __RWEB_GUEST_PAGES: &[::rweb::guest::GuestPageDef] = &[#(#defs),*];

        /// The routes of the pages, for the self-description.
        #[cfg(target_arch = "wasm32")]
        #[doc(hidden)]
        const __RWEB_GUEST_ROUTES: &[&str] = &[#(#defs.route),*];

        /// The identity of the build the pages belong to, for the self-description.
        #[cfg(target_arch = "wasm32")]
        #[doc(hidden)]
        const __RWEB_GUEST_BUILD: ::core::option::Option<::rweb::meta::BuildIdentity> =
            ::rweb::guest::__export::one_build(&[#(#defs),*]);

        /// The module's self-description (`docs/GUEST.md`): a custom section a server reads
        /// when it loads the module.
        #[cfg(target_arch = "wasm32")]
        #[doc(hidden)]
        #[used]
        #[unsafe(link_section = "rweb.guest")]
        static __RWEB_GUEST_SECTION: [u8; ::rweb::guest::__export::section_len(
            __RWEB_GUEST_ROUTES,
            __RWEB_GUEST_BUILD,
        )] = ::rweb::guest::__export::section::<
            { ::rweb::guest::__export::section_len(__RWEB_GUEST_ROUTES, __RWEB_GUEST_BUILD) },
        >(__RWEB_GUEST_ROUTES, __RWEB_GUEST_BUILD);

        /// The guest contract's exports (`docs/GUEST.md`), over the pages above.
        #[cfg(target_arch = "wasm32")]
        #[doc(hidden)]
        #[allow(missing_docs)]
        pub mod __rweb_guest_exports {
            #[link(wasm_import_module = "rweb")]
            unsafe extern "C" {
                #[link_name = "output"]
                safe fn rweb_output(ptr: i32, len: i32);
            }

            fn output(bytes: &[u8]) {
                let (ptr, len) = ::rweb::guest::__export::parts(bytes);
                rweb_output(ptr, len);
            }

            #[unsafe(no_mangle)]
            pub extern "C" fn rweb_alloc(len: i32) -> i32 {
                ::rweb::guest::__export::alloc(len)
            }

            #[unsafe(no_mangle)]
            pub extern "C" fn rweb_start(ptr: i32, len: i32) -> i32 {
                ::rweb::guest::__export::start(super::__RWEB_GUEST_PAGES, ptr, len, output)
            }

            #[unsafe(no_mangle)]
            pub extern "C" fn rweb_input(ptr: i32, len: i32) -> i32 {
                ::rweb::guest::__export::input(ptr, len, output)
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_path_names_its_guest_page_constant() {
        let out = expand("orders::order_actions, home".parse().unwrap())
            .unwrap()
            .to_string();
        assert!(out.contains("orders :: __rweb_guest_page_order_actions , __rweb_guest_page_home"));
        assert!(out.contains("rweb_start"));
        assert!(out.contains("link_section = \"rweb.guest\""));
        assert!(out.contains("__rweb_guest_page_home . route"));
        assert!(out.contains(
            "one_build (& [orders :: __rweb_guest_page_order_actions , __rweb_guest_page_home])"
        ));
        assert!(expand(TokenStream::new()).is_err());
    }
}
