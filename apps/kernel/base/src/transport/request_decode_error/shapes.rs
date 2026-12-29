// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Compile-time-derived request shapes for exact nested decode diagnostics and
//! one read-first example per `LocalDaemonRequest` variant.

use serde_json::{Map, Value};

#[derive(Clone, Copy)]
enum FieldTy {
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

#[derive(Clone, Copy)]
struct FieldDef {
    name: &'static str,
    aliases_start: u16,
    aliases_len: u8,
    ty: FieldTy,
    optional: bool,
    flatten: bool,
}

#[derive(Clone, Copy)]
enum VariantKind {
    Unit,
    Newtype(FieldTy),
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

#[derive(Clone, Copy)]
struct VariantDef {
    wire_name: &'static str,
    aliases_start: u16,
    aliases_len: u8,
    kind: VariantKind,
    is_other: bool,
}

#[derive(Clone, Copy)]
enum TypeDef {
    UnitStruct,
    NewtypeStruct(FieldTy),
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
        tag: &'static str,
        variants_start: u16,
        variants_len: u16,
        deny_unknown: bool,
    },
    AdjacentEnum {
        tag: &'static str,
        content: &'static str,
        variants_start: u16,
        variants_len: u16,
    },
    UntaggedEnum {
        variants_start: u16,
        variants_len: u16,
    },
}

include!(concat!(env!("OUT_DIR"), "/request_shapes.rs"));

fn fields_slice(start: u16, len: u16) -> &'static [FieldDef] {
    let start = usize::from(start);
    let end = start + usize::from(len);
    &FIELDS[start..end]
}

fn variants_slice(start: u16, len: u16) -> &'static [VariantDef] {
    let start = usize::from(start);
    let end = start + usize::from(len);
    &VARIANTS[start..end]
}

fn tuple_slice(start: u16, len: u16) -> &'static [FieldTy] {
    let start = usize::from(start);
    let end = start + usize::from(len);
    &TUPLE_ITEMS[start..end]
}

fn aliases_slice(start: u16, len: u8) -> &'static [&'static str] {
    let start = usize::from(start);
    let end = start + usize::from(len);
    &ALIASES[start..end]
}

fn root_variants() -> &'static [VariantDef] {
    match TYPES[0] {
        TypeDef::ExternEnum {
            variants_start,
            variants_len,
        } => variants_slice(variants_start, variants_len),
        _ => &[],
    }
}

pub(super) fn top_level_variant_names() -> impl Iterator<Item = &'static str> {
    root_variants().iter().map(|v| v.wire_name)
}

pub(super) fn has_top_level_variant(name: &str) -> bool {
    find_variant(root_variants(), name).is_some()
}

/// Walks the incoming JSON against the compile-time schema of `LocalDaemonRequest`,
/// descending through internally-tagged and adjacently-tagged enums that
/// `serde_path_to_error` cannot see inside because serde buffers them into `Content`.
pub(super) fn diagnose_request(request: &Value) -> Option<(String, String)> {
    let mut path = Vec::new();
    diagnose_type(0, request, None, &mut path, 0)
}

/// Builds one minimal valid read-first JSON example for the top-level
/// `LocalDaemonRequest` named by `request`, keeping a safe read-only sub-op if
/// the caller already named one.
pub(super) fn example_for_request(request: &Value) -> Option<Value> {
    let (name, payload_hint) = match request {
        Value::String(name) => (name.as_str(), None),
        Value::Object(map) if map.len() == 1 => {
            let (k, v) = map.iter().next()?;
            (k.as_str(), Some(v))
        }
        _ => return None,
    };
    let variant = find_variant(root_variants(), name)?;
    Some(build_extern_variant_example(variant, payload_hint, 0))
}

#[cfg(test)]
pub(super) fn example_for_variant(name: &str) -> Option<Value> {
    let variant = find_variant(root_variants(), name)?;
    Some(build_extern_variant_example(variant, None, 0))
}

