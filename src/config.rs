use serde::Deserialize;
use std::env;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

const DEFAULT_CONFIG_TOML: &str = "\
snooze_minutes = 15

[cpu]
enabled = true
critical_temp_c = 85.0

[gpu]
enabled = true
critical_temp_c = 85.0

[ssd]
enabled = true
critical_temp_c = 70.0
";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeviceKind {
    Cpu,
    Gpu,
    Ssd,
}

impl DeviceKind {
    pub const ALL: [DeviceKind; 3] = [DeviceKind::Cpu, DeviceKind::Gpu, DeviceKind::Ssd];

    pub fn display_name(self) -> &'static str {
        match self {
            DeviceKind::Cpu => "CPU",
            DeviceKind::Gpu => "GPU",
            DeviceKind::Ssd => "SSD",
        }
    }
}

fn default_enabled() -> bool {
    true
}

fn default_snooze_minutes() -> u64 {
    15
}

#[derive(Debug, Clone, Deserialize, PartialEq)]
pub struct DeviceConfig {
    #[serde(default = "default_enabled")]
    pub enabled: bool,
    pub critical_temp_c: f32,
}

#[derive(Debug, Clone, Deserialize, PartialEq)]
pub struct AppConfig {
    #[serde(default = "default_snooze_minutes")]
    pub snooze_minutes: u64,
    pub cpu: DeviceConfig,
    pub gpu: DeviceConfig,
    pub ssd: DeviceConfig,
}

impl AppConfig {
    pub fn for_device(&self, kind: DeviceKind) -> &DeviceConfig {
        match kind {
            DeviceKind::Cpu => &self.cpu,
            DeviceKind::Gpu => &self.gpu,
            DeviceKind::Ssd => &self.ssd,
        }
    }
}

pub fn default_config_path() -> PathBuf {
    let base = if let Some(xdg) = env::var_os("XDG_CONFIG_HOME").filter(|v| !v.is_empty()) {
        PathBuf::from(xdg)
    } else {
        let home = env::var_os("HOME").unwrap_or_else(|| ".".into());
        PathBuf::from(home).join(".config")
    };
    base.join("device-overheating-warning").join("config.toml")
}

pub fn ensure_default_config(path: &Path) -> io::Result<()> {
    if !path.exists() {
        if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
            fs::create_dir_all(parent)?;
        }
        fs::write(path, DEFAULT_CONFIG_TOML)?;
    }
    Ok(())
}

pub fn load_config(path: &Path) -> Result<AppConfig, String> {
    let raw = fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    parse_config(&raw).map_err(|e| format!("{}: {e}", path.display()))
}

pub fn parse_config(raw: &str) -> Result<AppConfig, String> {
    let cfg: AppConfig = toml::from_str(raw).map_err(|e| e.to_string())?;
    for kind in DeviceKind::ALL {
        let dev = cfg.for_device(kind);
        if !dev.critical_temp_c.is_finite() || dev.critical_temp_c <= 0.0 {
            return Err(format!(
                "{}.critical_temp_c must be a finite positive number, got {}",
                kind.display_name().to_ascii_lowercase(),
                dev.critical_temp_c
            ));
        }
    }
    Ok(cfg)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn unique_temp_path(label: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        env::temp_dir()
            .join(format!("dow-test-{label}-{}-{nanos}", std::process::id()))
            .join("config.toml")
    }

    #[test]
    fn creates_default_config_without_overwriting() {
        let path = unique_temp_path("defaults");
        ensure_default_config(&path).unwrap();

        let created = load_config(&path).unwrap();
        assert_eq!(created.cpu.critical_temp_c, 85.0);
        assert_eq!(created.gpu.critical_temp_c, 85.0);
        assert_eq!(created.ssd.critical_temp_c, 70.0);

        let custom = "[cpu]\nenabled = false\ncritical_temp_c = 77.5\n\n[gpu]\ncritical_temp_c = 80.0\n\n[ssd]\ncritical_temp_c = 65.0\n";
        fs::write(&path, custom).unwrap();
        ensure_default_config(&path).unwrap();

        assert_eq!(fs::read_to_string(&path).unwrap(), custom);
        let loaded = load_config(&path).unwrap();
        assert_eq!(
            loaded.cpu,
            DeviceConfig {
                enabled: false,
                critical_temp_c: 77.5,
            }
        );
        assert!(loaded.gpu.enabled);
        assert_eq!(loaded.ssd.critical_temp_c, 65.0);

        if let Some(dir) = path.parent() {
            let _ = fs::remove_dir_all(dir);
        }
    }

    #[test]
    fn parses_valid_and_defaults_enabled() {
        let raw = "\
[cpu]
critical_temp_c = 82.5

[gpu]
enabled = false
critical_temp_c = 88.0

[ssd]
critical_temp_c = 68.0
";
        let cfg = parse_config(raw).unwrap();
        assert_eq!(cfg.snooze_minutes, 15);
        assert!(cfg.cpu.enabled);
        assert_eq!(cfg.cpu.critical_temp_c, 82.5);
        assert!(!cfg.gpu.enabled);
        assert!(cfg.ssd.enabled);

        let with_snooze = format!("snooze_minutes = 30\n{raw}");
        assert_eq!(parse_config(&with_snooze).unwrap().snooze_minutes, 30);
    }

    #[test]
    fn rejects_invalid_thresholds_and_missing_sections() {
        assert!(parse_config("[cpu]\ncritical_temp_c = 85.0\n").is_err());
        assert!(parse_config(
            "[cpu]\ncritical_temp_c = 0.0\n[gpu]\ncritical_temp_c = 85.0\n[ssd]\ncritical_temp_c = 70.0\n"
        )
        .is_err());
        assert!(parse_config(
            "[cpu]\ncritical_temp_c = 85.0\n[gpu]\ncritical_temp_c = -10.0\n[ssd]\ncritical_temp_c = 70.0\n"
        )
        .is_err());
        assert!(parse_config(
            "[cpu]\ncritical_temp_c = 85.0\n[gpu]\ncritical_temp_c = 85.0\n[ssd]\ncritical_temp_c = nan\n"
        )
        .is_err());
        assert!(parse_config(
            "[cpu]\ncritical_temp_c = inf\n[gpu]\ncritical_temp_c = 85.0\n[ssd]\ncritical_temp_c = 70.0\n"
        )
        .is_err());
    }
}
