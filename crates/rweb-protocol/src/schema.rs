//! The schema hash: the single definition of when a client stub and a server function still
//! agree on the bytes they exchange.
//!
//! [`schema_hash`] hashes a server function's name, its argument types and its return type,
//! plus the definitions of every named type those reach, transitively. The server's build step
//! computes it once per server function and writes it both into the projected client stub and
//! into the table the server checks requests against, so the two can never disagree.
//!
//! # What the hash sees
//!
//! It works on a canonical form of the parsed declarations, never on source text, so it does
//! not change with whitespace, comments, doc comments, attribute order inside `#[serde(..)]`,
//! the order of items in a file, unrelated items, argument names, visibility, or enum
//! discriminants. It changes when anything that can change the encoding changes:
//!
//! - the function's name, the number, order or types of its arguments, its return type;
//! - in a reached struct or enum: a field added, removed, renamed, reordered or retyped; a
//!   variant added, removed, renamed, reordered, or its fields changed; the number of generic
//!   parameters; a type renamed or moved to another module;
//! - any `#[serde(..)]` attribute on a reached type, field or variant, except `bound`,
//!   `borrow`, `crate` and `expecting`, which do not change the encoding.
//!
//! Some different spellings encode identically and hash identically: `&T`, `&mut T`, `Box<T>`,
//! `Rc<T>`, `Arc<T>` and `Cow<'_, T>` are `T`; `str` is `String`; `[T]` is `Vec<T>`; a type
//! alias is the type it names; standard library types are named by their last segment
//! (`std::collections::HashMap` and `HashMap` are the same); an integer array length is its
//! value (`[u8; 4]`, `[u8; 0x4]`).
//!
//! # Types from outside the declarations
//!
//! Resolution fails closed: a type the hash cannot see is an error, never silently skipped,
//! because a change inside it would otherwise go unnoticed and a client would decode the wrong
//! bytes.
//!
//! - Primitives (`bool`, `char`, integers, floats, `str`) and the standard prelude types
//!   (`String`, `Vec`, `Option`, `Result`, `Box`) resolve anywhere.
//! - Paths starting with `std`, `core` or `alloc` (directly or through a `use`) are standard
//!   types, hashed by name.
//! - Named types resolve through the modules added with [`TypeDecls::add_file`]: declarations
//!   in the same module, `use` declarations, `crate::`, `self::` and `super::` paths, and child
//!   modules (inline `mod` blocks are read as child modules). A single name that is neither
//!   declared nor imported by name is looked up through the module's glob imports: a glob of
//!   one of the crate's own modules (`use super::*`, `use crate::models::*`) finds what that
//!   module declares or imports; a glob of another crate finds only the names registered for
//!   it with [`TypeDecls::add_glob_exports`]. A name two globs provide differently is not
//!   resolved (Rust refuses it too).
//! - Types from other crates must be registered with [`TypeDecls::add_external`] together with a
//!   fingerprint the caller chooses (for example `"uuid 1: 16 bytes"`); the fingerprint is
//!   hashed in place of a definition, so changing it changes every hash that reaches the type.
//! - Anything else is [`SchemaError::Unresolved`]. `impl Trait`, `dyn Trait`, function
//!   pointers, raw pointers, macros in type position, `!` and `_` are
//!   [`SchemaError::Unsupported`].
//!
//! Attributes inside `#[cfg_attr(..)]` are not seen.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use proc_macro2::{Delimiter, TokenStream, TokenTree};
use quote::ToTokens;
use syn::ext::IdentExt;
use syn::punctuated::Punctuated;

use crate::hash::SchemaHash;
use crate::http::RpcName;

/// Key of the BLAKE3 key derivation that the schema hash uses. Changing the canonical form
/// changes this string.
const DOMAIN: &str = "rweb schema hash v1";

/// Longest chain of type aliases followed before giving up (a cycle).
const MAX_ALIAS_DEPTH: usize = 64;

/// Why a schema hash could not be computed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SchemaError {
    /// A type that is not declared in the given modules, not standard, and not registered as
    /// external.
    Unresolved {
        /// The module whose code names it (`""` for the crate root).
        module: String,
        /// The path as written.
        path: String,
    },
    /// A type that cannot cross the wire.
    Unsupported {
        /// The type as written.
        ty: String,
        /// Why.
        reason: &'static str,
    },
    /// The function takes `self`.
    Receiver,
    /// The function has type or const parameters.
    GenericFunction,
    /// A type declared twice in one module.
    DuplicateType {
        /// The module.
        module: String,
        /// The type's name.
        name: String,
    },
    /// Type aliases that refer to each other in a cycle.
    AliasCycle {
        /// The alias where it was detected.
        path: String,
    },
}

impl fmt::Display for SchemaError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let in_module = |m: &str| {
            if m.is_empty() {
                "the crate root".to_owned()
            } else {
                format!("module `{m}`")
            }
        };
        match self {
            Self::Unresolved { module, path } => write!(
                f,
                "`{path}` (in {}) is not declared in the files given to the schema hash, not a standard type, and not registered as an external type; declare it, import it with a `use` (not a glob), or register it",
                in_module(module)
            ),
            Self::Unsupported { ty, reason } => write!(f, "`{ty}` cannot cross the wire: {reason}"),
            Self::Receiver => f.write_str("a server function cannot take `self`"),
            Self::GenericFunction => {
                f.write_str("a server function cannot have type or const parameters")
            }
            Self::DuplicateType { module, name } => {
                write!(f, "`{name}` is declared twice in {}", in_module(module))
            }
            Self::AliasCycle { path } => write!(f, "type alias `{path}` refers to itself"),
        }
    }
}

impl std::error::Error for SchemaError {}

#[derive(Clone)]
enum Decl {
    Struct(syn::ItemStruct),
    Enum(syn::ItemEnum),
    Alias(syn::ItemType),
}

#[derive(Clone, Default)]
struct ModuleScope {
    types: BTreeMap<String, Decl>,
    /// Local name → the path a `use` declaration gives it (as written, relative or absolute).
    uses: BTreeMap<String, Vec<String>>,
    /// The prefixes of glob imports (`use a::b::*` is `[a, b]`), as written.
    globs: Vec<Vec<String>>,
}

