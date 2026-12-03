//! **Plan** — a capture plan from the command line, either kind.

use bitdepth_capture::{device, ir};

use crate::args::Args;
use crate::ir_flags;

/// A plan of either kind.
pub enum Plan {
    Ir(ir::Plan),
    Device(device::Plan),
}

impl Plan {
    /// The plan for `kind` (`ir` or `device`) at `sample_rate`, from the
    /// signal flags (`--level-dbfs`, and for `ir` the sweep flags).
    pub fn from_flags(kind: &str, sample_rate: u32, args: &mut Args) -> Result<Self, String> {
        match kind {
            "ir" => Ok(Self::Ir(ir::Plan::new(
                sample_rate,
                ir_flags::options(args)?,
            )?)),
            "device" => {
                let level = args.optional("level-dbfs")?.unwrap_or(0.0);
                Ok(Self::Device(
                    device::Plan::new(sample_rate)?.with_send_level(level)?,
                ))
            }
            other => Err(format!("unknown kind {other:?}: use ir or device")),
        }
    }

    pub fn signal(&self) -> Vec<f32> {
        match self {
            Self::Ir(p) => p.signal(),
            Self::Device(p) => p.signal(),
        }
    }
}
