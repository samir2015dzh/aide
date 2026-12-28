//! `strings.ToLower(ulid.Make().String())`: a profile's id. A ULID is 48
//! bits of milliseconds then 80 random, in Crockford's base32, so ids sort
//! by when they were made; within one millisecond, as oklog/ulid's `Make`
//! does, the random part goes up by one.

use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use rand_core::{OsRng, RngCore};

const ALPHABET: &[u8; 32] = b"0123456789abcdefghjkmnpqrstvwxyz";

static LAST: Mutex<(u64, u128)> = Mutex::new((0, 0));

/// A new id, lowercase.
pub(crate) fn make() -> String {
    let ms = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0);
    let mut last = LAST.lock().unwrap();
    let entropy = if ms == last.0 && last.1 + 1 < (1u128 << 80) {
        last.1 + 1
    } else {
        let mut b = [0u8; 16];
        OsRng.fill_bytes(&mut b[6..]);
        u128::from_be_bytes(b)
    };
    *last = (ms.max(last.0), entropy);
    encode(((ms as u128 & ((1 << 48) - 1)) << 80) | entropy)
}

fn encode(v: u128) -> String {
    (0..26).rev().map(|i| ALPHABET[((v >> (i * 5)) & 31) as usize] as char).collect()
}

#[cfg(test)]
mod tests {
    #[test]
    fn ids_sort_by_when_made() {
        let ids: Vec<String> = (0..50).map(|_| super::make()).collect();
        let mut sorted = ids.clone();
        sorted.sort();
        assert_eq!(ids, sorted);
        assert!(ids.iter().all(|i| i.len() == 26 && i.chars().all(|c| super::ALPHABET.contains(&(c as u8)))));
        assert_eq!(super::encode(0), "00000000000000000000000000");
    }
}
