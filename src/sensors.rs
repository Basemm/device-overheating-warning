use crate::config::{AppConfig, DeviceKind};
use crate::overlay::OverheatAlert;
use std::fs;
use std::path::Path;
use std::process::Command;

pub fn read_temp(kind: DeviceKind) -> Option<f32> {
    match kind {
        DeviceKind::Cpu => read_cpu_temp(),
        DeviceKind::Gpu => read_gpu_temp(),
        DeviceKind::Ssd => read_ssd_temp(),
    }
}

pub fn read_cpu_temp() -> Option<f32> {
    max_hwmon_temp(&["coretemp", "k10temp", "zenpower", "cpu_thermal"])
        .or_else(|| read_thermal_zone_temp(|t| t == "x86_pkg_temp"))
}

pub fn read_gpu_temp() -> Option<f32> {
    read_nvidia_smi_temp()
        .or_else(|| max_hwmon_temp(&["amdgpu", "radeon", "nouveau", "xe", "i915"]))
        .or_else(|| read_thermal_zone_temp(|t| {
            let lower = t.to_ascii_lowercase();
            lower == "tvga" || lower.contains("gpu")
        }))
}

pub fn read_ssd_temp() -> Option<f32> {
    let entries = fs::read_dir("/sys/class/hwmon").ok()?;
    let mut best: Option<f32> = None;

    for entry in entries.flatten() {
        let dir = entry.path();
        let name = read_trimmed(&dir.join("name")).unwrap_or_default();
        if name != "nvme" && name != "drivetemp" {
            continue;
        }
        if let Some(temp) = read_ssd_hwmon_temp(&dir) {
            best = Some(best.map_or(temp, |cur| cur.max(temp)));
        }
    }
    best
}

pub const COOLDOWN_HYSTERESIS_C: f32 = 3.0;

#[derive(Default)]
pub struct OverheatTracker {
    latched: [Option<f32>; 3],
}

impl OverheatTracker {
    pub fn evaluate(
        &mut self,
        config: &AppConfig,
        readings: &[(DeviceKind, Option<f32>)],
    ) -> Vec<OverheatAlert> {
        let mut alerts = Vec::new();
        for (idx, &kind) in DeviceKind::ALL.iter().enumerate() {
            let cfg = config.for_device(kind);
            if !cfg.enabled {
                self.latched[idx] = None;
                continue;
            }
            let reading = readings
                .iter()
                .find(|(k, _)| *k == kind)
                .and_then(|(_, t)| *t);

            match (self.latched[idx], reading) {
                (_, Some(temp)) if temp >= cfg.critical_temp_c => {
                    self.latched[idx] = Some(temp);
                }
                (Some(_), Some(temp)) if temp <= cfg.critical_temp_c - COOLDOWN_HYSTERESIS_C => {
                    self.latched[idx] = None;
                }
                (Some(_), Some(temp)) => {
                    self.latched[idx] = Some(temp);
                }
                (Some(_), None) => {}
                (None, _) => {}
            }

            if let Some(temp_c) = self.latched[idx] {
                alerts.push(OverheatAlert {
                    device: kind.display_name(),
                    temp_c,
                    target_c: cfg.critical_temp_c,
                });
            }
        }
        alerts
    }
}

pub fn evaluate_overheating(
    config: &AppConfig,
    readings: &[(DeviceKind, Option<f32>)],
) -> Vec<OverheatAlert> {
    OverheatTracker::default().evaluate(config, readings)
}

pub fn parse_millidegrees(raw: &str) -> Option<f32> {
    let value: f32 = raw.trim().parse().ok()?;
    let celsius = value / 1000.0;
    celsius.is_finite().then_some(celsius)
}

pub fn parse_nvidia_smi_output(raw: &str) -> Option<f32> {
    raw.lines()
        .filter_map(|line| line.trim().parse::<f32>().ok())
        .filter(|v| v.is_finite())
        .reduce(f32::max)
}

fn read_nvidia_smi_temp() -> Option<f32> {
    let output = Command::new("nvidia-smi")
        .args(["--query-gpu=temperature.gpu", "--format=csv,noheader,nounits"])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    parse_nvidia_smi_output(&stdout)
}

fn max_hwmon_temp(names: &[&str]) -> Option<f32> {
    let entries = fs::read_dir("/sys/class/hwmon").ok()?;
    let mut best: Option<f32> = None;

    for entry in entries.flatten() {
        let dir = entry.path();
        let name = read_trimmed(&dir.join("name")).unwrap_or_default();
        if !names.contains(&name.as_str()) {
            continue;
        }
        if let Some(temp) = max_temp_inputs(&dir) {
            best = Some(best.map_or(temp, |cur| cur.max(temp)));
        }
    }
    best
}

fn read_ssd_hwmon_temp(dir: &Path) -> Option<f32> {
    if let Ok(entries) = fs::read_dir(dir) {
        for entry in entries.flatten() {
            let file_name = entry.file_name();
            let file_str = file_name.to_string_lossy();
            if let Some(prefix) = file_str.strip_suffix("_label") {
                if prefix.starts_with("temp")
                    && read_trimmed(&entry.path()).as_deref() == Some("Composite")
                {
                    if let Some(raw) = read_trimmed(&dir.join(format!("{prefix}_input"))) {
                        if let Some(temp) = parse_millidegrees(&raw) {
                            return Some(temp);
                        }
                    }
                }
            }
        }
    }
    read_trimmed(&dir.join("temp1_input"))
        .and_then(|s| parse_millidegrees(&s))
        .or_else(|| max_temp_inputs(dir))
}

