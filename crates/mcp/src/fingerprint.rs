//! Canonical byte strings for a SERVER definition and for a TOOL definition (mcp-plan.md Task 7,
//! docs/design/mcp.md §6.3's two tables). **This module does not hash** (mcp.md §1.3): it
//! returns a `Vec<u8>`, the deterministic, dependency-free serialization the *content* of a
//! fingerprint is built from; `server` (mcp-plan.md Task 11) hashes it with the `sha2` it
//! already has (`EXTERNAL["server"]`). One crate holds the crypto; this crate holds the
//! canonicalization of the thing being hashed.
//!
//! # The two tables, verbatim (mcp.md §6.3)
//!
//! | Kind | Covers |
//! |---|---|
//! | **Server** | server name, transport discriminant, resolved `command` + `args` **or** `url`, the sorted **names** of every `env` key, the sorted **names** of every header |
//! | **Tool** | server name, tool name, tool description, the re-serialized `inputSchema` (§2.6) |
//!
//! **Values are never in the fingerprint.** A rotated API key must not invalidate an approval,
//! and a stored approval must not become a place a credential leaks from (Global Constraint 19).
//! The *set* of variable *names* is in it, because gaining a new header is a definition change a
//! human should see — losing or renaming one is too, which is exactly what changing which
//! *names* are present changes.
//!
//! # The encoding: length-prefixed fields, not a delimiter character
//!
//! mcp-plan.md Task 7 asks for "sorted components with an unambiguous separator." A literal
//! separator byte (`\0`, `\n`, …) is ambiguous the moment a component's own content can contain
//! it — an argv value, a tool description, or a JSON schema can all legally contain any byte a
//! separator might be. This module instead **length-prefixes every field**: a 4-byte big-endian
//! byte count, then the field's own bytes. Two fields `("ab", "cd")` and `("a", "bcd")` produce
//! different byte strings under this scheme (`[0,0,0,2]"ab"[0,0,0,2]"cd"` vs.
//! `[0,0,0,1]"a"[0,0,0,3]"bcd"`) even though a naive `"ab" + "cd" == "a" + "bcd"` concatenation
//! would collide — the property "unambiguous" is asking for, made structural rather than
//! aspirational (no separator byte to smuggle past).
//!
//! Sorted components fall out of the *types* already in scope: `ServerSpec`'s `env` and
//! `headers` are `BTreeMap<String, String>` (`config.rs`'s own determinism ruling, Global
//! Constraint 2), so iterating `.keys()` already yields names in sorted order — there is no
//! separate sort step to get wrong. `args`, by contrast, is a `Vec` and is **not** re-sorted:
//! argv order is semantically load-bearing (`--flag value1 value2` is not `--flag value2 value1`
//! to the program being run), and mcp.md §6.3's table only asks env/header *names* to be sorted.

use serde_json::Value;

use crate::config::{ServerSpec, Transport};

/// Appends `bytes`'s length (as a 4-byte big-endian `u32`) then `bytes` itself. The one place
/// this module's length-prefix encoding is implemented — every field pushed below routes through
/// this function (or [`push_str`], which is a thin wrapper over it), so the encoding is provably
/// applied uniformly rather than by convention.
fn push_bytes(buf: &mut Vec<u8>, bytes: &[u8]) {
    let len = u32::try_from(bytes.len()).unwrap_or(u32::MAX);
    buf.extend_from_slice(&len.to_be_bytes());
    buf.extend_from_slice(bytes);
}

/// [`push_bytes`] for a `&str` field.
fn push_str(buf: &mut Vec<u8>, s: &str) {
    push_bytes(buf, s.as_bytes());
}

/// Appends a presence tag (`0` for `None`, `1` for `Some`) then, when present, the field itself
/// — so `None` and `Some("")` never collapse to the same bytes (an absent tool description and
/// an explicitly empty one are different definitions, however unlikely the latter is in
/// practice).
fn push_optional_str(buf: &mut Vec<u8>, s: Option<&str>) {
    match s {
        Some(value) => {
            buf.push(1);
            push_str(buf, value);
        }
        None => buf.push(0),
    }
}

