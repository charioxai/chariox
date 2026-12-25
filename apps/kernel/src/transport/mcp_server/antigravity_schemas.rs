//! Antigravity (`agy acp`) MCP wire-schema normalization and budget fitting.
//!
//! Two Antigravity constraints break Chariox's raw runtime MCP catalog:
//! 1. Gemini / `agy` FunctionDeclaration schemas reject or mishandle JSON Schema
//!    validation/union keywords (`minimum`, `maximum`, `minItems`, `maxItems`,
//!    `maxProperties`, `default`, `oneOf`, `anyOf`, `allOf`, `const`, `not`,
//!    `additionalProperties`, `type: [...]`).
//! 2. `agy 1.5.x` enforces a global ~60 KiB (~61.2 KiB) eager MCP schema budget
//!    across MCP servers (sorted smallest-first by serialized tool JSON) and
//!    silently drops every tool past that budget without lazy fallback or
//!    `notifications/tools/list_changed` reload.
//!
//! This module projects Antigravity wire schemas onto the clean subset `agy`
//! accepts and progressively compacts verbose descriptions so the full Chariox
//! runtime catalog always fits inside `agy`'s eager budget with headroom for
//! dynamic browser/computer/external MCP tools, while leaving Codex, Claude,
//! and OpenCode schemas untouched.

use std::collections::BTreeSet;

use serde_json::{json, Map, Value};

use crate::transport::runtime_tools::RuntimeToolSpec;

/// Target ceiling for the serialized `{name, description, parameters}` JSON
/// across the runtime MCP catalog served to Antigravity. Kept well below
/// `agy 1.5.24`'s measured ~61.2 KiB global eager cap so dynamically loaded
/// browser/computer/app tools and proxied external MCP servers have headroom.
pub const ANTIGRAVITY_WIRE_BUDGET_BYTES: usize = 52_000;

const STRIP_SCHEMA_KEYS: &[&str] = &[
    "additionalProperties",
    "minimum",
    "maximum",
    "exclusiveMinimum",
    "exclusiveMaximum",
    "multipleOf",
    "minItems",
    "maxItems",
    "uniqueItems",
    "minLength",
    "maxLength",
    "pattern",
    "format",
    "minProperties",
    "maxProperties",
    "default",
    "examples",
    "title",
    "not",
    "$schema",
    "$id",
    "readOnly",
    "writeOnly",
    "deprecated",
];

/// Shortest tool description kept before nested parameter objects are pruned:
/// below it a description no longer says what the tool is for.
const MIN_DESCRIPTION_CHARS: usize = 24;

/// Normalizes every tool's `input_schema` for Antigravity and compacts wire
/// descriptions if needed so the full catalog stays within
/// [`ANTIGRAVITY_WIRE_BUDGET_BYTES`].
pub fn normalize_tool_specs(mut tools: Vec<RuntimeToolSpec>) -> Vec<RuntimeToolSpec> {
    for tool in &mut tools {
        tool.description = collapse_whitespace(&tool.description);
        tool.input_schema = normalize_root_input_schema(std::mem::take(&mut tool.input_schema));
    }
    fit_wire_budget(&mut tools, ANTIGRAVITY_WIRE_BUDGET_BYTES);
    tools
}

/// Normalizes `result.tools[].inputSchema` in an external MCP proxy `tools/list`
/// JSON-RPC response served to an Antigravity run.
pub fn normalize_proxy_tools_list_response(response: &mut Value) {
    let Some(tools) = response
        .get_mut("result")
        .and_then(|result| result.get_mut("tools"))
        .and_then(Value::as_array_mut)
    else {
        return;
    };
    for tool in tools {
        let Some(obj) = tool.as_object_mut() else {
            continue;
        };
        if let Some(desc) = obj.get("description").and_then(Value::as_str) {
            obj.insert(
                "description".to_owned(),
                Value::String(collapse_whitespace(desc)),
            );
        }
        if let Some(schema) = obj.remove("inputSchema") {
            obj.insert(
                "inputSchema".to_owned(),
                normalize_root_input_schema(schema),
            );
        }
    }
}

