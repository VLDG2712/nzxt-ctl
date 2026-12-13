//! Night-curve state: the schedule plus a manual override. Pure (no clock
//! reads) so it is unit tested; main.rs passes in what the schedule says.

#[derive(Debug, Clone, Copy, PartialEq)]
struct Override {
    night: bool,
    /// What the schedule said when the override was set. Once the
    /// schedule says something else, the override has served its purpose
    /// ("until the next scheduled change") and is dropped.
    schedule_when_set: bool,
}

#[derive(Debug, Default)]
pub struct NightState {
    over: Option<Override>,
}

impl NightState {
    /// `night`: Some(true)/Some(false) = force night/day, None = follow
    /// the schedule. Forcing what the schedule already says is the same as
    /// following it, so no override is kept for that.
    pub fn set_override(&mut self, night: Option<bool>, scheduled_now: bool) {
        self.over = match night {
            Some(n) if n != scheduled_now => {
                Some(Override { night: n, schedule_when_set: scheduled_now })
            }
            _ => None,
        };
    }

    /// Whether night curves apply now. Drops an override that the schedule
    /// has moved past.
    pub fn resolve(&mut self, scheduled_now: bool) -> bool {
        if self.over.is_some_and(|o| o.schedule_when_set != scheduled_now) {
            self.over = None;
        }
        self.over.map_or(scheduled_now, |o| o.night)
    }

    pub fn override_value(&self) -> Option<bool> {
        self.over.map(|o| o.night)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn follows_schedule_without_override() {
        let mut n = NightState::default();
        assert!(!n.resolve(false));
        assert!(n.resolve(true));
    }

    #[test]
    fn override_holds_until_schedule_changes_then_clears() {
        let mut n = NightState::default();
        // daytime, user forces night (e.g. sleeping after a night shift)
        n.set_override(Some(true), false);
        assert!(n.resolve(false));
        assert_eq!(n.override_value(), Some(true));
        // schedule reaches night: override is moot and dropped
        assert!(n.resolve(true));
        assert_eq!(n.override_value(), None);
        // schedule ends: back to day on its own
        assert!(!n.resolve(false));
    }

    #[test]
    fn forcing_day_during_scheduled_night_lasts_until_morning() {
        let mut n = NightState::default();
        n.set_override(Some(false), true);
        assert!(!n.resolve(true));
        assert!(!n.resolve(true));
        assert!(!n.resolve(false), "schedule ended: override cleared, still day");
        assert!(n.resolve(true), "next night follows the schedule again");
    }

    #[test]
    fn forcing_what_the_schedule_says_or_none_clears_override() {
        let mut n = NightState::default();
        n.set_override(Some(true), false);
        n.set_override(None, false);
        assert!(!n.resolve(false));
        n.set_override(Some(true), true);
        assert_eq!(n.override_value(), None);
    }

    #[test]
    fn manual_only_when_schedule_is_off() {
        // schedule disabled = always "day": an override stays until undone
        let mut n = NightState::default();
        n.set_override(Some(true), false);
        for _ in 0..100 {
            assert!(n.resolve(false));
        }
        n.set_override(Some(false), false);
        assert!(!n.resolve(false));
    }
}
