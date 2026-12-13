//! StatusNotifierItem tray icon via ksni. Works on KDE Plasma, COSMIC,
//! XFCE, LXQt and others with an SNI host; GNOME needs the AppIndicator
//! extension (as with every SNI tray).
//!
//! ksni runs the D-Bus service on its own thread. Menu clicks are handed
//! back to the Slint event loop through `slint::invoke_from_event_loop`,
//! so the `on_action` callback runs on the UI thread and may touch the
//! window freely.

use crate::config::Mode;
use crate::model::MODES;
use ksni::blocking::{Handle, TrayMethods};

/// The small logo at the sizes panels usually ask for, embedded so the
/// tray icon works without an installed icon theme.
const TRAY_PNGS: [&[u8]; 4] = [
    include_bytes!("../../assets/logo/krypton-small-22.png"),
    include_bytes!("../../assets/logo/krypton-small-24.png"),
    include_bytes!("../../assets/logo/krypton-small-32.png"),
    include_bytes!("../../assets/logo/krypton-small-48.png"),
];

/// Icon name used by the .desktop file, the tray and the package.
const ICON_NAME: &str = "nzxt-ctl-gui";

static ICON_INSTALLED: std::sync::LazyLock<bool> =
    std::sync::LazyLock::new(|| icon_installed(&icon_data_dirs(), ICON_NAME));

/// $XDG_DATA_HOME then $XDG_DATA_DIRS, with the spec's defaults.
fn icon_data_dirs() -> Vec<std::path::PathBuf> {
    let home = std::env::var_os("XDG_DATA_HOME")
        .map(std::path::PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| std::path::Path::new(&h).join(".local/share")));
    let system = std::env::var("XDG_DATA_DIRS")
        .ok()
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| "/usr/local/share:/usr/share".into());
    home.into_iter().chain(system.split(':').map(std::path::PathBuf::from)).collect()
}

/// Whether `name` exists in the hicolor theme under any of `data_dirs`, at
/// one of the sizes the package installs.
fn icon_installed(data_dirs: &[std::path::PathBuf], name: &str) -> bool {
    const SIZES: [&str; 5] = ["scalable", "256x256", "48x48", "32x32", "24x24"];
    data_dirs.iter().any(|d| {
        SIZES.iter().any(|size| {
            ["svg", "png"]
                .iter()
                .any(|ext| d.join(format!("icons/hicolor/{size}/apps/{name}.{ext}")).is_file())
        })
    })
}

thread_local! {
    static TRAY_PIXMAPS: Vec<ksni::Icon> = TRAY_PNGS.iter().filter_map(|b| decode_argb(b)).collect();
}

/// PNG -> the ARGB32 (network byte order) pixels StatusNotifierItem wants.
fn decode_argb(bytes: &[u8]) -> Option<ksni::Icon> {
    let mut decoder = png::Decoder::new(std::io::Cursor::new(bytes));
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::ALPHA);
    let mut reader = decoder.read_info().ok()?;
    let mut buf = vec![0; reader.output_buffer_size()?];
    let info = reader.next_frame(&mut buf).ok()?;
    if info.color_type != png::ColorType::Rgba || info.bit_depth != png::BitDepth::Eight {
        return None;
    }
    let data = buf[..info.buffer_size()]
        .chunks_exact(4)
        .flat_map(|p| [p[3], p[0], p[1], p[2]])
        .collect();
    Some(ksni::Icon { width: info.width as i32, height: info.height as i32, data })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    ToggleWindow,
    SetMode(Mode),
    /// Same meaning as ipc_client::set_night.
    SetNight(Option<bool>),
    Quit,
}

/// Everything the tray displays, pushed in from the UI thread.
#[derive(Debug, Clone, PartialEq)]
pub struct TrayView {
    pub mode: Mode,
    pub window_visible: bool,
    pub tooltip: String,
    pub night_active: bool,
    pub night_override: Option<bool>,
}

struct KraTray {
    view: TrayView,
    on_action: fn(Action),
}

fn dispatch(f: fn(Action), a: Action) {
    // Fails only once the event loop has quit, when there's nothing left
    // to act on anyway.
    let _ = slint::invoke_from_event_loop(move || f(a));
}

impl ksni::Tray for KraTray {
    fn id(&self) -> String {
        // Must match the .desktop file / xdg app id so hosts that group
        // or configure tray entries per application recognise it.
        "nzxt-ctl-gui".into()
    }

    fn title(&self) -> String {
        "Krypton".into()
    }

    /// The themed icon, but only when it is actually installed. Some hosts
    /// (COSMIC's status area) show a generic placeholder for a name they
    /// can't resolve instead of falling back to icon_pixmap, so a build run
    /// without the package's icons sends no name and gets the pixmap.
    fn icon_name(&self) -> String {
        if *ICON_INSTALLED { ICON_NAME.into() } else { String::new() }
    }