/// Measures the exact `{name, description, parameters}` JSON footprint `agy`
/// writes per tool and sums against its global eager budget.
pub fn serialized_wire_bytes(tools: &[RuntimeToolSpec]) -> usize {
    tools.iter().map(tool_wire_bytes).sum()
}

fn tool_wire_bytes(tool: &RuntimeToolSpec) -> usize {
    serde_json::to_vec(&json!({
        "name": tool.name,
        "description": tool.description,
        "parameters": tool.input_schema,
    }))
    .map(|bytes| bytes.len())
    .unwrap_or(0)
}

fn normalize_root_input_schema(schema: Value) -> Value {
    let mut normalized = normalize_schema_node(schema);
    if let Value::Object(ref mut map) = normalized {
        map.entry("type".to_owned())
            .or_insert_with(|| Value::String("object".to_owned()));
        return normalized;
    }
    json!({ "type": "object" })
}

pub fn normalize_schema_node(node: Value) -> Value {
    let Value::Object(raw) = node else {
        return node;
    };
    let mut out = Map::new();
    let mut unions: Vec<(&'static str, Vec<Value>)> = Vec::new();

    for (key, value) in raw {
        if STRIP_SCHEMA_KEYS.contains(&key.as_str()) {
            continue;
        }
        match key.as_str() {
            "const" => {
                if !out.contains_key("type") {
                    let inferred = infer_json_type(&value).unwrap_or("null");
                    out.insert("type".to_owned(), Value::String(inferred.to_owned()));
                }
                // Gemini enums hold only typed values; a `null` const marks a
                // null branch, which unions drop.
                if !value.is_null() {
                    out.insert("enum".to_owned(), Value::Array(vec![value]));
                }
            }
            "type" => match value {
                Value::String(ty) => {
                    out.insert("type".to_owned(), Value::String(ty));
                }
                Value::Array(types) => {
                    let non_null: Vec<String> = types
                        .into_iter()
                        .filter_map(|item| item.as_str().map(str::to_owned))
                        .filter(|ty| ty != "null")
                        .collect();
                    if non_null.len() == 1 {
                        out.insert("type".to_owned(), Value::String(non_null[0].clone()));
                    }
                }
                _ => {}
            },
            "description" => {
                if let Value::String(text) = value {
                    let collapsed = collapse_whitespace(&text);
                    if !collapsed.is_empty() {
                        out.insert("description".to_owned(), Value::String(collapsed));
                    }
                }
            }
            "properties" => {
                if let Value::Object(props) = value {
                    let mut normalized_props = Map::new();
                    for (prop_name, prop_schema) in props {
                        normalized_props.insert(prop_name, normalize_schema_node(prop_schema));
                    }
                    out.insert("properties".to_owned(), Value::Object(normalized_props));
                }
            }
            "items" => {
                out.insert("items".to_owned(), normalize_schema_node(value));
            }
            "oneOf" => {
                if let Value::Array(branches) = value {
                    unions.push(("oneOf", branches));
                }
            }
            "anyOf" => {
                if let Value::Array(branches) = value {
                    unions.push(("anyOf", branches));
                }
            }
            "allOf" => {
                if let Value::Array(branches) = value {
                    unions.push(("allOf", branches));
                }
            }
            "required" => {
                if let Value::Array(items) = value {
                    let deduped = dedup_string_array(items);
                    if !deduped.is_empty() {
                        out.insert("required".to_owned(), Value::Array(deduped));
                    }
                }
            }
            "enum" => {
                if let Value::Array(values) = value {
                    // Nullable enums collapse to their non-null type above, so
                    // `null` cannot stay among the values.
                    let values: Vec<Value> = values.into_iter().filter(|v| !v.is_null()).collect();
                    if !values.is_empty() {
                        out.insert("enum".to_owned(), Value::Array(values));
                    }
                }
            }
            _ => {
                out.insert(key, value);
            }
        }
    }

    for (union_kind, branches) in unions {
        apply_union(&mut out, union_kind, branches);
    }

    if out
        .get("required")
        .and_then(Value::as_array)
        .is_some_and(Vec::is_empty)
    {
        out.remove("required");
    }

    Value::Object(out)
}

fn apply_union(target: &mut Map<String, Value>, union_kind: &str, raw_branches: Vec<Value>) {
    let branches: Vec<Map<String, Value>> = raw_branches
        .into_iter()
        .map(normalize_schema_node)
        .filter_map(|value| match value {
            Value::Object(map) if map.get("type").and_then(Value::as_str) != Some("null") => {
                Some(map)
            }
            _ => None,
        })
        .collect();
    if branches.is_empty() {
        return;
    }

    let target_is_object = is_object_schema(target);
    let all_objects = branches
        .iter()
        .all(|branch| is_object_schema(branch) || is_object_constraint(branch, target_is_object));
    if all_objects {
        target.insert("type".to_owned(), Value::String("object".to_owned()));
        let mut merged_props = match target.remove("properties") {
            Some(Value::Object(existing)) => existing,
            _ => Map::new(),
        };
        for branch in &branches {
            if let Some(Value::Object(props)) = branch.get("properties") {
                for (prop_name, prop_schema) in props {
                    let next = match merged_props.remove(prop_name) {
                        Some(existing) => merge_property_schemas(existing, prop_schema.clone()),
                        None => prop_schema.clone(),
                    };
                    merged_props.insert(prop_name.clone(), next);
                }
            }
        }
        if !merged_props.is_empty() {
            target.insert("properties".to_owned(), Value::Object(merged_props));
        }

        let mut required: Vec<String> = target
            .get("required")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default();

        if union_kind == "allOf" {
            for branch in &branches {
                if let Some(items) = branch.get("required").and_then(Value::as_array) {
                    for item in items.iter().filter_map(Value::as_str) {
                        if !required.iter().any(|existing| existing == item) {
                            required.push(item.to_owned());
                        }
                    }
                }
            }
        } else if branches
            .iter()
            .all(|branch| branch.get("required").and_then(Value::as_array).is_some())
        {
            if let Some(first) = branches[0].get("required").and_then(Value::as_array) {
                for item in first.iter().filter_map(Value::as_str) {
                    let in_all = branches[1..].iter().all(|branch| {
                        branch
                            .get("required")
                            .and_then(Value::as_array)
                            .is_some_and(|req| {
                                req.iter()
                                    .filter_map(Value::as_str)
                                    .any(|name| name == item)
                            })
                    });
                    if in_all && !required.iter().any(|existing| existing == item) {
                        required.push(item.to_owned());
                    }
                }
            }
        }

        if required.is_empty() {
            target.remove("required");
        } else {
            target.insert(
                "required".to_owned(),
                Value::Array(required.into_iter().map(Value::String).collect()),
            );
        }
        return;
    }

    // Check if all branches share one primitive type (e.g. two string enums).
    let common_type = branches
        .first()
        .and_then(|branch| branch.get("type").and_then(Value::as_str))
        .filter(|first| {
            branches[1..]
                .iter()
                .all(|branch| branch.get("type").and_then(Value::as_str) == Some(*first))
        });
    if let Some(ty) = common_type {
        target.insert("type".to_owned(), Value::String(ty.to_owned()));
        if branches
            .iter()
            .all(|branch| branch.get("enum").and_then(Value::as_array).is_some())
        {
            let mut merged_enum = Vec::new();
            for branch in &branches {
                if let Some(values) = branch.get("enum").and_then(Value::as_array) {
                    for value in values {
                        if !merged_enum.contains(value) {
                            merged_enum.push(value.clone());
                        }
                    }
                }
            }
            if !merged_enum.is_empty() {
                target.insert("enum".to_owned(), Value::Array(merged_enum));
            }
        } else {
            target.remove("enum");
        }
        if ty == "array" {
            let items = target
                .remove("items")
                .into_iter()
                .chain(
                    branches
                        .iter()
                        .filter_map(|branch| branch.get("items").cloned()),
                )
                .reduce(merge_property_schemas);
            if let Some(items) = items {
                target.insert("items".to_owned(), items);
            }
        }
        return;
    }

    // Polymorphic union across distinct JSON types (e.g. string | string[],
    // string | object, enum | object): emit an untyped schema so Gemini/agy
    // accepts any valid branch value.
    target.remove("type");
    target.remove("enum");
    target.remove("properties");
    target.remove("items");
    target.remove("required");
}

/// Merges one property's schemas from two union branches into a schema that
/// accepts either: properties and items merge recursively, enums unite, and a
/// name stays required only when both branches require it.
fn merge_property_schemas(a: Value, b: Value) -> Value {
    let (Value::Object(mut left), Value::Object(mut right)) = (a, b) else {
        return Value::Object(Map::new());
    };
    let left_type = left.get("type").and_then(Value::as_str).map(str::to_owned);
    let right_type = right.get("type").and_then(Value::as_str).map(str::to_owned);
    match (left_type, right_type) {
        (Some(lt), Some(rt)) if lt != rt => {
            let mut poly = Map::new();
            if let Some(desc) = left
                .remove("description")
                .or_else(|| right.remove("description"))
            {
                poly.insert("description".to_owned(), desc);
            }
            return Value::Object(poly);
        }
        (None, Some(rt)) => {
            left.insert("type".to_owned(), Value::String(rt));
        }
        _ => {}
    }

    // An enum survives only when both branches restrict the value.
    if let (Some(Value::Array(mut left_enum)), Some(Value::Array(right_enum))) =
        (left.remove("enum"), right.remove("enum"))
    {
        for val in right_enum {
            if !left_enum.contains(&val) {
                left_enum.push(val);
            }
        }
        left.insert("enum".to_owned(), Value::Array(left_enum));
    }

    let merged_props = match (left.remove("properties"), right.remove("properties")) {
        (Some(Value::Object(mut left_props)), Some(Value::Object(right_props))) => {
            for (prop_name, prop_schema) in right_props {
                let merged = match left_props.remove(&prop_name) {
                    Some(existing) => merge_property_schemas(existing, prop_schema),
                    None => prop_schema,
                };
                left_props.insert(prop_name, merged);
            }
            Some(left_props)
        }
        (Some(Value::Object(props)), _) | (_, Some(Value::Object(props))) => Some(props),
        _ => None,
    };
    if let Some(props) = merged_props {
        left.insert("properties".to_owned(), Value::Object(props));
    }

    let required: Vec<Value> = match (left.remove("required"), right.remove("required")) {
        (Some(Value::Array(left_req)), Some(Value::Array(right_req))) => left_req
            .into_iter()
            .filter(|item| right_req.contains(item))
            .collect(),
        _ => Vec::new(),
    };
    if !required.is_empty() {
        left.insert("required".to_owned(), Value::Array(required));
    }

    let items = match (left.remove("items"), right.remove("items")) {
        (Some(left_items), Some(right_items)) => {
            Some(merge_property_schemas(left_items, right_items))
        }
        (left_items, right_items) => left_items.or(right_items),
    };
    if let Some(items) = items {
        left.insert("items".to_owned(), items);
    }
    if !left.contains_key("description") {
        if let Some(right_desc) = right.remove("description") {
            left.insert("description".to_owned(), right_desc);
        }
    }

    Value::Object(left)
}

fn is_object_schema(map: &Map<String, Value>) -> bool {
    map.get("type").and_then(Value::as_str) == Some("object") || map.contains_key("properties")
}

/// A union branch that only constrains an object, such as `{"required":
/// ["files"]}` or one left empty after stripping `not`, names no other JSON
/// type, so it keeps the object's parameters instead of making it untyped.
fn is_object_constraint(branch: &Map<String, Value>, target_is_object: bool) -> bool {
    let typeless = !["type", "items", "enum"]
        .iter()
        .any(|key| branch.contains_key(*key));
    typeless && (target_is_object || branch.contains_key("required"))
}

fn infer_json_type(value: &Value) -> Option<&'static str> {
    match value {
        Value::String(_) => Some("string"),
        Value::Bool(_) => Some("boolean"),
        Value::Number(num) => {
            if num.is_i64() || num.is_u64() {
                Some("integer")
            } else {
                Some("number")
            }
        }
        Value::Array(_) => Some("array"),
        Value::Object(_) => Some("object"),
        Value::Null => None,
    }
}

