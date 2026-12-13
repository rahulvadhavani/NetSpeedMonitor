//! Runtime Win32 API compatibility & security helpers for Windows 7–11.
//! Resolves newer APIs dynamically via `GetProcAddress` and restricts DLL loading
//! to System32 to prevent DLL search-order hijacking (CWE-427).

use std::ptr::{null, null_mut};
use windows_sys::Win32::Foundation::{HANDLE, HWND};
use windows_sys::Win32::Graphics::Gdi::{
    GetDC, GetDeviceCaps, LOGPIXELSX, MONITOR_DEFAULTTONEAREST, MonitorFromWindow, ReleaseDC,
};
use windows_sys::Win32::System::LibraryLoader::{
    GetModuleHandleW, GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW,
};
use windows_sys::Win32::System::Threading::{
    BELOW_NORMAL_PRIORITY_CLASS, GetCurrentProcess, PROCESS_POWER_THROTTLING_CURRENT_VERSION,
    PROCESS_POWER_THROTTLING_EXECUTION_SPEED, PROCESS_POWER_THROTTLING_IGNORE_TIMER_RESOLUTION,
    PROCESS_POWER_THROTTLING_STATE, ProcessPowerThrottling, SetPriorityClass,
};

fn to_wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Restrict default DLL search paths to System32 (Windows 8+ / KB2533623 on Win7)
/// so untrusted working or download directories cannot hijack system DLL loads.
pub fn harden_dll_search_order() {
    unsafe {
        let k32_name = to_wide_null("kernel32.dll");
        let k32 = GetModuleHandleW(k32_name.as_ptr());
        if !k32.is_null()
            && let Some(proc) = GetProcAddress(k32, c"SetDefaultDllDirectories".as_ptr().cast())
        {
            let func: unsafe extern "system" fn(u32) -> i32 = std::mem::transmute(proc);
            let _ = func(LOAD_LIBRARY_SEARCH_SYSTEM32);
        }
    }
}

pub fn enable_dpi_awareness() {
    unsafe {
        let user32_name = to_wide_null("user32.dll");
        let user32 = GetModuleHandleW(user32_name.as_ptr());

        // Windows 10 v1703+ (Per-Monitor V2)
        if !user32.is_null()
            && let Some(proc) =
                GetProcAddress(user32, c"SetProcessDpiAwarenessContext".as_ptr().cast())
        {
            let func: unsafe extern "system" fn(isize) -> i32 = std::mem::transmute(proc);
            // DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2 = -4
            if func(-4) != 0 {
                return;
            }
        }

        // Windows 8.1+ (Per-Monitor V1) loaded strictly from System32
        let shcore_name = to_wide_null("shcore.dll");
        let shcore = LoadLibraryExW(
            shcore_name.as_ptr(),
            null_mut(),
            LOAD_LIBRARY_SEARCH_SYSTEM32,
        );
        if !shcore.is_null()
            && let Some(proc) = GetProcAddress(shcore, c"SetProcessDpiAwareness".as_ptr().cast())
        {
            let func: unsafe extern "system" fn(i32) -> i32 = std::mem::transmute(proc);
            // PROCESS_PER_MONITOR_DPI_AWARE = 2
            if func(2) == 0 {
                return;
            }
        }

        // Windows Vista / 7 / 8 fallback
        if !user32.is_null()
            && let Some(proc) = GetProcAddress(user32, c"SetProcessDPIAware".as_ptr().cast())
        {
            let func: unsafe extern "system" fn() -> i32 = std::mem::transmute(proc);
            let _ = func();
        }
    }
}

pub fn get_window_dpi(hwnd: HWND) -> u32 {
    unsafe {
        // Windows 10 v1607+
        let user32_name = to_wide_null("user32.dll");
        let user32 = GetModuleHandleW(user32_name.as_ptr());
        if !user32.is_null()
            && !hwnd.is_null()
            && let Some(proc) = GetProcAddress(user32, c"GetDpiForWindow".as_ptr().cast())
        {
            let func: unsafe extern "system" fn(HWND) -> u32 = std::mem::transmute(proc);
            let dpi = func(hwnd);
            if dpi >= 96 {
                return dpi.clamp(96, 480);
            }
        }

        // Windows 8.1+ fallback via shcore.dll
        let shcore_name = to_wide_null("shcore.dll");
        let shcore = GetModuleHandleW(shcore_name.as_ptr());
        if !shcore.is_null()
            && !hwnd.is_null()
            && let Some(proc) = GetProcAddress(shcore, c"GetDpiForMonitor".as_ptr().cast())
        {
            let hmon = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
            if !hmon.is_null() {
                let func: unsafe extern "system" fn(
                    *mut core::ffi::c_void,
                    i32,
                    *mut u32,
                    *mut u32,
                ) -> i32 = std::mem::transmute(proc);
                let mut dpi_x = 0u32;
                let mut dpi_y = 0u32;
                // MDT_EFFECTIVE_DPI = 0
                if func(hmon, 0, &mut dpi_x, &mut dpi_y) == 0 && dpi_x >= 96 {
                    return dpi_x.clamp(96, 480);
                }
            }
        }

        // Windows 7 / 8 fallback via GDI screen DC
        let hdc = GetDC(null_mut());
        if !hdc.is_null() {
            let dpi = GetDeviceCaps(hdc, LOGPIXELSX as i32);
            ReleaseDC(null_mut(), hdc);
            if dpi >= 96 {
                return (dpi as u32).clamp(96, 480);
            }
        }

        96
    }
}

pub fn enable_efficiency_mode() {
    unsafe {
        let proc = GetCurrentProcess();
        let _ = SetPriorityClass(proc, BELOW_NORMAL_PRIORITY_CLASS);

        // Windows 8+ / Windows 11 EcoQoS (safe no-op on Windows 7)
        let k32_name = to_wide_null("kernel32.dll");
        let k32 = GetModuleHandleW(k32_name.as_ptr());
        if !k32.is_null()
            && let Some(func_ptr) = GetProcAddress(k32, c"SetProcessInformation".as_ptr().cast())
        {
            let func: unsafe extern "system" fn(HANDLE, i32, *const core::ffi::c_void, u32) -> i32 =
                std::mem::transmute(func_ptr);
            let state = PROCESS_POWER_THROTTLING_STATE {
                Version: PROCESS_POWER_THROTTLING_CURRENT_VERSION,
                ControlMask: PROCESS_POWER_THROTTLING_EXECUTION_SPEED
                    | PROCESS_POWER_THROTTLING_IGNORE_TIMER_RESOLUTION,
                StateMask: PROCESS_POWER_THROTTLING_EXECUTION_SPEED
                    | PROCESS_POWER_THROTTLING_IGNORE_TIMER_RESOLUTION,
            };
            let _ = func(
                proc,
                ProcessPowerThrottling,
                (&state as *const PROCESS_POWER_THROTTLING_STATE).cast(),
                std::mem::size_of::<PROCESS_POWER_THROTTLING_STATE>() as u32,
            );
        }

        let _ = null::<u8>();
    }
}
