//! Time: the host clock that Core Audio stamps its buffers with, the wall clock, and local time
//! as RFC 3339.

use std::{
    ffi::{c_char, c_int, c_long},
    sync::OnceLock,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

/// A broken-down local time.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Parts {
    pub year: i32,
    pub month: u32,
    pub day: u32,
    pub hour: u32,
    pub minute: u32,
    pub second: u32,
    /// Seconds east of UTC.
    pub utc_offset: i64,
}

/// `secs` since the Unix epoch in the local time zone.
pub fn local_parts(secs: i64) -> Parts {
    #[repr(C)]
    struct Tm {
        sec: c_int,
        min: c_int,
        hour: c_int,
        mday: c_int,
        mon: c_int,
        year: c_int,
        wday: c_int,
        yday: c_int,
        isdst: c_int,
        gmtoff: c_long,
        zone: *mut c_char,
    }
    unsafe extern "C" {
        fn localtime_r(time: *const i64, out: *mut Tm) -> *mut Tm;
    }
    let mut tm = std::mem::MaybeUninit::<Tm>::zeroed();
    let tm = unsafe {
        localtime_r(&secs, tm.as_mut_ptr());
        tm.assume_init()
    };
    Parts {
        year: tm.year + 1900,
        month: (tm.mon + 1) as u32,
        day: tm.mday as u32,
        hour: tm.hour as u32,
        minute: tm.min as u32,
        // 60 in a leap second; RFC 3339 allows it.
        second: tm.sec as u32,
        utc_offset: tm.gmtoff,
    }
}

/// The length of [`rfc3339`]'s text, always: files reserve this much room for it.
pub const RFC3339_LEN: usize = 29;

/// `t` in local time as `YYYY-MM-DDTHH:MM:SS.mmm+HH:MM`.
pub fn rfc3339(t: SystemTime) -> String {
    let since = t.duration_since(UNIX_EPOCH).unwrap_or_default();
    format_rfc3339(&local_parts(since.as_secs() as i64), since.subsec_millis())
}

pub fn format_rfc3339(p: &Parts, millis: u32) -> String {
    let sign = if p.utc_offset < 0 { '-' } else { '+' };
    let offset_minutes = p.utc_offset.unsigned_abs() / 60;
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.{millis:03}{sign}{:02}:{:02}",
        p.year,
        p.month,
        p.day,
        p.hour,
        p.minute,
        p.second,
        offset_minutes / 60,
        offset_minutes % 60
    )
}

#[repr(C)]
struct TimebaseInfo {
    numer: u32,
    denom: u32,
}

unsafe extern "C" {
    fn mach_absolute_time() -> u64;
    fn mach_timebase_info(info: *mut TimebaseInfo) -> c_int;
}

fn timebase() -> (u64, u64) {
    static TIMEBASE: OnceLock<(u64, u64)> = OnceLock::new();
    *TIMEBASE.get_or_init(|| {
        let mut info = TimebaseInfo { numer: 0, denom: 0 };
        let ok = unsafe { mach_timebase_info(&mut info) } == 0 && info.denom != 0;
        if ok {
            (u64::from(info.numer), u64::from(info.denom))
        } else {
            (1, 1)
        }
    })
}

/// The host clock now, in its ticks (the unit of Core Audio's `mHostTime`).
pub fn host_now() -> u64 {
    unsafe { mach_absolute_time() }
}

/// Host clock ticks as nanoseconds.
pub fn host_nanos(ticks: u64) -> u64 {
    let (numer, denom) = timebase();
    (u128::from(ticks) * u128::from(numer) / u128::from(denom)) as u64
}

/// The wall clock time at which the host clock read `ticks`.
pub fn wall_time_at(ticks: u64) -> SystemTime {
    let now_ticks = host_now();
    let now = SystemTime::now();
    if ticks <= now_ticks {
        now - Duration::from_nanos(host_nanos(now_ticks - ticks))
    } else {
        now + Duration::from_nanos(host_nanos(ticks - now_ticks))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parts(utc_offset: i64) -> Parts {
        Parts {
            year: 2026,
            month: 1,
            day: 5,
            hour: 9,
            minute: 3,
            second: 7,
            utc_offset,
        }
    }

    #[test]
    fn rfc3339_has_milliseconds_and_the_offset() {
        assert_eq!(
            format_rfc3339(&parts(9 * 3600), 45),
            "2026-01-05T09:03:07.045+09:00"
        );
        assert_eq!(
            format_rfc3339(&parts(-(3 * 3600 + 30 * 60)), 999),
            "2026-01-05T09:03:07.999-03:30"
        );
        assert_eq!(
            format_rfc3339(&parts(0), 0),
            "2026-01-05T09:03:07.000+00:00"
        );
    }

    #[test]
    fn rfc3339_has_a_fixed_length() {
        assert_eq!(rfc3339(SystemTime::now()).len(), RFC3339_LEN);
        assert_eq!(rfc3339(UNIX_EPOCH).len(), RFC3339_LEN);
    }

    #[test]
    fn host_time_maps_to_the_wall_clock() {
        let ticks = host_now();
        let before = SystemTime::now();
        let at = wall_time_at(ticks);
        let diff = before.duration_since(at).unwrap_or_else(|e| e.duration());
        assert!(diff < Duration::from_millis(50), "{diff:?}");

        let earlier = wall_time_at(ticks.saturating_sub(host_ticks_for_one_second()));
        let gap = at.duration_since(earlier).unwrap();
        assert!((gap.as_secs_f64() - 1.0).abs() < 0.05, "{gap:?}");
    }

    fn host_ticks_for_one_second() -> u64 {
        let (numer, denom) = timebase();
        1_000_000_000 * denom / numer
    }
}
