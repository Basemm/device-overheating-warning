use crate::config::{AppConfig, DeviceKind};
use ksni::blocking::{Handle, TrayMethods};
use ksni::{Category, Icon, MenuItem, Status, ToolTip, Tray};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

pub struct TrayState {
    pub readings: [(DeviceKind, Option<f32>); 3],
    pub config: Option<AppConfig>,
    pub overheating: bool,
    pub quit: Arc<AtomicBool>,
}

impl TrayState {
    pub fn new(quit: Arc<AtomicBool>) -> Self {
        Self {
            readings: [
                (DeviceKind::Cpu, None),
                (DeviceKind::Gpu, None),
                (DeviceKind::Ssd, None),
            ],
            config: None,
            overheating: false,
            quit,
        }
    }

    fn temp_for(&self, kind: DeviceKind) -> Option<f32> {
        self.readings
            .iter()
            .find(|(k, _)| *k == kind)
            .and_then(|(_, t)| *t)
    }
}

impl Tray for TrayState {
    const MENU_ON_ACTIVATE: bool = true;

    fn id(&self) -> String {
        "device-overheating-warning".into()
    }

    fn category(&self) -> Category {
        Category::Hardware
    }

    fn title(&self) -> String {
        "Device Overheating Warning".into()
    }

    fn status(&self) -> Status {
        if self.overheating {
            Status::NeedsAttention
        } else {
            Status::Active
        }
    }

    fn icon_pixmap(&self) -> Vec<Icon> {
        vec![build_thermometer_icon(self.overheating)]
    }

    fn attention_icon_pixmap(&self) -> Vec<Icon> {
        vec![build_thermometer_icon(true)]
    }

    fn tool_tip(&self) -> ToolTip {
        let title = if self.overheating {
            "OVERHEATING WARNING"
        } else {
            "Device Temperatures"
        };
        let parts: Vec<String> = DeviceKind::ALL
            .iter()
            .map(|&kind| {
                let val = self
                    .temp_for(kind)
                    .map(|t| format!("{t:.1} °C"))
                    .unwrap_or_else(|| "--".into());
                format!("{} {val}", kind.display_name())
            })
            .collect();
        ToolTip {
            title: title.into(),
            description: parts.join(" | "),
            ..Default::default()
        }
    }

    fn menu(&self) -> Vec<MenuItem<Self>> {
        use ksni::menu::StandardItem;

        let mut items: Vec<MenuItem<Self>> = DeviceKind::ALL
            .iter()
            .map(|&kind| {
                let label = format_device_row(kind, self.temp_for(kind), self.config.as_ref());
                StandardItem {
                    label,
                    ..Default::default()
                }
                .into()
            })
            .collect();

        items.push(MenuItem::Separator);
        items.push(
            StandardItem {
                label: "Quit".into(),
                icon_name: "application-exit".into(),
                activate: Box::new(|this: &mut Self, _| {
                    this.quit.store(true, Ordering::Relaxed);
                }),
                ..Default::default()
            }
            .into(),
        );
        items
    }
}

pub fn spawn_tray(quit: Arc<AtomicBool>) -> Result<Handle<TrayState>, String> {
    TrayState::new(quit)
        .assume_sni_available(true)
        .spawn()
        .map_err(|e| e.to_string())
}

pub fn format_device_row(kind: DeviceKind, temp: Option<f32>, config: Option<&AppConfig>) -> String {
    let name = kind.display_name();
    let temp_str = match temp {
        Some(t) => format!("{t:.1} °C"),
        None => "unavailable".into(),
    };
    let Some(cfg) = config.map(|c| c.for_device(kind)) else {
        return format!("{name}:  {temp_str}");
    };
    if !cfg.enabled {
        return format!("{name}:  {temp_str}  (disabled)");
    }
    if let Some(t) = temp {
        if t >= cfg.critical_temp_c {
            return format!(
                "{name}:  {temp_str}  [OVERHEATING > {:.1} °C]",
                cfg.critical_temp_c
            );
        }
    }
    format!("{name}:  {temp_str}  (limit {:.1} °C)", cfg.critical_temp_c)
}