/// The declarations a schema hash can see: the modules of a crate, and the external types the
/// caller vouches for.
#[derive(Clone, Default)]
pub struct TypeDecls {
    modules: BTreeMap<String, ModuleScope>,
    externals: BTreeMap<String, String>,
    /// Glob prefix of another crate (`rweb::prelude`) → name → the full path it stands for.
    glob_exports: BTreeMap<String, BTreeMap<String, String>>,
}

impl fmt::Debug for TypeDecls {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TypeDecls")
            .field("modules", &self.modules.keys().collect::<Vec<_>>())
            .field("externals", &self.externals)
            .field("glob_exports", &self.glob_exports)
            .finish()
    }
}

fn join(segments: &[String]) -> String {
    segments.join("::")
}

fn module_segments(module: &str) -> Vec<String> {
    if module.is_empty() {
        Vec::new()
    } else {
        module.split("::").map(str::to_owned).collect()
    }
}

impl TypeDecls {
    /// No declarations.
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds the items of the file that is module `module` of the crate (`""` for the crate
    /// root, `pages::orders` for `src/pages/orders.rs`). Inline `mod` blocks become child
    /// modules; `mod name;` declarations are skipped (add that file separately).
    pub fn add_file(&mut self, module: &str, file: &syn::File) -> Result<(), SchemaError> {
        self.add_items(module, &file.items)
    }

    /// Adds items to module `module` (see [`TypeDecls::add_file`]).
    pub fn add_items(&mut self, module: &str, items: &[syn::Item]) -> Result<(), SchemaError> {
        self.modules.entry(module.to_owned()).or_default();
        for item in items {
            let (name, decl) = match item {
                syn::Item::Struct(s) => (s.ident.unraw().to_string(), Decl::Struct(s.clone())),
                syn::Item::Enum(e) => (e.ident.unraw().to_string(), Decl::Enum(e.clone())),
                syn::Item::Type(t) => (t.ident.unraw().to_string(), Decl::Alias(t.clone())),
                syn::Item::Use(u) => {
                    let scope = self.modules.entry(module.to_owned()).or_default();
                    collect_use(&u.tree, &mut Vec::new(), &mut scope.uses, &mut scope.globs);
                    continue;
                }
                syn::Item::Mod(m) => {
                    if let Some((_, inner)) = &m.content {
                        let child = if module.is_empty() {
                            m.ident.unraw().to_string()
                        } else {
                            format!("{module}::{}", m.ident.unraw())
                        };
                        self.add_items(&child, inner)?;
                    }
                    continue;
                }
                _ => continue,
            };
            let scope = self.modules.entry(module.to_owned()).or_default();
            if scope.types.insert(name.clone(), decl).is_some() {
                return Err(SchemaError::DuplicateType {
                    module: module.to_owned(),
                    name,
                });
            }
        }
        Ok(())
    }

    /// Vouches for a type from another crate, named by its full path (`uuid::Uuid`,
    /// `chrono::DateTime`). The fingerprint stands in for its definition in every hash that
    /// reaches it: change the fingerprint when the type's encoding changes.
    pub fn add_external(&mut self, path: &str, fingerprint: &str) {
        self.externals
            .insert(path.to_owned(), fingerprint.to_owned());
    }

    /// Declares what a glob import of another crate's module brings into scope: after
    /// `add_glob_exports("rweb::prelude", [("RpcError", "rweb::rpc::RpcError")])`, a module that
    /// has `use rweb::prelude::*;` resolves `RpcError` to `rweb::rpc::RpcError`, which must
    /// itself be a standard type or registered with [`TypeDecls::add_external`].
    pub fn add_glob_exports<'a>(
        &mut self,
        prefix: &str,
        names: impl IntoIterator<Item = (&'a str, &'a str)>,
    ) {
        let entry = self.glob_exports.entry(prefix.to_owned()).or_default();
        for (name, path) in names {
            entry.insert(name.to_owned(), path.to_owned());
        }
    }
}

fn collect_use(
    tree: &syn::UseTree,
    prefix: &mut Vec<String>,
    out: &mut BTreeMap<String, Vec<String>>,
    globs: &mut Vec<Vec<String>>,
) {
    match tree {
        syn::UseTree::Path(p) => {
            prefix.push(p.ident.unraw().to_string());
            collect_use(&p.tree, prefix, out, globs);
            prefix.pop();
        }
        syn::UseTree::Name(n) => {
            let name = n.ident.unraw().to_string();
            if name == "self" {
                if let Some(last) = prefix.last() {
                    out.insert(last.clone(), prefix.clone());
                }
            } else {
                let mut path = prefix.clone();
                path.push(name.clone());
                out.insert(name, path);
            }
        }
        syn::UseTree::Rename(r) => {
            let mut path = prefix.clone();
            let target = r.ident.unraw().to_string();
            if target != "self" {
                path.push(target);
            }
            out.insert(r.rename.unraw().to_string(), path);
        }
        syn::UseTree::Glob(_) => globs.push(prefix.clone()),
        syn::UseTree::Group(g) => {
            for item in &g.items {
                collect_use(item, prefix, out, globs);
            }
        }
    }
}

/// Names that resolve without a `use`: primitives and the prelude's types.
const PRELUDE: &[&str] = &[
    "bool", "char", "str", "u8", "u16", "u32", "u64", "u128", "usize", "i8", "i16", "i32", "i64",
    "i128", "isize", "f32", "f64", "String", "Vec", "Option", "Result", "Box",
];

const STD_ROOTS: &[&str] = &["std", "core", "alloc"];

/// Wrappers that serde encodes as their content.
const TRANSPARENT: &[&str] = &["Box", "Rc", "Arc"];

/// A type in canonical form.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Canon {
    /// A primitive or standard library type, by name, with its arguments.
    Std(String, Vec<Canon>),
    /// A declared struct or enum by its absolute path, with its arguments.
    Named(String, Vec<Canon>),
    /// A registered external type: path, fingerprint, arguments.
    External(String, String, Vec<Canon>),
    /// The `n`th generic parameter of the definition being canonicalized.
    Param(usize),
    /// A tuple (unit is the empty tuple).
    Tuple(Vec<Canon>),
    /// An array with its canonical length.
    Array(Box<Canon>, String),
    /// A const generic argument.
    Const(String),
}

