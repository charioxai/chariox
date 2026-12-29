// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Generates a compact static shape table for `LocalDaemonRequest` directly from
//! the Rust request definitions so decode diagnostics can report exact nested
//! paths through internally-tagged enums and emit one valid read-first example
//! for every request without maintaining a second hand-written list.

use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::env;
use std::fs;
use std::path::{Path, PathBuf};

use syn::{Attribute, Expr, Fields, GenericArgument, Item, Lit, PathArguments, Type, UseTree};

#[derive(Clone, Debug, Default)]
struct SerdeContainer {
    rename_all: Option<String>,
    rename_all_fields: Option<String>,
    tag: Option<String>,
    content: Option<String>,
    untagged: bool,
    deny_unknown: bool,
    transparent: bool,
    default_all: bool,
}

#[derive(Clone, Debug, Default)]
struct SerdeMember {
    rename: Option<String>,
    rename_all: Option<String>,
    aliases: Vec<String>,
    default: bool,
    flatten: bool,
    skip: bool,
    other: bool,
    deny_unknown: bool,
}

#[derive(Clone, Debug)]
struct RawField {
    wire_name: String,
    aliases: Vec<String>,
    ty: RawTy,
    optional: bool,
    flatten: bool,
}

#[derive(Clone, Debug)]
enum RawVariantKind {
    Unit,
    Newtype(RawTy),
    Tuple(Vec<RawTy>),
    Struct(Vec<RawField>, bool),
}

#[derive(Clone, Debug)]
struct RawVariant {
    wire_name: String,
    aliases: Vec<String>,
    kind: RawVariantKind,
    is_other: bool,
}

#[derive(Clone, Debug)]
enum RawItemKind {
    Struct {
        fields: Vec<RawField>,
        deny_unknown: bool,
        unit: bool,
        newtype: Option<RawTy>,
        tuple: Option<Vec<RawTy>>,
    },
    Enum {
        container: SerdeContainer,
        variants: Vec<RawVariant>,
    },
    Alias(RawTy),
}

#[derive(Clone, Debug)]
struct RawItem {
    full_path: String,
    module_path: String,
    crate_name: String,
    file: PathBuf,
    imports: HashMap<String, String>,
    kind: RawItemKind,
}