pub fn build_thermometer_icon(overheating: bool) -> Icon {
    const SIZE: i32 = 24;
    let mut data = vec![0u8; (SIZE * SIZE * 4) as usize];

    let border: [u8; 4] = if overheating {
        [0xFF, 0x45, 0x0A, 0x0A]
    } else {
        [0xFF, 0x1F, 0x29, 0x37]
    };
    let body: [u8; 4] = [0xFF, 0xF8, 0xFA, 0xFC];
    let mercury: [u8; 4] = if overheating {
        [0xFF, 0xEF, 0x44, 0x44]
    } else {
        [0xFF, 0x38, 0xBD, 0xF8]
    };
    let mercury_top_y = if overheating { 5.0_f32 } else { 10.5_f32 };

    let cx = 11.5_f32;
    let bulb_cy = 17.5_f32;
    let stem_top = 4.5_f32;

    for y in 0..SIZE {
        for x in 0..SIZE {
            let px = x as f32;
            let py = y as f32;

            let stem_y = py.clamp(stem_top, bulb_cy);
            let stem_dist = ((px - cx).powi(2) + (py - stem_y).powi(2)).sqrt();
            let bulb_dist = ((px - cx).powi(2) + (py - bulb_cy).powi(2)).sqrt();

            let in_mercury = bulb_dist <= 2.9
                || (py >= mercury_top_y && py <= bulb_cy && (px - cx).abs() <= 1.25);
            let in_body = bulb_dist <= 4.0 || stem_dist <= 2.0;
            let in_border = bulb_dist <= 5.3 || stem_dist <= 3.3;

            let color = if in_mercury {
                Some(mercury)
            } else if in_body {
                Some(body)
            } else if in_border {
                Some(border)
            } else {
                None
            };

            if let Some(argb) = color {
                let idx = ((y * SIZE + x) * 4) as usize;
                data[idx..idx + 4].copy_from_slice(&argb);
            }
        }
    }

    Icon {
        width: SIZE,
        height: SIZE,
        data,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::DeviceConfig;

    fn sample_config() -> AppConfig {
        AppConfig {
            snooze_minutes: 15,
            cpu: DeviceConfig {
                enabled: true,
                critical_temp_c: 85.0,
            },
            gpu: DeviceConfig {
                enabled: false,
                critical_temp_c: 80.0,
            },
            ssd: DeviceConfig {
                enabled: true,
                critical_temp_c: 70.0,
            },
        }
    }

    #[test]
    fn formats_device_rows_for_all_states() {
        let cfg = sample_config();
        assert_eq!(
            format_device_row(DeviceKind::Cpu, Some(65.0), Some(&cfg)),
            "CPU:  65.0 °C  (limit 85.0 °C)"
        );
        assert_eq!(
            format_device_row(DeviceKind::Cpu, Some(89.2), Some(&cfg)),
            "CPU:  89.2 °C  [OVERHEATING > 85.0 °C]"
        );
        assert_eq!(
            format_device_row(DeviceKind::Gpu, Some(58.0), Some(&cfg)),
            "GPU:  58.0 °C  (disabled)"
        );
        assert_eq!(
            format_device_row(DeviceKind::Ssd, None, Some(&cfg)),
            "SSD:  unavailable  (limit 70.0 °C)"
        );
        assert_eq!(
            format_device_row(DeviceKind::Cpu, Some(65.0), None),
            "CPU:  65.0 °C"
        );
    }

    #[test]
    fn builds_valid_thermometer_icons() {
        let normal = build_thermometer_icon(false);
        let hot = build_thermometer_icon(true);

        assert_eq!(normal.width, 24);
        assert_eq!(normal.height, 24);
        assert_eq!(normal.data.len(), 24 * 24 * 4);
        assert_eq!(hot.data.len(), 24 * 24 * 4);
        assert!(normal.data.chunks_exact(4).any(|px| px[0] == 0xFF));
        assert_ne!(normal.data, hot.data);
    }
}
