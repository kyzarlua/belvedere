use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

const TOLERANCE_S: i64 = 120;
const RUNNING_FOR: Duration = Duration::from_secs(3);

static CLOCK: AtomicUsize = AtomicUsize::new(0);
static PAUSED: AtomicUsize = AtomicUsize::new(0);
static LAST_TICK: Mutex<(i32, Option<Instant>)> = Mutex::new((-1, None));

#[repr(C)]
#[derive(Clone, Copy)]
struct DateTime {
    weekday: i32,
    day: i32,
    month: i32,
    year: i32,
    hour: i32,
    minute: i32,
    second: i32,
    ms: i32,
}

pub fn bind(clock: usize, paused: usize) {
    PAUSED.store(paused, Ordering::Relaxed);
    CLOCK.store(clock, Ordering::Release);
}

pub fn in_world() -> bool {
    let clock = CLOCK.load(Ordering::Acquire);
    if clock == 0 {
        return true;
    }
    let cur = unsafe { (clock as *const DateTime).read_unaligned() };
    let paused = unsafe { (PAUSED.load(Ordering::Relaxed) as *const u8).read_volatile() } != 0;
    let key = cur.hour * 3600 + cur.minute * 60 + cur.second;
    let mut last = LAST_TICK.lock().unwrap_or_else(PoisonError::into_inner);
    if last.0 == -1 {
        *last = (key, None);
    } else if key != last.0 {
        *last = (key, Some(Instant::now()));
    }
    !paused && last.1.is_some_and(|t| t.elapsed() < RUNNING_FOR)
}

fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = y - i64::from(m <= 2);
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * ((m + 9) % 12) + 2) / 5 + d - 1;
    era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719_468
}

fn civil(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + i64::from(m <= 2), m, d)
}

pub fn apply(text: &str) {
    let clock = CLOCK.load(Ordering::Acquire);
    let Ok(target) = text.trim().parse::<i64>() else { return };
    if clock == 0 || unsafe { (PAUSED.load(Ordering::Relaxed) as *const u8).read_volatile() } != 0 {
        return;
    }
    let ptr = clock as *mut DateTime;
    let cur = unsafe { ptr.read_unaligned() };
    if !(1970..3000).contains(&cur.year) || !(0..12).contains(&cur.month) || !(1..=31).contains(&cur.day) {
        return;
    }
    let cur_day = days_from_civil(cur.year.into(), i64::from(cur.month) + 1, cur.day.into());
    let cur_secs = cur_day * 86400 + i64::from(cur.hour) * 3600 + i64::from(cur.minute) * 60 + i64::from(cur.second);
    if (cur_secs - target).abs() < TOLERANCE_S {
        return;
    }
    let (day, sod) = (target.div_euclid(86400), target.rem_euclid(86400));
    let (y, m, d) = civil(day);
    let next = DateTime {
        weekday: (i64::from(cur.weekday) + day - cur_day).rem_euclid(7) as i32,
        day: d as i32,
        month: m as i32 - 1,
        year: y as i32,
        hour: (sod / 3600) as i32,
        minute: (sod % 3600 / 60) as i32,
        second: (sod % 60) as i32,
        ms: 0,
    };
    unsafe { ptr.write_unaligned(next) };
}
