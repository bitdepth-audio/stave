//! The device IO thread's `os_workgroup`, and joining threads to it so
//! the scheduler knows they serve the same deadline.

use super::ffi::system::*;
use crate::error::{Error, Result};
use std::ffi::c_void;
use std::marker::PhantomData;
use std::ptr::NonNull;
use std::time::Duration;

/// `os_workgroup_join` can return EINVAL just after the device starts
/// (before its IO thread is fully set up). Bounded retry covers that;
/// a genuinely cancelled workgroup still fails after ~20 ms.
const JOIN_RETRIES: u32 = 10;
const JOIN_RETRY_WAIT: Duration = Duration::from_millis(2);
const EINVAL: i32 = 22;

/// A retained `os_workgroup_t`. Clone retains, drop releases.
pub struct Workgroup {
    raw: NonNull<c_void>,
}

// SAFETY: os_workgroup objects are refcounted and thread-safe; join and
// leave act on the calling thread.
unsafe impl Send for Workgroup {}
// SAFETY: as above; no `&self` method mutates shared Rust state.
unsafe impl Sync for Workgroup {}

impl Workgroup {
    /// Wraps a +1 reference (as `kAudioDevicePropertyIOThreadOSWorkgroup`
    /// returns), or `None` if null.
    ///
    /// # Safety
    /// `raw` must be null or an `os_workgroup_t` whose reference the
    /// caller transfers.
    pub(crate) unsafe fn from_retained(raw: *mut c_void) -> Option<Self> {
        NonNull::new(raw).map(|raw| Self { raw })
    }

    /// Joins the calling thread until the token drops.
    pub fn join(&self) -> Result<JoinToken> {
        let mut token = Box::new(os_workgroup_join_token_s {
            sig: 0,
            opaque: [0; 36],
        });
        let mut attempt = 0;
        loop {
            // SAFETY: `raw` is a live workgroup; `token` is a stable,
            // writable token the OS may reference until leave.
            let rc = unsafe { os_workgroup_join(self.raw.as_ptr(), &mut *token) };
            match rc {
                0 => {
                    return Ok(JoinToken {
                        workgroup: self.clone(),
                        token,
                        _thread: PhantomData,
                    })
                }
                EINVAL if attempt < JOIN_RETRIES => {
                    attempt += 1;
                    std::thread::sleep(JOIN_RETRY_WAIT);
                }
                errno => {
                    return Err(Error::Workgroup {
                        call: "os_workgroup_join",
                        errno,
                    })
                }
            }
        }
    }

    /// The OS's recommended number of threads to run in parallel in this
    /// workgroup (including the IO thread).
    pub fn max_parallel_threads(&self) -> usize {
        // SAFETY: `raw` is live; a null attr means defaults.
        let n =
            unsafe { os_workgroup_max_parallel_threads(self.raw.as_ptr(), std::ptr::null_mut()) };
        n.max(1) as usize
    }
}

impl Clone for Workgroup {
    fn clone(&self) -> Self {
        // SAFETY: `raw` is live; os_retain returns the same object +1.
        unsafe { os_retain(self.raw.as_ptr()) };
        Self { raw: self.raw }
    }
}

impl Drop for Workgroup {
    fn drop(&mut self) {
        // SAFETY: releases the one reference this value owns.
        unsafe { os_release(self.raw.as_ptr()) }
    }
}

impl std::fmt::Debug for Workgroup {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Workgroup({:p})", self.raw)
    }
}

/// Membership of the calling thread; leaves on drop. `!Send`: leave
/// must run on the thread that joined.
pub struct JoinToken {
    workgroup: Workgroup,
    token: Box<os_workgroup_join_token_s>,
    _thread: PhantomData<*const ()>,
}

impl Drop for JoinToken {
    fn drop(&mut self) {
        // SAFETY: same thread (the type is !Send), same workgroup and the
        // token its join populated.
        unsafe { os_workgroup_leave(self.workgroup.raw.as_ptr(), &mut *self.token) }
    }
}

impl std::fmt::Debug for JoinToken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "JoinToken({:?})", self.workgroup)
    }
}
