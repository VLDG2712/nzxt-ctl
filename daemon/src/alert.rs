//! Pump stall detection. Pure: the caller passes the reading and the time,
//! so the timing logic is unit tested without hardware or sleeping.

use std::time::{Duration, Instant};

#[derive(Debug, Default)]
pub struct StallDetector {
    /// When the current run of bad readings began.
    bad_since: Option<Instant>,
}

impl StallDetector {
    /// Feeds one pump RPM reading (`None` = the read failed). Returns the
    /// alert text while the pump has been below `min_rpm`, or unreadable,
    /// for at least `hold`; `None` otherwise. `min_rpm == 0` disables it.
    pub fn update(
        &mut self,
        rpm: Option<u32>,
        min_rpm: u32,
        hold: Duration,
        now: Instant,
    ) -> Option<String> {
        if min_rpm == 0 {
            self.bad_since = None;
            return None;
        }
        let bad = rpm.is_none_or(|r| r < min_rpm);
        if !bad {
            self.bad_since = None;
            return None;
        }
        let since = *self.bad_since.get_or_insert(now);
        if now.duration_since(since) < hold {
            return None;
        }
        let secs = now.duration_since(since).as_secs();
        Some(match rpm {
            Some(r) => format!("Pump at {r} rpm for {secs} s (below {min_rpm}). It may have stopped."),
            None => format!("Pump speed unreadable for {secs} s."),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOLD: Duration = Duration::from_secs(5);

    #[test]
    fn one_bad_reading_does_not_alert() {
        let mut d = StallDetector::default();
        let t0 = Instant::now();
        assert!(d.update(Some(0), 200, HOLD, t0).is_none());
        assert!(d.update(Some(1500), 200, HOLD, t0 + Duration::from_secs(1)).is_none());
        assert!(d.update(Some(0), 200, HOLD, t0 + Duration::from_secs(6)).is_none(), "run restarted");
    }

    #[test]
    fn sustained_stall_alerts_then_clears_on_recovery() {
        let mut d = StallDetector::default();
        let t0 = Instant::now();
        for s in 0..5 {
            assert!(d.update(Some(0), 200, HOLD, t0 + Duration::from_secs(s)).is_none());
        }
        let msg = d.update(Some(0), 200, HOLD, t0 + Duration::from_secs(5)).unwrap();
        assert!(msg.contains("0 rpm"), "{msg}");
        assert!(d.update(Some(1400), 200, HOLD, t0 + Duration::from_secs(6)).is_none());
    }

    #[test]
    fn unreadable_pump_counts_as_bad() {
        let mut d = StallDetector::default();
        let t0 = Instant::now();
        d.update(None, 200, HOLD, t0);
        assert!(d.update(None, 200, HOLD, t0 + HOLD).unwrap().contains("unreadable"));
    }

    #[test]
    fn slow_but_spinning_pump_is_fine_and_zero_threshold_disables() {
        let mut d = StallDetector::default();
        let t0 = Instant::now();
        for s in 0..20 {
            assert!(d.update(Some(500), 200, HOLD, t0 + Duration::from_secs(s)).is_none());
            assert!(StallDetector::default().update(Some(0), 0, Duration::ZERO, t0).is_none());
        }
    }
}
