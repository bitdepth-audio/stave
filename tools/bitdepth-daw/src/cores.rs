//! The machine's cores by kind, and how many engine workers that makes.
//!
//! Measured with `bitdepth-bench` (a 64-track session, 64 to 256 frames,
//! time-constraint threads):
//!
//! - Two kinds of core (an M1, 4 + 4): block time stops falling at the
//!   performance cores. At 64 frames 3, 4, 5, 6 and 8 workers take 412,
//!   339, 342, 342 and 345 µs; a worker on an efficiency core takes a
//!   whole cluster at about a third of the speed, so the extra workers
//!   cost CPU and make the worst block later (356 µs at 4, 380 at 8).
//! - One kind with two threads a core (8 cores, 16 threads): the second
//!   threads still help. 8, 12 and 16 workers take 235, 212 and 204 µs at
//!   64 frames and 706, 595 and 582 at 256, for about 70% more CPU past 8;
//!   16 is no better than 12 and its worst block is later, so two threads
//!   stay free for the interface, as before.

/// Physical cores by kind (a machine with one kind has no efficiency
/// cores), and the hardware threads on all of them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cores {
    pub performance: usize,
    pub efficiency: usize,
    pub threads: usize,
}

/// Most workers an engine is given, whatever the machine.
const MOST: usize = 12;

impl Cores {
    /// This machine's cores (every core a performance core where the
    /// system does not tell them apart).
    pub fn of_this_machine() -> Self {
        let threads = std::thread::available_parallelism().map_or(1, |n| n.get());
        let (performance, efficiency) = os::cores().unwrap_or((threads, 0));
        Self {
            performance,
            efficiency,
            threads,
        }
    }

    /// Engine workers, the device callback's thread included, at most
    /// twelve. With two kinds of core, one a performance core: the
    /// efficiency cores are left to the interface and the rest of the
    /// system. With one kind, every hardware thread but two from eight
    /// threads up, and up to four below that.
    pub fn workers(self) -> usize {
        if self.efficiency > 0 {
            self.performance.clamp(1, MOST)
        } else if self.threads >= 8 {
            (self.threads - 2).min(MOST)
        } else {
            self.threads.clamp(1, 4)
        }
    }
}

#[cfg(target_os = "macos")]
mod os {
    /// A count the kernel keeps under `name` (NUL-terminated).
    fn sysctl(name: &[u8]) -> Option<usize> {
        let (mut value, mut size) = (0i32, std::mem::size_of::<i32>());
        // SAFETY: `name` ends in NUL; the kernel writes at most `size`
        // bytes into `value`, which is that large.
        let status = unsafe {
            libc::sysctlbyname(
                name.as_ptr().cast(),
                (&raw mut value).cast(),
                &mut size,
                std::ptr::null_mut(),
                0,
            )
        };
        (status == 0 && value > 0).then_some(value as usize)
    }

    /// Performance level 0 is the fastest kind; an Intel Mac has no levels.
    pub fn cores() -> Option<(usize, usize)> {
        Some((
            sysctl(b"hw.perflevel0.physicalcpu\0").or_else(|| sysctl(b"hw.physicalcpu\0"))?,
            sysctl(b"hw.perflevel1.physicalcpu\0").unwrap_or(0),
        ))
    }
}

#[cfg(windows)]
mod os {
    use windows_sys::Win32::System::SystemInformation::{
        GetLogicalProcessorInformationEx, RelationProcessorCore,
        SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX,
    };

    /// One record a physical core: those of the highest efficiency class
    /// are the performance cores (one class on a machine of one kind).
    pub fn cores() -> Option<(usize, usize)> {
        let mut bytes = 0u32;
        // SAFETY: a null buffer of length 0 asks for the length needed.
        unsafe {
            GetLogicalProcessorInformationEx(
                RelationProcessorCore,
                std::ptr::null_mut(),
                &mut bytes,
            )
        };
        // u64s, so every record is aligned.
        let mut buffer = vec![0u64; (bytes as usize).div_ceil(8)];
        // SAFETY: the buffer holds `bytes` bytes, as the call asked for.
        let ok = unsafe {
            GetLogicalProcessorInformationEx(
                RelationProcessorCore,
                buffer.as_mut_ptr().cast(),
                &mut bytes,
            )
        };
        if ok == 0 {
            return None;
        }
        let (mut classes, mut at) = (Vec::new(), 0usize);
        while at < bytes as usize {
            // SAFETY: the system filled `bytes` bytes with records, each
            // giving its own size; `at` is the start of one, and for this
            // relationship the union holds a processor.
            let (size, class) = unsafe {
                let record = buffer
                    .as_ptr()
                    .cast::<u8>()
                    .add(at)
                    .cast::<SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX>();
                (
                    (*record).Size as usize,
                    (*record).Anonymous.Processor.EfficiencyClass,
                )
            };
            if size == 0 {
                return None;
            }
            classes.push(u32::from(class));
            at += size;
        }
        (!classes.is_empty()).then(|| super::by_rank(&classes))
    }
}

