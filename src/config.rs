use std::env;
use std::fs;
use std::path::{Path, PathBuf};

/// RGB color triplet for the DualShock 4 Lightbar (0..=255 per channel).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rgb {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

impl Rgb {
    pub const OFF: Self = Self { r: 0, g: 0, b: 0 };

    pub const fn new(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b }
    }

    pub fn is_off(self) -> bool {
        self.r == 0 && self.g == 0 && self.b == 0
    }
}

/// Runtime configuration for the passive DS4 energy-saver daemon.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    /// Dim nightlight color used while the controller is active.
    pub nightlight_rgb: Rgb,
    /// Dim color used when battery is discharging at or below `low_battery_pct`.
    pub low_battery_rgb: Rgb,
    /// Optional dim color used while charging (None = keep nightlight_rgb).
    pub charging_rgb: Option<Rgb>,
    /// Battery percentage threshold triggering low-battery color.
    pub low_battery_pct: u8,
    /// Idle seconds before turning the Lightbar completely off (0 = never turn off).
    pub light_off_secs: u64,
    /// Idle seconds before disconnecting Bluetooth (0 = never auto-disconnect).
    pub disconnect_secs: u64,
    /// Deadzone radius around center (128) for analog sticks (0..=127).
    pub stick_deadzone: i32,
    /// Minimum trigger depression (0..=255) counted as user activity.
    pub trigger_deadzone: i32,
    /// Sysfs rescan and battery check interval in milliseconds.
    pub rescan_interval_ms: u64,
    /// Fallback to `/dev/hidraw*` LED output report when sysfs LEDs are read-only.
    pub allow_hidraw_led_fallback: bool,
    /// Re-apply target LED color periodically if external tools alter it (0 = disabled).
    pub enforce_led_secs: u64,
    /// Enable slow blinking mode while the controller is active.
    pub blink_enabled: bool,
    /// Duration (ms) the Lightbar stays lit during each slow blink pulse.
    pub blink_on_ms: u64,
    /// Duration (ms) the Lightbar stays off between blinks (long light-off).
    pub blink_off_ms: u64,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            nightlight_rgb: Rgb::new(0, 0, 6),
            low_battery_rgb: Rgb::new(10, 0, 0),
            charging_rgb: Some(Rgb::new(0, 6, 0)),
            low_battery_pct: 15,
            light_off_secs: 300,
            disconnect_secs: 900,
            stick_deadzone: 14,
            trigger_deadzone: 8,
            rescan_interval_ms: 2000,
            allow_hidraw_led_fallback: true,
            enforce_led_secs: 30,
            blink_enabled: true,
            blink_on_ms: 600,
            blink_off_ms: 5000,
        }
    }
}

/// Parsed CLI invocation options.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    RunDaemon,
    PrintStatus,
    ApplyOnce,
    SetLed(Rgb),
    PrintHelp,
}

#[derive(Debug, Clone)]
pub struct CliArgs {
    pub action: Action,
    pub config_path: Option<PathBuf>,
    pub verbose: bool,
    pub dry_run: bool,
}

/// Returns the default user config path (`$XDG_CONFIG_HOME/dscontrol/config.conf`).
pub fn default_config_path() -> Option<PathBuf> {
    if let Ok(xdg) = env::var("XDG_CONFIG_HOME")
        && !xdg.is_empty()
    {
        return Some(PathBuf::from(xdg).join("dscontrol/config.conf"));
    }
    env::var("HOME")
        .ok()
        .filter(|h| !h.is_empty())
        .map(|h| PathBuf::from(h).join(".config/dscontrol/config.conf"))
}

pub fn parse_rgb(raw: &str) -> Result<Rgb, String> {
    let parts: Vec<&str> = raw.split(',').map(str::trim).collect();
    if parts.len() != 3 {
        return Err(format!("invalid RGB '{raw}', expected R,G,B"));
    }
    let r = parts[0]
        .parse::<u8>()
        .map_err(|e| format!("invalid red channel '{}': {e}", parts[0]))?;
    let g = parts[1]
        .parse::<u8>()
        .map_err(|e| format!("invalid green channel '{}': {e}", parts[1]))?;
    let b = parts[2]
        .parse::<u8>()
        .map_err(|e| format!("invalid blue channel '{}': {e}", parts[2]))?;
    Ok(Rgb::new(r, g, b))
}