#[derive(Clone, Debug)]
enum RawTy {
    String,
    Bool,
    Int,
    Float,
    Null,
    Array(Box<RawTy>),
    Map,
    Any,
    Option(Box<RawTy>),
    Named(String),
}

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let roots = [
        ("crate", manifest_dir.join("src")),
        ("chariox_relay", manifest_dir.join("../../relay/src")),
        (
            "chariox_event_protocol",
            manifest_dir.join("../../../packages/event-protocol/src"),
        ),
        (
            "chariox_device_interface",
            manifest_dir.join("../../../packages/device-interface/src"),
        ),
        (
            "chariox_app_runtime",
            manifest_dir.join("../../../packages/app-runtime/src"),
        ),
        (
            "chariox_app_package",
            manifest_dir.join("../../../packages/app-package/src"),
        ),
    ];

    let mut items_by_full: BTreeMap<String, RawItem> = BTreeMap::new();
    let mut by_short: HashMap<String, Vec<String>> = HashMap::new();

    for (crate_name, root) in &roots {
        if !root.exists() {
            continue;
        }
        let mut files = Vec::new();
        collect_rs_files(root, &mut files);
        files.sort();
        for file in files {
            let Ok(source) = fs::read_to_string(&file) else {
                continue;
            };
            if !source.contains("Deserialize") && !source.contains("type ") {
                continue;
            }
            let Ok(parsed) = syn::parse_file(&source) else {
                continue;
            };
            let module_path = module_path_for(crate_name, root, &file);
            let imports = collect_imports(&parsed.items, crate_name, &module_path);
            collect_items(
                &parsed.items,
                crate_name,
                &module_path,
                &file,
                &imports,
                &mut items_by_full,
                &mut by_short,
            );
        }
    }

    let root_key = "crate::local::api::types::request::LocalDaemonRequest";
    assert!(
        items_by_full.contains_key(root_key),
        "LocalDaemonRequest not found at {root_key}"
    );

    // Reachability BFS from LocalDaemonRequest so response-only types are omitted.
    let mut resolver = Resolver {
        items: &items_by_full,
        by_short: &by_short,
        type_ids: HashMap::new(),
        ordered: Vec::new(),
        queue: VecDeque::new(),
        used_files: BTreeSet::new(),
    };
    resolver.enqueue(root_key);

    let mut emitted_types: Vec<EmittedType> = Vec::new();
    let mut emitted_fields: Vec<EmittedField> = Vec::new();
    let mut emitted_variants: Vec<EmittedVariant> = Vec::new();
    let mut emitted_tuples: Vec<EmittedTy> = Vec::new();
    let mut emitted_aliases: Vec<String> = Vec::new();

    while let Some(full) = resolver.queue.pop_front() {
        let item = items_by_full
            .get(&full)
            .expect("queued item exists")
            .clone();
        resolver.used_files.insert(item.file.clone());
        let mut resolve_ty = |raw: &RawTy| -> (EmittedTy, bool) { resolver.resolve(raw, &item, 0) };

        let emitted = match &item.kind {
            RawItemKind::Struct {
                fields,
                deny_unknown,
                unit,
                newtype,
                tuple,
            } => {
                if *unit {
                    EmittedType::UnitStruct
                } else if let Some(inner) = newtype {
                    let (ty, _) = resolve_ty(inner);
                    EmittedType::NewtypeStruct(ty)
                } else if let Some(elems) = tuple {
                    let start = u16::try_from(emitted_tuples.len()).expect("tuples u16");
                    for elem in elems {
                        let (ty, _) = resolve_ty(elem);
                        emitted_tuples.push(ty);
                    }
                    EmittedType::TupleStruct {
                        start,
                        len: u16::try_from(elems.len()).expect("tuple len u16"),
                    }
                } else {
                    let (start, len) = emit_fields(
                        fields,
                        &mut resolve_ty,
                        &mut emitted_fields,
                        &mut emitted_aliases,
                    );
                    EmittedType::Struct {
                        fields_start: start,
                        fields_len: len,
                        deny_unknown: *deny_unknown,
                    }
                }
            }
            RawItemKind::Enum {
                container,
                variants,
            } => {
                let start = u16::try_from(emitted_variants.len()).expect("variants u16");
                for variant in variants {
                    let alias_start = u16::try_from(emitted_aliases.len()).expect("aliases u16");
                    for alias in &variant.aliases {
                        emitted_aliases.push(alias.clone());
                    }
                    let alias_len = u8::try_from(variant.aliases.len()).expect("alias len u8");
                    let kind = match &variant.kind {
                        RawVariantKind::Unit => EmittedVariantKind::Unit,
                        RawVariantKind::Newtype(inner) => {
                            let (ty, _) = resolve_ty(inner);
                            EmittedVariantKind::Newtype(ty)
                        }
                        RawVariantKind::Tuple(elems) => {
                            let t_start = u16::try_from(emitted_tuples.len()).expect("tuples u16");
                            for elem in elems {
                                let (ty, _) = resolve_ty(elem);
                                emitted_tuples.push(ty);
                            }
                            EmittedVariantKind::Tuple {
                                start: t_start,
                                len: u16::try_from(elems.len()).expect("tuple len u16"),
                            }
                        }
                        RawVariantKind::Struct(fields, deny_unknown) => {
                            let (f_start, f_len) = emit_fields(
                                fields,
                                &mut resolve_ty,
                                &mut emitted_fields,
                                &mut emitted_aliases,
                            );
                            EmittedVariantKind::Struct {
                                fields_start: f_start,
                                fields_len: f_len,
                                deny_unknown: *deny_unknown || container.deny_unknown,
                            }
                        }
                    };
                    emitted_variants.push(EmittedVariant {
                        wire_name: variant.wire_name.clone(),
                        aliases_start: alias_start,
                        aliases_len: alias_len,
                        kind,
                        is_other: variant.is_other,
                    });
                }
                let len = u16::try_from(variants.len()).expect("variants len u16");
                if container.untagged {
                    EmittedType::UntaggedEnum {
                        variants_start: start,
                        variants_len: len,
                    }
                } else if let Some(tag) = &container.tag {
                    if let Some(content) = &container.content {
                        EmittedType::AdjacentEnum {
                            tag: tag.clone(),
                            content: content.clone(),
                            variants_start: start,
                            variants_len: len,
                        }
                    } else {
                        EmittedType::InternEnum {
                            tag: tag.clone(),
                            variants_start: start,
                            variants_len: len,
                            deny_unknown: container.deny_unknown,
                        }
                    }
                } else {
                    EmittedType::ExternEnum {
                        variants_start: start,
                        variants_len: len,
                    }
                }
            }
            RawItemKind::Alias(inner) => {
                let (ty, _) = resolve_ty(inner);
                EmittedType::NewtypeStruct(ty)
            }
        };
        emitted_types.push(emitted);
    }

    for file in &resolver.used_files {
        println!("cargo:rerun-if-changed={}", file.display());
    }

    let mut out = String::with_capacity(64 * 1024);
    out.push_str("// @generated by apps/kernel/base/build.rs\n");
    out.push_str("static ALIASES: &[&str] = &[\n");
    for alias in &emitted_aliases {
        out.push_str(&format!("    {alias:?},\n"));
    }
    out.push_str("];\n\n");

    out.push_str("static TUPLE_ITEMS: &[FieldTy] = &[\n");
    for ty in &emitted_tuples {
        out.push_str(&format!("    {},\n", fmt_ty(*ty)));
    }
    out.push_str("];\n\n");

    out.push_str("static FIELDS: &[FieldDef] = &[\n");
    for field in &emitted_fields {
        out.push_str(&format!(
            "    FieldDef {{ name: {:?}, aliases_start: {}, aliases_len: {}, ty: {}, optional: {}, flatten: {} }},\n",
            field.name,
            field.aliases_start,
            field.aliases_len,
            fmt_ty(field.ty),
            field.optional,
            field.flatten,
        ));
    }
    out.push_str("];\n\n");

    out.push_str("static VARIANTS: &[VariantDef] = &[\n");
    for variant in &emitted_variants {
        let kind = match variant.kind {
            EmittedVariantKind::Unit => "VariantKind::Unit".to_string(),
            EmittedVariantKind::Newtype(ty) => format!("VariantKind::Newtype({})", fmt_ty(ty)),
            EmittedVariantKind::Tuple { start, len } => {
                format!("VariantKind::Tuple {{ start: {start}, len: {len} }}")
            }
            EmittedVariantKind::Struct {
                fields_start,
                fields_len,
                deny_unknown,
            } => format!(
                "VariantKind::Struct {{ fields_start: {fields_start}, fields_len: {fields_len}, deny_unknown: {deny_unknown} }}"
            ),
        };
        out.push_str(&format!(
            "    VariantDef {{ wire_name: {:?}, aliases_start: {}, aliases_len: {}, kind: {}, is_other: {} }},\n",
            variant.wire_name, variant.aliases_start, variant.aliases_len, kind, variant.is_other
        ));
    }
    out.push_str("];\n\n");

    out.push_str("static TYPES: &[TypeDef] = &[\n");
    for ty in &emitted_types {
        match ty {
            EmittedType::UnitStruct => out.push_str("    TypeDef::UnitStruct,\n"),
            EmittedType::NewtypeStruct(inner) => {
                out.push_str(&format!(
                    "    TypeDef::NewtypeStruct({}),\n",
                    fmt_ty(*inner)
                ));
            }
            EmittedType::TupleStruct { start, len } => {
                out.push_str(&format!(
                    "    TypeDef::TupleStruct {{ start: {start}, len: {len} }},\n"
                ));
            }
            EmittedType::Struct {
                fields_start,
                fields_len,
                deny_unknown,
            } => {
                out.push_str(&format!(
                    "    TypeDef::Struct {{ fields_start: {fields_start}, fields_len: {fields_len}, deny_unknown: {deny_unknown} }},\n"
                ));
            }
            EmittedType::ExternEnum {
                variants_start,
                variants_len,
            } => {
                out.push_str(&format!(
                    "    TypeDef::ExternEnum {{ variants_start: {variants_start}, variants_len: {variants_len} }},\n"
                ));
            }
            EmittedType::InternEnum {
                tag,
                variants_start,
                variants_len,
                deny_unknown,
            } => {
                out.push_str(&format!(
                    "    TypeDef::InternEnum {{ tag: {tag:?}, variants_start: {variants_start}, variants_len: {variants_len}, deny_unknown: {deny_unknown} }},\n"
                ));
            }
            EmittedType::AdjacentEnum {
                tag,
                content,
                variants_start,
                variants_len,
            } => {
                out.push_str(&format!(
                    "    TypeDef::AdjacentEnum {{ tag: {tag:?}, content: {content:?}, variants_start: {variants_start}, variants_len: {variants_len} }},\n"
                ));
            }
            EmittedType::UntaggedEnum {
                variants_start,
                variants_len,
            } => {
                out.push_str(&format!(
                    "    TypeDef::UntaggedEnum {{ variants_start: {variants_start}, variants_len: {variants_len} }},\n"
                ));
            }
        }
    }
    out.push_str("];\n");

    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR"));
    fs::write(out_dir.join("request_shapes.rs"), out).expect("write request_shapes.rs");
}

