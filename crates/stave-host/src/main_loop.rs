//! The app's main-thread run loop, as far as plugins see it: the timers
//! and file descriptors a plugin's editor registers through the host
//! (VST3 `Linux::IRunLoop`, CLAP `timer-support` and
//! `posix-fd-support`), kept per thread and run by the app from its own
//! event loop.
//!
//! An X11 editor has no event loop of its own: it reads its display
//! connection when the host says the descriptor is readable, and
//! repaints on the host's timer. The app calls [`service`] from its UI
//! thread (every frame, and again by the deadline it returns); a
//! `Waker` thread (unix) watches the descriptors meanwhile and wakes the app
//! when one is readable, so X input reaches an idle window without a
//! spin.
//!
//! **One thread.** The registry is thread-local: register and service
//! on the UI thread, the one plugins call their main thread. A pass is
//! not re-entrant (a [`service`] inside a callback does nothing), and
//! what a callback registers waits for the next pass.
//!
//! **Owners.** Every entry belongs to an [`Owner`] (an editor's run
//! loop, a CLAP instance). [`forget`] drops whatever an owner left
//! behind, and an owner with a liveness token is pruned, never called,
//! once the token's `Arc` is gone, so a plugin that forgets to
//! unregister cannot be called into after it closed.
//!
//! Nothing here runs on the audio thread.

use std::cell::{Cell, RefCell};
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

#[cfg(unix)]
pub use self::fds::{add_fd, modify_fd, remove_fd, remove_fds, waker, Waker, ERROR, READ, WRITE};

/// Who registered an entry: a key (an address the registrant owns) and,
/// optionally, a token that is alive while the registrant is.
#[derive(Clone, Debug)]
pub struct Owner {
    key: usize,
    alive: Option<Weak<()>>,
}

impl Owner {
    /// An owner that lives until it [`forget`]s its entries.
    pub fn new(key: usize) -> Self {
        Owner { key, alive: None }
    }

    /// An owner whose entries are dropped, uncalled, once `alive` is.
    pub fn alive_while(key: usize, alive: &Arc<()>) -> Self {
        Owner {
            key,
            alive: Some(Arc::downgrade(alive)),
        }
    }

    pub fn key(&self) -> usize {
        self.key
    }

    fn is_alive(&self) -> bool {
        self.alive.as_ref().is_none_or(|a| a.strong_count() > 0)
    }
}

/// A callback, out of its entry while it runs.
type Slot<F> = Option<Box<F>>;

struct Timer {
    id: u32,
    owner: Owner,
    tag: usize,
    period: Duration,
    due: Instant,
    call: Slot<dyn FnMut()>,
}

#[derive(Default)]
struct Registry {
    timers: Vec<Timer>,
    #[cfg(unix)]
    fds: Vec<fds::Fd>,
    next_id: u32,
    #[cfg(unix)]
    watch: Option<Arc<fds::Watch>>,
}

impl Registry {
    fn id(&mut self) -> u32 {
        // 0 and u32::MAX are never handed out (CLAP's invalid id).
        self.next_id = match self.next_id.wrapping_add(1) {
            0 | u32::MAX => 1,
            n => n,
        };
        self.next_id
    }

    /// Drop the entries `keep` refuses, returning them to be dropped
    /// outside the borrow (a callback's captures may call back in).
    fn retain(&mut self, keep: impl Fn(&Owner, usize) -> bool) -> Dropped {
        let mut dropped = Dropped::default();
        let (kept, gone) = std::mem::take(&mut self.timers)
            .into_iter()
            .partition(|t| keep(&t.owner, t.tag));
        self.timers = kept;
        dropped.timers = gone;
        #[cfg(unix)]
        {
            let (kept, gone): (Vec<_>, Vec<_>) = std::mem::take(&mut self.fds)
                .into_iter()
                .partition(|f| keep(&f.owner, f.tag));
            self.fds = kept;
            if !gone.is_empty() {
                self.fds_changed();
            }
            dropped.fds = gone;
        }
        dropped
    }
}

/// Entries taken out of the registry, dropped once it is released.
#[derive(Default)]
struct Dropped {
    timers: Vec<Timer>,
    #[cfg(unix)]
    fds: Vec<fds::Fd>,
}

impl Dropped {
    fn count(&self) -> usize {
        #[cfg(unix)]
        let fds = self.fds.len();
        #[cfg(not(unix))]
        let fds = 0;
        self.timers.len() + fds
    }
}

