<p align="center">
  <img src="assets/logo/krypton.svg" width="128" alt="Krypton logo: the letters Kr inside a cyan-to-pink gauge ring">
</p>

<h1 align="center">Krypton</h1>

<p align="center">
  <b>An open-source alternative to NZXT CAM for Linux.</b><br>
  Pump and fan curves, night mode, safety failsafe and LCD gauge for NZXT Kraken AIO coolers,<br>
  as a small Rust daemon (<code>nzxt-ctl</code>) plus a native desktop app.
</p>

<p align="center">
  <a href="https://aur.archlinux.org/packages/nzxt-ctl-git"><img src="https://img.shields.io/aur/version/nzxt-ctl-git?label=AUR&logo=archlinux" alt="AUR version"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-GPL--3.0-blue" alt="License: GPL-3.0"></a>
  <img src="https://img.shields.io/badge/built%20with-Rust%20%2B%20Slint-orange?logo=rust" alt="Built with Rust and Slint">
</p>

<p align="center">
  <img src="docs/screenshots/main.png" width="32%" alt="Main window: live temperatures and speeds, mode, night curves">
  <img src="docs/screenshots/curves.png" width="32%" alt="Pump and fan curve editor, normal and night sets, LCD gauge">
  <img src="docs/screenshots/settings.png" width="32%" alt="Settings: tray icon, close to tray, start minimized, start on login">
</p>

## Quick start

On Arch Linux, from the AUR:

```sh
yay -S nzxt-ctl-git                       # or any AUR helper
sudo usermod -aG nzxt-ctl "$USER"         # lets the app talk to the daemon; log out and back in
sudo systemctl enable --now nzxt-ctl.service
```

Then open **Krypton** from your app launcher. For a manual build on
any distro, see [INSTALL.md](INSTALL.md).

## Supported hardware

| Device | USB ID | Status |
|---|---|---|
| NZXT Kraken 2023 Elite | `1e71:300c` | Tested (firmware 2.1.0) |
| Other Kraken models | | Untested. Reports and testers welcome |

Developed on Arch Linux with COSMIC, but the app is desktop-agnostic: it
follows your system's light/dark mode and accent colour and runs on Wayland
or X11.

## Features

**Cooling control**
- Pump and fan curves you drag into shape, or enter as exact numbers
- Each curve follows coolant, CPU or GPU temperature
- Three modes: **Performance** (100%), **Silent** (fixed low duty) and **Auto** (curves)
- **Night curves**: a second, quieter pair of curves for Auto mode. They can
  follow a schedule (local time, may cross midnight), be switched by hand
  from the tray or the window, or both. A manual switch lasts until the
  schedule next changes, which suits shift work.

**Safety**
- **Failsafe**: if coolant reaches a set temperature (default 60 °C, 40 °C
  minimum), pump and fan go to 100% in every mode
- **Pump stall alert**: a pump below 200 RPM (configurable) for 5 seconds
  shows a desktop notification and a red banner, and is logged as `PUMP ALERT`
- **Safe when the daemon isn't running**: whenever it stops (clean stop,
  crash, kill, or a hang caught by the systemd watchdog), pump and fan switch
  to the cooler's own coolant-based curve instead of staying at the last
  speed. Speeds are also re-sent after suspend/resume.

**Desktop**
- Live dashboard: coolant, CPU and GPU temperature, pump and fan RPM and duty
- Tray icon with mode switching and a night-curves toggle; close-to-tray,
  start minimized and start on login. GNOME needs the AppIndicator extension
  for tray icons.
- Starts at boot via systemd. Changes apply without a restart, and Revert
  restores the saved settings.

**LCD**
- Temperature gauge on the pump head's screen: CPU, coolant or GPU reading
  with a heat-coloured ring. Talks to the Kraken's USB protocol directly (no
  liquidctl needed). Off by default.

## Configuration

Settings live in `/etc/nzxt-ctl/config.toml`; see
[config/default.toml](config/default.toml) for a commented example. The app
writes this file and tells the daemon to reload it, so editing by hand and
using the app are interchangeable.

<details>
<summary>Config notes</summary>

- In TOML, keys after a `[table]` header belong to that table, so
  `poll_interval_ms` must come *before* the first `[section]`.
- CPU temperature is picked by sensor label: `Package id 0` on Intel, `Tdie`
  or `Tctl` on AMD. To use another one, set `[sensors] cpu_label` to any
  label `sensors` shows (e.g. `Tccd1`) and restart the service.
- GPU temperature comes from `nvidia-smi`, which is optional. Without it,
  only that reading is unavailable.

</details>

## How it works

```
common/   config schema, validation and IPC types, shared by both programs
daemon/   background service (root): reads sensors, applies curves,
          serves live state over a Unix socket
gui/      Slint desktop app (your user): dashboard and curve editor
config/   sample configuration
systemd/  service unit and the nzxt-ctl group definition
```

The daemon needs root to set fan and pump speeds; the app runs as your
normal user. They talk over `/run/nzxt-ctl/daemon.sock` (JSON lines), which
only members of the `nzxt-ctl` group can open.

<details>
<summary>Driver details</summary>

Control goes through the in-tree `nzxt_kraken3` kernel driver's hwmon
interface, not raw USB:

- `pwm1`/`fan1` is the pump, `pwm2`/`fan2` the fan, `temp1_input` the coolant
- `pwmN_enable` must be `1` before `pwmN` writes take effect; otherwise
  they are silently ignored
- `pwmN_enable=2` is the cooler's own curve mode (`tempN_auto_point1..40_pwm`,
  one point per °C from 20 to 59). Points written outside curve mode are only
  cached by the driver and sent in one go when switching to `2`
- The `hwmonN` number changes across reboots, so the device is found by
  scanning `/sys/class/hwmon/*/name` for `kraken2023elite`

</details>

## Building

```sh
cargo build --release
cargo test --workspace
```

Needs a Rust toolchain plus `fontconfig` and `pkgconf`, which most desktops
already have. See [INSTALL.md](INSTALL.md#0-dependencies).

## Status

Verified on hardware: curves, all three modes, live config reload, starting
at boot (including a cold reboot) and the coolant failsafe under real heat.

Not implemented yet:

- Custom LCD content beyond the temperature gauge (images, GIFs, other sensors)
- RGB control for the separate `1e71:2012` RGB controller
- AMD GPU temperature (NVIDIA only for now) and more than one GPU

## License

GPL-3.0. See [LICENSE](LICENSE). The logo in [assets/logo](assets/logo) is
part of this project and under the same license.

---

<sub>Krypton is an independent project, not affiliated with or endorsed by
NZXT. NZXT, Kraken and CAM are trademarks of their respective owner, used
here only to say which hardware this software works with.</sub>
