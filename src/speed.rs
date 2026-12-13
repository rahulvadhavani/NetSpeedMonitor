use crate::config::{AdapterMode, UnitMode};
use std::time::Instant;
use windows_sys::Win32::Foundation::{FILETIME, NO_ERROR};
use windows_sys::Win32::NetworkManagement::IpHelper::{
    FreeMibTable, GetBestInterface, GetIfTable2, IF_TYPE_SOFTWARE_LOOPBACK, MIB_IF_ROW2,
    MIB_IF_TABLE2,
};
use windows_sys::Win32::NetworkManagement::Ndis::{
    IfOperStatusUp, MediaConnectStateConnected, TUNNEL_TYPE_NONE,
};
use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows_sys::Win32::System::Threading::GetSystemTimes;

#[derive(Clone, Debug)]
pub struct AdapterInfo {
    pub luid: u64,
    pub name: String,
    pub is_hardware: bool,
}

#[derive(Clone, Debug, Default)]
pub struct SpeedSnapshot {
    pub down_bytes_per_sec: f64,
    pub up_bytes_per_sec: f64,
    pub session_down_bytes: u64,
    pub session_up_bytes: u64,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct SystemStatsSnapshot {
    pub cpu_percent: u8,
    pub mem_percent: u8,
    pub mem_used_bytes: u64,
    pub mem_total_bytes: u64,
}

pub struct SystemStatsSampler {
    prev_idle: u64,
    prev_kernel: u64,
    prev_user: u64,
    has_baseline: bool,
}

impl SystemStatsSampler {
    pub fn new() -> Self {
        Self {
            prev_idle: 0,
            prev_kernel: 0,
            prev_user: 0,
            has_baseline: false,
        }
    }

    pub fn reset_baseline(&mut self) {
        self.has_baseline = false;
    }

    pub fn sample(&mut self) -> SystemStatsSnapshot {
        let cpu_percent = self.sample_cpu_percent();
        let (mem_percent, mem_used_bytes, mem_total_bytes) = sample_memory();
        SystemStatsSnapshot {
            cpu_percent,
            mem_percent,
            mem_used_bytes,
            mem_total_bytes,
        }
    }

    fn sample_cpu_percent(&mut self) -> u8 {
        let mut idle_ft: FILETIME = unsafe { std::mem::zeroed() };
        let mut kernel_ft: FILETIME = unsafe { std::mem::zeroed() };
        let mut user_ft: FILETIME = unsafe { std::mem::zeroed() };
        let ok = unsafe { GetSystemTimes(&mut idle_ft, &mut kernel_ft, &mut user_ft) != 0 };
        if !ok {
            return 0;
        }

        let idle = filetime_to_u64(idle_ft);
        let kernel = filetime_to_u64(kernel_ft);
        let user = filetime_to_u64(user_ft);

        let pct = if self.has_baseline {
            compute_cpu_percent(
                idle.saturating_sub(self.prev_idle),
                kernel.saturating_sub(self.prev_kernel),
                user.saturating_sub(self.prev_user),
            )
        } else {
            self.has_baseline = true;
            0
        };

        self.prev_idle = idle;
        self.prev_kernel = kernel;
        self.prev_user = user;
        pct
    }
}

fn filetime_to_u64(ft: FILETIME) -> u64 {
    ((ft.dwHighDateTime as u64) << 32) | (ft.dwLowDateTime as u64)
}

/// On Windows, GetSystemTimes kernel_time includes idle_time.
fn compute_cpu_percent(idle_delta: u64, kernel_delta: u64, user_delta: u64) -> u8 {
    let total = kernel_delta.saturating_add(user_delta);
    if total == 0 {
        return 0;
    }
    let busy = total.saturating_sub(idle_delta);
    ((busy as f64 / total as f64) * 100.0)
        .round()
        .clamp(0.0, 100.0) as u8
}

fn sample_memory() -> (u8, u64, u64) {
    let mut mem: MEMORYSTATUSEX = unsafe { std::mem::zeroed() };
    mem.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
    let ok = unsafe { GlobalMemoryStatusEx(&mut mem) != 0 };
    if !ok {
        return (0, 0, 0);
    }
    let total = mem.ullTotalPhys;
    let avail = mem.ullAvailPhys.min(total);
    let used = total.saturating_sub(avail);
    let pct = (mem.dwMemoryLoad.min(100)) as u8;
    (pct, used, total)
}

struct MibTableGuard(*mut MIB_IF_TABLE2);

impl Drop for MibTableGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                FreeMibTable(self.0.cast());
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SampleKey {
    None,
    AutoLuid(u64),
    SpecificLuid(u64),
    AllPhysical,
    Offline,
}

pub struct SpeedSampler {
    prev_key: SampleKey,
    prev_in: u64,
    prev_out: u64,
    prev_time: Option<Instant>,
    session_down: u64,
    session_up: u64,
}

impl SpeedSampler {
    pub fn new() -> Self {
        Self {
            prev_key: SampleKey::None,
            prev_in: 0,
            prev_out: 0,
            prev_time: None,
            session_down: 0,
            session_up: 0,
        }
    }

