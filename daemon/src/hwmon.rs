use anyhow::{Context, Result};
use std::fs;
use std::path::PathBuf;
use std::time::{Duration, Instant};

/// hwmonN numbers are NOT stable across reboots/kernel updates - confirmed
/// empirically (moved from hwmon5 to hwmon2 between runs on the same
/// machine). Always resolve by scanning for the device's declared `name`
/// file rather than trusting a hardcoded path.
pub fn discover_hwmon_path(expected_name: &str) -> Result<PathBuf> {
    let hwmon_root = PathBuf::from("/sys/class/hwmon");
    let entries = fs::read_dir(&hwmon_root)
        .with_context(|| format!("reading {:?}", hwmon_root))?;

    for entry in entries {
        let entry = entry?;
        let path = entry.path();
        let name_path = path.join("name");
        if let Ok(name) = fs::read_to_string(&name_path) {
            if name.trim() == expected_name {
                log::info!("discovered hwmon device '{}' at {:?}", expected_name, path);
                return Ok(path);
            }
        }
    }

    anyhow::bail!(
        "no hwmon device found with name '{}' under {:?} - is the nzxt_kraken3 kernel driver loaded? check `lsmod | grep nzxt`",
        expected_name,
        hwmon_root
    );
}

/// Retries discover_hwmon_path for up to `timeout` before giving up. At
/// boot, systemd can start this daemon before USB enumeration and the
/// nzxt_kraken3 driver have finished binding and created the hwmon entry -
/// a single fail-fast attempt races this and fails right after boot even
/// though the device is fine a moment later. Confirmed as a real boot-time
/// failure mode (not hypothetical) via the journal.
///
/// NOTE: this only covers a slow-to-appear device. If the device is
/// genuinely absent (unplugged, disconnected mid-session - confirmed
/// separately via `dmesg` showing a USB disconnect with no reconnect),
/// this will still exhaust the full timeout and fail; no retry window
/// fixes a device that just isn't there.
pub fn discover_hwmon_path_with_retry(expected_name: &str, timeout: Duration) -> Result<PathBuf> {
    let start = Instant::now();
    let mut attempt: u32 = 1;

    loop {
        match discover_hwmon_path(expected_name) {
            Ok(path) => {
                if attempt > 1 {
                    log::info!(
                        "hwmon device found on attempt {} after {:.1}s",
                        attempt,
                        start.elapsed().as_secs_f32()
                    );
                }
                return Ok(path);
            }
            Err(e) => {
                let elapsed = start.elapsed();
                if elapsed >= timeout {
                    return Err(e.context(format!(
                        "hwmon device '{}' not found after {} attempts over {:.1}s (timeout {:.1}s) - giving up",
                        expected_name,
                        attempt,
                        elapsed.as_secs_f32(),
                        timeout.as_secs_f32()
                    )));
                }
                log::warn!(
                    "hwmon device '{}' not found yet (attempt {}, {:.1}s elapsed) - retrying: {}",
                    expected_name,
                    attempt,
                    elapsed.as_secs_f32(),
                    e
                );
                std::thread::sleep(Duration::from_millis(500));
                attempt += 1;
            }
        }
    }
}

/// Wraps read/write access to one hwmon PWM channel (pump=1, fan=2 on this
/// device, confirmed empirically: pwm1/fan1 = pump, pwm2/fan2 = fan).
pub struct HwmonChannel {
    base: PathBuf,
    index: u8,
}

impl HwmonChannel {
    pub fn new(base_path: &str, index: u8) -> Self {
        Self {
            base: PathBuf::from(base_path),
            index,
        }
    }

    fn pwm_path(&self) -> PathBuf {
        self.base.join(format!("pwm{}", self.index))
    }

    fn pwm_enable_path(&self) -> PathBuf {
        self.base.join(format!("pwm{}_enable", self.index))
    }

    fn fan_input_path(&self) -> PathBuf {
        self.base.join(format!("fan{}_input", self.index))
    }

    /// Ensure manual control mode is active. Must be called before writing
    /// pwm values directly - confirmed empirically that pwm writes are
    /// silently ignored while pwm*_enable == 0.
    pub fn ensure_manual_mode(&self) -> Result<()> {
        let current = fs::read_to_string(self.pwm_enable_path())
            .context("reading pwm_enable")?
            .trim()
            .to_string();
        if current != "1" {
            // Switching to manual makes the driver send its stored duty,
            // and after a fresh probe (every boot) that is 0: the driver
            // zero-allocates it. Store 100% first, so the cooler briefly
            // runs flat out rather than stopping until the control loop's
            // first write a moment later.
            fs::write(self.pwm_path(), "255").context("priming pwm=255")?;
            fs::write(self.pwm_enable_path(), "1").context("writing pwm_enable=1")?;
            log::info!("channel {}: set pwm_enable=1 (manual mode)", self.index);
        }
        Ok(())
    }

