//! Mach host-time declarations. No logic.

#![allow(non_camel_case_types)]

use std::ffi::c_int;

/// `mach_timebase_info_data_t`.
#[repr(C)]
#[derive(Default)]
pub struct mach_timebase_info_data_t {
    pub numer: u32,
    pub denom: u32,
}

extern "C" {
    pub fn mach_absolute_time() -> u64;
    pub fn mach_timebase_info(info: *mut mach_timebase_info_data_t) -> c_int;
}
