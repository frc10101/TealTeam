//! Client-generated record identifiers (D7).
//!
//! Every row a client can originate carries a UUIDv7 it generated itself, so a
//! device can create records with no network and have them de-duplicate when
//! they eventually reach the server. Phase 3's sync is built on this; adding it
//! afterwards would mean a backfill across every such table.
//!
//! # Why v7 and not v4
//!
//! A v7 UUID begins with a 48-bit millisecond timestamp, so it sorts in creation
//! order. That makes the id usable as a cursor and keeps a B-tree index appending
//! at the end rather than scattering inserts, which matters on a Pi.
//!
//! # Why the caller supplies the clock and the randomness
//!
//! This crate is wasm-clean and clock-free. `getrandom` on
//! `wasm32-unknown-unknown` needs a feature and a JS shim, and pulling it in here
//! would break the boundary the whole workspace is arranged around (F2). So the
//! pure function lives here and the entropy comes from the caller: `rand` on the
//! server, `crypto.getRandomValues` in a browser.

/// Build a UUIDv7 from a millisecond timestamp and ten random bytes.
///
/// Layout per RFC 9562: 48 bits of timestamp, 4 bits of version, 12 bits of
/// randomness, 2 bits of variant, 62 bits of randomness.
pub fn uuid_v7(unix_ms: u64, random: [u8; 10]) -> String {
    let mut bytes = [0u8; 16];

    // 48-bit big-endian timestamp. Truncating at 48 bits is the specification,
    // not an oversight: it wraps in the year 10889.
    let ms = unix_ms & 0x0000_FFFF_FFFF_FFFF;
    bytes[0] = (ms >> 40) as u8;
    bytes[1] = (ms >> 32) as u8;
    bytes[2] = (ms >> 24) as u8;
    bytes[3] = (ms >> 16) as u8;
    bytes[4] = (ms >> 8) as u8;
    bytes[5] = ms as u8;

    // Version 7 in the high nibble, then randomness.
    bytes[6] = 0x70 | (random[0] & 0x0F);
    bytes[7] = random[1];
    // RFC 4122 variant (0b10) in the top two bits.
    bytes[8] = 0x80 | (random[2] & 0x3F);
    bytes[9..16].copy_from_slice(&random[3..10]);

    format_hyphenated(&bytes)
}

fn format_hyphenated(bytes: &[u8; 16]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(36);
    for (i, byte) in bytes.iter().enumerate() {
        if matches!(i, 4 | 6 | 8 | 10) {
            out.push('-');
        }
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0F) as usize] as char);
    }
    out
}

/// Whether a string is a well-formed hyphenated UUID.
///
/// Deliberately does **not** check the version. A client that has only
/// `crypto.randomUUID()` produces v4, and rejecting it would mean refusing a
/// scout's work over a detail that changes nothing: what the server needs from a
/// record id is that it be unique and stable, and both versions are.
pub fn is_record_id(value: &str) -> bool {
    let bytes = value.as_bytes();
    if bytes.len() != 36 {
        return false;
    }
    bytes.iter().enumerate().all(|(i, b)| match i {
        8 | 13 | 18 | 23 => *b == b'-',
        _ => b.is_ascii_hexdigit(),
    })
}

/// The millisecond timestamp a v7 id was minted at, for ordering or for showing
/// when an offline record was actually created.
///
/// `None` for anything that is not a v7 id.
pub fn minted_at_ms(value: &str) -> Option<u64> {
    if !is_record_id(value) || value.as_bytes()[14] != b'7' {
        return None;
    }
    let hex: String = value.chars().filter(|c| *c != '-').take(12).collect();
    u64::from_str_radix(&hex, 16).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    const R: [u8; 10] = [0xAB, 0xCD, 0xEF, 1, 2, 3, 4, 5, 6, 7];

    #[test]
    fn a_generated_id_is_a_well_formed_uuid() {
        let id = uuid_v7(1_774_000_000_000, R);
        assert_eq!(id.len(), 36);
        assert!(is_record_id(&id), "{id}");
    }

    #[test]
    fn the_version_and_variant_bits_say_v7() {
        let id = uuid_v7(1_774_000_000_000, R);
        // Version nibble is the first character of the third group.
        assert_eq!(id.as_bytes()[14], b'7', "{id}");
        // Variant is the first character of the fourth group: 8, 9, a, or b.
        assert!(
            matches!(id.as_bytes()[19], b'8' | b'9' | b'a' | b'b'),
            "{id}"
        );
    }

    #[test]
    fn ids_sort_in_the_order_they_were_minted() {
        // The property the outbox depends on: lexical order is time order.
        let early = uuid_v7(1_774_000_000_000, R);
        let late = uuid_v7(1_774_000_000_001, [0; 10]);
        assert!(early < late, "{early} should sort before {late}");
    }

    #[test]
    fn the_timestamp_round_trips() {
        let ms = 1_774_123_456_789;
        assert_eq!(minted_at_ms(&uuid_v7(ms, R)), Some(ms));
    }

    #[test]
    fn randomness_distinguishes_ids_minted_in_the_same_millisecond() {
        let a = uuid_v7(1_774_000_000_000, [1; 10]);
        let b = uuid_v7(1_774_000_000_000, [2; 10]);
        assert_ne!(a, b);
    }

    #[test]
    fn malformed_ids_are_rejected() {
        assert!(!is_record_id(""));
        assert!(!is_record_id("not-a-uuid"));
        // Right length, wrong hyphens.
        assert!(!is_record_id(
            "0195f0a0-1234-7abc-8def-0123456789ab"
                .replace('-', "_")
                .as_str()
        ));
        // Right shape, non-hex.
        assert!(!is_record_id("0195f0a0-1234-7abc-8def-0123456789zz"));
        // One character short.
        assert!(!is_record_id("0195f0a0-1234-7abc-8def-0123456789a"));
    }

    #[test]
    fn a_v4_id_from_a_browser_is_accepted_but_has_no_timestamp() {
        // crypto.randomUUID() is v4. Refusing it would mean refusing a scout's
        // work over a detail that changes nothing.
        let v4 = "f47ac10b-58cc-4372-a567-0e02b2c3d479";
        assert!(is_record_id(v4));
        assert_eq!(minted_at_ms(v4), None);
    }
}
