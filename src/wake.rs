// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 derHouwer

//! Did the computer sleep? Recognised without a connection to the system: the clock since boot keeps running during
//! sleep, the monotonic clock of the program does not. When the two drift apart, the computer slept.

use std::time::{Duration, Instant};

/// The most the two clocks may drift apart between two looks (one second apart) before it counts as sleep.
const SLEEP_THRESHOLD: Duration = Duration::from_secs(5);
/// Largest content of `/proc/uptime` that is read.
const MAX_UPTIME: usize = 256;

/// Both clocks at one moment.
#[derive(Debug, Clone, Copy)]
pub struct Clocks {
    /// Time since boot, including sleep (`/proc/uptime`).
    pub boot: Duration,
    /// The monotonic clock of the program, which stands still during sleep.
    pub mono: Instant,
}

/// Did the computer sleep between `previous` and `now`? The clock since boot advanced by more than the monotonic
/// clock, by more than 5 seconds. A clock that ran backwards counts as no.
pub fn slept(previous: Clocks, now: Clocks) -> bool {
    let Some(boot) = now.boot.checked_sub(previous.boot) else {
        return false;
    };
    let mono = now.mono.saturating_duration_since(previous.mono);
    boot.checked_sub(mono).is_some_and(|drift| drift > SLEEP_THRESHOLD)
}

/// The first field of `/proc/uptime` as a duration: seconds with a decimal point.
pub fn parse_uptime(text: &str) -> Option<Duration> {
    let first = text.split_whitespace().next()?;
    // Only digits and one point: no sign, no exponent, no comma.
    if !first.bytes().all(|b| b.is_ascii_digit() || b == b'.') || first.bytes().filter(|b| *b == b'.').count() > 1 {
        return None;
    }
    let seconds: f64 = first.parse().ok()?;
    Duration::try_from_secs_f64(seconds).ok()
}

/// The clock since boot. `None` if it cannot be read: then no sleep is ever recognised, so a wrong "being
/// checked" never appears.
pub fn read_boot_clock() -> Option<Duration> {
    let bytes = crate::files::read_limited(std::path::Path::new("/proc/uptime"), MAX_UPTIME as u64).ok()??;
    parse_uptime(std::str::from_utf8(&bytes).ok()?)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn clocks(boot: u64, mono: Instant) -> Clocks {
        Clocks {
            boot: Duration::from_secs(boot),
            mono,
        }
    }

    #[test]
    fn equal_clocks_are_no_sleep() {
        let start = Instant::now();
        let later = start + Duration::from_secs(1);
        assert!(!slept(clocks(100, start), clocks(101, later)));
    }

    #[test]
    fn five_seconds_exactly_are_no_sleep_six_are() {
        let start = Instant::now();
        let later = start + Duration::from_secs(1);
        assert!(!slept(clocks(100, start), clocks(106, later)));
        assert!(slept(clocks(100, start), clocks(107, later)));
    }

    #[test]
    fn half_an_hour_is_sleep() {
        let start = Instant::now();
        let later = start + Duration::from_secs(1);
        assert!(slept(clocks(100, start), clocks(100 + 1801, later)));
    }

    #[test]
    fn a_clock_running_backwards_is_no_sleep() {
        let start = Instant::now();
        let later = start + Duration::from_secs(1);
        assert!(!slept(clocks(500, start), clocks(100, later)));
        // The monotonic clock ahead of the boot clock: also no sleep.
        assert!(!slept(clocks(100, start), clocks(101, start + Duration::from_secs(60))));
    }

    #[test]
    fn rounding_errors_under_a_second_do_not_count() {
        let start = Instant::now();
        let a = Clocks {
            boot: Duration::from_millis(100_400),
            mono: start,
        };
        let b = Clocks {
            boot: Duration::from_millis(101_900),
            mono: start + Duration::from_millis(1000),
        };
        assert!(!slept(a, b));
    }

    #[test]
    fn uptime_is_the_first_field() {
        assert_eq!(
            parse_uptime("12345.67 54321.00\n"),
            Some(Duration::from_millis(12_345_670))
        );
        assert_eq!(parse_uptime("5 3"), Some(Duration::from_secs(5)));
    }

    #[test]
    fn unreadable_uptime_is_none() {
        assert_eq!(parse_uptime(""), None);
        assert_eq!(parse_uptime("   \n"), None);
        assert_eq!(parse_uptime("abc 1"), None);
        assert_eq!(parse_uptime("12,5 3"), None);
        assert_eq!(parse_uptime("-5 3"), None);
        assert_eq!(parse_uptime("1e5 3"), None);
        assert_eq!(parse_uptime("1.2.3 3"), None);
        assert_eq!(parse_uptime("inf 3"), None);
    }

    #[test]
    fn the_real_clock_is_readable_on_linux() {
        assert!(read_boot_clock().is_some());
    }
}
