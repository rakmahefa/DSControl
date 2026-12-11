use std::io;
use std::process::Command;

use crate::sysfs::resolve_hci_adapter;

/// Converts `98:b6:e9:8a:14:ff` into `/org/bluez/hci0/dev_98_B6_E9_8A_14_FF`.
pub fn bluez_device_object_path(adapter: &str, mac: &str) -> String {
    let normalized = mac.trim().to_ascii_uppercase().replace(':', "_");
    format!("/org/bluez/{adapter}/dev_{normalized}")
}

/// Requests BlueZ to cleanly disconnect the controller (powering off the DS4 over BT).
pub fn disconnect_bluetooth_device(mac: &str, host_phys: Option<&str>) -> io::Result<()> {
    let adapter = resolve_hci_adapter(host_phys);
    let obj_path = bluez_device_object_path(&adapter, mac);

    let busctl_res = Command::new("busctl")
        .args([
            "call",
            "org.bluez",
            &obj_path,
            "org.bluez.Device1",
            "Disconnect",
        ])
        .output();

    if let Ok(out) = busctl_res
        && out.status.success()
    {
        return Ok(());
    }

    let btctl_res = Command::new("bluetoothctl")
        .args(["disconnect", mac])
        .output();

    match btctl_res {
        Ok(out) if out.status.success() => Ok(()),
        Ok(out) => Err(io::Error::other(format!(
            "bluetoothctl disconnect failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ))),
        Err(e) => Err(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_bluez_object_path() {
        assert_eq!(
            bluez_device_object_path("hci0", "98:b6:e9:8a:14:ff"),
            "/org/bluez/hci0/dev_98_B6_E9_8A_14_FF"
        );
    }
}
