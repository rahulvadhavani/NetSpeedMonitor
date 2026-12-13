use std::ptr::{null, null_mut};
use windows_sys::Win32::Foundation::{ERROR_SUCCESS, HWND, POINT, SIZE};
use windows_sys::Win32::Graphics::Gdi::{
    AC_SRC_ALPHA, AC_SRC_OVER, BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BLENDFUNCTION,
    CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS, DeleteDC, DeleteObject, HBITMAP, HDC,
    HGDIOBJ, SelectObject,
};
use windows_sys::Win32::Graphics::GdiPlus::{
    FillModeAlternate, GdipAddPathArc, GdipClosePathFigure, GdipCreateBitmapFromScan0,
    GdipCreateFont, GdipCreateFontFamilyFromName, GdipCreateHICONFromBitmap, GdipCreatePath,
    GdipCreatePen1, GdipCreateSolidFill, GdipCreateStringFormat, GdipDeleteBrush, GdipDeleteFont,
    GdipDeleteFontFamily, GdipDeleteGraphics, GdipDeletePath, GdipDeletePen,
    GdipDeleteStringFormat, GdipDisposeImage, GdipDrawLine, GdipDrawPath, GdipDrawRectangle,
    GdipDrawString, GdipFillPath, GdipFillRectangle, GdipGetImageGraphicsContext,
    GdipGraphicsClear, GdipSetSmoothingMode, GdipSetStringFormatAlign,
    GdipSetStringFormatLineAlign, GdipSetTextRenderingHint, GdiplusShutdown, GdiplusStartup,
    GdiplusStartupInput, GpBitmap, GpBrush, GpFont, GpFontFamily, GpGraphics, GpPath, GpPen,
    GpSolidFill, GpStringFormat, PixelFormatAlpha, PixelFormatGDI, PixelFormatPAlpha, RectF,
    SmoothingModeAntiAlias, StringAlignmentCenter, StringAlignmentNear,
    TextRenderingHintAntiAliasGridFit, UnitPixel,
};
use windows_sys::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_QUERY_VALUE, REG_DWORD, RegCloseKey, RegOpenKeyExW,
    RegQueryValueExW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{HICON, ULW_ALPHA, UpdateLayeredWindow};

const PIXEL_FORMAT_32BPP_PARGB: i32 =
    (11 | (32 << 8) | PixelFormatAlpha | PixelFormatPAlpha | PixelFormatGDI) as i32;

const FONT_STYLE_REGULAR: i32 = 0;

fn to_wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

pub fn is_taskbar_light_theme() -> bool {
    let subkey = to_wide_null("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize");
    let val_name = to_wide_null("SystemUsesLightTheme");
    let mut hkey: HKEY = null_mut();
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
        let mut data: u32 = 0;
        let mut size: u32 = std::mem::size_of::<u32>() as u32;
        let mut reg_type: u32 = 0;
        let status = RegQueryValueExW(
            hkey,
            val_name.as_ptr(),
            null_mut(),
            &mut reg_type,
            (&mut data as *mut u32).cast(),
            &mut size,
        );
        RegCloseKey(hkey);
        status == ERROR_SUCCESS && reg_type == REG_DWORD && data == 1
    }
}

pub struct GdiPlusToken(usize);

impl GdiPlusToken {
    pub fn init() -> Option<Self> {
        let input = GdiplusStartupInput {
            GdiplusVersion: 1,
            DebugEventCallback: 0,
            SuppressBackgroundThread: 0,
            SuppressExternalCodecs: 0,
        };
        let mut token: usize = 0;
        let status = unsafe { GdiplusStartup(&mut token, &input, null_mut()) };
        if status == 0 { Some(Self(token)) } else { None }
    }
}

impl Drop for GdiPlusToken {
    fn drop(&mut self) {
        unsafe {
            GdiplusShutdown(self.0);
        }
    }
}

/// Reusable DIB surface and GDI+ font/format handles to eliminate per-second allocations.
pub struct RenderSurface {
    mem_dc: HDC,
    hbitmap: HBITMAP,
    old_bmp: HGDIOBJ,
    bits_ptr: *mut u8,
    width: i32,
    height: i32,
    dpi: u32,
    font_family: *mut GpFontFamily,
    text_font: *mut GpFont,
    fmt_left: *mut GpStringFormat,
}

