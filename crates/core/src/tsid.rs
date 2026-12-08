use rand::RngCore;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

/// Komga (`tsid-creator-5.2.6.jar`) uses 2020-01-01T00:00:00Z as epoch.
pub const CUSTOM_EPOCH_MS: u64 = 1_577_836_800_000;
pub const TSID_LEN: usize = 13;
pub const TSID_ALPHABET: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";

const RANDOM_BITS: u32 = 22;
const RANDOM_MASK: u64 = (1 << RANDOM_BITS) - 1;

/// Thread-safe generator compatible with `TsidCreator.getTsid256().toString()`.
#[derive(Debug)]
pub struct TsidGenerator {
    node_bits: u64,
    counter: AtomicU32,
}

impl Default for TsidGenerator {
    fn default() -> Self {
        Self::new_random_node()
    }
}

impl TsidGenerator {
    pub fn new(node_id: u8) -> Self {
        let initial: u32 = rand::rng().next_u32();
        Self {
            node_bits: ((node_id as u64) & 0xff) << 14,
            counter: AtomicU32::new(initial),
        }
    }

    pub fn new_random_node() -> Self {
        let node = (rand::rng().next_u32() & 0xff) as u8;
        Self::new(node)
    }

    pub fn next_u64(&self) -> u64 {
        let now_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as u64;
        let ts = now_ms.saturating_sub(CUSTOM_EPOCH_MS);
        let cnt = (self.counter.fetch_add(1, Ordering::Relaxed) as u64) & 0x3fff;
        (ts << RANDOM_BITS) | self.node_bits | cnt
    }

    pub fn next_id(&self) -> String {
        encode_tsid(self.next_u64())
    }
}

/// Encode a 64-bit TSID integer to 13-char uppercase Crockford Base32.
pub fn encode_tsid(value: u64) -> String {
    let mut out = [b'0'; TSID_LEN];
    let mut v = value;
    for idx in (0..TSID_LEN).rev() {
        out[idx] = TSID_ALPHABET[(v & 0x1f) as usize];
        v >>= 5;
    }
    // Safety: TSID_ALPHABET contains only ASCII bytes.
    String::from_utf8(out.to_vec()).expect("valid ASCII Crockford Base32")
}

/// Decode a 13-char Crockford Base32 string back into its 64-bit integer.
pub fn decode_tsid(s: &str) -> Option<u64> {
    if s.len() != TSID_LEN {
        return None;
    }
    let bytes = s.as_bytes();
    // 13 * 5 = 65 bits, so highest symbol must only use 4 bits (<= 0x0f).
    let mut acc: u64 = 0;
    for (i, &b) in bytes.iter().enumerate() {
        let val = decode_crockford_byte(b)?;
        if i == 0 && val > 0x0f {
            return None;
        }
        acc = (acc << 5) | (val as u64);
    }
    Some(acc)
}

pub fn is_valid_canonical_tsid(s: &str) -> bool {
    s.len() == TSID_LEN && s.bytes().all(|b| TSID_ALPHABET.contains(&b)) && decode_tsid(s).is_some()
}

pub fn extract_unix_millis(tsid: u64) -> u64 {
    (tsid >> RANDOM_BITS) + CUSTOM_EPOCH_MS
}

pub fn format_tsid_random_mask(tsid: u64) -> u64 {
    tsid & RANDOM_MASK
}

fn decode_crockford_byte(b: u8) -> Option<u8> {
    let c = b.to_ascii_uppercase();
    match c {
        b'0' | b'O' => Some(0),
        b'1' | b'I' | b'L' => Some(1),
        b'2'..=b'9' => Some(c - b'0'),
        b'A'..=b'H' => Some(10 + (c - b'A')),
        b'J'..=b'K' => Some(18 + (c - b'J')),
        b'M'..=b'N' => Some(20 + (c - b'M')),
        b'P'..=b'T' => Some(22 + (c - b'P')),
        b'V'..=b'Z' => Some(27 + (c - b'V')),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tsid_format_and_roundtrip() {
        let generator = TsidGenerator::new(0x42);
        let id1 = generator.next_id();
        let id2 = generator.next_id();
        assert_eq!(id1.len(), 13);
        assert_eq!(id2.len(), 13);
        assert!(is_valid_canonical_tsid(&id1));
        assert!(is_valid_canonical_tsid(&id2));
        // Real Komga IDs from M0-e DB copy must pass canonical validation
        assert!(is_valid_canonical_tsid("0MQ8HABZM8Z20"));
        assert!(is_valid_canonical_tsid("0S5F2184G9B7E"));

        let decoded1 = decode_tsid(&id1).unwrap();
        let decoded2 = decode_tsid(&id2).unwrap();
        assert_ne!(decoded1, decoded2);
        assert!(extract_unix_millis(decoded1) > CUSTOM_EPOCH_MS);
    }

    #[test]
    fn real_komga_tsid_timestamp_is_reasonable() {
        let val = decode_tsid("0S5F2184G9B7E").unwrap();
        let ms = extract_unix_millis(val);
        // 0S5F2184G9B7E was created in late 2026
        assert!(
            (1_760_000_000_000..=1_900_000_000_000).contains(&ms),
            "got ms={ms}"
        );
    }
}
