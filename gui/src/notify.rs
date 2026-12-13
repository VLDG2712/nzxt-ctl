//! Desktop notifications over the freedesktop Notifications D-Bus API.
//! zbus is already in the build (Slint's portal watcher and ksni use it),
//! so this adds no new runtime. Sent from a short-lived thread: a slow or
//! missing notification daemon must never stall the UI thread.

use std::collections::HashMap;
use zbus::zvariant::Value;

/// Fire-and-forget. `critical` asks the server to keep it on screen
/// until dismissed (urgency 2), which most servers honour.
pub fn send(summary: String, body: String, critical: bool) {
    std::thread::spawn(move || {
        if let Err(e) = try_send(&summary, &body, critical) {
            eprintln!("nzxt-ctl-gui: desktop notification failed: {e}");
        }
    });
}

fn try_send(summary: &str, body: &str, critical: bool) -> zbus::Result<()> {
    let conn = zbus::blocking::Connection::session()?;
    let mut hints: HashMap<&str, Value> = HashMap::new();
    hints.insert("urgency", Value::U8(if critical { 2 } else { 1 }));
    hints.insert("desktop-entry", Value::from("nzxt-ctl-gui"));
    conn.call_method(
        Some("org.freedesktop.Notifications"),
        "/org/freedesktop/Notifications",
        Some("org.freedesktop.Notifications"),
        "Notify",
        &(
            "NZXT Control",
            0u32,
            if critical { "dialog-warning" } else { "dialog-information" },
            summary,
            body,
            Vec::<&str>::new(),
            hints,
            -1i32,
        ),
    )?;
    Ok(())
}