pub struct RenderFrame<'a> {
    pub hwnd: HWND,
    pub width: i32,
    pub height: i32,
    pub dpi: u32,
    pub up_text: &'a str,
    pub down_text: &'a str,
    pub cpu_text: &'a str,
    pub mem_text: &'a str,
    pub show_sys_stats: bool,
    pub light_theme: bool,
    pub hovered: bool,
    pub floating: bool,
    pub paused: bool,
}

impl RenderSurface {
    pub fn new() -> Self {
        Self {
            mem_dc: null_mut(),
            hbitmap: null_mut(),
            old_bmp: null_mut(),
            bits_ptr: null_mut(),
            width: 0,
            height: 0,
            dpi: 0,
            font_family: null_mut(),
            text_font: null_mut(),
            fmt_left: null_mut(),
        }
    }

    /// Release all GDI/GDI+ buffers when hidden/paused/disabled to minimize RAM footprint.
    pub fn release(&mut self) {
        unsafe {
            if !self.mem_dc.is_null() {
                if !self.old_bmp.is_null() {
                    SelectObject(self.mem_dc, self.old_bmp);
                    self.old_bmp = null_mut();
                }
                if !self.hbitmap.is_null() {
                    DeleteObject(self.hbitmap);
                    self.hbitmap = null_mut();
                }
                DeleteDC(self.mem_dc);
                self.mem_dc = null_mut();
            }
            self.bits_ptr = null_mut();
            self.width = 0;
            self.height = 0;
            self.release_fonts();
        }
    }

    unsafe fn release_fonts(&mut self) {
        unsafe {
            if !self.text_font.is_null() {
                GdipDeleteFont(self.text_font);
                self.text_font = null_mut();
            }
            if !self.fmt_left.is_null() {
                GdipDeleteStringFormat(self.fmt_left);
                self.fmt_left = null_mut();
            }
            if !self.font_family.is_null() {
                GdipDeleteFontFamily(self.font_family);
                self.font_family = null_mut();
            }
            self.dpi = 0;
        }
    }

    fn ensure_resources(&mut self, width: i32, height: i32, dpi: u32) -> bool {
        if !(1..=2048).contains(&width) || !(1..=512).contains(&height) {
            return false;
        }
        unsafe {
            if self.mem_dc.is_null() || self.width != width || self.height != height {
                if !self.mem_dc.is_null() {
                    if !self.old_bmp.is_null() {
                        SelectObject(self.mem_dc, self.old_bmp);
                        self.old_bmp = null_mut();
                    }
                    if !self.hbitmap.is_null() {
                        DeleteObject(self.hbitmap);
                        self.hbitmap = null_mut();
                    }
                    DeleteDC(self.mem_dc);
                    self.mem_dc = null_mut();
                }

                let mem_dc = CreateCompatibleDC(null_mut());
                if mem_dc.is_null() {
                    return false;
                }
                let bmi = BITMAPINFO {
                    bmiHeader: BITMAPINFOHEADER {
                        biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                        biWidth: width,
                        biHeight: -height,
                        biPlanes: 1,
                        biBitCount: 32,
                        biCompression: BI_RGB,
                        biSizeImage: 0,
                        biXPelsPerMeter: 0,
                        biYPelsPerMeter: 0,
                        biClrUsed: 0,
                        biClrImportant: 0,
                    },
                    bmiColors: [std::mem::zeroed(); 1],
                };
                let mut bits_ptr: *mut core::ffi::c_void = null_mut();
                let hbitmap =
                    CreateDIBSection(mem_dc, &bmi, DIB_RGB_COLORS, &mut bits_ptr, null_mut(), 0);
                if hbitmap.is_null() || bits_ptr.is_null() {
                    DeleteDC(mem_dc);
                    return false;
                }
                let old_bmp = SelectObject(mem_dc, hbitmap);
                self.mem_dc = mem_dc;
                self.hbitmap = hbitmap;
                self.old_bmp = old_bmp;
                self.bits_ptr = bits_ptr.cast();
                self.width = width;
                self.height = height;
            }

            if self.font_family.is_null() || self.dpi != dpi {
                self.release_fonts();
                let scale = (dpi as f32 / 96.0).max(1.0);
                let font_family_name = to_wide_null("Segoe UI");
                if GdipCreateFontFamilyFromName(
                    font_family_name.as_ptr(),
                    null_mut(),
                    &mut self.font_family,
                ) != 0
                    || self.font_family.is_null()
                {
                    return false;
                }
                let px = 11.0 * scale;
                GdipCreateFont(
                    self.font_family,
                    px,
                    FONT_STYLE_REGULAR,
                    UnitPixel,
                    &mut self.text_font,
                );
                GdipCreateStringFormat(0, 0, &mut self.fmt_left);
                if !self.fmt_left.is_null() {
                    GdipSetStringFormatAlign(self.fmt_left, StringAlignmentNear);
                    GdipSetStringFormatLineAlign(self.fmt_left, StringAlignmentCenter);
                }
                self.dpi = dpi;
            }
        }
        true
    }

