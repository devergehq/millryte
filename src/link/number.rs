//! The number that both screens show while a Mac joins.
//!
//! This is the numeric comparison of Bluetooth's Secure Simple Pairing (Core Specification, Volume 2, Part H, 7.2.1), with the keys of
//! the two Macs in place of its own. The joining Mac sends a commitment to its random value, then gets the other's value, and only then
//! shows its own. So nobody in the middle can choose a value or a key after they have seen what it would lead to: they have one guess
//! in a million for each attempt. **An attempt counts from the moment before this Mac's value is sent** (`Window::attempt`), because
//! from there on the other end knows the number and could hang up on every one that it does not like.

use iroh::EndpointId;
use sha2::{Digest, Sha256};

pub type Value = [u8; 32];

pub fn random() -> Value {
    let mut v = [0; 32];
    // It cannot fail.
    unsafe { libc::arc4random_buf(v.as_mut_ptr().cast(), v.len()) };
    v
}

fn hash(what: &str, joining: &EndpointId, records: &EndpointId, values: &[&Value]) -> Value {
    let mut h = Sha256::new();
    // Every part has a fixed length but this one, and it ends with a zero.
    h.update(what);
    h.update([0]);
    h.update(joining.as_bytes());
    h.update(records.as_bytes());
    values.iter().for_each(|v| h.update(v));
    h.finalize().into()
}

/// What the joining Mac sends first.
pub fn commitment(joining: &EndpointId, records: &EndpointId, value: &Value) -> Value {
    hash("millryte-join-1 commitment", joining, records, &[value])
}

/// Six digits, in two groups.
pub fn number(
    joining: &EndpointId,
    records: &EndpointId,
    of_joining: &Value,
    of_records: &Value,
) -> String {
    let all = [of_joining, of_records];
    let h = hash("millryte-join-1 number", joining, records, &all);
    let n = u64::from_be_bytes(h[..8].try_into().unwrap_or_default()) % 1_000_000;
    format!("{:03} {:03}", n / 1000, n % 1000)
}

#[cfg(test)]
mod tests {
    use super::*;
    use iroh::SecretKey;

    fn id() -> EndpointId {
        SecretKey::generate().public()
    }

    #[test]
    fn both_macs_get_the_same_six_digits_and_a_new_number_each_time() {
        let (j, r) = (id(), id());
        let mut seen = std::collections::BTreeSet::new();
        for _ in 0..100 {
            let n = number(&j, &r, &random(), &random());
            assert_eq!(n.len(), 7, "{n}");
            assert!(n.bytes().enumerate().all(|(i, b)| if i == 3 {
                b == b' '
            } else {
                b.is_ascii_digit()
            }));
            seen.insert(n);
        }
        assert!(seen.len() > 95);
    }

    #[test]
    fn each_part_changes_the_number_and_the_commitment() {
        let (j, r, a, b) = (id(), id(), random(), random());
        let n = number(&j, &r, &a, &b);
        // One in a million for each to be the same by chance.
        for other in [
            number(&id(), &r, &a, &b),
            number(&j, &id(), &a, &b),
            number(&j, &r, &random(), &b),
            number(&j, &r, &a, &random()),
            number(&r, &j, &a, &b),
        ] {
            assert_ne!(other, n);
        }
        let c = commitment(&j, &r, &a);
        assert_ne!(commitment(&id(), &r, &a), c);
        assert_ne!(commitment(&j, &id(), &a), c);
        assert_ne!(commitment(&j, &r, &b), c);
    }

    /// Someone in the middle, who tries many keys and values. Without the commitment they would get there in seconds. With it, they
    /// have to choose before they know, and then trying more keys only changes which wrong number it is.
    #[test]
    fn many_keys_do_not_help_somebody_in_the_middle() {
        let (j, r, of_j, of_r) = (id(), id(), random(), random());
        // What the joining Mac shows, who talks to `m` in place of the other.
        let m = id();
        let shown = number(&j, &m, &of_j, &random());
        // If they could see `of_r` before they choose: found among a few million.
        let found = (0..20_000_000u64).any(|n| {
            let mut v = [0; 32];
            v[..8].copy_from_slice(&n.to_be_bytes());
            number(&m, &r, &v, &of_r) == shown
        });
        assert!(found, "without a commitment the same number is found");
        // With the commitment sent first, `of_r` is new each time, and each attempt is one guess.
        let hits = (0..200_000)
            .filter(|_| number(&m, &r, &random(), &random()) == shown)
            .count();
        assert!(hits <= 5, "{hits} of 200,000, and 0.2 are to be expected");
    }
}
