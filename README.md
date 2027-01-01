# CMND

**English** | [中文](README.zh-CN.md)

<p align="center">
  <img src="packaging/AppIcon-1024.png" alt="CMND app icon" width="128" height="128">
</p>

CMND is a lightweight system activity monitor built with Rust and GPUI. It turns processes and network interfaces into a living field of cells, making CPU, memory, network, and disk usage visible at a glance instead of presenting only a table.

[![License: GPL-3.0-only](https://img.shields.io/badge/license-GPL--3.0--only-blue.svg)](LICENSE)

<p align="center">
  <img src="Shot.png" alt="CMND screenshot" width="900">
</p>

## Downloads

Prebuilt packages are available on [GitHub Releases](https://github.com/xopenbeta/CMND/releases):

- **macOS**: `CMND-vX.Y.Z-macos-universal.zip` (Intel and Apple Silicon, macOS 12+)
- **Windows**: `CMND-vX.Y.Z-windows-x86_64.zip` (64-bit Windows 10+)
- **Linux**: `CMND-vX.Y.Z-linux-x86_64.tar.gz` (x86_64, X11 or Wayland)

## Interaction

| Action | Effect |
| --- | --- |
| Hover a cell | Lift and enlarge the cell; show a delayed tooltip |
| Click a metric card | Switch between CPU / Memory / Network / Disk |
| Click a process cell | Expand process details |
| Back button at the top-left of the detail view | Collapse the cell and close details |
| `End Process` | End the process, then collapse the cell |
| Click `Feedback` in the footer | Open the project's GitHub Issues |
| Click `Settings` in the footer | Open the settings window |
| Click the red `Update` tag | Open the newer GitHub Release |
| `Esc` | Close the settings window |

## Settings

- **Cells**: cell-grid refresh interval. Options: `1 / 2 / 5 / 10` seconds; default `5` seconds.
- **Metric Cards**: footer metric-card refresh interval. Options: `1 / 2 / 5 / 10` seconds; default `1` second.
- **Cell style**: `Default Style` / `Cell Style`.
- **Gray cells**: use light gray cells instead of the colorful palette; off by default.
- **Scale cells to usage**: scale the cell area by the current metric's total usage; off by default.
- **Gray background**: show the same light gray as the metric cards behind the cells; on by default on Windows, off elsewhere.
- **Kill entire app**: end the top-level app and its child processes instead of only the selected process; off by default.

The `About` page shows the app icon, version, license, a `Contact` section with Discord and QQ, and a separate `About User` project list. Each item displays a project name and description, and the whole row opens the project page without showing a raw URL.

## How the data is collected

Data is collected with [sysinfo](https://github.com/GuillaumeGomez/sysinfo) on a background thread. Each snapshot contains system totals, per-metric entries, and process details.

- CPU and memory usage come from system refreshes.
- Per-process disk read/write rates are calculated from the actual sampling interval.
- The Network view shows interface receive/transmit rates. There is no reliable cross-platform per-process network data, so Network cells do not correspond to individual processes.
- History keeps the most recent 120 samples.

The sampler warms up the CPU baseline at startup and waits about 300ms before accepting the first valid snapshot, so many processes are not lost to a near-zero sampling window on launch.

System totals and metric cards update every second, while the expensive full process scan runs only at the Cells interval. While process details are expanded, only the focused process is refreshed in addition. This keeps the cards live without making CMND one of the largest processes in its own cell view.

## Tech stack

- [GPUI](https://github.com/zed-industries/zed/tree/main/crates/gpui): windowing and UI rendering
- [sysinfo](https://github.com/GuillaumeGomez/sysinfo): process and system metrics
- [tiny-skia](https://github.com/linebender/tiny-skia): offscreen metric-chart rasterization
- [ureq](https://github.com/algesten/ureq): update and telemetry HTTP requests
- AppKit: macOS process icon loading
- Rust 2021

## Known limitations

- The CPU view keeps only processes that used CPU during the current sampling window, so the number of cells changes with system load.
- The Network view is organized by interface and does not provide per-process network data.
- Only process cells can expand into details; network-interface cells provide tooltips and overview data.
- Ending a process uses the system kill interface. Processes protected by permissions or the OS may not end; the error is shown in the detail view.
- The primary development platform is macOS; Windows and Linux builds are produced by CI.
- Process icons are loaded through AppKit, so they currently appear only on macOS.
- The macOS release package is ad-hoc signed, not Apple notarized; the first launch of a downloaded app may require right-click → Open.

## Requirements

- macOS 12+, 64-bit Windows 10+, or a 64-bit Linux desktop with X11 or Wayland
- Rust stable (see `rust-toolchain.toml`)
- A GPU and driver supported by GPUI: Metal on macOS, Direct3D 11 on Windows, Vulkan or OpenGL on Linux
- macOS: Xcode or Xcode Command Line Tools; a complete Xcode installation is recommended. If the full Metal Toolchain is unavailable, use the `runtime_shaders` feature below.
- Windows: MSVC C++ build tools and the Windows SDK
- Linux build dependencies:

```bash
sudo apt-get install build-essential pkg-config \
  libfontconfig-dev libwayland-dev libxkbcommon-dev \
  libxcb1-dev libx11-xcb-dev libxkbcommon-x11-dev libvulkan1
```

## Build and run

### macOS

```bash
# Daily use (recommended: lowest CPU and memory usage)
cargo run --release -p cmnd --features gpui_platform/runtime_shaders

# Development build (higher startup and rendering overhead)
cargo run -p cmnd --features gpui_platform/runtime_shaders

# Release build
cargo build --release -p cmnd --features gpui_platform/runtime_shaders

# Tests
cargo test -p cmnd-core
cargo test -p cmnd --features gpui_platform/runtime_shaders
```

> Without the local Xcode Metal Toolchain, GPUI's default build may fail at the `metal` tool. `gpui_platform/runtime_shaders` compiles Metal shaders at runtime and is only used on macOS.

### Windows and Linux

```bash
# Daily use
cargo run --release -p cmnd

# Release build
cargo build --release -p cmnd

# Core tests
cargo test -p cmnd-core
```

> Use `--release` when monitoring your system. Debug builds have lower optimization and CMND's own CPU usage in the cell view is noticeably higher. The project also raises optimization for development builds and optimizes dependencies separately to reduce that overhead.

## Feedback

Questions, ideas, or bug reports are welcome at [GitHub Issues](https://github.com/xopenbeta/CMND/issues). New versions are available at [GitHub Releases](https://github.com/xopenbeta/CMND/releases).

## License

This project is licensed under **GNU General Public License v3.0 only** (`GPL-3.0-only`). The full text is in [LICENSE](LICENSE).