    /// Writes pwm_enable=1 even if it already reads 1. The driver answers
    /// by re-sending its stored duty to the device - used after resume,
    /// when the device may have lost it while the driver still says "1".
    pub fn force_manual_mode(&self) -> Result<()> {
        fs::write(self.pwm_enable_path(), "1").context("writing pwm_enable=1")
    }

    /// Hands this channel to the cooler's own firmware: writes the 40-point
    /// coolant curve (20..59 °C), then pwm_enable=2. See fallback.rs for
    /// why the order matters. Channel N's curve is tempN_auto_point*_pwm.
    pub fn hand_to_firmware(&self, points: &[u8; crate::fallback::POINTS]) -> Result<()> {
        let mode = fs::read_to_string(self.pwm_enable_path())
            .context("reading pwm_enable")?
            .trim()
            .to_string();
        let point_path =
            |i: usize| self.base.join(format!("temp{}_auto_point{}_pwm", self.index, i + 1));
        if mode == "2" {
            // Already handed over with this exact curve (e.g. the daemon's
            // clean exit, then systemd's ExecStopPost): nothing to send.
            let same = points.iter().enumerate().all(|(i, raw)| {
                fs::read_to_string(point_path(i)).is_ok_and(|v| v.trim() == raw.to_string())
            });
            if same {
                return Ok(());
            }
            // In curve mode each point write would send the whole curve.
            fs::write(self.pwm_enable_path(), "1").context("leaving curve mode")?;
        }
        for (i, raw) in points.iter().enumerate() {
            let path = point_path(i);
            fs::write(&path, raw.to_string()).with_context(|| format!("writing {:?}", path))?;
        }
        fs::write(self.pwm_enable_path(), "2").context("writing pwm_enable=2")?;
        Ok(())
    }

    /// duty_pct: 0-100. Converted to the 0-255 range the kernel expects.
    pub fn set_duty_pct(&self, duty_pct: u8) -> Result<()> {
        let duty_pct = duty_pct.min(100);
        let raw = ((duty_pct as u32 * 255) / 100) as u8;
        fs::write(self.pwm_path(), raw.to_string())
            .with_context(|| format!("writing pwm{} = {}", self.index, raw))?;
        Ok(())
    }

    pub fn read_rpm(&self) -> Result<u32> {
        let text = fs::read_to_string(self.fan_input_path()).context("reading fan_input")?;
        text.trim()
            .parse::<u32>()
            .context("parsing fan_input as u32")
    }
}

/// Reads coolant temperature. temp1_input on this device, in millidegrees C
/// (confirmed empirically: e.g. "29100" = 29.1C).
pub struct TempSensor {
    path: PathBuf,
}

impl TempSensor {
    pub fn new(base_path: &str, index: u8) -> Self {
        Self {
            path: PathBuf::from(base_path).join(format!("temp{}_input", index)),
        }
    }

    pub fn read_celsius(&self) -> Result<f32> {
        let text = fs::read_to_string(&self.path).context("reading temp_input")?;
        let millideg: i32 = text.trim().parse().context("parsing temp_input")?;
        Ok(millideg as f32 / 1000.0)
    }
}

/// hwmon driver names that report CPU temperature. coretemp = Intel,
/// k10temp/zenpower = AMD.
const CPU_DRIVERS: [&str; 3] = ["coretemp", "k10temp", "zenpower"];

/// Labels that mean "the whole CPU", best first. "Package id 0" is
/// coretemp's package sensor. On AMD, Tdie is the real die temperature
/// where the kernel still reports it (some Zen 1 parts add an offset to
/// Tctl); on newer parts Tctl is the only one and equals Tdie.
const PREFERRED_CPU_LABELS: [&str; 3] = ["Package id 0", "Tdie", "Tctl"];

/// One `tempN_input` on a hwmon device: its N and its `tempN_label`, if any.
#[derive(Debug, Clone, PartialEq)]
pub struct TempInput {
    pub index: u32,
    pub label: Option<String>,
}

