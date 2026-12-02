//! Finding a Rust item by its name: what `read` shows and `edit` replaces for a `symbol`.
//!
//! The range of an item is the one `syn` gives for it: from its first outer attribute (a doc comment is one)
//! to its closing brace or semicolon, taken as whole lines. A name is the item's identifier, optionally
//! behind the containers it sits in (`Type::method`, `module::function`); an impl block is
//! `impl Type` or `impl Trait for Type` (generics left out).

use syn::spanned::Spanned;
use syn::visit::{self, Visit};

/// Where the items called `name` are (first and last line, 1-based), and every name the file has (for
/// suggestions).
pub struct Found {
    pub spans: Vec<(usize, usize)>,
    pub names: Vec<String>,
}

/// One item in a Rust structural outline (1-based inclusive line span).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutlineEntry {
    pub kind: &'static str,
    pub name: String,
    pub start_line: usize,
    pub end_line: usize,
}

/// Parses `text` as Rust and returns every top-level and nested item with its 1-based line span.
pub fn outline(text: &str) -> Result<Vec<OutlineEntry>, String> {
    let file = syn::parse_file(text).map_err(|e| e.to_string())?;
    let mut o = Outliner { stack: Vec::new(), entries: Vec::new() };
    o.visit_file(&file);
    Ok(o.entries)
}

/// Parses `text` as Rust and finds the items `name` points at; the parser's message when it does not parse.
pub fn find(text: &str, name: &str) -> Result<Found, String> {
    let file = syn::parse_file(text).map_err(|e| e.to_string())?;
    let name = name.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut parts: Vec<&str> = name.split("::").map(str::trim).collect();
    let (want, quals) = if name.starts_with("impl ") {
        (name.as_str(), Vec::new())
    } else {
        let last = parts.pop().unwrap_or("");
        (last, parts)
    };
    let mut f = Find { want, quals, stack: Vec::new(), spans: Vec::new(), names: Vec::new() };
    f.visit_file(&file);
    Ok(Found { spans: f.spans, names: f.names })
}

/// The names of `names` that are close to `name`: the same up to case, one containing the other, or a typo away.
pub fn close(names: &[String], name: &str) -> Vec<String> {
    let want = name.rsplit("::").next().unwrap_or(name).to_lowercase();
    let mut out: Vec<String> = Vec::new();
    for n in names {
        let last = n.rsplit("::").next().unwrap_or(n).to_lowercase();
        let near = last == want
            || (want.len() >= 3 && (last.contains(&want) || want.contains(&last) && last.len() >= 3))
            || distance(&last, &want) <= if want.len() > 5 { 2 } else { 1 };
        if near && !out.contains(n) {
            out.push(n.clone());
        }
    }
    out.truncate(8);
    out
}

fn distance(a: &str, b: &str) -> usize {
    let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.iter().enumerate() {
        let mut prev = row[0];
        row[0] = i + 1;
        for (j, cb) in b.iter().enumerate() {
            let cur = row[j + 1];
            row[j + 1] = (prev + usize::from(ca != cb)).min(row[j] + 1).min(cur + 1);
            prev = cur;
        }
    }
    row[b.len()]
}

struct Find<'a> {
    want: &'a str,
    quals: Vec<&'a str>,
    stack: Vec<String>,
    spans: Vec<(usize, usize)>,
    names: Vec<String>,
}

impl Find<'_> {
    fn hit(&mut self, ident: &str, span: proc_macro2::Span) {
        let full =
            if self.stack.is_empty() { ident.to_string() } else { format!("{}::{ident}", self.stack.join("::")) };
        self.names.push(full);
        let n = self.quals.len();
        let under = n == 0
            || (self.stack.len() >= n
                && self.stack[self.stack.len() - n..].iter().zip(&self.quals).all(|(a, b)| a == b));
        if ident == self.want && under {
            self.spans.push((span.start().line, span.end().line));
        }
    }
}

fn type_name(ty: &syn::Type) -> String {
    match ty {
        syn::Type::Path(p) => p.path.segments.last().map(|s| s.ident.to_string()).unwrap_or_default(),
        syn::Type::Reference(r) => type_name(&r.elem),
        _ => String::new(),
    }
}

