//! Workarounds for hot-ui 0.2.0, each in one marked place.
//!
//! Every item here works around a behaviour of hot-ui 0.2.0 that the runtime cannot change
//! from outside. Each is narrow, says what it works around, and is the only place that does.
//! When hot-ui fixes one, its workaround is deleted here and nothing else changes.
//!
//! | Workaround | hot-ui 0.2.0 behaviour |
//! |---|---|
//! | [`forwarders`] | a method declared in one module's `impl` block cannot be called on a value from another module, and a call that does not resolve in its own module goes to a host function with the same last path segment before other modules |
//! | [`AMBIENT_MACROS`] | `println!`, `print!`, `eprintln!`, `eprint!` and `dbg!` write to the host's stdout and stderr even in a sandboxed engine |
//! | [`AMBIENT_NAMES`] | the generated GPUI backend answers `cx.background_executor()` itself, whose `.timer(..)` is a host timer, with no hook to refuse it |
//!
//! Not worked around: the generated GPUI backend runs a spawned task on GPUI's executor with no
//! step budget and no task count, and a backend cannot replace its `spawn`. Each step still runs
//! under the evaluation limits; the runtime's task bounds hold on the headless backend only.

use std::collections::{BTreeMap, HashMap};

/// The engine module of the interpreter's prelude declarations (see
/// [`crate::program::PRELUDE_SOURCE`]): where `use rweb::prelude::*;` in page code finds them.
pub const PRELUDE_MODULE: &str = "rweb::prelude";

/// How a forwarded function takes its receiver.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Receiver {
    /// None: an associated function (`Order::new`) or a free function.
    None,
    /// `&self`.
    Ref,
    /// `self`.
    Value,
}

/// A function other modules may need a forwarder for: a method or associated function of an
/// inherent `impl` block, or a free function.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Forwardable {
    /// The type of the `impl` block, or `None` for a free function.
    pub ty: Option<String>,
    /// The function's name.
    pub name: String,
    /// Its receiver.
    pub receiver: Receiver,
    /// The other parameters as written (`a0: Type`).
    pub params: Vec<(String, String)>,
    /// The return type as written, or empty for `()`.
    pub output: String,
    /// Whether it is `async`.
    pub is_async: bool,
}

impl Forwardable {
    fn free_name(&self) -> String {
        match &self.ty {
            Some(ty) => format!("__rweb_fwd__{ty}__{}", self.name),
            None => format!("__rweb_use__{}", self.name),
        }
    }

    fn params_text(&self) -> String {
        self.params
            .iter()
            .map(|(n, t)| format!("{n}: {t}"))
            .collect::<Vec<_>>()
            .join(", ")
    }

    fn args_text(&self) -> String {
        self.params
            .iter()
            .map(|(n, _)| n.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    }

    fn head(&self) -> &'static str {
        if self.is_async {
            "pub async fn"
        } else {
            "pub fn"
        }
    }

    fn tail(&self) -> &'static str {
        if self.is_async { ".await" } else { "" }
    }
}

fn read_fn(sig: &syn::Signature, ty: Option<&str>) -> Option<Forwardable> {
    if !sig.generics.params.is_empty() {
        return None;
    }
    let mut receiver = Receiver::None;
    let mut params = Vec::new();
    for (i, arg) in sig.inputs.iter().enumerate() {
        match arg {
            syn::FnArg::Receiver(r) if i == 0 => {
                if r.mutability.is_some() && r.reference.is_some() {
                    // A forwarder cannot give a `&mut self` change back to the caller.
                    return None;
                }
                receiver = if r.reference.is_some() {
                    Receiver::Ref
                } else {
                    Receiver::Value
                };
            }
            syn::FnArg::Receiver(_) => return None,
            syn::FnArg::Typed(pt) => params.push((format!("a{}", params.len()), to_text(&pt.ty))),
        }
    }
    Some(Forwardable {
        ty: ty.map(str::to_owned),
        name: sig.ident.to_string(),
        receiver,
        params,
        output: match &sig.output {
            syn::ReturnType::Default => String::new(),
            syn::ReturnType::Type(_, t) => to_text(t),
        },
        is_async: sig.asyncness.is_some(),
    })
}

/// The functions of `file` other modules may need forwarders for.
pub fn forwardable_items(file: &syn::File) -> Vec<Forwardable> {
    let mut out = Vec::new();
    for item in &file.items {
        match item {
            syn::Item::Fn(f) => out.extend(read_fn(&f.sig, None)),
            syn::Item::Impl(imp) if imp.trait_.is_none() => {
                let syn::Type::Path(tp) = &*imp.self_ty else {
                    continue;
                };
                let Some(ty) = tp.path.segments.last().map(|s| s.ident.to_string()) else {
                    continue;
                };
                for it in &imp.items {
                    if let syn::ImplItem::Fn(f) = it {
                        out.extend(read_fn(&f.sig, Some(&ty)));
                    }
                }
            }
            _ => {}
        }
    }
    out
}