    pub fn render(&mut self, frame: RenderFrame<'_>) {
        let RenderFrame {
            hwnd,
            width,
            height,
            dpi,
            up_text,
            down_text,
            cpu_text,
            mem_text,
            show_sys_stats,
            light_theme,
            hovered,
            floating,
            paused,
        } = frame;
        if !self.ensure_resources(width, height, dpi) {
            return;
        }
        let scale = (dpi as f32 / 96.0).max(1.0);

        unsafe {
            let mut gp_bitmap: *mut GpBitmap = null_mut();
            let Some(stride) = width.checked_mul(4) else {
                return;
            };
            if GdipCreateBitmapFromScan0(
                width,
                height,
                stride,
                PIXEL_FORMAT_32BPP_PARGB,
                self.bits_ptr,
                &mut gp_bitmap,
            ) == 0
                && !gp_bitmap.is_null()
            {
                let mut gfx: *mut GpGraphics = null_mut();
                if GdipGetImageGraphicsContext(gp_bitmap.cast(), &mut gfx) == 0 && !gfx.is_null() {
                    GdipSetSmoothingMode(gfx, SmoothingModeAntiAlias);
                    GdipSetTextRenderingHint(gfx, TextRenderingHintAntiAliasGridFit);

                    let clear_color = if light_theme { 0x00FFFFFF } else { 0x00000000 };
                    GdipGraphicsClear(gfx, clear_color);

                    let (pill_bg, pill_border, divider_col, muted_col, value_col) = if paused {
                        if light_theme {
                            (
                                0xD8F2F2F5u32,
                                0x1E000000u32,
                                0x28000000u32,
                                0x805A5A60u32,
                                0x90202024u32,
                            )
                        } else {
                            (
                                0xB826262Au32,
                                0x1EFFFFFFu32,
                                0x28FFFFFFu32,
                                0x80909098u32,
                                0x90D8D8DCu32,
                            )
                        }
                    } else if light_theme {
                        let bg = if hovered {
                            0xF5FFFFFFu32
                        } else if floating {
                            0xEFF8F8FAu32
                        } else {
                            0xE2F7F7FAu32
                        };
                        (
                            bg,
                            0x1E000000u32,
                            0x36000000u32,
                            0xFF6B6B70u32,
                            0xFF141416u32,
                        )
                    } else {
                        let bg = if hovered {
                            0xDC34343Au32
                        } else if floating {
                            0xE626262Au32
                        } else {
                            0xC62A2A2Eu32
                        };
                        (
                            bg,
                            0x22FFFFFFu32,
                            0x36FFFFFFu32,
                            0xFFA0A0A8u32,
                            0xFFF5F5F7u32,
                        )
                    };

                    fill_rounded_rect(
                        gfx,
                        RectF {
                            X: 0.5,
                            Y: 0.5,
                            Width: width as f32 - 1.0,
                            Height: height as f32 - 1.0,
                        },
                        8.0 * scale,
                        pill_bg,
                        Some(pill_border),
                    );

                    let mut brush_muted: *mut GpSolidFill = null_mut();
                    let mut brush_value: *mut GpSolidFill = null_mut();
                    GdipCreateSolidFill(muted_col, &mut brush_muted);
                    GdipCreateSolidFill(value_col, &mut brush_value);

                    let mut icon_pen: *mut GpPen = null_mut();
                    GdipCreatePen1(muted_col, 1.2 * scale, UnitPixel, &mut icon_pen);

                    let pad_y = 3.0 * scale;
                    let row_h = ((height as f32) - pad_y * 2.0) / 2.0;
                    let cy1 = pad_y + row_h * 0.5;
                    let cy2 = pad_y + row_h * 1.5;

                    let arrow_cx = 12.5 * scale;
                    let net_text_x = 20.0 * scale;
                    let net_right = if show_sys_stats {
                        73.0 * scale
                    } else {
                        width as f32 - 6.0 * scale
                    };
                    let net_text_w = (net_right - net_text_x).max(10.0);

                    if !icon_pen.is_null() {
                        draw_up_arrow(gfx, icon_pen, arrow_cx, cy1, scale);
                        draw_down_arrow(gfx, icon_pen, arrow_cx, cy2, scale);
                    }

                    draw_text_line(
                        gfx,
                        up_text,
                        self.text_font,
                        &RectF {
                            X: net_text_x,
                            Y: pad_y,
                            Width: net_text_w,
                            Height: row_h,
                        },
                        self.fmt_left,
                        brush_value.cast(),
                    );
                    draw_text_line(
                        gfx,
                        down_text,
                        self.text_font,
                        &RectF {
                            X: net_text_x,
                            Y: pad_y + row_h,
                            Width: net_text_w,
                            Height: row_h,
                        },
                        self.fmt_left,
                        brush_value.cast(),
                    );

                    if show_sys_stats {
                        let div_x = 78.5 * scale;
                        let div_pad = 6.5 * scale;
                        let mut div_pen: *mut GpPen = null_mut();
                        if GdipCreatePen1(divider_col, 1.0 * scale, UnitPixel, &mut div_pen) == 0
                            && !div_pen.is_null()
                        {
                            GdipDrawLine(
                                gfx,
                                div_pen,
                                div_x,
                                div_pad,
                                div_x,
                                height as f32 - div_pad,
                            );
                            GdipDeletePen(div_pen);
                        }

                        let icon_cx = 89.5 * scale;
                        let val_x = 99.0 * scale;
                        let val_w = ((width as f32) - 6.0 * scale - val_x).max(10.0);

                        if !icon_pen.is_null() {
                            draw_cpu_icon(gfx, icon_pen, brush_muted.cast(), icon_cx, cy1, scale);
                            draw_ram_icon(gfx, icon_pen, brush_muted.cast(), icon_cx, cy2, scale);
                        }

                        draw_text_line(
                            gfx,
                            cpu_text,
                            self.text_font,
                            &RectF {
                                X: val_x,
                                Y: pad_y,
                                Width: val_w,
                                Height: row_h,
                            },
                            self.fmt_left,
                            brush_value.cast(),
                        );
                        draw_text_line(
                            gfx,
                            mem_text,
                            self.text_font,
                            &RectF {
                                X: val_x,
                                Y: pad_y + row_h,
                                Width: val_w,
                                Height: row_h,
                            },
                            self.fmt_left,
                            brush_value.cast(),
                        );
                    }

                    if !icon_pen.is_null() {
                        GdipDeletePen(icon_pen);
                    }
                    if !brush_muted.is_null() {
                        GdipDeleteBrush(brush_muted.cast());
                    }
                    if !brush_value.is_null() {
                        GdipDeleteBrush(brush_value.cast());
                    }

                    GdipDeleteGraphics(gfx);
                }
                GdipDisposeImage(gp_bitmap.cast());
            }

            let size = SIZE {
                cx: width,
                cy: height,
            };
            let src_pt = POINT { x: 0, y: 0 };
            let blend = BLENDFUNCTION {
                BlendOp: AC_SRC_OVER as u8,
                BlendFlags: 0,
                SourceConstantAlpha: 255,
                AlphaFormat: AC_SRC_ALPHA as u8,
            };
            UpdateLayeredWindow(
                hwnd,
                null_mut(),
                null(),
                &size,
                self.mem_dc,
                &src_pt,
                0,
                &blend,
                ULW_ALPHA,
            );
        }
    }
}