thread_local! {
    static LOOP: RefCell<Registry> = RefCell::new(Registry::default());
    /// Inside a `service` pass.
    static SERVICING: Cell<bool> = const { Cell::new(false) };
}

fn with<T>(f: impl FnOnce(&mut Registry) -> T) -> T {
    LOOP.with(|r| f(&mut r.borrow_mut()))
}

/// Call `call` every `period` (at least a millisecond), from the next
/// [`service`] after it is due. The timer's id, never 0 or `u32::MAX`.
pub fn add_timer(owner: &Owner, tag: usize, period: Duration, call: impl FnMut() + 'static) -> u32 {
    let period = period.max(Duration::from_millis(1));
    with(|r| {
        let id = r.id();
        r.timers.push(Timer {
            id,
            owner: owner.clone(),
            tag,
            period,
            due: Instant::now() + period,
            call: Some(Box::new(call)),
        });
        id
    })
}

/// Take out the timers `pick` chooses, to be dropped outside the borrow.
fn take_timers(pick: impl Fn(&Timer) -> bool) -> Vec<Timer> {
    with(|r| {
        let (gone, kept) = std::mem::take(&mut r.timers)
            .into_iter()
            .partition::<Vec<_>, _>(|t| pick(t));
        r.timers = kept;
        gone
    })
}

/// Stop timer `id` of owner `key`. False when it has none such.
pub fn remove_timer(key: usize, id: u32) -> bool {
    !take_timers(|t| t.owner.key == key && t.id == id).is_empty()
}

/// Stop every timer of owner `key` registered with `tag`; how many.
pub fn remove_timers(key: usize, tag: usize) -> usize {
    take_timers(|t| t.owner.key == key && t.tag == tag).len()
}

/// Drop everything owner `key` registered on this thread; how many.
pub fn forget(key: usize) -> usize {
    let dropped = with(|r| r.retain(|o, _| o.key != key));
    dropped.count()
}

/// How many timers and descriptors owner `key` has on this thread.
pub fn registered(key: usize) -> (usize, usize) {
    with(|r| {
        let timers = r.timers.iter().filter(|t| t.owner.key == key).count();
        #[cfg(unix)]
        let fds = r.fds.iter().filter(|f| f.owner.key == key).count();
        #[cfg(not(unix))]
        let fds = 0;
        (timers, fds)
    })
}

/// How many timers and descriptors this thread has, of every owner.
pub fn counts() -> (usize, usize) {
    with(|r| {
        #[cfg(unix)]
        let fds = r.fds.len();
        #[cfg(not(unix))]
        let fds = 0;
        (r.timers.len(), fds)
    })
}

/// Run one pass at `now`: dispatch the descriptors that are ready, fire
/// the timers that are due, and return when the next timer is (`None`
/// with no timers). Call it on the UI thread every frame and again by
/// that deadline.
pub fn service(now: Instant) -> Option<Instant> {
    if SERVICING.with(|s| s.replace(true)) {
        return None;
    }
    // Owners that are gone: pruned, never called.
    drop(with(|r| r.retain(|o, _| o.is_alive())));
    #[cfg(unix)]
    fds::dispatch();
    let due: Vec<u32> = with(|r| {
        r.timers
            .iter()
            .filter(|t| t.due <= now)
            .map(|t| t.id)
            .collect()
    });
    for id in due {
        let call = with(|r| {
            let t = r.timers.iter_mut().find(|t| t.id == id)?;
            // The next tick a period on, or a period from now when it
            // fell behind (no burst of catch-up calls).
            t.due += t.period;
            if t.due <= now {
                t.due = now + t.period;
            }
            t.call.take()
        });
        let Some(mut call) = call else { continue };
        call();
        // Put back unless the callback removed its timer meanwhile.
        let left = with(|r| match r.timers.iter_mut().find(|t| t.id == id) {
            Some(t) => {
                t.call = Some(call);
                None
            }
            None => Some(call),
        });
        drop(left);
    }
    let next = with(|r| {
        #[cfg(unix)]
        if let Some(watch) = &r.watch {
            watch.serviced();
        }
        r.timers.iter().map(|t| t.due).min()
    });
    SERVICING.with(|s| s.set(false));
    next
}

/// Descriptors (unix): `poll`ed in each pass, and by the [`Waker`].
#[cfg(unix)]
mod fds {
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Mutex;
    use std::thread::JoinHandle;

    use super::*;

