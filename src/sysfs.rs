use std::fs;
use std::path::{Path, PathBuf};

use crate::config::Rgb;

const HID_DEVICES_DIR: &str = "/sys/bus/hid/devices";
const BT_CLASS_DIR: &str = "/sys/class/bluetooth";

/// Supported Sony DualShock 4 USB/Bluetooth product IDs.
const SONY_VENDOR_ID: u16 = 0x054c;
const DS4_V1_PRODUCT_ID: u16 = 0x05c4;
const DS4_V2_PRODUCT_ID: u16 = 0x09cc;
const BUS_BLUETOOTH: u16 = 0x0005;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LedPaths {
    pub global: Option<PathBuf>,
    pub red: PathBuf,
    pub green: PathBuf,
    pub blue: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BatteryInfo {
    pub capacity: Option<u8>,
    pub status: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ds4Device {
    pub hid_id: String,
    pub sysfs_path: PathBuf,
    pub bus_type: u16,
    pub product_id: u16,
    pub name: String,
    pub mac: Option<String>,
    pub host_phys: Option<String>,
    pub firmware_version: Option<String>,
    pub event_path: PathBuf,
    pub hidraw_path: Option<PathBuf>,
    pub leds: Option<LedPaths>,
    pub power_supply_dir: Option<PathBuf>,
}

impl Ds4Device {
    pub fn is_bluetooth(&self) -> bool {
        self.bus_type == BUS_BLUETOOTH
    }

    pub fn read_battery(&self) -> BatteryInfo {
        let Some(ps) = &self.power_supply_dir else {
            return BatteryInfo {
                capacity: None,
                status: None,
            };
        };
        let capacity = read_trimmed(&ps.join("capacity")).and_then(|s| s.parse::<u8>().ok());
        let status = read_trimmed(&ps.join("status"));
        BatteryInfo { capacity, status }
    }

    pub fn read_led_rgb(&self) -> Option<(Option<u8>, Rgb)> {
        let leds = self.leds.as_ref()?;
        let global = leds
            .global
            .as_ref()
            .and_then(|p| read_trimmed(p))
            .and_then(|s| s.parse::<u8>().ok());
        let r = read_trimmed(&leds.red)?.parse::<u8>().ok()?;
        let g = read_trimmed(&leds.green)?.parse::<u8>().ok()?;
        let b = read_trimmed(&leds.blue)?.parse::<u8>().ok()?;
        Some((global, Rgb::new(r, g, b)))
    }
}

/// Parses `HID_ID=BBBB:VVVVVVVV:PPPPPPPP` from a HID sysfs `uevent` file.
pub fn parse_hid_id(hid_id: &str) -> Option<(u16, u16, u16)> {
    let mut parts = hid_id.trim().split(':');
    let bus = u16::from_str_radix(parts.next()?, 16).ok()?;
    let vendor = u32::from_str_radix(parts.next()?, 16).ok()? as u16;
    let product = u32::from_str_radix(parts.next()?, 16).ok()? as u16;
    if parts.next().is_some() {
        return None;
    }
    Some((bus, vendor, product))
}

fn is_ds4(vendor: u16, product: u16) -> bool {
    vendor == SONY_VENDOR_ID && (product == DS4_V1_PRODUCT_ID || product == DS4_V2_PRODUCT_ID)
}

fn read_trimmed(path: &Path) -> Option<String> {
    fs::read_to_string(path)
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

fn find_gamepad_event(hid_dir: &Path) -> Option<PathBuf> {
    let input_root = hid_dir.join("input");
    let entries = fs::read_dir(&input_root).ok()?;
    for entry in entries.flatten() {
        let input_dir = entry.path();
        let name = read_trimmed(&input_dir.join("name")).unwrap_or_default();
        if name.ends_with("Motion Sensors") || name.ends_with("Touchpad") {
            continue;
        }
        if let Ok(sub_entries) = fs::read_dir(&input_dir) {
            for sub in sub_entries.flatten() {
                let fname = sub.file_name();
                let fname_str = fname.to_string_lossy();
                if fname_str.starts_with("event") {
                    let dev = PathBuf::from("/dev/input").join(fname_str.as_ref());
                    if dev.exists() {
                        return Some(dev);
                    }
                }
            }
        }
    }
    None
}

fn find_hidraw(hid_dir: &Path) -> Option<PathBuf> {
    let entries = fs::read_dir(hid_dir.join("hidraw")).ok()?;
    for entry in entries.flatten() {
        let fname = entry.file_name();
        let fname_str = fname.to_string_lossy();
        if fname_str.starts_with("hidraw") {
            let dev = PathBuf::from("/dev").join(fname_str.as_ref());
            if dev.exists() {
                return Some(dev);
            }
        }
    }
    None
}

fn find_leds(hid_dir: &Path) -> Option<LedPaths> {
    let entries = fs::read_dir(hid_dir.join("leds")).ok()?;
    let mut global = None;
    let mut red = None;
    let mut green = None;
    let mut blue = None;

    for entry in entries.flatten() {
        let name = entry.file_name();
        let s = name.to_string_lossy();
        let brightness = entry.path().join("brightness");
        if !brightness.exists() {
            continue;
        }
        if s.ends_with(":global") {
            global = Some(brightness);
        } else if s.ends_with(":red") {
            red = Some(brightness);
        } else if s.ends_with(":green") {
            green = Some(brightness);
        } else if s.ends_with(":blue") {
            blue = Some(brightness);
        }
    }

    Some(LedPaths {
        global,
        red: red?,
        green: green?,
        blue: blue?,
    })
}

fn find_power_supply(hid_dir: &Path) -> Option<PathBuf> {
    let entries = fs::read_dir(hid_dir.join("power_supply")).ok()?;
    entries.flatten().next().map(|e| e.path())
}

/// Discovers all connected DualShock 4 devices managed by `hid_playstation` (or HID).
pub fn discover_ds4_devices() -> Vec<Ds4Device> {
    let mut devices = Vec::new();
    let Ok(entries) = fs::read_dir(HID_DEVICES_DIR) else {
        return devices;
    };

    for entry in entries.flatten() {
        let sysfs_path = entry.path();
        let Some(uevent) = read_trimmed(&sysfs_path.join("uevent")) else {
            continue;
        };

        let mut hid_id_raw = None;
        let mut name = None;
        let mut mac = None;
        let mut host_phys = None;

        for line in uevent.lines() {
            if let Some((k, v)) = line.split_once('=') {
                match k.trim() {
                    "HID_ID" => hid_id_raw = Some(v.trim().to_string()),
                    "HID_NAME" => name = Some(v.trim().to_string()),
                    "HID_UNIQ" => mac = Some(v.trim().to_string()),
                    "HID_PHYS" => host_phys = Some(v.trim().to_string()),
                    _ => {}
                }
            }
        }

        let Some(hid_id_str) = hid_id_raw else {
            continue;
        };
        let Some((bus_type, vendor, product_id)) = parse_hid_id(&hid_id_str) else {
            continue;
        };
        if !is_ds4(vendor, product_id) {
            continue;
        }
        let Some(event_path) = find_gamepad_event(&sysfs_path) else {
            continue;
        };

        let hid_id = entry.file_name().to_string_lossy().into_owned();
        let firmware_version = read_trimmed(&sysfs_path.join("firmware_version"));
        devices.push(Ds4Device {
            hid_id,
            sysfs_path: sysfs_path.clone(),
            bus_type,
            product_id,
            name: name.unwrap_or_else(|| "Wireless Controller".to_string()),
            mac,
            host_phys,
            firmware_version,
            event_path,
            hidraw_path: find_hidraw(&sysfs_path),
            leds: find_leds(&sysfs_path),
            power_supply_dir: find_power_supply(&sysfs_path),
        });
    }

    devices.sort_by(|a, b| a.hid_id.cmp(&b.hid_id));
    devices
}

/// Resolves the BlueZ adapter name (e.g. `hci0`) matching the host adapter MAC, defaulting to `hci0`.
pub fn resolve_hci_adapter(host_phys: Option<&str>) -> String {
    if let Some(target_mac) = host_phys
        && let Ok(entries) = fs::read_dir(BT_CLASS_DIR)
    {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if !name.starts_with("hci") || name.contains(':') {
                continue;
            }
            if let Some(addr) = read_trimmed(&entry.path().join("address"))
                && addr.eq_ignore_ascii_case(target_mac)
            {
                return name;
            }
        }
    }
    "hci0".to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_bt_ds4_hid_id() {
        let parsed = parse_hid_id("0005:0000054C:000009CC");
        assert_eq!(parsed, Some((0x0005, 0x054c, 0x09cc)));
    }
}