impl Drop for RenderSurface {
    fn drop(&mut self) {
        self.release();
    }
}

unsafe fn draw_up_arrow(gfx: *mut GpGraphics, pen: *mut GpPen, cx: f32, cy: f32, s: f32) {
    let half_h = 3.6 * s;
    let tip_w = 2.6 * s;
    unsafe {
        GdipDrawLine(gfx, pen, cx, cy + half_h, cx, cy - half_h);
        GdipDrawLine(gfx, pen, cx, cy - half_h, cx - tip_w, cy - half_h + tip_w);
        GdipDrawLine(gfx, pen, cx, cy - half_h, cx + tip_w, cy - half_h + tip_w);
    }
}

unsafe fn draw_down_arrow(gfx: *mut GpGraphics, pen: *mut GpPen, cx: f32, cy: f32, s: f32) {
    let half_h = 3.6 * s;
    let tip_w = 2.6 * s;
    unsafe {
        GdipDrawLine(gfx, pen, cx, cy - half_h, cx, cy + half_h);
        GdipDrawLine(gfx, pen, cx, cy + half_h, cx - tip_w, cy + half_h - tip_w);
        GdipDrawLine(gfx, pen, cx, cy + half_h, cx + tip_w, cy + half_h - tip_w);
    }
}

unsafe fn draw_cpu_icon(
    gfx: *mut GpGraphics,
    pen: *mut GpPen,
    brush: *mut GpBrush,
    cx: f32,
    cy: f32,
    s: f32,
) {
    let box_half = 3.2 * s;
    let pin = 1.6 * s;
    let pin_off = 1.4 * s;
    let x = cx - box_half;
    let y = cy - box_half;
    let w = box_half * 2.0;
    unsafe {
        GdipDrawRectangle(gfx, pen, x, y, w, w);
        let core = 2.6 * s;
        GdipFillRectangle(gfx, brush, cx - core * 0.5, cy - core * 0.5, core, core);
        // Top & bottom pins
        GdipDrawLine(gfx, pen, cx - pin_off, y, cx - pin_off, y - pin);
        GdipDrawLine(gfx, pen, cx + pin_off, y, cx + pin_off, y - pin);
        GdipDrawLine(gfx, pen, cx - pin_off, y + w, cx - pin_off, y + w + pin);
        GdipDrawLine(gfx, pen, cx + pin_off, y + w, cx + pin_off, y + w + pin);
        // Left & right pins
        GdipDrawLine(gfx, pen, x, cy - pin_off, x - pin, cy - pin_off);
        GdipDrawLine(gfx, pen, x, cy + pin_off, x - pin, cy + pin_off);
        GdipDrawLine(gfx, pen, x + w, cy - pin_off, x + w + pin, cy - pin_off);
        GdipDrawLine(gfx, pen, x + w, cy + pin_off, x + w + pin, cy + pin_off);
    }
}

