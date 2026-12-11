mod bluez;
mod config;
mod evdev;
mod led;
mod sysfs;

use std::collections::{HashMap, HashSet};
use std::env;
use std::ffi::c_int;
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use config::{Action, CliArgs, Config, Rgb, help_text, parse_cli_args};
use evdev::{EvdevReader, POLLERR, POLLHUP, POLLIN, PollFd, poll_fds};
use led::{LedBackend, set_lightbar};
use sysfs::{BatteryInfo, Ds4Device, discover_ds4_devices};

const SIGINT: c_int = 2;
const SIGTERM: c_int = 15;

static RUNNING: AtomicBool = AtomicBool::new(true);

unsafe extern "C" {
    fn signal(sig: c_int, handler: usize) -> usize;
}

extern "C" fn handle_signal(_sig: c_int) {
    RUNNING.store(false, Ordering::Relaxed);
}

/// True when the controller is plugged in and charging (or fully charged).
fn is_charging(batt: &BatteryInfo) -> bool {
    matches!(batt.status.as_deref(), Some("Charging" | "Full"))
}

/// True only when the controller runs on its own battery.
fn is_discharging(batt: &BatteryInfo) -> bool {
    matches!(batt.status.as_deref(), Some("Discharging"))
}

/// The energy-saving nightlight blink is allowed on battery only, never while charging.
fn should_blink(cfg: &Config, batt: &BatteryInfo) -> bool {
    cfg.blink_enabled && cfg.blink_off_ms > 0 && is_discharging(batt)
}

/// The Lightbar goes dark after idle time only on battery; a charging controller keeps its color.
fn may_turn_light_off(cfg: &Config, batt: &BatteryInfo, idle_secs: u64) -> bool {
    !is_charging(batt) && cfg.light_off_secs > 0 && idle_secs >= cfg.light_off_secs
}

/// Bluetooth auto-disconnect after idle time never applies while the controller charges.
fn may_disconnect(cfg: &Config, batt: &BatteryInfo, idle_secs: u64) -> bool {
    !is_charging(batt) && cfg.disconnect_secs > 0 && idle_secs >= cfg.disconnect_secs
}