#[derive(Clone, Copy)]
enum EmittedTy {
    String,
    Bool,
    Int,
    Float,
    Null,
    Array,
    Map,
    Any,
    Named(u16),
}

struct EmittedField {
    name: String,
    aliases_start: u16,
    aliases_len: u8,
    ty: EmittedTy,
    optional: bool,
    flatten: bool,
}

enum EmittedVariantKind {
    Unit,
    Newtype(EmittedTy),
    Tuple {
        start: u16,
        len: u16,
    },
    Struct {
        fields_start: u16,
        fields_len: u16,
        deny_unknown: bool,
    },
}

struct EmittedVariant {
    wire_name: String,
    aliases_start: u16,
    aliases_len: u8,
    kind: EmittedVariantKind,
    is_other: bool,
}

enum EmittedType {
    UnitStruct,
    NewtypeStruct(EmittedTy),
    TupleStruct {
        start: u16,
        len: u16,
    },
    Struct {
        fields_start: u16,
        fields_len: u16,
        deny_unknown: bool,
    },
    ExternEnum {
        variants_start: u16,
        variants_len: u16,
    },
    InternEnum {
        tag: String,
        variants_start: u16,
        variants_len: u16,
        deny_unknown: bool,
    },
    AdjacentEnum {
        tag: String,
        content: String,
        variants_start: u16,
        variants_len: u16,
    },
    UntaggedEnum {
        variants_start: u16,
        variants_len: u16,
    },
}

fn fmt_ty(ty: EmittedTy) -> String {
    match ty {
        EmittedTy::String => "FieldTy::String".into(),
        EmittedTy::Bool => "FieldTy::Bool".into(),
        EmittedTy::Int => "FieldTy::Int".into(),
        EmittedTy::Float => "FieldTy::Float".into(),
        EmittedTy::Null => "FieldTy::Null".into(),
        EmittedTy::Array => "FieldTy::Array".into(),
        EmittedTy::Map => "FieldTy::Map".into(),
        EmittedTy::Any => "FieldTy::Any".into(),
        EmittedTy::Named(id) => format!("FieldTy::Named({id})"),
    }
}