#[cfg(target_os = "linux")]
mod os {
    /// The kernel's capacity of each CPU, where it gives one (machines of
    /// more than one kind): the CPUs at the highest are the performance
    /// cores. These are logical CPUs; such machines have one thread a core.
    pub fn cores() -> Option<(usize, usize)> {
        let cpus = std::thread::available_parallelism().ok()?.get();
        let capacities: Vec<u32> = (0..cpus)
            .map(|cpu| {
                let path = format!("/sys/devices/system/cpu/cpu{cpu}/cpu_capacity");
                std::fs::read_to_string(path).ok()?.trim().parse().ok()
            })
            .collect::<Option<_>>()?;
        Some(super::by_rank(&capacities))
    }
}

#[cfg(not(any(target_os = "macos", windows, target_os = "linux")))]
mod os {
    pub fn cores() -> Option<(usize, usize)> {
        None
    }
}

/// Performance and efficiency cores from a rank each (a capacity, an
/// efficiency class): those at the highest are the performance cores.
#[cfg(any(windows, target_os = "linux", test))]
fn by_rank(ranks: &[u32]) -> (usize, usize) {
    let best = ranks.iter().max().copied().unwrap_or(0);
    let performance = ranks.iter().filter(|&&r| r == best).count();
    (performance, ranks.len() - performance)
}

#[cfg(test)]
mod tests {
    use super::{by_rank, Cores, MOST};

    fn workers(performance: usize, efficiency: usize, threads: usize) -> usize {
        Cores {
            performance,
            efficiency,
            threads,
        }
        .workers()
    }

    #[test]
    fn two_kinds_of_core_give_a_worker_a_performance_core() {
        assert_eq!(workers(4, 4, 8), 4, "an M1");
        assert_eq!(workers(8, 2, 10), 8);
        assert_eq!(workers(2, 8, 10), 2);
        assert_eq!(workers(8, 8, 24), 8, "two threads a performance core");
        assert_eq!(workers(16, 16, 32), MOST);
    }

    #[test]
    fn one_kind_gives_every_thread_but_two_from_eight_up() {
        assert_eq!(workers(8, 0, 16), MOST, "eight cores, sixteen threads");
        assert_eq!(workers(8, 0, 8), 6);
        assert_eq!(workers(6, 0, 12), 10);
        assert_eq!(workers(4, 0, 4), 4);
        assert_eq!(workers(6, 0, 6), 4);
        assert_eq!(workers(1, 0, 1), 1, "the callback's thread alone");
        assert_eq!(workers(0, 0, 0), 1, "counts that could not be read");
        assert_eq!(workers(32, 0, 64), MOST);
    }

    #[test]
    fn the_cores_at_the_highest_rank_are_the_performance_cores() {
        assert_eq!(by_rank(&[1024, 1024, 446, 446, 446, 446]), (2, 4));
        assert_eq!(by_rank(&[1024; 8]), (8, 0));
        assert_eq!(by_rank(&[0; 8]), (8, 0), "one efficiency class");
        assert_eq!(by_rank(&[1, 1, 0, 0, 0, 0, 1, 1]), (4, 4));
    }

    /// Whatever this machine is, it has a performance core, no more
    /// cores than threads, and at least one worker.
    #[test]
    fn this_machine_has_cores() {
        let cores = Cores::of_this_machine();
        assert!(cores.performance >= 1, "{cores:?}");
        assert!(
            cores.performance + cores.efficiency <= cores.threads,
            "{cores:?}"
        );
        assert!((1..=MOST).contains(&cores.workers()));
    }
}