fn parse_bool(raw: &str) -> Result<bool, String> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "true" | "1" | "yes" | "on" => Ok(true),
        "false" | "0" | "no" | "off" => Ok(false),
        _ => Err(format!("invalid boolean '{raw}'")),
    }
}

impl Config {
    /// Parses a `key = value` configuration string on top of default values.
    pub fn from_str_with_defaults(content: &str) -> Result<Self, String> {
        let mut cfg = Self::default();
        for (idx, raw_line) in content.lines().enumerate() {
            let line = raw_line.split('#').next().unwrap_or("").trim();
            if line.is_empty() {
                continue;
            }
            let Some((key, val)) = line.split_once('=') else {
                return Err(format!("line {}: expected key = value", idx + 1));
            };
            let key = key.trim();
            let val = val.trim();
            match key {
                "nightlight_rgb" => cfg.nightlight_rgb = parse_rgb(val)?,
                "low_battery_rgb" => cfg.low_battery_rgb = parse_rgb(val)?,
                "charging_rgb" => {
                    cfg.charging_rgb = if val.eq_ignore_ascii_case("none") {
                        None
                    } else {
                        Some(parse_rgb(val)?)
                    };
                }
                "low_battery_pct" => {
                    cfg.low_battery_pct = val
                        .parse::<u8>()
                        .map_err(|e| format!("line {}: {e}", idx + 1))?;
                }
                "light_off_secs" => {
                    cfg.light_off_secs = val
                        .parse::<u64>()
                        .map_err(|e| format!("line {}: {e}", idx + 1))?;
                }
                "disconnect_secs" => {
                    cfg.disconnect_secs = val
                        .parse::<u64>()
                        .map_err(|e| format!("line {}: {e}", idx + 1))?;
                }
                "stick_deadzone" => {
                    let dz = val
                        .parse::<i32>()
                        .map_err(|e| format!("line {}: {e}", idx + 1))?;
                    cfg.stick_deadzone = dz.clamp(0, 127);
                }
                "trigger_deadzone" => {
                    let dz = val
                        .parse::<i32>()
                        .map_err(|e| format!("line {}: {e}", idx + 1))?;
                    cfg.trigger_deadzone = dz.clamp(0, 255);
                }
                "rescan_interval_ms" => {
                    cfg.rescan_interval_ms = val
                        .parse::<u64>()
                        .map_err(|e| format!("line {}: {e}", idx + 1))?
                        .max(250);
                }
                "allow_hidraw_led_fallback" => {
                    cfg.allow_hidraw_led_fallback = parse_bool(val)?;
                }
                "enforce_led_secs" => {
                    cfg.enforce_led_secs = val
                        .parse::<u64>()
                        .map_err(|e| format!("line {}: {e}", idx + 1))?;
                }
                "blink_enabled" => {
                    cfg.blink_enabled = parse_bool(val)?;
                }
                "blink_on_ms" => {
                    cfg.blink_on_ms = val
                        .parse::<u64>()
                        .map_err(|e| format!("line {}: {e}", idx + 1))?
                        .max(50);
                }
                "blink_off_ms" => {
                    cfg.blink_off_ms = val
                        .parse::<u64>()
                        .map_err(|e| format!("line {}: {e}", idx + 1))?;
                }
                other => return Err(format!("line {}: unknown key '{other}'", idx + 1)),
            }
        }
        Ok(cfg)
    }