fn emit_fields(
    fields: &[RawField],
    resolve_ty: &mut impl FnMut(&RawTy) -> (EmittedTy, bool),
    emitted_fields: &mut Vec<EmittedField>,
    emitted_aliases: &mut Vec<String>,
) -> (u16, u16) {
    let start = u16::try_from(emitted_fields.len()).expect("fields u16");
    for field in fields {
        let alias_start = u16::try_from(emitted_aliases.len()).expect("aliases u16");
        for alias in &field.aliases {
            emitted_aliases.push(alias.clone());
        }
        let alias_len = u8::try_from(field.aliases.len()).expect("alias len u8");
        let (ty, is_opt) = resolve_ty(&field.ty);
        emitted_fields.push(EmittedField {
            name: field.wire_name.clone(),
            aliases_start: alias_start,
            aliases_len: alias_len,
            ty,
            optional: field.optional || is_opt,
            flatten: field.flatten,
        });
    }
    (start, u16::try_from(fields.len()).expect("fields len u16"))
}

struct Resolver<'a> {
    items: &'a BTreeMap<String, RawItem>,
    by_short: &'a HashMap<String, Vec<String>>,
    type_ids: HashMap<String, u16>,
    ordered: Vec<String>,
    queue: VecDeque<String>,
    used_files: BTreeSet<PathBuf>,
}

impl Resolver<'_> {
    fn enqueue(&mut self, full: &str) -> u16 {
        if let Some(&id) = self.type_ids.get(full) {
            return id;
        }
        let id = u16::try_from(self.ordered.len()).expect("request schema fits in u16");
        self.type_ids.insert(full.to_string(), id);
        self.ordered.push(full.to_string());
        self.queue.push_back(full.to_string());
        id
    }

    fn resolve(&mut self, raw: &RawTy, ctx: &RawItem, depth: u8) -> (EmittedTy, bool) {
        if depth > 8 {
            return (EmittedTy::Any, false);
        }
        match raw {
            RawTy::String => (EmittedTy::String, false),
            RawTy::Bool => (EmittedTy::Bool, false),
            RawTy::Int => (EmittedTy::Int, false),
            RawTy::Float => (EmittedTy::Float, false),
            RawTy::Null => (EmittedTy::Null, false),
            RawTy::Array(_) => (EmittedTy::Array, false),
            RawTy::Map => (EmittedTy::Map, false),
            RawTy::Any => (EmittedTy::Any, false),
            RawTy::Option(inner) => {
                let (ty, _) = self.resolve(inner, ctx, depth + 1);
                (ty, true)
            }
            RawTy::Named(path) => {
                let Some(resolved_full) = resolve_item_path(path, ctx, self.items, self.by_short)
                else {
                    return (EmittedTy::Any, false);
                };
                if let Some(target) = self.items.get(&resolved_full) {
                    if let RawItemKind::Alias(aliased) = &target.kind {
                        self.used_files.insert(target.file.clone());
                        return self.resolve(aliased, target, depth + 1);
                    }
                }
                let id = self.enqueue(&resolved_full);
                (EmittedTy::Named(id), false)
            }
        }
    }
}

fn resolve_item_path(
    raw: &str,
    ctx: &RawItem,
    items: &BTreeMap<String, RawItem>,
    by_short: &HashMap<String, Vec<String>>,
) -> Option<String> {
    let cleaned = raw.trim_start_matches("::");
    let short = cleaned.rsplit("::").next().unwrap_or(cleaned);

    // 1. Direct normalized path lookup (`crate::...`, `super::...`, `self::...`).
    if let Some(direct) = normalize_path(cleaned, &ctx.crate_name, &ctx.module_path) {
        if items.contains_key(&direct) {
            return Some(direct);
        }
    }

    // 2. Explicit `use` import in the same file.
    if let Some(imported) = ctx.imports.get(short) {
        if items.contains_key(imported) {
            return Some(imported.clone());
        }
        // Check suffix match when the imported item was re-exported from a parent module.
        if let Some(found) = match_candidates(imported, short, by_short) {
            return Some(found);
        }
    }

    let candidates = by_short.get(short)?;

    // 3. Qualified suffix match (e.g. `crate::skill::v2::SkillsV2Request` or `calls::CallPolicy`).
    if cleaned.contains("::") {
        let suffix = format!("::{cleaned}");
        if let Some(found) = candidates.iter().find(|c| c.ends_with(&suffix)) {
            return Some(found.clone());
        }
        // Re-exported through a parent module: match parent module prefix + short ident.
        let mut parts: Vec<&str> = cleaned.split("::").collect();
        parts.pop();
        let parent_hint = parts.join("::");
        if let Some(found) = candidates.iter().find(|c| {
            c.rsplit("::").next() == Some(short) && c.contains(&format!("{parent_hint}::"))
        }) {
            return Some(found.clone());
        }
    }

    // 4. Same module.
    let same_mod = format!("{}::{short}", ctx.module_path);
    if items.contains_key(&same_mod) {
        return Some(same_mod);
    }

    // 5. Sibling under `crate::local::api::types::*` (re-exported via `use super::*;`).
    if ctx.module_path.starts_with("crate::local::api::types") {
        let api_matches: Vec<&String> = candidates
            .iter()
            .filter(|c| c.starts_with("crate::local::api::types"))
            .collect();
        if api_matches.len() == 1 {
            return Some(api_matches[0].clone());
        }
    }

    // 6. Unique match within same crate, then globally.
    let crate_prefix = format!("{}::", ctx.crate_name);
    let in_crate: Vec<&String> = candidates
        .iter()
        .filter(|c| c.starts_with(&crate_prefix))
        .collect();
    if in_crate.len() == 1 {
        return Some(in_crate[0].clone());
    }
    if candidates.len() == 1 {
        return Some(candidates[0].clone());
    }
    // Prefer a match sharing the longest module prefix with `ctx.module_path`.
    candidates
        .iter()
        .max_by_key(|c| common_prefix_segments(&ctx.module_path, c))
        .cloned()
}

