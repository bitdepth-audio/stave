//! VST3 has no raw MIDI input: a host turns control changes, pitch bend
//! and channel pressure into parameter changes through the controller's
//! `IMidiMapping`. [`MidiMap`] asks it once per (channel, controller) at
//! split time, on the main thread, and caches every answer so the audio
//! thread only looks one up.
//!
//! Only channel 0 is asked (if the plugin's first event input has a
//! channel at all): Bitdepth plays every note and controller there, and
//! some plugins fault when asked about other channels before their
//! processor has messaged their controller. Serum 2 dereferences null
//! for the mod wheel and pitch bend on channel 1 up, because stave-host
//! does not yet create the `IMessage` objects its halves talk through.

use stave_vst3_sys::{
    BusInfo, IComponentVtbl, IMidiMappingVtbl, ParamId, BUS_DIR_INPUT, IID_IMIDI_MAPPING,
    K_RESULT_OK, MEDIA_TYPE_EVENT,
};

use super::com::Com;
use crate::realtime::{Expression, VST3_CONTROLLERS};

/// MIDI channels per event bus.
const CHANNELS: usize = 16;

/// Channels asked about (see the module).
const ASKED_CHANNELS: usize = 1;

/// Marks a controller the plugin maps to nothing.
const UNMAPPED: ParamId = ParamId::MAX;

/// The plugin's controller → parameter assignments on event bus 0.
pub(crate) struct MidiMap {
    /// `CHANNELS * VST3_CONTROLLERS` ids, `UNMAPPED` where none; empty
    /// when the plugin has no `IMidiMapping`.
    ids: Box<[ParamId]>,
}

impl MidiMap {
    /// No assignments (a plugin without `IMidiMapping`).
    pub fn empty() -> Self {
        Self {
            ids: Box::default(),
        }
    }

    /// Ask `assign(channel, controller)` for each of the first `channels`
    /// channels (at most 16) and every controller number (0..=127,
    /// `kAfterTouch`, `kPitchBend`), once each.
    pub fn build(channels: usize, mut assign: impl FnMut(i16, i16) -> Option<ParamId>) -> Self {
        let mut ids = vec![UNMAPPED; CHANNELS * VST3_CONTROLLERS].into_boxed_slice();
        let asked = channels.min(CHANNELS) * VST3_CONTROLLERS;
        for (i, slot) in ids[..asked].iter_mut().enumerate() {
            let (channel, ctrl) = (i / VST3_CONTROLLERS, i % VST3_CONTROLLERS);
            if let Some(id) = assign(channel as i16, ctrl as i16) {
                *slot = id;
            }
        }
        let ids = if ids.iter().all(|&id| id == UNMAPPED) {
            Box::default()
        } else {
            ids
        };
        Self { ids }
    }

    /// The edit controller's assignments on channel 0 of the component's
    /// first event input; empty when it has no `IMidiMapping` or no event
    /// input. Main thread (it calls the controller).
    ///
    /// # Safety
    /// `controller` is a live edit controller (any COM object whose
    /// `queryInterface` follows the SDK) and `component` its live
    /// component.
    pub unsafe fn query<V>(controller: &Com<V>, component: &Com<IComponentVtbl>) -> Self {
        // SAFETY: all-zero is a valid `BusInfo` (integers, a UTF-16 array).
        let mut bus = unsafe { std::mem::zeroed::<BusInfo>() };
        // SAFETY: the component's own method on the live object; `bus` is writable.
        let r = unsafe {
            (component.vtbl().get_bus_info)(
                component.as_ptr(),
                MEDIA_TYPE_EVENT,
                BUS_DIR_INPUT,
                0,
                &mut bus,
            )
        };
        let channels = if r == K_RESULT_OK {
            bus.channel_count.max(0) as usize
        } else {
            0
        };
        if channels == 0 {
            return Self::empty();
        }
        // SAFETY: IMidiMappingVtbl is the layout IID_IMIDI_MAPPING names.
        let Some(mapping) = (unsafe { controller.query::<IMidiMappingVtbl>(&IID_IMIDI_MAPPING) })
        else {
            return Self::empty();
        };
        let get = mapping.vtbl().get_midi_controller_assignment;
        Self::build(channels.min(ASKED_CHANNELS), |channel, ctrl| {
            let mut id: ParamId = UNMAPPED;
            // SAFETY: the interface's own method on the live object; `id`
            // is a writable ParamID.
            let r = unsafe { get(mapping.as_ptr(), 0, channel, ctrl, &mut id) };
            (r == K_RESULT_OK && id != UNMAPPED).then_some(id)
        })
    }

    /// The parameter `x` drives and the normalized value it takes, if
    /// the plugin maps its controller on its channel.
    pub fn map(&self, x: &Expression) -> Option<(ParamId, f64)> {
        let (ctrl, value) = x.vst3();
        let i = usize::from(x.channel & 0x0F) * VST3_CONTROLLERS + usize::from(ctrl);
        let id = *self.ids.get(i)?;
        (id != UNMAPPED).then_some((id, value))
    }
}

// The `unsafe` blocks in these tests play the plugin: a stub
// `IMidiMapping` object the test owns.
#[cfg(test)]
#[allow(clippy::undocumented_unsafe_blocks)]
mod tests {
    use std::ffi::c_void;
    use std::sync::atomic::{AtomicU32, Ordering};