fn install_signal_handlers() {
    let ptr = handle_signal as *const () as usize;
    unsafe {
        signal(SIGINT, ptr);
        signal(SIGTERM, ptr);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PowerStage {
    Active,
    LightOff,
    Disconnected,
}

struct TrackedController {
    device: Ds4Device,
    reader: Option<EvdevReader>,
    last_activity: Instant,
    blink_epoch: Instant,
    last_led_write: Option<Instant>,
    applied_rgb: Option<Rgb>,
    stage: PowerStage,
    low_battery_logged: bool,
    warned_led_perm: bool,
}

impl TrackedController {
    fn new(device: Ds4Device, verbose: bool) -> Self {
        let now = Instant::now();
        let reader = match EvdevReader::open(&device.event_path) {
            Ok(r) => Some(r),
            Err(e) => {
                eprintln!(
                    "[dscontrol] {}: cannot open {} read-only: {e}",
                    device.hid_id,
                    device.event_path.display()
                );
                None
            }
        };
        if verbose {
            eprintln!(
                "[dscontrol] attached {} ({}, mac={}, fw={})",
                device.hid_id,
                if device.is_bluetooth() { "BT" } else { "USB" },
                device.mac.as_deref().unwrap_or("n/a"),
                device.firmware_version.as_deref().unwrap_or("n/a"),
            );
        }
        Self {
            device,
            reader,
            last_activity: now,
            blink_epoch: now,
            last_led_write: None,
            applied_rgb: None,
            stage: PowerStage::Active,
            low_battery_logged: false,
            warned_led_perm: false,
        }
    }

    fn desired_active_rgb(&mut self, cfg: &Config, batt: &BatteryInfo) -> Rgb {
        if is_charging(batt)
            && let Some(c_rgb) = cfg.charging_rgb
        {
            self.low_battery_logged = false;
            return c_rgb;
        }
        if let Some(pct) = batt.capacity
            && !is_charging(batt)
            && pct <= cfg.low_battery_pct
        {
            if !self.low_battery_logged {
                eprintln!(
                    "[dscontrol] {}: low battery ({pct}% <= {}%), switching nightlight to low-battery color",
                    self.device.hid_id, cfg.low_battery_pct
                );
                self.low_battery_logged = true;
            }
            return cfg.low_battery_rgb;
        }
        self.low_battery_logged = false;
        cfg.nightlight_rgb
    }

    fn apply_rgb(&mut self, cfg: &Config, target: Rgb, dry_run: bool, verbose: bool) {
        if dry_run {
            if self.applied_rgb != Some(target) {
                println!(
                    "[dry-run] {} -> set Lightbar ({},{},{})",
                    self.device.hid_id, target.r, target.g, target.b
                );
                self.applied_rgb = Some(target);
                self.last_led_write = Some(Instant::now());
            }
            return;
        }

        match set_lightbar(&self.device, target, cfg.allow_hidraw_led_fallback) {
            Ok(backend) => {
                if verbose && self.applied_rgb != Some(target) {
                    let bname = match backend {
                        LedBackend::Sysfs => "sysfs",
                        LedBackend::Hidraw => "hidraw",
                    };
                    eprintln!(
                        "[dscontrol] {}: Lightbar -> ({},{},{}) via {bname}",
                        self.device.hid_id, target.r, target.g, target.b
                    );
                }
                self.applied_rgb = Some(target);
                self.last_led_write = Some(Instant::now());
            }
            Err(e) if !self.warned_led_perm => {
                self.warned_led_perm = true;
                eprintln!(
                    "[dscontrol] {}: failed to set Lightbar: {e} (install contrib/99-dscontrol.rules for sysfs access)",
                    self.device.hid_id
                );
            }
            Err(_) => {}
        }
    }

    fn sync_state(&mut self, cfg: &Config, now: Instant, dry_run: bool, verbose: bool) {
        if self.stage == PowerStage::Disconnected {
            return;
        }

        let batt = self.device.read_battery();
        let idle = now.duration_since(self.last_activity);
        if self.device.is_bluetooth()
            && may_disconnect(cfg, &batt, idle.as_secs())
            && let Some(mac) = self.device.mac.clone()
        {
            if dry_run {
                println!(
                    "[dry-run] {} -> would disconnect Bluetooth device {mac} after {}s idle",
                    self.device.hid_id,
                    idle.as_secs()
                );
                self.stage = PowerStage::Disconnected;
                return;
            }
            eprintln!(
                "[dscontrol] {}: idle {}s >= {}s, disconnecting Bluetooth ({mac})",
                self.device.hid_id,
                idle.as_secs(),
                cfg.disconnect_secs
            );
            self.apply_rgb(cfg, Rgb::OFF, false, verbose);
            match bluez::disconnect_bluetooth_device(&mac, self.device.host_phys.as_deref()) {
                Ok(()) => {
                    self.stage = PowerStage::Disconnected;
                    return;
                }
                Err(e) => {
                    eprintln!(
                        "[dscontrol] {}: BT disconnect failed: {e}",
                        self.device.hid_id
                    );
                }
            }
        }

        let target_rgb = if may_turn_light_off(cfg, &batt, idle.as_secs()) {
            if self.stage != PowerStage::LightOff && verbose {
                eprintln!(
                    "[dscontrol] {}: idle {}s -> Lightbar off",
                    self.device.hid_id,
                    idle.as_secs()
                );
            }
            self.stage = PowerStage::LightOff;
            Rgb::OFF
        } else {
            self.stage = PowerStage::Active;
            let active_rgb = self.desired_active_rgb(cfg, &batt);
            if should_blink(cfg, &batt) {
                let on_ms = cfg.blink_on_ms as u128;
                let period_ms = on_ms + cfg.blink_off_ms as u128;
                let phase_ms = now.duration_since(self.blink_epoch).as_millis() % period_ms;
                if phase_ms < on_ms {
                    active_rgb
                } else {
                    Rgb::OFF
                }
            } else {
                active_rgb
            }
        };

        let is_blinking = self.stage == PowerStage::Active && should_blink(cfg, &batt);
        let needs_enforce = !is_blinking
            && cfg.enforce_led_secs > 0
            && self
                .last_led_write
                .is_none_or(|t| now.duration_since(t) >= Duration::from_secs(cfg.enforce_led_secs));

        if self.applied_rgb != Some(target_rgb) || needs_enforce {
            self.apply_rgb(cfg, target_rgb, dry_run, verbose);
        }
    }

    /// Returns milliseconds until the next blink edge, if slow blink is active.
    fn next_blink_ms(&self, cfg: &Config, now: Instant) -> Option<u64> {
        if self.stage != PowerStage::Active || !should_blink(cfg, &self.device.read_battery()) {
            return None;
        }
        let on_ms = cfg.blink_on_ms as u128;
        let period_ms = on_ms + cfg.blink_off_ms as u128;
        let phase_ms = now.duration_since(self.blink_epoch).as_millis() % period_ms;
        let rem_ms = if phase_ms < on_ms {
            on_ms - phase_ms
        } else {
            period_ms - phase_ms
        };
        Some(rem_ms.clamp(10, 60_000) as u64)
    }
}

fn print_status() -> ExitCode {
    let devices = discover_ds4_devices();
    if devices.is_empty() {
        println!("No DualShock 4 controllers detected.");
        return ExitCode::SUCCESS;
    }
    for dev in devices {
        let batt = dev.read_battery();
        let led = dev.read_led_rgb();
        println!("Device: {} ({})", dev.hid_id, dev.name);
        println!(
            "  Transport: {} | Product: 0x{:04x} | FW: {}",
            if dev.is_bluetooth() {
                "Bluetooth"
            } else {
                "USB"
            },
            dev.product_id,
            dev.firmware_version.as_deref().unwrap_or("n/a")
        );
        if let Some(mac) = &dev.mac {
            println!("  MAC: {mac}");
        }
        println!("  Gamepad evdev: {}", dev.event_path.display());
        if let Some(h) = &dev.hidraw_path {
            println!("  Hidraw: {}", h.display());
        }
        println!(
            "  Battery: {}% ({})",
            batt.capacity
                .map_or_else(|| "?".to_string(), |c| c.to_string()),
            batt.status.as_deref().unwrap_or("unknown")
        );
        if let Some((global, rgb)) = led {
            println!(
                "  Lightbar sysfs: global={} rgb=({},{},{})",
                global.map_or_else(|| "?".to_string(), |g| g.to_string()),
                rgb.r,
                rgb.g,
                rgb.b
            );
        }
    }
    ExitCode::SUCCESS
}

fn apply_one_shot(cfg: &Config, fixed_rgb: Option<Rgb>, args: &CliArgs) -> ExitCode {
    let devices = discover_ds4_devices();
    if devices.is_empty() {
        eprintln!("[dscontrol] no DualShock 4 controllers detected.");
        return ExitCode::from(1);
    }
    let mut had_error = false;
    for dev in devices {
        let mut tracked = TrackedController::new(dev, args.verbose);
        let batt = tracked.device.read_battery();
        let target = fixed_rgb.unwrap_or_else(|| tracked.desired_active_rgb(cfg, &batt));
        if args.dry_run {
            println!(
                "[dry-run] {} -> set Lightbar ({},{},{})",
                tracked.device.hid_id, target.r, target.g, target.b
            );
            continue;
        }
        match set_lightbar(&tracked.device, target, cfg.allow_hidraw_led_fallback) {
            Ok(backend) => {
                let bname = match backend {
                    LedBackend::Sysfs => "sysfs",
                    LedBackend::Hidraw => "hidraw",
                };
                println!(
                    "{}: Lightbar set to ({},{},{}) via {bname}",
                    tracked.device.hid_id, target.r, target.g, target.b
                );
            }
            Err(e) => {
                eprintln!("{}: failed to set Lightbar: {e}", tracked.device.hid_id);
                had_error = true;
            }
        }
    }
    if had_error {
        ExitCode::from(1)
    } else {
        ExitCode::SUCCESS
    }
}

fn rescan_controllers(
    tracked: &mut HashMap<String, TrackedController>,
    cfg: &Config,
    args: &CliArgs,
) {
    let discovered = discover_ds4_devices();
    let active_ids: HashSet<String> = discovered.iter().map(|d| d.hid_id.clone()).collect();

    tracked.retain(|id, _| {
        let keep = active_ids.contains(id);
        if !keep && args.verbose {
            eprintln!("[dscontrol] detached {id}");
        }
        keep
    });

    for dev in discovered {
        if let Some(existing) = tracked.get_mut(&dev.hid_id) {
            existing.device = dev;
        } else {
            let mut ctrl = TrackedController::new(dev, args.verbose);
            ctrl.sync_state(cfg, Instant::now(), args.dry_run, args.verbose);
            tracked.insert(ctrl.device.hid_id.clone(), ctrl);
        }
    }
}

fn run_daemon(cfg: &Config, args: &CliArgs) -> ExitCode {
    install_signal_handlers();
    if args.verbose {
        eprintln!(
            "[dscontrol] started (nightlight={},{},{}, blink={} ({}ms/{}ms), light_off={}s, disconnect={}s, stick_dz={}, trigger_dz={})",
            cfg.nightlight_rgb.r,
            cfg.nightlight_rgb.g,
            cfg.nightlight_rgb.b,
            cfg.blink_enabled,
            cfg.blink_on_ms,
            cfg.blink_off_ms,
            cfg.light_off_secs,
            cfg.disconnect_secs,
            cfg.stick_deadzone,
            cfg.trigger_deadzone
        );
    }

    let mut tracked: HashMap<String, TrackedController> = HashMap::new();
    let rescan_interval = Duration::from_millis(cfg.rescan_interval_ms);
    let mut last_rescan = Instant::now() - rescan_interval;

    while RUNNING.load(Ordering::Relaxed) {
        let now = Instant::now();
        if now.duration_since(last_rescan) >= rescan_interval {
            rescan_controllers(&mut tracked, cfg, args);
            last_rescan = now;
        }

        let mut poll_ids: Vec<String> = Vec::new();
        let mut fds: Vec<PollFd> = Vec::new();
        for (id, ctrl) in &tracked {
            if let Some(reader) = &ctrl.reader {
                poll_ids.push(id.clone());
                fds.push(PollFd {
                    fd: reader.raw_fd(),
                    events: POLLIN,
                    revents: 0,
                });
            }
        }

        if fds.is_empty() {
            std::thread::sleep(Duration::from_millis(500));
            continue;
        }

        let rescan_rem_ms = rescan_interval
            .saturating_sub(now.duration_since(last_rescan))
            .as_millis() as u64;
        let mut timeout_ms = rescan_rem_ms.clamp(20, 1000);
        for ctrl in tracked.values() {
            if let Some(blink_ms) = ctrl.next_blink_ms(cfg, now) {
                timeout_ms = timeout_ms.min(blink_ms);
            }
        }

        if let Err(e) = poll_fds(&mut fds, timeout_ms as i32) {
            eprintln!("[dscontrol] poll error: {e}");
            break;
        }

        let event_now = Instant::now();
        let mut stale_ids = Vec::new();

        for (idx, pfd) in fds.iter().enumerate() {
            if pfd.revents == 0 {
                continue;
            }
            let id = &poll_ids[idx];
            if (pfd.revents & (POLLERR | POLLHUP)) != 0 {
                stale_ids.push(id.clone());
                continue;
            }
            if (pfd.revents & POLLIN) != 0
                && let Some(ctrl) = tracked.get_mut(id)
                && let Some(reader) = ctrl.reader.as_mut()
            {
                match reader.drain_activity(cfg.stick_deadzone, cfg.trigger_deadzone) {
                    Ok(true) => {
                        let was_off = ctrl.stage == PowerStage::LightOff;
                        ctrl.last_activity = event_now;
                        if was_off {
                            ctrl.stage = PowerStage::Active;
                            ctrl.blink_epoch = event_now;
                            if args.verbose {
                                eprintln!("[dscontrol] {id}: activity -> waking Lightbar");
                            }
                            ctrl.sync_state(cfg, event_now, args.dry_run, args.verbose);
                        }
                    }
                    Ok(false) => {}
                    Err(_) => stale_ids.push(id.clone()),
                }
            }
        }

        for id in stale_ids {
            tracked.remove(&id);
        }

        for ctrl in tracked.values_mut() {
            ctrl.sync_state(cfg, event_now, args.dry_run, args.verbose);
        }
    }

    if args.verbose {
        eprintln!("[dscontrol] shutting down");
    }
    ExitCode::SUCCESS
}

fn main() -> ExitCode {
    let args = match parse_cli_args(env::args()) {
        Ok(a) => a,
        Err(e) => {
            eprintln!("error: {e}");
            return ExitCode::from(2);
        }
    };

    if args.action == Action::PrintHelp {
        println!("{}", help_text());
        return ExitCode::SUCCESS;
    }

    let cfg = match Config::load(args.config_path.as_deref()) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("error: {e}");
            return ExitCode::from(2);
        }
    };

    match args.action {
        Action::PrintHelp => ExitCode::SUCCESS,
        Action::PrintStatus => print_status(),
        Action::ApplyOnce => apply_one_shot(&cfg, None, &args),
        Action::SetLed(rgb) => apply_one_shot(&cfg, Some(rgb), &args),
        Action::RunDaemon => run_daemon(&cfg, &args),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn batt(status: &str) -> BatteryInfo {
        BatteryInfo {
            capacity: Some(50),
            status: Some(status.to_string()),
        }
    }

    #[test]
    fn blink_only_while_discharging() {
        let cfg = Config::default();
        assert!(should_blink(&cfg, &batt("Discharging")));
        assert!(!should_blink(&cfg, &batt("Charging")));
        assert!(!should_blink(&cfg, &batt("Full")));
        assert!(!should_blink(&cfg, &batt("Unknown")));
        let no_blink = Config {
            blink_enabled: false,
            ..Default::default()
        };
        assert!(!should_blink(&no_blink, &batt("Discharging")));
    }

    #[test]
    fn charging_state_flags() {
        assert!(is_charging(&batt("Charging")));
        assert!(is_charging(&batt("Full")));
        assert!(!is_charging(&batt("Discharging")));
        assert!(is_discharging(&batt("Discharging")));
        assert!(!is_discharging(&batt("Charging")));
    }

    #[test]
    fn idle_power_saving_skipped_while_charging() {
        let cfg = Config::default();
        let charging = batt("Charging");
        let discharging = batt("Discharging");
        let long_idle = 10_000;
        assert!(may_turn_light_off(&cfg, &discharging, long_idle));
        assert!(may_disconnect(&cfg, &discharging, long_idle));
        assert!(!may_turn_light_off(&cfg, &charging, long_idle));
        assert!(!may_disconnect(&cfg, &charging, long_idle));
    }
}