fn match_candidates(
    imported: &str,
    short: &str,
    by_short: &HashMap<String, Vec<String>>,
) -> Option<String> {
    let candidates = by_short.get(short)?;
    let prefix = imported.rsplit_once("::").map(|(p, _)| p).unwrap_or("");
    candidates.iter().find(|c| c.starts_with(prefix)).cloned()
}

fn common_prefix_segments(a: &str, b: &str) -> usize {
    a.split("::")
        .zip(b.split("::"))
        .take_while(|(x, y)| x == y)
        .count()
}

fn normalize_path(path: &str, crate_name: &str, module_path: &str) -> Option<String> {
    if let Some(rest) = path.strip_prefix("crate::") {
        return Some(format!("{crate_name}::{rest}"));
    }
    if let Some(rest) = path.strip_prefix("self::") {
        return Some(format!("{module_path}::{rest}"));
    }
    if path.starts_with("super::") {
        let mut parts: Vec<&str> = module_path.split("::").collect();
        let mut rem = path;
        while let Some(next) = rem.strip_prefix("super::") {
            parts.pop();
            rem = next;
        }
        if parts.is_empty() {
            return None;
        }
        return Some(format!("{}::{rem}", parts.join("::")));
    }
    if path.contains("::") {
        return Some(path.to_string());
    }
    None
}

fn collect_rs_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if path.is_dir() {
            if name == "tests" || name == "target" {
                continue;
            }
            collect_rs_files(&path, out);
        } else if name.ends_with(".rs")
            && name != "tests.rs"
            && !name.ends_with("_tests.rs")
            && !name.ends_with("_test.rs")
        {
            out.push(path);
        }
    }
}

fn module_path_for(crate_name: &str, root: &Path, file: &Path) -> String {
    let rel = file.strip_prefix(root).unwrap_or(file);
    let mut parts = vec![crate_name.to_string()];
    for comp in rel.components() {
        let s = comp.as_os_str().to_string_lossy();
        let s = s.strip_suffix(".rs").unwrap_or(&s);
        if s == "mod" || s == "lib" || s == "main" {
            continue;
        }
        parts.push(s.to_string());
    }
    parts.join("::")
}

fn collect_imports(items: &[Item], crate_name: &str, module_path: &str) -> HashMap<String, String> {
    let mut out = HashMap::new();
    for item in items {
        if let Item::Use(item_use) = item {
            if is_cfg_test(&item_use.attrs) {
                continue;
            }
            flatten_use_tree(&item_use.tree, "", crate_name, module_path, &mut out);
        }
    }
    out
}

fn flatten_use_tree(
    tree: &UseTree,
    prefix: &str,
    crate_name: &str,
    module_path: &str,
    out: &mut HashMap<String, String>,
) {
    match tree {
        UseTree::Path(p) => {
            let next = if prefix.is_empty() {
                p.ident.to_string()
            } else {
                format!("{prefix}::{}", p.ident)
            };
            flatten_use_tree(&p.tree, &next, crate_name, module_path, out);
        }
        UseTree::Name(n) => {
            let ident = n.ident.to_string();
            let raw = if prefix.is_empty() {
                ident.clone()
            } else {
                format!("{prefix}::{ident}")
            };
            if let Some(norm) = normalize_path(&raw, crate_name, module_path) {
                out.insert(ident, norm);
            }
        }
        UseTree::Rename(r) => {
            let raw = if prefix.is_empty() {
                r.ident.to_string()
            } else {
                format!("{prefix}::{}", r.ident)
            };
            if let Some(norm) = normalize_path(&raw, crate_name, module_path) {
                out.insert(r.rename.to_string(), norm);
            }
        }
        UseTree::Group(g) => {
            for item in &g.items {
                flatten_use_tree(item, prefix, crate_name, module_path, out);
            }
        }
        UseTree::Glob(_) => {}
    }
}

