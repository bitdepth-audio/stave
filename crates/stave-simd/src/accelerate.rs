//! Apple's Accelerate (vDSP) behind [`Native`]: the interleaved DFT,
//! in place, for `f32` on macOS.
//!
//! The interleaved DFT routines arrived in macOS 12 and Bloom runs on 11,
//! so they are looked up by name when a plan is made (`dlsym`, never on
//! the audio thread): on a system without them, or for a length they do
//! not implement, there is no plan and `stave_dsp`'s own transform runs.
//!
//! The transforms are `stave_dsp`'s, by another algorithm: within a few
//! parts in 10⁷ of the largest bin, not bit for bit
//! (`stave_dsp`'s `fft::tests::accelerate_is_ours_within_rounding`). Each
//! runs in a [`Scratch`], 64-byte aligned, because vDSP's result depends on
//! the buffer's alignment (see [`Native`]).

use core::ffi::{c_char, c_void};
use std::sync::Arc;

use crate::complex::{Complex, Native};

type Setup = *mut c_void;
type Create = unsafe extern "C" fn(Setup, usize, i32, bool) -> Setup;
type Execute = unsafe extern "C" fn(Setup, *const f32, *mut f32);
type Destroy = unsafe extern "C" fn(Setup);

const FORWARD: i32 = 1;
const INVERSE: i32 = -1;

/// The three routines, found in the loaded Accelerate framework.
#[derive(Clone, Copy, Debug)]
struct Api {
    create: Create,
    execute: Execute,
    destroy: Destroy,
}

impl Api {
    fn find() -> Option<Self> {
        let path = c"/System/Library/Frameworks/Accelerate.framework/Accelerate";
        // SAFETY: `path` and the names are NUL-terminated C strings.
        // dlopen of a system framework (already in the shared cache) has no
        // other effect; the handle is never closed, so the symbols stay
        // valid for the process. Each symbol, where present, is the C
        // function the SDK's vDSP.h declares, whose signature the matching
        // type alias above spells: `vDSP_DFT_Interleaved_CreateSetup(Setup,
        // vDSP_Length, vDSP_DFT_Direction (int), vDSP_DFT_RealtoComplex
        // (bool)) -> Setup`, `vDSP_DFT_Interleaved_Execute(Setup, const
        // DSPComplex *, DSPComplex *)` (a DSPComplex is two floats) and
        // `vDSP_DFT_Interleaved_DestroySetup(Setup)`.
        unsafe {
            let handle = libc::dlopen(path.as_ptr(), libc::RTLD_LAZY | libc::RTLD_LOCAL);
            if handle.is_null() {
                return None;
            }
            let symbol =
                |name: &core::ffi::CStr| libc::dlsym(handle, name.as_ptr().cast::<c_char>());
            let create = symbol(c"vDSP_DFT_Interleaved_CreateSetup");
            let execute = symbol(c"vDSP_DFT_Interleaved_Execute");
            let destroy = symbol(c"vDSP_DFT_Interleaved_DestroySetup");
            if create.is_null() || execute.is_null() || destroy.is_null() {
                return None;
            }
            Some(Api {
                create: core::mem::transmute::<*mut c_void, Create>(create),
                execute: core::mem::transmute::<*mut c_void, Execute>(execute),
                destroy: core::mem::transmute::<*mut c_void, Destroy>(destroy),
            })
        }
    }
}

/// Four setups for one length: the complex transform of `len` points
/// and the real transform of `len` samples, each way. Destroyed when the
/// last [`Plan`] holding them drops.
#[derive(Debug)]
struct Setups {
    api: Api,
    len: usize,
    complex: [Setup; 2],
    real: [Setup; 2],
}

// SAFETY: a setup is read-only once made: vDSP_DFT_Interleaved_Execute
// reads its tables and writes only the caller's arrays, so one setup may
// run on any thread and on several at once (vDSP.h's only restriction is
// on creating setups that share data while one executes, and these are
// created each with no `Previous`, before anything executes).
unsafe impl Send for Setups {}
// SAFETY: as for `Send`.
unsafe impl Sync for Setups {}

impl Drop for Setups {
    fn drop(&mut self) {
        for setup in self.complex.into_iter().chain(self.real) {
            // SAFETY: each setup was returned non-null by `create` and is
            // destroyed once, here, when the last owner drops.
            unsafe { (self.api.destroy)(setup) };
        }
    }
}

/// Accelerate's transforms of one length (a cheap clone: the setups are
/// shared).
#[derive(Clone, Debug)]
pub struct Plan(Arc<Setups>);

/// Sixteen `f32`, 64-byte aligned: the unit a [`Scratch`] is made of.
#[derive(Clone, Copy, Debug)]
#[repr(C, align(64))]
struct Block([f32; 16]);

/// A transform's working buffer: `2·len` floats, 64-byte aligned.
#[derive(Clone, Debug)]
pub struct Scratch(Vec<Block>);

impl Scratch {
    fn new(floats: usize) -> Self {
        Scratch(vec![Block([0.0; 16]); floats.div_ceil(16)])
    }