    /// Readiness flags, CLAP's values (`CLAP_POSIX_FD_*`).
    pub const READ: u32 = 1 << 0;
    pub const WRITE: u32 = 1 << 1;
    pub const ERROR: u32 = 1 << 2;

    pub(super) struct Fd {
        pub owner: Owner,
        pub tag: usize,
        fd: RawFd,
        flags: u32,
        call: Slot<dyn FnMut(RawFd, u32)>,
    }

    fn events(flags: u32) -> libc::c_short {
        let mut e = 0;
        if flags & READ != 0 {
            e |= libc::POLLIN;
        }
        if flags & WRITE != 0 {
            e |= libc::POLLOUT;
        }
        e
    }

    fn ready(revents: libc::c_short) -> u32 {
        let mut f = 0;
        if revents & (libc::POLLIN | libc::POLLHUP) != 0 {
            f |= READ;
        }
        if revents & libc::POLLOUT != 0 {
            f |= WRITE;
        }
        if revents & (libc::POLLERR | libc::POLLNVAL) != 0 {
            f |= ERROR;
        }
        f
    }

    impl Registry {
        pub(super) fn fds_changed(&self) {
            if let Some(watch) = &self.watch {
                watch.set(self.fds.iter().map(|f| (f.fd, events(f.flags))).collect());
            }
        }
    }

    /// Call `call(fd, ready)` from each [`service`] pass in which `fd`
    /// is ready for what `flags` asks ([`READ`], [`WRITE`]; an error is
    /// always reported). One entry per owner and descriptor: false when
    /// the owner has `fd` already.
    pub fn add_fd(
        owner: &Owner,
        tag: usize,
        fd: RawFd,
        flags: u32,
        call: impl FnMut(RawFd, u32) + 'static,
    ) -> bool {
        if fd < 0 {
            return false;
        }
        with(|r| {
            if r.fds.iter().any(|f| f.owner.key == owner.key && f.fd == fd) {
                return false;
            }
            r.fds.push(Fd {
                owner: owner.clone(),
                tag,
                fd,
                flags,
                call: Some(Box::new(call)),
            });
            r.fds_changed();
            true
        })
    }

    /// What owner `key` waits on `fd` for now. False when it has no such
    /// descriptor.
    pub fn modify_fd(key: usize, fd: RawFd, flags: u32) -> bool {
        with(|r| {
            let Some(f) = r.fds.iter_mut().find(|f| f.owner.key == key && f.fd == fd) else {
                return false;
            };
            f.flags = flags;
            r.fds_changed();
            true
        })
    }

    /// Take out the descriptors `pick` chooses, to be dropped outside
    /// the borrow.
    fn take_fds(pick: impl Fn(&Fd) -> bool) -> Vec<Fd> {
        with(|r| {
            let (gone, kept) = std::mem::take(&mut r.fds)
                .into_iter()
                .partition::<Vec<_>, _>(|f| pick(f));
            r.fds = kept;
            if !gone.is_empty() {
                r.fds_changed();
            }
            gone
        })
    }

    /// Stop watching `fd` for owner `key`. False when it had no such
    /// descriptor.
    pub fn remove_fd(key: usize, fd: RawFd) -> bool {
        !take_fds(|f| f.owner.key == key && f.fd == fd).is_empty()
    }

    /// Stop watching every descriptor of owner `key` registered with
    /// `tag`; how many.
    pub fn remove_fds(key: usize, tag: usize) -> usize {
        take_fds(|f| f.owner.key == key && f.tag == tag).len()
    }

    /// One `poll` of every descriptor, without waiting, and the ready
    /// ones dispatched. A descriptor in error (`POLLERR`, `POLLNVAL`) is
    /// told once and dropped.
    pub(super) fn dispatch() {
        let mut polled: Vec<libc::pollfd> = with(|r| {
            r.fds
                .iter()
                .map(|f| libc::pollfd {
                    fd: f.fd,
                    events: events(f.flags),
                    revents: 0,
                })
                .collect()
        });
        if polled.is_empty() {
            return;
        }
        // SAFETY: a valid array of `polled.len()` pollfds; no wait.
        let n = unsafe { libc::poll(polled.as_mut_ptr(), polled.len() as libc::nfds_t, 0) };
        if n <= 0 {
            return;
        }
        for p in polled.iter().filter(|p| p.revents != 0) {
            let flags = ready(p.revents);
            // The first entry on this descriptor still registered (the
            // same descriptor may be several owners').
            let fd = p.fd;
            let call = with(|r| {
                let f = r.fds.iter_mut().find(|f| f.fd == fd && f.call.is_some())?;
                Some((f.owner.key, f.call.take()?))
            });
            let Some((key, mut call)) = call else {
                continue;
            };
            call(fd, flags);
            let failed = flags & ERROR != 0;
            let left = with(|r| {
                match r
                    .fds
                    .iter()
                    .position(|f| f.owner.key == key && f.fd == fd && f.call.is_none())
                {
                    Some(i) if failed => {
                        let f = r.fds.remove(i);
                        r.fds_changed();
                        drop(f.call);
                        Some(call)
                    }
                    Some(i) => {
                        r.fds[i].call = Some(call);
                        None
                    }
                    None => Some(call),
                }
            });
            if failed {
                eprintln!("main loop: descriptor {fd} is in error; no longer watched");
            }
            drop(left);
        }
    }