    use stave_vst3_sys::{FUnknown, Tresult, Tuid, IID_FUNKNOWN, K_NO_INTERFACE, K_RESULT_FALSE};

    use super::*;
    use crate::realtime::ExpressionKind;

    /// A plugin controller that maps CC1 → 11, CC64 → 64 and pitch bend
    /// → 99 on channel 0, and counts the questions it is asked.
    #[repr(C)]
    struct Stub {
        vtbl: *const IMidiMappingVtbl,
        asked: AtomicU32,
        refs: AtomicU32,
    }

    unsafe extern "C" fn qi(
        this: *mut FUnknown,
        iid: *const Tuid,
        obj: *mut *mut c_void,
    ) -> Tresult {
        let iid = unsafe { *iid };
        if iid == IID_IMIDI_MAPPING || iid == IID_FUNKNOWN {
            unsafe { add_ref(this) };
            unsafe { *obj = this.cast() };
            K_RESULT_OK
        } else {
            unsafe { *obj = std::ptr::null_mut() };
            K_NO_INTERFACE
        }
    }
    unsafe extern "C" fn add_ref(this: *mut FUnknown) -> u32 {
        unsafe { &*(this as *const Stub) }
            .refs
            .fetch_add(1, Ordering::Relaxed)
            + 1
    }
    unsafe extern "C" fn release(this: *mut FUnknown) -> u32 {
        unsafe { &*(this as *const Stub) }
            .refs
            .fetch_sub(1, Ordering::Relaxed)
            - 1
    }
    unsafe extern "C" fn assign(
        this: *mut FUnknown,
        bus: i32,
        channel: i16,
        ctrl: i16,
        id: *mut ParamId,
    ) -> Tresult {
        let stub = unsafe { &*(this as *const Stub) };
        stub.asked.fetch_add(1, Ordering::Relaxed);
        let mapped = match (bus, channel, ctrl) {
            (0, 0, 1) => 11,
            (0, 0, 64) => 64,
            (0, 0, 129) => 99,
            _ => return K_RESULT_FALSE,
        };
        unsafe { *id = mapped };
        K_RESULT_OK
    }

    static VTBL: IMidiMappingVtbl = IMidiMappingVtbl {
        query_interface: qi,
        add_ref,
        release,
        get_midi_controller_assignment: assign,
    };

    #[test]
    fn asks_once_per_controller_and_maps_from_the_cache() {
        let stub = Box::new(Stub {
            vtbl: &VTBL,
            asked: AtomicU32::new(0),
            refs: AtomicU32::new(1),
        });
        let ptr = Box::into_raw(stub);
        let com: Com<IMidiMappingVtbl> = unsafe { Com::adopt(ptr.cast()) }.unwrap();
        unsafe { (*ptr).refs.fetch_add(1, Ordering::Relaxed) }; // keep the box ours past `com`
        let stub = unsafe { &*ptr };
        let get = VTBL.get_midi_controller_assignment;
        // As `query` does once it has the bus's channel count.
        let map = MidiMap::build(16, |channel, ctrl| {
            let mut id = UNMAPPED;
            let r = unsafe { get(com.as_ptr(), 0, channel, ctrl, &mut id) };
            (r == K_RESULT_OK).then_some(id)
        });
        assert_eq!(
            stub.asked.load(Ordering::Relaxed) as usize,
            CHANNELS * VST3_CONTROLLERS
        );
        let x = |channel, kind| Expression::new(0, channel, kind);
        assert_eq!(
            map.map(&x(0, ExpressionKind::Cc { cc: 64, value: 1.0 })),
            Some((64, 1.0))
        );
        assert_eq!(
            map.map(&x(0, ExpressionKind::Cc { cc: 1, value: 0.5 })),
            Some((11, 0.5))
        );
        assert_eq!(
            map.map(&x(0, ExpressionKind::PitchBend(0.0))),
            Some((99, 0.5))
        );
        assert_eq!(
            map.map(&x(0, ExpressionKind::Pressure(1.0))),
            None,
            "aftertouch is unmapped"
        );
        assert_eq!(
            map.map(&x(1, ExpressionKind::Cc { cc: 64, value: 1.0 })),
            None,
            "only channel 0"
        );
        assert_eq!(
            stub.asked.load(Ordering::Relaxed) as usize,
            CHANNELS * VST3_CONTROLLERS,
            "lookups ask nothing"
        );
        drop(com);
        drop(unsafe { Box::from_raw(ptr) });
    }

    #[test]
    fn only_the_buss_channels_are_asked() {
        let mut asked = Vec::new();
        let map = MidiMap::build(1, |channel, ctrl| {
            asked.push(channel);
            (ctrl == 129).then_some(5)
        });
        assert!(asked.iter().all(|&c| c == 0) && asked.len() == VST3_CONTROLLERS);
        assert_eq!(
            map.map(&Expression::new(0, 0, ExpressionKind::PitchBend(0.0))),
            Some((5, 0.5))
        );
        assert_eq!(
            map.map(&Expression::new(0, 3, ExpressionKind::PitchBend(0.0))),
            None
        );
    }

    #[test]
    fn no_assignments_is_an_empty_map() {
        let map = MidiMap::build(16, |_, _| None);
        assert!(
            map.ids.is_empty(),
            "nothing kept for a plugin that maps nothing"
        );
        assert_eq!(
            map.map(&Expression::new(0, 0, ExpressionKind::PitchBend(1.0))),
            None
        );
    }
}