/// WORKAROUND (hot-ui 0.2.0, two behaviours of one kind: a call that is not in the module that
/// declares the function goes wrong). First, `value.method()` runs a method of an `impl` block
/// only when the call is in the same module as the block. Second, a call `Type::f()` or `f()`
/// that does not resolve in the calling module is offered to host functions by its last path
/// segment before other modules are searched, so a page's own `Order::new()` (from another
/// module) runs the host's `Document::new`, and an imported `text()` runs `DocBlock::text`.
///
/// For each module, for each `use` of a type or function from another module, this returns
/// text to append so that the call resolves in the calling module: there, an `impl` block of
/// the type's functions (or, for an imported free function whose name a host function also
/// ends in, a function of the same name) whose bodies call a function through a `use` of an
/// unambiguous name; in the declaring module, for a type's functions, that function. Appended
/// text goes after the module's last line, so diagnostics keep their line numbers.
///
/// `items` maps each module to its forwardable functions, `uses` each module to its imports
/// (alias to engine path), and `host_aliases` lists the last segments of host functions.
pub fn forwarders(
    modules: &[String],
    items: &HashMap<String, Vec<Forwardable>>,
    uses: &HashMap<String, HashMap<String, Vec<String>>>,
    host_aliases: &[&str],
) -> BTreeMap<String, String> {
    let mut extra: BTreeMap<String, String> = BTreeMap::new();
    let mut declared: BTreeMap<(String, String), ()> = BTreeMap::new();
    for importer in modules {
        let Some(imports) = uses.get(importer) else {
            continue;
        };
        let mut imports: Vec<(&String, &Vec<String>)> = imports.iter().collect();
        imports.sort();
        let mut text = String::new();
        let mut blocks: BTreeMap<String, Vec<&Forwardable>> = BTreeMap::new();
        for (alias, path) in imports {
            let [module_path @ .., last] = path.as_slice() else {
                continue;
            };
            let declaring = module_path.join("::");
            if declaring == *importer || alias != last {
                continue;
            }
            let Some(fs) = items.get(&declaring) else {
                continue;
            };
            for f in fs {
                match &f.ty {
                    Some(ty) if ty == last => {
                        let fname = f.free_name();
                        if declared
                            .insert((declaring.clone(), fname.clone()), ())
                            .is_none()
                        {
                            let (this, call) = match f.receiver {
                                Receiver::None => (String::new(), format!("{ty}::{}", f.name)),
                                Receiver::Ref => {
                                    (format!("this: &{ty}"), format!("this.{}", f.name))
                                }
                                Receiver::Value => {
                                    (format!("this: {ty}"), format!("this.{}", f.name))
                                }
                            };
                            let sep = if this.is_empty() || f.params.is_empty() {
                                ""
                            } else {
                                ", "
                            };
                            extra
                                .entry(declaring.clone())
                                .or_default()
                                .push_str(&format!(
                                    "\n{} {fname}({this}{sep}{}){} {{ {call}({}){} }}",
                                    f.head(),
                                    f.params_text(),
                                    ret_text(&f.output),
                                    f.args_text(),
                                    f.tail(),
                                ));
                        }
                        text.push_str(&format!("\nuse {declaring}::{fname};"));
                        blocks.entry(ty.clone()).or_default().push(f);
                    }
                    None if f.name == *last && host_aliases.contains(&f.name.as_str()) => {
                        let fname = f.free_name();
                        text.push_str(&format!(
                            "\nuse {declaring}::{} as {fname};\n{} {}({}){} {{ {fname}({}){} }}",
                            f.name,
                            f.head(),
                            f.name,
                            f.params_text(),
                            ret_text(&f.output),
                            f.args_text(),
                            f.tail(),
                        ));
                    }
                    _ => {}
                }
            }
        }
        for (ty, fs) in blocks {
            text.push_str(&format!("\nimpl {ty} {{"));
            for f in fs {
                let (recv, first) = match f.receiver {
                    Receiver::None => ("", ""),
                    Receiver::Ref => ("&self", "self"),
                    Receiver::Value => ("self", "self"),
                };
                let sep = if recv.is_empty() || f.params.is_empty() {
                    ""
                } else {
                    ", "
                };
                let arg_sep = if first.is_empty() || f.params.is_empty() {
                    ""
                } else {
                    ", "
                };
                text.push_str(&format!(
                    " {} {}({recv}{sep}{}){} {{ {}({first}{arg_sep}{}){} }}",
                    f.head(),
                    f.name,
                    f.params_text(),
                    ret_text(&f.output),
                    f.free_name(),
                    f.args_text(),
                    f.tail(),
                ));
            }
            text.push_str(" }");
        }
        if !text.is_empty() {
            extra.entry(importer.clone()).or_default().push_str(&text);
        }
    }
    extra
}

fn ret_text(output: &str) -> String {
    if output.is_empty() {
        String::new()
    } else {
        format!(" -> {output}")
    }
}

/// WORKAROUND (hot-ui 0.2.0: these macros print to the host process's stdout and stderr even
/// in an engine made with `CompileConfig::sandboxed()`). A sandboxed module that uses one is
/// refused before it reaches the engine.
pub const AMBIENT_MACROS: &[&str] = &["println", "print", "eprintln", "eprint", "dbg"];

/// WORKAROUND (hot-ui 0.2.0: the GPUI backend the bridge macros generate answers
/// `cx.background_executor()` itself, and the executor's `.timer(..)` is a host timer that the
/// runtime cannot bound or refuse). A sandboxed module that names one of these, as a method or
/// as a path, is refused before it reaches the engine, on every backend, so the profile is the
/// same everywhere.
pub const AMBIENT_NAMES: &[&str] = &["background_executor", "foreground_executor"];

fn to_text(ty: &syn::Type) -> String {
    use quote::ToTokens;
    ty.to_token_stream().to_string()
}
