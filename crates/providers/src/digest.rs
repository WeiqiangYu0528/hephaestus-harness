//! A change-detector digest, not a security primitive (spec §4.4).

/// FNV-1a 64. Fifteen lines, no dependency, and a **change detector, not a security
/// primitive**: it is compared against exactly one prior value, where a collision costs a
/// missed *attribution* and never a wrong answer (spec §4.4).
///
/// `std::hash::DefaultHasher` is deliberately rejected: its output is not stable across Rust
/// releases, which would make a digest recorded in a log meaningless on the next toolchain.
pub fn fnv1a_64(bytes: &[u8]) -> u64 {
    const OFFSET_BASIS: u64 = 0xcbf2_9ce4_8422_2325;
    const PRIME: u64 = 0x0000_0100_0000_01b3;

    let mut hash = OFFSET_BASIS;
    for &byte in bytes {
        hash ^= byte as u64;
        hash = hash.wrapping_mul(PRIME);
    }
    hash
}

/// Byte-deterministic digest of a JSON value.
///
/// `serde_json::Map` is a `BTreeMap`, so object keys serialize **sorted**, not in insertion
/// order — which is what the tests pin. The hazard is `serde_json`'s `preserve_order` feature:
/// it swaps the `Map` for an `IndexMap`, and because Cargo unifies features across the
/// workspace, ANY crate enabling it would silently change every digest here without touching a
/// line of this code. `digest_json_key_order_is_sorted` exists so that unification is a red
/// test rather than a mystery in the metrics.
pub fn digest_json(value: &serde_json::Value) -> u64 {
    let bytes = serde_json::to_vec(value).unwrap_or_default();
    fnv1a_64(&bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fnv1a_golden_vectors() {
        // Published FNV-1a 64 test vectors.
        assert_eq!(fnv1a_64(b""), 0xcbf2_9ce4_8422_2325);
        assert_eq!(fnv1a_64(b"a"), 0xaf63_dc4c_8601_ec8c);
        assert_eq!(fnv1a_64(b"foobar"), 0x8594_4171_f739_67e8);
    }

    #[test]
    fn digest_json_is_deterministic() {
        let a = serde_json::json!({"b": 1, "a": 2});
        let b = serde_json::json!({"a": 2, "b": 1});
        assert_eq!(digest_json(&a), digest_json(&b));
    }

    #[test]
    fn digest_json_distinguishes_different_values() {
        let a = serde_json::json!({"a": 1});
        let b = serde_json::json!({"a": 2});
        assert_ne!(digest_json(&a), digest_json(&b));
    }

    /// `serde_json::Map` is a `BTreeMap`: keys serialize sorted, regardless of insertion
    /// order. Builds one object inserting `"z"` before `"a"` and asserts the serialized bytes
    /// come out sorted — a red test the day any workspace crate enables `preserve_order`
    /// (spec §4.4).
    #[test]
    fn digest_json_key_order_is_sorted() {
        let mut map = serde_json::Map::new();
        map.insert("z".to_string(), serde_json::json!(1));
        map.insert("a".to_string(), serde_json::json!(2));
        let value = serde_json::Value::Object(map);
        let bytes = serde_json::to_vec(&value).unwrap();
        assert_eq!(bytes, br#"{"a":2,"z":1}"#);
    }
}