    /// The buffer's floats.
    fn floats(&mut self) -> &mut [f32] {
        let len = 16 * self.0.len();
        // SAFETY: `Block` is `#[repr(C)]` around `[f32; 16]` (64 bytes,
        // its alignment, so no padding), so the vector's blocks are `len`
        // contiguous, initialised `f32`; the slice borrows `self` mutably.
        unsafe { core::slice::from_raw_parts_mut(self.0.as_mut_ptr().cast::<f32>(), len) }
    }
}

impl Plan {
    /// Run `setup` in place on the first `2·points` floats of `scratch`.
    #[inline]
    fn execute(&self, setup: Setup, scratch: &mut Scratch, points: usize) {
        let z = &mut scratch.floats()[..2 * points];
        // SAFETY: `setup` is one of this plan's, made for `points` complex
        // values (the complex setups for `len`, the real ones for `len/2`;
        // every caller passes the matching count), and `z` holds exactly
        // `2·points` floats; vDSP permits the input and output to be the
        // same array.
        unsafe { (self.0.api.execute)(setup, z.as_ptr(), z.as_mut_ptr()) };
    }
}

impl Native<f32> for Plan {
    type Scratch = Scratch;

    fn plan(len: usize) -> Option<Self> {
        if len < 4 || !len.is_power_of_two() {
            return None;
        }
        let api = Api::find()?;
        let make = |points: usize, direction: i32, real: bool| {
            // SAFETY: `create` is vDSP_DFT_Interleaved_CreateSetup; a null
            // `Previous` asks for new memory.
            let s = unsafe { (api.create)(core::ptr::null_mut(), points, direction, real) };
            (!s.is_null()).then_some(s)
        };
        let setups = [
            make(len, FORWARD, false),
            make(len, INVERSE, false),
            make(len / 2, FORWARD, true),
            make(len / 2, INVERSE, true),
        ];
        if setups.iter().any(Option::is_none) {
            for s in setups.into_iter().flatten() {
                // SAFETY: made just above by `create`, used by nothing.
                unsafe { (api.destroy)(s) };
            }
            return None;
        }
        let [cf, ci, rf, ri] = setups.map(|s| s.unwrap_or(core::ptr::null_mut()));
        let plan = Plan(Arc::new(Setups {
            api,
            len,
            complex: [cf, ci],
            real: [rf, ri],
        }));
        // Run each setup once here, so whatever vDSP does on a setup's
        // first execution happens at construction, not in the first audio
        // block that transforms.
        let mut scratch = Scratch::new(2 * len);
        for (setup, points) in [(cf, len), (ci, len), (rf, len / 2), (ri, len / 2)] {
            plan.execute(setup, &mut scratch, points);
        }
        Some(plan)
    }

    fn scratch(&self) -> Scratch {
        Scratch::new(2 * self.0.len)
    }

    fn forward(&self, data: &mut [Complex<f32>], scratch: &mut Scratch) {
        let n = self.0.len;
        load(&mut scratch.floats()[..2 * n], data);
        self.execute(self.0.complex[0], scratch, n);
        store(data, &scratch.floats()[..2 * n], 1.0);
    }

    fn inverse(&self, data: &mut [Complex<f32>], scratch: &mut Scratch) {
        let n = self.0.len;
        load(&mut scratch.floats()[..2 * n], data);
        self.execute(self.0.complex[1], scratch, n);
        store(data, &scratch.floats()[..2 * n], 1.0);
    }

    fn forward_real(&self, input: &[f32], spectrum: &mut [Complex<f32>], scratch: &mut Scratch) {
        let (n, m) = (self.0.len, self.0.len / 2);
        scratch.floats()[..n].copy_from_slice(&input[..n]);
        self.execute(self.0.real[0], scratch, m);
        // vDSP's real forward is twice the DFT, with the DC and Nyquist
        // bins' real parts packed into point 0: halve (exact) and unpack.
        let z = &scratch.floats()[..n];
        store(&mut spectrum[..m], z, 0.5);
        spectrum[0] = Complex::new(0.5 * z[0], 0.0);
        spectrum[m] = Complex::new(0.5 * z[1], 0.0);
    }

    fn inverse_real(&self, spectrum: &[Complex<f32>], output: &mut [f32], scratch: &mut Scratch) {
        let (n, m) = (self.0.len, self.0.len / 2);
        let z = &mut scratch.floats()[..n];
        load(z, &spectrum[..m]);
        // The Nyquist bin's real part packed into point 0 (vDSP's layout);
        // the imaginary parts of DC and Nyquist are ignored, as ours are.
        z[1] = spectrum[m].re;
        self.execute(self.0.real[1], scratch, m);
        output[..n].copy_from_slice(&scratch.floats()[..n]);
    }
}

/// `z` into `floats`, interleaved.
#[inline]
fn load(floats: &mut [f32], z: &[Complex<f32>]) {
    for (pair, z) in floats.chunks_exact_mut(2).zip(z) {
        pair[0] = z.re;
        pair[1] = z.im;
    }
}

/// Interleaved `floats` times `scale` (1 or ½: exact) into `z`.
#[inline]
fn store(z: &mut [Complex<f32>], floats: &[f32], scale: f32) {
    for (z, pair) in z.iter_mut().zip(floats.chunks_exact(2)) {
        *z = Complex::new(scale * pair[0], scale * pair[1]);
    }
}
