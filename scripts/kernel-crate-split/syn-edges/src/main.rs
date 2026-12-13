//! Real Rust AST dependency scanner for `scripts/kernel-crate-split/edges.py`.
//!
//! Replaces regex heuristics with `syn::parse_file` + `syn::visit::Visit` so
//! `#[cfg(test)]` scopes, const-generic expressions, raw strings, nested block
//! comments, inline modules, `use` trees, and macro token streams are parsed
//! using the Rust grammar.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;
use std::process::ExitCode;

use proc_macro2::{TokenStream, TokenTree};
use serde::{Deserialize, Serialize};
use syn::visit::{self, Visit};
use syn::{
    Arm, Attribute, Expr, Field, FieldValue, FnArg, ImplItemConst, ImplItemFn, ImplItemMacro,
    ImplItemType, ItemConst, ItemEnum, ItemExternCrate, ItemFn, ItemForeignMod, ItemImpl,
    ItemMacro, ItemMod, ItemStatic, ItemStruct, ItemTrait, ItemType, ItemUnion, ItemUse, Macro,
    Meta, Stmt, StmtMacro, TraitItemConst, TraitItemFn, TraitItemMacro, TraitItemType, UseTree,
    Variant, Visibility,
};

#[derive(Debug, Deserialize)]
struct ModGraph {
    files: BTreeMap<String, FileEntry>,
    #[serde(default)]
    crates: BTreeMap<String, String>,
}

#[derive(Debug, Deserialize)]
struct FileEntry {
    #[serde(rename = "mod")]
    module: String,
    #[serde(default)]
    test: bool,
    #[serde(rename = "crate", default)]
    crate_name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
struct EdgeRecord {
    file: String,
    from: String,
    test: bool,
    path: String,
}

fn split_mod_path(raw: &str) -> Vec<String> {
    raw.split("::")
        .filter(|segment| !segment.is_empty())
        .map(ToString::to_string)
        .collect()
}

fn strip_raw_prefix(ident: &str) -> &str {
    ident.strip_prefix("r#").unwrap_or(ident)
}

fn meta_is_cfg_test(meta: &Meta) -> bool {
    match meta {
        Meta::Path(path) => path.is_ident("test"),
        Meta::List(list) if list.path.is_ident("all") => {
            let Ok(nested) = list.parse_args_with(
                syn::punctuated::Punctuated::<Meta, syn::Token![,]>::parse_terminated,
            ) else {
                return false;
            };
            nested.iter().any(meta_is_cfg_test)
        }
        _ => false,
    }
}

fn attrs_are_cfg_test(attrs: &[Attribute]) -> bool {
    attrs.iter().any(|attr| {
        if !attr.path().is_ident("cfg") {
            return false;
        }
        match attr.parse_args::<Meta>() {
            Ok(meta) => meta_is_cfg_test(&meta),
            Err(_) => false,
        }
    })
}

fn expand_use_tree(prefix: &[String], tree: &UseTree, out: &mut Vec<(Vec<String>, String)>) {
    match tree {
        UseTree::Path(node) => {
            let mut next = prefix.to_vec();
            next.push(strip_raw_prefix(&node.ident.to_string()).to_string());
            expand_use_tree(&next, &node.tree, out);
        }
        UseTree::Name(node) => {
            let seg = strip_raw_prefix(&node.ident.to_string()).to_string();
            let path = if seg == "self" {
                prefix.to_vec()
            } else {
                let mut next = prefix.to_vec();
                next.push(seg.clone());
                next
            };
            let binding = path.last().cloned().unwrap_or(seg);
            out.push((path, binding));
        }
        UseTree::Rename(node) => {
            let seg = strip_raw_prefix(&node.ident.to_string()).to_string();
            let path = if seg == "self" {
                prefix.to_vec()
            } else {
                let mut next = prefix.to_vec();
                next.push(seg);
                next
            };
            let binding = strip_raw_prefix(&node.rename.to_string()).to_string();
            out.push((path, binding));
        }
        UseTree::Glob(_) => {
            let mut next = prefix.to_vec();
            next.push("*".to_string());
            out.push((next, "*".to_string()));
        }
        UseTree::Group(group) => {
            for item in &group.items {
                expand_use_tree(prefix, item, out);
            }
        }
    }
}

struct FileScanner<'a> {
    mods: &'a BTreeSet<String>,
    crate_prefixes: &'a BTreeMap<String, Vec<String>>,
    crate_root: Vec<String>,
    mod_stack: Vec<String>,
    in_test: bool,
    found: BTreeSet<(String, bool)>,
    aliases: BTreeMap<String, String>,
}

