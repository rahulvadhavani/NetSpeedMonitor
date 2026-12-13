#![cfg_attr(not(test), windows_subsystem = "windows")]

mod app;
mod compat;
mod config;
mod render;
mod speed;

use crate::render::GdiPlusToken;
use std::ptr::null_mut;
use windows_sys::Win32::Foundation::{CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE};
use windows_sys::Win32::UI::WindowsAndMessaging::{MB_ICONINFORMATION, MB_OK, MessageBoxW};

unsafe extern "system" {
    fn CreateMutexW(
        lpMutexAttributes: *const core::ffi::c_void,
        bInitialOwner: i32,
        lpName: *const u16,
    ) -> HANDLE;
}

fn to_wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn main() {
    compat::harden_dll_search_order();
    compat::enable_dpi_awareness();
    compat::enable_efficiency_mode();

    let mutex_name = to_wide_null("Local\\NetSpeedMonitor_SingleInstance_Mutex_v1");
    let mutex = unsafe { CreateMutexW(std::ptr::null(), 1, mutex_name.as_ptr()) };
    if !mutex.is_null() && unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
        let title = to_wide_null("NetSpeedMonitor");
        let body = to_wide_null(
            "NetSpeedMonitor is already running in your system tray.\nLeft-click its tray icon to Show/Hide, or right-click for options.",
        );
        unsafe {
            MessageBoxW(
                null_mut(),
                body.as_ptr(),
                title.as_ptr(),
                MB_OK | MB_ICONINFORMATION,
            );
            CloseHandle(mutex);
        }
        return;
    }

    let _gdiplus = GdiPlusToken::init();
    app::run_event_loop();

    if !mutex.is_null() {
        unsafe {
            CloseHandle(mutex);
        }
    }
}
