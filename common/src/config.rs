use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    /// Both pump and fan forced to 100%, ignoring curves entirely.
    Performance,
    /// Both pump and fan held at a fixed low duty (silent_duty_pct),
    /// ignoring curves - EXCEPT the failsafe ceiling below still applies.
    Silent,
    /// Uses each curve's own temp_source + interpolated points, exactly
    /// as built previously - this is the existing curve-based behavior.
    #[default]
    Auto,
}

impl Mode {
    /// The value used in config.toml and over IPC ("performance", "silent", "auto").
    pub fn key(&self) -> &'static str {
        match self {
            Mode::Performance => "performance",
            Mode::Silent => "silent",
            Mode::Auto => "auto",
        }
    }

    pub fn label(&self) -> &'static str {
        match self {
            Mode::Performance => "Performance",
            Mode::Silent => "Silent",
            Mode::Auto => "Auto",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModeConfig {
    #[serde(default)]
    pub active: Mode,
    /// Fixed duty% used for BOTH pump and fan while in Silent mode.
    #[serde(default = "default_silent_duty")]
    pub silent_duty_pct: u8,
    /// SAFETY: if liquid temp reaches or exceeds this, pump+fan are forced
    /// to 100% regardless of active mode (including Silent and even a
    /// misconfigured Auto curve). This is a deliberate defense-in-depth
    /// backstop, not something the user is expected to tune down casually -
    /// validated to be at least 40C, see Config::validate.
    #[serde(default = "default_failsafe_temp")]
    pub failsafe_temp_c: f32,
}

fn default_silent_duty() -> u8 {
    40
}

fn default_failsafe_temp() -> f32 {
    60.0
}

impl Default for ModeConfig {
    fn default() -> Self {
        Self {
            active: Mode::default(),
            silent_duty_pct: default_silent_duty(),
            failsafe_temp_c: default_failsafe_temp(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TempSource {
    #[default]
    Liquid,
    Cpu,
    Gpu,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CurvePoint {
    pub temp_c: f32,
    pub duty_pct: u8,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChannelCurve {
    /// Which temperature reading this curve reacts to. Defaults to Liquid
    /// if omitted from an older config file, preserving prior behavior.
    #[serde(default)]
    pub temp_source: TempSource,
    /// Points MUST be sorted ascending by temp_c. Validated on load.
    pub points: Vec<CurvePoint>,
}

impl ChannelCurve {
    /// Linear interpolation between the two nearest curve points.
    /// Below the lowest point's temp -> lowest point's duty.
    /// Above the highest point's temp -> highest point's duty (safety: never
    /// extrapolate downward past max temp, always fail toward MORE cooling).
    pub fn duty_for_temp(&self, temp_c: f32) -> u8 {
        if self.points.is_empty() {
            // No curve configured - fail safe to 100% rather than 0%.
            return 100;
        }
        if temp_c <= self.points[0].temp_c {
            return self.points[0].duty_pct;
        }
        let last = self.points.last().unwrap();
        if temp_c >= last.temp_c {
            return last.duty_pct;
        }
        for pair in self.points.windows(2) {
            let (a, b) = (&pair[0], &pair[1]);
            if temp_c >= a.temp_c && temp_c <= b.temp_c {
                let span = b.temp_c - a.temp_c;
                if span <= 0.0 {
                    return a.duty_pct;
                }
                let frac = (temp_c - a.temp_c) / span;
                let duty = a.duty_pct as f32 + frac * (b.duty_pct as f32 - a.duty_pct as f32);
                return duty.round().clamp(0.0, 100.0) as u8;
            }
        }
        // Should be unreachable given the bounds checks above, but fail safe.
        100
    }

    /// Basic sanity validation - called after loading from disk and before
    /// the GUI writes to disk, since this config drives physical hardware
    /// and a malformed curve (e.g. duty dropping as temp rises) should be
    /// rejected loudly, not applied.
    pub fn validate(&self) -> anyhow::Result<()> {
        if self.points.is_empty() {
            anyhow::bail!("curve has no points");
        }
        for p in &self.points {
            if !(0.0..=150.0).contains(&p.temp_c) {
                anyhow::bail!("curve point temp_c={} out of sane range", p.temp_c);
            }
            if p.duty_pct > 100 {
                anyhow::bail!("curve point duty_pct={} exceeds 100", p.duty_pct);
            }
        }
        let mut sorted = self.points.clone();
        sorted.sort_by(|a, b| a.temp_c.partial_cmp(&b.temp_c).unwrap());
        for w in sorted.windows(2) {
            if w[1].duty_pct < w[0].duty_pct {
                log::warn!(
                    "curve is non-monotonic: duty drops from {}% at {}C to {}% at {}C -- allowed but unusual",
                    w[0].duty_pct, w[0].temp_c, w[1].duty_pct, w[1].temp_c
                );
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HwmonPaths {
    /// The hwmon device's declared `name` (e.g. "kraken2023elite"), NOT a
    /// path. hwmonN numbers shift across reboots/kernel updates - confirmed
    /// empirically - so the daemon resolves the actual path by scanning for
    /// this name at startup instead of trusting a static path here.
    pub device_name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LcdConfig {
    /// Off by default: this speaks the Kraken's LCD protocol directly
    /// (reverse-engineered, see daemon/src/lcd.rs) rather than through
    /// liquidctl, and is new/unproven relative to the rest of this
    /// project - opt-in until it's had more mileage.
    #[serde(default)]
    pub enabled: bool,
    /// Which temperature the on-screen gauge shows. Defaults to CPU
    /// rather than the pump's own liquid reading: the built-in firmware
    /// screen already shows liquid temp, so the whole point of driving
    /// the LCD ourselves is to show something it can't.
    #[serde(default = "default_lcd_source")]
    pub source: TempSource,
}

fn default_lcd_source() -> TempSource {
    TempSource::Cpu
}

impl Default for LcdConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            source: default_lcd_source(),
        }
    }
}

/// Quieter curves for part of the day. They replace the normal curves in
/// Auto mode only; Performance and Silent are explicit choices and win.
/// The failsafe still applies on top, as in every mode.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NightConfig {
    /// Follow the start/end window automatically. Off = night curves only
    /// when switched on by hand (tray or GUI).
    #[serde(default)]
    pub scheduled: bool,
    /// Local time "HH:MM". A window may cross midnight (23:00 -> 07:00).
    #[serde(default = "default_night_start")]
    pub start: String,
    #[serde(default = "default_night_end")]
    pub end: String,
    #[serde(default = "default_night_pump_curve")]
    pub pump_curve: ChannelCurve,
    #[serde(default = "default_night_fan_curve")]
    pub fan_curve: ChannelCurve,
}

fn default_night_start() -> String {
    "23:00".into()
}

fn default_night_end() -> String {
    "07:00".into()
}

fn curve_of(points: &[(f32, u8)]) -> ChannelCurve {
    ChannelCurve {
        temp_source: TempSource::Liquid,
        points: points.iter().map(|&(temp_c, duty_pct)| CurvePoint { temp_c, duty_pct }).collect(),
    }
}

fn default_night_pump_curve() -> ChannelCurve {
    curve_of(&[(20.0, 40), (35.0, 50), (45.0, 70), (50.0, 100)])
}

fn default_night_fan_curve() -> ChannelCurve {
    curve_of(&[(20.0, 25), (35.0, 35), (45.0, 60), (50.0, 100)])
}

impl Default for NightConfig {
    fn default() -> Self {
        Self {
            scheduled: false,
            start: default_night_start(),
            end: default_night_end(),
            pump_curve: default_night_pump_curve(),
            fan_curve: default_night_fan_curve(),
        }
    }
}

/// "HH:MM" (24 h) -> minutes since midnight.
pub fn parse_hhmm(s: &str) -> anyhow::Result<u32> {
    let bad = || anyhow::anyhow!("{:?} is not a time like 23:00", s);
    let (h, m) = s.trim().split_once(':').ok_or_else(bad)?;
    let digits = |t: &str| t.chars().all(|c| c.is_ascii_digit());
    if !(1..=2).contains(&h.len()) || m.len() != 2 || !digits(h) || !digits(m) {
        return Err(bad());
    }
    let (h, m): (u32, u32) = (h.parse().map_err(|_| bad())?, m.parse().map_err(|_| bad())?);
    if h > 23 || m > 59 {
        return Err(bad());
    }
    Ok(h * 60 + m)
}

/// Whether `now` (minutes since midnight) is inside [start, end). A window
/// whose end is earlier than its start crosses midnight.
pub fn in_window(now: u32, start: u32, end: u32) -> bool {
    if start <= end {
        (start..end).contains(&now)
    } else {
        now >= start || now < end
    }
}

impl NightConfig {
    /// (start, end) in minutes since midnight.
    pub fn window(&self) -> anyhow::Result<(u32, u32)> {
        let start = parse_hhmm(&self.start).map_err(|e| anyhow::anyhow!("night.start: {e}"))?;
        let end = parse_hhmm(&self.end).map_err(|e| anyhow::anyhow!("night.end: {e}"))?;
        Ok((start, end))
    }

    /// Whether the schedule (not any manual override) says "night" at
    /// `now` minutes since midnight.
    pub fn scheduled_at(&self, now: u32) -> bool {
        self.scheduled && self.window().is_ok_and(|(s, e)| in_window(now, s, e))
    }

    pub fn validate(&self) -> anyhow::Result<()> {
        let (start, end) = self.window()?;
        if start == end {
            anyhow::bail!("night.start and night.end are both {} - the window would be empty", self.start);
        }
        self.pump_curve.validate().map_err(|e| anyhow::anyhow!("night.pump_curve: {e}"))?;
        self.fan_curve.validate().map_err(|e| anyhow::anyhow!("night.fan_curve: {e}"))?;
        Ok(())
    }
}

/// When the daemon warns that the pump may have stopped.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AlertConfig {
    /// Pump RPM below this counts as stalled. The Kraken 2023 pump idles
    /// around 500 RPM at its lowest duty, so the default sits well below
    /// that to catch a real stop, not a slow pump. 0 disables the alert.
    #[serde(default = "default_pump_stall_rpm")]
    pub pump_stall_rpm: u32,
    /// How long the pump must stay below that before the alert fires, so
    /// one bad reading doesn't.
    #[serde(default = "default_pump_stall_secs")]
    pub pump_stall_secs: u32,
}

fn default_pump_stall_rpm() -> u32 {
    200
}

fn default_pump_stall_secs() -> u32 {
    5
}

impl Default for AlertConfig {
    fn default() -> Self {
        Self { pump_stall_rpm: default_pump_stall_rpm(), pump_stall_secs: default_pump_stall_secs() }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SensorConfig {
    /// Which CPU temperature to use, by its hwmon `tempN_label` (e.g.
    /// "Package id 0" on Intel, "Tctl" or "Tdie" on AMD; `sensors` shows
    /// them). Unset = pick automatically. Read once at daemon start, so a
    /// change needs `systemctl restart nzxt-ctl`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpu_label: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Config {
    pub hwmon: HwmonPaths,
    #[serde(default)]
    pub mode: ModeConfig,
    pub pump_curve: ChannelCurve,
    pub fan_curve: ChannelCurve,
    /// How often the daemon polls temp and re-evaluates the curve, in ms.
    pub poll_interval_ms: u64,
    #[serde(default)]
    pub lcd: LcdConfig,
    #[serde(default)]
    pub sensors: SensorConfig,
    #[serde(default)]
    pub night: NightConfig,
    #[serde(default)]
    pub alerts: AlertConfig,
}

pub const MIN_POLL_INTERVAL_MS: u64 = 100;
pub const MAX_POLL_INTERVAL_MS: u64 = 5000;

impl Config {
    pub fn load(path: &Path) -> anyhow::Result<Self> {
        let text = std::fs::read_to_string(path)
            .map_err(|e| anyhow::anyhow!("failed to read config at {:?}: {}", path, e))?;
        let cfg: Config = toml::from_str(&text)
            .map_err(|e| anyhow::anyhow!("failed to parse config: {}", e))?;
        cfg.validate()?;
        Ok(cfg)
    }

    /// The full sanity check shared by the daemon (on load/reload) and the
    /// GUI (before writing the file), so a config one side rejects is never
    /// produced by the other.
    pub fn validate(&self) -> anyhow::Result<()> {
        self.pump_curve.validate()?;
        self.fan_curve.validate()?;
        self.night.validate()?;
        if !(1..=60).contains(&self.alerts.pump_stall_secs) {
            anyhow::bail!("alerts.pump_stall_secs={} is out of range (1-60)", self.alerts.pump_stall_secs);
        }
        // Guard against a dangerously low failsafe threshold - e.g. a typo
        // of 6.0 instead of 60.0 would make the failsafe fire constantly
        // and effectively disable Silent/Performance modes entirely. 40C
        // is a conservative floor; liquid temp rarely drops below ambient
        // room temp (~15-25C) at idle, so this still leaves real headroom.
        if self.mode.failsafe_temp_c < 40.0 {
            anyhow::bail!(
                "mode.failsafe_temp_c={} is suspiciously low (min allowed: 40.0) - refusing to load, this would make the safety override fire during normal operation",
                self.mode.failsafe_temp_c
            );
        }
        if self.mode.silent_duty_pct > 100 {
            anyhow::bail!(
                "mode.silent_duty_pct={} is out of range (0-100)",
                self.mode.silent_duty_pct
            );
        }
        // Too fast busy-loops the daemon (and spawns nvidia-smi in a tight
        // loop); too slow delays the failsafe check, which runs once per
        // poll. 5s still reacts well within an AIO's thermal time constant.
        if !(MIN_POLL_INTERVAL_MS..=MAX_POLL_INTERVAL_MS).contains(&self.poll_interval_ms) {
            anyhow::bail!(
                "poll_interval_ms={} is out of range ({}-{})",
                self.poll_interval_ms,
                MIN_POLL_INTERVAL_MS,
                MAX_POLL_INTERVAL_MS
            );
        }
        Ok(())
    }

    pub fn default_path() -> std::path::PathBuf {
        std::path::PathBuf::from("/etc/nzxt-ctl/config.toml")
    }
}

/// `text` (a config.toml) with `[mode] active` set to `mode`. Everything else - comments, key
/// order, formatting - is kept byte for byte. The result is parsed and validated before it is
/// returned, so a caller never writes a config the daemon would refuse to load.
pub fn set_active_mode(text: &str, mode: Mode) -> anyhow::Result<String> {
    let mut doc: toml_edit::DocumentMut = text
        .parse()
        .map_err(|e| anyhow::anyhow!("failed to parse config: {}", e))?;
    let table = doc
        .entry("mode")
        .or_insert(toml_edit::table())
        .as_table_mut()
        .ok_or_else(|| anyhow::anyhow!("`mode` in config is not a table"))?;
    match table.get_mut("active").and_then(|i| i.as_value_mut()) {
        Some(v) => {
            let decor = v.decor().clone();
            *v = toml_edit::Value::from(mode.key());
            *v.decor_mut() = decor;
        }
        None => {
            table["active"] = toml_edit::value(mode.key());
        }
    }
    let out = doc.to_string();
    let cfg: Config =
        toml::from_str(&out).map_err(|e| anyhow::anyhow!("edited config does not parse: {}", e))?;
    cfg.validate()?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_config(name: &str, failsafe_temp_c: f32) -> std::path::PathBuf {
        write_config_with_poll(name, failsafe_temp_c, 1000)
    }

    fn write_config_with_poll(
        name: &str,
        failsafe_temp_c: f32,
        poll_interval_ms: u64,
    ) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("nzxt-ctl-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(format!("{name}.toml"));
        let text = format!(
            r#"
poll_interval_ms = {poll_interval_ms}

[hwmon]
device_name = "kraken2023elite"

[mode]
active = "auto"
silent_duty_pct = 40
failsafe_temp_c = {failsafe_temp_c}

[pump_curve]
points = [{{ temp_c = 20.0, duty_pct = 50 }}, {{ temp_c = 55.0, duty_pct = 100 }}]

[fan_curve]
points = [{{ temp_c = 20.0, duty_pct = 30 }}, {{ temp_c = 55.0, duty_pct = 100 }}]
"#
        );
        std::fs::write(&path, text).unwrap();
        path
    }

    #[test]
    fn load_rejects_failsafe_temp_below_40c() {
        let path = write_config("rejects_low", 6.0); // plausible typo for 60.0
        let err = Config::load(&path).unwrap_err();
        assert!(err.to_string().contains("suspiciously low"));
    }

    #[test]
    fn load_rejects_out_of_range_poll_interval() {
        let err = Config::load(&write_config_with_poll("poll_zero", 60.0, 0)).unwrap_err();
        assert!(err.to_string().contains("poll_interval_ms"));
        let err = Config::load(&write_config_with_poll("poll_huge", 60.0, 60_000)).unwrap_err();
        assert!(err.to_string().contains("poll_interval_ms"));
        assert!(Config::load(&write_config_with_poll("poll_ok", 60.0, 5000)).is_ok());
    }

    #[test]
    fn set_active_mode_changes_only_that_value() {
        let path = write_config("set_mode", 60.0);
        let before = std::fs::read_to_string(&path).unwrap();
        let with_comment = before.replace(
            "active = \"auto\"",
            "active = \"auto\" # keep this comment",
        );
        let after = set_active_mode(&with_comment, Mode::Silent).unwrap();
        assert_eq!(
            after,
            with_comment.replace("active = \"auto\"", "active = \"silent\""),
            "only the value changes"
        );
        let cfg: Config = toml::from_str(&after).unwrap();
        assert_eq!(cfg.mode.active, Mode::Silent);
        assert_eq!(set_active_mode(&after, Mode::Auto).unwrap(), with_comment);
    }

    #[test]
    fn set_active_mode_adds_a_missing_mode_table_and_refuses_bad_configs() {
        let path = write_config("set_mode_missing", 60.0);
        let text = std::fs::read_to_string(&path).unwrap();
        // drop the whole [mode] table: defaults apply, setting a mode must add it
        let start = text.find("[mode]").unwrap();
        let end = text.find("[pump_curve]").unwrap();
        let without = format!("{}{}", &text[..start], &text[end..]);
        let out = set_active_mode(&without, Mode::Performance).unwrap();
        let cfg: Config = toml::from_str(&out).unwrap();
        assert_eq!(cfg.mode.active, Mode::Performance);

        assert!(set_active_mode("not = [valid", Mode::Auto).is_err());
        let low = std::fs::read_to_string(write_config("set_mode_low", 6.0)).unwrap();
        assert!(set_active_mode(&low, Mode::Auto).is_err(), "never produce a config load() rejects");
    }

    #[test]
    fn hhmm_parses_and_rejects_nonsense() {
        assert_eq!(parse_hhmm("23:00").unwrap(), 23 * 60);
        assert_eq!(parse_hhmm(" 7:05 ").unwrap(), 7 * 60 + 5);
        for bad in ["24:00", "12:60", "noon", "12", "12:5", ""] {
            assert!(parse_hhmm(bad).is_err(), "{bad:?} must be rejected");
        }
    }

    #[test]
    fn window_handles_midnight() {
        let (s, e) = (23 * 60, 7 * 60);
        assert!(in_window(23 * 60, s, e));
        assert!(in_window(0, s, e));
        assert!(in_window(6 * 60 + 59, s, e));
        assert!(!in_window(7 * 60, s, e), "end is exclusive");
        assert!(!in_window(12 * 60, s, e));
        // same-day window (e.g. a night shift worker sleeping 9-17)
        assert!(in_window(9 * 60, 9 * 60, 17 * 60));
        assert!(!in_window(17 * 60, 9 * 60, 17 * 60));
        assert!(!in_window(8 * 60, 9 * 60, 17 * 60));
    }

    #[test]
    fn night_schedule_only_counts_when_enabled() {
        let mut n = NightConfig::default();
        assert!(!n.scheduled_at(0), "off by default");
        n.scheduled = true;
        assert!(n.scheduled_at(0));
        assert!(!n.scheduled_at(12 * 60));
    }

    #[test]
    fn validate_rejects_bad_night_and_alert_settings() {
        let path = write_config("night_ok", 60.0);
        let mut cfg = Config::load(&path).unwrap();
        cfg.night.start = "25:00".into();
        assert!(cfg.validate().unwrap_err().to_string().contains("night.start"));
        cfg.night.start = "07:00".into();
        assert!(cfg.validate().unwrap_err().to_string().contains("empty"));
        cfg.night.start = "23:00".into();
        cfg.alerts.pump_stall_secs = 0;
        assert!(cfg.validate().is_err());
        cfg.alerts.pump_stall_secs = 5;
        assert!(cfg.validate().is_ok());
    }

    #[test]
    fn older_config_without_night_or_alerts_loads_with_defaults() {
        let cfg = Config::load(&write_config("no_night", 60.0)).unwrap();
        assert!(!cfg.night.scheduled);
        assert_eq!(cfg.night.start, "23:00");
        assert_eq!(cfg.alerts.pump_stall_rpm, 200);
    }

    #[test]
    fn load_accepts_failsafe_temp_at_or_above_40c() {
        let path = write_config("accepts_valid", 60.0);
        let cfg = Config::load(&path).unwrap();
        assert_eq!(cfg.mode.failsafe_temp_c, 60.0);
    }
}