fn collect_items(
    items: &[Item],
    crate_name: &str,
    module_path: &str,
    file: &Path,
    imports: &HashMap<String, String>,
    out: &mut BTreeMap<String, RawItem>,
    by_short: &mut HashMap<String, Vec<String>>,
) {
    for item in items {
        match item {
            Item::Struct(s) if !is_cfg_test(&s.attrs) => {
                let container = parse_container_attrs(&s.attrs);
                let kind = match &s.fields {
                    Fields::Unit => RawItemKind::Struct {
                        fields: Vec::new(),
                        deny_unknown: container.deny_unknown,
                        unit: true,
                        newtype: None,
                        tuple: None,
                    },
                    Fields::Unnamed(unnamed) => {
                        let elems: Vec<RawTy> =
                            unnamed.unnamed.iter().map(|f| parse_type(&f.ty)).collect();
                        if elems.len() == 1 {
                            RawItemKind::Struct {
                                fields: Vec::new(),
                                deny_unknown: container.deny_unknown,
                                unit: false,
                                newtype: Some(elems[0].clone()),
                                tuple: None,
                            }
                        } else {
                            RawItemKind::Struct {
                                fields: Vec::new(),
                                deny_unknown: container.deny_unknown,
                                unit: false,
                                newtype: None,
                                tuple: Some(elems),
                            }
                        }
                    }
                    Fields::Named(named) => {
                        let fields = parse_named_fields(
                            named,
                            container.rename_all.as_deref(),
                            container.default_all,
                        );
                        if container.transparent && fields.len() == 1 {
                            RawItemKind::Struct {
                                fields: Vec::new(),
                                deny_unknown: container.deny_unknown,
                                unit: false,
                                newtype: Some(fields[0].ty.clone()),
                                tuple: None,
                            }
                        } else {
                            RawItemKind::Struct {
                                fields,
                                deny_unknown: container.deny_unknown,
                                unit: false,
                                newtype: None,
                                tuple: None,
                            }
                        }
                    }
                };
                let ctx = FileCtx {
                    crate_name,
                    module_path,
                    file,
                    imports,
                };
                register_item(&s.ident.to_string(), &ctx, kind, out, by_short);
            }
            Item::Enum(e) if !is_cfg_test(&e.attrs) => {
                let container = parse_container_attrs(&e.attrs);
                let mut variants = Vec::new();
                for v in &e.variants {
                    let member = parse_member_attrs(&v.attrs);
                    if member.skip {
                        continue;
                    }
                    let wire_name = member.rename.unwrap_or_else(|| {
                        apply_rename_all(&v.ident.to_string(), container.rename_all.as_deref())
                    });
                    let kind = match &v.fields {
                        Fields::Unit => RawVariantKind::Unit,
                        Fields::Unnamed(unnamed) => {
                            let elems: Vec<RawTy> =
                                unnamed.unnamed.iter().map(|f| parse_type(&f.ty)).collect();
                            if elems.len() == 1 {
                                RawVariantKind::Newtype(elems[0].clone())
                            } else {
                                RawVariantKind::Tuple(elems)
                            }
                        }
                        Fields::Named(named) => {
                            let fields = parse_named_fields(
                                named,
                                member
                                    .rename_all
                                    .as_deref()
                                    .or(container.rename_all_fields.as_deref()),
                                false,
                            );
                            RawVariantKind::Struct(fields, member.deny_unknown)
                        }
                    };
                    variants.push(RawVariant {
                        wire_name,
                        aliases: member.aliases,
                        kind,
                        is_other: member.other,
                    });
                }
                let ctx = FileCtx {
                    crate_name,
                    module_path,
                    file,
                    imports,
                };
                register_item(
                    &e.ident.to_string(),
                    &ctx,
                    RawItemKind::Enum {
                        container,
                        variants,
                    },
                    out,
                    by_short,
                );
            }
            Item::Type(t) if !is_cfg_test(&t.attrs) => {
                let ctx = FileCtx {
                    crate_name,
                    module_path,
                    file,
                    imports,
                };
                register_item(
                    &t.ident.to_string(),
                    &ctx,
                    RawItemKind::Alias(parse_type(&t.ty)),
                    out,
                    by_short,
                );
            }
            Item::Mod(m) if !is_cfg_test(&m.attrs) => {
                if let Some((_, sub_items)) = &m.content {
                    let sub_mod = format!("{module_path}::{}", m.ident);
                    let mut sub_imports = imports.clone();
                    sub_imports.extend(collect_imports(sub_items, crate_name, &sub_mod));
                    collect_items(
                        sub_items,
                        crate_name,
                        &sub_mod,
                        file,
                        &sub_imports,
                        out,
                        by_short,
                    );
                }
            }
            _ => {}
        }
    }
}

struct FileCtx<'a> {
    crate_name: &'a str,
    module_path: &'a str,
    file: &'a Path,
    imports: &'a HashMap<String, String>,
}

fn register_item(
    short: &str,
    ctx: &FileCtx<'_>,
    kind: RawItemKind,
    out: &mut BTreeMap<String, RawItem>,
    by_short: &mut HashMap<String, Vec<String>>,
) {
    let full_path = format!("{}::{short}", ctx.module_path);
    if out.contains_key(&full_path) {
        return;
    }
    by_short
        .entry(short.to_string())
        .or_default()
        .push(full_path.clone());
    out.insert(
        full_path.clone(),
        RawItem {
            full_path,
            module_path: ctx.module_path.to_string(),
            crate_name: ctx.crate_name.to_string(),
            file: ctx.file.to_path_buf(),
            imports: ctx.imports.clone(),
            kind,
        },
    );
}