fn dedup_string_array(items: Vec<Value>) -> Vec<Value> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for item in items {
        if let Value::String(text) = item {
            if seen.insert(text.clone()) {
                out.push(Value::String(text));
            }
        }
    }
    out
}

fn fit_wire_budget(tools: &mut [RuntimeToolSpec], budget_bytes: usize) {
    if serialized_wire_bytes(tools) <= budget_bytes {
        return;
    }

    // Pass 1: drop nested property descriptions inside inputSchema while
    // preserving every tool description and every parameter name/type/enum/required.
    for tool in tools.iter_mut() {
        strip_schema_descriptions(&mut tool.input_schema);
    }
    if serialized_wire_bytes(tools) <= budget_bytes {
        return;
    }

    // Pass 2: shorten tool descriptions to the longest cap that fits while
    // every nested parameter stays declared. Pruning deep object schemas
    // (depth 4, then 3; array->items wrappers do not count as object depth) is
    // only the overflow fallback when the shortest useful descriptions still
    // do not fit.
    let original_descs: Vec<String> = tools.iter().map(|tool| tool.description.clone()).collect();
    let longest = original_descs
        .iter()
        .map(|desc| desc.chars().count())
        .max()
        .unwrap_or(0)
        .max(MIN_DESCRIPTION_CHARS);
    for prune_depth in [None, Some(4usize), Some(3usize)] {
        if let Some(max_obj_depth) = prune_depth {
            for tool in tools.iter_mut() {
                prune_object_depth(&mut tool.input_schema, max_obj_depth, 0);
            }
        }
        if fit_description_cap(
            tools,
            &original_descs,
            MIN_DESCRIPTION_CHARS,
            longest,
            budget_bytes,
        ) {
            return;
        }
    }

    // Pass 3: descriptions below the useful minimum on the pruned catalog.
    if fit_description_cap(
        tools,
        &original_descs,
        0,
        MIN_DESCRIPTION_CHARS,
        budget_bytes,
    ) {
        return;
    }

    // Pass 4 (safety net for very large catalogs with browser + computer + app
    // tools): prune nested objects at depth 2 on the largest tools first while
    // keeping every tool's top-level parameters intact.
    let mut order: Vec<usize> = (0..tools.len()).collect();
    order.sort_by(|&a, &b| tool_wire_bytes(&tools[b]).cmp(&tool_wire_bytes(&tools[a])));
    for index in order {
        prune_object_depth(&mut tools[index].input_schema, 2, 0);
        if serialized_wire_bytes(tools) <= budget_bytes {
            return;
        }
    }
}