impl<'a> FileScanner<'a> {
    fn new(
        mods: &'a BTreeSet<String>,
        crate_prefixes: &'a BTreeMap<String, Vec<String>>,
        crate_root: Vec<String>,
        file_mod: Vec<String>,
        in_test: bool,
    ) -> Self {
        Self {
            mods,
            crate_prefixes,
            crate_root,
            mod_stack: file_mod,
            in_test,
            found: BTreeSet::new(),
            aliases: BTreeMap::new(),
        }
    }

    fn with_test_scope<F: FnOnce(&mut Self)>(&mut self, attrs: &[Attribute], f: F) {
        let prev = self.in_test;
        if !prev && attrs_are_cfg_test(attrs) {
            self.in_test = true;
        }
        f(self);
        self.in_test = prev;
    }

    fn resolve_root_segments(&self, segs: &[String]) -> Option<(Vec<String>, bool)> {
        let first = segs.first()?.as_str();
        if first == "crate" {
            let mut full = self.crate_root.clone();
            full.extend(segs[1..].iter().cloned());
            return Some((full, false));
        }
        if first == "self" {
            let mut full = self.mod_stack.clone();
            full.extend(segs[1..].iter().cloned());
            return Some((full, false));
        }
        if first == "super" {
            let mut idx = 0;
            let mut base = self.mod_stack.clone();
            while idx < segs.len() && segs[idx] == "super" {
                base.pop();
                idx += 1;
            }
            base.extend(segs[idx..].iter().cloned());
            return Some((base, false));
        }
        if let Some(prefix) = self.crate_prefixes.get(first) {
            let mut full = prefix.clone();
            full.extend(segs[1..].iter().cloned());
            return Some((full, true));
        }
        None
    }

    fn record_path_segments(&mut self, segs: &[String]) {
        if segs.len() < 2 {
            return;
        }
        if let Some((resolved, _)) = self.resolve_root_segments(segs) {
            if !resolved.is_empty() {
                self.found.insert((resolved.join("::"), self.in_test));
            }
        }
    }

    fn record_use_tree(&mut self, tree: &UseTree, is_pub: bool, has_leading_colon: bool) {
        let mut raw_pairs = Vec::new();
        expand_use_tree(&[], tree, &mut raw_pairs);
        for (raw_path, binding) in raw_pairs {
            let Some(first) = raw_path.first() else {
                continue;
            };
            if let Some((resolved, from_workspace_crate)) = self.resolve_root_segments(&raw_path) {
                if resolved.is_empty() {
                    continue;
                }
                let joined = resolved.join("::");
                self.found.insert((joined.clone(), self.in_test));
                if is_pub && from_workspace_crate && binding != "*" && binding != "_" {
                    let mut alias_key = self.mod_stack.clone();
                    alias_key.push(binding);
                    let key = alias_key.join("::");
                    let self_expanding = joined == key || joined.starts_with(&format!("{key}::"));
                    if !self_expanding {
                        self.aliases.insert(key, joined);
                    }
                }
            } else if !has_leading_colon
                && raw_path.len() >= 2
                && !matches!(first.as_str(), "std" | "core" | "alloc")
            {
                let mut child_mod = self.mod_stack.clone();
                child_mod.push(first.clone());
                if self.mods.contains(&child_mod.join("::")) {
                    let mut full = self.mod_stack.clone();
                    full.extend(raw_path.iter().cloned());
                    self.found.insert((full.join("::"), self.in_test));
                }
            }
        }
    }

