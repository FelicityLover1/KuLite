//! 极致轻量托盘图标与右键浮层（100% 纯 Win32 GDI 绘制，零 GDI+ 线程/DLL 占用）
//! - 常驻期间仅持有 1 个嵌入 .rsrc 的 HICON，零字体/零画刷/零隐藏浮窗占用
//! - 右键时按需创建浮层与 ClearType 字体，关闭时彻底销毁并归还系统资源

use std::sync::OnceLock;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::WM_MOUSELEAVE;
use windows::Win32::UI::HiDpi::GetDpiForSystem;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    ReleaseCapture, SetCapture, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT,
};
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::ui::theme::{apply_win11_popup_style, fill_gradient_rect, wide, Palette};

static TRAY_POPUP_CLASS_REG: OnceLock<()> = OnceLock::new();

pub const WM_TRAY_ICON: u32 = WM_APP + 50;
pub const WM_TRAY_SET_VOL: u32 = WM_APP + 51;
pub const TRAY_CMD_SHOW: usize = 9001;
pub const TRAY_CMD_PLAY_PAUSE: usize = 9002;
pub const TRAY_CMD_PREV: usize = 9003;
pub const TRAY_CMD_NEXT: usize = 9004;
pub const TRAY_CMD_EXIT: usize = 9006;
pub const TRAY_CMD_VOL_UP: usize = 9010;
pub const TRAY_CMD_VOL_DOWN: usize = 9011;
pub const TRAY_CMD_MODE: usize = 9020;
pub const TRAY_CMD_FOCUS_SEARCH: usize = 9030;

struct TrayPopupState {
    owner: HWND,
    pal: Palette,
    font: HFONT,
    dpi: u32,
    is_playing: bool,
    mode: String, // "loop" | "one" | "shuffle"
    vol_pct: u32,
    pre_mute_pct: u32,
    hover_row: i32,
    tracking_mouse: bool,
    dragging_vol: bool,
    rc_rows: [RECT; 6],
    rc_vol_icon: RECT,
    rc_vol_slider: RECT,
}

impl Drop for TrayPopupState {
    fn drop(&mut self) {
        if !self.font.0.is_null() {
            unsafe {
                let _ = DeleteObject(self.font);
            }
            self.font = HFONT::default();
        }
    }
}

pub struct TrayManager {
    hwnd: HWND,
    icon: HICON,
    added: bool,
    popup_hwnd: HWND,
    last_tip: String,
}

impl TrayManager {
    pub fn new(hwnd: HWND) -> Self {
        let icon = load_app_icon();
        let mut mgr = Self {
            hwnd,
            icon,
            added: false,
            popup_hwnd: HWND::default(),
            last_tip: String::new(),
        };
        mgr.add("KuLite · 酷狗概念版极简听歌");
        mgr
    }

    fn add(&mut self, tip: &str) {
        unsafe {
            let mut nid = NOTIFYICONDATAW::default();
            nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
            nid.hWnd = self.hwnd;
            nid.uID = 1;
            nid.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP;
            nid.uCallbackMessage = WM_TRAY_ICON;
            nid.hIcon = self.icon;
            write_tip(&mut nid.szTip, tip);
            if Shell_NotifyIconW(NIM_ADD, &nid).as_bool() {
                self.added = true;
                self.last_tip = tip.to_string();
            }
        }
    }

    pub fn update_tooltip(&mut self, tip: &str) {
        if !self.added || self.last_tip == tip {
            return;
        }
        self.last_tip.clear();
        self.last_tip.push_str(tip);
        unsafe {
            let mut nid = NOTIFYICONDATAW::default();
            nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
            nid.hWnd = self.hwnd;
            nid.uID = 1;
            nid.uFlags = NIF_TIP;
            write_tip(&mut nid.szTip, tip);
            let _ = Shell_NotifyIconW(NIM_MODIFY, &nid);
        }
    }