fn find_variant(variants: &'static [VariantDef], name: &str) -> Option<&'static VariantDef> {
    variants.iter().find(|v| {
        v.wire_name == name || aliases_slice(v.aliases_start, v.aliases_len).contains(&name)
    })
}

fn field_matches_key(field: &FieldDef, key: &str) -> bool {
    field.name == key || aliases_slice(field.aliases_start, field.aliases_len).contains(&key)
}

fn diagnose_type(
    type_id: u16,
    value: &Value,
    extra_allowed: Option<&str>,
    path: &mut Vec<String>,
    depth: u8,
) -> Option<(String, String)> {
    if depth > 12 {
        return None;
    }
    match TYPES[usize::from(type_id)] {
        TypeDef::UnitStruct => match value {
            Value::Null => None,
            Value::Object(map) if map.is_empty() => None,
            other => Some((
                join_path(path),
                format!("invalid type: {}, expected null", json_kind(other)),
            )),
        },
        TypeDef::NewtypeStruct(inner) => {
            diagnose_field_ty(inner, value, extra_allowed, path, depth + 1)
        }
        TypeDef::TupleStruct { start, len } => {
            let items = tuple_slice(start, len);
            let Some(arr) = value.as_array() else {
                return Some((
                    join_path(path),
                    format!(
                        "invalid type: {}, expected a tuple of length {}",
                        json_kind(value),
                        items.len()
                    ),
                ));
            };
            if arr.len() != items.len() {
                return Some((
                    join_path(path),
                    format!(
                        "invalid length {}, expected a tuple of size {}",
                        arr.len(),
                        items.len()
                    ),
                ));
            }
            for (idx, (ty, item)) in items.iter().zip(arr.iter()).enumerate() {
                path.push(idx.to_string());
                let err = diagnose_field_ty(*ty, item, None, path, depth + 1);
                path.pop();
                if err.is_some() {
                    return err;
                }
            }
            None
        }
        TypeDef::Struct {
            fields_start,
            fields_len,
            deny_unknown,
        } => diagnose_struct_fields(
            fields_slice(fields_start, fields_len),
            deny_unknown,
            value,
            extra_allowed,
            path,
            depth,
        ),
        TypeDef::ExternEnum {
            variants_start,
            variants_len,
        } => {
            let variants = variants_slice(variants_start, variants_len);
            match value {
                Value::String(name) => {
                    let Some(variant) = find_variant(variants, name) else {
                        return Some((
                            join_path(path),
                            format!(
                                "unknown variant `{name}`, expected {}",
                                preview_variants(variants, 6)
                            ),
                        ));
                    };
                    match variant.kind {
                        VariantKind::Unit => None,
                        _ => Some((
                            join_path(path),
                            format!(
                                "invalid type: unit variant `{name}`, expected an object {{{name:?}: ...}}"
                            ),
                        )),
                    }
                }
                Value::Object(map) if map.len() == 1 => {
                    let (name, inner) = map.iter().next()?;
                    let Some(variant) = find_variant(variants, name) else {
                        return Some((
                            join_path(path),
                            format!(
                                "unknown variant `{name}`, expected {}",
                                preview_variants(variants, 6)
                            ),
                        ));
                    };
                    path.push(name.clone());
                    let err = match variant.kind {
                        VariantKind::Unit => match inner {
                            Value::Null => None,
                            Value::Object(obj) if obj.is_empty() => None,
                            other => Some((
                                join_path(path),
                                format!(
                                    "invalid type: {}, expected unit variant `{name}`",
                                    json_kind(other)
                                ),
                            )),
                        },
                        VariantKind::Newtype(ty) => {
                            diagnose_field_ty(ty, inner, None, path, depth + 1)
                        }
                        VariantKind::Tuple { start, len } => {
                            let items = tuple_slice(start, len);
                            match inner.as_array() {
                                Some(arr) if arr.len() == items.len() => {
                                    let mut found = None;
                                    for (idx, (ty, item)) in
                                        items.iter().zip(arr.iter()).enumerate()
                                    {
                                        path.push(idx.to_string());
                                        found = diagnose_field_ty(*ty, item, None, path, depth + 1);
                                        path.pop();
                                        if found.is_some() {
                                            break;
                                        }
                                    }
                                    found
                                }
                                Some(arr) => Some((
                                    join_path(path),
                                    format!(
                                        "invalid length {}, expected a tuple of size {}",
                                        arr.len(),
                                        items.len()
                                    ),
                                )),
                                None => Some((
                                    join_path(path),
                                    format!(
                                        "invalid type: {}, expected a sequence",
                                        json_kind(inner)
                                    ),
                                )),
                            }
                        }
                        VariantKind::Struct {
                            fields_start,
                            fields_len,
                            deny_unknown,
                        } => diagnose_struct_fields(
                            fields_slice(fields_start, fields_len),
                            deny_unknown,
                            inner,
                            None,
                            path,
                            depth + 1,
                        ),
                    };
                    path.pop();
                    err
                }
                other => Some((
                    join_path(path),
                    format!(
                        "invalid type: {}, expected an externally tagged object",
                        json_kind(other)
                    ),
                )),
            }
        }
        TypeDef::InternEnum {
            tag,
            variants_start,
            variants_len,
            deny_unknown,
        } => {
            let variants = variants_slice(variants_start, variants_len);
            let Some(obj) = value.as_object() else {
                return Some((
                    join_path(path),
                    format!(
                        "invalid type: {}, expected object with `{tag}` ({})",
                        json_kind(value),
                        preview_variants(variants, 6)
                    ),
                ));
            };
            let Some(tag_val) = obj.get(tag) else {
                return Some((
                    join_path(path),
                    format!(
                        "missing field `{tag}` (expected {})",
                        preview_variants(variants, 6)
                    ),
                ));
            };
            let Some(tag_str) = tag_val.as_str() else {
                path.push(tag.to_string());
                let p = join_path(path);
                path.pop();
                return Some((
                    p,
                    format!(
                        "invalid type: {}, expected a string ({})",
                        json_kind(tag_val),
                        preview_variants(variants, 6)
                    ),
                ));
            };
            let Some(variant) = find_variant(variants, tag_str) else {
                if variants.iter().any(|v| v.is_other) {
                    return None;
                }
                path.push(tag.to_string());
                let p = join_path(path);
                path.pop();
                return Some((
                    p,
                    format!(
                        "unknown variant `{tag_str}`, expected {}",
                        preview_variants(variants, 6)
                    ),
                ));
            };
            match variant.kind {
                VariantKind::Unit => {
                    if deny_unknown {
                        if let Some(extra) = obj.keys().find(|k| k.as_str() != tag) {
                            path.push(extra.clone());
                            let p = join_path(path);
                            path.pop();
                            return Some((
                                p,
                                format!("unknown field `{extra}`, expected only `{tag}`"),
                            ));
                        }
                    }
                    None
                }
                VariantKind::Newtype(ty) => {
                    diagnose_field_ty(ty, value, Some(tag), path, depth + 1)
                }
                VariantKind::Struct {
                    fields_start,
                    fields_len,
                    deny_unknown: variant_deny,
                } => diagnose_struct_fields(
                    fields_slice(fields_start, fields_len),
                    deny_unknown || variant_deny,
                    value,
                    Some(tag),
                    path,
                    depth + 1,
                ),
                VariantKind::Tuple { .. } => None,
            }
        }
        TypeDef::AdjacentEnum {
            tag,
            content,
            variants_start,
            variants_len,
        } => {
            let variants = variants_slice(variants_start, variants_len);
            let Some(obj) = value.as_object() else {
                return Some((
                    join_path(path),
                    format!(
                        "invalid type: {}, expected object with `{tag}`",
                        json_kind(value)
                    ),
                ));
            };
            let Some(tag_val) = obj.get(tag) else {
                return Some((
                    join_path(path),
                    format!(
                        "missing field `{tag}` (expected {})",
                        preview_variants(variants, 6)
                    ),
                ));
            };
            let Some(tag_str) = tag_val.as_str() else {
                path.push(tag.to_string());
                let p = join_path(path);
                path.pop();
                return Some((
                    p,
                    format!("invalid type: {}, expected a string", json_kind(tag_val)),
                ));
            };
            let Some(variant) = find_variant(variants, tag_str) else {
                if variants.iter().any(|v| v.is_other) {
                    return None;
                }
                path.push(tag.to_string());
                let p = join_path(path);
                path.pop();
                return Some((
                    p,
                    format!(
                        "unknown variant `{tag_str}`, expected {}",
                        preview_variants(variants, 6)
                    ),
                ));
            };
            if matches!(variant.kind, VariantKind::Unit) {
                return None;
            }
            let Some(inner) = obj.get(content) else {
                return Some((join_path(path), format!("missing field `{content}`")));
            };
            path.push(content.to_string());
            let err = match variant.kind {
                VariantKind::Newtype(ty) => diagnose_field_ty(ty, inner, None, path, depth + 1),
                VariantKind::Struct {
                    fields_start,
                    fields_len,
                    deny_unknown,
                } => diagnose_struct_fields(
                    fields_slice(fields_start, fields_len),
                    deny_unknown,
                    inner,
                    None,
                    path,
                    depth + 1,
                ),
                _ => None,
            };
            path.pop();
            err
        }
        TypeDef::UntaggedEnum { .. } => None,
    }
}

fn diagnose_struct_fields(
    fields: &'static [FieldDef],
    deny_unknown: bool,
    value: &Value,
    extra_allowed: Option<&str>,
    path: &mut Vec<String>,
    depth: u8,
) -> Option<(String, String)> {
    let Some(obj) = value.as_object() else {
        return Some((
            join_path(path),
            format!("invalid type: {}, expected a map", json_kind(value)),
        ));
    };

    // 1. Check present fields first so deeper errors (e.g. Call.command.handler) beat sibling checks.
    for field in fields {
        if field.flatten {
            continue;
        }
        let present = obj
            .iter()
            .find(|(k, _)| field_matches_key(field, k.as_str()));
        if let Some((key, val)) = present {
            if val.is_null() && field.optional {
                continue;
            }
            path.push(key.clone());
            let err = diagnose_field_ty(field.ty, val, None, path, depth + 1);
            path.pop();
            if err.is_some() {
                return err;
            }
        }
    }

    // 2. Check unknown fields when `deny_unknown_fields` is active and no open flatten exists.
    if deny_unknown {
        let mut allowed: Vec<&'static str> = Vec::new();
        let open_flatten = collect_allowed_field_names(fields, &mut allowed, 0);
        if !open_flatten {
            for key in obj.keys() {
                if extra_allowed == Some(key.as_str()) {
                    continue;
                }
                if !allowed.iter().any(|name| *name == key.as_str()) {
                    path.push(key.clone());
                    let p = join_path(path);
                    path.pop();
                    let expected = preview_field_names(fields, 6);
                    let detail = if expected.is_empty() {
                        format!("unknown field `{key}`, there are no fields")
                    } else {
                        format!("unknown field `{key}`, expected {expected}")
                    };
                    return Some((p, detail));
                }
            }
        }
    }

    // 3. Check missing required fields.
    for field in fields {
        if field.optional || field.flatten {
            continue;
        }
        if !obj.keys().any(|k| field_matches_key(field, k.as_str())) {
            return Some((join_path(path), format!("missing field `{}`", field.name)));
        }
    }

    // 4. Recurse into flattened structs.
    for field in fields {
        if !field.flatten {
            continue;
        }
        if let FieldTy::Named(id) = field.ty {
            if let err @ Some(_) = diagnose_type(id, value, extra_allowed, path, depth + 1) {
                return err;
            }
        }
    }

    None
}

fn collect_allowed_field_names(
    fields: &'static [FieldDef],
    out: &mut Vec<&'static str>,
    depth: u8,
) -> bool {
    if depth > 6 {
        return true;
    }
    for field in fields {
        if field.flatten {
            match field.ty {
                FieldTy::Named(id) => match TYPES[usize::from(id)] {
                    TypeDef::Struct {
                        fields_start,
                        fields_len,
                        ..
                    } => {
                        if collect_allowed_field_names(
                            fields_slice(fields_start, fields_len),
                            out,
                            depth + 1,
                        ) {
                            return true;
                        }
                    }
                    _ => return true,
                },
                _ => return true,
            }
        } else {
            out.push(field.name);
            out.extend_from_slice(aliases_slice(field.aliases_start, field.aliases_len));
        }
    }
    false
}

fn diagnose_field_ty(
    ty: FieldTy,
    value: &Value,
    extra_allowed: Option<&str>,
    path: &mut Vec<String>,
    depth: u8,
) -> Option<(String, String)> {
    match ty {
        FieldTy::String => (!value.is_string()).then(|| {
            (
                join_path(path),
                format!("invalid type: {}, expected a string", json_kind(value)),
            )
        }),
        FieldTy::Bool => (!value.is_boolean()).then(|| {
            (
                join_path(path),
                format!("invalid type: {}, expected a boolean", json_kind(value)),
            )
        }),
        FieldTy::Int => (!(value.is_i64() || value.is_u64())).then(|| {
            (
                join_path(path),
                format!("invalid type: {}, expected an integer", json_kind(value)),
            )
        }),
        FieldTy::Float => (!value.is_number()).then(|| {
            (
                join_path(path),
                format!("invalid type: {}, expected a number", json_kind(value)),
            )
        }),
        FieldTy::Null => (!value.is_null()).then(|| {
            (
                join_path(path),
                format!("invalid type: {}, expected null", json_kind(value)),
            )
        }),
        FieldTy::Array => (!value.is_array()).then(|| {
            (
                join_path(path),
                format!("invalid type: {}, expected a sequence", json_kind(value)),
            )
        }),
        FieldTy::Map => (!value.is_object()).then(|| {
            (
                join_path(path),
                format!("invalid type: {}, expected a map", json_kind(value)),
            )
        }),
        FieldTy::Any => None,
        FieldTy::Named(id) => diagnose_type(id, value, extra_allowed, path, depth),
    }
}

fn build_extern_variant_example(
    variant: &'static VariantDef,
    payload_hint: Option<&Value>,
    depth: u8,
) -> Value {
    match variant.kind {
        VariantKind::Unit => Value::String(variant.wire_name.to_string()),
        VariantKind::Newtype(ty) => {
            let mut map = Map::new();
            map.insert(
                variant.wire_name.to_string(),
                build_field_ty_example(ty, variant.wire_name, payload_hint, depth + 1),
            );
            Value::Object(map)
        }
        VariantKind::Tuple { start, len } => {
            let items = tuple_slice(start, len)
                .iter()
                .map(|ty| build_field_ty_example(*ty, variant.wire_name, None, depth + 1))
                .collect();
            let mut map = Map::new();
            map.insert(variant.wire_name.to_string(), Value::Array(items));
            Value::Object(map)
        }
        VariantKind::Struct {
            fields_start,
            fields_len,
            ..
        } => {
            let mut map = Map::new();
            map.insert(
                variant.wire_name.to_string(),
                build_struct_example(
                    fields_slice(fields_start, fields_len),
                    payload_hint,
                    depth + 1,
                ),
            );
            Value::Object(map)
        }
    }
}

fn build_type_example(type_id: u16, field_name: &str, hint: Option<&Value>, depth: u8) -> Value {
    if depth > 8 {
        return Value::Object(Map::new());
    }
    match TYPES[usize::from(type_id)] {
        TypeDef::UnitStruct => Value::Null,
        TypeDef::NewtypeStruct(ty) => build_field_ty_example(ty, field_name, hint, depth + 1),
        TypeDef::TupleStruct { start, len } => Value::Array(
            tuple_slice(start, len)
                .iter()
                .map(|ty| build_field_ty_example(*ty, field_name, None, depth + 1))
                .collect(),
        ),
        TypeDef::Struct {
            fields_start,
            fields_len,
            ..
        } => build_struct_example(fields_slice(fields_start, fields_len), hint, depth + 1),
        TypeDef::ExternEnum {
            variants_start,
            variants_len,
        } => {
            let variants = variants_slice(variants_start, variants_len);
            let chosen =
                hinted_safe_extern_variant(variants, hint).or_else(|| pick_safe_variant(variants));
            let Some((variant, sub_hint)) = chosen else {
                return Value::Object(Map::new());
            };
            build_extern_variant_example(variant, sub_hint, depth + 1)
        }
        TypeDef::InternEnum {
            tag,
            variants_start,
            variants_len,
            ..
        } => {
            let variants = variants_slice(variants_start, variants_len);
            let chosen = hinted_safe_tagged_variant(variants, tag, hint)
                .or_else(|| pick_safe_variant(variants).map(|(v, _)| v));
            let Some(variant) = chosen else {
                return Value::Object(Map::new());
            };
            let mut obj = match variant.kind {
                VariantKind::Unit => Map::new(),
                VariantKind::Newtype(ty) => {
                    match build_field_ty_example(ty, variant.wire_name, hint, depth + 1) {
                        Value::Object(map) => map,
                        _ => Map::new(),
                    }
                }
                VariantKind::Struct {
                    fields_start,
                    fields_len,
                    ..
                } => match build_struct_example(
                    fields_slice(fields_start, fields_len),
                    hint,
                    depth + 1,
                ) {
                    Value::Object(map) => map,
                    _ => Map::new(),
                },
                VariantKind::Tuple { .. } => Map::new(),
            };
            obj.insert(
                tag.to_string(),
                Value::String(variant.wire_name.to_string()),
            );
            Value::Object(obj)
        }
        TypeDef::AdjacentEnum {
            tag,
            content,
            variants_start,
            variants_len,
        } => {
            let variants = variants_slice(variants_start, variants_len);
            let chosen = hinted_safe_tagged_variant(variants, tag, hint)
                .or_else(|| pick_safe_variant(variants).map(|(v, _)| v));
            let Some(variant) = chosen else {
                return Value::Object(Map::new());
            };
            let mut obj = Map::new();
            obj.insert(
                tag.to_string(),
                Value::String(variant.wire_name.to_string()),
            );
            let sub_hint = hint.and_then(|v| v.get(content));
            match variant.kind {
                VariantKind::Unit => {}
                VariantKind::Newtype(ty) => {
                    obj.insert(
                        content.to_string(),
                        build_field_ty_example(ty, content, sub_hint, depth + 1),
                    );
                }
                VariantKind::Struct {
                    fields_start,
                    fields_len,
                    ..
                } => {
                    obj.insert(
                        content.to_string(),
                        build_struct_example(
                            fields_slice(fields_start, fields_len),
                            sub_hint,
                            depth + 1,
                        ),
                    );
                }
                VariantKind::Tuple { start, len } => {
                    let items = tuple_slice(start, len)
                        .iter()
                        .map(|ty| build_field_ty_example(*ty, content, None, depth + 1))
                        .collect();
                    obj.insert(content.to_string(), Value::Array(items));
                }
            }
            Value::Object(obj)
        }
        TypeDef::UntaggedEnum {
            variants_start,
            variants_len,
        } => {
            let variants = variants_slice(variants_start, variants_len);
            let Some((variant, _)) = pick_safe_variant(variants) else {
                return Value::Null;
            };
            match variant.kind {
                VariantKind::Unit => Value::Null,
                VariantKind::Newtype(ty) => {
                    build_field_ty_example(ty, variant.wire_name, hint, depth + 1)
                }
                VariantKind::Struct {
                    fields_start,
                    fields_len,
                    ..
                } => build_struct_example(fields_slice(fields_start, fields_len), hint, depth + 1),
                VariantKind::Tuple { start, len } => Value::Array(
                    tuple_slice(start, len)
                        .iter()
                        .map(|ty| build_field_ty_example(*ty, variant.wire_name, None, depth + 1))
                        .collect(),
                ),
            }
        }
    }
}

fn build_struct_example(fields: &'static [FieldDef], hint: Option<&Value>, depth: u8) -> Value {
    let mut obj = Map::new();
    for field in fields {
        if field.optional {
            continue;
        }
        if field.flatten {
            if let Value::Object(flat) =
                build_field_ty_example(field.ty, field.name, hint, depth + 1)
            {
                obj.extend(flat);
            }
            continue;
        }
        let sub_hint = hint.and_then(|v| v.get(field.name));
        obj.insert(
            field.name.to_string(),
            build_field_ty_example(field.ty, field.name, sub_hint, depth + 1),
        );
    }
    Value::Object(obj)
}

fn build_field_ty_example(ty: FieldTy, field_name: &str, hint: Option<&Value>, depth: u8) -> Value {
    match ty {
        FieldTy::String => Value::String(placeholder_string(field_name)),
        FieldTy::Bool => Value::Bool(false),
        FieldTy::Int => Value::Number(1.into()),
        FieldTy::Float => serde_json::json!(1.0),
        FieldTy::Null => Value::Null,
        FieldTy::Array => Value::Array(Vec::new()),
        FieldTy::Map => Value::Object(Map::new()),
        FieldTy::Any => Value::Object(Map::new()),
        FieldTy::Named(id) => build_type_example(id, field_name, hint, depth),
    }
}

fn placeholder_string(field_name: &str) -> String {
    let lower = field_name.to_ascii_lowercase();
    if lower.contains("url") || lower.contains("endpoint") || lower.contains("origin") {
        return "https://example.invalid".to_string();
    }
    if lower.contains("path")
        || lower.contains("dir")
        || lower.contains("workspace")
        || lower.contains("worktree")
    {
        return "/path".to_string();
    }
    let clean: String = field_name
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
        .collect();
    if clean.is_empty() {
        "value".to_string()
    } else {
        clean
    }
}

fn hinted_safe_tagged_variant(
    variants: &'static [VariantDef],
    tag: &str,
    hint: Option<&Value>,
) -> Option<&'static VariantDef> {
    let name = hint?.as_object()?.get(tag)?.as_str()?;
    let variant = find_variant(variants, name)?;
    (!variant.is_other && is_safe_read_variant(variant)).then_some(variant)
}