/// Picks which temp input is "the CPU temperature". Pure, so it is tested
/// without hardware.
///
/// - `wanted` set: the input with that label (case-insensitive), or an
///   error listing the labels that exist, so a typo is visible in the
///   journal instead of silently falling back to another sensor.
/// - otherwise: the first of PREFERRED_CPU_LABELS present, else the lowest
///   index. The old code always took temp1, which is right on common
///   layouts but not guaranteed (coretemp numbers per-core inputs from 2,
///   and the package input is not always temp1).
pub fn pick_cpu_temp_input(inputs: &[TempInput], wanted: Option<&str>) -> Result<TempInput> {
    anyhow::ensure!(!inputs.is_empty(), "device has no temp*_input files");
    let has_label = |t: &TempInput, want: &str| {
        t.label
            .as_deref()
            .is_some_and(|l| l.trim().eq_ignore_ascii_case(want.trim()))
    };
    if let Some(want) = wanted {
        return inputs.iter().find(|t| has_label(t, want)).cloned().with_context(|| {
            let labels: Vec<&str> = inputs.iter().filter_map(|t| t.label.as_deref()).collect();
            format!("no CPU temp input labelled {:?}; available labels: {:?}", want, labels)
        });
    }
    for want in PREFERRED_CPU_LABELS {
        if let Some(t) = inputs.iter().find(|t| has_label(t, want)) {
            return Ok(t.clone());
        }
    }
    Ok(inputs.iter().min_by_key(|t| t.index).cloned().unwrap())
}

/// Lists a hwmon device's `tempN_input` files with their labels.
fn list_temp_inputs(dir: &std::path::Path) -> Result<Vec<TempInput>> {
    let mut out = Vec::new();
    for entry in fs::read_dir(dir).with_context(|| format!("reading {:?}", dir))? {
        let name = entry?.file_name().to_string_lossy().into_owned();
        let Some(index) = name
            .strip_prefix("temp")
            .and_then(|r| r.strip_suffix("_input"))
            .and_then(|n| n.parse::<u32>().ok())
        else {
            continue;
        };
        let label = fs::read_to_string(dir.join(format!("temp{}_label", index)))
            .ok()
            .map(|l| l.trim().to_string());
        out.push(TempInput { index, label });
    }
    out.sort_by_key(|t| t.index);
    Ok(out)
}

/// Finds the CPU temperature sensor: the first hwmon device whose driver
/// is in CPU_DRIVERS, then the input chosen by `pick_cpu_temp_input`.
/// `wanted_label` comes from `[sensors] cpu_label` in the config.
pub fn discover_cpu_temp_sensor(wanted_label: Option<&str>) -> Result<TempSensor> {
    let hwmon_root = PathBuf::from("/sys/class/hwmon");
    let entries = fs::read_dir(&hwmon_root).context("reading /sys/class/hwmon")?;

    for entry in entries {
        let path = entry?.path();
        let Ok(name) = fs::read_to_string(path.join("name")) else {
            continue;
        };
        let name = name.trim();
        if !CPU_DRIVERS.contains(&name) {
            continue;
        }
        let inputs = list_temp_inputs(&path)?;
        let chosen = pick_cpu_temp_input(&inputs, wanted_label)
            .with_context(|| format!("CPU sensor '{}' at {:?}", name, path))?;
        log::info!(
            "CPU temp: '{}' temp{} ({}) at {:?}",
            name,
            chosen.index,
            chosen.label.as_deref().unwrap_or("no label"),
            path
        );
        return Ok(TempSensor {
            path: path.join(format!("temp{}_input", chosen.index)),
        });
    }

    anyhow::bail!(
        "no CPU temp sensor found (tried: {:?}) - your CPU's hwmon driver may not be loaded, or use a different name than expected",
        CPU_DRIVERS
    );
}

