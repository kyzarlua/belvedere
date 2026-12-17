//! Ahead-of-frame view-heap buffer pass (`LARP_HEAP_AHEAD`, ported from bandaid/jaxe;
//! default OFF to match `launch.ps1`; set `LARP_HEAP_AHEAD=1`/`on` to enable the
//! background pass, or `LARP_HEAP_AHEAD=order` to run inline on a separate ordered host list).
//!
//! Moves the once-per-frame 8–11 ms view-heap buffer refresh pass
//! (`crate::draw::State::heap_buffers_pass`) off the title's recording threads onto
//! a dedicated `larp-heap-ahead` background thread kicked at `Present`. The pass
//! records into its own lightweight `HostList`, which is submitted immediately
//! ahead of the first `ExecuteCommandLists` in the frame containing a list that
//! uses heap-indexed buffer views.

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Condvar, Mutex, MutexGuard, OnceLock};
use std::time::Instant;

use crate::list::Detached;
use crate::object::This;

/// Key under which a host list notes that it asked for the heap's strides
/// (`crate::host::HostList::first_use`).
pub(crate) const ASKED: usize = usize::MAX - 0x5e;

struct State {
    frame: u64,
    heap: usize,
    asked: bool,
    running: bool,
    covered: bool,
    ready: Option<Detached>,
}

// SAFETY: D3D12 objects are free-threaded; the host list in `ready` is owned
// exclusively by whichever thread takes it out.
unsafe impl Send for State {}

static STATE: Mutex<State> = Mutex::new(State {
    frame: u64::MAX,
    heap: 0,
    asked: false,
    running: false,
    covered: false,
    ready: None,
});
static WORK: Condvar = Condvar::new();
static MADE: Condvar = Condvar::new();

static STATS: [AtomicU64; 9] = [const { AtomicU64::new(0) }; 9];
const PASSES: usize = 0;
const PASS_US: usize = 1;
const SENT: usize = 2;
const DROPPED: usize = 3;
const STOOD: usize = 4;
const STOOD_US: usize = 5;
const STOOD_MOST: usize = 6;
const SERVED: usize = 7;
const INSIDE: usize = 8;

fn state() -> MutexGuard<'static, State> {
    STATE.lock().unwrap_or_else(|e| e.into_inner())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    Off,
    Ahead,
    Order,
}

fn parse_mode(raw: Option<&str>) -> Mode {
    match raw.map(|s| s.trim().to_ascii_lowercase()).as_deref() {
        None | Some("" | "0" | "off" | "false" | "no") => Mode::Off,
        Some("order") => Mode::Order,
        Some("1" | "on" | "true" | "yes") => Mode::Ahead,
        Some(other) => {
            tracing::warn!("heap ahead: unknown LARP_HEAP_AHEAD={other}; using off");
            Mode::Off
        }
    }
}

fn mode() -> Mode {
    static MODE: OnceLock<Mode> = OnceLock::new();
    *MODE.get_or_init(|| {
        let asked = parse_mode(std::env::var("LARP_HEAP_AHEAD").ok().as_deref());
        match asked {
            Mode::Off => Mode::Off,
            Mode::Order => {
                if !crate::host::late() {
                    tracing::warn!("LARP_HEAP_AHEAD=order needs late submissions; disabled");
                    return Mode::Off;
                }
                tracing::info!("view-heap buffer pass: separate ordered list (LARP_HEAP_AHEAD=order)");
                Mode::Order
            }
            Mode::Ahead => {
                if started() {
                    Mode::Ahead
                } else {
                    Mode::Off
                }
            }
        }
    })
}

/// Whether the pass is made ahead of the frame on our background thread (`LARP_HEAP_AHEAD=1`).
#[inline]
pub(crate) fn on() -> bool {
    mode() == Mode::Ahead
}

/// Whether `LARP_HEAP_AHEAD=order` is active.
#[inline]
pub(crate) fn order() -> bool {
    mode() == Mode::Order
}