unsafe fn draw_ram_icon(
    gfx: *mut GpGraphics,
    pen: *mut GpPen,
    brush: *mut GpBrush,
    cx: f32,
    cy: f32,
    s: f32,
) {
    let w = 9.6 * s;
    let h = 5.2 * s;
    let x = cx - w * 0.5;
    let y = cy - h * 0.5 - 0.5 * s;
    unsafe {
        GdipDrawRectangle(gfx, pen, x, y, w, h);
        // 3 memory chips inside the DIMM module
        let chip_w = 1.6 * s;
        let chip_h = 2.4 * s;
        let chip_y = y + (h - chip_h) * 0.5;
        for i in 0..3 {
            let chip_x = x + 1.5 * s + (i as f32) * 2.5 * s;
            GdipFillRectangle(gfx, brush, chip_x, chip_y, chip_w, chip_h);
        }
        // Bottom contact pins
        let pin_top = y + h;
        let pin_bot = pin_top + 1.6 * s;
        for i in 0..4 {
            let px = x + 1.5 * s + (i as f32) * 2.2 * s;
            GdipDrawLine(gfx, pen, px, pin_top, px, pin_bot);
        }
    }
}

unsafe fn draw_text_line(
    gfx: *mut GpGraphics,
    text: &str,
    font: *mut GpFont,
    rect: &RectF,
    fmt: *mut GpStringFormat,
    brush: *mut GpBrush,
) {
    if font.is_null() || fmt.is_null() || brush.is_null() {
        return;
    }
    let mut wide = [0u16; 32];
    let mut len = 0usize;
    for unit in text.encode_utf16() {
        if len >= wide.len() {
            break;
        }
        wide[len] = unit;
        len += 1;
    }
    unsafe {
        GdipDrawString(gfx, wide.as_ptr(), len as i32, font, rect, fmt, brush);
    }
}

