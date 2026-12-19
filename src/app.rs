use crate::config::{
    AdapterMode, AppConfig, DockMode, UnitMode, is_autostart_enabled, set_autostart_enabled,
};
use crate::render::{RenderFrame, RenderSurface, create_tray_icon, is_taskbar_light_theme};
use crate::speed::{
    SpeedSampler, SpeedSnapshot, SystemStatsSampler, SystemStatsSnapshot, active_adapter_label,
    format_speed, format_total_bytes, list_connected_adapters,
};
use std::ptr::{null, null_mut};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicIsize, Ordering};
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::{ERROR_SUCCESS, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_QUERY_VALUE, REG_DWORD, RegCloseKey, RegOpenKeyExW,
    RegQueryValueExW,
};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, SetProcessWorkingSetSize};
use windows_sys::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    ReleaseCapture, SetCapture, TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent,
};
use windows_sys::Win32::UI::Shell::{
    NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY, NOTIFYICONDATAW,
    QUNS_PRESENTATION_MODE, QUNS_RUNNING_D3D_FULL_SCREEN, SHQueryUserNotificationState,
    Shell_NotifyIconW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyIcon, DestroyMenu,
    DestroyWindow, DispatchMessageW, EVENT_OBJECT_HIDE, EVENT_OBJECT_SHOW, EVENT_SYSTEM_FOREGROUND,
    FindWindowExW, FindWindowW, GW_HWNDPREV, GetClassNameW, GetCursorPos, GetForegroundWindow,
    GetMessageW, GetShellWindow, GetSystemMetrics, GetWindow, GetWindowLongPtrW, GetWindowRect,
    HICON, HWND_TOPMOST, IDC_ARROW, IDOK, IsWindowVisible, KillTimer, LoadCursorW, LoadIconW,
    MA_NOACTIVATE, MB_ICONINFORMATION, MB_OK, MF_CHECKED, MF_SEPARATOR, MF_STRING, MF_UNCHECKED,
    MSG, MessageBoxW, PostMessageW, PostQuitMessage, RegisterClassExW, RegisterWindowMessageW,
    SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, SW_HIDE,
    SW_SHOWNA, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_SHOWWINDOW, SetCursor,
    SetForegroundWindow, SetTimer, SetWindowLongPtrW, SetWindowPos, ShowWindow, TPM_BOTTOMALIGN,
    TPM_LEFTALIGN, TPM_RETURNCMD, TPM_RIGHTBUTTON, TrackPopupMenu, TranslateMessage,
    WINEVENT_OUTOFCONTEXT, WINEVENT_SKIPOWNPROCESS, WM_CLOSE, WM_CREATE, WM_DESTROY,
    WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MBUTTONUP, WM_MOUSEACTIVATE, WM_MOUSEMOVE, WM_NCDESTROY,
    WM_NULL, WM_RBUTTONUP, WM_SETCURSOR, WM_SETTINGCHANGE, WM_TIMER, WM_USER, WNDCLASSEXW,
    WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

const WM_MOUSELEAVE: u32 = 0x02A3;

const WM_TRAY_ICON: u32 = WM_USER + 100;
const WM_ENSURE_TOPMOST: u32 = WM_USER + 101;
const WM_TRAY_OVERFLOW_CHANGED: u32 = WM_USER + 102;
const TIMER_SAMPLE_ID: usize = 1;
const WINDOWS_11_WIDGETS_RESERVE_DIP: f32 = 150.0;
const FULLSCREEN_HIDE_DELAY: Duration = Duration::from_millis(1500);
const FULLSCREEN_SHOW_DELAY: Duration = Duration::from_millis(500);

static OVERLAY_HWND: AtomicIsize = AtomicIsize::new(0);
static IS_WINDOWS_11_OR_LATER: OnceLock<bool> = OnceLock::new();

#[repr(C)]
struct OsVersionInfoW {
    size: u32,
    major: u32,
    minor: u32,
    build: u32,
    platform: u32,
    service_pack: [u16; 128],
}

#[link(name = "ntdll")]
unsafe extern "system" {
    fn RtlGetVersion(version_info: *mut OsVersionInfoW) -> i32;
}

#[derive(Default)]
struct FullscreenDebouncer {
    hidden: bool,
    fullscreen_since: Option<Instant>,
    windowed_since: Option<Instant>,
}

impl FullscreenDebouncer {
    fn update(&mut self, fullscreen: bool, now: Instant) -> bool {
        if fullscreen {
            self.windowed_since = None;
            if !self.hidden {
                let since = self.fullscreen_since.get_or_insert(now);
                if now.duration_since(*since) >= FULLSCREEN_HIDE_DELAY {
                    self.hidden = true;
                    self.fullscreen_since = None;
                }
            }
        } else {
            self.fullscreen_since = None;
            if self.hidden {
                let since = self.windowed_since.get_or_insert(now);
                if now.duration_since(*since) >= FULLSCREEN_SHOW_DELAY {
                    self.hidden = false;
                    self.windowed_since = None;
                }
            } else {
                self.windowed_since = None;
            }
        }
        self.hidden
    }
}

fn is_windows_11_or_later() -> bool {
    *IS_WINDOWS_11_OR_LATER.get_or_init(|| {
        let mut version = OsVersionInfoW {
            size: std::mem::size_of::<OsVersionInfoW>() as u32,
            major: 0,
            minor: 0,
            build: 0,
            platform: 0,
            service_pack: [0; 128],
        };
        unsafe {
            RtlGetVersion(&mut version);
        }
        version.major > 10 || (version.major == 10 && version.build >= 22_000)
    })
}

fn is_taskbar_widgets_enabled() -> bool {
    let key = to_wide_null("Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\Advanced");
    let value = to_wide_null("TaskbarDa");
    let mut hkey: HKEY = null_mut();
    unsafe {
        if RegOpenKeyExW(
            HKEY_CURRENT_USER,
            key.as_ptr(),
            0,
            KEY_QUERY_VALUE,
            &mut hkey,
        ) != ERROR_SUCCESS
        {
            return false;
        }

        let mut enabled = 0u32;
        let mut reg_type = 0u32;
        let mut size = std::mem::size_of::<u32>() as u32;
        let status = RegQueryValueExW(
            hkey,
            value.as_ptr(),
            null_mut(),
            &mut reg_type,
            (&mut enabled as *mut u32).cast(),
            &mut size,
        );
        RegCloseKey(hkey);
        status == ERROR_SUCCESS && reg_type == REG_DWORD && size == 4 && enabled != 0
    }
}

fn taskbar_left_origin(tray_left: i32, scale: f32, reserve_widgets: bool) -> i32 {
    let reserve = if reserve_widgets {
        WINDOWS_11_WIDGETS_RESERVE_DIP
    } else {
        0.0
    };
    tray_left + ((reserve + 6.0) * scale).round() as i32
}

const CMD_TOGGLE_ENABLED: u32 = 1000;
const CMD_TOGGLE_PAUSE: u32 = 1001;
const CMD_TOGGLE_SHOW: u32 = 1002;
const CMD_TOGGLE_SYS_STATS: u32 = 1003;
const CMD_UNIT_BYTES: u32 = 1004;
const CMD_UNIT_BITS: u32 = 1005;
const CMD_DOCK_TASKBAR_RIGHT: u32 = 1006;
const CMD_DOCK_TASKBAR_LEFT: u32 = 1013;
const CMD_DOCK_FLOATING: u32 = 1007;
const CMD_NUDGE_LEFT_10: u32 = 1008;
const CMD_NUDGE_RIGHT_10: u32 = 1009;
const CMD_NUDGE_LEFT_50: u32 = 1014;
const CMD_NUDGE_RIGHT_50: u32 = 1015;
const CMD_NUDGE_RESET: u32 = 1012;
const CMD_ADAPTER_AUTO: u32 = 1010;
const CMD_ADAPTER_ALL: u32 = 1011;
const CMD_AUTOSTART: u32 = 1020;
const CMD_STATUS_INFO: u32 = 1021;
const CMD_EXIT: u32 = 1099;
const CMD_ADAPTER_BASE: u32 = 2000;

const BASE_WIDTH_FULL_DIP: i32 = 136;
const BASE_WIDTH_COMPACT_DIP: i32 = 80;
const BASE_HEIGHT_DIP: i32 = 34;

fn to_wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn trim_working_set() {
    unsafe {
        let _ = SetProcessWorkingSetSize(GetCurrentProcess(), usize::MAX, usize::MAX);
    }
}

#[derive(Clone, PartialEq, Eq)]
struct RenderKey {
    up_text: String,
    down_text: String,
    cpu_text: String,
    mem_text: String,
    show_sys_stats: bool,
    light_theme: bool,
    hovered: bool,
    floating: bool,
    paused: bool,
    width: i32,
    height: i32,
    dpi: u32,
}

struct AppState {
    hwnd: HWND,
    config: AppConfig,
    sampler: SpeedSampler,
    snapshot: SpeedSnapshot,
    sys_sampler: SystemStatsSampler,
    sys_snapshot: SystemStatsSnapshot,
    surface: RenderSurface,
    last_render: Option<RenderKey>,
    last_tip: String,
    timer_running: bool,
    dpi: u32,
    width: i32,
    height: i32,
    light_theme: bool,
    hovered: bool,
    dragging: bool,
    drag_offset: POINT,
    tray_icon: HICON,
    tray_icon_active: bool,
    taskbar_created_msg: u32,
    fullscreen: FullscreenDebouncer,
}

impl AppState {
    fn new(hwnd: HWND, taskbar_created_msg: u32) -> Self {
        let config = AppConfig::load();
        let light_theme = is_taskbar_light_theme();
        let mut sampler = SpeedSampler::new();
        let mut sys_sampler = SystemStatsSampler::new();
        let (snapshot, sys_snapshot) = if config.enabled && !config.paused {
            (sampler.sample(&config.adapter_mode), sys_sampler.sample())
        } else {
            (SpeedSnapshot::default(), SystemStatsSnapshot::default())
        };
        let dpi = query_taskbar_dpi(hwnd);
        let (width, height) = scaled_size(dpi, config.show_sys_stats);
        let is_active = config.enabled && !config.paused;
        let tray_icon = create_tray_icon(light_theme, is_active);

        Self {
            hwnd,
            config,
            sampler,
            snapshot,
            sys_sampler,
            sys_snapshot,
            surface: RenderSurface::new(),
            last_render: None,
            last_tip: String::new(),
            timer_running: false,
            dpi,
            width,
            height,
            light_theme,
            hovered: false,
            dragging: false,
            drag_offset: POINT { x: 0, y: 0 },
            tray_icon,
            tray_icon_active: is_active,
            taskbar_created_msg,
            fullscreen: FullscreenDebouncer::default(),
        }
    }

    fn is_monitoring_active(&self) -> bool {
        self.config.enabled && !self.config.paused
    }

    fn is_overlay_wanted(&self) -> bool {
        self.config.enabled && self.config.visible
    }

    fn display_strings(&self) -> (String, String, String, String) {
        if !self.config.enabled {
            (
                "Off".to_string(),
                "Off".to_string(),
                "--%".to_string(),
                "--%".to_string(),
            )
        } else if self.config.paused {
            (
                "Paused".to_string(),
                "Paused".to_string(),
                "--%".to_string(),
                "--%".to_string(),
            )
        } else {
            (
                format_speed(self.snapshot.up_bytes_per_sec, self.config.unit_mode),
                format_speed(self.snapshot.down_bytes_per_sec, self.config.unit_mode),
                format!("{}%", self.sys_snapshot.cpu_percent),
                format!("{}%", self.sys_snapshot.mem_percent),
            )
        }
    }

    fn update_timer_state(&mut self) {
        let should_run = self.is_monitoring_active();
        if should_run && !self.timer_running {
            unsafe {
                SetTimer(self.hwnd, TIMER_SAMPLE_ID, 1000, None);
            }
            self.timer_running = true;
        } else if !should_run && self.timer_running {
            unsafe {
                KillTimer(self.hwnd, TIMER_SAMPLE_ID);
            }
            self.timer_running = false;
        }
    }

    fn refresh_tray_icon_appearance(&mut self, force_add: bool) {
        let active = self.is_monitoring_active();
        if active != self.tray_icon_active {
            let new_icon = create_tray_icon(self.light_theme, active);
            if !new_icon.is_null() {
                if !self.tray_icon.is_null() {
                    unsafe { DestroyIcon(self.tray_icon) };
                }
                self.tray_icon = new_icon;
                self.tray_icon_active = active;
            }
        }
        self.add_or_update_tray(!force_add, force_add);
    }

    fn add_or_update_tray(&mut self, modify: bool, force: bool) {
        let (up_str, down_str, cpu_str, mem_str) = self.display_strings();
        let status_label = if !self.config.enabled {
            "Disabled"
        } else if self.config.paused {
            "Paused"
        } else if self.config.visible {
            "Active"
        } else {
            "Background"
        };

        let tip_text = if self.is_monitoring_active() {
            if self.config.show_sys_stats {
                format!(
                    "NetSpeedMonitor ({status_label})\n↑ {up_str}  ↓ {down_str} | CPU {cpu_str}  MEM {mem_str}"
                )
            } else {
                format!("NetSpeedMonitor ({status_label})\n↑ {up_str}  ↓ {down_str}")
            }
        } else {
            format!("NetSpeedMonitor ({status_label})\nRight-click to Enable/Resume")
        };

        if !force && tip_text == self.last_tip {
            return;
        }
        self.last_tip = tip_text.clone();

        let mut nid: NOTIFYICONDATAW = unsafe { std::mem::zeroed() };
        nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
        nid.hWnd = self.hwnd;
        nid.uID = 1;
        nid.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
        nid.uCallbackMessage = WM_TRAY_ICON;
        nid.hIcon = self.tray_icon;

        let wide: Vec<u16> = tip_text.encode_utf16().take(127).collect();
        for (dst, src) in nid.szTip.iter_mut().zip(wide.iter()) {
            *dst = *src;
        }

        let msg = if modify { NIM_MODIFY } else { NIM_ADD };
        unsafe {
            Shell_NotifyIconW(msg, &nid);
        }
    }

    fn remove_tray(&self) {
        let mut nid: NOTIFYICONDATAW = unsafe { std::mem::zeroed() };
        nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
        nid.hWnd = self.hwnd;
        nid.uID = 1;
        unsafe {
            Shell_NotifyIconW(NIM_DELETE, &nid);
        }
    }

    fn set_enabled(&mut self, enable: bool) {
        self.config.enabled = enable;
        if enable {
            self.config.paused = false;
            self.sampler.reset_baseline();
            self.sys_sampler.reset_baseline();
            self.snapshot = self.sampler.sample(&self.config.adapter_mode);
            self.sys_snapshot = self.sys_sampler.sample();
        }
        self.config.save();
        self.last_render = None;
        self.update_timer_state();
        self.sync_position_and_visibility();
        self.redraw(true);
        self.refresh_tray_icon_appearance(false);
        if !enable {
            self.surface.release();
            trim_working_set();
        }
    }

    fn set_paused(&mut self, pause: bool) {
        if !self.config.enabled && !pause {
            self.set_enabled(true);
            return;
        }
        self.config.paused = pause;
        if !pause {
            self.sampler.reset_baseline();
            self.sys_sampler.reset_baseline();
            self.snapshot = self.sampler.sample(&self.config.adapter_mode);
            self.sys_snapshot = self.sys_sampler.sample();
        }
        self.config.save();
        self.last_render = None;
        self.update_timer_state();
        self.redraw(true);
        self.refresh_tray_icon_appearance(false);
        if pause {
            trim_working_set();
        }
    }

    fn set_visible(&mut self, visible: bool) {
        self.config.visible = visible;
        if visible && !self.config.enabled {
            self.config.enabled = true;
            self.config.paused = false;
            self.sampler.reset_baseline();
            self.sys_sampler.reset_baseline();
        }
        self.config.save();
        self.last_render = None;
        self.update_timer_state();
        self.sync_position_and_visibility();
        if visible {
            self.redraw(true);
        } else {
            self.surface.release();
            trim_working_set();
        }
        self.refresh_tray_icon_appearance(false);
    }

    fn raise_topmost(&self) {
        if !self.is_overlay_wanted() || self.fullscreen.hidden {
            return;
        }
        unsafe {
            SetWindowPos(
                self.hwnd,
                HWND_TOPMOST,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            );
        }
    }

    fn sync_position_and_visibility(&mut self) {
        if !self.is_overlay_wanted() {
            unsafe {
                ShowWindow(self.hwnd, SW_HIDE);
            }
            return;
        }

        if tray_overflow_overlaps(self.hwnd) {
            unsafe {
                ShowWindow(self.hwnd, SW_HIDE);
            }
            return;
        }

        let target_mon_hwnd = match self.config.dock_mode {
            DockMode::TaskbarTrayLeft | DockMode::TaskbarLeft => {
                let tray_cls = to_wide_null("Shell_TrayWnd");
                let tray = unsafe { FindWindowW(tray_cls.as_ptr(), null()) };
                if !tray.is_null() { tray } else { self.hwnd }
            }
            DockMode::Floating { .. } => self.hwnd,
        };

        let was_fullscreen = self.fullscreen.hidden;
        if self.fullscreen.update(
            is_fullscreen_active(self.hwnd, target_mon_hwnd),
            Instant::now(),
        ) {
            unsafe {
                ShowWindow(self.hwnd, SW_HIDE);
            }
            return;
        }
        if was_fullscreen {
            self.last_render = None;
        }

        match self.config.dock_mode {
            DockMode::TaskbarTrayLeft | DockMode::TaskbarLeft => {
                let Some((x, y, dpi, taskbar_visible, tray_hwnd)) =
                    compute_taskbar_slot(&self.config)
                else {
                    unsafe {
                        ShowWindow(self.hwnd, SW_HIDE);
                    }
                    return;
                };
                if !taskbar_visible {
                    unsafe {
                        ShowWindow(self.hwnd, SW_HIDE);
                    }
                    return;
                }

                let (target_w, target_h) = scaled_size(dpi, self.config.show_sys_stats);
                if dpi != self.dpi || target_w != self.width || target_h != self.height {
                    self.dpi = dpi;
                    self.width = target_w;
                    self.height = target_h;
                    self.last_render = None;
                }

                let mut cur_rect: RECT = unsafe { std::mem::zeroed() };
                unsafe {
                    GetWindowRect(self.hwnd, &mut cur_rect);
                }
                let need_move = cur_rect.left != x
                    || cur_rect.top != y
                    || (cur_rect.right - cur_rect.left) != self.width
                    || (cur_rect.bottom - cur_rect.top) != self.height;
                let was_visible = unsafe { IsWindowVisible(self.hwnd) != 0 };
                let need_topmost = !was_visible || is_window_behind(self.hwnd, tray_hwnd);

                if need_move || need_topmost {
                    let mut flags = SWP_NOACTIVATE;
                    if !was_visible {
                        flags |= SWP_SHOWWINDOW;
                    }
                    if !need_move {
                        flags |= SWP_NOMOVE | SWP_NOSIZE;
                    }
                    unsafe {
                        SetWindowPos(
                            self.hwnd,
                            HWND_TOPMOST,
                            x,
                            y,
                            self.width,
                            self.height,
                            flags,
                        );
                    }
                }
            }
            DockMode::Floating { x, y } => {
                let (target_w, target_h) = scaled_size(self.dpi, self.config.show_sys_stats);
                let size_changed = target_w != self.width || target_h != self.height;
                if size_changed {
                    self.width = target_w;
                    self.height = target_h;
                    self.last_render = None;
                }
                let (cx, cy) = clamp_to_virtual_screen(x, y, self.width, self.height);
                if cx != x || cy != y {
                    self.config.dock_mode = DockMode::Floating { x: cx, y: cy };
                }
                let was_visible = unsafe { IsWindowVisible(self.hwnd) != 0 };
                if !was_visible || size_changed || cx != x || cy != y {
                    let mut flags = SWP_NOACTIVATE;
                    if !was_visible {
                        flags |= SWP_SHOWWINDOW;
                    }
                    unsafe {
                        SetWindowPos(
                            self.hwnd,
                            HWND_TOPMOST,
                            cx,
                            cy,
                            self.width,
                            self.height,
                            flags,
                        );
                    }
                }
            }
        }
    }

    fn redraw(&mut self, force: bool) {
        if !self.is_overlay_wanted() || self.fullscreen.hidden {
            return;
        }
        let (up_str, down_str, cpu_str, mem_str) = self.display_strings();
        let floating = matches!(self.config.dock_mode, DockMode::Floating { .. });
        let key = RenderKey {
            up_text: up_str.clone(),
            down_text: down_str.clone(),
            cpu_text: cpu_str.clone(),
            mem_text: mem_str.clone(),
            show_sys_stats: self.config.show_sys_stats,
            light_theme: self.light_theme,
            hovered: self.hovered,
            floating,
            paused: self.config.paused,
            width: self.width,
            height: self.height,
            dpi: self.dpi,
        };

        if !force && self.last_render.as_ref() == Some(&key) {
            return;
        }
        self.last_render = Some(key);

        self.surface.render(RenderFrame {
            hwnd: self.hwnd,
            width: self.width,
            height: self.height,
            dpi: self.dpi,
            up_text: &up_str,
            down_text: &down_str,
            cpu_text: &cpu_str,
            mem_text: &mem_str,
            show_sys_stats: self.config.show_sys_stats,
            light_theme: self.light_theme,
            hovered: self.hovered,
            floating,
            paused: self.config.paused,
        });
    }

    fn sample_and_refresh(&mut self) {
        if !self.is_monitoring_active() {
            return;
        }
        self.snapshot = self.sampler.sample(&self.config.adapter_mode);
        self.sys_snapshot = self.sys_sampler.sample();
        self.sync_position_and_visibility();
        self.redraw(false);
        self.add_or_update_tray(true, false);
    }

    fn show_context_menu(&mut self) {
        unsafe {
            let hmenu = CreatePopupMenu();
            if hmenu.is_null() {
                return;
            }

            let add_item = |id: u32, text: &str, checked: bool| {
                let w = to_wide_null(text);
                let mut flags = MF_STRING;
                if checked {
                    flags |= MF_CHECKED;
                } else {
                    flags |= MF_UNCHECKED;
                }
                AppendMenuW(hmenu, flags, id as usize, w.as_ptr());
            };

            let add_sep = || {
                AppendMenuW(hmenu, MF_SEPARATOR, 0, null());
            };

            add_item(
                CMD_TOGGLE_ENABLED,
                if self.config.enabled {
                    "Enabled (Click to Disable)"
                } else {
                    "Disabled (Click to Enable)"
                },
                self.config.enabled,
            );
            add_item(
                CMD_TOGGLE_PAUSE,
                if self.config.paused {
                    "Resume Monitoring"
                } else {
                    "Pause Monitoring"
                },
                self.config.paused,
            );
            add_item(
                CMD_TOGGLE_SHOW,
                if self.config.visible {
                    "Show Speed Overlay (Hide to Background)"
                } else {
                    "Show Speed Overlay"
                },
                self.config.visible,
            );
            add_item(
                CMD_TOGGLE_SYS_STATS,
                "Show CPU && Memory %",
                self.config.show_sys_stats,
            );

            add_sep();
            add_item(
                CMD_UNIT_BYTES,
                "Units: KB/s, MB/s (Bytes)",
                self.config.unit_mode == UnitMode::BytesPerSec,
            );
            add_item(
                CMD_UNIT_BITS,
                "Units: Kbps, Mbps (Bits)",
                self.config.unit_mode == UnitMode::BitsPerSec,
            );
            add_sep();
            let is_right_dock = matches!(self.config.dock_mode, DockMode::TaskbarTrayLeft);
            let is_left_dock = matches!(self.config.dock_mode, DockMode::TaskbarLeft);
            let is_taskbar_dock = is_right_dock || is_left_dock;
            add_item(
                CMD_DOCK_TASKBAR_RIGHT,
                "Position: Taskbar (Right - Next to Tray)",
                is_right_dock,
            );
            add_item(
                CMD_DOCK_TASKBAR_LEFT,
                "Position: Taskbar (Left Side)",
                is_left_dock,
            );
            add_item(
                CMD_DOCK_FLOATING,
                "Position: Floating (Draggable)",
                !is_taskbar_dock,
            );
            if is_taskbar_dock {
                add_item(CMD_NUDGE_LEFT_10, "  Nudge Left (-10px)", false);
                add_item(CMD_NUDGE_RIGHT_10, "  Nudge Right (+10px)", false);
                add_item(CMD_NUDGE_LEFT_50, "  Nudge Left (-50px)", false);
                add_item(CMD_NUDGE_RIGHT_50, "  Nudge Right (+50px)", false);
                if self.config.taskbar_offset_x != 0 {
                    add_item(CMD_NUDGE_RESET, "  Reset Taskbar Offset", false);
                }
            }
            add_sep();
            add_item(
                CMD_ADAPTER_AUTO,
                "Adapter: Auto (Active Internet Route)",
                matches!(self.config.adapter_mode, AdapterMode::AutoRoute),
            );
            add_item(
                CMD_ADAPTER_ALL,
                "Adapter: All Physical NICs",
                matches!(self.config.adapter_mode, AdapterMode::AllPhysical),
            );

            let listed_adapters = list_connected_adapters();
            for (i, adapter) in listed_adapters.iter().take(12).enumerate() {
                let checked = matches!(self.config.adapter_mode, AdapterMode::Specific(l) if l == adapter.luid);
                let safe_name = sanitize_menu_label(&adapter.name, 64);
                let label = format!("  {safe_name}");
                add_item(CMD_ADAPTER_BASE + i as u32, &label, checked);
            }

            add_sep();
            add_item(CMD_AUTOSTART, "Start with Windows", is_autostart_enabled());
            add_item(CMD_STATUS_INFO, "Status & Local Security Info...", false);
            add_sep();
            add_item(CMD_EXIT, "Exit", false);

            let mut pt: POINT = std::mem::zeroed();
            GetCursorPos(&mut pt);
            SetForegroundWindow(self.hwnd);
            let cmd = TrackPopupMenu(
                hmenu,
                TPM_LEFTALIGN | TPM_BOTTOMALIGN | TPM_RETURNCMD | TPM_RIGHTBUTTON,
                pt.x,
                pt.y,
                0,
                self.hwnd,
                null(),
            ) as u32;
            PostMessageW(self.hwnd, WM_NULL, 0, 0);
            DestroyMenu(hmenu);

            match cmd {
                0 => {}
                CMD_TOGGLE_ENABLED => self.set_enabled(!self.config.enabled),
                CMD_TOGGLE_PAUSE => self.set_paused(!self.config.paused),
                CMD_TOGGLE_SHOW => self.set_visible(!self.config.visible),
                CMD_TOGGLE_SYS_STATS => {
                    self.config.show_sys_stats = !self.config.show_sys_stats;
                    self.config.save();
                    self.last_render = None;
                    self.sync_position_and_visibility();
                    self.redraw(true);
                    self.add_or_update_tray(true, false);
                }
                CMD_UNIT_BYTES => {
                    self.config.unit_mode = UnitMode::BytesPerSec;
                    self.config.save();
                    self.redraw(true);
                    self.add_or_update_tray(true, false);
                }
                CMD_UNIT_BITS => {
                    self.config.unit_mode = UnitMode::BitsPerSec;
                    self.config.save();
                    self.redraw(true);
                    self.add_or_update_tray(true, false);
                }
                CMD_DOCK_TASKBAR_RIGHT => {
                    self.config.dock_mode = DockMode::TaskbarTrayLeft;
                    self.config.taskbar_offset_x = 0;
                    self.config.save();
                    self.sync_position_and_visibility();
                    self.redraw(true);
                }
                CMD_DOCK_TASKBAR_LEFT => {
                    self.config.dock_mode = DockMode::TaskbarLeft;
                    self.config.taskbar_offset_x = 0;
                    self.config.save();
                    self.sync_position_and_visibility();
                    self.redraw(true);
                }
                CMD_DOCK_FLOATING => {
                    let mut r: RECT = std::mem::zeroed();
                    GetWindowRect(self.hwnd, &mut r);
                    let fx = if r.left > 0 { r.left } else { 80 };
                    let fy = if r.top > 40 { r.top - 60 } else { 80 };
                    self.config.dock_mode = DockMode::Floating { x: fx, y: fy };
                    self.config.save();
                    self.sync_position_and_visibility();
                    self.redraw(true);
                }
                CMD_NUDGE_LEFT_10 => {
                    self.config.taskbar_offset_x =
                        (self.config.taskbar_offset_x - 10).clamp(-1600, 1600);
                    self.config.save();
                    self.sync_position_and_visibility();
                }
                CMD_NUDGE_RIGHT_10 => {
                    self.config.taskbar_offset_x =
                        (self.config.taskbar_offset_x + 10).clamp(-1600, 1600);
                    self.config.save();
                    self.sync_position_and_visibility();
                }
                CMD_NUDGE_LEFT_50 => {
                    self.config.taskbar_offset_x =
                        (self.config.taskbar_offset_x - 50).clamp(-1600, 1600);
                    self.config.save();
                    self.sync_position_and_visibility();
                }
                CMD_NUDGE_RIGHT_50 => {
                    self.config.taskbar_offset_x =
                        (self.config.taskbar_offset_x + 50).clamp(-1600, 1600);
                    self.config.save();
                    self.sync_position_and_visibility();
                }
                CMD_NUDGE_RESET => {
                    self.config.taskbar_offset_x = 0;
                    self.config.save();
                    self.sync_position_and_visibility();
                }
                CMD_ADAPTER_AUTO => {
                    self.config.adapter_mode = AdapterMode::AutoRoute;
                    self.config.save();
                    self.sampler.reset_baseline();
                    self.sample_and_refresh();
                }
                CMD_ADAPTER_ALL => {
                    self.config.adapter_mode = AdapterMode::AllPhysical;
                    self.config.save();
                    self.sampler.reset_baseline();
                    self.sample_and_refresh();
                }
                CMD_AUTOSTART => {
                    let next = !is_autostart_enabled();
                    let _ = set_autostart_enabled(next);
                }
                CMD_STATUS_INFO => {
                    let (up_s, down_s, cpu_s, mem_s) = self.display_strings();
                    let sess_down = format_total_bytes(self.snapshot.session_down_bytes);
                    let sess_up = format_total_bytes(self.snapshot.session_up_bytes);
                    let mem_used_s = format_total_bytes(self.sys_snapshot.mem_used_bytes);
                    let mem_total_s = format_total_bytes(self.sys_snapshot.mem_total_bytes);
                    let adapter_name = active_adapter_label(&self.config.adapter_mode);
                    let state_str = if !self.config.enabled {
                        "Disabled (0% CPU / idle)"
                    } else if self.config.paused {
                        "Paused (0% CPU / idle)"
                    } else if self.config.visible {
                        "Active & Visible"
                    } else {
                        "Active in Background (Overlay Hidden)"
                    };
                    let msg = format!(
                        "State: {}\nActive Adapter: {}\n\nLive Upload: {}\nLive Download: {}\nCPU Usage: {}\nMemory Usage: {} ({} / {})\n\nSession Uploaded: {}\nSession Downloaded: {}\n\nControls:\n• Left-click tray icon: Show / Hide overlay (runs in background)\n• Middle-click tray icon: Pause / Resume\n• Right-click tray or overlay: Enable/Disable, CPU/MEM toggle & settings\n\nSecurity & Accuracy:\n• Reads Windows kernel counters (GetIfTable2, GetSystemTimes, GlobalMemoryStatusEx).\n• Zero network sockets, zero telemetry, 100% local.",
                        state_str,
                        adapter_name,
                        up_s,
                        down_s,
                        cpu_s,
                        mem_s,
                        mem_used_s,
                        mem_total_s,
                        sess_up,
                        sess_down
                    );
                    let title = to_wide_null("NetSpeedMonitor — Status");
                    let body = to_wide_null(&msg);
                    let _ = MessageBoxW(
                        self.hwnd,
                        body.as_ptr(),
                        title.as_ptr(),
                        MB_OK | MB_ICONINFORMATION,
                    ) == IDOK;
                }
                CMD_EXIT => {
                    DestroyWindow(self.hwnd);
                }
                c if c >= CMD_ADAPTER_BASE => {
                    let idx = (c - CMD_ADAPTER_BASE) as usize;
                    if let Some(a) = listed_adapters.get(idx) {
                        self.config.adapter_mode = AdapterMode::Specific(a.luid);
                        self.config.save();
                        self.sampler.reset_baseline();
                        self.sample_and_refresh();
                    }
                }
                _ => {}
            }
        }
    }
}

impl Drop for AppState {
    fn drop(&mut self) {
        self.remove_tray();
        if !self.tray_icon.is_null() {
            unsafe {
                DestroyIcon(self.tray_icon);
            }
        }
    }
}

fn sanitize_menu_label(raw: &str, max_chars: usize) -> String {
    let mut out = String::with_capacity(raw.len().min(max_chars));
    for (count, ch) in raw.chars().filter(|c| !c.is_control()).enumerate() {
        if count >= max_chars {
            out.push('…');
            break;
        }
        if ch == '&' {
            out.push_str("&&");
        } else {
            out.push(ch);
        }
    }
    out
}

fn clamp_to_virtual_screen(x: i32, y: i32, width: i32, height: i32) -> (i32, i32) {
    unsafe {
        let vx = GetSystemMetrics(SM_XVIRTUALSCREEN);
        let vy = GetSystemMetrics(SM_YVIRTUALSCREEN);
        let vw = GetSystemMetrics(SM_CXVIRTUALSCREEN);
        let vh = GetSystemMetrics(SM_CYVIRTUALSCREEN);
        if vw <= 0 || vh <= 0 {
            return (x, y);
        }
        let max_x = (vx + vw - width.max(1)).max(vx);
        let max_y = (vy + vh - height.max(1)).max(vy);
        (x.clamp(vx, max_x), y.clamp(vy, max_y))
    }
}

fn scaled_size(dpi: u32, show_sys_stats: bool) -> (i32, i32) {
    let scale = (dpi as f32 / 96.0).max(1.0);
    let base_w = if show_sys_stats {
        BASE_WIDTH_FULL_DIP
    } else {
        BASE_WIDTH_COMPACT_DIP
    };
    (
        (base_w as f32 * scale).round() as i32,
        (BASE_HEIGHT_DIP as f32 * scale).round() as i32,
    )
}

fn query_taskbar_dpi(fallback_hwnd: HWND) -> u32 {
    unsafe {
        let tray_cls = to_wide_null("Shell_TrayWnd");
        let tray = FindWindowW(tray_cls.as_ptr(), null());
        let target = if !tray.is_null() { tray } else { fallback_hwnd };
        crate::compat::get_window_dpi(target)
    }
}

fn compute_taskbar_slot(config: &AppConfig) -> Option<(i32, i32, u32, bool, HWND)> {
    unsafe {
        let tray_cls = to_wide_null("Shell_TrayWnd");
        let tray_hwnd = FindWindowW(tray_cls.as_ptr(), null());
        if tray_hwnd.is_null() {
            return None;
        }
        let taskbar_visible = IsWindowVisible(tray_hwnd) != 0;
        let mut tray_rect: RECT = std::mem::zeroed();
        if GetWindowRect(tray_hwnd, &mut tray_rect) == 0 {
            return None;
        }
        let tray_h = tray_rect.bottom - tray_rect.top;
        let tray_w = tray_rect.right - tray_rect.left;
        if tray_h <= 4 || tray_w <= 4 {
            return None;
        }

        let dpi = crate::compat::get_window_dpi(tray_hwnd);
        let scale = dpi as f32 / 96.0;
        let (widget_w, widget_h) = scaled_size(dpi, config.show_sys_stats);

        let gap = (6.0 * scale).round() as i32;
        let offset_px = (config.taskbar_offset_x as f32 * scale).round() as i32;

        let notify_cls = to_wide_null("TrayNotifyWnd");
        let notify_hwnd = FindWindowExW(tray_hwnd, null_mut(), notify_cls.as_ptr(), null());
        let mut notify_rect: RECT = std::mem::zeroed();
        let has_notify = !notify_hwnd.is_null()
            && GetWindowRect(notify_hwnd, &mut notify_rect) != 0
            && notify_rect.right > notify_rect.left
            && notify_rect.bottom > notify_rect.top;

        let is_vertical = tray_h > tray_w;
        let (x, y) = if is_vertical {
            // Vertical taskbar (Windows 7/8/10 left/right edge)
            let cx = tray_rect.left + (tray_w - widget_w) / 2;
            let cy = match config.dock_mode {
                DockMode::TaskbarLeft => tray_rect.top + gap + offset_px,
                DockMode::TaskbarTrayLeft | DockMode::Floating { .. } => {
                    let anchor_bottom = if has_notify && notify_rect.top > tray_rect.top {
                        notify_rect.top
                    } else {
                        tray_rect.bottom - (140.0 * scale).round() as i32
                    };
                    (anchor_bottom - widget_h - gap + offset_px).clamp(
                        tray_rect.top,
                        (tray_rect.bottom - widget_h).max(tray_rect.top),
                    )
                }
            };
            (cx, cy)
        } else {
            let cx = match config.dock_mode {
                DockMode::TaskbarLeft => {
                    let reserve_widgets = is_windows_11_or_later() && is_taskbar_widgets_enabled();
                    (taskbar_left_origin(tray_rect.left, scale, reserve_widgets) + offset_px).clamp(
                        tray_rect.left,
                        (tray_rect.right - widget_w).max(tray_rect.left),
                    )
                }
                DockMode::TaskbarTrayLeft | DockMode::Floating { .. } => {
                    let anchor_right = if has_notify && notify_rect.left > tray_rect.left {
                        notify_rect.left
                    } else {
                        tray_rect.right - (240.0 * scale).round() as i32
                    };
                    (anchor_right - widget_w - gap + offset_px).clamp(
                        tray_rect.left,
                        (tray_rect.right - widget_w).max(tray_rect.left),
                    )
                }
            };
            let cy = tray_rect.top + (tray_h - widget_h) / 2;
            (cx, cy)
        };

        let mut hidden_offscreen = tray_h < 12 || tray_w < 12;
        let hmon = MonitorFromWindow(tray_hwnd, MONITOR_DEFAULTTONEAREST);
        if !hmon.is_null() {
            let mut mi: MONITORINFO = std::mem::zeroed();
            mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
            if GetMonitorInfoW(hmon, &mut mi) != 0
                && (tray_rect.top >= mi.rcMonitor.bottom - 4
                    || tray_rect.bottom <= mi.rcMonitor.top + 4
                    || tray_rect.left >= mi.rcMonitor.right - 4
                    || tray_rect.right <= mi.rcMonitor.left + 4)
            {
                hidden_offscreen = true;
            }
        }
        Some((x, y, dpi, taskbar_visible && !hidden_offscreen, tray_hwnd))
    }
}

fn is_window_behind(hwnd: HWND, target_hwnd: HWND) -> bool {
    if hwnd.is_null() || target_hwnd.is_null() {
        return false;
    }
    unsafe {
        let mut cur = GetWindow(target_hwnd, GW_HWNDPREV);
        let mut steps = 0;
        while !cur.is_null() && steps < 512 {
            if cur == hwnd {
                return false;
            }
            cur = GetWindow(cur, GW_HWNDPREV);
            steps += 1;
        }
        true
    }
}

fn rectangles_intersect(a: &RECT, b: &RECT) -> bool {
    a.left < b.right && b.left < a.right && a.top < b.bottom && b.top < a.bottom
}

fn tray_overflow_overlaps(overlay_hwnd: HWND) -> bool {
    const OVERFLOW_WINDOW_CLASSES: [&str; 2] = [
        "NotifyIconOverflowWindow",
        "TopLevelWindowForOverflowXamlIsland",
    ];

    unsafe {
        let mut overlay_rect: RECT = std::mem::zeroed();
        if GetWindowRect(overlay_hwnd, &mut overlay_rect) == 0 {
            return false;
        }

        OVERFLOW_WINDOW_CLASSES.iter().any(|class| {
            let class_name = to_wide_null(class);
            let popup = FindWindowW(class_name.as_ptr(), null());
            if popup.is_null() || IsWindowVisible(popup) == 0 {
                return false;
            }
            let mut popup_rect: RECT = std::mem::zeroed();
            GetWindowRect(popup, &mut popup_rect) != 0
                && rectangles_intersect(&overlay_rect, &popup_rect)
        })
    }
}

fn is_fullscreen_active(self_hwnd: HWND, target_mon_hwnd: HWND) -> bool {
    let mut state = 0i32;
    let hr = unsafe { SHQueryUserNotificationState(&mut state) };
    if hr == 0 && (state == QUNS_RUNNING_D3D_FULL_SCREEN || state == QUNS_PRESENTATION_MODE) {
        return true;
    }

    // Also detect borderless fullscreen & browser F11/YouTube fullscreen windows covering the monitor.
    unsafe {
        let fg = GetForegroundWindow();
        if fg.is_null() || fg == self_hwnd || fg == GetShellWindow() || IsWindowVisible(fg) == 0 {
            return false;
        }

        let mut cls_buf = [0u16; 64];
        let cls_len = GetClassNameW(fg, cls_buf.as_mut_ptr(), cls_buf.len() as i32);
        if cls_len > 0 {
            let cls = String::from_utf16_lossy(&cls_buf[..cls_len as usize]);
            if matches!(
                cls.as_str(),
                "Progman"
                    | "WorkerW"
                    | "Shell_TrayWnd"
                    | "Shell_SecondaryTrayWnd"
                    | "Windows.UI.Core.CoreWindow"
            ) {
                return false;
            }
        }

        let fg_mon = MonitorFromWindow(fg, MONITOR_DEFAULTTONEAREST);
        let target_mon = MonitorFromWindow(target_mon_hwnd, MONITOR_DEFAULTTONEAREST);
        if fg_mon.is_null() || fg_mon != target_mon {
            return false;
        }

        let mut fg_rect: RECT = std::mem::zeroed();
        let mut mi: MONITORINFO = std::mem::zeroed();
        mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
        if GetWindowRect(fg, &mut fg_rect) == 0 || GetMonitorInfoW(fg_mon, &mut mi) == 0 {
            return false;
        }

        fg_rect.left <= mi.rcMonitor.left
            && fg_rect.top <= mi.rcMonitor.top
            && fg_rect.right >= mi.rcMonitor.right
            && fg_rect.bottom >= mi.rcMonitor.bottom
    }
}

unsafe extern "system" fn win_event_proc(
    _hook: HWINEVENTHOOK,
    _event: u32,
    _hwnd: HWND,
    _id_object: i32,
    _id_child: i32,
    _event_thread: u32,
    _event_time: u32,
) {
    let raw = OVERLAY_HWND.load(Ordering::Relaxed);
    if raw != 0 {
        unsafe {
            PostMessageW(raw as HWND, WM_ENSURE_TOPMOST, 0, 0);
        }
    }
}

unsafe extern "system" fn tray_overflow_event_proc(
    _hook: HWINEVENTHOOK,
    _event: u32,
    hwnd: HWND,
    _id_object: i32,
    id_child: i32,
    _event_thread: u32,
    _event_time: u32,
) {
    if hwnd.is_null() || id_child != 0 {
        return;
    }

    let mut class_buf = [0u16; 64];
    let class_len = unsafe { GetClassNameW(hwnd, class_buf.as_mut_ptr(), class_buf.len() as i32) };
    if class_len <= 0 {
        return;
    }
    let class = String::from_utf16_lossy(&class_buf[..class_len as usize]);
    if !matches!(
        class.as_str(),
        "NotifyIconOverflowWindow" | "TopLevelWindowForOverflowXamlIsland"
    ) {
        return;
    }

    let raw = OVERLAY_HWND.load(Ordering::Relaxed);
    if raw != 0 {
        unsafe {
            PostMessageW(raw as HWND, WM_TRAY_OVERFLOW_CHANGED, 0, 0);
        }
    }
}

unsafe extern "system" fn wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let state_ptr = unsafe { GetWindowLongPtrW(hwnd, 0) as *mut AppState };

    if !state_ptr.is_null() {
        let state = unsafe { &mut *state_ptr };
        if msg == state.taskbar_created_msg && state.taskbar_created_msg != 0 {
            state.add_or_update_tray(false, true);
            state.sync_position_and_visibility();
            state.redraw(true);
            return 0;
        }
    }

    match msg {
        WM_CREATE => {
            let task_msg_name = to_wide_null("TaskbarCreated");
            let task_msg = unsafe { RegisterWindowMessageW(task_msg_name.as_ptr()) };
            let mut state = Box::new(AppState::new(hwnd, task_msg));
            state.add_or_update_tray(false, true);
            state.update_timer_state();
            state.sync_position_and_visibility();
            state.redraw(true);
            trim_working_set();

            unsafe {
                SetWindowLongPtrW(hwnd, 0, Box::into_raw(state) as isize);
            }
            0
        }
        WM_CLOSE => {
            // Closing the overlay window hides it to background rather than quitting.
            if !state_ptr.is_null() {
                let state = unsafe { &mut *state_ptr };
                state.set_visible(false);
            }
            0
        }
        WM_TIMER => {
            if !state_ptr.is_null() && wparam == TIMER_SAMPLE_ID {
                let state = unsafe { &mut *state_ptr };
                state.sample_and_refresh();
            }
            0
        }
        WM_SETTINGCHANGE => {
            if !state_ptr.is_null() {
                let state = unsafe { &mut *state_ptr };
                let new_light = is_taskbar_light_theme();
                if new_light != state.light_theme {
                    state.light_theme = new_light;
                    let new_icon = create_tray_icon(new_light, state.is_monitoring_active());
                    if !new_icon.is_null() {
                        if !state.tray_icon.is_null() {
                            unsafe { DestroyIcon(state.tray_icon) };
                        }
                        state.tray_icon = new_icon;
                        state.add_or_update_tray(true, true);
                    }
                    state.redraw(true);
                }
                state.sync_position_and_visibility();
            }
            0
        }
        WM_MOUSEMOVE => {
            if !state_ptr.is_null() {
                let state = unsafe { &mut *state_ptr };
                if state.dragging {
                    let mut pt: POINT = unsafe { std::mem::zeroed() };
                    unsafe { GetCursorPos(&mut pt) };
                    let nx = pt.x - state.drag_offset.x;
                    let ny = pt.y - state.drag_offset.y;
                    state.config.dock_mode = DockMode::Floating { x: nx, y: ny };
                    unsafe {
                        SetWindowPos(
                            hwnd,
                            HWND_TOPMOST,
                            nx,
                            ny,
                            0,
                            0,
                            SWP_NOSIZE | SWP_NOACTIVATE,
                        );
                    }
                } else if !state.hovered {
                    state.hovered = true;
                    let mut tme = TRACKMOUSEEVENT {
                        cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    };
                    unsafe {
                        TrackMouseEvent(&mut tme);
                    }
                    state.redraw(false);
                }
            }
            0
        }
        WM_MOUSELEAVE => {
            if !state_ptr.is_null() {
                let state = unsafe { &mut *state_ptr };
                if state.hovered {
                    state.hovered = false;
                    state.redraw(false);
                }
            }
            0
        }
        WM_LBUTTONDOWN => {
            if !state_ptr.is_null() {
                let state = unsafe { &mut *state_ptr };
                if matches!(state.config.dock_mode, DockMode::Floating { .. }) {
                    let mut pt: POINT = unsafe { std::mem::zeroed() };
                    let mut r: RECT = unsafe { std::mem::zeroed() };
                    unsafe {
                        GetCursorPos(&mut pt);
                        GetWindowRect(hwnd, &mut r);
                    }
                    state.dragging = true;
                    state.drag_offset = POINT {
                        x: pt.x - r.left,
                        y: pt.y - r.top,
                    };
                    unsafe {
                        SetCapture(hwnd);
                    }
                }
            }
            0
        }
        WM_MOUSEACTIVATE => MA_NOACTIVATE as isize,
        WM_ENSURE_TOPMOST => {
            if !state_ptr.is_null() {
                let state = unsafe { &mut *state_ptr };
                state.sync_position_and_visibility();
                state.redraw(false);
                state.raise_topmost();
            }
            0
        }
        WM_TRAY_OVERFLOW_CHANGED => {
            if !state_ptr.is_null() {
                let state = unsafe { &mut *state_ptr };
                state.sync_position_and_visibility();
                state.redraw(false);
                state.raise_topmost();
            }
            0
        }
        WM_LBUTTONUP => {
            if !state_ptr.is_null() {
                let state = unsafe { &mut *state_ptr };
                if state.dragging {
                    state.dragging = false;
                    unsafe {
                        ReleaseCapture();
                    }
                    state.config.save();
                }
                state.sync_position_and_visibility();
                state.raise_topmost();
            }
            0
        }
        WM_SETCURSOR => {
            unsafe {
                SetCursor(LoadCursorW(null_mut(), IDC_ARROW));
            }
            1
        }
        WM_RBUTTONUP => {
            if !state_ptr.is_null() {
                let state = unsafe { &mut *state_ptr };
                state.show_context_menu();
                state.sync_position_and_visibility();
                state.raise_topmost();
            }
            0
        }
        WM_TRAY_ICON => {
            if !state_ptr.is_null() {
                let state = unsafe { &mut *state_ptr };
                let event = (lparam as u32) & 0xFFFF;
                if event == WM_LBUTTONUP {
                    state.set_visible(!state.config.visible);
                } else if event == WM_MBUTTONUP {
                    state.set_paused(!state.config.paused);
                } else if event == WM_RBUTTONUP {
                    state.show_context_menu();
                }
            }
            0
        }
        WM_DESTROY => {
            unsafe {
                KillTimer(hwnd, TIMER_SAMPLE_ID);
                PostQuitMessage(0);
            }
            0
        }
        WM_NCDESTROY => {
            OVERLAY_HWND.store(0, Ordering::SeqCst);
            if !state_ptr.is_null() {
                unsafe {
                    SetWindowLongPtrW(hwnd, 0, 0);
                    drop(Box::from_raw(state_ptr));
                }
            }
            0
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

pub fn run_event_loop() {
    unsafe {
        let hinstance = GetModuleHandleW(null());
        let class_name = to_wide_null("NetSpeedMonitorOverlayWnd");
        let app_icon = LoadIconW(hinstance, std::ptr::without_provenance::<u16>(1));

        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: 0,
            lpfnWndProc: Some(wnd_proc),
            cbClsExtra: 0,
            cbWndExtra: std::mem::size_of::<*mut AppState>() as i32,
            hInstance: hinstance,
            hIcon: app_icon,
            hCursor: LoadCursorW(null_mut(), IDC_ARROW),
            hbrBackground: null_mut(),
            lpszMenuName: null(),
            lpszClassName: class_name.as_ptr(),
            hIconSm: app_icon,
        };

        if RegisterClassExW(&wc) == 0 {
            return;
        }

        let title = to_wide_null("NetSpeedMonitor");
        let ex_style = WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_LAYERED | WS_EX_NOACTIVATE;
        let hwnd = CreateWindowExW(
            ex_style,
            class_name.as_ptr(),
            title.as_ptr(),
            WS_POPUP,
            0,
            0,
            BASE_WIDTH_FULL_DIP,
            BASE_HEIGHT_DIP,
            null_mut(),
            null_mut(),
            hinstance,
            null(),
        );

        if hwnd.is_null() {
            return;
        }

        OVERLAY_HWND.store(hwnd as isize, Ordering::Relaxed);
        let hook = SetWinEventHook(
            EVENT_SYSTEM_FOREGROUND,
            EVENT_SYSTEM_FOREGROUND,
            null_mut(),
            Some(win_event_proc),
            0,
            0,
            WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
        );
        let tray_overflow_hook = SetWinEventHook(
            EVENT_OBJECT_SHOW,
            EVENT_OBJECT_HIDE,
            null_mut(),
            Some(tray_overflow_event_proc),
            0,
            0,
            WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
        );

        let state_ptr = GetWindowLongPtrW(hwnd, 0) as *mut AppState;
        if !state_ptr.is_null() && (*state_ptr).is_overlay_wanted() {
            ShowWindow(hwnd, SW_SHOWNA);
            (*state_ptr).sync_position_and_visibility();
            (*state_ptr).redraw(true);
            trim_working_set();
        }

        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        OVERLAY_HWND.store(0, Ordering::Relaxed);
        if !hook.is_null() {
            UnhookWinEvent(hook);
        }
        if !tray_overflow_hook.is_null() {
            UnhookWinEvent(tray_overflow_hook);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn left_taskbar_position_reserves_space_for_windows_11_widgets() {
        assert_eq!(taskbar_left_origin(0, 1.0, true), 156);
        assert_eq!(taskbar_left_origin(0, 1.5, true), 234);
        assert_eq!(taskbar_left_origin(0, 1.0, false), 6);
    }

    #[test]
    fn fullscreen_visibility_ignores_short_transitions() {
        let start = Instant::now();
        let mut state = FullscreenDebouncer::default();

        assert!(!state.update(true, start));
        assert!(!state.update(false, start + Duration::from_secs(1)));
        assert!(!state.update(true, start + Duration::from_millis(1100)));
        assert!(!state.update(true, start + Duration::from_millis(2500)));
        assert!(state.update(true, start + Duration::from_millis(2600)));

        assert!(state.update(false, start + Duration::from_millis(2700)));
        assert!(!state.update(false, start + Duration::from_millis(3300)));
    }

    #[test]
    fn tray_overflow_overlap_requires_intersecting_bounds() {
        let overlay = RECT {
            left: 100,
            top: 100,
            right: 200,
            bottom: 140,
        };
        let overlapping_popup = RECT {
            left: 180,
            top: 50,
            right: 280,
            bottom: 120,
        };
        let separate_popup = RECT {
            left: 201,
            top: 100,
            right: 300,
            bottom: 140,
        };

        assert!(rectangles_intersect(&overlay, &overlapping_popup));
        assert!(!rectangles_intersect(&overlay, &separate_popup));
    }
}