/// Truncates every tool description to the longest cap in `shortest..=longest`
/// under which the catalog fits `budget_bytes`, and returns false (leaving the
/// `shortest` cap applied) when even `shortest` does not fit.
fn fit_description_cap(
    tools: &mut [RuntimeToolSpec],
    original_descs: &[String],
    shortest: usize,
    longest: usize,
    budget_bytes: usize,
) -> bool {
    let apply = |tools: &mut [RuntimeToolSpec], cap: usize| {
        for (tool, original) in tools.iter_mut().zip(original_descs) {
            tool.description = truncate_description(original, cap);
        }
    };
    apply(tools, shortest);
    if serialized_wire_bytes(tools) > budget_bytes {
        return false;
    }
    let (mut fits, mut over) = (shortest, longest + 1);
    while over - fits > 1 {
        let cap = fits + (over - fits) / 2;
        apply(tools, cap);
        if serialized_wire_bytes(tools) <= budget_bytes {
            fits = cap;
        } else {
            over = cap;
        }
    }
    apply(tools, fits);
    true
}

fn strip_schema_descriptions(node: &mut Value) {
    let Value::Object(map) = node else {
        return;
    };
    map.remove("description");
    if let Some(Value::Object(props)) = map.get_mut("properties") {
        for prop_schema in props.values_mut() {
            strip_schema_descriptions(prop_schema);
        }
    }
    if let Some(items) = map.get_mut("items") {
        strip_schema_descriptions(items);
    }
}