    /// 右键托盘精简浮层（纯 Win32 GDI，零 GDI+）：播放/暂停、上一首、下一首、模式、拖动音量条、退出
    pub fn show_menu(&mut self, pal: Palette, is_playing: bool, vol_pct: u32, play_mode: &str) {
        unsafe {
            if !self.popup_hwnd.0.is_null() && IsWindow(self.popup_hwnd).as_bool() {
                let _ = DestroyWindow(self.popup_hwnd);
                self.popup_hwnd = HWND::default();
            }

            let hinst = GetModuleHandleW(None).unwrap_or_default();
            let cls = wide("KuLiteTrayVolPopup");
            TRAY_POPUP_CLASS_REG.get_or_init(|| {
                let wc = WNDCLASSW {
                    lpfnWndProc: Some(tray_popup_proc),
                    hInstance: hinst.into(),
                    lpszClassName: PCWSTR(cls.as_ptr()),
                    hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
                    style: CS_DROPSHADOW,
                    ..Default::default()
                };
                let _ = RegisterClassW(&wc);
            });

            let dpi = GetDpiForSystem().max(96);
            let s = |v: i32| (v as f32 * dpi as f32 / 96.0).round() as i32;
            let w = s(232);
            let h = s(242);

            let mut pt = POINT::default();
            let _ = GetCursorPos(&mut pt);
            let mut work = RECT {
                left: 0,
                top: 0,
                right: 1920,
                bottom: 1040,
            };
            let hmon = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
            let mut mi = MONITORINFO {
                cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            if !hmon.is_invalid() && GetMonitorInfoW(hmon, &mut mi).as_bool() {
                work = mi.rcWork;
            } else {
                let _ = SystemParametersInfoW(
                    SPI_GETWORKAREA,
                    0,
                    Some(&mut work as *mut RECT as *mut _),
                    SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
                );
            }
            let mut x = pt.x - w / 2;
            let mut y = pt.y - h - s(8);
            if x + w > work.right - s(6) {
                x = work.right - w - s(6);
            }
            if x < work.left + s(6) {
                x = work.left + s(6);
            }
            if y < work.top + s(6) {
                y = pt.y + s(8);
            }
            if y + h > work.bottom - s(4) {
                y = work.bottom - h - s(4);
            }

            let pad = s(8);
            let row_h = s(36);
            let vol_h = s(42);
            let r0 = RECT {
                left: pad,
                top: pad,
                right: w - pad,
                bottom: pad + row_h,
            };
            let r1 = RECT {
                left: pad,
                top: r0.bottom,
                right: w - pad,
                bottom: r0.bottom + row_h,
            };
            let r2 = RECT {
                left: pad,
                top: r1.bottom,
                right: w - pad,
                bottom: r1.bottom + row_h,
            };
            let r3 = RECT {
                left: pad,
                top: r2.bottom,
                right: w - pad,
                bottom: r2.bottom + row_h,
            };
            let r4 = RECT {
                left: pad,
                top: r3.bottom + s(4),
                right: w - pad,
                bottom: r3.bottom + s(4) + vol_h,
            };
            let r5 = RECT {
                left: pad,
                top: r4.bottom + s(6),
                right: w - pad,
                bottom: r4.bottom + s(6) + row_h,
            };

            let rc_vol_icon = RECT {
                left: r4.left + s(4),
                top: r4.top + s(4),
                right: r4.left + s(68),
                bottom: r4.bottom - s(4),
            };
            let rc_vol_slider = RECT {
                left: r4.left + s(72),
                top: r4.top + s(8),
                right: r4.right - s(6),
                bottom: r4.bottom - s(8),
            };

            let font = create_popup_font(dpi);
            let st = Box::new(TrayPopupState {
                owner: self.hwnd,
                pal,
                font,
                dpi,
                is_playing,
                mode: play_mode.to_string(),
                vol_pct: vol_pct.min(100),
                pre_mute_pct: if vol_pct > 0 { vol_pct } else { 80 },
                hover_row: -1,
                tracking_mouse: false,
                dragging_vol: false,
                rc_rows: [r0, r1, r2, r3, r4, r5],
                rc_vol_icon,
                rc_vol_slider,
            });
            let raw = Box::into_raw(st);

            if let Ok(pop) = CreateWindowExW(
                WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
                PCWSTR(cls.as_ptr()),
                PCWSTR::null(),
                WS_POPUP | WS_VISIBLE,
                x,
                y,
                w,
                h,
                self.hwnd,
                None,
                hinst,
                Some(raw as *const _),
            ) {
                apply_win11_popup_style(pop, pal.is_dark);
                self.popup_hwnd = pop;
                let _ = SetForegroundWindow(pop);
            } else {
                drop(Box::from_raw(raw));
            }
        }
    }

    pub fn sync_popup_state(&self, is_playing: bool, vol_pct: u32, play_mode: &str) {
        if self.popup_hwnd.0.is_null() {
            return;
        }
        unsafe {
            if !IsWindow(self.popup_hwnd).as_bool() {
                return;
            }
            let ptr = GetWindowLongPtrW(self.popup_hwnd, GWLP_USERDATA) as *mut TrayPopupState;
            if ptr.is_null() {
                return;
            }
            let st = &mut *ptr;
            let vol_clamped = vol_pct.min(100);
            let mut changed = false;
            if st.is_playing != is_playing {
                st.is_playing = is_playing;
                changed = true;
            }
            if !st.dragging_vol && st.vol_pct != vol_clamped {
                st.vol_pct = vol_clamped;
                if vol_clamped > 0 {
                    st.pre_mute_pct = vol_clamped;
                }
                changed = true;
            }
            if st.mode != play_mode {
                st.mode = play_mode.to_string();
                changed = true;
            }
            if changed {
                let _ = InvalidateRect(self.popup_hwnd, None, false);
            }
        }
    }
}

impl Drop for TrayManager {
    fn drop(&mut self) {
        unsafe {
            if !self.popup_hwnd.0.is_null() && IsWindow(self.popup_hwnd).as_bool() {
                let _ = DestroyWindow(self.popup_hwnd);
            }
            if self.added {
                let mut nid = NOTIFYICONDATAW::default();
                nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
                nid.hWnd = self.hwnd;
                nid.uID = 1;
                let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
            }
            if !self.icon.is_invalid() {
                let _ = DestroyIcon(self.icon);
            }
        }
    }
}

fn create_popup_font(dpi: u32) -> HFONT {
    let scale = (dpi as f32 / 96.0).max(1.0);
    let h = -((10.5 * scale * 96.0 / 72.0).round() as i32);
    let face = wide("Microsoft YaHei UI");
    unsafe {
        CreateFontW(
            h,
            0,
            0,
            0,
            FW_NORMAL.0 as i32,
            0,
            0,
            0,
            DEFAULT_CHARSET.0 as u32,
            7, // OUT_TT_ONLY_PRECIS
            CLIP_DEFAULT_PRECIS.0 as u32,
            6, // CLEARTYPE_NATURAL_QUALITY
            (DEFAULT_PITCH.0 | FF_SWISS.0) as u32,
            PCWSTR(face.as_ptr()),
        )
    }
}

#[inline]
fn pt_in(rc: &RECT, x: i32, y: i32) -> bool {
    x >= rc.left && x <= rc.right && y >= rc.top && y <= rc.bottom
}

#[inline]
fn slider_ratio(rc: &RECT, x: i32) -> f64 {
    let left = rc.left + 7;
    let right = (rc.right - 7).max(left + 1);
    ((x - left) as f64 / (right - left) as f64).clamp(0.0, 1.0)
}

fn mode_cn(m: &str) -> &'static str {
    match m {
        "one" => "单曲循环",
        "shuffle" => "随机播放",
        _ => "顺序循环",
    }
}

