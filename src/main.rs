mod config;
mod overlay;
mod sensors;
mod tray;

use config::{default_config_path, ensure_default_config, load_config, DeviceKind};
use overlay::Overlay;
use sensors::{evaluate_overheating, read_temp, OverheatTracker};
use std::env;
use std::path::PathBuf;
use std::process;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

const POLL_INTERVAL: Duration = Duration::from_secs(2);
const EVENT_TICK: Duration = Duration::from_millis(100);
const IDLE_TICK: Duration = Duration::from_millis(200);

fn parse_args() -> (PathBuf, bool) {
    let mut config_path = default_config_path();
    let mut once = false;
    let mut args = env::args().skip(1);

    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--once" => once = true,
            "--config" => match args.next() {
                Some(path) => config_path = PathBuf::from(path),
                None => {
                    eprintln!("error: --config requires a path");
                    process::exit(2);
                }
            },
            "-h" | "--help" => {
                println!("Usage: device-overheating-warning [--config <PATH>] [--once]");
                process::exit(0);
            }
            other => {
                eprintln!("error: unknown argument: {other}");
                process::exit(2);
            }
        }
    }

    (config_path, once)
}

fn read_all_temps() -> [(DeviceKind, Option<f32>); 3] {
    [
        (DeviceKind::Cpu, read_temp(DeviceKind::Cpu)),
        (DeviceKind::Gpu, read_temp(DeviceKind::Gpu)),
        (DeviceKind::Ssd, read_temp(DeviceKind::Ssd)),
    ]
}

fn sleep_tick(overlay: &mut Overlay, quit: &AtomicBool) -> bool {
    let step = if overlay.is_active() {
        EVENT_TICK
    } else {
        IDLE_TICK
    };
    let steps = (POLL_INTERVAL.as_millis() / step.as_millis()).max(1);
    for _ in 0..steps {
        if quit.load(Ordering::Relaxed) {
            break;
        }
        thread::sleep(step);
        if overlay.is_active() && overlay.pump_events() {
            return true;
        }
    }
    false
}

fn main() {
    let (config_path, once) = parse_args();
    if let Err(e) = ensure_default_config(&config_path) {
        eprintln!(
            "error: failed to initialize config {}: {e}",
            config_path.display()
        );
        process::exit(1);
    }

    if once {
        let config = match load_config(&config_path) {
            Ok(cfg) => cfg,
            Err(e) => {
                eprintln!("config error: {e}");
                process::exit(1);
            }
        };
        let readings = read_all_temps();
        let alerts = evaluate_overheating(&config, &readings);

        println!("Config file: {}", config_path.display());
        for kind in DeviceKind::ALL {
            let cfg = config.for_device(kind);
            let temp_str = readings
                .iter()
                .find(|(k, _)| *k == kind)
                .and_then(|(_, t)| *t)
                .map(|t| format!("{t:.1} C"))
                .unwrap_or_else(|| "unavailable".to_string());

            let state = if !cfg.enabled {
                "disabled"
            } else if alerts.iter().any(|a| a.device == kind.display_name()) {
                "OVERHEATING"
            } else {
                "ok"
            };
            println!(
                "{}: temp={temp_str}, target={:.1} C, enabled={}, status={state}",
                kind.display_name(),
                cfg.critical_temp_c,
                cfg.enabled
            );
        }
        return;
    }

    let quit = Arc::new(AtomicBool::new(false));
    let tray_handle = match tray::spawn_tray(Arc::clone(&quit)) {
        Ok(handle) => Some(handle),
        Err(err) => {
            eprintln!("tray error: {err}");
            None
        }
    };

    let mut overlay = Overlay::new();
    let mut tracker = OverheatTracker::default();
    let mut snooze_until: Option<Instant> = None;
    let mut snooze_minutes: u64 = 15;
    let mut last_config_err: Option<String> = None;
    let mut logged_overlay_error = false;

    while !quit.load(Ordering::Relaxed) {
        let readings = read_all_temps();
        let config = match load_config(&config_path) {
            Ok(cfg) => {
                last_config_err = None;
                snooze_minutes = cfg.snooze_minutes;
                Some(cfg)
            }
            Err(err) => {
                if last_config_err.as_deref() != Some(err.as_str()) {
                    eprintln!("config error: {err}");
                    last_config_err = Some(err);
                }
                None
            }
        };

        let overheating = if let Some(cfg) = &config {
            let alerts = tracker.evaluate(cfg, &readings);
            if alerts.is_empty() {
                snooze_until = None;
            }
            let snoozed = snooze_until.is_some_and(|until| {
                if Instant::now() < until {
                    true
                } else {
                    snooze_until = None;
                    false
                }
            });
            let result = if snoozed {
                overlay.hide();
                Ok(())
            } else {
                overlay.update(&alerts)
            };
            match result {
                Ok(()) => logged_overlay_error = false,
                Err(err) => {
                    if !logged_overlay_error {
                        eprintln!("overlay error: {err}");
                        logged_overlay_error = true;
                    }
                }
            }
            !alerts.is_empty()
        } else {
            overlay.is_active()
        };

        if let Some(handle) = &tray_handle {
            handle.update(|state| {
                state.readings = readings;
                state.config = config;
                state.overheating = overheating;
            });
        }

        if sleep_tick(&mut overlay, &quit) {
            overlay.hide();
            snooze_until = (snooze_minutes > 0)
                .then(|| Instant::now() + Duration::from_secs(snooze_minutes.saturating_mul(60)));
        }
    }

    overlay.hide();
    if let Some(handle) = tray_handle {
        handle.shutdown();
    }
}
