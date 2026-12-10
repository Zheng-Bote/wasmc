use serde_json::Value;

use crate::error::PolicyError;

/// Validates tool arguments against `input_schema_json` (JSON Schema Draft 2020-12),
/// enforcing `additionalProperties: false` by default on object schemas to reject
/// unrecognized ("zombie") parameters.
pub fn validate_tool_input(input_schema_json: &str, input: &Value) -> Result<(), PolicyError> {
    let mut schema: Value = serde_json::from_str(input_schema_json)
        .map_err(|e| PolicyError::Validation(format!("tool inputSchema is invalid JSON: {e}")))?;

    enforce_no_zombie_properties(&mut schema);

    let validator = jsonschema::validator_for(&schema).map_err(|e| {
        PolicyError::Validation(format!("tool inputSchema failed compilation: {e}"))
    })?;

    let errors: Vec<String> = validator
        .iter_errors(input)
        .map(|err| {
            let path = err.instance_path().to_string();
            if path.is_empty() {
                err.to_string()
            } else {
                format!("{path}: {err}")
            }
        })
        .collect();

    if !errors.is_empty() {
        return Err(PolicyError::Validation(format!(
            "argument validation failed: {}",
            errors.join("; ")
        )));
    }
    Ok(())
}

/// Recursively adds `"additionalProperties": false` to object schemas that omit it so
/// unknown parameters cannot silently slip through to tool components.
fn enforce_no_zombie_properties(schema: &mut Value) {
    let Some(obj) = schema.as_object_mut() else {
        return;
    };

    let is_object_schema =
        obj.get("type").and_then(Value::as_str) == Some("object") || obj.contains_key("properties");
    if is_object_schema && !obj.contains_key("additionalProperties") {
        obj.insert("additionalProperties".to_owned(), Value::Bool(false));
    }

    if let Some(Value::Object(props)) = obj.get_mut("properties") {
        for prop_schema in props.values_mut() {
            enforce_no_zombie_properties(prop_schema);
        }
    }

    if let Some(items) = obj.get_mut("items") {
        enforce_no_zombie_properties(items);
    }

    for combiner in ["anyOf", "oneOf", "allOf"] {
        if let Some(Value::Array(subschemas)) = obj.get_mut(combiner) {
            for sub in subschemas {
                enforce_no_zombie_properties(sub);
            }
        }
    }

    for defs_key in ["$defs", "definitions"] {
        if let Some(Value::Object(defs)) = obj.get_mut(defs_key) {
            for def in defs.values_mut() {
                enforce_no_zombie_properties(def);
            }
        }
    }
}
