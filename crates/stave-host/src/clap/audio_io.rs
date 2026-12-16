//! A CLAP plugin's audio ports as buffers: every port the plugin declares
//! gets channels (CLAP hands a buffer to each), the main input port is
//! fed from the caller's inputs and the main output port is copied to the
//! caller's outputs; the rest carry silence in and are discarded out.
//! Reserved at open for `max_block` frames; a block only moves lengths.

use clack_host::prelude::*;

/// One direction's ports: channels per port, which one is main.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct PortSet {
    pub channels: Vec<u32>,
    pub main: Option<usize>,
}

impl PortSet {
    /// Channels of the main port (0 without one).
    pub fn main_channels(&self) -> usize {
        self.main.map_or(0, |m| self.channels[m] as usize)
    }

    fn total(&self) -> usize {
        self.channels.iter().map(|&c| c as usize).sum()
    }
}

pub(crate) struct AudioIo {
    in_ports: AudioPorts,
    out_ports: AudioPorts,
    /// `[port][channel][frame]`.
    ins: Vec<Vec<Vec<f32>>>,
    outs: Vec<Vec<Vec<f32>>>,
    main_in: Option<usize>,
    main_out: Option<usize>,
}

impl AudioIo {
    pub fn new(ins: &PortSet, outs: &PortSet, max_block: usize) -> Self {
        let alloc = |set: &PortSet| -> Vec<Vec<Vec<f32>>> {
            set.channels
                .iter()
                .map(|&c| vec![vec![0.0; max_block]; c as usize])
                .collect()
        };
        Self {
            in_ports: AudioPorts::with_capacity(ins.total(), ins.channels.len()),
            out_ports: AudioPorts::with_capacity(outs.total(), outs.channels.len()),
            ins: alloc(ins),
            outs: alloc(outs),
            main_in: ins.main,
            main_out: outs.main,
        }
    }

    /// Feed frames `start..start + n` of `inputs` to the main input
    /// port, run `f` on the port buffers, then copy the main output port
    /// to the same frames of `outputs`.
    pub fn run<R>(
        &mut self,
        inputs: &[&[f32]],
        outputs: &mut [&mut [f32]],
        start: usize,
        n: usize,
        f: impl FnOnce(&InputAudioBuffers<'_>, &mut OutputAudioBuffers<'_>) -> R,
    ) -> R {
        for (p, port) in self.ins.iter_mut().enumerate() {
            for (c, ch) in port.iter_mut().enumerate() {
                match inputs.get(c).filter(|_| Some(p) == self.main_in) {
                    Some(src) => ch[..n].copy_from_slice(&src[start..start + n]),
                    None => ch[..n].fill(0.0),
                }
            }
        }
        let ins = self
            .in_ports
            .with_input_buffers(self.ins.iter_mut().map(|port| AudioPortBuffer {
                latency: 0,
                channels: AudioPortBufferType::f32_input_only(port.iter_mut().map(|ch| {
                    InputChannel {
                        buffer: &mut ch[..n],
                        is_constant: false,
                    }
                })),
            }));
        let main_len = self.main_out.map_or(0, |m| self.outs[m].len());
        let main_out = self.main_out;
        let mut main_outs = Some(outputs.iter_mut());
        // A block, so the borrow of `outputs` ends before the fill below.
        let r = {
            let mut outs =
                self.out_ports
                    .with_output_buffers(self.outs.iter_mut().enumerate().map(|(p, port)| {
                        let mut main_iter = if Some(p) == main_out {
                            main_outs.take()
                        } else {
                            None
                        };
                        AudioPortBuffer {
                            latency: 0,
                            channels: AudioPortBufferType::f32_output_only(port.iter_mut().map(
                                move |ch| {
                                    if let Some(dst) = main_iter
                                        .as_mut()
                                        .and_then(|it| it.next())
                                        .and_then(|o| o.get_mut(start..start + n))
                                    {
                                        dst
                                    } else {
                                        &mut ch[..n]
                                    }
                                },
                            )),
                        }
                    }));
            f(&ins, &mut outs)
        };
        for out in outputs.iter_mut().skip(main_len) {
            if let Some(dst) = out.get_mut(start..start + n) {
                dst.fill(0.0);
            }
        }
        r
    }

    /// Silence frames `start..start + n` of the caller's outputs (a
    /// failed process).
    pub fn silence(outputs: &mut [&mut [f32]], start: usize, n: usize) {
        for out in outputs.iter_mut() {
            if let Some(dst) = out.get_mut(start..start + n) {
                dst.fill(0.0);
            }
        }
    }
}
