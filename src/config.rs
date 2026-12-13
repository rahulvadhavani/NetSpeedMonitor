use std::env;
use std::fs::{self, File};
use std::io::Read;
use std::path::PathBuf;
use windows_sys::Win32::Foundation::ERROR_SUCCESS;
use windows_sys::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_SET_VALUE, REG_SZ, RegCloseKey, RegDeleteValueW,
    RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UnitMode {
    BytesPerSec,
    BitsPerSec,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AdapterMode {
    AutoRoute,
    AllPhysical,
    Specific(u64),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DockMode {
    TaskbarTrayLeft,
    TaskbarLeft,
    Floating { x: i32, y: i32 },
}

#[derive(Clone, Debug)]
pub struct AppConfig {
    pub enabled: bool,
    pub paused: bool,
    pub visible: bool,
    pub show_sys_stats: bool,
    pub unit_mode: UnitMode,
    pub adapter_mode: AdapterMode,
    pub dock_mode: DockMode,
    pub taskbar_offset_x: i32,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            paused: false,
            visible: true,
            show_sys_stats: true,
            unit_mode: UnitMode::BytesPerSec,
            adapter_mode: AdapterMode::AutoRoute,
            dock_mode: DockMode::TaskbarTrayLeft,
            taskbar_offset_x: 0,
        }
    }
}

impl AppConfig {
    fn config_path() -> Option<PathBuf> {
        let base = env::var_os("LOCALAPPDATA")?;
        Some(
            PathBuf::from(base)
                .join("NetSpeedMonitor")
                .join("settings.ini"),
        )
    }

    fn parse_bool(val: &str) -> bool {
        val != "0" && !val.eq_ignore_ascii_case("false")
    }

    pub fn load() -> Self {
        const MAX_CONFIG_BYTES: u64 = 64 * 1024;
        let Some(path) = Self::config_path() else {
            return Self::default();
        };
        let Ok(file) = File::open(path) else {
            return Self::default();
        };
        let mut contents = String::new();
        if file
            .take(MAX_CONFIG_BYTES)
            .read_to_string(&mut contents)
            .is_err()
        {
            return Self::default();
        }
        Self::parse_str(&contents)
    }

    pub fn parse_str(contents: &str) -> Self {
        let mut cfg = Self::default();
        let mut float_x: Option<i32> = None;
        let mut float_y: Option<i32> = None;
        let mut dock_kind = "taskbar";

        for line in contents.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let Some((key, val)) = line.split_once('=') else {
                continue;
            };
            let key = key.trim();
            let val = val.trim();
            match key {
                "enabled" => cfg.enabled = Self::parse_bool(val),
                "paused" => cfg.paused = val == "1" || val.eq_ignore_ascii_case("true"),
                "visible" => cfg.visible = Self::parse_bool(val),
                "show_sys_stats" => cfg.show_sys_stats = Self::parse_bool(val),
                "unit" => {
                    cfg.unit_mode = if val.eq_ignore_ascii_case("bits") {
                        UnitMode::BitsPerSec
                    } else {
                        UnitMode::BytesPerSec
                    };
                }
                "adapter" => {
                    cfg.adapter_mode = if val.eq_ignore_ascii_case("all_physical") {
                        AdapterMode::AllPhysical
                    } else if let Some(luid_str) = val.strip_prefix("luid:") {
                        luid_str
                            .parse::<u64>()
                            .map(AdapterMode::Specific)
                            .unwrap_or(AdapterMode::AutoRoute)
                    } else {
                        AdapterMode::AutoRoute
                    };
                }
                "dock" => {
                    if val.eq_ignore_ascii_case("floating") {
                        dock_kind = "floating";
                    } else if val.eq_ignore_ascii_case("taskbar_left") {
                        dock_kind = "taskbar_left";
                    } else {
                        dock_kind = "taskbar";
                    }
                }
                "float_x" => float_x = val.parse::<i32>().ok(),
                "float_y" => float_y = val.parse::<i32>().ok(),
                "taskbar_offset_x" => {
                    if let Ok(offset) = val.parse::<i32>() {
                        cfg.taskbar_offset_x = offset.clamp(-1600, 1600);
                    }
                }
                _ => {}
            }
        }