    pub fn reset_baseline(&mut self) {
        self.prev_key = SampleKey::None;
        self.prev_in = 0;
        self.prev_out = 0;
        self.prev_time = None;
    }

    /// Zero-heap-allocation steady-state sampling directly from Windows kernel MIB-II counters.
    pub fn sample(&mut self, mode: &AdapterMode) -> SpeedSnapshot {
        let now = Instant::now();
        let best_idx = if matches!(mode, AdapterMode::AutoRoute) {
            query_best_route_interface_index()
        } else {
            None
        };

        let mut table_ptr: *mut MIB_IF_TABLE2 = std::ptr::null_mut();
        let status = unsafe { GetIfTable2(&mut table_ptr) };
        let (key, in_bytes, out_bytes) = if status == NO_ERROR && !table_ptr.is_null() {
            let _guard = MibTableGuard(table_ptr);
            let rows: &[MIB_IF_ROW2] = unsafe {
                let count = ((*table_ptr).NumEntries as usize).min(4096);
                std::slice::from_raw_parts((*table_ptr).Table.as_ptr(), count)
            };
            read_counters_in_place(mode, best_idx, rows)
        } else {
            (SampleKey::Offline, 0, 0)
        };

        let mut down_bps = 0.0;
        let mut up_bps = 0.0;

        if let Some(prev_t) = self.prev_time {
            let dt = now.duration_since(prev_t).as_secs_f64();
            if self.prev_key == key
                && key != SampleKey::None
                && key != SampleKey::Offline
                && dt >= 0.05
                && in_bytes >= self.prev_in
                && out_bytes >= self.prev_out
            {
                let d_in = in_bytes - self.prev_in;
                let d_out = out_bytes - self.prev_out;
                down_bps = (d_in as f64) / dt;
                up_bps = (d_out as f64) / dt;
                self.session_down = self.session_down.saturating_add(d_in);
                self.session_up = self.session_up.saturating_add(d_out);
            }
        }

        self.prev_key = key;
        self.prev_in = in_bytes;
        self.prev_out = out_bytes;
        self.prev_time = Some(now);

        SpeedSnapshot {
            down_bytes_per_sec: down_bps,
            up_bytes_per_sec: up_bps,
            session_down_bytes: self.session_down,
            session_up_bytes: self.session_up,
        }
    }
}

/// Pure local Windows routing-table lookup (zero packets transmitted).
fn query_best_route_interface_index() -> Option<u32> {
    let mut best_if_index: u32 = 0;
    let dest_ip = u32::from_ne_bytes([8, 8, 8, 8]);
    let status = unsafe { GetBestInterface(dest_ip, &mut best_if_index) };
    if status == NO_ERROR && best_if_index != 0 {
        Some(best_if_index)
    } else {
        None
    }
}

fn is_candidate_row(row: &MIB_IF_ROW2) -> (bool, bool) {
    if row.Type == IF_TYPE_SOFTWARE_LOOPBACK {
        return (false, false);
    }
    let flags = row.InterfaceAndOperStatusFlags._bitfield;
    let is_hardware = (flags & 0x01) != 0;
    let is_filter = (flags & 0x02) != 0;
    if is_filter {
        return (false, false);
    }
    if row.OperStatus != IfOperStatusUp || row.MediaConnectState != MediaConnectStateConnected {
        return (false, false);
    }
    if !is_hardware && row.TunnelType != TUNNEL_TYPE_NONE && row.InOctets == 0 && row.OutOctets == 0
    {
        return (false, false);
    }
    (true, is_hardware)
}

fn read_counters_in_place(
    mode: &AdapterMode,
    best_idx: Option<u32>,
    rows: &[MIB_IF_ROW2],
) -> (SampleKey, u64, u64) {
    match mode {
        AdapterMode::Specific(target_luid) => {
            for row in rows {
                let (ok, _) = is_candidate_row(row);
                if ok && unsafe { row.InterfaceLuid.Value } == *target_luid {
                    return (
                        SampleKey::SpecificLuid(*target_luid),
                        row.InOctets,
                        row.OutOctets,
                    );
                }
            }
        }
        AdapterMode::AutoRoute => {
            if let Some(idx) = best_idx {
                for row in rows {
                    let (ok, _) = is_candidate_row(row);
                    if ok && row.InterfaceIndex == idx {
                        let luid = unsafe { row.InterfaceLuid.Value };
                        return (SampleKey::AutoLuid(luid), row.InOctets, row.OutOctets);
                    }
                }
            }
        }
        AdapterMode::AllPhysical => {}
    }

    let mut sum_in = 0u64;
    let mut sum_out = 0u64;
    let mut count = 0usize;
    for row in rows {
        let (ok, is_hardware) = is_candidate_row(row);
        if ok && is_hardware {
            sum_in = sum_in.saturating_add(row.InOctets);
            sum_out = sum_out.saturating_add(row.OutOctets);
            count += 1;
        }
    }

    if count == 0 {
        (SampleKey::Offline, 0, 0)
    } else {
        (SampleKey::AllPhysical, sum_in, sum_out)
    }
}

fn wide_buf_to_string(buf: &[u16]) -> String {
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..len]).trim().to_string()
}