fn hinted_safe_extern_variant<'a>(
    variants: &'static [VariantDef],
    hint: Option<&'a Value>,
) -> Option<(&'static VariantDef, Option<&'a Value>)> {
    let hint = hint?;
    let (name, sub) = match hint {
        Value::String(s) => (s.as_str(), None),
        Value::Object(map) if map.len() == 1 => {
            let (k, v) = map.iter().next()?;
            (k.as_str(), Some(v))
        }
        _ => return None,
    };
    let variant = find_variant(variants, name)?;
    (!variant.is_other && is_safe_read_variant(variant)).then_some((variant, sub))
}

/// Picks one read-first example variant for an enum: prefers read-only unit
/// variants (e.g. `status`, `list`, `areas`), never picks `#[serde(other)]`,
/// and avoids variants carrying phone numbers, addresses, payments or
/// destructive actions.
fn pick_safe_variant(
    variants: &'static [VariantDef],
) -> Option<(&'static VariantDef, Option<&'static Value>)> {
    variants
        .iter()
        .filter(|v| !v.is_other)
        .min_by_key(|v| variant_safety_rank(v))
        .map(|v| (v, None))
}

fn variant_safety_rank(v: &VariantDef) -> (u8, usize) {
    let lower = v.wire_name.to_ascii_lowercase();
    let req_fields = required_field_count(v);
    let sensitive = has_sensitive_name(&lower) || variant_has_sensitive_field(v);
    let read_verb = is_read_verb(&lower);
    let tier = match (sensitive, read_verb, matches!(v.kind, VariantKind::Unit)) {
        (false, true, true) => 0,
        (false, true, false) => 1,
        (false, false, true) => 2,
        (false, false, false) => 3,
        (true, _, true) => 4,
        (true, _, false) => 5,
    };
    (tier, req_fields)
}