unsafe fn gdi_round_box(hdc: HDC, rc: &RECT, fill: COLORREF, border: COLORREF, radius: i32) {
    let br = CreateSolidBrush(fill);
    let pen = CreatePen(PS_SOLID, 1, border);
    let ob = SelectObject(hdc, br);
    let op = SelectObject(hdc, pen);
    let _ = RoundRect(hdc, rc.left, rc.top, rc.right, rc.bottom, radius, radius);
    SelectObject(hdc, ob);
    SelectObject(hdc, op);
    let _ = DeleteObject(br);
    let _ = DeleteObject(pen);
}

unsafe fn gdi_draw_vol_slider(hdc: HDC, rc: &RECT, ratio: f64, pal: &Palette) {
    let cy = (rc.top + rc.bottom) / 2;
    let track = RECT {
        left: rc.left + 7,
        top: cy - 3,
        right: rc.right - 7,
        bottom: cy + 3,
    };
    gdi_round_box(hdc, &track, pal.border, pal.border, 6);
    let clamped = ratio.clamp(0.0, 1.0);
    let w = (track.right - track.left).max(1);
    let filled_x = track.left + ((w as f64) * clamped).round() as i32;
    if filled_x > track.left + 2 {
        let filled = RECT {
            left: track.left,
            top: track.top,
            right: filled_x,
            bottom: track.bottom,
        };
        let rgn = CreateRoundRectRgn(
            filled.left,
            filled.top,
            filled.right + 1,
            filled.bottom + 1,
            6,
            6,
        );
        let saved = SaveDC(hdc);
        let _ = SelectClipRgn(hdc, rgn);
        fill_gradient_rect(hdc, &filled, pal.primary_start, pal.primary_end, true);
        let _ = RestoreDC(hdc, saved);
        let _ = DeleteObject(rgn);
    }
    let br_k = CreateSolidBrush(COLORREF(0x00FF_FFFF));
    let pen_k = CreatePen(PS_SOLID, 2, pal.primary_end);
    let ob = SelectObject(hdc, br_k);
    let op = SelectObject(hdc, pen_k);
    let _ = Ellipse(hdc, filled_x - 6, cy - 6, filled_x + 6, cy + 6);
    SelectObject(hdc, ob);
    SelectObject(hdc, op);
    let _ = DeleteObject(br_k);
    let _ = DeleteObject(pen_k);
}

