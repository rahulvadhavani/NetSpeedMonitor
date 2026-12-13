# Security Policy

## Privacy & Local-Only Architecture

**NetSpeedMonitor** is designed to run **100% locally** on your Windows machine:

- **Zero network sockets & zero outbound traffic:** The binary never opens TCP/UDP sockets, never sends HTTP/HTTPS requests, never performs DNS lookups, and contains no telemetry or analytics.
- **No packet capture drivers:** Does not install Npcap/WinPcap or inspect packet payloads. Reads aggregate byte counters directly from Windows IP Helper (`GetIfTable2`) and local routing tables (`GetBestInterface`).
- **No elevated privileges required:** Runs strictly in standard user mode, stores settings in `%LOCALAPPDATA%\NetSpeedMonitor\settings.ini`, and optionally registers auto-start under `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`.

## Reporting a Vulnerability

If you discover a security or memory-safety issue:

1. Please **do not** open a public issue with exploit details before a fix is available.
2. Contact the maintainer (**Rahul Vadhvani**) privately via GitHub Security Advisories or email listed on the author's GitHub profile.
3. Include Windows version, reproduction steps, and expected vs. actual behavior.