/// Canonical bytes for a **server** definition (mcp.md §6.3's first table): `name`, the
/// transport discriminant, the resolved `command`+`args` (stdio) or `url` (http), and the sorted
/// **names** of every `env` key or header — never a value (Global Constraint 19). Byte-stable
/// across two calls with an equivalent `spec`, and sensitive to every field the table names:
/// changing an arg, adding/removing/renaming an env var or header, or switching transport all
/// change the result. Changing only an `env`/header **value** does not (this crate's own tests
/// prove both directions).
#[must_use]
pub fn server_bytes(name: &str, spec: &ServerSpec) -> Vec<u8> {
    let mut buf = Vec::new();
    push_str(&mut buf, name);
    match &spec.transport {
        Transport::Stdio { command, args, env } => {
            push_str(&mut buf, "stdio");
            push_str(&mut buf, command);
            // `args`' own length is pushed first so a caller can never reinterpret a shifted
            // boundary between two adjacent variable-length fields as a different args list —
            // belt-and-suspenders alongside the length-prefixing every individual field already
            // gets.
            push_bytes(&mut buf, &(args.len() as u32).to_be_bytes());
            for arg in args {
                push_str(&mut buf, arg);
            }
            push_bytes(&mut buf, &(env.len() as u32).to_be_bytes());
            for key in env.keys() {
                // `BTreeMap::keys()` already yields sorted order (mcp.md §4.4, Global
                // Constraint 2) — no separate sort step. Names only, never `env[key]`.
                push_str(&mut buf, key);
            }
        }
        Transport::Http { url, headers } => {
            push_str(&mut buf, "http");
            push_str(&mut buf, url);
            push_bytes(&mut buf, &(headers.len() as u32).to_be_bytes());
            for key in headers.keys() {
                push_str(&mut buf, key);
            }
        }
    }
    buf
}