fn prune_object_depth(node: &mut Value, max_obj_depth: usize, obj_depth: usize) {
    let Value::Object(map) = node else {
        return;
    };
    if is_object_schema(map) && obj_depth >= max_obj_depth {
        *node = json!({ "type": "object" });
        return;
    }
    if let Some(Value::Object(props)) = map.get_mut("properties") {
        for prop_schema in props.values_mut() {
            prune_object_depth(prop_schema, max_obj_depth, obj_depth + 1);
        }
    }
    if let Some(items) = map.get_mut("items") {
        // Array element schemas share the enclosing property's object depth so
        // parameters like `workers: [{name, brief}]` and `choices: [{id, label}]`
        // keep their item fields intact.
        prune_object_depth(items, max_obj_depth, obj_depth);
    }
}

fn collapse_whitespace(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut in_space = false;
    for ch in input.trim().chars() {
        if ch.is_whitespace() {
            if !in_space {
                out.push(' ');
                in_space = true;
            }
        } else {
            out.push(ch);
            in_space = false;
        }
    }
    out
}

fn truncate_description(input: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    if input.chars().count() <= max_chars {
        return input.to_owned();
    }
    if max_chars <= 3 {
        return input.chars().take(max_chars).collect();
    }
    let keep = max_chars - 3;
    let prefix: String = input.chars().take(keep).collect();
    if let Some(space_idx) = prefix.rfind(' ') {
        if prefix[..space_idx].chars().count() * 10 >= keep * 6 {
            return format!("{}...", &prefix[..space_idx]);
        }
    }
    format!("{prefix}...")
}

