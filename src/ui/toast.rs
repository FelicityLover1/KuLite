//! 零闪烁独立悬浮提示条（Owned WS_POPUP + WS_EX_NOACTIVATE + 双缓冲自绘 + Windows 11 圆角阴影）
//! - 彻底解决 WS_CHILD 与底层子控件重绘抢 Z 序导致的闪动问题
//! - 不使用 WS_EX_TOPMOST，严格浮于 KuLite 主窗之上、其他应用之下，永不抢占输入焦点

use std::sync::OnceLock;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::ui::app_layout::ID_TOAST_BANNER;
use crate::ui::controls::draw_gradient_card;
use crate::ui::icons::{draw_lucide_icon, LucideIcon};
use crate::ui::theme::{apply_win11_popup_style, wide, Palette};

static TOAST_CLASS_REG: OnceLock<()> = OnceLock::new();

struct ToastWndData {
    owner: HWND,
    pal: Palette,
    font: HFONT,
    dpi: u32,
    text: String,
}

pub struct FloatingToast {
    hwnd: HWND,
    visible: bool,
    last_text: String,
    last_pal_id: &'static str,
    last_screen_rc: RECT,
}

impl FloatingToast {
    pub fn new() -> Self {
        Self {
            hwnd: HWND::default(),
            visible: false,
            last_text: String::new(),
            last_pal_id: "",
            last_screen_rc: RECT::default(),
        }
    }

    fn ensure_created(&mut self, owner: HWND, pal: Palette, font: HFONT, dpi: u32) -> bool {
        unsafe {
            if !self.hwnd.0.is_null() && IsWindow(self.hwnd).as_bool() {
                return true;
            }
            let hinst = GetModuleHandleW(None).unwrap_or_default();
            let cls = wide("KuLiteFloatingToastPopup");
            TOAST_CLASS_REG.get_or_init(|| {
                let wc = WNDCLASSW {
                    lpfnWndProc: Some(toast_wnd_proc),
                    hInstance: hinst.into(),
                    lpszClassName: PCWSTR(cls.as_ptr()),
                    hCursor: LoadCursorW(None, IDC_HAND).unwrap_or_default(),
                    style: CS_DROPSHADOW,
                    ..Default::default()
                };
                let _ = RegisterClassW(&wc);
            });
            let data = Box::new(ToastWndData {
                owner,
                pal,
                font,
                dpi,
                text: String::new(),
            });
            let raw = Box::into_raw(data);
            if let Ok(h) = CreateWindowExW(
                WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                PCWSTR(cls.as_ptr()),
                PCWSTR::null(),
                WS_POPUP,
                0,
                0,
                10,
                10,
                owner,
                None,
                hinst,
                Some(raw as *const _),
            ) {
                apply_win11_popup_style(h, pal.is_dark);
                self.hwnd = h;
                true
            } else {
                drop(Box::from_raw(raw));
                false
            }
        }
    }

    fn client_to_screen_rect(owner: HWND, client_rc: &RECT) -> RECT {
        let mut pt = POINT {
            x: client_rc.left,
            y: client_rc.top,
        };
        unsafe {
            let _ = ClientToScreen(owner, &mut pt);
        }
        RECT {
            left: pt.x,
            top: pt.y,
            right: pt.x + (client_rc.right - client_rc.left),
            bottom: pt.y + (client_rc.bottom - client_rc.top),
        }
    }

    /// 差量更新：文案、位置、主题均未变化时完全跳过重绘，杜绝任何闪烁
    pub fn show_or_update(
        &mut self,
        owner: HWND,
        anchor_client_rc: &RECT,
        pal: Palette,
        font: HFONT,
        dpi: u32,
        text: &str,
    ) {
        unsafe {
            if !IsWindowVisible(owner).as_bool() || IsIconic(owner).as_bool() {
                self.hide();
                return;
            }
        }
        if !self.ensure_created(owner, pal, font, dpi) {
            return;
        }
        let screen_rc = Self::client_to_screen_rect(owner, anchor_client_rc);
        let w = (screen_rc.right - screen_rc.left).max(60);
        let h = (screen_rc.bottom - screen_rc.top).max(24);
        let same_rect = screen_rc.left == self.last_screen_rc.left
            && screen_rc.top == self.last_screen_rc.top
            && screen_rc.right == self.last_screen_rc.right
            && screen_rc.bottom == self.last_screen_rc.bottom;
        let same_text = self.last_text == text;
        let same_pal = self.last_pal_id == pal.id;

        if self.visible && same_rect && same_text && same_pal {
            return;
        }

        unsafe {
            let ptr = GetWindowLongPtrW(self.hwnd, GWLP_USERDATA) as *mut ToastWndData;
            if !ptr.is_null() {
                let d = &mut *ptr;
                d.pal = pal;
                d.font = font;
                d.dpi = dpi;
                d.text.clear();
                d.text.push_str(text);
            }
            if !same_pal {
                apply_win11_popup_style(self.hwnd, pal.is_dark);
            }
            if !same_rect || !self.visible {
                let _ = SetWindowPos(
                    self.hwnd,
                    None,
                    screen_rc.left,
                    screen_rc.top,
                    w,
                    h,
                    SWP_NOZORDER | SWP_NOACTIVATE,
                );
                self.last_screen_rc = screen_rc;
            }
            if !self.visible {
                let _ = ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
                self.visible = true;
            }
            if !same_text || !same_pal {
                let _ = InvalidateRect(self.hwnd, None, false);
            }
        }
        self.last_text.clear();
        self.last_text.push_str(text);
        self.last_pal_id = pal.id;
    }