/// 纯 Win32 GDI 清晰矢量符号（零 GDI+ 依赖）
unsafe fn gdi_draw_glyph(hdc: HDC, kind: usize, x: i32, y: i32, sz: i32, col: COLORREF) {
    let br = CreateSolidBrush(col);
    let pen = CreatePen(PS_SOLID, (sz / 8).max(1), col);
    let ob = SelectObject(hdc, br);
    let op = SelectObject(hdc, pen);
    let mid_y = y + sz / 2;
    match kind {
        0 => {
            // Play triangle
            let pts = [
                POINT { x: x + sz / 5, y: y + sz / 8 },
                POINT { x: x + sz - sz / 8, y: mid_y },
                POINT { x: x + sz / 5, y: y + sz - sz / 8 },
            ];
            let _ = Polygon(hdc, &pts);
        }
        1 => {
            // Pause two bars
            let bw = (sz / 4).max(2);
            let r1 = RECT { left: x + sz / 5, top: y + sz / 7, right: x + sz / 5 + bw, bottom: y + sz - sz / 7 };
            let r2 = RECT { left: x + sz - sz / 5 - bw, top: y + sz / 7, right: x + sz - sz / 5, bottom: y + sz - sz / 7 };
            FillRect(hdc, &r1, br);
            FillRect(hdc, &r2, br);
        }
        2 => {
            // Prev (bar + left triangle)
            let bar = RECT { left: x + sz / 8, top: y + sz / 6, right: x + sz / 8 + (sz / 7).max(2), bottom: y + sz - sz / 6 };
            FillRect(hdc, &bar, br);
            let pts = [
                POINT { x: x + sz - sz / 8, y: y + sz / 6 },
                POINT { x: x + sz / 3, y: mid_y },
                POINT { x: x + sz - sz / 8, y: y + sz - sz / 6 },
            ];
            let _ = Polygon(hdc, &pts);
        }
        3 => {
            // Next (right triangle + bar)
            let pts = [
                POINT { x: x + sz / 8, y: y + sz / 6 },
                POINT { x: x + sz - sz / 3, y: mid_y },
                POINT { x: x + sz / 8, y: y + sz - sz / 6 },
            ];
            let _ = Polygon(hdc, &pts);
            let bar = RECT { left: x + sz - sz / 8 - (sz / 7).max(2), top: y + sz / 6, right: x + sz - sz / 8, bottom: y + sz - sz / 6 };
            FillRect(hdc, &bar, br);
        }
        4 => {
            // Mode (two opposing arrows)
            let y1 = y + sz / 3;
            let y2 = y + (sz * 2) / 3;
            let _ = MoveToEx(hdc, x + 2, y1, None);
            let _ = LineTo(hdc, x + sz - 2, y1);
            let _ = MoveToEx(hdc, x + sz - 5, y1 - 3, None);
            let _ = LineTo(hdc, x + sz - 2, y1);
            let _ = LineTo(hdc, x + sz - 5, y1 + 3);
            let _ = MoveToEx(hdc, x + sz - 2, y2, None);
            let _ = LineTo(hdc, x + 2, y2);
            let _ = MoveToEx(hdc, x + 5, y2 - 3, None);
            let _ = LineTo(hdc, x + 2, y2);
            let _ = LineTo(hdc, x + 5, y2 + 3);
        }
        5 => {
            // Speaker (unmuted)
            let pts = [
                POINT { x: x + 2, y: mid_y - sz / 6 },
                POINT { x: x + sz / 3, y: mid_y - sz / 6 },
                POINT { x: x + (sz * 3) / 5, y: y + sz / 6 },
                POINT { x: x + (sz * 3) / 5, y: y + sz - sz / 6 },
                POINT { x: x + sz / 3, y: mid_y + sz / 6 },
                POINT { x: x + 2, y: mid_y + sz / 6 },
            ];
            let _ = Polygon(hdc, &pts);
            let _ = MoveToEx(hdc, x + (sz * 4) / 5, mid_y - sz / 4, None);
            let _ = LineTo(hdc, x + (sz * 4) / 5 + 2, mid_y);
            let _ = LineTo(hdc, x + (sz * 4) / 5, mid_y + sz / 4);
        }
        6 => {
            // Speaker muted (with X)
            let pts = [
                POINT { x: x + 2, y: mid_y - sz / 6 },
                POINT { x: x + sz / 3, y: mid_y - sz / 6 },
                POINT { x: x + (sz * 4) / 7, y: y + sz / 6 },
                POINT { x: x + (sz * 4) / 7, y: y + sz - sz / 6 },
                POINT { x: x + sz / 3, y: mid_y + sz / 6 },
                POINT { x: x + 2, y: mid_y + sz / 6 },
            ];
            let _ = Polygon(hdc, &pts);
            let _ = MoveToEx(hdc, x + (sz * 2) / 3, mid_y - 3, None);
            let _ = LineTo(hdc, x + sz - 1, mid_y + 4);
            let _ = MoveToEx(hdc, x + sz - 1, mid_y - 3, None);
            let _ = LineTo(hdc, x + (sz * 2) / 3, mid_y + 4);
        }
        _ => {
            // Exit (power / door-arrow)
            let _ = MoveToEx(hdc, x + sz / 2, y + 2, None);
            let _ = LineTo(hdc, x + 2, y + 2);
            let _ = LineTo(hdc, x + 2, y + sz - 2);
            let _ = LineTo(hdc, x + sz / 2, y + sz - 2);
            let _ = MoveToEx(hdc, x + sz / 3, mid_y, None);
            let _ = LineTo(hdc, x + sz - 2, mid_y);
            let _ = MoveToEx(hdc, x + sz - 5, mid_y - 3, None);
            let _ = LineTo(hdc, x + sz - 2, mid_y);
            let _ = LineTo(hdc, x + sz - 5, mid_y + 3);
        }
    }
    SelectObject(hdc, ob);
    SelectObject(hdc, op);
    let _ = DeleteObject(br);
    let _ = DeleteObject(pen);
}

