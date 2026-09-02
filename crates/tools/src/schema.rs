//! JSON Schema authoring for `Tool::input_schema` (spec §3).
//!
//! No `schemars`, no raw `json!` literals per tool: every schema is assembled from these
//! primitives so the invariants that matter (`additionalProperties: false`, non-empty
//! descriptions, `required` ⊆ `properties`, deterministic serialization) hold for all six
//! tools without being re-checked by hand.

use serde_json::{Map, Value, json};

/// An object schema with `additionalProperties: false` and the given required keys.
///
/// # Panics
/// If a name in `required` is not among `properties` — a bug in a `const`-shaped call site,
/// caught by the first test that builds the schema.
pub fn object(properties: &[(&str, Value)], required: &[&str]) -> Value {
    let names: Vec<&str> = properties.iter().map(|(name, _)| *name).collect();
    for req in required {
        assert!(
            names.contains(req),
            "schema::object: required key {req:?} is not among properties {names:?}"
        );
    }
    let mut props = Map::new();
    for (name, schema) in properties {
        props.insert((*name).to_string(), schema.clone());
    }
    json!({
        "type": "object",
        "additionalProperties": false,
        "properties": Value::Object(props),
        "required": required,
    })
}

/// A string-typed property with a model-facing description.
pub fn string(description: &str) -> Value {
    json!({ "type": "string", "description": description })
}

/// An integer-typed property with a model-facing description and an inclusive minimum.
pub fn integer(description: &str, minimum: i64) -> Value {
    json!({ "type": "integer", "description": description, "minimum": minimum })
}

/// A boolean-typed property with a model-facing description.
pub fn boolean(description: &str) -> Value {
    json!({ "type": "boolean", "description": description })
}

/// A string property constrained to a fixed set of variants, e.g. grep's `mode`.
pub fn string_enum(description: &str, variants: &[&str]) -> Value {
    json!({ "type": "string", "description": description, "enum": variants })
}

/// An array-typed property whose elements each follow `items` (e.g. `todo`'s `todos`, an array
/// of `{ content, status }` objects — docs/design/todo.md §2.1). `items` is itself built from
/// this module's own primitives, so an array of objects is `array(desc, object(...))`.
///
/// `#[allow(dead_code)]`: its only non-test caller, `Todo::input_schema`, is reachable only
/// through a `Todo` no non-test code constructs yet — todo-plan.md Task 3 appends `Todo` to
/// `catalog()`, which is what makes this live. Exercised directly by this module's own tests
/// today.
#[allow(dead_code)]
pub fn array(description: &str, items: Value) -> Value {
    json!({ "type": "array", "description": description, "items": items })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[should_panic(expected = "not among properties")]
    fn object_panics_on_required_key_absent_from_properties() {
        object(&[("path", string("a path"))], &["path", "missing"]);
    }

    #[test]
    fn object_has_additional_properties_false() {
        let schema = object(&[("path", string("a path"))], &["path"]);
        assert_eq!(schema["additionalProperties"], Value::Bool(false));
        assert_eq!(schema["type"], Value::String("object".to_string()));
    }

    #[test]
    fn object_serializes_deterministically_across_calls() {
        let build = || {
            object(
                &[
                    ("path", string("a path")),
                    ("offset", integer("an offset", 1)),
                    ("flag", boolean("a flag")),
                    ("mode", string_enum("a mode", &["a", "b"])),
                ],
                &["path"],
            )
        };
        let a = serde_json::to_string(&build()).unwrap();
        let b = serde_json::to_string(&build()).unwrap();
        assert_eq!(a, b);
    }

    #[test]
    fn required_may_be_empty() {
        let schema = object(&[("path", string("a path"))], &[]);
        assert_eq!(schema["required"], Value::Array(vec![]));
    }

    #[test]
    fn array_wraps_items_with_type_and_description() {
        let schema = array("a list of paths", string("one path"));
        assert_eq!(schema["type"], Value::String("array".to_string()));
        assert_eq!(
            schema["description"],
            Value::String("a list of paths".to_string())
        );
        assert_eq!(schema["items"], string("one path"));
    }

    #[test]
    fn array_of_objects_serializes_deterministically_across_calls() {
        let build = || {
            array(
                "todos",
                object(
                    &[
                        ("content", string("text")),
                        ("status", string_enum("state", &["a", "b"])),
                    ],
                    &["content", "status"],
                ),
            )
        };
        let a = serde_json::to_string(&build()).unwrap();
        let b = serde_json::to_string(&build()).unwrap();
        assert_eq!(a, b);
    }
}
