//! Block metrics for the editor's rails and load meter: peak dBFS
//! scanning (read-only), published through `WrapperTaps`.
//! Audio-thread safe throughout — no allocation, no locks.

/// # Safety
/// Pointer is null or valid for `frames` reads.
#[inline]
unsafe fn channel_peak(p: *mut f32, frames: usize) -> f32 {
    if p.is_null() {
        return 0.0;
    }
    // SAFETY: this function's contract.
    let s = unsafe { core::slice::from_raw_parts(p, frames) };
    let mut acc = [0.0f32; 4];
    let chunks = s.chunks_exact(4);
    let rem = chunks.remainder();
    for c in chunks {
        acc[0] = acc[0].max(c[0].abs());
        acc[1] = acc[1].max(c[1].abs());
        acc[2] = acc[2].max(c[2].abs());
        acc[3] = acc[3].max(c[3].abs());
    }
    let mut pk = acc[0].max(acc[1]).max(acc[2]).max(acc[3]);
    for &v in rem {
        pk = pk.max(v.abs());
    }
    pk
}

#[inline]
fn to_db(pk: f32) -> f64 {
    if pk > 1e-6 {
        20.0 * f64::from(pk).log10()
    } else {
        -120.0
    }
}

#[inline]
unsafe fn list_peaks(ptrs: &[*mut f32], frames: usize) -> ([f64; 3], f32, bool) {
    // SAFETY: caller guarantees every non-null pointer in `ptrs` is valid for `frames` reads.
    let left = ptrs
        .first()
        .map_or(0.0, |&p| unsafe { channel_peak(p, frames) });
    // SAFETY: as above.
    let right = ptrs
        .get(1)
        .map_or(left, |&p| unsafe { channel_peak(p, frames) });
    // SAFETY: as above.
    let rest = ptrs
        .iter()
        .skip(2)
        .fold(0.0f32, |pk, &p| pk.max(unsafe { channel_peak(p, frames) }));
    let all = left.max(right).max(rest);
    let has_channel = ptrs.iter().any(|p| !p.is_null());
    ([to_db(all), to_db(left), to_db(right)], all, has_channel)
}

/// Peak levels in dBFS (−120 floor for silence): all channels, the
/// first, and the second (the first again for mono) — the order
/// [`WrapperTaps::publish_peaks`](super::WrapperTaps::publish_peaks) takes.
///
/// # Safety
/// Every non-null pointer is valid for `frames` reads.
pub unsafe fn peaks(ptrs: &[*mut f32], frames: usize) -> [f64; 3] {
    // SAFETY: this function's contract.
    unsafe { list_peaks(ptrs, frames) }.0
}

/// Combined peak levels and input-silence check in a single pass over
/// `main`, scanning `aux` only when `main` is silent.
///
/// # Safety
/// Every non-null pointer in `main` and `aux` is valid for `frames` reads.
pub unsafe fn input_peaks_and_silent(
    main: &[*mut f32],
    aux: &[&[*mut f32]],
    frames: usize,
) -> ([f64; 3], bool) {
    // SAFETY: this function's contract.
    let (pks, max_main, has_main) = unsafe { list_peaks(main, frames) };
    let silent = has_main
        && max_main <= super::rest::SILENT
        && aux.iter().all(|list| {
            list.iter().all(|&p| {
                // SAFETY: this function's contract.
                unsafe { channel_peak(p, frames) <= super::rest::SILENT }
            })
        });
    (pks, silent)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fused_input_peaks_and_silent_matches_separate_checks() {
        let mut l = [0.0f32; 11];
        let mut r = [0.0f32; 11];
        let mut aux = [0.0f32; 11];
        // SAFETY: pointers remain valid for 11 reads in this test scope.
        let (pks, silent) = unsafe {
            let main = [l.as_mut_ptr(), r.as_mut_ptr()];
            let aux_list = [aux.as_mut_ptr()];
            input_peaks_and_silent(&main, &[&aux_list], 11)
        };
        assert!(silent);
        assert_eq!(pks, [-120.0, -120.0, -120.0]);

        aux[9] = 0.25;
        // SAFETY: pointers remain valid for 11 reads in this test scope.
        let (_, silent_aux) = unsafe {
            let main = [l.as_mut_ptr(), r.as_mut_ptr()];
            let aux_list = [aux.as_mut_ptr()];
            input_peaks_and_silent(&main, &[&aux_list], 11)
        };
        assert!(!silent_aux);

        l[5] = -0.5;
        // SAFETY: pointers remain valid for 11 reads in this test scope.
        let (pks_loud, silent_main, expected) = unsafe {
            let main = [l.as_mut_ptr(), r.as_mut_ptr()];
            let aux_list = [aux.as_mut_ptr()];
            let (pks, silent) = input_peaks_and_silent(&main, &[&aux_list], 11);
            (pks, silent, peaks(&main, 11))
        };
        assert!(!silent_main);
        assert_eq!(pks_loud, expected);
    }
}
