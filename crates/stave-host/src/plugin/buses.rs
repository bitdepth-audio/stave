//! VST3 bus discovery and activation, before the component starts processing.

use stave_vst3_sys::{
    BusInfo, IAudioProcessorVtbl, IComponentVtbl, SpeakerArrangement, BUS_DIR_INPUT,
    BUS_DIR_OUTPUT, K_EMPTY, K_RESULT_OK, K_STEREO, MEDIA_TYPE_AUDIO, MEDIA_TYPE_EVENT,
};

use super::com::{utf16_z, Com, Initialized};
use super::HostError;

pub(super) struct Buses {
    pub inputs: usize,
    pub active_outputs: usize,
    pub output_channels: usize,
    pub event_inputs: bool,
    pub stereo_outputs: Vec<String>,
}

struct BusSetup<'a> {
    component: &'a Initialized<IComponentVtbl>,
    processor: &'a Com<IAudioProcessorVtbl>,
}

impl BusSetup<'_> {
    fn count(&self, media: i32, dir: i32) -> i32 {
        let c = self.component;
        // SAFETY: the live component's own method.
        unsafe { (c.vtbl().get_bus_count)(c.as_ptr(), media, dir) }.max(0)
    }

    fn info(&self, dir: i32, index: i32) -> Option<BusInfo> {
        let c = self.component;
        // SAFETY: BusInfo contains integer scalars and an inline UTF-16 array.
        let mut info = unsafe { std::mem::zeroed::<BusInfo>() };
        // SAFETY: writable BusInfo, integer index and live component.
        let r =
            unsafe { (c.vtbl().get_bus_info)(c.as_ptr(), MEDIA_TYPE_AUDIO, dir, index, &mut info) };
        (r == K_RESULT_OK).then_some(info)
    }

    fn arrangement(&self, dir: i32, index: i32) -> Option<SpeakerArrangement> {
        let p = self.processor;
        let mut speakers = K_EMPTY;
        // SAFETY: the live processor's own method writes one speaker arrangement.
        let r = unsafe { (p.vtbl().get_bus_arrangement)(p.as_ptr(), dir, index, &mut speakers) };
        (r == K_RESULT_OK).then_some(speakers)
    }

    fn set(&self, media: i32, dir: i32, index: i32, active: bool) -> i32 {
        let c = self.component;
        // SAFETY: live component, before setActive, with an advertised bus index.
        unsafe { (c.vtbl().activate_bus)(c.as_ptr(), media, dir, index, u8::from(active)) }
    }

    fn stereo_names(&self, count: i32) -> Vec<String> {
        let mut names = Vec::new();
        for i in 0..count {
            let Some(info) = self.info(BUS_DIR_OUTPUT, i) else {
                break;
            };
            if info.channel_count != 2 || self.arrangement(BUS_DIR_OUTPUT, i) != Some(K_STEREO) {
                break;
            }
            let name = utf16_z(&info.name);
            names.push(if name.is_empty() {
                format!("Out {}", i + 1)
            } else {
                name
            });
        }
        names
    }
}

pub(super) fn activate(
    component: &Initialized<IComponentVtbl>,
    processor: &Com<IAudioProcessorVtbl>,
    requested: Option<usize>,
) -> Result<Buses, HostError> {
    let setup = BusSetup {
        component,
        processor,
    };
    let nout = setup.count(MEDIA_TYPE_AUDIO, BUS_DIR_OUTPUT);
    let ins = setup.count(MEDIA_TYPE_AUDIO, BUS_DIR_INPUT);
    let events = setup.count(MEDIA_TYPE_EVENT, BUS_DIR_INPUT);
    let advertised = setup.stereo_names(nout);
    let active = requested.unwrap_or(1);
    if let Some(count) = requested {
        if count == 0 || count > nout as usize {
            return Err(HostError::OutputRouting(format!(
                "requested {count} buses, the plugin declares {nout}"
            )));
        }
    }
    for i in 0..ins {
        setup.set(MEDIA_TYPE_AUDIO, BUS_DIR_INPUT, i, i == 0);
    }
    for i in 0..nout {
        let on = (i as usize) < active;
        let result = setup.set(MEDIA_TYPE_AUDIO, BUS_DIR_OUTPUT, i, on);
        if requested.is_some() && result != K_RESULT_OK {
            let call = if on {
                "activateBus(audio output)"
            } else {
                "deactivateBus(audio output)"
            };
            return Err(HostError::call(call)(result));
        }
    }
    for i in 0..events {
        let r = setup.set(MEDIA_TYPE_EVENT, BUS_DIR_INPUT, i, i == 0);
        if requested.is_some() && i == 0 && r != K_RESULT_OK {
            return Err(HostError::call("activateBus(event input)")(r));
        }
    }
    let inputs = if ins == 0 {
        0
    } else {
        setup
            .info(BUS_DIR_INPUT, 0)
            .map_or(0, |b| b.channel_count.max(0) as usize)
    };
    let main = if nout == 0 {
        0
    } else {
        setup
            .info(BUS_DIR_OUTPUT, 0)
            .map_or(0, |b| b.channel_count.max(0) as usize)
    };
    let active_outputs = requested.unwrap_or(usize::from(main != 0));
    let output_channels = match requested {
        Some(count) => {
            let confirmed = setup.stereo_names(count as i32);
            if confirmed.len() != count {
                return Err(HostError::OutputRouting(format!(
                    "output bus {} did not report a stereo L/R arrangement",
                    confirmed.len() + 1
                )));
            }
            count * 2
        }
        None => main,
    };
    Ok(Buses {
        inputs,
        active_outputs,
        output_channels,
        event_inputs: events > 0,
        stereo_outputs: advertised,
    })
}