    /// What a [`Waker`] thread watches, shared with the UI thread.
    pub(super) struct Watch {
        fds: Mutex<Vec<(RawFd, libc::c_short)>>,
        /// Written to say "look again" (the list changed, a pass ran, stop).
        poke: OwnedFd,
        /// The waker woke the app and waits for its next pass.
        awaiting: AtomicBool,
        stop: AtomicBool,
    }

    impl Watch {
        fn set(&self, fds: Vec<(RawFd, libc::c_short)>) {
            *self.fds.lock().unwrap_or_else(|e| e.into_inner()) = fds;
            self.poke();
        }

        pub(super) fn serviced(&self) {
            if self.awaiting.swap(false, Ordering::AcqRel) {
                self.poke();
            }
        }

        fn poke(&self) {
            let byte = 1u8;
            // SAFETY: a byte from a valid buffer to our own pipe; a full
            // (non-blocking) pipe already holds a poke.
            unsafe { libc::write(self.poke.as_raw_fd(), (&raw const byte).cast(), 1) };
        }
    }

    /// The thread that wakes the app when a registered descriptor is
    /// ready (see [`waker`]). Dropping it stops the thread.
    pub struct Waker {
        watch: Arc<Watch>,
        thread: Option<JoinHandle<()>>,
    }

    /// Watch this thread's descriptors from a thread of their own and
    /// call `wake` (which asks the UI thread for a frame, and so a
    /// [`service`] pass) when one is ready. After a wake it waits for
    /// that pass, so a descriptor the app has not read yet does not spin.
    pub fn waker(wake: impl Fn() + Send + 'static) -> std::io::Result<Waker> {
        let mut ends = [0; 2];
        // SAFETY: a valid out-array for the two ends.
        if unsafe { libc::pipe(ends.as_mut_ptr()) } != 0 {
            return Err(std::io::Error::last_os_error());
        }
        // SAFETY: the two descriptors `pipe` just made, owned from here.
        let (read, write) =
            unsafe { (OwnedFd::from_raw_fd(ends[0]), OwnedFd::from_raw_fd(ends[1])) };
        for fd in [&read, &write] {
            // SAFETY: our own descriptors.
            unsafe {
                libc::fcntl(fd.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC);
                let fl = libc::fcntl(fd.as_raw_fd(), libc::F_GETFL);
                libc::fcntl(fd.as_raw_fd(), libc::F_SETFL, fl | libc::O_NONBLOCK);
            }
        }
        let watch = Arc::new(Watch {
            fds: Mutex::new(Vec::new()),
            poke: write,
            awaiting: AtomicBool::new(false),
            stop: AtomicBool::new(false),
        });
        with(|r| {
            r.watch = Some(Arc::clone(&watch));
            r.fds_changed();
        });
        let shared = Arc::clone(&watch);
        let thread = std::thread::Builder::new()
            .name("main-loop-waker".into())
            .spawn(move || watch_loop(&shared, &read, &wake))?;
        Ok(Waker {
            watch,
            thread: Some(thread),
        })
    }

    fn drain(pipe: &OwnedFd) {
        let mut buf = [0u8; 64];
        // SAFETY: reads into a valid buffer from our non-blocking pipe.
        while unsafe { libc::read(pipe.as_raw_fd(), buf.as_mut_ptr().cast(), buf.len()) } > 0 {}
    }

