//! CoreFoundation declarations: strings, numbers, dictionaries, arrays.
//! No logic.

#![allow(non_snake_case, non_upper_case_globals)]

use std::ffi::{c_char, c_void};

pub type CFTypeRef = *const c_void;
pub type CFIndex = isize;

/// Opaque callback tables; only their addresses are passed.
#[repr(C)]
pub struct CFCallBacks {
    _opaque: [u8; 0],
}

pub const kCFStringEncodingUTF8: u32 = 0x0800_0100;
pub const kCFNumberSInt32Type: CFIndex = 3;

#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    pub static kCFTypeDictionaryKeyCallBacks: CFCallBacks;
    pub static kCFTypeDictionaryValueCallBacks: CFCallBacks;
    pub static kCFTypeArrayCallBacks: CFCallBacks;

    pub fn CFRelease(cf: CFTypeRef);
    pub fn CFStringCreateWithBytes(
        alloc: CFTypeRef,
        bytes: *const u8,
        numBytes: CFIndex,
        encoding: u32,
        isExternalRepresentation: u8,
    ) -> CFTypeRef;
    pub fn CFStringGetLength(s: CFTypeRef) -> CFIndex;
    pub fn CFStringGetMaximumSizeForEncoding(length: CFIndex, encoding: u32) -> CFIndex;
    pub fn CFStringGetCString(
        s: CFTypeRef,
        buffer: *mut c_char,
        bufferSize: CFIndex,
        encoding: u32,
    ) -> u8;
    pub fn CFNumberCreate(alloc: CFTypeRef, theType: CFIndex, valuePtr: *const c_void)
        -> CFTypeRef;
    pub fn CFDictionaryCreate(
        alloc: CFTypeRef,
        keys: *const CFTypeRef,
        values: *const CFTypeRef,
        numValues: CFIndex,
        keyCallBacks: *const CFCallBacks,
        valueCallBacks: *const CFCallBacks,
    ) -> CFTypeRef;
    pub fn CFArrayCreate(
        alloc: CFTypeRef,
        values: *const CFTypeRef,
        numValues: CFIndex,
        callBacks: *const CFCallBacks,
    ) -> CFTypeRef;
}