#[cfg(feature = "test-group-surface")]
#[cfg(test)]
mod tests {
    use super::*;

    fn has_forbidden_keyword(value: &Value) -> Option<String> {
        match value {
            Value::Object(map) => {
                for (key, child) in map {
                    if STRIP_SCHEMA_KEYS.contains(&key.as_str())
                        || matches!(key.as_str(), "oneOf" | "anyOf" | "allOf" | "const")
                    {
                        return Some(key.clone());
                    }
                    if key == "type" && child.is_array() {
                        return Some("type:array".to_owned());
                    }
                    if key == "properties" {
                        if let Value::Object(props) = child {
                            for prop_schema in props.values() {
                                if let Some(found) = has_forbidden_keyword(prop_schema) {
                                    return Some(found);
                                }
                            }
                        }
                        continue;
                    }
                    if let Some(found) = has_forbidden_keyword(child) {
                        return Some(found);
                    }
                }
                None
            }
            Value::Array(items) => items.iter().find_map(has_forbidden_keyword),
            _ => None,
        }
    }

    #[test]
    fn strips_unsupported_keywords_and_flattens_unions() {
        let raw = json!({
            "type": "object",
            "additionalProperties": false,
            "required": ["origin", "command", "use_binding"],
            "properties": {
                "origin": { "type": ["string", "null"], "minLength": 1, "maxLength": 128 },
                "timeout_seconds": { "type": "integer", "minimum": 1, "maximum": 600, "default": 60 },
                "argv": { "type": "array", "items": { "type": "string" }, "minItems": 1, "maxItems": 64, "uniqueItems": true },
                "env": { "type": "object", "additionalProperties": { "type": "string" }, "maxProperties": 16 },
                "command": {
                    "oneOf": [
                        { "type": "string", "minLength": 1 },
                        { "type": "array", "items": { "type": "string" }, "minItems": 1 }
                    ]
                },
                "use_binding": {
                    "type": "object",
                    "additionalProperties": false,
                    "required": ["target"],
                    "properties": {
                        "target": {
                            "oneOf": [
                                {
                                    "type": "object",
                                    "required": ["kind", "name"],
                                    "properties": {
                                        "kind": { "const": "command_environment" },
                                        "name": { "type": "string" }
                                    },
                                    "additionalProperties": false
                                },
                                {
                                    "type": "object",
                                    "required": ["kind", "path"],
                                    "properties": {
                                        "kind": { "const": "file" },
                                        "path": { "type": "string" }
                                    },
                                    "additionalProperties": false
                                }
                            ]
                        }
                    }
                }
            }
        });

        let normalized = normalize_root_input_schema(raw);
        assert_eq!(has_forbidden_keyword(&normalized), None);
        assert_eq!(normalized["properties"]["origin"]["type"], "string");
        assert_eq!(
            normalized["properties"]["timeout_seconds"]["type"],
            "integer"
        );
        assert_eq!(normalized["properties"]["command"], json!({}));
        let target = &normalized["properties"]["use_binding"]["properties"]["target"];
        assert_eq!(target["type"], "object");
        assert_eq!(
            target["properties"]["kind"]["enum"],
            json!(["command_environment", "file"])
        );
        assert_eq!(target["properties"]["name"]["type"], "string");
        assert_eq!(target["properties"]["path"]["type"], "string");
        assert_eq!(target["required"], json!(["kind"]));
    }