fn parse_named_fields(
    named: &syn::FieldsNamed,
    rename_all: Option<&str>,
    default_all: bool,
) -> Vec<RawField> {
    let mut fields = Vec::new();
    for f in &named.named {
        let member = parse_member_attrs(&f.attrs);
        if member.skip {
            continue;
        }
        let ident = f
            .ident
            .as_ref()
            .map(ToString::to_string)
            .unwrap_or_default();
        let ident = ident.strip_prefix("r#").unwrap_or(&ident);
        let wire_name = member
            .rename
            .unwrap_or_else(|| apply_rename_all(ident, rename_all));
        let ty = parse_type(&f.ty);
        let optional = default_all || member.default || matches!(ty, RawTy::Option(_));
        fields.push(RawField {
            wire_name,
            aliases: member.aliases,
            ty,
            optional,
            flatten: member.flatten,
        });
    }
    fields
}

fn parse_type(ty: &Type) -> RawTy {
    match ty {
        Type::Path(tp) => {
            let full = tp
                .path
                .segments
                .iter()
                .map(|s| s.ident.to_string())
                .collect::<Vec<_>>()
                .join("::");
            let Some(last) = tp.path.segments.last() else {
                return RawTy::Any;
            };
            let name = last.ident.to_string();
            match name.as_str() {
                "String" | "str" | "PathBuf" | "Path" | "Uuid" | "Url" | "IpAddr"
                | "SocketAddr" => RawTy::String,
                "bool" => RawTy::Bool,
                "u8" | "u16" | "u32" | "u64" | "u128" | "usize" | "i8" | "i16" | "i32" | "i64"
                | "i128" | "isize" | "NonZeroU8" | "NonZeroU16" | "NonZeroU32" | "NonZeroU64"
                | "NonZeroUsize" => RawTy::Int,
                "f32" | "f64" => RawTy::Float,
                "Value" => RawTy::Any,
                "Option" => {
                    let inner = first_generic_type(&last.arguments).unwrap_or(RawTy::Any);
                    RawTy::Option(Box::new(inner))
                }
                "Box" | "Arc" | "Rc" | "Cow" => {
                    first_generic_type(&last.arguments).unwrap_or(RawTy::Any)
                }
                "Vec" | "VecDeque" | "BTreeSet" | "HashSet" => {
                    let inner = first_generic_type(&last.arguments).unwrap_or(RawTy::Any);
                    RawTy::Array(Box::new(inner))
                }
                "BTreeMap" | "HashMap" | "Map" => RawTy::Map,
                _ => RawTy::Named(full),
            }
        }
        Type::Tuple(t) if t.elems.is_empty() => RawTy::Null,
        Type::Array(a) => RawTy::Array(Box::new(parse_type(&a.elem))),
        Type::Slice(s) => RawTy::Array(Box::new(parse_type(&s.elem))),
        Type::Reference(r) => parse_type(&r.elem),
        Type::Group(g) => parse_type(&g.elem),
        Type::Paren(p) => parse_type(&p.elem),
        _ => RawTy::Any,
    }
}

fn first_generic_type(args: &PathArguments) -> Option<RawTy> {
    let PathArguments::AngleBracketed(ab) = args else {
        return None;
    };
    ab.args.iter().find_map(|arg| match arg {
        GenericArgument::Type(t) => Some(parse_type(t)),
        _ => None,
    })
}

fn is_cfg_test(attrs: &[Attribute]) -> bool {
    attrs.iter().any(|attr| {
        if !attr.path().is_ident("cfg") {
            return false;
        }
        let mut found = false;
        let _ = attr.parse_nested_meta(|meta| {
            if meta.path.is_ident("test") {
                found = true;
            }
            Ok(())
        });
        found
    })
}

fn parse_container_attrs(attrs: &[Attribute]) -> SerdeContainer {
    let mut out = SerdeContainer::default();
    for attr in attrs {
        if !attr.path().is_ident("serde") {
            continue;
        }
        let _ = attr.parse_nested_meta(|meta| {
            if meta.path.is_ident("rename_all") {
                if let Ok(value) = meta.value() {
                    if let Ok(Expr::Lit(expr_lit)) = value.parse::<Expr>() {
                        if let Lit::Str(s) = expr_lit.lit {
                            out.rename_all = Some(s.value());
                        }
                    }
                }
            } else if meta.path.is_ident("rename_all_fields") {
                if let Ok(value) = meta.value() {
                    if let Ok(Expr::Lit(expr_lit)) = value.parse::<Expr>() {
                        if let Lit::Str(s) = expr_lit.lit {
                            out.rename_all_fields = Some(s.value());
                        }
                    }
                }
            } else if meta.path.is_ident("tag") {
                if let Ok(value) = meta.value() {
                    if let Ok(Expr::Lit(expr_lit)) = value.parse::<Expr>() {
                        if let Lit::Str(s) = expr_lit.lit {
                            out.tag = Some(s.value());
                        }
                    }
                }
            } else if meta.path.is_ident("content") {
                if let Ok(value) = meta.value() {
                    if let Ok(Expr::Lit(expr_lit)) = value.parse::<Expr>() {
                        if let Lit::Str(s) = expr_lit.lit {
                            out.content = Some(s.value());
                        }
                    }
                }
            } else if meta.path.is_ident("untagged") {
                out.untagged = true;
            } else if meta.path.is_ident("deny_unknown_fields") {
                out.deny_unknown = true;
            } else if meta.path.is_ident("transparent") {
                out.transparent = true;
            } else if meta.path.is_ident("default") {
                out.default_all = true;
            } else if meta.input.peek(syn::Token![=]) {
                let _ = meta.value().and_then(|v| v.parse::<Expr>());
            } else if meta.input.peek(syn::token::Paren) {
                let _ = meta.parse_nested_meta(|_| Ok(()));
            }
            Ok(())
        });
    }
    out
}

