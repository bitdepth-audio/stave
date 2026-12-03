//! CoreMIDI declarations (MIDIServices.h). No logic.
//!
//! The legacy `MIDIPacketList` API: its client and port callbacks are
//! plain C function pointers, where the UMP (`...WithProtocol`) API
//! takes Objective-C blocks. See `mac/input.rs` for the choice.

#![allow(non_snake_case, non_upper_case_globals)]

use std::ffi::c_void;

use super::cf::CFStringRef;

pub type OSStatus = i32;
pub type MIDIObjectRef = u32;
pub type MIDIClientRef = MIDIObjectRef;
pub type MIDIPortRef = MIDIObjectRef;
pub type MIDIEndpointRef = MIDIObjectRef;
pub type ItemCount = usize;

/// Opaque: packets are read byte-wise (`mac/packets.rs`) because the
/// struct is `#pragma pack(4)` with a variable-length tail.
#[repr(C)]
pub struct MIDIPacketList {
    _opaque: [u8; 0],
}

/// Opaque `MIDIPacket`, only passed back to `MIDIPacketListAdd`.
#[repr(C)]
pub struct MIDIPacket {
    _opaque: [u8; 0],
}

/// `MIDINotification` header; `messageID` selects the full struct.
#[repr(C)]
pub struct MIDINotification {
    pub messageID: i32,
    pub messageSize: u32,
}

pub const kMIDIMsgSetupChanged: i32 = 1;
pub const kMIDIMsgObjectAdded: i32 = 2;
pub const kMIDIMsgObjectRemoved: i32 = 3;

pub type MIDINotifyProc = extern "C" fn(message: *const MIDINotification, refCon: *mut c_void);
pub type MIDIReadProc = extern "C" fn(
    pktlist: *const MIDIPacketList,
    readProcRefCon: *mut c_void,
    srcConnRefCon: *mut c_void,
);

#[link(name = "CoreMIDI", kind = "framework")]
extern "C" {
    pub static kMIDIPropertyUniqueID: CFStringRef;
    pub static kMIDIPropertyDisplayName: CFStringRef;

    pub fn MIDIClientCreate(
        name: CFStringRef,
        notifyProc: Option<MIDINotifyProc>,
        notifyRefCon: *mut c_void,
        outClient: *mut MIDIClientRef,
    ) -> OSStatus;
    pub fn MIDIClientDispose(client: MIDIClientRef) -> OSStatus;
    pub fn MIDIInputPortCreate(
        client: MIDIClientRef,
        portName: CFStringRef,
        readProc: MIDIReadProc,
        refCon: *mut c_void,
        outPort: *mut MIDIPortRef,
    ) -> OSStatus;
    pub fn MIDIPortDispose(port: MIDIPortRef) -> OSStatus;
    pub fn MIDIPortConnectSource(
        port: MIDIPortRef,
        source: MIDIEndpointRef,
        connRefCon: *mut c_void,
    ) -> OSStatus;
    pub fn MIDIPortDisconnectSource(port: MIDIPortRef, source: MIDIEndpointRef) -> OSStatus;

    pub fn MIDIGetNumberOfSources() -> ItemCount;
    pub fn MIDIGetSource(index: ItemCount) -> MIDIEndpointRef;
    pub fn MIDIObjectGetIntegerProperty(
        obj: MIDIObjectRef,
        propertyID: CFStringRef,
        outValue: *mut i32,
    ) -> OSStatus;
    pub fn MIDIObjectGetStringProperty(
        obj: MIDIObjectRef,
        propertyID: CFStringRef,
        str: *mut CFStringRef,
    ) -> OSStatus;

    pub fn MIDISourceCreate(
        client: MIDIClientRef,
        name: CFStringRef,
        outSrc: *mut MIDIEndpointRef,
    ) -> OSStatus;
    pub fn MIDIEndpointDispose(endpt: MIDIEndpointRef) -> OSStatus;
    pub fn MIDIReceived(src: MIDIEndpointRef, pktlist: *const MIDIPacketList) -> OSStatus;
    pub fn MIDIPacketListInit(pktlist: *mut MIDIPacketList) -> *mut MIDIPacket;
    pub fn MIDIPacketListAdd(
        pktlist: *mut MIDIPacketList,
        listSize: usize,
        curPacket: *mut MIDIPacket,
        time: u64,
        nData: usize,
        data: *const u8,
    ) -> *mut MIDIPacket;
}