    fn icon_pixmap(&self) -> Vec<ksni::Icon> {
        TRAY_PIXMAPS.with(|p| p.clone())
    }

    fn category(&self) -> ksni::Category {
        ksni::Category::Hardware
    }

    fn tool_tip(&self) -> ksni::ToolTip {
        ksni::ToolTip {
            title: "Krypton".into(),
            description: self.view.tooltip.clone(),
            ..Default::default()
        }
    }

    // Left click toggles the window; right click opens the menu (that
    // part is the host's job).
    fn activate(&mut self, _x: i32, _y: i32) {
        dispatch(self.on_action, Action::ToggleWindow);
    }

    fn menu(&self) -> Vec<ksni::MenuItem<Self>> {
        use ksni::menu::*;
        vec![
            StandardItem {
                label: if self.view.window_visible { "Hide window" } else { "Show window" }
                    .into(),
                activate: Box::new(|t: &mut Self| dispatch(t.on_action, Action::ToggleWindow)),
                ..Default::default()
            }
            .into(),
            MenuItem::Separator,
            RadioGroup {
                selected: MODES.iter().position(|m| *m == self.view.mode).unwrap_or(2),
                select: Box::new(|t: &mut Self, i| {
                    if let Some(&m) = MODES.get(i) {
                        dispatch(t.on_action, Action::SetMode(m));
                    }
                }),
                options: MODES
                    .iter()
                    .map(|m| RadioItem { label: m.label().into(), ..Default::default() })
                    .collect(),
            }
            .into(),
            MenuItem::Separator,
            CheckmarkItem {
                label: "Night curves".into(),
                checked: self.view.night_active,
                // Flipping it overrides the schedule until it next changes;
                // flipping it back to what the schedule says ends the
                // override (the daemon drops an override equal to the schedule).
                activate: Box::new(|t: &mut Self| {
                    dispatch(t.on_action, Action::SetNight(Some(!t.view.night_active)))
                }),
                ..Default::default()
            }
            .into(),
            MenuItem::Separator,
            StandardItem {
                label: "Quit".into(),
                icon_name: "application-exit".into(),
                activate: Box::new(|t: &mut Self| dispatch(t.on_action, Action::Quit)),
                ..Default::default()
            }
            .into(),
        ]
    }
}

pub struct Tray {
    handle: Handle<KraTray>,
    last: TrayView,
}

impl Tray {
    /// Registers the icon. Fails when no SNI host is running (e.g. GNOME
    /// without the AppIndicator extension) - callers treat that as "no
    /// tray", which disables close-to-tray / start-minimized so the window
    /// can never become unreachable.
    pub fn spawn(view: TrayView, on_action: fn(Action)) -> anyhow::Result<Self> {
        let handle = KraTray { view: view.clone(), on_action }
            .disable_dbus_name(is_sandboxed())
            .spawn()?;
        Ok(Self { handle, last: view })
    }

    /// Pushes new state to the tray; a no-op when nothing changed, so it's
    /// cheap to call on every 1 s refresh.
    pub fn update(&mut self, view: TrayView) {
        if view == self.last {
            return;
        }
        self.last = view.clone();
        self.handle.update(|t| t.view = view);
    }

    pub fn is_alive(&self) -> bool {
        !self.handle.is_closed()
    }
}

impl Drop for Tray {
    fn drop(&mut self) {
        // Deregisters from the watcher so the icon disappears immediately
        // when the tray is switched off in Settings. Not waited on.
        let _ = self.handle.shutdown();
    }
}

/// Flatpak/Snap sandboxes can't own the well-known SNI bus name; ksni's
/// docs recommend skipping it there.
fn is_sandboxed() -> bool {
    std::path::Path::new("/.flatpak-info").exists() || std::env::var_os("SNAP").is_some()
}

#[cfg(test)]
mod tests {
    #[test]
    fn embedded_tray_icons_decode_to_argb() {
        let icons: Vec<_> = super::TRAY_PNGS.iter().filter_map(|b| super::decode_argb(b)).collect();
        assert_eq!(icons.len(), super::TRAY_PNGS.len());
        for i in &icons {
            assert_eq!(i.data.len(), (i.width * i.height * 4) as usize);
        }
        assert_eq!((icons[0].width, icons[3].width), (22, 48));
    }

    #[test]
    fn icon_lookup_finds_only_installed_icons() {
        let root = std::env::temp_dir().join(format!("nzxt-icons-{}", std::process::id()));
        let dirs = vec![root.join("home"), root.join("usr")];
        assert!(!super::icon_installed(&dirs, "nzxt-ctl-gui"));
        let svg = root.join("usr/icons/hicolor/scalable/apps/nzxt-ctl-gui.svg");
        std::fs::create_dir_all(svg.parent().unwrap()).unwrap();
        std::fs::write(&svg, "<svg/>").unwrap();
        assert!(super::icon_installed(&dirs, "nzxt-ctl-gui"));
        assert!(!super::icon_installed(&dirs, "something-else"));
    }
}
