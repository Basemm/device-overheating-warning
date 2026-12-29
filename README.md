# device-overheating-warning

![Overheating Warning Notification](screenshot.png)

Lightweight Rust daemon for Linux (X11) that monitors CPU, GPU, and SSD temperatures, adds a system tray icon (StatusNotifierItem) showing live temperatures on click, and displays a persistent, always-on-top warning banner whenever a device hits its configured critical temperature. The banner has no close button, does not steal focus, and disappears only after all devices drop below their thresholds.

## Config file

All thresholds live in a single TOML file at `~/.config/device-overheating-warning/config.toml` (symlinked to this repo's `config.toml`):

```toml
[cpu]
enabled = true
critical_temp_c = 85.0

[gpu]
enabled = true
critical_temp_c = 85.0

[ssd]
enabled = true
critical_temp_c = 70.0
```

Changes are reloaded every 2 seconds without restarting.

## Usage

```bash
# Inspect live sensor readings and thresholds
device-overheating-warning --once

# Run with a custom config file
device-overheating-warning --config /path/to/config.toml
```

## Autostart

Installed at `~/.local/bin/device-overheating-warning` and registered for desktop login via:

`~/.config/autostart/device-overheating-warning.desktop`
