# nzxt-ctl

A native Linux fan/pump controller for NZXT Kraken AIO coolers — a daemon
plus a Slint desktop app, as a replacement for NZXT CAM.

<p align="center">
  <img src="docs/screenshots/main.png" width="32%" alt="Main window: live temperatures and speeds, mode, night curves">
  <img src="docs/screenshots/curves.png" width="32%" alt="Pump and fan curve editor, normal and night sets, LCD gauge">
  <img src="docs/screenshots/settings.png" width="32%" alt="Settings: tray icon, close to tray, start minimized, start on login">
</p>

Built and tested against a **Kraken 2023 Elite** (`1e71:300c`, firmware
2.1.0) on Arch Linux. The GUI is developed on COSMIC but is
desktop-agnostic: it uses Slint's COSMIC style, follows the system
light/dark setting and accent colour (via xdg-desktop-portal), and runs on
Wayland or X11.

## Features

- Temperature-driven pump and fan curves with linear interpolation, edited
  as a draggable curve or as precise numeric rows
- Three modes: **Performance** (100%), **Silent** (fixed low duty, duty %
  editable in the GUI), **Auto** (curve-driven)
- Each curve independently picks its temperature source: coolant, CPU, or GPU
- Safety failsafe: if coolant temperature reaches a configured ceiling
  (default 60 °C, editable in the GUI down to a 40 °C floor), both channels
  are forced to 100% regardless of mode
- **Night curves**: a second, quieter pair of curves for Auto mode, on a
  schedule (local time, may cross midnight) and/or switched by hand from the
  tray or window. A manual switch lasts until the schedule next changes, so
  it suits shift work. The failsafe still applies on top.
- **Pump stall alert**: pump below 200 RPM (configurable) for 5 s is logged
  as `PUMP ALERT` and shown as a desktop notification and a red banner
- **Safe when the daemon isn't running**: whenever it stops (clean stop,
  crash, kill, or a hang caught by the systemd watchdog), pump and fan are
  handed to the cooler's own firmware curve on coolant temperature, instead
  of staying at the last fixed duty. Coolant-based curves are used as they
  are; CPU/GPU-based ones fall back to a conservative built-in curve.
  Duty is also re-sent after suspend/resume.
- Live dashboard: coolant/CPU/GPU temperature, pump/fan RPM and duty
- System tray icon (StatusNotifierItem) with a mode-changer menu and a
  night-curves toggle;
  close-to-tray, start-minimized and launch-on-login. GNOME needs the
  AppIndicator extension for any tray icon. There is deliberately no
  "minimize to tray": Wayland never tells an app it was minimized.
- Runs at boot via systemd, with config hot-reload and revert-to-saved from
  the GUI
- **LCD gauge** on the pump head: CPU, coolant or GPU temperature on a black
  background with a heat-colored progress ring. Speaks the Kraken's USB
  protocol natively (no liquidctl at runtime); toggled and sourced from the
  GUI, applied live. Off by default.

## How it works

Control goes through the in-tree `nzxt_kraken3` kernel driver's hwmon
interface rather than raw USB, so no custom protocol code is needed:

- `pwm1`/`fan1` — pump, `pwm2`/`fan2` — fan, `temp1_input` — coolant
- `pwmN_enable` must be `1` before `pwmN` writes take effect (writes are
  silently ignored otherwise)
- `pwmN_enable=2` is the cooler's own curve mode (`tempN_auto_point1..40_pwm`,
  one point per °C from 20 to 59). Points written outside curve mode are
  only cached by the driver and sent in one go when switching to `2`
- The `hwmonN` number changes across reboots, so the device is always
  resolved by scanning `/sys/class/hwmon/*/name` for `kraken2023elite`

CPU temperature comes from `coretemp`/`k10temp`/`zenpower`, picked by label:
`Package id 0` on Intel, `Tdie` or `Tctl` on AMD. To use a different one,
set `[sensors] cpu_label` in the config to any label `sensors` shows (e.g.
`Tccd1`) and restart the service. GPU temperature comes from `nvidia-smi`
(optional — if absent, only that reading is unavailable).

## Architecture

```
common/   config schema, validation and IPC wire types, shared by both
          binaries below
daemon/   background service (root) - reads sensors, applies curves,
          serves live state over a Unix socket
gui/      Slint desktop app (regular user) - dashboard and
          curve editor, talks to the daemon over that socket
config/   sample configuration
systemd/  service unit + sysusers group definition
```

The daemon needs root to write `pwm*` under sysfs; the GUI runs as your
normal user. They share access through a dedicated `nzxt-ctl` group rather
than a world-writable socket. The IPC protocol is JSON lines over
`/run/nzxt-ctl/daemon.sock`.

## Installation

On Arch, via the AUR: `yay -S nzxt-ctl-git` (or any AUR helper). For a
manual build/install, see [INSTALL.md](INSTALL.md).

## Building

```sh
cargo build --release
cargo test --workspace
```

Requires a Rust toolchain plus `fontconfig` and `pkgconf` (both already
present on most desktops; see [INSTALL.md](INSTALL.md#0-dependencies)).

## Configuration

`/etc/nzxt-ctl/config.toml` — see [config/default.toml](config/default.toml)
for a documented example. The GUI writes this file and asks the daemon to
reload it, so hand-editing and using the GUI are interchangeable.

Note that in TOML, bare keys after a `[table]` header belong to that table,
so `poll_interval_ms` must appear *before* the first `[section]`.

## Status and limitations

Working and verified on hardware: curve control, all three modes, config
hot-reload, boot persistence via systemd (including a real reboot with a
cold driver bind, not just a warm restart), and the coolant failsafe
(triggered by real sustained heat).

Not implemented:

- **Custom LCD content** beyond the built-in temperature gauge (images,
  GIFs, other sensors)
- **RGB control** for the separate `1e71:2012` RGB controller device
- AMD GPU temperature (NVIDIA only for now) and more than one GPU

## License

GPL-3.0 — see [LICENSE](LICENSE).