fn is_safe_read_variant(v: &VariantDef) -> bool {
    let lower = v.wire_name.to_ascii_lowercase();
    is_read_verb(&lower) && !has_sensitive_name(&lower) && !variant_has_sensitive_field(v)
}

fn is_read_verb(lower: &str) -> bool {
    const READ_VERBS: &[&str] = &[
        "list", "get", "read", "search", "inspect", "query", "peek", "stat", "check", "preview",
        "describe", "fetch", "lookup", "find", "count", "ping",
    ];
    const READ_NOUNS: &[&str] = &[
        "status", "history", "areas", "health", "state", "info", "catalog", "summary", "snapshot",
        "settings", "policy", "person", "default",
    ];
    READ_NOUNS.contains(&lower)
        || READ_VERBS
            .iter()
            .any(|tok| lower == *tok || lower.starts_with(&format!("{tok}_")))
}

fn has_sensitive_name(lower: &str) -> bool {
    const SENSITIVE: &[&str] = &[
        "place",
        "dial",
        "request_call",
        "answer",
        "send",
        "pay",
        "payment",
        "purchase",
        "buy",
        "charge",
        "billing",
        "card",
        "number",
        "phone",
        "address",
        "email",
        "recipient",
        "delete",
        "remove",
        "destroy",
        "uninstall",
        "revoke",
        "purge",
        "wipe",
        "reset",
        "reboot",
        "shutdown",
        "unlock",
        "passphrase",
        "secret",
    ];
    SENSITIVE.iter().any(|tok| {
        lower == *tok
            || lower.starts_with(&format!("{tok}_"))
            || lower.ends_with(&format!("_{tok}"))
            || lower.contains(&format!("_{tok}_"))
    })
}