fn format_row_name(row: &MIB_IF_ROW2) -> String {
    let alias = wide_buf_to_string(&row.Alias);
    let desc = wide_buf_to_string(&row.Description);
    if !alias.is_empty() && !desc.is_empty() {
        format!("{alias} ({desc})")
    } else if !alias.is_empty() {
        alias
    } else if !desc.is_empty() {
        desc
    } else {
        format!("Interface #{}", row.InterfaceIndex)
    }
}

/// Only called on-demand when opening the menu or status dialog.
pub fn list_connected_adapters() -> Vec<AdapterInfo> {
    let mut table_ptr: *mut MIB_IF_TABLE2 = std::ptr::null_mut();
    let status = unsafe { GetIfTable2(&mut table_ptr) };
    if status != NO_ERROR || table_ptr.is_null() {
        return Vec::new();
    }
    let _guard = MibTableGuard(table_ptr);

    let rows: &[MIB_IF_ROW2] = unsafe {
        let count = ((*table_ptr).NumEntries as usize).min(4096);
        std::slice::from_raw_parts((*table_ptr).Table.as_ptr(), count)
    };

    let mut list = Vec::new();
    for row in rows {
        let (ok, is_hardware) = is_candidate_row(row);
        if !ok {
            continue;
        }
        list.push(AdapterInfo {
            luid: unsafe { row.InterfaceLuid.Value },
            name: format_row_name(row),
            is_hardware,
        });
    }

    list.sort_by(|a, b| {
        b.is_hardware
            .cmp(&a.is_hardware)
            .then_with(|| a.name.cmp(&b.name))
    });
    list
}

pub fn active_adapter_label(mode: &AdapterMode) -> String {
    let best_idx = if matches!(mode, AdapterMode::AutoRoute) {
        query_best_route_interface_index()
    } else {
        None
    };

    let mut table_ptr: *mut MIB_IF_TABLE2 = std::ptr::null_mut();
    let status = unsafe { GetIfTable2(&mut table_ptr) };
    if status != NO_ERROR || table_ptr.is_null() {
        return "Unavailable".to_string();
    }
    let _guard = MibTableGuard(table_ptr);

    let rows: &[MIB_IF_ROW2] = unsafe {
        let count = ((*table_ptr).NumEntries as usize).min(4096);
        std::slice::from_raw_parts((*table_ptr).Table.as_ptr(), count)
    };

    match mode {
        AdapterMode::Specific(target_luid) => {
            for row in rows {
                let (ok, _) = is_candidate_row(row);
                if ok && unsafe { row.InterfaceLuid.Value } == *target_luid {
                    return format_row_name(row);
                }
            }
        }
        AdapterMode::AutoRoute => {
            if let Some(idx) = best_idx {
                for row in rows {
                    let (ok, _) = is_candidate_row(row);
                    if ok && row.InterfaceIndex == idx {
                        return format_row_name(row);
                    }
                }
            }
        }
        AdapterMode::AllPhysical => {}
    }

    let hw_names: Vec<String> = rows
        .iter()
        .filter(|r| {
            let (ok, hw) = is_candidate_row(r);
            ok && hw
        })
        .map(format_row_name)
        .collect();

    if hw_names.is_empty() {
        "No active network adapter".to_string()
    } else if hw_names.len() == 1 {
        hw_names[0].clone()
    } else {
        format!("All Physical ({})", hw_names.len())
    }
}