    fn scan_token_stream(&mut self, tokens: TokenStream) {
        let trees: Vec<TokenTree> = tokens.into_iter().collect();
        let mut i = 0;
        while i < trees.len() {
            match &trees[i] {
                TokenTree::Group(group) => {
                    self.scan_token_stream(group.stream());
                    i += 1;
                }
                TokenTree::Ident(ident) => {
                    let first = strip_raw_prefix(&ident.to_string()).to_string();
                    if first == "use" {
                        let mut end = i + 1;
                        while end < trees.len() {
                            if matches!(&trees[end], TokenTree::Punct(p) if p.as_char() == ';') {
                                break;
                            }
                            end += 1;
                        }
                        if end > i + 1 {
                            let mut start = i + 1;
                            let has_leading_colon = start + 1 < end
                                && matches!(
                                    (&trees[start], &trees[start + 1]),
                                    (TokenTree::Punct(p1), TokenTree::Punct(p2))
                                        if p1.as_char() == ':' && p2.as_char() == ':'
                                );
                            if has_leading_colon {
                                start += 2;
                            }
                            let use_tokens: TokenStream =
                                trees[start..end].iter().cloned().collect();
                            if let Ok(tree) = syn::parse2::<UseTree>(use_tokens) {
                                self.record_use_tree(&tree, false, has_leading_colon);
                                i = if end < trees.len() { end + 1 } else { end };
                                continue;
                            }
                        }
                        i += 1;
                        continue;
                    }
                    let mut segs = vec![first];
                    let mut j = i + 1;
                    while j + 2 < trees.len() {
                        let is_colons = matches!(
                            (&trees[j], &trees[j + 1]),
                            (TokenTree::Punct(p1), TokenTree::Punct(p2))
                                if p1.as_char() == ':' && p2.as_char() == ':'
                        );
                        if !is_colons {
                            break;
                        }
                        match &trees[j + 2] {
                            TokenTree::Ident(next_ident) => {
                                segs.push(strip_raw_prefix(&next_ident.to_string()).to_string());
                                j += 3;
                            }
                            _ => break,
                        }
                    }
                    if segs.len() >= 2 {
                        self.record_path_segments(&segs);
                        i = j;
                    } else {
                        i += 1;
                    }
                }
                _ => {
                    i += 1;
                }
            }
        }
    }
}

