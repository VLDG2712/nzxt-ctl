//! Detects that the machine was suspended between two control-loop ticks.
//!
//! After a USB reset on resume the nzxt-kraken3 driver re-initialises the
//! device (kraken3_reset_resume) but does not re-send duty or mode, and the
//! control loop only writes a duty when it changes - so the cooler could sit
//! on its firmware default until the temperature moves. CLOCK_BOOTTIME keeps
//! counting during suspend, CLOCK_MONOTONIC does not: when the first moved
//! further than the second, we slept.

use std::time::Duration;

/// Readings of (CLOCK_BOOTTIME, CLOCK_MONOTONIC).
pub type Clocks = (Duration, Duration);

pub fn now() -> Clocks {
    use nix::time::{clock_gettime, ClockId};
    let read = |id| clock_gettime(id).map(Duration::from).unwrap_or_default();
    (read(ClockId::CLOCK_BOOTTIME), read(ClockId::CLOCK_MONOTONIC))
}

/// Time spent suspended between `prev` and `cur`.
pub fn slept(prev: Clocks, cur: Clocks) -> Duration {
    let boot = cur.0.saturating_sub(prev.0);
    let mono = cur.1.saturating_sub(prev.1);
    boot.saturating_sub(mono)
}

/// Below this, a difference is clock noise, not a suspend.
pub const MIN_SUSPEND: Duration = Duration::from_secs(2);

#[cfg(test)]
mod tests {
    use super::*;

    fn s(secs: u64) -> Duration {
        Duration::from_secs(secs)
    }

    #[test]
    fn normal_tick_is_not_a_suspend() {
        assert!(slept((s(100), s(90)), (s(101), s(91))) < MIN_SUSPEND);
    }

    #[test]
    fn suspend_shows_as_boottime_running_ahead() {
        // one 1 s tick, during which the machine slept 8 h
        let gap = slept((s(100), s(90)), (s(100 + 1 + 28_800), s(91)));
        assert_eq!(gap, s(28_800));
    }

    #[test]
    fn clocks_going_backwards_do_not_panic() {
        assert_eq!(slept((s(100), s(90)), (s(50), s(40))), Duration::ZERO);
    }

    #[test]
    fn real_clocks_read() {
        let (boot, mono) = now();
        assert!(boot > Duration::ZERO && mono > Duration::ZERO);
        // read one after the other, so allow a hair of skew
        assert!(boot + Duration::from_millis(1) >= mono, "boottime includes suspend");
    }
}