pub fn format_speed(bytes_per_sec: f64, unit_mode: UnitMode) -> String {
    let v = if bytes_per_sec.is_finite() && bytes_per_sec > 0.0 {
        bytes_per_sec
    } else {
        0.0
    };

    match unit_mode {
        UnitMode::BytesPerSec => format_scaled(v, 1024.0, &["B/s", "KB/s", "MB/s", "GB/s"]),
        UnitMode::BitsPerSec => format_scaled(v * 8.0, 1000.0, &["bps", "Kbps", "Mbps", "Gbps"]),
    }
}

pub fn format_total_bytes(bytes: u64) -> String {
    format_scaled(bytes as f64, 1024.0, &["B", "KB", "MB", "GB", "TB"])
}

fn format_scaled(mut val: f64, base: f64, units: &[&str]) -> String {
    let mut idx = 0usize;
    while val >= base && idx + 1 < units.len() {
        val /= base;
        idx += 1;
    }

    if idx == 0 {
        format!("{:.0} {}", val, units[idx])
    } else if val < 10.0 {
        format!("{:.2} {}", val, units[idx])
    } else if val < 100.0 {
        format!("{:.1} {}", val, units[idx])
    } else {
        format!("{:.0} {}", val, units[idx])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_bytes_per_sec_accurately() {
        assert_eq!(format_speed(0.0, UnitMode::BytesPerSec), "0 B/s");
        assert_eq!(format_speed(512.0, UnitMode::BytesPerSec), "512 B/s");
        assert_eq!(format_speed(1536.0, UnitMode::BytesPerSec), "1.50 KB/s");
        assert_eq!(
            format_speed(25.0 * 1024.0, UnitMode::BytesPerSec),
            "25.0 KB/s"
        );
        assert_eq!(
            format_speed(5.25 * 1024.0 * 1024.0, UnitMode::BytesPerSec),
            "5.25 MB/s"
        );
        assert_eq!(
            format_speed(1.5 * 1024.0 * 1024.0 * 1024.0, UnitMode::BytesPerSec),
            "1.50 GB/s"
        );
    }

    #[test]
    fn formats_bits_per_sec_accurately() {
        assert_eq!(format_speed(0.0, UnitMode::BitsPerSec), "0 bps");
        assert_eq!(format_speed(125_000.0, UnitMode::BitsPerSec), "1.00 Mbps");
        assert_eq!(format_speed(12_500_000.0, UnitMode::BitsPerSec), "100 Mbps");
    }

    #[test]
    fn live_sampler_reads_windows_kernel_counters() {
        let mut sampler = SpeedSampler::new();
        let snap = sampler.sample(&AdapterMode::AutoRoute);
        assert!(snap.down_bytes_per_sec >= 0.0);
        assert!(snap.up_bytes_per_sec >= 0.0);
        sampler.reset_baseline();
        let snap2 = sampler.sample(&AdapterMode::AutoRoute);
        assert_eq!(snap2.down_bytes_per_sec, 0.0);
        assert_eq!(snap2.up_bytes_per_sec, 0.0);
    }

    #[test]
    fn computes_cpu_percent_accurately() {
        assert_eq!(compute_cpu_percent(0, 0, 0), 0);
        assert_eq!(compute_cpu_percent(820, 900, 100), 18);
        assert_eq!(compute_cpu_percent(1000, 1000, 0), 0);
        assert_eq!(compute_cpu_percent(0, 500, 500), 100);
    }

    #[test]
    fn live_system_stats_reads_memory_and_cpu() {
        let mut sys = SystemStatsSampler::new();
        let snap = sys.sample();
        assert!(snap.mem_total_bytes > 0);
        assert!(snap.mem_percent <= 100);
        assert!(snap.cpu_percent <= 100);
    }
}
