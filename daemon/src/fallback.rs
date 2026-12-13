//! What the cooler runs when this daemon is not there to drive it.
//!
//! In manual mode (pwm_enable=1) the Kraken holds the last duty it was sent
//! for as long as it has power: a daemon that crashes with the fan at 30%
//! leaves it at 30% while the CPU heats up. The nzxt-kraken3 driver also
//! has curve mode (pwm_enable=2), where the cooler's own firmware follows a
//! coolant-temperature curve of 40 points, one per degree from 20 to 59 °C.
//! Handing the channels to that mode whenever the daemon stops (clean exit,
//! or ExecStopPost after a crash, kill or watchdog timeout) keeps the cooler
//! reacting to heat with nothing running.
//!
//! Driver behaviour this relies on (drivers/hwmon/nzxt-kraken3.c):
//! - writes to temp*_auto_point*_pwm are only cached while the channel is
//!   not in curve mode; writing pwm_enable=2 sends the whole curve at once.
//!   In curve mode every point write sends the full curve, and the docs warn
//!   the device can lock up under many changes, hence: leave curve mode,
//!   write all points, then switch to it.
//! - unloading the driver sends nothing, so the curve stays in effect.

use nzxt_ctl_common::config::{ChannelCurve, Config, CurvePoint, TempSource};

/// The driver's fixed curve range: point N is the duty at (19 + N) °C.
pub const FIRST_TEMP_C: u8 = 20;
pub const POINTS: usize = 40;

fn curve(points: &[(f32, u8)]) -> ChannelCurve {
    ChannelCurve {
        temp_source: TempSource::Liquid,
        points: points.iter().map(|&(temp_c, duty_pct)| CurvePoint { temp_c, duty_pct }).collect(),
    }
}

/// Conservative built-ins, used when the user's curve can't run in firmware
/// (CPU/GPU source). Louder than a tuned curve on purpose: this only runs
/// while nothing else is watching temperatures.
fn builtin_pump() -> ChannelCurve {
    curve(&[(20.0, 60), (35.0, 70), (45.0, 100)])
}

fn builtin_fan() -> ChannelCurve {
    curve(&[(20.0, 40), (30.0, 50), (40.0, 80), (45.0, 100)])
}

/// The curve the firmware should run for one channel: the user's own curve
/// when it already follows coolant temperature, else the built-in, and in
/// both cases 100% from the failsafe temperature up, same as the daemon.
/// The last point (59 °C) is always 100%: the curve ends there, so with
/// the default 60 °C failsafe nothing else would ever reach full speed.
/// Returned as raw 0-255 PWM values for temp*_auto_point1..40_pwm.
pub fn firmware_points(user: &ChannelCurve, builtin: &ChannelCurve, failsafe_c: f32) -> [u8; POINTS] {
    let source = if user.temp_source == TempSource::Liquid && !user.points.is_empty() {
        user
    } else {
        builtin
    };
    let mut out = [0u8; POINTS];
    for (i, slot) in out.iter_mut().enumerate() {
        let t = f32::from(FIRST_TEMP_C) + i as f32;
        let pct = if t >= failsafe_c { 100 } else { source.duty_for_temp(t) };
        *slot = ((u32::from(pct.min(100)) * 255) / 100) as u8;
    }
    out[POINTS - 1] = 255;
    out
}

/// (pump, fan) firmware curves for this config. `None` = config could not
/// be loaded: built-ins with the default 60 °C failsafe.
pub fn for_config(cfg: Option<&Config>) -> ([u8; POINTS], [u8; POINTS]) {
    let failsafe = cfg.map_or(60.0, |c| c.mode.failsafe_temp_c);
    let (bp, bf) = (builtin_pump(), builtin_fan());
    match cfg {
        Some(c) => (
            firmware_points(&c.pump_curve, &bp, failsafe),
            firmware_points(&c.fan_curve, &bf, failsafe),
        ),
        None => (firmware_points(&bp, &bp, failsafe), firmware_points(&bf, &bf, failsafe)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_index(t: u8) -> usize {
        usize::from(t - FIRST_TEMP_C)
    }

    #[test]
    fn liquid_user_curve_is_kept_and_failsafe_forces_full() {
        let user = curve(&[(20.0, 30), (50.0, 60)]);
        let p = firmware_points(&user, &builtin_fan(), 55.0);
        assert_eq!(p[temp_index(20)], 76, "30% -> 76/255");
        assert_eq!(p[temp_index(50)], 153, "60% -> 153/255");
        assert_eq!(p[temp_index(54)], 153);
        assert_eq!(p[temp_index(55)], 255, "failsafe temp and up");
        assert_eq!(p[POINTS - 1], 255);
    }

    #[test]
    fn quiet_curve_still_ends_at_full_when_failsafe_is_past_the_range() {
        let user = curve(&[(20.0, 30), (59.0, 50)]);
        let p = firmware_points(&user, &builtin_fan(), 60.0);
        assert_eq!(p[temp_index(58)], 124, "the user's own 49% just below the end");
        assert_eq!(p[POINTS - 1], 255);
    }

    #[test]
    fn cpu_sourced_curve_falls_back_to_builtin() {
        let mut user = curve(&[(20.0, 10), (90.0, 20)]);
        user.temp_source = TempSource::Cpu;
        let p = firmware_points(&user, &builtin_pump(), 60.0);
        assert_eq!(p, firmware_points(&builtin_pump(), &builtin_pump(), 60.0));
        assert_eq!(p[temp_index(20)], 153, "built-in pump 60%");
        assert_eq!(p[temp_index(45)], 255);
    }

    #[test]
    fn builtins_never_decrease_and_end_at_full() {
        let (pump, fan) = for_config(None);
        for pts in [pump, fan] {
            assert!(pts.windows(2).all(|w| w[0] <= w[1]), "{pts:?}");
            assert_eq!(pts[POINTS - 1], 255);
        }
    }
}