/// `LARP_HEAP_AHEAD=order`: runs the frame's pass inline into its own host list.
pub(crate) fn made_in_order(
    heap: &crate::descriptor::Heap,
    host: &crate::descriptor::host::HostHeap,
    frame: u64,
) -> bool {
    if !order() {
        return false;
    }
    let unsent = {
        let mut st = state();
        if st.frame == frame {
            STATS[SERVED].fetch_add(1, Relaxed);
            return true;
        }
        st.frame = frame;
        st.running = true;
        st.ready.take()
    };
    if let Some(list) = unsent {
        STATS[DROPPED].fetch_add(1, Relaxed);
        crate::list::recycle(vec![list], &[]);
    }
    let began = Instant::now();
    let made = crate::list::spare_list().map(|list| {
        list.reset();
        if let Some(buffer) = host.strides_buffer() {
            list.keep(buffer);
        }
        crate::draw::State::heap_buffers_pass(&list, heap, host, frame);
        list.close();
        Detached::own(list)
    });
    STATS[PASSES].fetch_add(1, Relaxed);
    STATS[PASS_US].fetch_add(began.elapsed().as_micros() as u64, Relaxed);
    STATS[INSIDE].fetch_add(1, Relaxed);
    {
        let mut st = state();
        st.running = false;
        st.ready = made;
    }
    MADE.notify_all();
    true
}

fn started() -> bool {
    if !crate::host::late() {
        tracing::warn!("LARP_HEAP_AHEAD=1 needs late submissions; pass stays inline");
        return false;
    }
    let worker = || {
        crate::host::frame_thread();
        // ABOVE_NORMAL (+1): stays ahead of NORMAL job/audio workers (0)
        // without preempting HIGHEST (+2) Render/Subrender recording threads.
        #[cfg(windows)]
        unsafe {
            use windows_sys::Win32::System::Threading::{GetCurrentThread, SetThreadPriority};
            SetThreadPriority(GetCurrentThread(), 1);
        }
        let ended = std::panic::catch_unwind(serve);
        if ended.is_err() {
            crate::host::fail(format_args!("larp-heap-ahead thread panicked"));
        }
    };
    if let Err(e) = std::thread::Builder::new().name("larp-heap-ahead".into()).spawn(worker) {
        tracing::warn!(error = %e, "LARP_HEAP_AHEAD=1: failed to spawn worker; pass stays inline");
        return false;
    }
    tracing::info!(
        "view-heap buffer pass: running ahead of each frame on dedicated worker thread (LARP_HEAP_AHEAD=1)"
    );
    true
}

fn serve() {
    loop {
        let heap = {
            let mut st = state();
            while !st.asked {
                st = WORK.wait(st).unwrap_or_else(|e| e.into_inner());
            }
            st.asked = false;
            st.running = true;
            st.heap
        };
        let began = Instant::now();
        let made = make(heap as This);
        STATS[PASSES].fetch_add(1, Relaxed);
        STATS[PASS_US].fetch_add(began.elapsed().as_micros() as u64, Relaxed);
        {
            let mut st = state();
            st.running = false;
            st.ready = made;
            if st.ready.is_none() {
                st.covered = false;
            }
        }
        MADE.notify_all();
    }
}

fn make(heap: This) -> Option<Detached> {
    if heap.is_null() {
        return None;
    }
    let heap = crate::descriptor::heap(heap);
    let host = heap.host()?;
    let list = crate::list::spare_list()?;
    list.reset();
    list.first_use(ASKED);
    if let Some(buffer) = host.strides_buffer() {
        list.keep(buffer);
    }
    crate::draw::State::heap_buffers_pass(&list, heap, host, crate::frame::current());
    list.close();
    Some(Detached::own(list))
}

/// Called when a command list first asks for heap buffer views of `heap`:
/// registers `heap` and returns `true` if our ahead-of-frame pass covers this frame.
pub(crate) fn serves(heap: usize) -> bool {
    if !on() {
        return false;
    }
    let mut st = state();
    if st.heap != heap {
        crate::object::add_ref(heap as This);
        let before = std::mem::replace(&mut st.heap, heap);
        st.covered = false;
        drop(st);
        if before != 0 {
            // SAFETY: COM object previously AddRef'd by us; Release is vtable slot 2.
            unsafe {
                let table = *(before as *const *const [usize; 3]);
                let release: extern "system" fn(This) -> u32 = std::mem::transmute((*table)[2]);
                release(before as This);
            }
        }
        STATS[INSIDE].fetch_add(1, Relaxed);
        return false;
    }
    let covered = st.covered;
    drop(st);
    STATS[if covered { SERVED } else { INSIDE }].fetch_add(1, Relaxed);
    covered
}