unsafe fn set_popup_vol_from_x(st: &mut TrayPopupState, hwnd: HWND, x: i32) {
    let ratio = slider_ratio(&st.rc_vol_slider, x);
    let pct = (ratio * 100.0).round() as u32;
    if pct != st.vol_pct {
        st.vol_pct = pct;
        if pct > 0 {
            st.pre_mute_pct = pct;
        }
        let _ = PostMessageW(st.owner, WM_TRAY_SET_VOL, WPARAM(pct as usize), LPARAM(0));
        let _ = InvalidateRect(hwnd, None, false);
    }
}

unsafe extern "system" fn tray_popup_proc(
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
) -> LRESULT {
    if msg == WM_NCCREATE {
        let cs = &*(lp.0 as *const CREATESTRUCTW);
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, cs.lpCreateParams as isize);
        return DefWindowProcW(hwnd, msg, wp, lp);
    }
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut TrayPopupState;
    if ptr.is_null() {
        return DefWindowProcW(hwnd, msg, wp, lp);
    }
    let st = &mut *ptr;

    match msg {
        WM_ERASEBKGND => LRESULT(1),
        WM_ACTIVATE => {
            if (wp.0 & 0xFFFF) == 0 && !st.dragging_vol {
                let _ = DestroyWindow(hwnd);
            }
            LRESULT(0)
        }
        WM_KEYDOWN => {
            if wp.0 == 0x1B {
                let _ = DestroyWindow(hwnd);
            }
            LRESULT(0)
        }
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut ps);
            let mut rc = RECT::default();
            let _ = GetClientRect(hwnd, &mut rc);
            let w = (rc.right - rc.left).max(1);
            let h = (rc.bottom - rc.top).max(1);

            let mem = CreateCompatibleDC(hdc);
            let bm = CreateCompatibleBitmap(hdc, w, h);
            let old = SelectObject(mem, bm);

            let p = st.pal;
            let br_bg = CreateSolidBrush(p.card);
            FillRect(mem, &rc, br_bg);
            let _ = DeleteObject(br_bg);
            gdi_round_box(mem, &rc, p.card, p.primary_start, 10);

            let s = |v: i32| (v as f32 * st.dpi as f32 / 96.0).round() as i32;
            let old_f = SelectObject(mem, st.font);
            SetBkMode(mem, TRANSPARENT);

            let labels = [
                if st.is_playing {
                    "暂停播放".to_string()
                } else {
                    "继续播放".to_string()
                },
                "上一首".to_string(),
                "下一首".to_string(),
                format!("模式：{}", mode_cn(&st.mode)),
                String::new(),
                "退出 KuLite".to_string(),
            ];
            let glyphs = [if st.is_playing { 1 } else { 0 }, 2, 3, 4, 5, 7];
            let isz = s(14);

            for i in 0..6 {
                let r = st.rc_rows[i];
                if i == 4 {
                    let sep = RECT {
                        left: r.left + s(6),
                        top: r.top - s(2),
                        right: r.right - s(6),
                        bottom: r.top - s(1),
                    };
                    let br_sep = CreateSolidBrush(p.border);
                    FillRect(mem, &sep, br_sep);
                    let _ = DeleteObject(br_sep);

                    let ix = st.rc_vol_icon.left + s(4);
                    let iy = st.rc_vol_icon.top + (st.rc_vol_icon.bottom - st.rc_vol_icon.top - isz) / 2;
                    gdi_draw_glyph(mem, if st.vol_pct == 0 { 6 } else { 5 }, ix, iy, isz, p.sel_text);

                    SetTextColor(mem, p.sel_text);
                    let mut wt = wide(&format!("{}%", st.vol_pct));
                    let mut tr = st.rc_vol_icon;
                    tr.left = ix + isz + s(5);
                    let len = wt.len().saturating_sub(1);
                    let _ = DrawTextW(
                        mem,
                        &mut wt[..len],
                        &mut tr,
                        DT_LEFT | DT_VCENTER | DT_SINGLELINE,
                    );

                    gdi_draw_vol_slider(mem, &st.rc_vol_slider, st.vol_pct as f64 / 100.0, &p);
                    continue;
                }
                if i == 5 {
                    let sep = RECT {
                        left: r.left + s(6),
                        top: r.top - s(3),
                        right: r.right - s(6),
                        bottom: r.top - s(2),
                    };
                    let br_sep = CreateSolidBrush(p.border);
                    FillRect(mem, &sep, br_sep);
                    let _ = DeleteObject(br_sep);
                }

                if st.hover_row == i as i32 {
                    gdi_round_box(mem, &r, p.sel_bg, p.border, 8);
                }
                let col = if i == 5 {
                    p.accent_end
                } else if st.hover_row == i as i32 {
                    p.sel_text
                } else {
                    p.text
                };
                let ic_col = if i == 5 {
                    p.accent_end
                } else if i == 0 || st.hover_row == i as i32 {
                    p.primary_end
                } else {
                    p.dim
                };
                let ix = r.left + s(11);
                let iy = r.top + (r.bottom - r.top - isz) / 2;
                gdi_draw_glyph(mem, glyphs[i], ix, iy, isz, ic_col);

                SetTextColor(mem, col);
                let mut wt = wide(&labels[i]);
                let mut tr = r;
                tr.left = ix + isz + s(10);
                tr.right -= s(8);
                let len = wt.len().saturating_sub(1);
                let _ = DrawTextW(
                    mem,
                    &mut wt[..len],
                    &mut tr,
                    DT_LEFT | DT_VCENTER | DT_SINGLELINE,
                );
            }

            SelectObject(mem, old_f);
            let _ = BitBlt(hdc, 0, 0, w, h, mem, 0, 0, SRCCOPY);
            SelectObject(mem, old);
            let _ = DeleteObject(bm);
            let _ = DeleteDC(mem);
            let _ = EndPaint(hwnd, &mut ps);
            LRESULT(0)
        }
        WM_SETCURSOR => {
            if (lp.0 & 0xFFFF) as u32 == HTCLIENT {
                if let Ok(hand) = LoadCursorW(None, IDC_HAND) {
                    SetCursor(hand);
                    return LRESULT(1);
                }
            }
            DefWindowProcW(hwnd, msg, wp, lp)
        }
        WM_MOUSEMOVE => {
            let x = (lp.0 & 0xFFFF) as i16 as i32;
            let y = ((lp.0 >> 16) & 0xFFFF) as i16 as i32;
            if !st.tracking_mouse {
                let mut tme = TRACKMOUSEEVENT {
                    cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: hwnd,
                    dwHoverTime: 0,
                };
                if TrackMouseEvent(&mut tme).is_ok() {
                    st.tracking_mouse = true;
                }
            }
            if st.dragging_vol {
                set_popup_vol_from_x(st, hwnd, x);
                return LRESULT(0);
            }
            let mut new_hover = -1;
            for i in 0..6 {
                if i != 4 && pt_in(&st.rc_rows[i], x, y) {
                    new_hover = i as i32;
                    break;
                }
            }
            if new_hover != st.hover_row {
                st.hover_row = new_hover;
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }
        WM_MOUSELEAVE => {
            st.tracking_mouse = false;
            if st.hover_row != -1 {
                st.hover_row = -1;
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let x = (lp.0 & 0xFFFF) as i16 as i32;
            let y = ((lp.0 >> 16) & 0xFFFF) as i16 as i32;
            if pt_in(&st.rc_vol_slider, x, y) {
                st.dragging_vol = true;
                SetCapture(hwnd);
                set_popup_vol_from_x(st, hwnd, x);
                return LRESULT(0);
            }
            if pt_in(&st.rc_vol_icon, x, y) {
                if st.vol_pct > 0 {
                    st.pre_mute_pct = st.vol_pct;
                    st.vol_pct = 0;
                } else {
                    st.vol_pct = if st.pre_mute_pct > 0 {
                        st.pre_mute_pct
                    } else {
                        80
                    };
                }
                let _ = PostMessageW(
                    st.owner,
                    WM_TRAY_SET_VOL,
                    WPARAM(st.vol_pct as usize),
                    LPARAM(0),
                );
                let _ = InvalidateRect(hwnd, None, false);
                return LRESULT(0);
            }
            if pt_in(&st.rc_rows[0], x, y) {
                st.is_playing = !st.is_playing;
                let _ = PostMessageW(
                    st.owner,
                    WM_COMMAND,
                    WPARAM(TRAY_CMD_PLAY_PAUSE),
                    LPARAM(0),
                );
                let _ = InvalidateRect(hwnd, None, false);
            } else if pt_in(&st.rc_rows[1], x, y) {
                st.is_playing = true;
                let _ = PostMessageW(st.owner, WM_COMMAND, WPARAM(TRAY_CMD_PREV), LPARAM(0));
                let _ = InvalidateRect(hwnd, None, false);
            } else if pt_in(&st.rc_rows[2], x, y) {
                st.is_playing = true;
                let _ = PostMessageW(st.owner, WM_COMMAND, WPARAM(TRAY_CMD_NEXT), LPARAM(0));
                let _ = InvalidateRect(hwnd, None, false);
            } else if pt_in(&st.rc_rows[3], x, y) {
                st.mode = match st.mode.as_str() {
                    "loop" => "one",
                    "one" => "shuffle",
                    _ => "loop",
                }
                .into();
                let _ = PostMessageW(st.owner, WM_COMMAND, WPARAM(TRAY_CMD_MODE), LPARAM(0));
                let _ = InvalidateRect(hwnd, None, false);
            } else if pt_in(&st.rc_rows[5], x, y) {
                let _ = PostMessageW(st.owner, WM_COMMAND, WPARAM(TRAY_CMD_EXIT), LPARAM(0));
                let _ = DestroyWindow(hwnd);
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            if st.dragging_vol {
                st.dragging_vol = false;
                let _ = ReleaseCapture();
            }
            LRESULT(0)
        }
        WM_CAPTURECHANGED => {
            st.dragging_vol = false;
            LRESULT(0)
        }
        WM_MOUSEWHEEL => {
            let delta = ((wp.0 >> 16) & 0xFFFF) as i16;
            let next = (st.vol_pct as i32 + if delta > 0 { 5 } else { -5 }).clamp(0, 100) as u32;
            st.vol_pct = next;
            if next > 0 {
                st.pre_mute_pct = next;
            }
            let _ = PostMessageW(st.owner, WM_TRAY_SET_VOL, WPARAM(next as usize), LPARAM(0));
            let _ = InvalidateRect(hwnd, None, false);
            LRESULT(0)
        }
        WM_NCDESTROY => {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            drop(Box::from_raw(ptr));
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

fn write_tip(dst: &mut [u16; 128], text: &str) {
    let encoded: Vec<u16> = text.encode_utf16().take(127).collect();
    for (i, &u) in encoded.iter().enumerate() {
        dst[i] = u;
    }
    dst[encoded.len()] = 0;
}

/// 加载嵌入到 EXE `.rsrc` 的高清多尺寸应用图标（ID=1，零额外计算/内存）
pub fn load_app_icon() -> HICON {
    unsafe {
        if let Ok(hinst) = GetModuleHandleW(None) {
            if let Ok(h) = LoadImageW(
                hinst,
                PCWSTR(1usize as *const u16),
                IMAGE_ICON,
                0,
                0,
                LR_DEFAULTSIZE | LR_SHARED,
            ) {
                if !h.is_invalid() {
                    if let Ok(dup) = CopyIcon(HICON(h.0)) {
                        return dup;
                    }
                }
            }
        }
        LoadIconW(None, IDI_APPLICATION).unwrap_or_default()
    }
}
