use jsonschema::JSONSchema;
use serde_json::Value;

pub fn validate_json_output_schema(
    schema_label: &str,
    schema_value: &Value,
    handoff_json: &str,
) -> Result<(), String> {
    let output_value = serde_json::from_str::<Value>(handoff_json)
        .map_err(|error| format!("output is not valid JSON: {error}"))?;
    let compiled = JSONSchema::options()
        .with_draft(jsonschema::Draft::Draft7)
        .compile(schema_value)
        .map_err(|error| format!("schema `{schema_label}` failed to compile: {error}"))?;
    if let Err(errors) = compiled.validate(&output_value) {
        let message = errors
            .into_iter()
            .next()
            .map(|error| error.to_string())
            .unwrap_or_else(|| "schema validation failed".to_string());
        return Err(message);
    }
    Ok(())
}

pub fn validate_workflow_handoff_schema(
    schema_ref: &str,
    handoff_json: &str,
) -> Result<(), String> {
    let schema_source = std::fs::read_to_string(schema_ref)
        .map_err(|error| format!("schema ref `{schema_ref}` could not be read: {error}"))?;
    let schema_value = serde_json::from_str::<Value>(&schema_source)
        .map_err(|error| format!("schema ref `{schema_ref}` is not valid JSON: {error}"))?;
    validate_json_output_schema(schema_ref, &schema_value, handoff_json)
}

/// Validates that an MCP tool `input_schema` is accepted by strict upstream
/// providers (notably Anthropic's Messages API, which requires a JSON Schema
/// Draft 2020-12 root object with `properties` and rejects top-level `oneOf`,
/// `anyOf`, `allOf`, and `not`).
#[cfg(any(test, feature = "test-support"))]
pub fn validate_provider_tool_input_schema(
    tool_name: &str,
    schema: &Value,
) -> Result<(), String> {
    let Some(object) = schema.as_object() else {
        return Err(format!(
            "tool `{tool_name}` input_schema must be a JSON object"
        ));
    };
    if object.get("type").and_then(Value::as_str) != Some("object") {
        return Err(format!(
            "tool `{tool_name}` input_schema must declare top-level `\"type\": \"object\"`"
        ));
    }
    if !object.get("properties").is_some_and(Value::is_object) {
        return Err(format!(
            "tool `{tool_name}` input_schema must declare a top-level `properties` object"
        ));
    }
    for forbidden in ["oneOf", "anyOf", "allOf", "not"] {
        if object.contains_key(forbidden) {
            return Err(format!(
                "tool `{tool_name}` input_schema must not use top-level `{forbidden}`"
            ));
        }
    }
    JSONSchema::options()
        .with_draft(jsonschema::Draft::Draft202012)
        .compile(schema)
        .map_err(|error| {
            format!("tool `{tool_name}` input_schema is not valid JSON Schema: {error}")
        })?;
    Ok(())
}

/// Normalizes a minimal object schema (`{}` or `{"type": "object"}`) into the
/// explicit `{"type": "object", "properties": {}}` shape strict providers require.
pub fn normalize_provider_tool_input_schema(mut schema: Value) -> Value {
    if let Some(object) = schema.as_object_mut() {
        if object.is_empty() {
            object.insert("type".into(), Value::String("object".into()));
            object.insert("properties".into(), Value::Object(serde_json::Map::new()));
        } else if object.get("type").and_then(Value::as_str) == Some("object")
            && !object.contains_key("properties")
        {
            object.insert("properties".into(), Value::Object(serde_json::Map::new()));
        }
    }
    schema
}
