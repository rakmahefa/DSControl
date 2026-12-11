use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::Path;

use crate::config::Rgb;
use crate::sysfs::Ds4Device;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LedBackend {
    Sysfs,
    Hidraw,
}

/// Computes standard IEEE 802.3 CRC-32 over `prefix` followed by `payload`.
pub fn ds4_bt_crc32(prefix: u8, payload: &[u8]) -> u32 {
    let mut crc: u32 = 0xffff_ffff;
    for &byte in std::iter::once(&prefix).chain(payload.iter()) {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xedb8_8320 & mask);
        }
    }
    !crc
}

/// Builds a 78-byte DualShock 4 Bluetooth output report (`0x11`) updating only the Lightbar RGB.
pub fn build_bt_led_report(rgb: Rgb) -> [u8; 78] {
    let mut report = [0u8; 78];
    report[0] = 0x11;
    report[1] = 0xc0; // HID + CRC flags, default poll interval 0
    report[2] = 0x00;
    report[3] = 0x02; // Update Lightbar only (bit 0 = rumble left unset)
    report[8] = rgb.r;
    report[9] = rgb.g;
    report[10] = rgb.b;

    let crc = ds4_bt_crc32(0xa2, &report[..74]);
    report[74..78].copy_from_slice(&crc.to_le_bytes());
    report
}

/// Builds a 32-byte DualShock 4 USB output report (`0x05`) updating only the Lightbar RGB.
pub fn build_usb_led_report(rgb: Rgb) -> [u8; 32] {
    let mut report = [0u8; 32];
    report[0] = 0x05;
    report[1] = 0x02; // Update Lightbar only (bit 0 = rumble left unset)
    report[6] = rgb.r;
    report[7] = rgb.g;
    report[8] = rgb.b;
    report
}

fn write_sysfs_u8(path: &Path, val: u8) -> io::Result<()> {
    fs::write(path, format!("{val}\n"))
}

/// The DualShock 4 firmware ignores an all-zero Lightbar report and keeps the
/// previous color, so a true off is not possible. A near-black neutral (1,1,1)
/// is sent instead: it looks almost dark and does not tint the blink.
pub fn effective_color(rgb: Rgb) -> Rgb {
    if rgb.is_off() { Rgb::new(1, 1, 1) } else { rgb }
}

fn apply_via_sysfs(dev: &Ds4Device, rgb: Rgb) -> io::Result<()> {
    let leds = dev
        .leds
        .as_ref()
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "sysfs LED paths missing"))?;

    // Turning `global` off makes the driver send 0,0,0, which the DualShock 4
    // ignores and keeps its previous color. Keep the lightbar enabled and send a
    // near-black color instead, so the off phase really switches the LEDs off.
    // The cached brightness values are not reliable either, so never skip a channel.
    let rgb = effective_color(rgb);
    write_sysfs_u8(&leds.red, rgb.r)?;
    write_sysfs_u8(&leds.green, rgb.g)?;
    write_sysfs_u8(&leds.blue, rgb.b)?;
    if let Some(global) = &leds.global {
        write_sysfs_u8(global, 1)?;
    }
    Ok(())
}

fn apply_via_hidraw(dev: &Ds4Device, rgb: Rgb) -> io::Result<()> {
    let path = dev
        .hidraw_path
        .as_ref()
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "hidraw path missing"))?;
    let rgb = effective_color(rgb);
    let mut file = OpenOptions::new().write(true).open(path)?;
    if dev.is_bluetooth() {
        let report = build_bt_led_report(rgb);
        file.write_all(&report)?;
    } else {
        let report = build_usb_led_report(rgb);
        file.write_all(&report)?;
    }
    Ok(())
}

