//! Source IDs where the system has none (WinMM, the ALSA sequencer): a
//! hash of the display name, so a keyboard keeps its ID across replugs
//! and reboots although its device index or client number changes.

use crate::source::Source;

/// Pairs each key (the backend's handle on a source) with its
/// [`Source`], keeping the order. The ID is the FNV-1a hash of the name
/// plus the count of earlier sources with that name, so two identical
/// devices stay apart.
pub(crate) fn named<K>(found: Vec<(K, String)>) -> Vec<(K, Source)> {
    let mut out: Vec<(K, Source)> = Vec::with_capacity(found.len());
    for (key, name) in found {
        let earlier = out.iter().filter(|(_, s)| s.name == name).count() as u32;
        let id = fnv1a(name.as_bytes()).wrapping_add(earlier);
        out.push((key, Source { id, name }));
    }
    out
}

fn fnv1a(bytes: &[u8]) -> u32 {
    bytes.iter().fold(0x811C_9DC5, |hash, &b| {
        (hash ^ b as u32).wrapping_mul(0x0100_0193)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(names: &[&str]) -> Vec<u32> {
        let found = names.iter().map(|n| ((), n.to_string())).collect();
        named(found).into_iter().map(|(_, s)| s.id).collect()
    }

    #[test]
    fn hash_is_fnv1a() {
        // Reference vectors (Fowler, Noll, Vo).
        assert_eq!(fnv1a(b""), 0x811C_9DC5);
        assert_eq!(fnv1a(b"a"), 0xE40C_292C);
        assert_eq!(fnv1a(b"foobar"), 0xBF9C_F968);
    }

    #[test]
    fn id_follows_the_name_not_the_position() {
        let before = ids(&["KeyStep 37", "Launchpad"]);
        let after = ids(&["Launchpad", "nanoKONTROL", "KeyStep 37"]);
        assert_eq!(before[0], after[2]);
        assert_eq!(before[1], after[0]);
    }

    #[test]
    fn identical_names_get_distinct_ids_in_order() {
        let got = ids(&["Pad", "Keys", "Pad", "Pad"]);
        assert_eq!(got[2], got[0].wrapping_add(1));
        assert_eq!(got[3], got[0].wrapping_add(2));
        assert_ne!(got[1], got[0]);
    }

    #[test]
    fn keys_and_names_keep_their_order() {
        let got = named(vec![(7, "b".to_string()), (3, "a".to_string())]);
        let pairs: Vec<(i32, &str)> = got.iter().map(|(k, s)| (*k, s.name.as_str())).collect();
        assert_eq!(pairs, [(7, "b"), (3, "a")]);
    }
}