impl Canon {
    fn substitute(self, args: &[Canon]) -> Canon {
        let sub = |v: Vec<Canon>| v.into_iter().map(|c| c.substitute(args)).collect();
        match self {
            Canon::Param(i) => args.get(i).cloned().unwrap_or(Canon::Param(i)),
            Canon::Std(n, a) => Canon::Std(n, sub(a)),
            Canon::Named(n, a) => Canon::Named(n, sub(a)),
            Canon::External(n, f, a) => Canon::External(n, f, sub(a)),
            Canon::Tuple(a) => Canon::Tuple(sub(a)),
            Canon::Array(e, len) => Canon::Array(Box::new(e.substitute(args)), len),
            Canon::Const(c) => Canon::Const(c),
        }
    }

    fn named_refs(&self, out: &mut Vec<String>) {
        match self {
            Canon::Named(n, a) => {
                out.push(n.clone());
                a.iter().for_each(|c| c.named_refs(out));
            }
            Canon::Std(_, a) | Canon::External(_, _, a) | Canon::Tuple(a) => {
                a.iter().for_each(|c| c.named_refs(out));
            }
            Canon::Array(e, _) => e.named_refs(out),
            Canon::Param(_) | Canon::Const(_) => {}
        }
    }

    fn write(&self, w: &mut Writer) {
        match self {
            Canon::Std(name, args) => {
                w.tag(1);
                w.str(name);
                w.list(args);
            }
            Canon::Named(path, args) => {
                w.tag(2);
                w.str(path);
                w.list(args);
            }
            Canon::External(path, fingerprint, args) => {
                w.tag(3);
                w.str(path);
                w.str(fingerprint);
                w.list(args);
            }
            Canon::Param(i) => {
                w.tag(4);
                w.u64(*i as u64);
            }
            Canon::Tuple(items) => {
                w.tag(5);
                w.list(items);
            }
            Canon::Array(elem, len) => {
                w.tag(6);
                elem.write(w);
                w.str(len);
            }
            Canon::Const(text) => {
                w.tag(7);
                w.str(text);
            }
        }
    }
}

/// The hashed byte form: tags and length-prefixed strings, so no two canonical forms share
/// bytes.
struct Writer(blake3::Hasher);

impl Writer {
    fn tag(&mut self, tag: u8) {
        self.0.update(&[tag]);
    }

    fn u64(&mut self, value: u64) {
        self.0.update(&value.to_le_bytes());
    }

    fn str(&mut self, s: &str) {
        self.u64(s.len() as u64);
        self.0.update(s.as_bytes());
    }

    fn list(&mut self, items: &[Canon]) {
        self.u64(items.len() as u64);
        for item in items {
            item.write(self);
        }
    }

    fn strs(&mut self, items: &[String]) {
        self.u64(items.len() as u64);
        for item in items {
            self.str(item);
        }
    }
}

/// The canonical form of a field list.
enum CanonFields {
    Named(Vec<(String, Vec<String>, Canon)>),
    Unnamed(Vec<(Vec<String>, Canon)>),
    Unit,
}

impl CanonFields {
    fn write(&self, w: &mut Writer) {
        match self {
            CanonFields::Named(fields) => {
                w.tag(1);
                w.u64(fields.len() as u64);
                for (name, serde, ty) in fields {
                    w.str(name);
                    w.strs(serde);
                    ty.write(w);
                }
            }
            CanonFields::Unnamed(fields) => {
                w.tag(2);
                w.u64(fields.len() as u64);
                for (serde, ty) in fields {
                    w.strs(serde);
                    ty.write(w);
                }
            }
            CanonFields::Unit => w.tag(3),
        }
    }

    fn named_refs(&self, out: &mut Vec<String>) {
        match self {
            CanonFields::Named(f) => f.iter().for_each(|(_, _, t)| t.named_refs(out)),
            CanonFields::Unnamed(f) => f.iter().for_each(|(_, t)| t.named_refs(out)),
            CanonFields::Unit => {}
        }
    }
}

/// The canonical form of a struct or enum definition.
enum CanonDef {
    Struct {
        generics: usize,
        serde: Vec<String>,
        fields: CanonFields,
    },
    Enum {
        generics: usize,
        serde: Vec<String>,
        variants: Vec<(String, Vec<String>, CanonFields)>,
    },
}

impl CanonDef {
    fn write(&self, w: &mut Writer) {
        match self {
            CanonDef::Struct {
                generics,
                serde,
                fields,
            } => {
                w.tag(1);
                w.u64(*generics as u64);
                w.strs(serde);
                fields.write(w);
            }
            CanonDef::Enum {
                generics,
                serde,
                variants,
            } => {
                w.tag(2);
                w.u64(*generics as u64);
                w.strs(serde);
                w.u64(variants.len() as u64);
                for (name, serde, fields) in variants {
                    w.str(name);
                    w.strs(serde);
                    fields.write(w);
                }
            }
        }
    }

    fn named_refs(&self) -> Vec<String> {
        let mut out = Vec::new();
        match self {
            CanonDef::Struct { fields, .. } => fields.named_refs(&mut out),
            CanonDef::Enum { variants, .. } => {
                variants.iter().for_each(|(_, _, f)| f.named_refs(&mut out));
            }
        }
        out
    }
}

fn type_text(ty: &syn::Type) -> String {
    ty.to_token_stream().to_string()
}

/// Canonical text of a token stream: identifiers and literals as written, punctuation by
/// character, groups by delimiter. Independent of whitespace and comments.
fn canon_tokens(tokens: TokenStream, out: &mut String) {
    for tt in tokens {
        match tt {
            TokenTree::Group(g) => {
                let (open, close) = match g.delimiter() {
                    Delimiter::Parenthesis => ("(", ")"),
                    Delimiter::Brace => ("{", "}"),
                    Delimiter::Bracket => ("[", "]"),
                    Delimiter::None => ("", ""),
                };
                out.push_str(open);
                canon_tokens(g.stream(), out);
                out.push_str(close);
            }
            TokenTree::Ident(i) => {
                out.push_str(&i.to_string());
                out.push(' ');
            }
            TokenTree::Punct(p) => {
                out.push(p.as_char());
                if p.spacing() == proc_macro2::Spacing::Alone {
                    out.push(' ');
                }
            }
            TokenTree::Literal(l) => {
                out.push_str(&l.to_string());
                out.push(' ');
            }
        }
    }
}