/// Canonical bytes for a **tool** definition (mcp.md §6.3's second table): `server_name`,
/// `tool_name`, `description` and the re-serialized `input_schema`. `input_schema` is passed
/// through `serde_json`'s own serializer rather than re-hashed as raw text — `serde_json::Map`
/// is `BTreeMap`-backed in this workspace (no `preserve_order` feature anywhere in `Cargo.lock`,
/// mcp.md §2.6), so two `Value`s that are the same schema with differently-ordered keys on the
/// wire produce identical bytes here, which is the intended property: a server re-sending the
/// same schema with its keys shuffled must not look like a definition change.
#[must_use]
pub fn tool_bytes(
    server_name: &str,
    tool_name: &str,
    description: Option<&str>,
    input_schema: &Value,
) -> Vec<u8> {
    let mut buf = Vec::new();
    push_str(&mut buf, server_name);
    push_str(&mut buf, tool_name);
    push_optional_str(&mut buf, description);
    let schema_bytes =
        serde_json::to_vec(input_schema).expect("a parsed serde_json::Value always re-serializes");
    push_bytes(&mut buf, &schema_bytes);
    buf
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    fn stdio_spec(command: &str, args: &[&str], env: &[(&str, &str)]) -> ServerSpec {
        ServerSpec {
            transport: Transport::Stdio {
                command: command.to_string(),
                args: args.iter().map(|s| s.to_string()).collect(),
                env: env
                    .iter()
                    .map(|(k, v)| (k.to_string(), v.to_string()))
                    .collect::<BTreeMap<_, _>>(),
            },
        }
    }

    fn http_spec(url: &str, headers: &[(&str, &str)]) -> ServerSpec {
        ServerSpec {
            transport: Transport::Http {
                url: url.to_string(),
                headers: headers
                    .iter()
                    .map(|(k, v)| (k.to_string(), v.to_string()))
                    .collect::<BTreeMap<_, _>>(),
            },
        }
    }

    // ---- byte-stable across two builds of the same spec ----

    #[test]
    fn server_bytes_are_stable_across_two_builds_of_the_same_spec() {
        let spec = stdio_spec("run", &["--flag"], &[("A", "1")]);
        assert_eq!(server_bytes("s", &spec), server_bytes("s", &spec));
    }

    #[test]
    fn tool_bytes_are_stable_across_two_builds_of_the_same_definition() {
        let schema = serde_json::json!({"type": "object", "properties": {}});
        assert_eq!(
            tool_bytes("s", "t", Some("desc"), &schema),
            tool_bytes("s", "t", Some("desc"), &schema)
        );
    }

    // ---- server_bytes differ when the schema^H^H^H^H^H (n/a) -- args, an env var NAME, or the
    // command changes; identical when only an env var's VALUE changes ----

    #[test]
    fn server_bytes_differ_when_an_arg_changes() {
        let a = stdio_spec("run", &["--x"], &[]);
        let b = stdio_spec("run", &["--y"], &[]);
        assert_ne!(server_bytes("s", &a), server_bytes("s", &b));
    }

    #[test]
    fn server_bytes_differ_when_the_command_changes() {
        let a = stdio_spec("run-a", &[], &[]);
        let b = stdio_spec("run-b", &[], &[]);
        assert_ne!(server_bytes("s", &a), server_bytes("s", &b));
    }

    #[test]
    fn server_bytes_differ_when_an_env_var_name_changes() {
        let a = stdio_spec("run", &[], &[("A", "1")]);
        let b = stdio_spec("run", &[], &[("B", "1")]);
        assert_ne!(server_bytes("s", &a), server_bytes("s", &b));
    }

    #[test]
    fn server_bytes_differ_when_a_header_name_changes() {
        let a = http_spec("https://example.com", &[("X-One", "v")]);
        let b = http_spec("https://example.com", &[("X-Two", "v")]);
        assert_ne!(server_bytes("s", &a), server_bytes("s", &b));
    }

    #[test]
    fn server_bytes_identical_when_only_an_env_var_value_changes() {
        let a = stdio_spec("run", &[], &[("A", "old-secret")]);
        let b = stdio_spec("run", &[], &[("A", "new-secret")]);
        assert_eq!(
            server_bytes("s", &a),
            server_bytes("s", &b),
            "Constraint 19: only the env var NAME may move the fingerprint, never its value"
        );
    }

    #[test]
    fn server_bytes_identical_when_only_a_header_value_changes() {
        let a = http_spec("https://example.com", &[("Authorization", "Bearer old")]);
        let b = http_spec("https://example.com", &[("Authorization", "Bearer new")]);
        assert_eq!(server_bytes("s", &a), server_bytes("s", &b));
    }

    #[test]
    fn server_bytes_differ_between_stdio_and_http_transports() {
        let a = stdio_spec("run", &[], &[]);
        let b = http_spec("https://example.com", &[]);
        assert_ne!(server_bytes("s", &a), server_bytes("s", &b));
    }

    // ---- tool_bytes differ when a schema, a description, or the tool name changes ----

    #[test]
    fn tool_bytes_differ_when_the_schema_changes() {
        let a = serde_json::json!({"type": "object", "properties": {}});
        let b = serde_json::json!({"type": "object", "properties": {"x": {"type": "string"}}});
        assert_ne!(
            tool_bytes("s", "t", Some("desc"), &a),
            tool_bytes("s", "t", Some("desc"), &b)
        );
    }

    #[test]
    fn tool_bytes_differ_when_the_description_changes() {
        let schema = serde_json::json!({});
        assert_ne!(
            tool_bytes("s", "t", Some("first"), &schema),
            tool_bytes("s", "t", Some("second"), &schema)
        );
    }

    #[test]
    fn tool_bytes_differ_between_no_description_and_an_empty_one() {
        // The presence tag (mcp.md §6.3: a definition change a human should see) -- an absent
        // description and an explicitly empty one are different definitions, not the same bytes.
        let schema = serde_json::json!({});
        assert_ne!(
            tool_bytes("s", "t", None, &schema),
            tool_bytes("s", "t", Some(""), &schema)
        );
    }

    #[test]
    fn tool_bytes_differ_when_the_tool_name_changes() {
        let schema = serde_json::json!({});
        assert_ne!(
            tool_bytes("s", "one", Some("d"), &schema),
            tool_bytes("s", "two", Some("d"), &schema)
        );
    }

    #[test]
    fn tool_bytes_are_insensitive_to_input_schema_key_order() {
        // mcp.md §2.6: `serde_json::Map` is `BTreeMap`-backed, so two semantically identical
        // schemas with differently-ordered keys on the wire must fingerprint identically.
        let a: Value = serde_json::from_str(r#"{"zebra":true,"apple":false}"#).unwrap();
        let b: Value = serde_json::from_str(r#"{"apple":false,"zebra":true}"#).unwrap();
        assert_eq!(
            tool_bytes("s", "t", Some("d"), &a),
            tool_bytes("s", "t", Some("d"), &b)
        );
    }
}