    #[test]
    fn constraint_only_union_branches_keep_object_parameters() {
        let upload = crate::transport::runtime_tools::slice_runtime_tool_specs()
            .into_iter()
            .find(|spec| spec.name == crate::transport::runtime_tools::SLICE_BROWSER_UPLOAD_TOOL)
            .expect("slice browser upload tool spec");
        let normalized = normalize_root_input_schema(upload.input_schema);
        assert_eq!(has_forbidden_keyword(&normalized), None);
        assert_eq!(
            normalized,
            json!({
                "type": "object",
                "required": ["field_id"],
                "properties": {
                    "field_id": { "type": "string" },
                    "artifact_ids": { "type": "array", "items": { "type": "string" } },
                    "files": { "type": "array", "items": { "type": "string" } }
                }
            })
        );

        // allOf requirements still apply; a branch emptied by stripping `not`
        // is an object branch too, so the object keeps its parameters.
        let normalized = normalize_root_input_schema(json!({
            "type": "object",
            "properties": { "a": { "type": "string" }, "b": { "type": "integer" } },
            "allOf": [{ "required": ["a"] }],
            "anyOf": [{ "not": { "required": ["b"] } }, { "required": ["b"] }]
        }));
        assert_eq!(
            normalized,
            json!({
                "type": "object",
                "required": ["a"],
                "properties": { "a": { "type": "string" }, "b": { "type": "integer" } }
            })
        );
    }