fn canon_meta(meta: &syn::Meta) -> String {
    let path = canon_path_text(meta.path());
    match meta {
        syn::Meta::Path(_) => path,
        syn::Meta::NameValue(nv) => {
            let value = match &nv.value {
                syn::Expr::Lit(syn::ExprLit {
                    lit: syn::Lit::Str(s),
                    ..
                }) => format!("{:?}", s.value()),
                other => {
                    let mut text = String::new();
                    canon_tokens(other.to_token_stream(), &mut text);
                    text
                }
            };
            format!("{path}={value}")
        }
        syn::Meta::List(list) => {
            let inner = match list
                .parse_args_with(Punctuated::<syn::Meta, syn::Token![,]>::parse_terminated)
            {
                Ok(metas) => {
                    let mut items: Vec<String> = metas.iter().map(canon_meta).collect();
                    items.sort();
                    items.join(",")
                }
                Err(_) => {
                    let mut text = String::new();
                    canon_tokens(list.tokens.clone(), &mut text);
                    text
                }
            };
            format!("{path}({inner})")
        }
    }
}

fn canon_path_text(path: &syn::Path) -> String {
    path.segments
        .iter()
        .map(|s| s.ident.unraw().to_string())
        .collect::<Vec<_>>()
        .join("::")
}

/// `#[serde(..)]` options that do not change the encoding.
const SERDE_IGNORED: &[&str] = &["bound", "borrow", "crate", "expecting"];

/// The encoding-relevant `#[serde(..)]` options of an attribute list, canonical and sorted.
fn serde_attrs(attrs: &[syn::Attribute]) -> Vec<String> {
    let mut out = Vec::new();
    for attr in attrs.iter().filter(|a| a.path().is_ident("serde")) {
        match attr.parse_args_with(Punctuated::<syn::Meta, syn::Token![,]>::parse_terminated) {
            Ok(metas) => {
                for meta in &metas {
                    let name = canon_path_text(meta.path());
                    if !SERDE_IGNORED.contains(&name.as_str()) {
                        out.push(canon_meta(meta));
                    }
                }
            }
            Err(_) => {
                let mut text = String::new();
                canon_tokens(attr.meta.to_token_stream(), &mut text);
                out.push(text);
            }
        }
    }
    out.sort();
    out
}

/// Resolves and canonicalizes types in one module, with one definition's generic parameters
/// in scope.
struct Ctx<'a> {
    decls: &'a TypeDecls,
    module: String,
    params: Vec<String>,
}

#[derive(Clone, PartialEq, Eq)]
enum Target {
    /// A declared item at an absolute module path.
    Decl(String, String),
    /// A standard type by name.
    Std(String),
    /// A registered external type.
    External(String),
}

impl<'a> Ctx<'a> {
    fn unresolved(&self, path: &str) -> SchemaError {
        SchemaError::Unresolved {
            module: self.module.clone(),
            path: path.to_owned(),
        }
    }

    fn unsupported(ty: &syn::Type, reason: &'static str) -> SchemaError {
        SchemaError::Unsupported {
            ty: type_text(ty),
            reason,
        }
    }

    fn canon(&self, ty: &syn::Type, depth: usize) -> Result<Canon, SchemaError> {
        match ty {
            syn::Type::Paren(p) => self.canon(&p.elem, depth),
            syn::Type::Group(g) => self.canon(&g.elem, depth),
            syn::Type::Reference(r) => self.canon(&r.elem, depth),
            syn::Type::Slice(s) => Ok(Canon::Std("Vec".into(), vec![self.canon(&s.elem, depth)?])),
            syn::Type::Tuple(t) => Ok(Canon::Tuple(
                t.elems
                    .iter()
                    .map(|e| self.canon(e, depth))
                    .collect::<Result<_, _>>()?,
            )),
            syn::Type::Array(a) => Ok(Canon::Array(
                Box::new(self.canon(&a.elem, depth)?),
                self.canon_len(&a.len),
            )),
            syn::Type::Path(p) => {
                if p.qself.is_some() {
                    return Err(Self::unsupported(
                        ty,
                        "qualified paths (`<T as Trait>::X`) are not supported",
                    ));
                }
                self.canon_path(ty, &p.path, depth)
            }
            syn::Type::ImplTrait(_) => {
                Err(Self::unsupported(ty, "`impl Trait` has no fixed encoding"))
            }
            syn::Type::TraitObject(_) => {
                Err(Self::unsupported(ty, "`dyn Trait` has no fixed encoding"))
            }
            syn::Type::BareFn(_) => Err(Self::unsupported(ty, "function pointers cannot be sent")),
            syn::Type::Ptr(_) => Err(Self::unsupported(ty, "raw pointers cannot be sent")),
            syn::Type::Never(_) => Err(Self::unsupported(ty, "`!` is not supported")),
            syn::Type::Infer(_) => Err(Self::unsupported(ty, "`_` must be written out")),
            syn::Type::Macro(_) => Err(Self::unsupported(
                ty,
                "macros in type position are not expanded",
            )),
            _ => Err(Self::unsupported(ty, "this kind of type is not supported")),
        }
    }

    fn canon_len(&self, len: &syn::Expr) -> String {
        if let syn::Expr::Lit(syn::ExprLit {
            lit: syn::Lit::Int(int),
            ..
        }) = len
            && let Ok(value) = int.base10_parse::<u128>()
        {
            return value.to_string();
        }
        if let syn::Expr::Path(p) = len
            && let Some(ident) = p.path.get_ident()
            && let Some(i) = self.params.iter().position(|n| *ident == n)
        {
            return format!("${i}");
        }
        let mut text = String::new();
        canon_tokens(len.to_token_stream(), &mut text);
        text
    }

