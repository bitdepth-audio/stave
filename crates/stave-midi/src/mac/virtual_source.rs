//! [`VirtualSource`]: a MIDI source this process publishes, for loopback
//! tests and for routing generated MIDI to other apps.

use super::cf_string::CfString;
use super::check;
use super::ffi::midi::*;
use super::service::service;
use super::sources::unique_id;

/// Bytes one [`VirtualSource::send`] can carry.
const MAX_SEND: usize = 1000;

/// A CoreMIDI virtual source with its own client.
pub struct VirtualSource {
    client: MIDIClientRef,
    endpoint: MIDIEndpointRef,
}

impl VirtualSource {
    /// Publishes a source named `name`. CoreMIDI gives it a fresh unique
    /// ID; other clients see it appear (`kMIDIMsgObjectAdded`).
    pub fn new(name: &str) -> Result<VirtualSource, String> {
        // The service's primer client must be the process's first.
        service()?;
        let cf_name = CfString::new(name);
        let mut client = 0;
        // SAFETY: no notify proc; `client` is a valid out-pointer.
        let status =
            unsafe { MIDIClientCreate(cf_name.as_ptr(), None, std::ptr::null_mut(), &mut client) };
        check(status, "MIDIClientCreate")?;
        let mut endpoint = 0;
        // SAFETY: `client` is live; `endpoint` is a valid out-pointer.
        let status = unsafe { MIDISourceCreate(client, cf_name.as_ptr(), &mut endpoint) };
        if let Err(e) = check(status, "MIDISourceCreate") {
            // SAFETY: `client` was just created and is disposed once.
            unsafe { MIDIClientDispose(client) };
            return Err(e);
        }
        Ok(VirtualSource { client, endpoint })
    }

    /// The source's `kMIDIPropertyUniqueID`.
    pub fn id(&self) -> u32 {
        unique_id(self.endpoint)
    }

    /// Sends `bytes` (whole MIDI messages) as one packet stamped "now".
    pub fn send(&self, bytes: &[u8]) -> Result<(), String> {
        self.send_at(bytes, 0)
    }

    /// Sends `bytes` as one packet stamped with host time `time`
    /// ([`crate::host_now`]'s ticks; 0 is "now"), as a controller's
    /// driver stamps what it played: an input delivers it at that time.
    pub fn send_at(&self, bytes: &[u8], time: u64) -> Result<(), String> {
        if bytes.is_empty() || bytes.len() > MAX_SEND {
            return Err(format!(
                "send takes 1..={MAX_SEND} bytes, got {}",
                bytes.len()
            ));
        }
        let mut buf = [0u32; 272]; // 1088 bytes: list + packet headers + data
        let list = buf.as_mut_ptr() as *mut MIDIPacketList;
        let size = std::mem::size_of_val(&buf);
        // SAFETY: `buf` is `size` writable, 4-aligned bytes, enough for
        // one packet of `MAX_SEND` bytes; `endpoint` is live.
        let status = unsafe {
            let pkt = MIDIPacketListInit(list);
            if MIDIPacketListAdd(list, size, pkt, time, bytes.len(), bytes.as_ptr()).is_null() {
                return Err("MIDIPacketListAdd: packet did not fit".into());
            }
            MIDIReceived(self.endpoint, list)
        };
        check(status, "MIDIReceived")
    }
}

impl Drop for VirtualSource {
    fn drop(&mut self) {
        // SAFETY: both refs are live and disposed once.
        unsafe {
            MIDIEndpointDispose(self.endpoint);
            MIDIClientDispose(self.client);
        }
    }
}