fn max_temp_inputs(dir: &Path) -> Option<f32> {
    let entries = fs::read_dir(dir).ok()?;
    let mut best: Option<f32> = None;
    for entry in entries.flatten() {
        let file_name = entry.file_name();
        let file_str = file_name.to_string_lossy();
        if file_str.starts_with("temp") && file_str.ends_with("_input") {
            if let Some(temp) = read_trimmed(&entry.path()).and_then(|s| parse_millidegrees(&s)) {
                best = Some(best.map_or(temp, |cur| cur.max(temp)));
            }
        }
    }
    best
}

fn read_thermal_zone_temp(matches: impl Fn(&str) -> bool) -> Option<f32> {
    let entries = fs::read_dir("/sys/class/thermal").ok()?;
    let mut best: Option<f32> = None;

    for entry in entries.flatten() {
        let dir = entry.path();
        let Some(zone_type) = read_trimmed(&dir.join("type")) else {
            continue;
        };
        if !matches(&zone_type) {
            continue;
        }
        if let Some(temp) = read_trimmed(&dir.join("temp")).and_then(|s| parse_millidegrees(&s)) {
            best = Some(best.map_or(temp, |cur| cur.max(temp)));
        }
    }
    best
}

fn read_trimmed(path: &Path) -> Option<String> {
    fs::read_to_string(path).ok().map(|s| s.trim().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_millidegrees_and_nvidia_smi() {
        assert_eq!(parse_millidegrees("73000\n"), Some(73.0));
        assert_eq!(parse_millidegrees("36850"), Some(36.85));
        assert_eq!(parse_millidegrees("bad"), None);

        assert_eq!(parse_nvidia_smi_output("62\n71\n"), Some(71.0));
        assert_eq!(parse_nvidia_smi_output("N/A\n"), None);
        assert_eq!(parse_nvidia_smi_output(""), None);
    }

    #[test]
    fn evaluates_overheating_thresholds() {
        use crate::config::DeviceConfig;
        let config = AppConfig {
            snooze_minutes: 15,
            cpu: DeviceConfig {
                enabled: true,
                critical_temp_c: 85.0,
            },
            gpu: DeviceConfig {
                enabled: false,
                critical_temp_c: 60.0,
            },
            ssd: DeviceConfig {
                enabled: true,
                critical_temp_c: 70.0,
            },
        };
        let readings = [
            (DeviceKind::Cpu, Some(85.0)),
            (DeviceKind::Gpu, Some(95.0)),
            (DeviceKind::Ssd, Some(69.9)),
        ];
        let alerts = evaluate_overheating(&config, &readings);
        assert_eq!(alerts.len(), 1);
        assert_eq!(alerts[0].device, "CPU");
        assert_eq!(alerts[0].temp_c, 85.0);

        let missing = [
            (DeviceKind::Cpu, None),
            (DeviceKind::Gpu, Some(95.0)),
            (DeviceKind::Ssd, None),
        ];
        assert!(evaluate_overheating(&config, &missing).is_empty());
    }

    #[test]
    fn tracker_latches_until_cooled_down() {
        use crate::config::DeviceConfig;
        let mut config = AppConfig {
            snooze_minutes: 15,
            cpu: DeviceConfig {
                enabled: true,
                critical_temp_c: 85.0,
            },
            gpu: DeviceConfig {
                enabled: true,
                critical_temp_c: 85.0,
            },
            ssd: DeviceConfig {
                enabled: true,
                critical_temp_c: 70.0,
            },
        };
        let mut tracker = OverheatTracker::default();

        // Trigger at threshold
        let alerts = tracker.evaluate(&config, &[(DeviceKind::Cpu, Some(85.0))]);
        assert_eq!(alerts.len(), 1);
        assert_eq!(alerts[0].temp_c, 85.0);

        // Stays latched slightly below limit with live temp
        let alerts = tracker.evaluate(&config, &[(DeviceKind::Cpu, Some(84.9))]);
        assert_eq!(alerts.len(), 1);
        assert_eq!(alerts[0].temp_c, 84.9);

        let alerts = tracker.evaluate(&config, &[(DeviceKind::Cpu, Some(82.5))]);
        assert_eq!(alerts.len(), 1);
        assert_eq!(alerts[0].temp_c, 82.5);

        // Stays latched on transient missing reading
        let alerts = tracker.evaluate(&config, &[(DeviceKind::Cpu, None)]);
        assert_eq!(alerts.len(), 1);
        assert_eq!(alerts[0].temp_c, 82.5);

        // Clears once cooled by hysteresis margin (85.0 - 3.0 = 82.0)
        let alerts = tracker.evaluate(&config, &[(DeviceKind::Cpu, Some(82.0))]);
        assert!(alerts.is_empty());

        // Clears immediately when disabled
        let alerts = tracker.evaluate(&config, &[(DeviceKind::Cpu, Some(90.0))]);
        assert_eq!(alerts.len(), 1);
        config.cpu.enabled = false;
        let alerts = tracker.evaluate(&config, &[(DeviceKind::Cpu, Some(90.0))]);
        assert!(alerts.is_empty());
    }
}