    fn canon_args(
        &self,
        args: &syn::PathArguments,
        depth: usize,
    ) -> Result<Vec<Canon>, SchemaError> {
        match args {
            syn::PathArguments::None => Ok(Vec::new()),
            syn::PathArguments::Parenthesized(p) => Err(SchemaError::Unsupported {
                ty: p.to_token_stream().to_string(),
                reason: "closure traits cannot be sent",
            }),
            syn::PathArguments::AngleBracketed(a) => {
                let mut out = Vec::new();
                for arg in &a.args {
                    match arg {
                        syn::GenericArgument::Lifetime(_) => {}
                        syn::GenericArgument::Type(t) => out.push(self.canon(t, depth)?),
                        syn::GenericArgument::Const(e) => out.push(Canon::Const(self.canon_len(e))),
                        other => {
                            return Err(SchemaError::Unsupported {
                                ty: other.to_token_stream().to_string(),
                                reason: "associated types and constraints are not supported",
                            });
                        }
                    }
                }
                Ok(out)
            }
        }
    }

    fn canon_path(
        &self,
        ty: &syn::Type,
        path: &syn::Path,
        depth: usize,
    ) -> Result<Canon, SchemaError> {
        let last = path.segments.last().ok_or_else(|| self.unresolved(""))?;
        if path
            .segments
            .iter()
            .rev()
            .skip(1)
            .any(|s| !s.arguments.is_none())
        {
            return Err(Self::unsupported(
                ty,
                "generic arguments on a path prefix are not supported",
            ));
        }
        let segments: Vec<String> = path
            .segments
            .iter()
            .map(|s| s.ident.unraw().to_string())
            .collect();
        let written = join(&segments);
        // A generic parameter of the definition in scope.
        if path.leading_colon.is_none()
            && segments.len() == 1
            && last.arguments.is_none()
            && let Some(i) = self.params.iter().position(|p| *p == segments[0])
        {
            return Ok(Canon::Param(i));
        }
        let args = self.canon_args(&last.arguments, depth)?;
        let target = if path.leading_colon.is_some() {
            self.resolve_external(&segments)
        } else {
            self.resolve(&self.module, &segments, 0)
        }
        .ok_or_else(|| self.unresolved(&written))?;
        match target {
            Target::Std(name) => Ok(std_type(name, args)),
            Target::External(path) => {
                let fingerprint = self.decls.externals[&path].clone();
                Ok(Canon::External(path, fingerprint, args))
            }
            Target::Decl(module, name) => {
                let decl = &self.decls.modules[&module].types[&name];
                let abs = if module.is_empty() {
                    name.clone()
                } else {
                    format!("{module}::{name}")
                };
                match decl {
                    Decl::Alias(alias) => {
                        if depth >= MAX_ALIAS_DEPTH {
                            return Err(SchemaError::AliasCycle { path: abs });
                        }
                        let inner = Ctx {
                            decls: self.decls,
                            module,
                            params: generic_names(&alias.generics),
                        };
                        Ok(inner.canon(&alias.ty, depth + 1)?.substitute(&args))
                    }
                    Decl::Struct(_) | Decl::Enum(_) => Ok(Canon::Named(abs, args)),
                }
            }
        }
    }

    fn resolve_external(&self, segments: &[String]) -> Option<Target> {
        if STD_ROOTS.contains(&segments[0].as_str()) {
            return segments.last().map(|n| Target::Std(n.clone()));
        }
        let path = join(segments);
        self.decls
            .externals
            .contains_key(&path)
            .then_some(Target::External(path))
    }

    /// Resolves `segments` as written in module `module`. `hops` bounds `use` chains.
    fn resolve(&self, module: &str, segments: &[String], hops: usize) -> Option<Target> {
        if hops > MAX_ALIAS_DEPTH {
            return None;
        }
        let scope = self.decls.modules.get(module);
        let first = segments.first()?;
        if segments.len() == 1 {
            if let Some(found) = self.lookup_name(module, first, hops) {
                return Some(found);
            }
            if PRELUDE.contains(&first.as_str()) {
                return Some(Target::Std(first.clone()));
            }
            return None;
        }
        let mut base = module_segments(module);
        let rest: &[String] = match first.as_str() {
            "crate" => {
                base.clear();
                &segments[1..]
            }
            "self" => &segments[1..],
            "super" => {
                let mut rest = segments;
                while rest.first().is_some_and(|s| s == "super") {
                    base.pop()?;
                    rest = &rest[1..];
                }
                rest
            }
            _ => {
                if let Some(path) = scope.and_then(|s| s.uses.get(first)) {
                    let mut expanded = path.clone();
                    expanded.extend_from_slice(&segments[1..]);
                    return self.resolve(module, &expanded, hops + 1);
                }
                let child = join(&[base.clone(), vec![first.clone()]].concat());
                if !self.decls.modules.contains_key(&child) {
                    return self.resolve_external(segments);
                }
                segments
            }
        };
        let (name, mods) = rest.split_last()?;
        base.extend_from_slice(mods);
        let target_module = join(&base);
        let target_scope = self.decls.modules.get(&target_module)?;
        if target_scope.types.contains_key(name) {
            return Some(Target::Decl(target_module, name.clone()));
        }
        // `use` re-exports: `crate::models::Order` where `models` has `pub use inner::Order`.
        let path = target_scope.uses.get(name)?;
        self.resolve(&target_module, path, hops + 1)
    }

    /// A single name as module `module` sees it: declared there, imported by name, or brought
    /// in by exactly one of its glob imports.
    fn lookup_name(&self, module: &str, name: &String, hops: usize) -> Option<Target> {
        if hops > MAX_ALIAS_DEPTH {
            return None;
        }
        let scope = self.decls.modules.get(module)?;
        if scope.types.contains_key(name) {
            return Some(Target::Decl(module.to_owned(), name.clone()));
        }
        if let Some(path) = scope.uses.get(name) {
            return self.resolve(module, path, hops + 1);
        }
        let mut found: Option<Target> = None;
        for prefix in &scope.globs {
            let candidate = match self.local_module(module, prefix) {
                Some(target_module) => self.lookup_name(&target_module, name, hops + 1),
                None => self
                    .decls
                    .glob_exports
                    .get(&join(prefix))
                    .and_then(|names| names.get(name))
                    .and_then(|path| {
                        let segments: Vec<String> = path.split("::").map(str::to_owned).collect();
                        self.resolve_external(&segments)
                    }),
            };
            match (&found, candidate) {
                (_, None) => {}
                (None, Some(c)) => found = Some(c),
                (Some(f), Some(c)) if *f == c => {}
                (Some(_), Some(_)) => return None,
            }
        }
        found
    }