    pub fn reposition(&mut self, owner: HWND, anchor_client_rc: &RECT) {
        if !self.visible || self.hwnd.0.is_null() {
            return;
        }
        unsafe {
            if !IsWindowVisible(owner).as_bool() || IsIconic(owner).as_bool() {
                self.hide();
                return;
            }
        }
        let screen_rc = Self::client_to_screen_rect(owner, anchor_client_rc);
        if screen_rc.left == self.last_screen_rc.left
            && screen_rc.top == self.last_screen_rc.top
            && screen_rc.right == self.last_screen_rc.right
            && screen_rc.bottom == self.last_screen_rc.bottom
        {
            return;
        }
        let w = (screen_rc.right - screen_rc.left).max(60);
        let h = (screen_rc.bottom - screen_rc.top).max(24);
        unsafe {
            let _ = SetWindowPos(
                self.hwnd,
                None,
                screen_rc.left,
                screen_rc.top,
                w,
                h,
                SWP_NOZORDER | SWP_NOACTIVATE,
            );
        }
        self.last_screen_rc = screen_rc;
    }

    pub fn update_font(&mut self, font: HFONT, dpi: u32) {
        if self.hwnd.0.is_null() {
            return;
        }
        unsafe {
            let ptr = GetWindowLongPtrW(self.hwnd, GWLP_USERDATA) as *mut ToastWndData;
            if !ptr.is_null() {
                let d = &mut *ptr;
                d.font = font;
                d.dpi = dpi;
            }
            if self.visible {
                let _ = InvalidateRect(self.hwnd, None, false);
            }
        }
    }

    pub fn hide(&mut self) {
        if !self.visible {
            return;
        }
        self.visible = false;
        if !self.hwnd.0.is_null() {
            unsafe {
                let _ = ShowWindow(self.hwnd, SW_HIDE);
            }
        }
    }
}

impl Drop for FloatingToast {
    fn drop(&mut self) {
        if !self.hwnd.0.is_null() {
            unsafe {
                if IsWindow(self.hwnd).as_bool() {
                    let _ = DestroyWindow(self.hwnd);
                }
            }
            self.hwnd = HWND::default();
        }
    }
}

unsafe extern "system" fn toast_wnd_proc(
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
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut ToastWndData;
    if ptr.is_null() {
        return DefWindowProcW(hwnd, msg, wp, lp);
    }
    let d = &mut *ptr;

    match msg {
        WM_ERASEBKGND => LRESULT(1),
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        WM_LBUTTONDOWN => {
            let _ = PostMessageW(d.owner, WM_COMMAND, WPARAM(ID_TOAST_BANNER as usize), LPARAM(0));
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

            let p = d.pal;
            let bg_br = CreateSolidBrush(p.card);
            FillRect(mem, &rc, bg_br);
            let _ = DeleteObject(bg_br);
            draw_gradient_card(mem, &rc, p.sel_bg, p.card, p.primary_end, 10);

            let s = |v: f32| v * d.dpi as f32 / 96.0;
            let isz = s(14.5).clamp(13.0, 20.0);
            let ix = s(10.0);
            let iy = (h as f32 - isz) * 0.5;
            draw_lucide_icon(mem, LucideIcon::Sparkles, ix, iy, isz, p.primary_end, 1.9, false);

            SetBkMode(mem, TRANSPARENT);
            SetTextColor(mem, p.sel_text);
            let old_f = SelectObject(mem, d.font);
            let mut wt = wide(&d.text);
            let mut tr = RECT {
                left: (ix + isz + s(7.0)).round() as i32,
                top: 0,
                right: w - s(10.0).round() as i32,
                bottom: h,
            };
            let len = wt.len().saturating_sub(1);
            let _ = DrawTextW(
                mem,
                &mut wt[..len],
                &mut tr,
                DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
            );
            SelectObject(mem, old_f);

            let _ = BitBlt(hdc, 0, 0, w, h, mem, 0, 0, SRCCOPY);
            SelectObject(mem, old);
            let _ = DeleteObject(bm);
            let _ = DeleteDC(mem);
            let _ = EndPaint(hwnd, &mut ps);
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