    pub fn load(path: Option<&Path>) -> Result<Self, String> {
        if let Some(p) = path {
            let raw = fs::read_to_string(p)
                .map_err(|e| format!("failed to read config '{}': {e}", p.display()))?;
            return Self::from_str_with_defaults(&raw);
        }
        if let Some(p) = default_config_path()
            && p.exists()
        {
            let raw = fs::read_to_string(&p)
                .map_err(|e| format!("failed to read config '{}': {e}", p.display()))?;
            return Self::from_str_with_defaults(&raw);
        }
        let sys_cfg = Path::new("/etc/dscontrol/config.conf");
        if sys_cfg.exists() {
            let raw = fs::read_to_string(sys_cfg)
                .map_err(|e| format!("failed to read config '{}': {e}", sys_cfg.display()))?;
            return Self::from_str_with_defaults(&raw);
        }
        Ok(Self::default())
    }
}

pub fn parse_cli_args<I>(args: I) -> Result<CliArgs, String>
where
    I: IntoIterator<Item = String>,
{
    let mut action = Action::RunDaemon;
    let mut config_path = None;
    let mut verbose = false;
    let mut dry_run = false;

    let mut it = args.into_iter().skip(1);
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "-h" | "--help" => action = Action::PrintHelp,
            "--status" => action = Action::PrintStatus,
            "--once" => action = Action::ApplyOnce,
            "--verbose" | "-v" => verbose = true,
            "--dry-run" => dry_run = true,
            "--config" => {
                let p = it
                    .next()
                    .ok_or_else(|| "--config requires a path".to_string())?;
                config_path = Some(PathBuf::from(p));
            }
            "--set-led" => {
                let rgb = it
                    .next()
                    .ok_or_else(|| "--set-led requires R,G,B".to_string())?;
                action = Action::SetLed(parse_rgb(&rgb)?);
            }
            other => return Err(format!("unknown argument '{other}' (try --help)")),
        }
    }

    Ok(CliArgs {
        action,
        config_path,
        verbose,
        dry_run,
    })
}

pub fn help_text() -> &'static str {
    "dscontrol - Zero-latency passive DualShock 4 energy-saver daemon

USAGE:
  dscontrol [OPTIONS]

OPTIONS:
  --status              Show detected DualShock 4 controllers, battery, LED, and BT link state
  --once                Apply nightlight LED state immediately and exit
  --set-led R,G,B       Set Lightbar RGB (0..255 per channel, e.g. 0,0,2 or 0,0,0) and exit
  --config PATH         Path to config.conf (default: ~/.config/dscontrol/config.conf)
  --dry-run             Log actions without modifying LEDs or disconnecting Bluetooth
  -v, --verbose         Enable detailed activity and state-transition logs
  -h, --help            Print this help message"
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_custom_config() {
        let raw = r#"
            # Nightlight configuration
            nightlight_rgb = 0, 0, 1
            low_battery_rgb = 4, 1, 0
            charging_rgb = none
            low_battery_pct = 20
            light_off_secs = 420
            disconnect_secs = 1200
            stick_deadzone = 16
            trigger_deadzone = 10
            allow_hidraw_led_fallback = false
            enforce_led_secs = 0
            blink_enabled = true
            blink_on_ms = 200
            blink_off_ms = 6000
        "#;
        let cfg = Config::from_str_with_defaults(raw).expect("valid config");
        assert_eq!(cfg.nightlight_rgb, Rgb::new(0, 0, 1));
        assert_eq!(cfg.low_battery_rgb, Rgb::new(4, 1, 0));
        assert_eq!(cfg.charging_rgb, None);
        assert_eq!(cfg.low_battery_pct, 20);
        assert_eq!(cfg.light_off_secs, 420);
        assert_eq!(cfg.disconnect_secs, 1200);
        assert_eq!(cfg.stick_deadzone, 16);
        assert_eq!(cfg.trigger_deadzone, 10);
        assert!(!cfg.allow_hidraw_led_fallback);
        assert_eq!(cfg.enforce_led_secs, 0);
        assert!(cfg.blink_enabled);
        assert_eq!(cfg.blink_on_ms, 200);
        assert_eq!(cfg.blink_off_ms, 6000);
    }

    #[test]
    fn reject_invalid_rgb() {
        assert!(parse_rgb("0,0").is_err());
        assert!(parse_rgb("0,0,256").is_err());
    }
}