/// GPU temp via `nvidia-smi`. Shells out rather than using NVML bindings
/// directly - simpler, no extra native dependency, and nvidia-smi's
/// startup overhead (~50-150ms) is fine at a 1-second poll interval, but
/// would NOT be fine if this were called much more frequently.
pub fn read_nvidia_gpu_temp() -> Result<f32> {
    let output = std::process::Command::new("nvidia-smi")
        .args(["--query-gpu=temperature.gpu", "--format=csv,noheader,nounits"])
        .output()
        .context("running nvidia-smi - is it installed and in PATH?")?;

    if !output.status.success() {
        anyhow::bail!(
            "nvidia-smi exited with error: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    let text = String::from_utf8_lossy(&output.stdout);
    // If multiple GPUs are present, nvidia-smi prints one line per GPU -
    // we only take the first line/GPU for now.
    let first_line = text.lines().next().unwrap_or("").trim();
    let temp = first_line
        .parse::<f32>()
        .with_context(|| format!("parsing nvidia-smi output: {:?}", text))?;
    // "NaN"/"inf" parse as valid f32s; a non-finite temperature is a
    // failed read, not a value to feed into curves or the gauge.
    anyhow::ensure!(temp.is_finite(), "nvidia-smi reported a non-finite temperature: {:?}", text);
    Ok(temp)
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entering_manual_mode_primes_full_duty_first() {
        let dir = std::env::temp_dir().join(format!("nzxt-hwmon-manual-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("pwm1_enable"), "0\n").unwrap();
        std::fs::write(dir.join("pwm1"), "0\n").unwrap();
        let ch = HwmonChannel::new(&dir.to_string_lossy(), 1);
        ch.ensure_manual_mode().unwrap();
        assert_eq!(std::fs::read_to_string(dir.join("pwm1")).unwrap(), "255");
        assert_eq!(std::fs::read_to_string(dir.join("pwm1_enable")).unwrap(), "1");
        // already manual: duty is left alone
        std::fs::write(dir.join("pwm1"), "100").unwrap();
        ch.ensure_manual_mode().unwrap();
        assert_eq!(std::fs::read_to_string(dir.join("pwm1")).unwrap(), "100");
    }

    #[test]
    fn hand_to_firmware_writes_all_points_then_curve_mode() {
        let dir = std::env::temp_dir().join(format!("nzxt-hwmon-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("pwm2_enable"), "2\n").unwrap();
        let ch = HwmonChannel::new(&dir.to_string_lossy(), 2);
        let mut pts = [100u8; crate::fallback::POINTS];
        pts[39] = 255;
        ch.hand_to_firmware(&pts).unwrap();
        assert_eq!(std::fs::read_to_string(dir.join("temp2_auto_point1_pwm")).unwrap(), "100");
        assert_eq!(std::fs::read_to_string(dir.join("temp2_auto_point40_pwm")).unwrap(), "255");
        assert!(!dir.join("temp2_auto_point41_pwm").exists());
        assert_eq!(std::fs::read_to_string(dir.join("pwm2_enable")).unwrap(), "2");

        // second hand-over with the same curve: no writes at all
        std::fs::write(dir.join("pwm2_enable"), "2").unwrap();
        std::fs::write(dir.join("marker"), "").unwrap();
        let before = std::fs::metadata(dir.join("temp2_auto_point1_pwm")).unwrap().modified().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(20));
        ch.hand_to_firmware(&pts).unwrap();
        let after = std::fs::metadata(dir.join("temp2_auto_point1_pwm")).unwrap().modified().unwrap();
        assert_eq!(before, after, "unchanged curve is not re-sent");
    }

    fn input(index: u32, label: Option<&str>) -> TempInput {
        TempInput { index, label: label.map(String::from) }
    }

    #[test]
    fn intel_picks_package_even_when_not_temp1() {
        let inputs = [input(1, Some("Core 0")), input(2, Some("Core 1")), input(5, Some("Package id 0"))];
        assert_eq!(pick_cpu_temp_input(&inputs, None).unwrap().index, 5);
    }

    #[test]
    fn amd_prefers_tdie_over_tctl() {
        let inputs = [input(1, Some("Tctl")), input(2, Some("Tdie")), input(3, Some("Tccd1"))];
        assert_eq!(pick_cpu_temp_input(&inputs, None).unwrap().index, 2);
        let newer = [input(1, Some("Tctl")), input(3, Some("Tccd1"))];
        assert_eq!(pick_cpu_temp_input(&newer, None).unwrap().index, 1);
    }

    #[test]
    fn unknown_labels_fall_back_to_lowest_index() {
        let inputs = [input(3, None), input(2, Some("weird"))];
        assert_eq!(pick_cpu_temp_input(&inputs, None).unwrap().index, 2);
    }

    #[test]
    fn override_matches_case_insensitively_and_reports_typos() {
        let inputs = [input(1, Some("Tctl")), input(3, Some("Tccd1"))];
        assert_eq!(pick_cpu_temp_input(&inputs, Some(" tccd1 ")).unwrap().index, 3);
        let err = pick_cpu_temp_input(&inputs, Some("Tccd9")).unwrap_err().to_string();
        assert!(err.contains("Tccd1"), "error lists what exists: {err}");
    }

    #[test]
    fn empty_device_is_an_error() {
        assert!(pick_cpu_temp_input(&[], None).is_err());
    }
}
