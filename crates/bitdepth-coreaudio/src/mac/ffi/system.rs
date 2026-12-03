//! libSystem declarations: os_workgroup, os_object refcounting, Mach
//! time and thread policy. No logic.

#![allow(non_camel_case_types)]

use std::ffi::{c_int, c_void};

/// `os_workgroup_t`: an os_object pointer.
pub type os_workgroup_t = *mut c_void;

/// `os_workgroup_join_token_s` (LP64: `__OS_WORKGROUP_JOIN_TOKEN_SIZE__` = 36).
#[repr(C)]
pub struct os_workgroup_join_token_s {
    pub sig: u32,
    pub opaque: [u8; 36],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct mach_timebase_info_data_t {
    pub numer: u32,
    pub denom: u32,
}

/// `thread_time_constraint_policy_data_t`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct thread_time_constraint_policy {
    pub period: u32,
    pub computation: u32,
    pub constraint: u32,
    pub preemptible: i32,
}

pub const THREAD_TIME_CONSTRAINT_POLICY: u32 = 2;
/// Size in `integer_t`s.
pub const THREAD_TIME_CONSTRAINT_POLICY_COUNT: u32 = 4;

pub type pthread_t = *mut c_void;

extern "C" {
    pub fn os_workgroup_join(wg: os_workgroup_t, token: *mut os_workgroup_join_token_s) -> c_int;
    pub fn os_workgroup_leave(wg: os_workgroup_t, token: *mut os_workgroup_join_token_s);
    pub fn os_workgroup_max_parallel_threads(wg: os_workgroup_t, attr: *mut c_void) -> c_int;
    pub fn os_retain(object: *mut c_void) -> *mut c_void;
    pub fn os_release(object: *mut c_void);

    pub fn mach_absolute_time() -> u64;
    pub fn mach_timebase_info(info: *mut mach_timebase_info_data_t) -> c_int;
    pub fn pthread_self() -> pthread_t;
    pub fn pthread_mach_thread_np(thread: pthread_t) -> u32;
    pub fn thread_policy_set(thread: u32, flavor: u32, policy: *mut i32, count: u32) -> c_int;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_matches_sdk_size() {
        assert_eq!(std::mem::size_of::<os_workgroup_join_token_s>(), 40);
        assert_eq!(std::mem::size_of::<thread_time_constraint_policy>(), 16);
    }
}
