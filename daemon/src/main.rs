mod alert;
mod control;
mod fallback;
mod hwmon;
mod ipc;
mod lcd_worker;
mod night;
mod resume;
mod sdnotify;

use anyhow::Result;
use hwmon::{HwmonChannel, TempSensor};
use nzxt_ctl_common::config::{self, Config};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

/// This project targets the Kraken 2023 Elite (1e71:300c, see lcd.rs),
/// whose LCD is 640x640. A different Kraken model's LCD resolution would
/// need this discovered/configured instead.
const LCD_RESOLUTION: (u32, u32) = (640, 640);

/// Without a daemon pass, duty is re-sent at least this often, in case the
/// device lost it some way the resume check doesn't see.
const REASSERT_EVERY: Duration = Duration::from_secs(30);

fn config_path() -> std::path::PathBuf {
    std::env::var("NZXT_CTL_CONFIG")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|_| Config::default_path())
}

/// Puts both channels on the cooler's firmware curve (see fallback.rs).
/// Tries both even if one fails.
fn hand_over(hwmon_path: &str, cfg: Option<&Config>) -> Result<()> {
    let (pump_pts, fan_pts) = fallback::for_config(cfg);
    let mut result = Ok(());
    for (index, points, name) in [(1, pump_pts, "pump"), (2, fan_pts, "fan")] {
        match HwmonChannel::new(hwmon_path, index).hand_to_firmware(&points) {
            Ok(()) => log::info!("{name}: handed to the cooler's firmware curve"),
            Err(e) => {
                log::error!("{name}: hand-over to firmware curve FAILED: {e:#}");
                result = Err(e);
            }
        }
    }
    result
}

/// `nzxt-ctl-daemon --hand-to-firmware`: run by systemd's ExecStopPost
/// after the daemon exits for any reason (crash, kill, watchdog), so the
/// cooler never stays on the last fixed duty with nothing driving it.
fn hand_to_firmware_cmd() -> Result<()> {
    let cfg = match Config::load(&config_path()) {
        Ok(c) => Some(c),
        Err(e) => {
            log::warn!("config unreadable ({e:#}) - using built-in fallback curves");
            None
        }
    };
    let name = cfg.as_ref().map_or_else(|| "kraken2023elite".to_string(), |c| c.hwmon.device_name.clone());
    let path = hwmon::discover_hwmon_path_with_retry(&name, Duration::from_secs(5))?;
    hand_over(&path.to_string_lossy(), cfg.as_ref())
}

