# Contributing to NetSpeedMonitor

Contributions are welcome! This project is written in pure Rust with direct Win32 / GDI+ bindings (`windows-sys`) to keep the binary tiny (~215 KB) and dependency-free.

## Prerequisites

- Windows 7 / 8 / 8.1 / 10 / 11 (x64)
- [Rust toolchain](https://rustup.rs/) (`x86_64-pc-windows-msvc`)
- Visual Studio Build Tools (MSVC linker + Windows SDK)

## Local Development Checks

Run all checks before submitting a Pull Request:

```powershell
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
cargo build --release
```

## Guidelines

- Keep steady-state `1000ms` sampling zero-allocation and avoid adding background timers when paused/disabled.
- Preserve backward compatibility across Windows 7, 8, 8.1, 10, and 11 by resolving post-Windows-7 APIs dynamically in `src/compat.rs`.
- Never introduce network sockets, telemetry, or external runtime dependencies.
