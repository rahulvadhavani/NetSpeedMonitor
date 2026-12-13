<div align="center">

# NetSpeedMonitor

**Ultra-lightweight, 100% local Windows taskbar monitor for real-time internet speed, CPU, and memory usage.**

[![Build and Release workflow](docs/images/badge-ci.svg)](https://github.com/RahulVadhvani/NetSpeedMonitor/actions/workflows/ci.yml)
[![License: MIT](docs/images/badge-license.svg)](LICENSE)
[![Platform: Windows 7-11](docs/images/badge-windows.svg)](#windows-compatibility)
[![Built with Rust](docs/images/badge-rust.svg)](#architecture)

<br/>

![NetSpeedMonitor Pill Preview](docs/images/hero-pill.svg)

</div>

---

## Overview

**NetSpeedMonitor** is a tiny (~215 KB), zero-dependency native Windows desktop utility written in Rust by **Rahul Vadhvani**. It displays real-time upload/download throughput alongside live CPU and Memory percentages inside a clean, translucent pill widget docked directly onto your Windows taskbar—or floating anywhere on screen.

Unlike Electron or .NET overlays, NetSpeedMonitor uses direct Win32 + GDI+ layered rendering, reads kernel counters with zero steady-state heap allocations, runs in Windows Efficiency Mode (EcoQoS), and consumes **~2.5 MB RAM** with **~0% idle CPU**.

### Design Reference & Pill Layout

- **Left Column:** Crisp vector `↑` upload and `↓` download speed arrows with compact auto-scaling units (`B/s`, `KB/s`, `MB/s`, `GB/s` or `bps`, `Kbps`, `Mbps`, `Gbps`).
- **Right Column:** Vector **CPU microchip** icon (`%`) and **RAM module** icon (`%`).
- **Adaptive Theme:** Automatically switches between Dark and Light pill styling based on `SystemUsesLightTheme` (with clean dark fallback on Windows 7/8).

---

## Features

- **100% Accurate Kernel Metrics:**
  - **Network Speed:** Reads `GetIfTable2` (`MIB_IF_ROW2` 64-bit `InOctets` / `OutOctets`) and resolves the active internet adapter locally via `GetBestInterface` (routing-table lookup only — avoids double-counting Hyper-V, WSL, or virtual switches).
  - **CPU Usage:** Reads `GetSystemTimes` (`idle`, `kernel`, `user` deltas) directly from the Windows kernel.
  - **Memory Usage:** Reads `GlobalMemoryStatusEx` (`dwMemoryLoad` + physical RAM used/total).
- **100% Local & Secure:**
  - Zero network sockets, zero outbound HTTP/DNS requests, zero telemetry, zero packet-capture drivers (Npcap/WinPcap), and zero administrator privileges required.
- **Ultra-Low RAM, CPU & Power:**
  - Zero heap allocations during steady-state `1000ms` sampling and text rendering.
  - Skips GDI+ redraws and tray tooltip updates when values have not changed.
  - Enables Windows **Efficiency Mode** (`EcoQoS` / `BELOW_NORMAL_PRIORITY_CLASS`) and trims unused working-set pages (`SetProcessWorkingSetSize`).
  - Stops all timers (`0%` polling CPU) and releases render buffers when paused or disabled.
- **Background Operation & Quick Controls:**
  - Closing or hiding the overlay (`WM_CLOSE` or left-clicking the tray icon) keeps the app running quietly in the System Tray.
  - Only clicking **Exit** terminates the background process.
- **Branded Windows Icon:** The multi-resolution icon is embedded in the executable and used by the app window; the tray icon retains its live upload/download status colors.

---

## Positioning & Controls

![Taskbar Positions](docs/images/taskbar-positions.svg)

![Controls and Menu](docs/images/controls-menu.svg)

### Mouse Shortcuts

| Action | Behavior |
| --- | --- |
| **Left-click System Tray icon** | Show / Hide the taskbar pill (keeps running in background) |
| **Middle-click System Tray icon** | Pause / Resume monitoring (`0%` polling CPU when paused) |
| **Right-click Pill or Tray icon** | Open full settings & adapter menu |
| **Left-drag Pill** *(Floating mode)* | Move pill anywhere on screen (position is saved automatically) |

### Full Context Menu Options

- **Enabled / Disabled** — Master toggle (disabling hides overlay, kills timers, frees render buffers, and trims RAM)
- **Pause / Resume Monitoring** — Freezes sampling without hiding the pill; resets baseline on resume to avoid spikes
- **Show Speed Overlay** — Toggles overlay visibility while keeping background tracking active
- **Show CPU & Memory %** — Switches between the full pill (`136 × 34` DIPs) and compact network-only pill (`80 × 34` DIPs)
- **Units:** `KB/s, MB/s (Bytes)` or `Kbps, Mbps (Bits)`
- **Position:**
  - `Taskbar (Right - Next to Tray)`
  - `Taskbar (Left Side)`
  - `Floating (Draggable)`
  - `Nudge Left / Right (±10px, ±50px)` & `Reset Taskbar Offset`
- **Adapter:** `Auto (Active Internet Route)`, `All Physical NICs`, or any connected interface individually
- **Start with Windows** — Adds/removes a user-scoped `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` entry (no admin needed)
- **Status & Local Security Info** — Displays active adapter, live speeds, CPU %, RAM GB used/total, and session upload/download totals
- **Exit** — Cleanly shuts down the background process

---

## Windows Compatibility

All post-Windows 7 APIs (`SetProcessDpiAwarenessContext`, `GetDpiForWindow`, `SetProcessDpiAwareness`, `GetDpiForMonitor`, `SetProcessInformation`) are resolved dynamically at runtime in [`src/compat.rs`](src/compat.rs) with graceful fallbacks, so a single binary runs cleanly across all modern Windows versions:

| Windows Version | Status | DPI Scaling | Taskbar & Theme | Power Mode |
| --- | --- | --- | --- | --- |
| **Windows 11** | Supported | Per-Monitor V2 | Horizontal + Light/Dark auto | EcoQoS Efficiency Mode |
| **Windows 10** | Supported | Per-Monitor V2 / V1 | Horizontal/Vertical + Light/Dark | EcoQoS / Below Normal |
| **Windows 8.1** | Supported | `shcore.dll` Per-Monitor V1 | Horizontal/Vertical + Dark pill | Power Throttling / Below Normal |
| **Windows 8** | Supported | `SetProcessDPIAware` + GDI DPI | Horizontal/Vertical + Dark pill | Below Normal |
| **Windows 7 (SP1+)** | Supported | `SetProcessDPIAware` + GDI DPI | Horizontal/Vertical + Dark pill | Below Normal |

---

## Architecture

```text
NetSpeedMonitor/
├── .github/workflows/ci.yml   # Automated CI + Release .exe builds
├── assets/                    # Embedded Windows application icon
├── build.rs                   # Embeds the .ico resource into the executable
├── docs/images/               # README diagrams & design references
├── src/
│   ├── main.rs                # Single-instance mutex, subsystem=windows entry
│   ├── compat.rs              # Win 7–11 dynamic DPI & EcoQoS compatibility
│   ├── config.rs              # Local %LOCALAPPDATA% INI config & HKCU autostart
│   ├── speed.rs               # Zero-alloc GetIfTable2, GetSystemTimes, GlobalMemoryStatusEx
│   ├── render.rs              # Reusable 32-bit PARGB DIBSection + GDI+ pill & vector icons
│   └── app.rs                 # Win32 overlay window, tray icon, WinEvent Z-order, menu
├── Cargo.toml
├── CONTRIBUTING.md
├── LICENSE
└── SECURITY.md
```

Local configuration is saved in plain text at:
```text
%LOCALAPPDATA%\NetSpeedMonitor\settings.ini
```

---

## Build From Source

### Prerequisites

- Windows 7 / 8 / 8.1 / 10 / 11 (x64)
- [Rust](https://rustup.rs/) (`x86_64-pc-windows-msvc`)
- Visual Studio Build Tools (MSVC linker + Windows SDK)
- Windows SDK Resource Compiler (`rc.exe`), included with the Windows SDK

### Commands

```powershell
# Format check & lint
cargo fmt --check
cargo clippy --all-targets -- -D warnings

# Run unit tests
cargo test

# Build optimized standalone executable (~215 KB)
cargo build --release
```

Output binary: `target\release\NetSpeedMonitor.exe`

---

## How to Publish This Project on GitHub

1. **Create a new public repository on GitHub** named `NetSpeedMonitor` under your account (do **not** initialize it with a README or license, since this folder already has them).
2. **Stage and commit all project files** inside `C:\xampp8.2\htdocs\rv-pract\NetSpeedMonitor`:
   ```powershell
   cd C:\xampp8.2\htdocs\rv-pract\NetSpeedMonitor
   git status
   git add .
   git commit -m "feat: initial open-source release of NetSpeedMonitor"
   ```
3. **Link your GitHub remote and push `main`:**
   ```powershell
   git branch -M main
   git remote add origin https://github.com/RahulVadhvani/NetSpeedMonitor.git
   git push -u origin main
   ```
4. **Create an automatic GitHub Release with `NetSpeedMonitor.exe` attached:**
   Push a version tag (`v1.0.0`), and the included [GitHub Actions workflow](.github/workflows/ci.yml) will automatically run tests, clippy, compile `NetSpeedMonitor.exe`, and publish a GitHub Release with the `.exe` downloadable asset:
   ```powershell
   git tag v1.0.0
   git push origin v1.0.0
   ```
5. *(Optional)* Update the repository URL in `Cargo.toml` and badge URL in `README.md` if your GitHub username differs from `RahulVadhvani`.

---

## Developer

Developed & maintained by **Rahul Vadhvani**.

## License

Licensed under the [MIT License](LICENSE).