    fn wait(fds: &mut [libc::pollfd]) {
        // SAFETY: a valid array of `fds.len()` pollfds.
        unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, -1) };
    }

    fn watch_loop(watch: &Watch, pipe: &OwnedFd, wake: &dyn Fn()) {
        let pipe_fd = libc::pollfd {
            fd: pipe.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        while !watch.stop.load(Ordering::Acquire) {
            let mut fds: Vec<libc::pollfd> = watch
                .fds
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .iter()
                .map(|&(fd, events)| libc::pollfd {
                    fd,
                    events,
                    revents: 0,
                })
                .collect();
            fds.push(pipe_fd);
            wait(&mut fds);
            let (pipe_ready, rest) = fds.split_last().expect("the pipe is in the set");
            if pipe_ready.revents != 0 {
                drain(pipe);
            }
            if watch.stop.load(Ordering::Acquire) {
                break;
            }
            if rest.iter().any(|p| p.revents != 0) {
                watch.awaiting.store(true, Ordering::Release);
                wake();
                // Until the app's next pass (or a change, or stop).
                wait(&mut [pipe_fd]);
                drain(pipe);
            }
        }
    }

    impl Drop for Waker {
        fn drop(&mut self) {
            self.watch.stop.store(true, Ordering::Release);
            self.watch.poke();
            if let Some(thread) = self.thread.take() {
                let _ = thread.join();
            }
            with(|r| {
                if r.watch
                    .as_ref()
                    .is_some_and(|w| Arc::ptr_eq(w, &self.watch))
                {
                    r.watch = None;
                }
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use std::rc::Rc;

    use super::*;

    fn counter() -> (Rc<Cell<u32>>, impl FnMut() + 'static) {
        let n = Rc::new(Cell::new(0));
        let m = Rc::clone(&n);
        (n, move || m.set(m.get() + 1))
    }

    #[test]
    fn a_timer_fires_when_due_and_says_the_next_deadline() {
        let owner = Owner::new(1);
        let (n, tick) = counter();
        let id = add_timer(&owner, 0, Duration::from_millis(16), tick);
        assert!(id != 0 && id != u32::MAX);
        let t0 = Instant::now();
        let next = service(t0).expect("a deadline");
        assert_eq!(n.get(), 0, "not due yet");
        assert!(next > t0 && next <= t0 + Duration::from_millis(16));
        let next2 = service(next).expect("a deadline");
        assert_eq!(n.get(), 1, "fired at its deadline");
        assert_eq!(next2, next + Duration::from_millis(16), "a period on");
        // Far behind: one call, then a period from now (no burst).
        let late = next2 + Duration::from_secs(1);
        assert_eq!(service(late), Some(late + Duration::from_millis(16)));
        assert_eq!(n.get(), 2);
        assert!(remove_timer(1, id));
        assert!(!remove_timer(1, id), "once");
        assert_eq!(service(late + Duration::from_secs(1)), None, "no timers");
        assert_eq!(n.get(), 2);
    }

    #[test]
    fn a_callback_can_unregister_itself_and_register_another() {
        let owner = Owner::new(2);
        let id = Rc::new(Cell::new(0));
        let (n, mut tick) = counter();
        let (m, tock) = counter();
        let tock = RefCell::new(Some(tock));
        let me = Rc::clone(&id);
        let o = owner.clone();
        id.set(add_timer(&owner, 7, Duration::from_millis(1), move || {
            tick();
            assert!(remove_timer(2, me.get()), "its own timer, mid-call");
            if let Some(tock) = tock.borrow_mut().take() {
                add_timer(&o, 8, Duration::from_millis(1), tock);
            }
            // Not re-entrant: a pass inside a pass does nothing.
            assert_eq!(service(Instant::now() + Duration::from_secs(9)), None);
        }));
        let later = Instant::now() + Duration::from_secs(1);
        service(later);
        assert_eq!((n.get(), m.get()), (1, 0), "the new timer waits a pass");
        assert_eq!(registered(2), (1, 0));
        service(later + Duration::from_secs(1));
        assert_eq!((n.get(), m.get()), (1, 1));
        assert_eq!(remove_timers(2, 8), 1);
        assert_eq!(registered(2), (0, 0));
    }

    #[test]
    fn forget_drops_what_an_owner_left_behind_and_a_dead_owner_is_never_called() {
        let (n, tick) = counter();
        add_timer(&Owner::new(3), 0, Duration::from_millis(1), tick);
        let (m, tock) = counter();
        let alive = Arc::new(());
        add_timer(
            &Owner::alive_while(4, &alive),
            0,
            Duration::from_millis(1),
            tock,
        );
        assert_eq!(forget(3), 1);
        assert_eq!(registered(3), (0, 0));
        drop(alive);
        assert_eq!(registered(4), (1, 0), "still listed until a pass");
        service(Instant::now() + Duration::from_secs(1));
        assert_eq!((n.get(), m.get()), (0, 0), "neither called");
        assert_eq!(registered(4), (0, 0), "pruned");
    }

    #[test]
    fn captures_are_dropped_outside_the_registry() {
        // A capture whose drop calls back in (a COM release that ends in
        // an unregister) must not find the registry borrowed.
        struct Reenter;
        impl Drop for Reenter {
            fn drop(&mut self) {
                assert_eq!(registered(5), (0, 0));
                forget(5);
            }
        }
        let r = Reenter;
        add_timer(&Owner::new(5), 0, Duration::from_millis(1), move || {
            let _ = &r;
        });
        assert_eq!(forget(5), 1);
    }

    #[cfg(unix)]
    mod fds {
        use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};

        use super::super::*;
        use super::*;

        fn pipe() -> (OwnedFd, OwnedFd) {
            let mut ends = [0; 2];
            // SAFETY: a valid out-array; the two ends are owned from here.
            unsafe {
                assert_eq!(libc::pipe(ends.as_mut_ptr()), 0);
                (OwnedFd::from_raw_fd(ends[0]), OwnedFd::from_raw_fd(ends[1]))
            }
        }

        fn write(fd: &OwnedFd) {
            // SAFETY: one byte to our own pipe.
            let wrote = unsafe { libc::write(fd.as_raw_fd(), b"x".as_ptr().cast(), 1) };
            assert_eq!(wrote, 1);
        }

        #[test]
        fn a_readable_descriptor_is_dispatched_and_removed() {
            let (r, w) = pipe();
            let seen = Rc::new(Cell::new(0u32));
            let s = Rc::clone(&seen);
            let owner = Owner::new(10);
            assert!(add_fd(&owner, 1, r.as_raw_fd(), READ, move |_, flags| s.set(flags)));
            assert!(
                !add_fd(&owner, 1, r.as_raw_fd(), READ, |_, _| ()),
                "once per owner"
            );
            service(Instant::now());
            assert_eq!(seen.get(), 0, "nothing to read");
            write(&w);
            service(Instant::now());
            assert_eq!(seen.get(), READ);
            assert!(modify_fd(10, r.as_raw_fd(), READ | WRITE));
            assert_eq!(remove_fds(10, 1), 1);
            assert!(!remove_fd(10, r.as_raw_fd()));
            assert_eq!(registered(10), (0, 0));
        }

        #[test]
        fn a_descriptor_in_error_is_told_once_and_dropped() {
            let (r, w) = pipe();
            let raw = r.as_raw_fd();
            drop((r, w));
            let seen = Rc::new(Cell::new(0u32));
            let s = Rc::clone(&seen);
            assert!(add_fd(&Owner::new(11), 0, raw, READ, move |_, flags| {
                s.set(s.get() + 1);
                assert_ne!(flags & ERROR, 0);
            }));
            service(Instant::now());
            service(Instant::now());
            assert_eq!(seen.get(), 1);
            assert_eq!(registered(11), (0, 0));
        }

        #[test]
        fn the_waker_wakes_the_app_once_per_pass() {
            let (r, w) = pipe();
            let (tx, rx) = std::sync::mpsc::channel();
            let waker = waker(move || tx.send(()).unwrap()).unwrap();
            let read = Rc::new(Cell::new(0));
            let n = Rc::clone(&read);
            let fd = r.as_raw_fd();
            add_fd(&Owner::new(12), 0, fd, READ, move |fd, _| {
                let mut b = [0u8; 8];
                // SAFETY: reads our own pipe into a valid buffer.
                unsafe { libc::read(fd, b.as_mut_ptr().cast(), 1) };
                n.set(n.get() + 1);
            });
            let soon = Duration::from_millis(200);
            assert!(rx.recv_timeout(soon).is_err(), "nothing ready");
            write(&w);
            write(&w);
            rx.recv_timeout(Duration::from_secs(5)).expect("woken");
            assert!(rx.recv_timeout(soon).is_err(), "no spin before the pass");
            service(Instant::now());
            assert_eq!(read.get(), 1);
            // One byte left: woken again after the pass.
            rx.recv_timeout(Duration::from_secs(5))
                .expect("woken again");
            service(Instant::now());
            assert_eq!(read.get(), 2);
            assert!(rx.recv_timeout(soon).is_err(), "drained");
            forget(12);
            drop(waker);
        }
    }
}