impl<'ast> Visit<'ast> for FileScanner<'_> {
    fn visit_item_mod(&mut self, node: &'ast ItemMod) {
        let Some((_, items)) = &node.content else {
            return;
        };
        let mod_name = strip_raw_prefix(&node.ident.to_string()).to_string();
        self.with_test_scope(&node.attrs, |this| {
            this.mod_stack.push(mod_name);
            for item in items {
                this.visit_item(item);
            }
            this.mod_stack.pop();
        });
    }

    fn visit_item_use(&mut self, node: &'ast ItemUse) {
        let is_pub = matches!(node.vis, Visibility::Public(_) | Visibility::Restricted(_));
        let has_leading_colon = node.leading_colon.is_some();
        self.with_test_scope(&node.attrs, |this| {
            this.record_use_tree(&node.tree, is_pub, has_leading_colon);
        });
    }

    fn visit_item_fn(&mut self, node: &'ast ItemFn) {
        self.with_test_scope(&node.attrs, |this| visit::visit_item_fn(this, node));
    }

    fn visit_item_struct(&mut self, node: &'ast ItemStruct) {
        self.with_test_scope(&node.attrs, |this| visit::visit_item_struct(this, node));
    }

    fn visit_item_enum(&mut self, node: &'ast ItemEnum) {
        self.with_test_scope(&node.attrs, |this| visit::visit_item_enum(this, node));
    }

    fn visit_item_union(&mut self, node: &'ast ItemUnion) {
        self.with_test_scope(&node.attrs, |this| visit::visit_item_union(this, node));
    }

    fn visit_item_impl(&mut self, node: &'ast ItemImpl) {
        self.with_test_scope(&node.attrs, |this| visit::visit_item_impl(this, node));
    }

    fn visit_item_trait(&mut self, node: &'ast ItemTrait) {
        self.with_test_scope(&node.attrs, |this| visit::visit_item_trait(this, node));
    }

    fn visit_item_const(&mut self, node: &'ast ItemConst) {
        self.with_test_scope(&node.attrs, |this| visit::visit_item_const(this, node));
    }

    fn visit_item_static(&mut self, node: &'ast ItemStatic) {
        self.with_test_scope(&node.attrs, |this| visit::visit_item_static(this, node));
    }

    fn visit_item_type(&mut self, node: &'ast ItemType) {
        self.with_test_scope(&node.attrs, |this| visit::visit_item_type(this, node));
    }

    fn visit_item_extern_crate(&mut self, node: &'ast ItemExternCrate) {
        self.with_test_scope(&node.attrs, |this| {
            visit::visit_item_extern_crate(this, node)
        });
    }

    fn visit_item_foreign_mod(&mut self, node: &'ast ItemForeignMod) {
        self.with_test_scope(&node.attrs, |this| {
            visit::visit_item_foreign_mod(this, node)
        });
    }

    fn visit_item_macro(&mut self, node: &'ast ItemMacro) {
        self.with_test_scope(&node.attrs, |this| visit::visit_item_macro(this, node));
    }

    fn visit_field(&mut self, node: &'ast Field) {
        self.with_test_scope(&node.attrs, |this| visit::visit_field(this, node));
    }

    fn visit_variant(&mut self, node: &'ast Variant) {
        self.with_test_scope(&node.attrs, |this| visit::visit_variant(this, node));
    }

    fn visit_impl_item_fn(&mut self, node: &'ast ImplItemFn) {
        self.with_test_scope(&node.attrs, |this| visit::visit_impl_item_fn(this, node));
    }

    fn visit_impl_item_const(&mut self, node: &'ast ImplItemConst) {
        self.with_test_scope(&node.attrs, |this| visit::visit_impl_item_const(this, node));
    }

    fn visit_impl_item_type(&mut self, node: &'ast ImplItemType) {
        self.with_test_scope(&node.attrs, |this| visit::visit_impl_item_type(this, node));
    }

    fn visit_impl_item_macro(&mut self, node: &'ast ImplItemMacro) {
        self.with_test_scope(&node.attrs, |this| visit::visit_impl_item_macro(this, node));
    }

    fn visit_trait_item_fn(&mut self, node: &'ast TraitItemFn) {
        self.with_test_scope(&node.attrs, |this| visit::visit_trait_item_fn(this, node));
    }

    fn visit_trait_item_const(&mut self, node: &'ast TraitItemConst) {
        self.with_test_scope(&node.attrs, |this| {
            visit::visit_trait_item_const(this, node)
        });
    }

    fn visit_trait_item_type(&mut self, node: &'ast TraitItemType) {
        self.with_test_scope(&node.attrs, |this| visit::visit_trait_item_type(this, node));
    }

    fn visit_trait_item_macro(&mut self, node: &'ast TraitItemMacro) {
        self.with_test_scope(&node.attrs, |this| {
            visit::visit_trait_item_macro(this, node)
        });
    }

    fn visit_arm(&mut self, node: &'ast Arm) {
        self.with_test_scope(&node.attrs, |this| visit::visit_arm(this, node));
    }

    fn visit_field_value(&mut self, node: &'ast FieldValue) {
        self.with_test_scope(&node.attrs, |this| visit::visit_field_value(this, node));
    }

    fn visit_fn_arg(&mut self, node: &'ast FnArg) {
        let attrs = match node {
            FnArg::Receiver(r) => &r.attrs,
            FnArg::Typed(t) => &t.attrs,
        };
        self.with_test_scope(attrs, |this| visit::visit_fn_arg(this, node));
    }

    fn visit_stmt(&mut self, node: &'ast Stmt) {
        match node {
            Stmt::Local(local) => {
                self.with_test_scope(&local.attrs, |this| visit::visit_local(this, local));
            }
            Stmt::Item(item) => self.visit_item(item),
            Stmt::Expr(expr, _) => self.visit_expr(expr),
            Stmt::Macro(stmt_macro) => self.visit_stmt_macro(stmt_macro),
        }
    }

    fn visit_stmt_macro(&mut self, node: &'ast StmtMacro) {
        self.with_test_scope(&node.attrs, |this| visit::visit_stmt_macro(this, node));
    }

    fn visit_expr(&mut self, node: &'ast Expr) {
        let attrs: &[Attribute] = match node {
            Expr::Array(e) => &e.attrs,
            Expr::Assign(e) => &e.attrs,
            Expr::Async(e) => &e.attrs,
            Expr::Await(e) => &e.attrs,
            Expr::Binary(e) => &e.attrs,
            Expr::Block(e) => &e.attrs,
            Expr::Break(e) => &e.attrs,
            Expr::Call(e) => &e.attrs,
            Expr::Cast(e) => &e.attrs,
            Expr::Closure(e) => &e.attrs,
            Expr::Const(e) => &e.attrs,
            Expr::Continue(e) => &e.attrs,
            Expr::Field(e) => &e.attrs,
            Expr::ForLoop(e) => &e.attrs,
            Expr::Group(e) => &e.attrs,
            Expr::If(e) => &e.attrs,
            Expr::Index(e) => &e.attrs,
            Expr::Infer(e) => &e.attrs,
            Expr::Let(e) => &e.attrs,
            Expr::Lit(e) => &e.attrs,
            Expr::Loop(e) => &e.attrs,
            Expr::Macro(e) => &e.attrs,
            Expr::Match(e) => &e.attrs,
            Expr::MethodCall(e) => &e.attrs,
            Expr::Paren(e) => &e.attrs,
            Expr::Path(e) => &e.attrs,
            Expr::Range(e) => &e.attrs,
            Expr::RawAddr(e) => &e.attrs,
            Expr::Reference(e) => &e.attrs,
            Expr::Repeat(e) => &e.attrs,
            Expr::Return(e) => &e.attrs,
            Expr::Struct(e) => &e.attrs,
            Expr::Try(e) => &e.attrs,
            Expr::TryBlock(e) => &e.attrs,
            Expr::Tuple(e) => &e.attrs,
            Expr::Unary(e) => &e.attrs,
            Expr::Unsafe(e) => &e.attrs,
            Expr::While(e) => &e.attrs,
            Expr::Yield(e) => &e.attrs,
            _ => &[],
        };
        self.with_test_scope(attrs, |this| visit::visit_expr(this, node));
    }

    fn visit_attribute(&mut self, node: &'ast Attribute) {
        // Serde path attributes (`#[serde(with = "crate::...")]`, `skip_serializing_if`, etc.)
        // expand into real Rust path references during `#[derive(Serialize, Deserialize)]`.
        // Other attributes (`#[doc = "..."]`, `#[path = "..."]`) are metadata, not references.
        if !node.path().is_ident("serde") {
            return;
        }
        let Ok(nested) = node
            .parse_args_with(syn::punctuated::Punctuated::<Meta, syn::Token![,]>::parse_terminated)
        else {
            return;
        };
        for item in &nested {
            let Meta::NameValue(nv) = item else {
                continue;
            };
            let is_path_key = nv.path.is_ident("with")
                || nv.path.is_ident("serialize_with")
                || nv.path.is_ident("deserialize_with")
                || nv.path.is_ident("skip_serializing_if")
                || nv.path.is_ident("default")
                || nv.path.is_ident("from")
                || nv.path.is_ident("try_from")
                || nv.path.is_ident("into");
            if !is_path_key {
                continue;
            }
            if let Expr::Lit(expr_lit) = &nv.value {
                if let syn::Lit::Str(lit) = &expr_lit.lit {
                    if let Ok(path) = syn::parse_str::<syn::Path>(&lit.value()) {
                        self.visit_path(&path);
                    }
                }
            }
        }
    }

    fn visit_path(&mut self, node: &'ast syn::Path) {
        let segs: Vec<String> = node
            .segments
            .iter()
            .map(|seg| strip_raw_prefix(&seg.ident.to_string()).to_string())
            .collect();
        self.record_path_segments(&segs);
        visit::visit_path(self, node);
    }

    fn visit_macro(&mut self, node: &'ast Macro) {
        self.visit_path(&node.path);
        self.scan_token_stream(node.tokens.clone());
    }
}