unsafe fn fill_rounded_rect(
    gfx: *mut GpGraphics,
    rect: RectF,
    r: f32,
    fill_color: u32,
    border_color: Option<u32>,
) {
    let mut path: *mut GpPath = null_mut();
    unsafe {
        if GdipCreatePath(FillModeAlternate, &mut path) != 0 || path.is_null() {
            return;
        }
        let d = (r * 2.0).min(rect.Width).min(rect.Height);
        GdipAddPathArc(path, rect.X, rect.Y, d, d, 180.0, 90.0);
        GdipAddPathArc(path, rect.X + rect.Width - d, rect.Y, d, d, 270.0, 90.0);
        GdipAddPathArc(
            path,
            rect.X + rect.Width - d,
            rect.Y + rect.Height - d,
            d,
            d,
            0.0,
            90.0,
        );
        GdipAddPathArc(path, rect.X, rect.Y + rect.Height - d, d, d, 90.0, 90.0);
        GdipClosePathFigure(path);

        let mut brush: *mut GpSolidFill = null_mut();
        if GdipCreateSolidFill(fill_color, &mut brush) == 0 && !brush.is_null() {
            GdipFillPath(gfx, brush.cast(), path);
            GdipDeleteBrush(brush.cast());
        }

        if let Some(bc) = border_color {
            let mut pen: *mut GpPen = null_mut();
            if GdipCreatePen1(bc, 1.0, UnitPixel, &mut pen) == 0 && !pen.is_null() {
                GdipDrawPath(gfx, pen, path);
                GdipDeletePen(pen);
            }
        }

        GdipDeletePath(path);
    }
}

pub fn create_tray_icon(light_theme: bool, active: bool) -> HICON {
    let size = 32;
    let mut hicon: HICON = null_mut();
    unsafe {
        let mut gp_bitmap: *mut GpBitmap = null_mut();
        if GdipCreateBitmapFromScan0(
            size,
            size,
            0,
            PIXEL_FORMAT_32BPP_PARGB,
            null(),
            &mut gp_bitmap,
        ) != 0
            || gp_bitmap.is_null()
        {
            return null_mut();
        }

        let mut gfx: *mut GpGraphics = null_mut();
        if GdipGetImageGraphicsContext(gp_bitmap.cast(), &mut gfx) == 0 && !gfx.is_null() {
            GdipSetSmoothingMode(gfx, SmoothingModeAntiAlias);
            GdipGraphicsClear(gfx, 0x00000000);

            let (up_col, down_col) = if !active {
                if light_theme {
                    (0x99666666u32, 0x99666666u32)
                } else {
                    (0x99999999u32, 0x99999999u32)
                }
            } else if light_theme {
                (0xFF005FB8u32, 0xFF0F7B0Fu32)
            } else {
                (0xFF60CDFFu32, 0xFF6CCB5Fu32)
            };

            let mut pen_up: *mut GpPen = null_mut();
            let mut pen_down: *mut GpPen = null_mut();
            GdipCreatePen1(up_col, 3.0, UnitPixel, &mut pen_up);
            GdipCreatePen1(down_col, 3.0, UnitPixel, &mut pen_down);

            if !pen_up.is_null() {
                GdipDrawLine(gfx, pen_up, 10.0, 25.0, 10.0, 6.0);
                GdipDrawLine(gfx, pen_up, 10.0, 6.0, 4.5, 12.0);
                GdipDrawLine(gfx, pen_up, 10.0, 6.0, 15.5, 12.0);
                GdipDeletePen(pen_up);
            }
            if !pen_down.is_null() {
                GdipDrawLine(gfx, pen_down, 22.0, 7.0, 22.0, 26.0);
                GdipDrawLine(gfx, pen_down, 22.0, 26.0, 16.5, 20.0);
                GdipDrawLine(gfx, pen_down, 22.0, 26.0, 27.5, 20.0);
                GdipDeletePen(pen_down);
            }

            GdipDeleteGraphics(gfx);
        }

        GdipCreateHICONFromBitmap(gp_bitmap, &mut hicon);
        GdipDisposeImage(gp_bitmap.cast());
    }
    hicon
}