fn parse_member_attrs(attrs: &[Attribute]) -> SerdeMember {
    let mut out = SerdeMember::default();
    for attr in attrs {
        if !attr.path().is_ident("serde") {
            continue;
        }
        let _ = attr.parse_nested_meta(|meta| {
            if meta.path.is_ident("rename") {
                if let Ok(value) = meta.value() {
                    if let Ok(Expr::Lit(expr_lit)) = value.parse::<Expr>() {
                        if let Lit::Str(s) = expr_lit.lit {
                            out.rename = Some(s.value());
                        }
                    }
                } else if meta.input.peek(syn::token::Paren) {
                    let _ = meta.parse_nested_meta(|inner| {
                        if inner.path.is_ident("deserialize") {
                            if let Ok(v) = inner.value() {
                                if let Ok(Expr::Lit(e)) = v.parse::<Expr>() {
                                    if let Lit::Str(s) = e.lit {
                                        out.rename = Some(s.value());
                                    }
                                }
                            }
                        } else if inner.input.peek(syn::Token![=]) {
                            let _ = inner.value().and_then(|v| v.parse::<Expr>());
                        }
                        Ok(())
                    });
                }
            } else if meta.path.is_ident("rename_all") {
                if let Ok(value) = meta.value() {
                    if let Ok(Expr::Lit(expr_lit)) = value.parse::<Expr>() {
                        if let Lit::Str(s) = expr_lit.lit {
                            out.rename_all = Some(s.value());
                        }
                    }
                }
            } else if meta.path.is_ident("alias") {
                if let Ok(value) = meta.value() {
                    if let Ok(Expr::Lit(expr_lit)) = value.parse::<Expr>() {
                        if let Lit::Str(s) = expr_lit.lit {
                            out.aliases.push(s.value());
                        }
                    }
                }
            } else if meta.path.is_ident("default") {
                out.default = true;
                if meta.input.peek(syn::Token![=]) {
                    let _ = meta.value().and_then(|v| v.parse::<Expr>());
                }
            } else if meta.path.is_ident("flatten") {
                out.flatten = true;
            } else if meta.path.is_ident("skip") || meta.path.is_ident("skip_deserializing") {
                out.skip = true;
            } else if meta.path.is_ident("other") {
                out.other = true;
            } else if meta.path.is_ident("deny_unknown_fields") {
                out.deny_unknown = true;
            } else if meta.input.peek(syn::Token![=]) {
                let _ = meta.value().and_then(|v| v.parse::<Expr>());
            } else if meta.input.peek(syn::token::Paren) {
                let _ = meta.parse_nested_meta(|_| Ok(()));
            }
            Ok(())
        });
    }
    out
}

fn apply_rename_all(ident: &str, rule: Option<&str>) -> String {
    let Some(rule) = rule else {
        return ident.to_string();
    };
    match rule {
        "snake_case" => to_snake_case(ident),
        "kebab-case" => to_snake_case(ident).replace('_', "-"),
        "camelCase" => to_camel_case(ident),
        "lowercase" => ident.to_lowercase(),
        "UPPERCASE" => ident.to_uppercase(),
        "SCREAMING_SNAKE_CASE" => to_snake_case(ident).to_uppercase(),
        _ => ident.to_string(),
    }
}

fn to_snake_case(ident: &str) -> String {
    let mut out = String::with_capacity(ident.len() + 4);
    let chars: Vec<char> = ident.chars().collect();
    for (i, &c) in chars.iter().enumerate() {
        if c.is_uppercase() {
            if i > 0 && chars[i - 1] != '_' {
                let prev_lower = chars[i - 1].is_lowercase() || chars[i - 1].is_ascii_digit();
                let next_lower = chars.get(i + 1).is_some_and(|n| n.is_lowercase());
                if prev_lower || next_lower {
                    out.push('_');
                }
            }
            out.extend(c.to_lowercase());
        } else {
            out.push(c);
        }
    }
    out
}

fn to_camel_case(ident: &str) -> String {
    let mut out = String::with_capacity(ident.len());
    let mut upper_next = false;
    for (i, c) in ident.chars().enumerate() {
        if c == '_' {
            upper_next = true;
        } else if upper_next {
            out.extend(c.to_uppercase());
            upper_next = false;
        } else if i == 0 {
            out.extend(c.to_lowercase());
        } else {
            out.push(c);
        }
    }
    out
}