        if dock_kind == "floating"
            && let (Some(x), Some(y)) = (float_x, float_y)
        {
            cfg.dock_mode = DockMode::Floating { x, y };
        } else if dock_kind == "taskbar_left" {
            cfg.dock_mode = DockMode::TaskbarLeft;
        }
        cfg
    }

    pub fn serialize(&self) -> String {
        let unit = match self.unit_mode {
            UnitMode::BytesPerSec => "bytes",
            UnitMode::BitsPerSec => "bits",
        };
        let adapter = match self.adapter_mode {
            AdapterMode::AutoRoute => "auto".to_string(),
            AdapterMode::AllPhysical => "all_physical".to_string(),
            AdapterMode::Specific(luid) => format!("luid:{luid}"),
        };
        let (dock, fx, fy) = match self.dock_mode {
            DockMode::TaskbarTrayLeft => ("taskbar", 100, 100),
            DockMode::TaskbarLeft => ("taskbar_left", 100, 100),
            DockMode::Floating { x, y } => ("floating", x, y),
        };

        format!(
            "# NetSpeedMonitor local configuration\nenabled={}\npaused={}\nvisible={}\nshow_sys_stats={}\nunit={unit}\nadapter={adapter}\ndock={dock}\nfloat_x={fx}\nfloat_y={fy}\ntaskbar_offset_x={}\n",
            if self.enabled { 1 } else { 0 },
            if self.paused { 1 } else { 0 },
            if self.visible { 1 } else { 0 },
            if self.show_sys_stats { 1 } else { 0 },
            self.taskbar_offset_x
        )
    }

    pub fn save(&self) {
        let Some(path) = Self::config_path() else {
            return;
        };
        if let Some(parent) = path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let tmp_path = path.with_extension("ini.tmp");
        if fs::write(&tmp_path, self.serialize()).is_ok() {
            let _ = fs::rename(&tmp_path, &path);
        }
    }
}

const RUN_KEY_PATH: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
const APP_VALUE_NAME: &str = "NetSpeedMonitor";

fn to_wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

pub fn is_autostart_enabled() -> bool {
    let subkey = to_wide_null(RUN_KEY_PATH);
    let val_name = to_wide_null(APP_VALUE_NAME);
    let mut hkey: HKEY = std::ptr::null_mut();
    unsafe {
        if RegOpenKeyExW(
            HKEY_CURRENT_USER,
            subkey.as_ptr(),
            0,
            KEY_QUERY_VALUE,
            &mut hkey,
        ) != ERROR_SUCCESS
        {
            return false;
        }
        let mut reg_type = 0u32;
        let mut size = 0u32;
        let status = RegQueryValueExW(
            hkey,
            val_name.as_ptr(),
            std::ptr::null_mut(),
            &mut reg_type,
            std::ptr::null_mut(),
            &mut size,
        );
        RegCloseKey(hkey);
        status == ERROR_SUCCESS && reg_type == REG_SZ && size > 2
    }
}

pub fn set_autostart_enabled(enable: bool) -> bool {
    let subkey = to_wide_null(RUN_KEY_PATH);
    let val_name = to_wide_null(APP_VALUE_NAME);
    let mut hkey: HKEY = std::ptr::null_mut();
    unsafe {
        if RegOpenKeyExW(
            HKEY_CURRENT_USER,
            subkey.as_ptr(),
            0,
            KEY_SET_VALUE,
            &mut hkey,
        ) != ERROR_SUCCESS
        {
            return false;
        }
        let ok = if enable {
            let Ok(exe_path) = env::current_exe() else {
                RegCloseKey(hkey);
                return false;
            };
            let exe_str = exe_path.to_string_lossy();
            if exe_str.is_empty() || exe_str.contains('"') || exe_str.contains('\0') {
                RegCloseKey(hkey);
                return false;
            }
            let quoted = format!("\"{exe_str}\"");
            let wide = to_wide_null(&quoted);
            let bytes_len = (wide.len() * std::mem::size_of::<u16>()) as u32;
            RegSetValueExW(
                hkey,
                val_name.as_ptr(),
                0,
                REG_SZ,
                wide.as_ptr().cast(),
                bytes_len,
            ) == ERROR_SUCCESS
        } else {
            let status = RegDeleteValueW(hkey, val_name.as_ptr());
            status == ERROR_SUCCESS || status == 2
        };
        RegCloseKey(hkey);
        ok
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrips_taskbar_left_and_flags() {
        let cfg = AppConfig {
            enabled: true,
            paused: true,
            visible: false,
            show_sys_stats: false,
            unit_mode: UnitMode::BitsPerSec,
            adapter_mode: AdapterMode::Specific(42),
            dock_mode: DockMode::TaskbarLeft,
            taskbar_offset_x: 120,
        };
        let serialized = cfg.serialize();
        let parsed = AppConfig::parse_str(&serialized);
        assert!(parsed.enabled);
        assert!(parsed.paused);
        assert!(!parsed.visible);
        assert!(!parsed.show_sys_stats);
        assert_eq!(parsed.unit_mode, UnitMode::BitsPerSec);
        assert_eq!(parsed.adapter_mode, AdapterMode::Specific(42));
        assert_eq!(parsed.dock_mode, DockMode::TaskbarLeft);
        assert_eq!(parsed.taskbar_offset_x, 120);
    }
}
