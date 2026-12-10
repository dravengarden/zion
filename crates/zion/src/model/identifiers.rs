//! Agent-facing identifiers and canonical memory identity derivation.

use super::{Refusal, Result, text};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

/// `identity()`: `[A-Za-z0-9][A-Za-z0-9_.:@/-]{0,159}`.
pub fn identity<'a>(value: Option<&'a Value>, name: &str) -> Result<&'a str> {
    let value = text(value, name, 160)?;
    if is_identity(value) {
        Ok(value)
    } else {
        Err(Refusal::new("invalid", format!("Invalid {name}")))
    }
}

pub fn is_identity(value: &str) -> bool {
    let bytes = value.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= 160
        && bytes[0].is_ascii_alphanumeric()
        && bytes[1..].iter().all(|b| {
            b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b':' | b'@' | b'/' | b'-')
        })
}

pub fn is_hex(value: &str, length: usize) -> bool {
    value.len() == length
        && value
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

pub const LEGACY_MEMORY_ID_HINT: &str = "Legacy hexadecimal memory IDs were replaced by mem-<8> short IDs during instance migration; ask the operator for the mapping in .zion/migrations/legacy-id-map.json";

pub fn is_legacy_memory_id(value: &str) -> bool {
    value.len() == 32 && value.bytes().all(|b| b.is_ascii_hexdigit())
}

const CROCKFORD: &[u8; 32] = b"0123456789abcdefghjkmnpqrstvwxyz";
const MEMORY_SHORT_ID_LENGTH: usize = 8;
const REQUEST_SHORT_ID_LENGTH: usize = 10;
pub const MEMORY_ID_PATTERN: &str = "^mem-[0123456789abcdefghjkmnpqrstvwxyz]{8}$";
pub const REQUEST_ID_PATTERN: &str = "^req-[0123456789abcdefghjkmnpqrstvwxyz]{10}$";

/// Encode the first `len * 5` bits, most significant bit first, in lowercase
/// Crockford Base32. There must be enough input bits; no padding or modulo
/// reduction of bytes is used.
pub fn encode_crockford_bits(bytes: &[u8], len: usize) -> String {
    assert!(len <= bytes.len().saturating_mul(8) / 5);
    let mut encoded = String::with_capacity(len);
    let mut input = bytes.iter();
    let mut buffer = 0u16;
    let mut remaining = 0;
    for _ in 0..len {
        if remaining < 5 {
            buffer = (buffer << 8) | u16::from(*input.next().expect("enough input bits"));
            remaining += 8;
        }
        remaining -= 5;
        encoded.push(CROCKFORD[((buffer >> remaining) & 31) as usize] as char);
    }
    encoded
}

/// A random 50-bit recall or measurement sample identity, not a credential.
pub fn new_request_id() -> String {
    let mut bytes = [0u8; 7];
    getrandom::fill(&mut bytes).expect("operating system randomness");
    format!(
        "req-{}",
        encode_crockford_bits(&bytes, REQUEST_SHORT_ID_LENGTH)
    )
}

/// A deterministic memory identity. Salt zero hashes the canonical
/// tuple; occupied IDs belonging to other tuples are resolved by the ledger
/// using successive positive salts.
pub fn derive_memory_id(owner: &Value, scope: &Value, topic: &str, salt: u32) -> String {
    let identity = if salt == 0 {
        json!([owner, scope, topic])
    } else {
        json!([owner, scope, topic, salt])
    };
    let bytes = Sha256::digest(crate::json::canonical(&identity));
    format!(
        "mem-{}",
        encode_crockford_bits(&bytes, MEMORY_SHORT_ID_LENGTH)
    )
}

fn is_short_id(value: &str, prefix: &str, length: usize) -> bool {
    value.strip_prefix(prefix).is_some_and(|suffix| {
        suffix.len() == length && suffix.bytes().all(|b| CROCKFORD.contains(&b))
    })
}

pub fn is_memory_id(value: &str) -> bool {
    is_short_id(value, "mem-", MEMORY_SHORT_ID_LENGTH)
}

pub fn is_request_id(value: &str) -> bool {
    is_short_id(value, "req-", REQUEST_SHORT_ID_LENGTH)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::terms;
    use regex::Regex;

    #[test]
    fn identities_and_terms() {
        assert!(is_identity("example.local.memory-diagnostics"));
        assert!(!is_identity("-x") && !is_identity("a b"));
        assert_eq!(
            terms("Builder PATH_x v1.2.3 内存优化"),
            vec!["builder", "path_x", "v1.2.3", "内存", "存优", "优化"]
        );
    }

    #[test]
    fn crockford_bits_use_the_full_alphabet_without_padding() {
        assert_eq!(encode_crockford_bits(&[], 0), "");
        for (index, digit) in CROCKFORD.iter().enumerate() {
            assert_eq!(
                encode_crockford_bits(&[(index as u8) << 3], 1),
                char::from(*digit).to_string()
            );
        }
        assert_eq!(encode_crockford_bits(&[0; 7], 10), "0000000000");
        assert_eq!(encode_crockford_bits(&[255; 7], 10), "zzzzzzzzzz");
        let bytes = [0x01, 0x23, 0x45, 0x67, 0x89, 0xab, 0xcd];
        assert_eq!(encode_crockford_bits(&bytes[..5], 8), "04hmasw9");
        assert_eq!(encode_crockford_bits(&bytes, 8), "04hmasw9");
        assert_eq!(encode_crockford_bits(&bytes, 10), "04hmasw9nf");
        let mut low_bits = bytes;
        low_bits[6] |= 63;
        // The six unused low bits cannot change the ten output characters.
        assert_eq!(encode_crockford_bits(&low_bits, 10), "04hmasw9nf");
    }

    #[test]
    fn memory_ids_hash_the_canonical_identity_with_optional_salt() {
        let owner = json!("owner");
        let scope = json!({"kind": "project", "id": "alpha"});
        assert_eq!(
            derive_memory_id(&owner, &scope, "topic.test", 0),
            "mem-jp7swtrw"
        );
        assert_eq!(
            derive_memory_id(&owner, &scope, "topic.test", 1),
            "mem-6fbaygwh"
        );
        assert_eq!(
            derive_memory_id(&owner, &scope, "topic.test", 2),
            "mem-x00gsp9x"
        );
        assert_eq!(
            derive_memory_id(
                &owner,
                &json!({"id": "alpha", "kind": "project"}),
                "topic.test",
                0
            ),
            derive_memory_id(&owner, &scope, "topic.test", 0)
        );
    }

    #[test]
    fn short_ids_are_typed_and_strict() {
        let hex_id = "0123456789abcdef0123456789abcdef";
        assert!(!is_memory_id(hex_id) && !is_request_id(hex_id));
        let memory = "mem-0123abcx";
        assert!(is_memory_id(memory) && !is_request_id(memory));
        let request = new_request_id();
        assert!(request.starts_with("req-"));
        assert_eq!(request.len(), 14);
        assert!(is_request_id(&request) && !is_memory_id(&request));
        let mem_pattern = Regex::new(MEMORY_ID_PATTERN).unwrap();
        let req_pattern = Regex::new(REQUEST_ID_PATTERN).unwrap();
        for invalid in [
            "",
            "mem-0123abc",
            "mem-0123abcxy",
            "mem-0123abcxyz",
            "mem-0123abci",
            "mem-0123abcl",
            "mem-0123abco",
            "mem-0123abcu",
            "mem-0123abcZ",
            "MEM-0123abcx",
            "mem-0123abcx@1",
            "mem-0123abcx\n",
            "mem-../abcxy",
            "0123456789ABCDEF0123456789abcdef",
            "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
        ] {
            assert!(!is_memory_id(invalid), "{invalid:?}");
            assert!(!is_request_id(invalid), "{invalid:?}");
            assert!(!mem_pattern.is_match(invalid), "{invalid:?}");
        }
        for invalid in [
            "",
            "req-0123abcx",
            "req-0123abcxy",
            "req-0123abcxyzz",
            "req-0123abcxyi",
            "req-0123abcxyl",
            "req-0123abcxyo",
            "req-0123abcxyu",
            "req-0123abcxyZ",
            "REQ-0123abcxyz",
            "req-0123abcxyz@1",
            "req-0123abcxyz\n",
            "req-../abcxyz",
            "0123456789ABCDEF0123456789abcdef",
            "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
        ] {
            assert!(!is_request_id(invalid), "{invalid:?}");
            assert!(!req_pattern.is_match(invalid), "{invalid:?}");
        }
        assert!(mem_pattern.is_match(memory) && !mem_pattern.is_match(hex_id));
        assert!(req_pattern.is_match(&request) && !req_pattern.is_match(hex_id));
        assert!(!mem_pattern.is_match(&request) && !req_pattern.is_match(memory));
    }
}