impl<'ast> Visit<'ast> for Find<'_> {
    fn visit_item(&mut self, item: &'ast syn::Item) {
        let ident = match item {
            syn::Item::Fn(i) => Some(i.sig.ident.to_string()),
            syn::Item::Struct(i) => Some(i.ident.to_string()),
            syn::Item::Enum(i) => Some(i.ident.to_string()),
            syn::Item::Trait(i) => Some(i.ident.to_string()),
            syn::Item::Mod(i) => Some(i.ident.to_string()),
            syn::Item::Type(i) => Some(i.ident.to_string()),
            syn::Item::Const(i) => Some(i.ident.to_string()),
            syn::Item::Static(i) => Some(i.ident.to_string()),
            syn::Item::Union(i) => Some(i.ident.to_string()),
            syn::Item::Macro(i) => i.ident.as_ref().map(ToString::to_string),
            syn::Item::Impl(i) => {
                let ty = type_name(&i.self_ty);
                Some(match &i.trait_ {
                    Some((_, p, _)) => {
                        format!("impl {} for {ty}", p.segments.last().map(|s| s.ident.to_string()).unwrap_or_default())
                    }
                    None => format!("impl {ty}"),
                })
            }
            _ => None,
        };
        if let Some(id) = &ident {
            // an impl block is named whole, so it is never a qualifier-less match of a type's name
            if matches!(item, syn::Item::Impl(_)) {
                self.names.push(id.clone());
                if id == self.want && self.quals.is_empty() {
                    self.spans.push((item.span().start().line, item.span().end().line));
                }
            } else {
                self.hit(id, item.span());
            }
        }
        let container = match item {
            syn::Item::Mod(i) => Some(i.ident.to_string()),
            syn::Item::Trait(i) => Some(i.ident.to_string()),
            syn::Item::Impl(i) => Some(type_name(&i.self_ty)),
            _ => None,
        };
        match container {
            Some(c) => {
                self.stack.push(c);
                visit::visit_item(self, item);
                self.stack.pop();
            }
            None => visit::visit_item(self, item),
        }
    }
    fn visit_impl_item_fn(&mut self, item: &'ast syn::ImplItemFn) {
        self.hit(&item.sig.ident.to_string(), item.span());
        visit::visit_impl_item_fn(self, item);
    }
    fn visit_trait_item_fn(&mut self, item: &'ast syn::TraitItemFn) {
        self.hit(&item.sig.ident.to_string(), item.span());
        visit::visit_trait_item_fn(self, item);
    }
}

struct Outliner {
    stack: Vec<String>,
    entries: Vec<OutlineEntry>,
}

impl Outliner {
    fn push(&mut self, kind: &'static str, name: String, span: proc_macro2::Span) {
        let full =
            if self.stack.is_empty() || kind == "impl" { name } else { format!("{}::{name}", self.stack.join("::")) };
        self.entries.push(OutlineEntry { kind, name: full, start_line: span.start().line, end_line: span.end().line });
    }
}

impl<'ast> Visit<'ast> for Outliner {
    fn visit_item(&mut self, item: &'ast syn::Item) {
        let info = match item {
            syn::Item::Fn(i) => Some(("fn", i.sig.ident.to_string())),
            syn::Item::Struct(i) => Some(("struct", i.ident.to_string())),
            syn::Item::Enum(i) => Some(("enum", i.ident.to_string())),
            syn::Item::Trait(i) => Some(("trait", i.ident.to_string())),
            syn::Item::Mod(i) => Some(("mod", i.ident.to_string())),
            syn::Item::Type(i) => Some(("type", i.ident.to_string())),
            syn::Item::Const(i) => Some(("const", i.ident.to_string())),
            syn::Item::Static(i) => Some(("static", i.ident.to_string())),
            syn::Item::Union(i) => Some(("union", i.ident.to_string())),
            syn::Item::Macro(i) => i.ident.as_ref().map(|id| ("macro", id.to_string())),
            syn::Item::Impl(i) => {
                let ty = type_name(&i.self_ty);
                let label = match &i.trait_ {
                    Some((_, p, _)) => {
                        format!("impl {} for {ty}", p.segments.last().map(|s| s.ident.to_string()).unwrap_or_default())
                    }
                    None => format!("impl {ty}"),
                };
                Some(("impl", label))
            }
            _ => None,
        };
        if let Some((kind, name)) = info {
            self.push(kind, name, item.span());
        }
        let container = match item {
            syn::Item::Mod(i) => Some(i.ident.to_string()),
            syn::Item::Trait(i) => Some(i.ident.to_string()),
            syn::Item::Impl(i) => Some(type_name(&i.self_ty)),
            _ => None,
        };
        match container {
            Some(c) => {
                self.stack.push(c);
                visit::visit_item(self, item);
                self.stack.pop();
            }
            None => visit::visit_item(self, item),
        }
    }

    fn visit_impl_item_fn(&mut self, item: &'ast syn::ImplItemFn) {
        self.push("fn", item.sig.ident.to_string(), item.span());
        visit::visit_impl_item_fn(self, item);
    }

    fn visit_trait_item_fn(&mut self, item: &'ast syn::TraitItemFn) {
        self.push("fn", item.sig.ident.to_string(), item.span());
        visit::visit_trait_item_fn(self, item);
    }
}
