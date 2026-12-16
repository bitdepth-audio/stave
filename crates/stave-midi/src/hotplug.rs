//! Hot-plug, decided once for every backend: from the sources present
//! now and the connections held, which to open and which to close.
//!
//! A backend lists what is present, says where each of its connections
//! is now (asking the system, not its own memory), and carries out the
//! [`Plan`]. A connection's source ID is given when it opens and never
//! changes, so every message of a held note names one source.

/// What a backend does to follow the system.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Plan {
    /// Connections to close, as indices into `connected`, ascending:
    /// their source left, or another connection is already on it.
    pub(crate) close: Vec<usize>,
    /// Sources to open, in `present`'s order: the index into `present`
    /// and the source ID the connection has for as long as it lives.
    pub(crate) open: Vec<(usize, u32)>,
}

/// The plan that takes `connected` to `present`.
///
/// - `present`: each source's key (the backend's handle on it now: a
///   device index, a port address, a unique ID) and its listed ID.
/// - `connected`: each connection's key now, `None` when the system no
///   longer has its source, and the ID it was opened with.
///
/// A connection whose key is present is kept, with its ID. Every other
/// present source is opened under its listed ID, or, when a kept
/// connection still holds that ID (two sources of one name, the first
/// of which left), under the next ID no connection holds.
pub(crate) fn diff<K: PartialEq>(present: &[(K, u32)], connected: &[(Option<K>, u32)]) -> Plan {
    let mut claimed = vec![false; present.len()];
    let mut held = Vec::with_capacity(present.len());
    let mut close = Vec::new();
    for (n, (key, id)) in connected.iter().enumerate() {
        let at = key
            .as_ref()
            .and_then(|key| present.iter().position(|(p, _)| p == key))
            .filter(|&at| !claimed[at]);
        match at {
            Some(at) => {
                claimed[at] = true;
                held.push(*id);
            }
            None => close.push(n),
        }
    }
    let mut open = Vec::new();
    for (n, (key, listed)) in present.iter().enumerate() {
        // A key listed twice is one source: the first listing stands.
        if claimed[n] || present[..n].iter().any(|(earlier, _)| earlier == key) {
            continue;
        }
        let mut id = *listed;
        while held.contains(&id) {
            id = id.wrapping_add(1);
        }
        held.push(id);
        open.push((n, id));
    }
    Plan { close, open }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A name hash, as `named` would give the first source of a name.
    const H: u32 = 0x1000;

    fn plan(close: &[usize], open: &[(usize, u32)]) -> Plan {
        Plan {
            close: close.to_vec(),
            open: open.to_vec(),
        }
    }

    #[test]
    fn everything_present_opens_under_its_listed_id() {
        assert_eq!(
            diff(&[('a', 7), ('b', 9)], &[]),
            plan(&[], &[(0, 7), (1, 9)])
        );
    }

    #[test]
    fn a_steady_system_needs_nothing() {
        let present = [('a', 7), ('b', 9)];
        let connected = [(Some('b'), 9), (Some('a'), 7)];
        assert_eq!(diff(&present, &connected), plan(&[], &[]));
    }

    #[test]
    fn what_left_closes_and_what_appeared_opens() {
        let present = [('b', 9), ('c', 4)];
        let connected = [(Some('a'), 7), (Some('b'), 9)];
        assert_eq!(diff(&present, &connected), plan(&[0], &[(1, 4)]));
        // Nothing present: everything closes, in ascending order.
        assert_eq!(diff(&[], &connected), plan(&[0, 1], &[]));
    }

    #[test]
    fn a_connection_the_system_lost_closes_though_its_place_is_taken() {
        // Unplugged and replugged between two looks: the same key is
        // present again, but the connection is dead (`None`).
        assert_eq!(diff(&[(0, H)], &[(None, H)]), plan(&[0], &[(0, H)]));
    }

    #[test]
    fn the_survivor_of_two_same_named_sources_keeps_its_connection_and_id() {
        // Two "Pad"s at indices 0 and 1, listed H and H + 1. The first
        // is unplugged: the survivor is now index 0 and lists as H.
        let present = [(0, H)];
        let connected = [(None, H), (Some(0), H + 1)];
        assert_eq!(diff(&present, &connected), plan(&[0], &[]));
    }

    #[test]
    fn a_new_source_never_takes_an_id_a_kept_connection_holds() {
        // The survivor above still holds H + 1. A second "Pad" arrives
        // and lists after it, as H + 1.
        let present = [(0, H), (1, H + 1)];
        let connected = [(Some(0), H + 1)];
        assert_eq!(diff(&present, &connected), plan(&[], &[(1, H + 2)]));
        // Listed before it, as H, which is free.
        let connected = [(Some(1), H + 1)];
        assert_eq!(diff(&present, &connected), plan(&[], &[(0, H)]));
        // Two arrive at once beside a kept H: neither shares an ID.
        let present = [(0, H), (1, H + 1), (2, H + 2)];
        let connected = [(Some(2), H)];
        assert_eq!(
            diff(&present, &connected),
            plan(&[], &[(0, H + 1), (1, H + 2)])
        );
    }

    #[test]
    fn a_key_listed_twice_opens_once() {
        assert_eq!(diff(&[('a', 0), ('a', 0)], &[]), plan(&[], &[(0, 0)]));
        // And not at all while a connection is on it.
        assert_eq!(
            diff(&[('a', 0), ('a', 0)], &[(Some('a'), 0)]),
            plan(&[], &[])
        );
    }

    #[test]
    fn two_connections_on_one_source_leave_one() {
        let connected = [(Some('a'), 7), (Some('a'), 8)];
        assert_eq!(diff(&[('a', 7)], &connected), plan(&[1], &[]));
    }
}