/// Called at `Present`: kicks off the next frame's view-heap pass on the
/// background thread and recycles any unsent list from the ending frame.
pub(crate) fn kick() {
    if !on() {
        return;
    }
    let unsent = {
        let mut st = state();
        let unsent = st.ready.take();
        if st.heap == 0 {
            st.covered = false;
        } else if st.running || st.asked {
            st.covered = true;
        } else {
            st.asked = true;
            st.covered = true;
        }
        unsent
    };
    WORK.notify_one();
    if let Some(list) = unsent {
        STATS[DROPPED].fetch_add(1, Relaxed);
        crate::list::recycle(vec![list], &[]);
    }
}

/// Called before submitting `lists`: if any list asked for heap buffers and our
/// frame pass hasn't been sent yet, waits for the pass to finish and returns its
/// host list to submit immediately ahead of `lists`.
pub(crate) fn before(lists: &[This]) -> Option<Detached> {
    if !on() && !order() {
        return None;
    }
    {
        let st = state();
        if (!st.covered && !order()) || (st.ready.is_none() && !st.running && !st.asked) {
            return None;
        }
    }
    if !lists.iter().flat_map(|&l| crate::list::host_lists_of(l)).any(|h| h.used(ASKED)) {
        return None;
    }
    let mut st = state();
    if st.running || st.asked {
        let began = Instant::now();
        while st.running || st.asked {
            st = MADE
                .wait_timeout(st, std::time::Duration::from_millis(20))
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
        let us = began.elapsed().as_micros() as u64;
        STATS[STOOD].fetch_add(1, Relaxed);
        STATS[STOOD_US].fetch_add(us, Relaxed);
        STATS[STOOD_MOST].fetch_max(us, Relaxed);
    }
    let list = st.ready.take();
    if list.is_some() {
        STATS[SENT].fetch_add(1, Relaxed);
    }
    list
}

/// Logs per-frame heap-ahead stats at debug level.
pub(crate) fn report(frames: f64) {
    if (!on() && !order()) || frames <= 0.0 || !tracing::enabled!(tracing::Level::DEBUG) {
        return;
    }
    let v: Vec<f64> = STATS.iter().map(|a| a.swap(0, Relaxed) as f64).collect();
    tracing::debug!(
        "heap ahead (LARP_HEAP_AHEAD) per frame: {:.2} passes ({:.2} ms each), {:.2} sent ahead, {:.2} dropped; \
         submit stood {:.2}x ({:.2} ms avg, {:.1} ms max); served={:.1} inline={:.1}",
        v[PASSES] / frames,
        if v[PASSES] > 0.0 { v[PASS_US] / 1000.0 / v[PASSES] } else { 0.0 },
        v[SENT] / frames,
        v[DROPPED] / frames,
        v[STOOD] / frames,
        v[STOOD_US] / 1000.0 / frames,
        v[STOOD_MOST] / 1000.0,
        v[SERVED] / frames,
        v[INSIDE] / frames,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bare_exe_defaults_heap_ahead_to_off() {
        assert_eq!(parse_mode(None), Mode::Off);
        assert_eq!(parse_mode(Some("")), Mode::Off);
        assert_eq!(parse_mode(Some("   ")), Mode::Off);
        assert_eq!(parse_mode(Some("0")), Mode::Off);
        assert_eq!(parse_mode(Some("1")), Mode::Ahead);
        assert_eq!(parse_mode(Some("on")), Mode::Ahead);
        assert_eq!(parse_mode(Some("order")), Mode::Order);
        assert_eq!(parse_mode(Some("bogus")), Mode::Off);
    }
}