fn through_aliases(path: &str, aliases: &BTreeMap<String, String>) -> String {
    let mut current = path.to_string();
    let mut seen = BTreeSet::new();
    let mut used_keys = BTreeSet::new();
    while seen.insert(current.clone()) {
        let parts: Vec<&str> = current.split("::").collect();
        let mut rewritten = None;
        for cut in (1..=parts.len()).rev() {
            let head = parts[..cut].join("::");
            if used_keys.contains(&head) {
                continue;
            }
            if let Some(target) = aliases.get(&head) {
                let tail = &parts[cut..];
                used_keys.insert(head);
                rewritten = Some(if tail.is_empty() {
                    target.clone()
                } else {
                    format!("{target}::{}", tail.join("::"))
                });
                break;
            }
        }
        if let Some(next) = rewritten {
            current = next;
        } else {
            break;
        }
    }
    current
}

fn scan_modgraph(mg: &ModGraph) -> Result<Vec<EdgeRecord>, String> {
    let mods: BTreeSet<String> = mg
        .files
        .values()
        .map(|entry| entry.module.clone())
        .collect();
    let crate_prefixes: BTreeMap<String, Vec<String>> = mg
        .crates
        .iter()
        .map(|(ident, prefix)| (ident.clone(), split_mod_path(prefix)))
        .collect();

    let mut records = Vec::new();
    let mut aliases = BTreeMap::new();

    for (file_path, entry) in &mg.files {
        let source = fs::read_to_string(file_path)
            .map_err(|err| format!("failed to read {file_path}: {err}"))?;
        let parsed = syn::parse_file(&source)
            .map_err(|err| format!("failed to parse Rust file {file_path}: {err}"))?;

        let file_mod = split_mod_path(&entry.module);
        let crate_root = entry
            .crate_name
            .as_deref()
            .and_then(|name| crate_prefixes.get(name))
            .cloned()
            .unwrap_or_default();
        let file_in_test = entry.test || attrs_are_cfg_test(&parsed.attrs);

        let mut scanner =
            FileScanner::new(&mods, &crate_prefixes, crate_root, file_mod, file_in_test);
        scanner.visit_file(&parsed);
        aliases.extend(scanner.aliases);
        for (path, test) in scanner.found {
            records.push(EdgeRecord {
                file: file_path.clone(),
                from: entry.module.clone(),
                test,
                path,
            });
        }
    }

    for record in &mut records {
        record.path = through_aliases(&record.path, &aliases);
    }
    records.sort();
    records.dedup();
    Ok(records)
}

