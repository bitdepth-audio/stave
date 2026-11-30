//! Host `IComponentHandler` — what an edit controller tells its host:
//! editor gestures (`performEdit`) and restart requests
//! (`restartComponent`). Installed when a plugin is split; the
//! controller half drains it on the main thread.
//!
//! Every callback is lock-free and allocation-free: edits go into a
//! bounded queue (overflow counted), flags into atomics.

use std::ffi::c_void;
use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use crossbeam_queue::ArrayQueue;
use stave_vst3_sys::{
    FUnknown, IComponentHandler, IComponentHandlerVtbl, ParamId, ParamValue, Tresult, Tuid,
    IID_FUNKNOWN, IID_ICOMPONENT_HANDLER, K_INTERNAL_ERROR, K_INVALID_ARGUMENT, K_NO_INTERFACE,
    K_RESULT_OK, RESTART_LATENCY_CHANGED, RESTART_PARAM_VALUES_CHANGED,
};

use super::host_entry;

/// The handler object: its vtable first (the COM layout), then the state
/// the callbacks fill.
#[repr(C)]
pub(crate) struct ComponentHandler {
    vtbl: *const IComponentHandlerVtbl,
    edits: ArrayQueue<(ParamId, ParamValue)>,
    dropped_edits: AtomicU64,
    latency_changed: AtomicBool,
    params_changed: AtomicBool,
}

impl ComponentHandler {
    /// Room for `capacity` edits between drains.
    pub fn new(capacity: usize) -> Box<Self> {
        Box::new(Self {
            vtbl: &VTBL,
            edits: ArrayQueue::new(capacity.max(64)),
            dropped_edits: AtomicU64::new(0),
            latency_changed: AtomicBool::new(false),
            params_changed: AtomicBool::new(false),
        })
    }

    /// The pointer `setComponentHandler` takes. Valid while `self` lives
    /// (reference counting is a no-op: the host owns the object).
    pub fn as_funknown(&self) -> *mut FUnknown {
        (self as *const Self).cast_mut().cast()
    }

    pub fn pop_edit(&self) -> Option<(ParamId, ParamValue)> {
        self.edits.pop()
    }

    #[cfg(test)]
    pub fn dropped_edits(&self) -> u64 {
        self.dropped_edits.load(Ordering::Relaxed)
    }

    /// Whether the plugin reported a latency change since the last call.
    pub fn take_latency_changed(&self) -> bool {
        self.latency_changed.swap(false, Ordering::AcqRel)
    }

    /// Whether the plugin reported changed param values since the last call.
    pub fn take_params_changed(&self) -> bool {
        self.params_changed.swap(false, Ordering::AcqRel)
    }
}

static VTBL: IComponentHandlerVtbl = IComponentHandlerVtbl {
    query_interface,
    add_ref,
    release,
    begin_edit,
    perform_edit,
    end_edit,
    restart_component,
};

/// # Safety
/// `this` is a `ComponentHandler` this module handed out, still alive.
unsafe fn handler<'a>(this: *mut IComponentHandler) -> &'a ComponentHandler {
    // SAFETY: this function's contract.
    unsafe { &*(this as *const ComponentHandler) }
}

// The callbacks below are called by the plugin with the object this module
// handed out (`this`), under the SDK's contract for their other pointers.

unsafe extern "C" fn query_interface(
    this: *mut IComponentHandler,
    iid: *const Tuid,
    obj: *mut *mut c_void,
) -> Tresult {
    host_entry(K_INTERNAL_ERROR, || {
        // SAFETY: SDK: null or valid.
        let (Some(&iid), Some(obj)) = (unsafe { iid.as_ref() }, unsafe { obj.as_mut() }) else {
            return K_INVALID_ARGUMENT;
        };
        let hit = iid == IID_ICOMPONENT_HANDLER || iid == IID_FUNKNOWN;
        *obj = if hit { this.cast() } else { ptr::null_mut() };
        if hit {
            K_RESULT_OK
        } else {
            K_NO_INTERFACE
        }
    })
}

unsafe extern "C" fn add_ref(_this: *mut IComponentHandler) -> u32 {
    1
}

unsafe extern "C" fn release(_this: *mut IComponentHandler) -> u32 {
    1
}

unsafe extern "C" fn begin_edit(_this: *mut IComponentHandler, _id: ParamId) -> Tresult {
    K_RESULT_OK
}

unsafe extern "C" fn end_edit(_this: *mut IComponentHandler, _id: ParamId) -> Tresult {
    K_RESULT_OK
}

unsafe extern "C" fn perform_edit(
    this: *mut IComponentHandler,
    id: ParamId,
    value: ParamValue,
) -> Tresult {
    host_entry(K_INTERNAL_ERROR, || {
        // SAFETY: `this` is ours (see above).
        let h = unsafe { handler(this) };
        if h.edits.push((id, value)).is_err() {
            h.dropped_edits.fetch_add(1, Ordering::Relaxed);
        }
        K_RESULT_OK
    })
}

unsafe extern "C" fn restart_component(this: *mut IComponentHandler, flags: i32) -> Tresult {
    host_entry(K_INTERNAL_ERROR, || {
        // SAFETY: `this` is ours (see above).
        let h = unsafe { handler(this) };
        if flags & RESTART_LATENCY_CHANGED != 0 {
            h.latency_changed.store(true, Ordering::Release);
        }
        if flags & RESTART_PARAM_VALUES_CHANGED != 0 {
            h.params_changed.store(true, Ordering::Release);
        }
        K_RESULT_OK
    })
}

// Every `unsafe` block in these tests plays the plugin: it calls this
// module's C ABI with pointers the test owns.
#[cfg(test)]
#[allow(clippy::undocumented_unsafe_blocks)]
mod tests {
    use super::*;

    #[test]
    fn records_edits_and_restart_flags() {
        let h = ComponentHandler::new(0);
        let this = h.as_funknown().cast::<IComponentHandler>();
        let vt = unsafe { &**(this as *const *const IComponentHandlerVtbl) };
        assert_eq!(unsafe { (vt.perform_edit)(this, 7, 0.25) }, K_RESULT_OK);
        assert_eq!(
            unsafe { (vt.restart_component)(this, RESTART_LATENCY_CHANGED) },
            K_RESULT_OK
        );
        assert_eq!(h.pop_edit(), Some((7, 0.25)));
        assert_eq!(h.pop_edit(), None);
        assert!(h.take_latency_changed());
        assert!(!h.take_latency_changed(), "a poll clears it");
        assert!(!h.take_params_changed());
        for i in 0..70 {
            unsafe { (vt.perform_edit)(this, i, 0.0) };
        }
        assert_eq!(h.dropped_edits(), 6);
    }
}
