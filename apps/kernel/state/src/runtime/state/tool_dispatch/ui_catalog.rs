// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Filtering, compact overview, and byte-bounded pagination for `chariox.ui_catalog` (row 2574).
//!
//! Full desktop registrations exceed the 64 KiB MCP text limit when serialized verbatim with every
//! `inputSchema`. This module keeps every `chariox.ui_catalog` response well under that ceiling so
//! agents can always browse all actions, inspect compact parameter signatures, or fetch full
//! schemas by `action`, `prefix`, `query`, or `cursor`/`limit`.

use std::collections::HashSet;

use chariox_app_package::v2::UiActionDeclaration;
use serde::Deserialize;
use serde_json::{json, Map, Value};

use crate::runtime::ui_surface::{refusal, UiSurfaceError, UiTarget};

/// Target serialized JSON ceiling per page, leaving ample headroom below the 64 KiB MCP text limit.
const CATALOG_PAGE_BYTE_BUDGET: usize = 44 * 1024;
/// Fixed reserve for the response envelope (`total`, `returned`, `cursor`, `next_cursor`, `hint`).
const ENVELOPE_OVERHEAD_BYTES: usize = 512;
const COMPACT_HINT: &str = "Required params end with *. Pass action, prefix, query, or include_schemas: true (with cursor) for full inputSchema.";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct CatalogArguments {
    #[serde(default)]
    pub target: UiTarget,
    pub action: Option<String>,
    pub prefix: Option<String>,
    pub query: Option<String>,
    pub include_schemas: Option<bool>,
    #[serde(default)]
    pub cursor: usize,
    pub limit: Option<usize>,
}

pub(super) fn render_catalog(
    registrations: &[UiActionDeclaration],
    args: &CatalogArguments,
) -> Result<Value, UiSurfaceError> {
    if args.limit == Some(0) {
        return Err(refusal("invalid_arguments", "limit must be at least 1"));
    }

    let matched: Vec<&UiActionDeclaration> = registrations
        .iter()
        .filter(|action| matches_filters(action, args))
        .collect();
    let total = matched.len();
    let start = args.cursor.min(total);
    let end = args
        .limit
        .map_or(total, |limit| start.saturating_add(limit).min(total));
    let candidate = &matched[start..end];

    let include_schemas = match args.include_schemas {
        Some(explicit) => explicit,
        None => fits_full_schemas(candidate, CATALOG_PAGE_BYTE_BUDGET),
    };

    let mut page = Vec::new();
    let mut used_bytes = ENVELOPE_OVERHEAD_BYTES;
    for declaration in candidate {
        let entry = if include_schemas {
            serde_json::to_value(declaration).unwrap_or(Value::Null)
        } else {
            compact_action(declaration)
        };
        let entry_bytes = json_len(&entry) + 1;
        if !page.is_empty() && used_bytes.saturating_add(entry_bytes) > CATALOG_PAGE_BYTE_BUDGET {
            break;
        }
        used_bytes = used_bytes.saturating_add(entry_bytes);
        page.push(entry);
    }

    let returned = page.len();
    let next_cursor = (start + returned < total).then_some(start + returned);
    let mut body = Map::new();
    body.insert("actions".into(), Value::Array(page));
    body.insert("total".into(), json!(total));
    body.insert("returned".into(), json!(returned));
    body.insert("cursor".into(), json!(start));
    body.insert("next_cursor".into(), json!(next_cursor));
    body.insert("include_schemas".into(), json!(include_schemas));
    if !include_schemas {
        body.insert("hint".into(), json!(COMPACT_HINT));
    }
    Ok(Value::Object(body))
}

fn matches_filters(action: &UiActionDeclaration, args: &CatalogArguments) -> bool {
    if let Some(exact) = args
        .action
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if action.name != exact {
            return false;
        }
    }
    if let Some(prefix) = args
        .prefix
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let matched = if prefix.contains('.') {
            action.name.starts_with(prefix)
        } else {
            action.name == prefix
                || action
                    .name
                    .strip_prefix(prefix)
                    .is_some_and(|rest| rest.starts_with('.'))
        };
        if !matched {
            return false;
        }
    }
    if let Some(query) = args
        .query
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let needle = query.to_ascii_lowercase();
        let in_name = action.name.to_ascii_lowercase().contains(&needle);
        let in_desc = action.description.to_ascii_lowercase().contains(&needle);
        if !in_name && !in_desc {
            return false;
        }
    }
    true
}

fn fits_full_schemas(actions: &[&UiActionDeclaration], budget: usize) -> bool {
    let mut used = ENVELOPE_OVERHEAD_BYTES;
    for action in actions {
        used = used.saturating_add(json_len(action) + 1);
        if used > budget {
            return false;
        }
    }
    true
}

fn json_len<T: serde::Serialize + ?Sized>(value: &T) -> usize {
    serde_json::to_vec(value).map_or(usize::MAX, |bytes| bytes.len())
}

fn compact_action(action: &UiActionDeclaration) -> Value {
    let required: HashSet<&str> = action
        .input_schema
        .get("required")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    let mut params = Map::new();
    if let Some(props) = action
        .input_schema
        .get("properties")
        .and_then(Value::as_object)
    {
        for (name, schema) in props {
            let key = if required.contains(name.as_str()) {
                format!("{name}*")
            } else {
                name.clone()
            };
            params.insert(key, Value::String(compact_field_type(schema)));
        }
    }
    json!({
        "name": action.name,
        "description": action.description,
        "params": params,
    })
}

fn compact_field_type(schema: &Value) -> String {
    if let Some(values) = schema.get("enum").and_then(Value::as_array) {
        if !values.is_empty() && values.len() <= 8 {
            let labels: Option<Vec<String>> = values
                .iter()
                .map(|v| match v {
                    Value::String(s) => Some(s.clone()),
                    Value::Number(n) => Some(n.to_string()),
                    Value::Bool(b) => Some(b.to_string()),
                    _ => None,
                })
                .collect();
            if let Some(labels) = labels {
                let joined = labels.join("|");
                if joined.len() <= 60 {
                    return joined;
                }
            }
        }
        return "enum".to_owned();
    }
    match schema.get("type") {
        Some(Value::String(kind)) if kind == "array" => {
            if let Some(item_kind) = schema
                .get("items")
                .and_then(|items| items.get("type"))
                .and_then(Value::as_str)
            {
                format!("array<{item_kind}>")
            } else {
                "array".to_owned()
            }
        }
        Some(Value::String(kind)) => kind.clone(),
        Some(Value::Array(kinds)) => {
            let joined: Vec<&str> = kinds.iter().filter_map(Value::as_str).collect();
            if joined.is_empty() {
                "any".to_owned()
            } else {
                joined.join("|")
            }
        }
        _ => "any".to_owned(),
    }
}
