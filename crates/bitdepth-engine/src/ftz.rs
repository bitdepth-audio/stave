//! Flush-to-zero on the threads that run audio.
//!
//! A recursive stage fed a decaying signal ends up computing on
//! subnormal floats, which some CPUs handle in microcode at many times
//! the cost of a normal operation. With flush-to-zero the hardware
//! reads and writes them as zero. The mode is per thread, so the engine
//! sets it wherever processors run: for the whole of
//! [`AudioEngine::process`](crate::AudioEngine::process) on its calling
//! thread, and for the life of every pool worker.

/// Flush-to-zero on the calling thread until dropped, which puts the
/// thread's floating-point control register back as it was. Nothing on
/// targets without one (wasm32) and under Miri.
pub struct FlushToZero {
    #[cfg(all(target_arch = "aarch64", not(miri)))]
    saved: u64,
    #[cfg(all(target_arch = "x86_64", not(miri)))]
    saved: u32,
}

/// FPCR's FZ bit: subnormal inputs and results are zero.
#[cfg(all(target_arch = "aarch64", not(miri)))]
const FPCR_FZ: u64 = 1 << 24;
/// MXCSR's FZ (subnormal results are zero) and DAZ (subnormal inputs are
/// zero) bits.
#[cfg(all(target_arch = "x86_64", not(miri)))]
const MXCSR_FZ_DAZ: u32 = 0x8040;

#[cfg(all(target_arch = "aarch64", not(miri)))]
fn read() -> u64 {
    let v: u64;
    // SAFETY: reads FPCR into a register; no memory, no stack.
    unsafe { core::arch::asm!("mrs {}, fpcr", out(reg) v, options(nomem, nostack)) };
    v
}

#[cfg(all(target_arch = "aarch64", not(miri)))]
fn write(v: u64) {
    // SAFETY: writes FPCR; callers change only its FZ bit, or restore a
    // value `read` returned on this thread.
    unsafe { core::arch::asm!("msr fpcr, {}", in(reg) v, options(nomem, nostack)) };
}

#[cfg(all(target_arch = "x86_64", not(miri)))]
fn read() -> u32 {
    let mut v: u32 = 0;
    // SAFETY: `stmxcsr` stores MXCSR into `v`, a live aligned u32.
    unsafe {
        core::arch::asm!("stmxcsr [{}]", in(reg) &mut v, options(nostack, preserves_flags));
    }
    v
}

#[cfg(all(target_arch = "x86_64", not(miri)))]
fn write(v: u32) {
    // SAFETY: `ldmxcsr` loads MXCSR from `v`; callers change only its FZ
    // and DAZ bits, or restore a value `read` returned on this thread.
    unsafe {
        core::arch::asm!("ldmxcsr [{}]", in(reg) &v, options(nostack, preserves_flags, readonly));
    }
}

impl FlushToZero {
    /// Turn the mode on for the calling thread.
    #[inline]
    #[must_use = "the mode ends when the guard is dropped"]
    pub fn engage() -> Self {
        #[cfg(all(target_arch = "aarch64", not(miri)))]
        {
            let saved = read();
            write(saved | FPCR_FZ);
            Self { saved }
        }
        #[cfg(all(target_arch = "x86_64", not(miri)))]
        {
            let saved = read();
            write(saved | MXCSR_FZ_DAZ);
            Self { saved }
        }
        #[cfg(any(miri, not(any(target_arch = "aarch64", target_arch = "x86_64"))))]
        Self {}
    }

    /// Whether the calling thread is in flush-to-zero mode, read from its
    /// control register. Always false where [`engage`](Self::engage) does
    /// nothing.
    pub fn engaged() -> bool {
        #[cfg(all(target_arch = "aarch64", not(miri)))]
        {
            read() & FPCR_FZ == FPCR_FZ
        }
        #[cfg(all(target_arch = "x86_64", not(miri)))]
        {
            read() & MXCSR_FZ_DAZ == MXCSR_FZ_DAZ
        }
        #[cfg(any(miri, not(any(target_arch = "aarch64", target_arch = "x86_64"))))]
        false
    }
}

impl Drop for FlushToZero {
    fn drop(&mut self) {
        #[cfg(all(any(target_arch = "aarch64", target_arch = "x86_64"), not(miri)))]
        write(self.saved);
    }
}