    /// The crate module a glob prefix written in `module` names, if it is one of the crate's.
    fn local_module(&self, module: &str, prefix: &[String]) -> Option<String> {
        let mut base = module_segments(module);
        let rest: &[String] = match prefix.first()?.as_str() {
            "crate" => {
                base.clear();
                &prefix[1..]
            }
            "self" => &prefix[1..],
            "super" => {
                let mut rest = prefix;
                while rest.first().is_some_and(|s| s == "super") {
                    base.pop()?;
                    rest = &rest[1..];
                }
                rest
            }
            _ => prefix,
        };
        base.extend_from_slice(rest);
        let path = join(&base);
        self.decls.modules.contains_key(&path).then_some(path)
    }

    fn fields(&self, fields: &syn::Fields) -> Result<CanonFields, SchemaError> {
        Ok(match fields {
            syn::Fields::Named(named) => CanonFields::Named(
                named
                    .named
                    .iter()
                    .map(|f| {
                        let name = f
                            .ident
                            .as_ref()
                            .map(|i| i.unraw().to_string())
                            .unwrap_or_default();
                        Ok((name, serde_attrs(&f.attrs), self.canon(&f.ty, 0)?))
                    })
                    .collect::<Result<_, SchemaError>>()?,
            ),
            syn::Fields::Unnamed(unnamed) => CanonFields::Unnamed(
                unnamed
                    .unnamed
                    .iter()
                    .map(|f| Ok((serde_attrs(&f.attrs), self.canon(&f.ty, 0)?)))
                    .collect::<Result<_, SchemaError>>()?,
            ),
            syn::Fields::Unit => CanonFields::Unit,
        })
    }
}

fn std_type(name: String, mut args: Vec<Canon>) -> Canon {
    match name.as_str() {
        "str" => Canon::Std("String".into(), Vec::new()),
        n if TRANSPARENT.contains(&n) && args.len() == 1 => args.remove(0),
        "Cow" if !args.is_empty() => args.pop().unwrap_or(Canon::Tuple(Vec::new())),
        _ => Canon::Std(name, args),
    }
}

fn generic_names(generics: &syn::Generics) -> Vec<String> {
    generics
        .params
        .iter()
        .filter_map(|p| match p {
            syn::GenericParam::Type(t) => Some(t.ident.unraw().to_string()),
            syn::GenericParam::Const(c) => Some(c.ident.unraw().to_string()),
            syn::GenericParam::Lifetime(_) => None,
        })
        .collect()
}

fn canon_def(decls: &TypeDecls, abs: &str) -> Result<CanonDef, SchemaError> {
    let (module, name) = abs.rsplit_once("::").unwrap_or(("", abs));
    let decl = &decls.modules[module].types[name];
    let ctx = |generics: &syn::Generics| Ctx {
        decls,
        module: module.to_owned(),
        params: generic_names(generics),
    };
    Ok(match decl {
        Decl::Struct(s) => {
            let c = ctx(&s.generics);
            CanonDef::Struct {
                generics: c.params.len(),
                serde: serde_attrs(&s.attrs),
                fields: c.fields(&s.fields)?,
            }
        }
        Decl::Enum(e) => {
            let c = ctx(&e.generics);
            CanonDef::Enum {
                generics: c.params.len(),
                serde: serde_attrs(&e.attrs),
                variants: e
                    .variants
                    .iter()
                    .map(|v| {
                        Ok((
                            v.ident.unraw().to_string(),
                            serde_attrs(&v.attrs),
                            c.fields(&v.fields)?,
                        ))
                    })
                    .collect::<Result<_, SchemaError>>()?,
            }
        }
        Decl::Alias(_) => unreachable!("aliases are expanded where they are used"),
    })
}