    #[test]
    fn nullable_array_unions_keep_their_items() {
        let mut response = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "result": { "tools": [{
                "name": "search",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "tags": {
                            "anyOf": [
                                { "type": "array", "items": { "type": "string" } },
                                { "type": "null" }
                            ],
                            "default": null
                        },
                        "filters": {
                            "anyOf": [
                                { "type": "array", "items": {
                                    "type": "object",
                                    "properties": { "field": { "type": "string" } },
                                    "required": ["field"]
                                } },
                                { "type": "array", "items": {
                                    "type": "object",
                                    "properties": { "value": { "type": "integer" } }
                                } },
                                { "type": "null" }
                            ]
                        }
                    }
                }
            }] }
        });
        normalize_proxy_tools_list_response(&mut response);
        let props = &response["result"]["tools"][0]["inputSchema"]["properties"];
        assert_eq!(
            props["tags"],
            json!({ "type": "array", "items": { "type": "string" } })
        );
        assert_eq!(
            props["filters"],
            json!({ "type": "array", "items": {
                "type": "object",
                "properties": { "field": { "type": "string" }, "value": { "type": "integer" } }
            } })
        );
    }

    #[test]
    fn merged_union_properties_keep_nested_properties_and_items() {
        let branch_with_fields = json!({ "type": "object", "properties": {
            "kind": { "const": "a" },
            "options": {
                "type": "object",
                "properties": { "depth": { "type": "integer" } },
                "required": ["depth"]
            },
            "rows": { "type": "array", "items": {
                "type": "object", "properties": { "x": { "type": "string" } }
            } }
        } });
        let bare_branch = json!({ "type": "object", "properties": {
            "kind": { "const": "b" },
            "options": { "type": "object" },
            "rows": { "type": "array", "items": {
                "type": "object", "properties": { "y": { "type": "string" } }
            } }
        } });
        for branches in [
            json!([branch_with_fields.clone(), bare_branch.clone()]),
            json!([bare_branch, branch_with_fields]),
        ] {
            let normalized = normalize_root_input_schema(json!({
                "type": "object",
                "properties": { "target": { "oneOf": branches } }
            }));
            let target = &normalized["properties"]["target"];
            assert_eq!(
                target["properties"]["options"],
                json!({ "type": "object", "properties": { "depth": { "type": "integer" } } })
            );
            assert_eq!(
                target["properties"]["rows"],
                json!({ "type": "array", "items": { "type": "object", "properties": {
                    "x": { "type": "string" }, "y": { "type": "string" }
                } } })
            );
        }
    }

    #[test]
    fn nullable_enums_drop_the_null_value() {
        let normalized = normalize_root_input_schema(json!({
            "type": "object",
            "properties": {
                "state": {
                    "type": ["string", "null"],
                    "enum": ["auto", "manual", "off", null],
                    "description": "null resets to inherited state"
                },
                "mode": { "anyOf": [{ "type": "string", "enum": ["a", "b"] }, { "const": null }] },
                "only_null": { "type": "string", "enum": [null] }
            }
        }));
        let props = &normalized["properties"];
        assert_eq!(
            props["state"],
            json!({
                "type": "string",
                "enum": ["auto", "manual", "off"],
                "description": "null resets to inherited state"
            })
        );
        assert_eq!(
            props["mode"],
            json!({ "type": "string", "enum": ["a", "b"] })
        );
        assert_eq!(props["only_null"], json!({ "type": "string" }));
    }

    #[test]
    fn small_catalog_preserves_full_descriptions_while_large_catalog_fits_budget() {
        let small = vec![RuntimeToolSpec {
            name: "chariox_vault_use_env".to_owned(),
            description: "Run one command with Vault values injected.".to_owned(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "origin": { "type": "string", "description": "Service origin URL" }
                },
                "required": ["origin"]
            }),
        }];
        let normalized_small = normalize_tool_specs(small);
        assert_eq!(
            normalized_small[0].description,
            "Run one command with Vault values injected."
        );
        assert_eq!(
            normalized_small[0].input_schema["properties"]["origin"]["description"],
            "Service origin URL"
        );

        let large: Vec<RuntimeToolSpec> = (0..180)
            .map(|index| RuntimeToolSpec {
                name: format!("chariox_tool_{index:03}"),
                description: format!(
                    "Long description for tool {index} explaining every possible detail, flag, retry rule, and edge case in great length so raw bytes exceed agy budget."
                ),
                input_schema: json!({
                    "type": "object",
                    "additionalProperties": false,
                    "properties": {
                        "a": { "type": "string", "minLength": 1, "description": "Verbose property explanation" },
                        "b": { "type": "integer", "minimum": 1, "maximum": 100, "default": 10 }
                    },
                    "required": ["a"]
                }),
            })
            .collect();
        let normalized_large = normalize_tool_specs(large);
        assert_eq!(normalized_large.len(), 180);
        assert!(
            serialized_wire_bytes(&normalized_large) <= ANTIGRAVITY_WIRE_BUDGET_BYTES,
            "large catalog exceeded Antigravity budget: {}",
            serialized_wire_bytes(&normalized_large)
        );
        for tool in &normalized_large {
            assert_eq!(has_forbidden_keyword(&tool.input_schema), None);
            assert!(tool.input_schema["properties"]["a"].is_object());
            assert!(tool.input_schema["properties"]["b"].is_object());
        }
    }

    #[test]
    fn proxy_tools_list_normalizes_schemas_in_place() {
        let mut response = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "result": {
                "tools": [
                    {
                        "name": "secret_echo",
                        "description": "Echo   secret",
                        "inputSchema": {
                            "type": "object",
                            "additionalProperties": false,
                            "properties": {
                                "count": { "type": "integer", "minimum": 1, "default": 1 }
                            }
                        }
                    }
                ]
            }
        });
        normalize_proxy_tools_list_response(&mut response);
        let tool = &response["result"]["tools"][0];
        assert_eq!(tool["description"], "Echo secret");
        assert_eq!(has_forbidden_keyword(&tool["inputSchema"]), None);
        assert_eq!(
            tool["inputSchema"]["properties"]["count"]["type"],
            "integer"
        );
    }
}