fn variant_has_sensitive_field(v: &VariantDef) -> bool {
    match v.kind {
        VariantKind::Struct {
            fields_start,
            fields_len,
            ..
        } => fields_slice(fields_start, fields_len)
            .iter()
            .filter(|f| !f.optional)
            .any(|f| has_sensitive_name(&f.name.to_ascii_lowercase())),
        VariantKind::Newtype(FieldTy::Named(id)) => match TYPES[usize::from(id)] {
            TypeDef::Struct {
                fields_start,
                fields_len,
                ..
            } => fields_slice(fields_start, fields_len)
                .iter()
                .filter(|f| !f.optional)
                .any(|f| has_sensitive_name(&f.name.to_ascii_lowercase())),
            _ => false,
        },
        _ => false,
    }
}

fn required_field_count(v: &VariantDef) -> usize {
    match v.kind {
        VariantKind::Unit => 0,
        VariantKind::Newtype(_) => 1,
        VariantKind::Tuple { len, .. } => usize::from(len),
        VariantKind::Struct {
            fields_start,
            fields_len,
            ..
        } => fields_slice(fields_start, fields_len)
            .iter()
            .filter(|f| !f.optional)
            .count(),
    }
}

fn join_path(path: &[String]) -> String {
    path.join(".")
}

fn json_kind(value: &Value) -> String {
    match value {
        Value::Null => "null".to_string(),
        Value::Bool(b) => format!("boolean `{b}`"),
        Value::Number(n) => {
            if n.is_i64() || n.is_u64() {
                format!("integer `{n}`")
            } else {
                format!("floating point `{n}`")
            }
        }
        Value::String(s) => {
            let short: String = s.chars().take(32).collect();
            format!("string {short:?}")
        }
        Value::Array(_) => "sequence".to_string(),
        Value::Object(_) => "map".to_string(),
    }
}

fn preview_variants(variants: &'static [VariantDef], max: usize) -> String {
    let names: Vec<&str> = variants
        .iter()
        .filter(|v| !v.is_other)
        .map(|v| v.wire_name)
        .collect();
    preview_list(&names, max)
}

fn preview_field_names(fields: &'static [FieldDef], max: usize) -> String {
    let names: Vec<&str> = fields
        .iter()
        .filter(|f| !f.flatten)
        .map(|f| f.name)
        .collect();
    preview_list(&names, max)
}

fn preview_list(names: &[&str], max: usize) -> String {
    match names.len() {
        0 => String::new(),
        1 => format!("`{}`", names[0]),
        2 => format!("`{}` or `{}`", names[0], names[1]),
        n if n <= max => {
            let items: Vec<String> = names.iter().map(|s| format!("`{s}`")).collect();
            format!("one of {}", items.join(", "))
        }
        _ => {
            let items: Vec<String> = names.iter().take(max).map(|s| format!("`{s}`")).collect();
            format!("one of {}, ...", items.join(", "))
        }
    }
}
