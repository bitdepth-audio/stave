//! Enumerating the sequencer ports an input can read.

use alsa::seq::{Addr, ClientIter, PortCap, PortIter, Seq};
use alsa::Direction;

use crate::named::named;
use crate::source::Source;

/// The kernel's own client (`SND_SEQ_CLIENT_SYSTEM`): its timer and
/// announce ports are readable but carry no MIDI.
const SYSTEM: i32 = 0;

/// Every readable MIDI port in the system (hardware and other programs'),
/// in client then port order.
pub fn sources() -> Vec<Source> {
    match Seq::open(None, Some(Direction::Capture), false) {
        Ok(seq) => readable(&seq).into_iter().map(|(_, s)| s).collect(),
        Err(_) => Vec::new(),
    }
}

/// Every port a client may subscribe to for reading, with its address:
/// what a subscription takes, valid only while the port lives. Named
/// "client: port", or just the one name when they are the same.
pub(super) fn readable(seq: &Seq) -> Vec<(Addr, Source)> {
    let mut found = Vec::new();
    for client in ClientIter::new(seq).filter(|c| c.get_client() != SYSTEM) {
        let client_name = client.get_name().unwrap_or_default();
        for port in PortIter::new(seq, client.get_client()) {
            let caps = port.get_capability();
            if !caps.contains(PortCap::READ | PortCap::SUBS_READ)
                || caps.contains(PortCap::NO_EXPORT)
            {
                continue;
            }
            let name = port.get_name().unwrap_or_default();
            let name = if name == client_name {
                name.to_string()
            } else {
                format!("{client_name}: {name}")
            };
            found.push((port.addr(), name));
        }
    }
    named(found)
}