fn main() -> Result<()> {
    env_logger::init();
    if std::env::args().any(|a| a == "--hand-to-firmware") {
        return hand_to_firmware_cmd();
    }
    log::info!("nzxt-ctl-daemon starting");

    let config_path = config_path();

    let mut cfg = Config::load(&config_path)
        .map_err(|e| anyhow::anyhow!("config load failed ({:?}): {}", config_path, e))?;
    log::info!("loaded config from {:?}", config_path);

    let running = Arc::new(AtomicBool::new(true));
    let r = running.clone();
    ctrlc::set_handler(move || {
        log::info!("shutdown signal received");
        r.store(false, Ordering::SeqCst);
    })?;

    // Resolve the actual hwmon path by device name, since hwmonN numbers
    // shift across reboots (confirmed empirically: hwmon5 -> hwmon2 on the
    // same machine between runs). Retries for up to 30s: at boot, systemd
    // can start this daemon before USB enumeration and the nzxt_kraken3
    // driver have finished binding - a single fail-fast attempt races
    // this. The systemd unit's TimeoutStartSec must exceed this window.
    let hwmon_path =
        hwmon::discover_hwmon_path_with_retry(&cfg.hwmon.device_name, Duration::from_secs(30))?;
    let hwmon_path_str = hwmon_path.to_string_lossy().to_string();

    let liquid_temp_sensor = TempSensor::new(&hwmon_path_str, 1);
    let pump = HwmonChannel::new(&hwmon_path_str, 1);
    let fan = HwmonChannel::new(&hwmon_path_str, 2);

    // CPU/GPU sensors are best-effort: if discovery fails (e.g. no NVIDIA
    // GPU present, or an unrecognized CPU hwmon driver name), we log once
    // and continue with that reading simply absent from the live state -
    // this should never block fan/pump control, which only depends on
    // liquid_temp_sensor.
    let cpu_temp_sensor = match hwmon::discover_cpu_temp_sensor(cfg.sensors.cpu_label.as_deref()) {
        Ok(s) => Some(s),
        Err(e) => {
            log::warn!("CPU temp sensor unavailable: {}", e);
            None
        }
    };
    let gpu_available = std::process::Command::new("which")
        .arg("nvidia-smi")
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false);
    if !gpu_available {
        log::warn!("nvidia-smi not found in PATH - GPU temp will be unavailable");
    }

    // Enter manual mode once at startup. If this fails, we bail rather than
    // silently running a loop that writes duty values nobody applies -
    // exactly the bug we hit by hand earlier (pwm writes ignored at enable=0).
    pump.ensure_manual_mode()?;
    fan.ensure_manual_mode()?;
    log::info!("pump and fan channels in manual mode, entering control loop");

    // LCD is best-effort and opt-in (see nzxt_ctl_common::config::LcdConfig)
    // and lives entirely on its own thread: nothing on the USB side may
    // ever block this control loop. See lcd_worker.rs.
    let lcd = lcd_worker::LcdHandle::spawn(LCD_RESOLUTION);
    lcd.set_enabled(cfg.lcd.enabled);

    let reload_flag = Arc::new(AtomicBool::new(false));
    let (shared_state, ipc_ctx) = ipc::start_server(reload_flag.clone(), config_path.clone())?;

    let mut last_pump_duty: Option<u8> = None;
    let mut last_fan_duty: Option<u8> = None;
    let mut night = night::NightState::default();
    let mut night_was_active = false;
    let mut stall = alert::StallDetector::default();
    let mut pump_alert: Option<String> = None;
    let mut clocks = resume::now();
    let mut last_reassert = std::time::Instant::now();

    sdnotify::notify("READY=1");

    while running.load(Ordering::SeqCst) {
        if reload_flag.swap(false, Ordering::SeqCst) {
            match Config::load(&config_path) {
                Ok(new_cfg) => {
                    cfg = new_cfg;
                    log::info!("config reloaded from {:?}", config_path);
                    // Force a re-application of duty even if the temp
                    // hasn't changed, since the CURVE itself may have.
                    last_pump_duty = None;
                    last_fan_duty = None;
                    lcd.set_enabled(cfg.lcd.enabled);
                }
                Err(e) => {
                    log::error!(
                        "config reload requested but failed to parse, KEEPING previous config: {}",
                        e
                    );
                }
            }
        }

        sdnotify::notify("WATCHDOG=1");

        // After a suspend the device may have lost its duty while the
        // driver still reports manual mode (see resume.rs): re-send it.
        let now_clocks = resume::now();
        let slept = resume::slept(clocks, now_clocks);
        clocks = now_clocks;
        if slept >= resume::MIN_SUSPEND {
            log::info!("resumed after {}s suspended - re-sending pump/fan duty", slept.as_secs());
            for (ch, name) in [(&pump, "pump"), (&fan, "fan")] {
                if let Err(e) = ch.force_manual_mode() {
                    log::warn!("{name}: re-enabling manual mode after resume failed: {e:#}");
                }
            }
            last_pump_duty = None;
            last_fan_duty = None;
            last_reassert = std::time::Instant::now();
        } else if last_reassert.elapsed() >= REASSERT_EVERY {
            last_pump_duty = None;
            last_fan_duty = None;
            last_reassert = std::time::Instant::now();
        }

        // Night curves: schedule (local time) plus any manual override.
        let now = chrono::Local::now();
        let minutes = {
            use chrono::Timelike;
            now.hour() * 60 + now.minute()
        };
        let scheduled = cfg.night.scheduled_at(minutes);
        if let Some(request) = ipc_ctx.pending_night.lock().unwrap().take() {
            night.set_override(request, scheduled);
        }
        let night_active = night.resolve(scheduled);
        if night_active != night_was_active {
            log::info!(
                "night curves {} ({})",
                if night_active { "on" } else { "off" },
                if night.override_value().is_some() { "manual" } else { "schedule" }
            );
            night_was_active = night_active;
        }
        let (pump_curve, fan_curve) = if night_active {
            (&cfg.night.pump_curve, &cfg.night.fan_curve)
        } else {
            (&cfg.pump_curve, &cfg.fan_curve)
        };

        let liquid_temp = liquid_temp_sensor.read_celsius().ok();
        let cpu_temp = cpu_temp_sensor.as_ref().and_then(|s| s.read_celsius().ok());
        let gpu_temp = if gpu_available {
            hwmon::read_nvidia_gpu_temp().ok()
        } else {
            None
        };

        // SAFETY FAILSAFE: checked unconditionally, before mode branching,
        // regardless of Performance/Silent/Auto. If liquid temp is known
        // and at/above the configured ceiling, force both channels to
        // 100% and skip normal mode logic entirely for this cycle. This
        // is deliberately liquid-temp-only (not CPU/GPU) since it's the
        // most direct signal of AIO loop thermal load.
        let failsafe_triggered = match liquid_temp {
            Some(t) if t >= cfg.mode.failsafe_temp_c => {
                log::warn!(
                    "FAILSAFE: liquid temp {:.1}C >= threshold {:.1}C - forcing 100% regardless of mode ({:?})",
                    t, cfg.mode.failsafe_temp_c, cfg.mode.active
                );
                true
            }
            _ => false,
        };

        let (pump_duty, fan_duty) = control::decide_duty(
            cfg.mode.active,
            failsafe_triggered,
            cfg.mode.silent_duty_pct,
            pump_curve,
            fan_curve,
            liquid_temp,
            cpu_temp,
            gpu_temp,
        );

        if cfg.mode.active == config::Mode::Auto && !failsafe_triggered {
            if pump_duty.is_none() {
                log::error!(
                    "Auto mode: pump curve's temp source ({:?}) unavailable this cycle, keeping last duty",
                    pump_curve.temp_source
                );
            }
            if fan_duty.is_none() {
                log::error!(
                    "Auto mode: fan curve's temp source ({:?}) unavailable this cycle, keeping last duty",
                    fan_curve.temp_source
                );
            }
        }

        if let Some(pump_duty) = pump_duty {
            if last_pump_duty != Some(pump_duty) {
                if let Err(e) = pump.set_duty_pct(pump_duty) {
                    log::error!("failed to set pump duty: {}", e);
                } else {
                    log::debug!(
                        "pump duty -> {}% (mode={:?}, failsafe={})",
                        pump_duty, cfg.mode.active, failsafe_triggered
                    );
                    last_pump_duty = Some(pump_duty);
                }
            }
        }

        if let Some(fan_duty) = fan_duty {
            if last_fan_duty != Some(fan_duty) {
                if let Err(e) = fan.set_duty_pct(fan_duty) {
                    log::error!("failed to set fan duty: {}", e);
                } else {
                    log::debug!(
                        "fan duty -> {}% (mode={:?}, failsafe={})",
                        fan_duty, cfg.mode.active, failsafe_triggered
                    );
                    last_fan_duty = Some(fan_duty);
                }
            }
        }

        // Pump stall alert: only reports, never changes duty. A stopped
        // pump means no flow, so faster fans would not help much; the
        // coolant failsafe above still covers the heat that follows.
        let pump_rpm = pump.read_rpm().ok();
        let new_alert = stall.update(
            pump_rpm,
            cfg.alerts.pump_stall_rpm,
            Duration::from_secs(cfg.alerts.pump_stall_secs.into()),
            std::time::Instant::now(),
        );
        match (&pump_alert, &new_alert) {
            (None, Some(msg)) => log::error!("PUMP ALERT: {}", msg),
            (Some(_), None) => log::info!("pump alert cleared (pump at {:?} rpm)", pump_rpm),
            _ => {}
        }
        pump_alert = new_alert;

        // Update shared state for IPC clients regardless of whether the
        // curve logic above succeeded - GUI should still see RPM/temps
        // even if, say, only the GPU read failed this cycle.
        {
            let mut s = shared_state.lock().unwrap();
            s.liquid_temp_c = liquid_temp;
            s.cpu_temp_c = cpu_temp;
            s.gpu_temp_c = gpu_temp;
            s.pump_rpm = pump_rpm;
            s.fan_rpm = fan.read_rpm().ok();
            s.pump_duty_pct = last_pump_duty;
            s.fan_duty_pct = last_fan_duty;
            s.active_mode = Some(cfg.mode.active.label().to_string());
            s.failsafe_active = failsafe_triggered;
            s.night_active = night_active;
            s.night_override = night.override_value();
            s.pump_alert = pump_alert.clone();
        }

        lcd.show(
            cfg.lcd.source,
            match cfg.lcd.source {
                config::TempSource::Liquid => liquid_temp,
                config::TempSource::Cpu => cpu_temp,
                config::TempSource::Gpu => gpu_temp,
            },
        );

        std::thread::sleep(Duration::from_millis(cfg.poll_interval_ms));
    }

    sdnotify::notify("STOPPING=1");
    lcd.shutdown();
    // Under systemd, ExecStopPost does this too (and is what covers a
    // crash); doing it here as well covers running the daemon by hand.
    let _ = hand_over(&hwmon_path_str, Some(&cfg));
    log::info!("nzxt-ctl-daemon exiting cleanly");
    Ok(())
}