/// The schema hash of server function `name`, whose signature is `sig`, declared in module
/// `module` of `decls` (see the [module docs](self) for exactly what it covers).
pub fn schema_hash(
    name: &RpcName,
    sig: &syn::Signature,
    module: &str,
    decls: &TypeDecls,
) -> Result<SchemaHash, SchemaError> {
    if !generic_names(&sig.generics).is_empty() {
        return Err(SchemaError::GenericFunction);
    }
    let ctx = Ctx {
        decls,
        module: module.to_owned(),
        params: Vec::new(),
    };
    let mut args = Vec::new();
    for input in &sig.inputs {
        match input {
            syn::FnArg::Receiver(_) => return Err(SchemaError::Receiver),
            syn::FnArg::Typed(pat) => args.push(ctx.canon(&pat.ty, 0)?),
        }
    }
    let ret = match &sig.output {
        syn::ReturnType::Default => Canon::Tuple(Vec::new()),
        syn::ReturnType::Type(_, ty) => ctx.canon(ty, 0)?,
    };

    let mut pending = Vec::new();
    for canon in args.iter().chain([&ret]) {
        canon.named_refs(&mut pending);
    }
    let mut defs: BTreeMap<String, CanonDef> = BTreeMap::new();
    let mut seen = BTreeSet::new();
    while let Some(path) = pending.pop() {
        if !seen.insert(path.clone()) {
            continue;
        }
        let def = canon_def(decls, &path)?;
        pending.extend(def.named_refs());
        defs.insert(path, def);
    }

    let mut w = Writer(blake3::Hasher::new_derive_key(DOMAIN));
    w.str(name.as_str());
    w.list(&args);
    ret.write(&mut w);
    w.u64(defs.len() as u64);
    for (path, def) in &defs {
        w.str(path);
        def.write(&mut w);
    }
    let digest = w.0.finalize();
    let mut first = [0u8; 8];
    first.copy_from_slice(&digest.as_bytes()[..8]);
    Ok(SchemaHash::from_u64(u64::from_le_bytes(first)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hash_in(
        module: &str,
        files: &[(&str, &str)],
        fn_src: &str,
    ) -> Result<SchemaHash, SchemaError> {
        let mut decls = TypeDecls::new();
        for (m, src) in files {
            decls.add_file(m, &syn::parse_file(src).unwrap())?;
        }
        let f: syn::ItemFn = syn::parse_str(fn_src).unwrap();
        schema_hash(
            &RpcName::parse("orders::load").unwrap(),
            &f.sig,
            module,
            &decls,
        )
    }

    fn hash(src: &str, fn_src: &str) -> SchemaHash {
        hash_in("orders", &[("orders", src)], fn_src).unwrap()
    }

    const ORDER: &str = r#"
        /// An order.
        #[derive(Serialize, Deserialize)]
        pub struct Order { pub id: u64, pub lines: Vec<Line>, pub state: State }
        pub struct Line { sku: String, qty: u16 }
        pub enum State { Open, Shipped { at: u64 }, Cancelled(String) }
        pub struct Unrelated { x: u8 }
    "#;
    const LOAD: &str = "async fn load(id: u64) -> Result<Order, String> { todo!() }";

    #[test]
    fn invariant_under_formatting_comments_docs_order_and_unrelated_items() {
        let base = hash(ORDER, LOAD);
        let reformatted = r#"
            pub enum State {
                Open,
                // shipped
                Shipped { at: u64 },
                Cancelled(String),
            }
            /* moved up */ pub struct Line {
                /// The SKU.
                sku : String ,
                qty: u16,
            }
            pub struct Order {
                pub id: u64,
                /// Lines.
                pub lines: Vec<Line>,
                pub state: State,
            }
            pub struct Other;
        "#;
        assert_eq!(hash(reformatted, LOAD), base);
        assert_eq!(
            hash(
                ORDER,
                "pub async fn load(order_id: u64) -> Result<Order, String> { loop {} }"
            ),
            base,
            "argument names and bodies do not count"
        );
    }

    #[test]
    fn sensitive_to_every_encoding_change() {
        let base = hash(ORDER, LOAD);
        let variants = [
            ORDER.replace("qty: u16 }", "qty: u16, note: String }"),
            ORDER.replace("sku: String, qty: u16", "sku: String"),
            ORDER.replace("qty: u16", "quantity: u16"),
            ORDER.replace("sku: String, qty: u16", "qty: u16, sku: String"),
            ORDER.replace("qty: u16", "qty: u32"),
            ORDER.replace("Open,", "Open, Lost,"),
            ORDER.replace("Open, Shipped { at: u64 }", "Shipped { at: u64 }, Open"),
            ORDER.replace("Shipped { at: u64 }", "Shipped { at: i64 }"),
            ORDER.replace("Cancelled(String)", "Canceled(String)"),
            ORDER.replace(
                "pub struct Line {",
                "#[serde(rename_all = \"camelCase\")] pub struct Line {",
            ),
            ORDER.replace("sku: String", "#[serde(rename = \"s\")] sku: String"),
            ORDER.replace("Open,", "#[serde(rename = \"open\")] Open,"),
        ];
        for (i, src) in variants.iter().enumerate() {
            assert_ne!(hash(src, LOAD), base, "variant {i} did not change the hash");
        }
        for f in [
            "async fn load(id: u32) -> Result<Order, String> {}",
            "async fn load(id: u64, x: u8) -> Result<Order, String> {}",
            "async fn load(id: u64) -> Result<Order, u8> {}",
            "async fn load(id: u64) -> Order {}",
        ] {
            assert_ne!(hash(ORDER, f), base, "{f}");
        }
        let f: syn::ItemFn = syn::parse_str(LOAD).unwrap();
        let mut decls = TypeDecls::new();
        decls
            .add_file("orders", &syn::parse_file(ORDER).unwrap())
            .unwrap();
        let other_name = schema_hash(
            &RpcName::parse("orders::load2").unwrap(),
            &f.sig,
            "orders",
            &decls,
        );
        assert_ne!(other_name.unwrap(), base);
    }

    #[test]
    fn serde_attributes_are_canonical() {
        let a = hash(
            "#[serde(rename_all = \"camelCase\", deny_unknown_fields)] struct Order { a: u8 }",
            LOAD,
        );
        let b = hash(
            "#[serde(deny_unknown_fields)] #[serde(rename_all = r\"camelCase\")] struct Order { a: u8 }",
            LOAD,
        );
        assert_eq!(a, b);
        let c = hash(
            "#[serde(rename_all = \"camelCase\", deny_unknown_fields, bound = \"T: Clone\")] struct Order { a: u8 }",
            LOAD,
        );
        assert_eq!(a, c, "`bound` does not change the encoding");
    }

    #[test]
    fn equivalent_spellings_hash_alike() {
        let decl = "struct Order { a: String, b: Vec<u8>, c: u32, d: [u8; 4] }";
        let other = "struct Order { a: Box<str>, b: std::vec::Vec<u8>, c: core::primitive::u32, d: [u8; 0x4] }";
        assert_eq!(hash(decl, LOAD), hash(other, LOAD));
        assert_eq!(
            hash(decl, "async fn load(id: &u64) -> Result<Order, String> {}"),
            hash(decl, LOAD)
        );
        let aliased = "type Id = u64; type Res<T> = Result<T, String>; struct Order { a: String, b: Vec<u8>, c: u32, d: [u8; 4] }";
        assert_eq!(
            hash(aliased, "async fn load(id: Id) -> Res<Order> {}"),
            hash(decl, LOAD)
        );
    }

    #[test]
    fn generics_and_recursion() {
        let src =
            "struct Page<T> { items: Vec<T>, next: Option<Box<Page<T>>> } struct Order { id: u64 }";
        let a = hash(src, "async fn load() -> Page<Order> {}");
        let b = hash(src, "async fn load() -> Page<u64> {}");
        assert_ne!(a, b);
        let renamed_param =
            "struct Page<U> { items: Vec<U>, next: Option<Box<Page<U>>> } struct Order { id: u64 }";
        assert_eq!(hash(renamed_param, "async fn load() -> Page<Order> {}"), a);
    }

    #[test]
    fn resolution_across_modules_and_uses() {
        let models = ("models", "pub struct Order { pub id: u64 }");
        let base = hash_in(
            "pages::orders",
            &[models, ("pages::orders", "use crate::models::Order;")],
            "async fn load() -> Order {}",
        )
        .unwrap();
        for (orders_src, f) in [
            ("", "async fn load() -> crate::models::Order {}"),
            ("use crate::models;", "async fn load() -> models::Order {}"),
            ("use crate::models::Order as O;", "async fn load() -> O {}"),
            ("", "async fn load() -> super::super::models::Order {}"),
        ] {
            assert_eq!(
                hash_in("pages::orders", &[models, ("pages::orders", orders_src)], f).unwrap(),
                base,
                "{f}"
            );
        }
        // A change in the other file changes the hash.
        let changed = hash_in(
            "pages::orders",
            &[
                ("models", "pub struct Order { pub id: u32 }"),
                ("pages::orders", "use crate::models::Order;"),
            ],
            "async fn load() -> Order {}",
        )
        .unwrap();
        assert_ne!(changed, base);
        // Inline modules are child modules.
        assert!(
            hash_in(
                "",
                &[("", "mod inner { pub struct Order { pub id: u64 } }")],
                "async fn load() -> inner::Order {}"
            )
            .is_ok()
        );
    }

    #[test]
    fn fails_closed_on_what_it_cannot_see() {
        assert_eq!(
            hash_in("orders", &[("orders", "")], "async fn load() -> Order {}"),
            Err(SchemaError::Unresolved {
                module: "orders".into(),
                path: "Order".into()
            })
        );
        assert!(matches!(
            hash_in(
                "orders",
                &[("orders", "use crate::models::*;")],
                "async fn load() -> Order {}"
            ),
            Err(SchemaError::Unresolved { .. })
        ));
        assert!(matches!(
            hash_in(
                "orders",
                &[("orders", "")],
                "async fn load() -> uuid::Uuid {}"
            ),
            Err(SchemaError::Unresolved { .. })
        ));
        assert!(matches!(
            hash_in(
                "orders",
                &[("orders", "")],
                "async fn load() -> impl Serialize {}"
            ),
            Err(SchemaError::Unsupported { .. })
        ));
        assert_eq!(
            hash_in("orders", &[("orders", "")], "async fn load<T>(t: T) {}"),
            Err(SchemaError::GenericFunction)
        );
        assert_eq!(
            hash_in(
                "orders",
                &[("orders", "struct A; struct A;")],
                "async fn load() {}"
            ),
            Err(SchemaError::DuplicateType {
                module: "orders".into(),
                name: "A".into()
            })
        );
        assert!(matches!(
            hash_in(
                "orders",
                &[("orders", "type A = B; type B = A;")],
                "async fn load() -> A {}"
            ),
            Err(SchemaError::AliasCycle { .. })
        ));
    }

    #[test]
    fn globs_of_own_modules_and_registered_preludes() {
        let models = ("models", "pub struct Order { pub id: u64 }");
        let base = hash_in(
            "orders",
            &[models, ("orders", "use crate::models::Order;")],
            "async fn load() -> Order {}",
        )
        .unwrap();
        for orders_src in ["use crate::models::*;", "use super::models::*;"] {
            assert_eq!(
                hash_in(
                    "orders",
                    &[models, ("orders", orders_src)],
                    "async fn load() -> Order {}"
                )
                .unwrap(),
                base,
                "{orders_src}"
            );
        }
        // A glob of a module that re-exports.
        assert_eq!(
            hash_in(
                "orders",
                &[
                    models,
                    ("shared", "pub use crate::models::Order;"),
                    ("orders", "use crate::shared::*;")
                ],
                "async fn load() -> Order {}"
            )
            .unwrap(),
            base
        );
        // Two globs that disagree resolve nothing.
        assert!(matches!(
            hash_in(
                "orders",
                &[
                    models,
                    ("other", "pub struct Order { pub id: u32 }"),
                    ("orders", "use crate::models::*; use crate::other::*;")
                ],
                "async fn load() -> Order {}"
            ),
            Err(SchemaError::Unresolved { .. })
        ));
        // A glob of another crate needs its exports registered.
        let f: syn::ItemFn = syn::parse_str("async fn load() -> Result<u8, RpcError> {}").unwrap();
        let name = RpcName::parse("load").unwrap();
        let mut decls = TypeDecls::new();
        decls
            .add_file("", &syn::parse_file("use rweb::prelude::*;").unwrap())
            .unwrap();
        assert!(matches!(
            schema_hash(&name, &f.sig, "", &decls),
            Err(SchemaError::Unresolved { .. })
        ));
        decls.add_glob_exports("rweb::prelude", [("RpcError", "rweb::rpc::RpcError")]);
        assert!(
            matches!(
                schema_hash(&name, &f.sig, "", &decls),
                Err(SchemaError::Unresolved { .. })
            ),
            "the export must also be a registered external"
        );
        decls.add_external("rweb::rpc::RpcError", "v1");
        let via_glob = schema_hash(&name, &f.sig, "", &decls).unwrap();
        let g: syn::ItemFn =
            syn::parse_str("async fn load() -> Result<u8, rweb::rpc::RpcError> {}").unwrap();
        assert_eq!(schema_hash(&name, &g.sig, "", &decls).unwrap(), via_glob);
    }

    #[test]
    fn externals_hash_their_fingerprint() {
        let f: syn::ItemFn = syn::parse_str("async fn load() -> uuid::Uuid {}").unwrap();
        let name = RpcName::parse("load").unwrap();
        let mut decls = TypeDecls::new();
        decls.add_external("uuid::Uuid", "uuid 1: 16 bytes");
        let a = schema_hash(&name, &f.sig, "", &decls).unwrap();
        decls.add_external("uuid::Uuid", "uuid 2: string");
        let b = schema_hash(&name, &f.sig, "", &decls).unwrap();
        assert_ne!(a, b);
        let mut with_use = TypeDecls::new();
        with_use.add_external("uuid::Uuid", "uuid 1: 16 bytes");
        with_use
            .add_file("", &syn::parse_file("use uuid::Uuid;").unwrap())
            .unwrap();
        let g: syn::ItemFn = syn::parse_str("async fn load() -> Uuid {}").unwrap();
        assert_eq!(schema_hash(&name, &g.sig, "", &with_use).unwrap(), a);
    }
}
