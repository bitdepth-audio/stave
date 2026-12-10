//! Data-parallel work over independent cases: each case runs whole on
//! one thread and its result lands by its index, so the numbers never
//! depend on the thread count.

/// The threads a measurement's data-parallel work may use:
/// `RAYON_NUM_THREADS`, else `STAVE_OFFLOAD_JOBS` (a build host's
/// per-job share, `scripts/offload.sh`), else the machine's parallelism.
/// The one place the workspace reads the cap; everything that takes a
/// thread count (a design study's `Bench::threads`, [`map`]) is given it.
pub fn threads() -> usize {
    ["RAYON_NUM_THREADS", "STAVE_OFFLOAD_JOBS"]
        .iter()
        .find_map(|k| {
            std::env::var(k)
                .ok()?
                .parse::<usize>()
                .ok()
                .filter(|&n| n > 0)
        })
        .unwrap_or_else(|| std::thread::available_parallelism().map_or(1, |n| n.get()))
}

/// `f` over `items` on at most `threads` threads, results in order.
pub fn map<T: Sync, R: Send>(threads: usize, items: &[T], f: impl Fn(&T) -> R + Sync) -> Vec<R> {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Mutex;
    let next = AtomicUsize::new(0);
    let out: Mutex<Vec<Option<R>>> = Mutex::new((0..items.len()).map(|_| None).collect());
    std::thread::scope(|scope| {
        for _ in 0..threads.min(items.len()).max(1) {
            scope.spawn(|| loop {
                let i = next.fetch_add(1, Ordering::Relaxed);
                let Some(item) = items.get(i) else { break };
                let r = f(item);
                out.lock().unwrap()[i] = Some(r);
            });
        }
    });
    out.into_inner()
        .unwrap()
        .into_iter()
        .map(Option::unwrap)
        .collect()
}

#[cfg(test)]
mod tests {
    #[test]
    fn results_keep_their_order_at_any_thread_count() {
        let items: Vec<u64> = (0..37).collect();
        let want: Vec<u64> = items.iter().map(|i| i * i).collect();
        for threads in [1, 2, 5, 64] {
            assert_eq!(super::map(threads, &items, |i| i * i), want);
        }
        assert!(super::map(4, &[] as &[u64], |i| *i).is_empty());
    }
}