/// Applies the target Lightbar RGB using sysfs first, falling back to hidraw if permitted.
pub fn set_lightbar(
    dev: &Ds4Device,
    rgb: Rgb,
    allow_hidraw_fallback: bool,
) -> io::Result<LedBackend> {
    match apply_via_sysfs(dev, rgb) {
        Ok(()) => Ok(LedBackend::Sysfs),
        Err(sysfs_err) => {
            if allow_hidraw_fallback
                && (sysfs_err.kind() == io::ErrorKind::PermissionDenied
                    || sysfs_err.kind() == io::ErrorKind::NotFound)
            {
                apply_via_hidraw(dev, rgb)?;
                return Ok(LedBackend::Hidraw);
            }
            Err(sysfs_err)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sysfs::LedPaths;
    use std::fs;

    fn temp_paths(tag: &str) -> (std::path::PathBuf, LedPaths) {
        let dir = std::env::temp_dir().join(format!("dscontrol-led-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let paths = LedPaths {
            global: Some(dir.join("global")),
            red: dir.join("red"),
            green: dir.join("green"),
            blue: dir.join("blue"),
        };
        for p in [&paths.red, &paths.green, &paths.blue] {
            fs::write(p, "6\n").unwrap();
        }
        fs::write(paths.global.as_ref().unwrap(), "1\n").unwrap();
        (dir, paths)
    }

    fn fake_device(paths: LedPaths) -> Ds4Device {
        Ds4Device {
            hid_id: "test".to_string(),
            sysfs_path: std::path::PathBuf::new(),
            bus_type: 0x0005,
            product_id: 0x09cc,
            name: "test".to_string(),
            mac: None,
            host_phys: None,
            firmware_version: None,
            event_path: std::path::PathBuf::new(),
            hidraw_path: None,
            leds: Some(paths),
            power_supply_dir: None,
        }
    }

    fn channel(path: &Path) -> String {
        fs::read_to_string(path).unwrap().trim().to_string()
    }

    #[test]
    fn off_writes_near_black_instead_of_all_zero() {
        let (dir, paths) = temp_paths("off");
        let dev = fake_device(paths.clone());
        apply_via_sysfs(&dev, Rgb::OFF).unwrap();
        assert_eq!(channel(&paths.red), "1");
        assert_eq!(channel(&paths.green), "1");
        assert_eq!(channel(&paths.blue), "1");
        assert_eq!(channel(paths.global.as_ref().unwrap()), "1");
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn off_color_is_never_all_zero() {
        assert_eq!(effective_color(Rgb::OFF), Rgb::new(1, 1, 1));
        assert_eq!(effective_color(Rgb::new(0, 0, 6)), Rgb::new(0, 0, 6));
    }

    #[test]
    fn on_writes_color_even_when_cache_matches() {
        let (dir, paths) = temp_paths("on");
        let dev = fake_device(paths.clone());
        // Cache already holds 0,0,6: the write must still happen.
        apply_via_sysfs(&dev, Rgb::new(0, 0, 6)).unwrap();
        assert_eq!(channel(&paths.red), "0");
        assert_eq!(channel(&paths.green), "0");
        assert_eq!(channel(&paths.blue), "6");
        assert_eq!(channel(paths.global.as_ref().unwrap()), "1");
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn bt_report_has_valid_header_and_crc() {
        let report = build_bt_led_report(Rgb::new(0, 0, 2));
        assert_eq!(report[0], 0x11);
        assert_eq!(report[1], 0xc0);
        assert_eq!(report[3], 0x02);
        assert_eq!(report[8], 0);
        assert_eq!(report[9], 0);
        assert_eq!(report[10], 2);
        let expected_crc = ds4_bt_crc32(0xa2, &report[..74]);
        assert_eq!(&report[74..78], &expected_crc.to_le_bytes());
    }

    #[test]
    fn crc32_matches_known_vector() {
        // Standard IEEE CRC-32("123456789") = 0xCBF43926
        let crc = ds4_bt_crc32(b'1', b"23456789");
        assert_eq!(crc, 0xcbf4_3926);
    }
}