fn run(modgraph_path: &Path, out_path: &Path) -> Result<usize, String> {
    let raw = fs::read_to_string(modgraph_path)
        .map_err(|err| format!("failed to read {}: {err}", modgraph_path.display()))?;
    let mg: ModGraph = serde_json::from_str(&raw)
        .map_err(|err| format!("failed to parse {}: {err}", modgraph_path.display()))?;
    let records = scan_modgraph(&mg)?;
    let count = records.len();
    let json = serde_json::to_string(&records)
        .map_err(|err| format!("failed to serialize edges: {err}"))?;
    fs::write(out_path, json)
        .map_err(|err| format!("failed to write {}: {err}", out_path.display()))?;
    Ok(count)
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().collect();
    if args.len() != 3 {
        eprintln!("usage: chariox-kernel-crate-split-edges <modgraph.json> <out.json>");
        return ExitCode::from(2);
    }
    match run(Path::new(&args[1]), Path::new(&args[2])) {
        Ok(count) => {
            println!("{count} refs");
            ExitCode::SUCCESS
        }
        Err(err) => {
            eprintln!("chariox-kernel-crate-split-edges: {err}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TempDirGuard(std::path::PathBuf);
    impl Drop for TempDirGuard {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn scan_inline(
        files: &[(&str, &str, bool, Option<&str>, &str)],
        crates: &[(&str, &str)],
    ) -> Vec<(String, String, bool)> {
        use std::sync::atomic::{AtomicU64, Ordering};
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let seq = COUNTER.fetch_add(1, Ordering::Relaxed);
        let guard = TempDirGuard(std::env::temp_dir().join(format!(
            "chariox-syn-edges-test-{}-{seq}",
            std::process::id(),
        )));
        let dir = &guard.0;
        fs::create_dir_all(dir).unwrap();
        let mut mg_files = BTreeMap::new();
        for (rel, module, test, crate_name, content) in files {
            let full = dir.join(rel);
            if let Some(parent) = full.parent() {
                fs::create_dir_all(parent).unwrap();
            }
            fs::write(&full, content).unwrap();
            mg_files.insert(
                full.display().to_string(),
                FileEntry {
                    module: (*module).to_string(),
                    test: *test,
                    crate_name: crate_name.map(ToString::to_string),
                },
            );
        }
        let mg = ModGraph {
            files: mg_files,
            crates: crates
                .iter()
                .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
                .collect(),
        };
        let records = scan_modgraph(&mg).unwrap();
        records
            .into_iter()
            .map(|r| (r.from, r.path, r.test))
            .collect()
    }

    #[test]
    fn const_generic_comparison_in_cfg_test_field_keeps_test_scope() {
        let edges = scan_inline(
            &[(
                "app.rs",
                "app",
                false,
                Some("chariox_kernel"),
                r#"
                pub struct Holder<const OK: bool, T>(std::marker::PhantomData<T>);
                pub struct App {
                    #[cfg(test)]
                    pub(crate) probe: Holder<{ 2 > 1 }, crate::test_support::Probe>,
                    pub slices: crate::slice::SliceStore,
                }
                "#,
            )],
            &[("chariox_kernel", "")],
        );
        assert!(edges.contains(&("app".into(), "test_support::Probe".into(), true)));
        assert!(!edges.contains(&("app".into(), "test_support::Probe".into(), false)));
        assert!(edges.contains(&("app".into(), "slice::SliceStore".into(), false)));
        assert!(!edges.contains(&("app".into(), "slice::SliceStore".into(), true)));
    }

    #[test]
    fn strings_and_nested_comments_do_not_emit_edges() {
        let edges = scan_inline(
            &[(
                "app.rs",
                "app",
                false,
                Some("chariox_kernel"),
                r####"
                /* outer /* nested */ use crate::fake::Commented; crate::fake::Path; */
                pub const S: &str = r#"use crate::fake::Raw; crate::fake::RawPath;"#;
                pub fn run() {
                    let _ = "crate::fake::Lit";
                    crate::real::go();
                }
                "####,
            )],
            &[("chariox_kernel", "")],
        );
        assert_eq!(edges, vec![("app".into(), "real::go".into(), false)]);
    }

    #[test]
    fn cfg_not_test_stays_production_while_cfg_all_variants_are_test() {
        let edges = scan_inline(
            &[(
                "app.rs",
                "app",
                false,
                Some("chariox_kernel"),
                r#"
                #[cfg(not(test))]
                pub fn prod() { crate::prod::run(); }
                #[cfg(all(unix, test))]
                pub fn test_unix_first() { crate::test_support::a(); }
                #[cfg(all(test, unix))]
                pub fn test_first() { crate::test_support::b(); }
                #[cfg(all(feature = "foo", not(target_os = "windows"), test))]
                pub fn test_after_name_value() { crate::test_support::c(); }
                "#,
            )],
            &[("chariox_kernel", "")],
        );
        assert!(edges.contains(&("app".into(), "prod::run".into(), false)));
        for name in ["test_support::a", "test_support::b", "test_support::c"] {
            assert!(edges.contains(&("app".into(), name.into(), true)));
            assert!(!edges.contains(&("app".into(), name.into(), false)));
        }
    }

    #[test]
    fn serde_path_attributes_are_captured_while_doc_attributes_are_ignored() {
        let edges = scan_inline(
            &[(
                "types.rs",
                "local::api::types",
                false,
                Some("chariox_kernel"),
                r#"
                #[doc = "see crate::fake::DocOnly"]
                pub struct Wire {
                    #[serde(default = "crate::session::default_flag", skip_serializing_if = "crate::session::is_false")]
                    pub flag: bool,
                    #[cfg(test)]
                    #[serde(with = "crate::test_support::wire")]
                    pub probe: u8,
                }
                "#,
            )],
            &[("chariox_kernel", "")],
        );
        assert!(edges.contains(&(
            "local::api::types".into(),
            "session::default_flag".into(),
            false
        )));
        assert!(edges.contains(&(
            "local::api::types".into(),
            "session::is_false".into(),
            false
        )));
        assert!(edges.contains(&(
            "local::api::types".into(),
            "test_support::wire".into(),
            true
        )));
        assert!(!edges.iter().any(|(_, path, _)| path.starts_with("fake::")));
    }

    #[test]
    fn macro_grouped_use_trees_are_expanded() {
        let edges = scan_inline(
            &[(
                "app.rs",
                "app",
                false,
                Some("chariox_kernel"),
                r#"
                macro_rules! wrap { ($($t:tt)*) => { $($t)* }; }
                wrap! {
                    use crate::{foo::A, bar::B};
                    use crate::baz::{C, D};
                }
                "#,
            )],
            &[("chariox_kernel", "")],
        );
        for expected in ["foo::A", "bar::B", "baz::C", "baz::D"] {
            assert!(
                edges.contains(&("app".into(), expected.into(), false)),
                "missing macro use edge {expected} in {edges:?}"
            );
        }
    }

    #[test]
    fn prefix_expanding_and_mutual_aliases_terminate() {
        let mut aliases = BTreeMap::new();
        aliases.insert("foo".to_string(), "foo::stub".to_string());
        aliases.insert("a".to_string(), "b::x".to_string());
        aliases.insert("b".to_string(), "a::y".to_string());

        assert_eq!(through_aliases("foo::Item", &aliases), "foo::stub::Item");
        assert_eq!(through_aliases("a::Item", &aliases), "a::y::x::Item");

        let edges = scan_inline(
            &[(
                "lib.rs",
                "",
                false,
                Some("chariox_kernel"),
                r#"
                pub use chariox_kernel::foo::stub as foo;
                pub fn run() { crate::foo::Item::go(); }
                "#,
            )],
            &[("chariox_kernel", "")],
        );
        assert!(edges.contains(&("".into(), "foo::Item::go".into(), false)));
    }
}
