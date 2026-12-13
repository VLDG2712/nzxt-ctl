//! Minimal sd_notify(3): tells systemd we're ready and still alive. With
//! WatchdogSec= in the unit, a control loop that stops pinging (stuck in a
//! sysfs read or nvidia-smi) is killed by systemd, which then runs
//! ExecStopPost - handing the cooler to its firmware curve - and restarts
//! us. Outside systemd (NOTIFY_SOCKET unset) every call is a no-op.

use std::os::unix::net::{SocketAddr, UnixDatagram};

pub fn notify(state: &str) {
    if let Some(path) = std::env::var_os("NOTIFY_SOCKET") {
        notify_to(&path.to_string_lossy(), state);
    }
}

fn notify_to(path: &str, state: &str) {
    let addr = if let Some(name) = path.strip_prefix('@') {
        use std::os::linux::net::SocketAddrExt;
        SocketAddr::from_abstract_name(name.as_bytes())
    } else {
        SocketAddr::from_pathname(path)
    };
    let sent = addr.and_then(|a| UnixDatagram::unbound()?.send_to_addr(state.as_bytes(), &a));
    if let Err(e) = sent {
        log::debug!("sd_notify({state:?}) failed: {e}");
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn sends_the_state_as_one_datagram() {
        let path = std::env::temp_dir().join(format!("nzxt-notify-{}", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let sock = std::os::unix::net::UnixDatagram::bind(&path).unwrap();
        super::notify_to(&path.to_string_lossy(), "READY=1");
        let mut buf = [0u8; 64];
        let n = sock.recv(&mut buf).unwrap();
        assert_eq!(&buf[..n], b"READY=1");
        let _ = std::fs::remove_file(&path);
    }
}
