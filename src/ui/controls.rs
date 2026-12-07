use std::path::Path;
use std::sync::atomic::{AtomicIsize, AtomicUsize, Ordering};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::Controls::*;
use windows::Win32::UI::Input::KeyboardAndMouse::{TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::ui::icons::{
    cr_to_argb, cr_to_argb_alpha, draw_lucide_icon, draw_rounded_hbitmap, gp, gp_make_round_path,
    GpRectF, LucideIcon,
};
use crate::ui::theme::*;

static ORIG_BTN_PROC: AtomicIsize = AtomicIsize::new(0);
static HOVER_BTN_HWND: AtomicUsize = AtomicUsize::new(0);

#[inline]
pub fn is_btn_hovered(hwnd: HWND) -> bool {
    !hwnd.0.is_null() && HOVER_BTN_HWND.load(Ordering::Relaxed) == hwnd.0 as usize
}

unsafe extern "system" fn hover_btn_proc(
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
) -> LRESULT {
    match msg {
        WM_MOUSEMOVE => {
            let me = hwnd.0 as usize;
            let prev = HOVER_BTN_HWND.swap(me, Ordering::Relaxed);
            if prev != me {
                if prev != 0 {
                    let _ = InvalidateRect(HWND(prev as *mut _), None, false);
                }
                let mut tme = TRACKMOUSEEVENT {
                    cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: hwnd,
                    dwHoverTime: 0,
                };
                let _ = TrackMouseEvent(&mut tme);
                let _ = InvalidateRect(hwnd, None, false);
            }
        }
        WM_MOUSELEAVE => {
            if HOVER_BTN_HWND
                .compare_exchange(hwnd.0 as usize, 0, Ordering::Relaxed, Ordering::Relaxed)
                .is_ok()
            {
                let _ = InvalidateRect(hwnd, None, false);
            }
        }
        WM_ERASEBKGND => return LRESULT(1),
        WM_SETCURSOR => {
            if let Ok(hand) = LoadCursorW(None, IDC_HAND) {
                SetCursor(hand);
                return LRESULT(1);
            }
        }
        WM_DESTROY => {
            let _ = HOVER_BTN_HWND.compare_exchange(
                hwnd.0 as usize,
                0,
                Ordering::Relaxed,
                Ordering::Relaxed,
            );
        }
        _ => {}
    }
    let orig = ORIG_BTN_PROC.load(Ordering::Relaxed);
    if orig != 0 {
        let func: unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT =
            std::mem::transmute(orig);
        return CallWindowProcW(Some(func), hwnd, msg, wp, lp);
    }
    DefWindowProcW(hwnd, msg, wp, lp)
}

/// 为自绘按钮挂载轻量级全局悬停态与手型光标（零堆分配，全窗口共用单一 WndProc）
pub fn install_button_hover(btn: HWND) {
    if btn.0.is_null() {
        return;
    }
    unsafe {
        let prev = SetWindowLongPtrW(
            btn,
            GWLP_WNDPROC,
            hover_btn_proc as *const () as usize as isize,
        );
        if prev != 0 && prev != hover_btn_proc as *const () as usize as isize {
            let _ = ORIG_BTN_PROC.compare_exchange(0, prev, Ordering::SeqCst, Ordering::SeqCst);
        }
    }
}

pub fn set_text(hwnd: HWND, text: &str) {
    let w = wide(text);
    unsafe {
        let _ = SetWindowTextW(hwnd, PCWSTR(w.as_ptr()));
    }
}

pub fn get_text(hwnd: HWND) -> String {
    unsafe {
        let len = GetWindowTextLengthW(hwnd);
        if len <= 0 {
            return String::new();
        }
        let mut buf = vec![0u16; (len + 1) as usize];
        let got = GetWindowTextW(hwnd, &mut buf);
        String::from_utf16_lossy(&buf[..got as usize])
    }
}

pub fn set_check(hwnd: HWND, checked: bool) {
    unsafe {
        SendMessageW(
            hwnd,
            BM_SETCHECK,
            WPARAM(if checked {
                BST_CHECKED.0 as usize
            } else {
                BST_UNCHECKED.0 as usize
            }),
            LPARAM(0),
        );
    }
}

pub fn is_checked(hwnd: HWND) -> bool {
    unsafe { SendMessageW(hwnd, BM_GETCHECK, WPARAM(0), LPARAM(0)).0 as u32 == BST_CHECKED.0 }
}

pub fn show_ctrl(hwnd: HWND, visible: bool) {
    if !hwnd.0.is_null() {
        unsafe {
            // 读取子控件自身 WS_VISIBLE 位（父窗口隐藏时 IsWindowVisible 恒为 false，不能误用）
            let is_vis = (GetWindowLongW(hwnd, GWL_STYLE) as u32 & WS_VISIBLE.0) != 0;
            if is_vis != visible {
                let _ = ShowWindow(hwnd, if visible { SW_SHOWNOACTIVATE } else { SW_HIDE });
            }
        }
    }
}

pub fn move_ctrl(hwnd: HWND, x: i32, y: i32, w: i32, h: i32) {
    if !hwnd.0.is_null() {
        unsafe {
            // 配合 do_layout 的 WM_SETREDRAW 批量重绘：禁止每个子控件移动时各自同步重绘导致逐个闪烁
            let _ = SetWindowPos(
                hwnd,
                None,
                x,
                y,
                w.max(0),
                h.max(0),
                SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOREDRAW,
            );
        }
    }
}

pub fn create_ctrl(
    parent: HWND,
    hinst: HINSTANCE,
    cls: &str,
    text: &str,
    style: WINDOW_STYLE,
    ex_style: WINDOW_EX_STYLE,
    id: i32,
    font: HFONT,
) -> HWND {
    let wc = wide(cls);
    let wt = wide(text);
    unsafe {
        let c = CreateWindowExW(
            ex_style,
            PCWSTR(wc.as_ptr()),
            PCWSTR(wt.as_ptr()),
            WS_CHILD | WS_VISIBLE | WS_CLIPSIBLINGS | style,
            0,
            0,
            10,
            10,
            parent,
            HMENU(id as *mut _),
            hinst,
            None,
        )
        .unwrap_or_default();
        if !font.0.is_null() {
            SendMessageW(c, WM_SETFONT, WPARAM(font.0 as usize), LPARAM(0));
        }
        if cls.eq_ignore_ascii_case("BUTTON") && (style.0 & BS_OWNERDRAW as u32) != 0 {
            install_button_hover(c);
        }
        c
    }
}

static ORIG_LV_PROC: AtomicIsize = AtomicIsize::new(0);

unsafe extern "system" fn lv_subclass_proc(
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
) -> LRESULT {
    if msg == WM_NOTIFY {
        let hdr = &*(lp.0 as *const NMHDR);
        if hdr.code == NM_CUSTOMDRAW {
            if let Ok(parent) = GetParent(hwnd) {
                if !parent.0.is_null() {
                    let res = SendMessageW(parent, WM_NOTIFY, wp, lp);
                    if res.0 != 0 {
                        return res;
                    }
                }
            }
        }
    }
    let orig = ORIG_LV_PROC.load(Ordering::Relaxed);
    if orig != 0 {
        let func: unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT =
            std::mem::transmute(orig);
        return CallWindowProcW(Some(func), hwnd, msg, wp, lp);
    }
    DefWindowProcW(hwnd, msg, wp, lp)
}

pub fn setup_themed_listview(lv: HWND, cols: &[(&str, i32)], pal: &Palette) -> HWND {
    unsafe {
        let prev = SetWindowLongPtrW(
            lv,
            GWLP_WNDPROC,
            lv_subclass_proc as *const () as usize as isize,
        );
        if prev != 0 {
            let _ = ORIG_LV_PROC.compare_exchange(0, prev, Ordering::SeqCst, Ordering::SeqCst);
        }
        apply_control_theme(lv, pal.is_dark, "Explorer", "DarkMode_Explorer");
        let ex = LVS_EX_FULLROWSELECT | LVS_EX_DOUBLEBUFFER;
        SendMessageW(
            lv,
            LVM_SETEXTENDEDLISTVIEWSTYLE,
            WPARAM(ex as usize),
            LPARAM(ex as isize),
        );
        SendMessageW(lv, LVM_SETBKCOLOR, WPARAM(0), LPARAM(pal.bg.0 as isize));
        SendMessageW(lv, LVM_SETTEXTBKCOLOR, WPARAM(0), LPARAM(pal.bg.0 as isize));
        SendMessageW(lv, LVM_SETTEXTCOLOR, WPARAM(0), LPARAM(pal.text.0 as isize));

        for (idx, (title, width)) in cols.iter().enumerate() {
            let mut wt = wide(title);
            let col = LVCOLUMNW {
                mask: LVCF_TEXT | LVCF_WIDTH | LVCF_SUBITEM,
                cx: *width,
                pszText: windows::core::PWSTR(wt.as_mut_ptr()),
                iSubItem: idx as i32,
                ..Default::default()
            };
            SendMessageW(
                lv,
                LVM_INSERTCOLUMNW,
                WPARAM(idx),
                LPARAM(&col as *const _ as isize),
            );
        }
        HWND(SendMessageW(lv, LVM_GETHEADER, WPARAM(0), LPARAM(0)).0 as *mut _)
    }
}

pub fn retheme_listview(lv: HWND, pal: &Palette) {
    unsafe {
        apply_control_theme(lv, pal.is_dark, "Explorer", "DarkMode_Explorer");
        SendMessageW(lv, LVM_SETBKCOLOR, WPARAM(0), LPARAM(pal.bg.0 as isize));
        SendMessageW(lv, LVM_SETTEXTBKCOLOR, WPARAM(0), LPARAM(pal.bg.0 as isize));
        SendMessageW(lv, LVM_SETTEXTCOLOR, WPARAM(0), LPARAM(pal.text.0 as isize));
        let _ = InvalidateRect(lv, None, true);
    }
}

pub fn resize_listview_columns(lv: HWND, total_w: i32, dpi: u32) {
    if lv.0.is_null() || total_w < 200 {
        return;
    }
    let s = |v: i32| (v as f32 * dpi as f32 / 96.0).round() as i32;
    let usable = (total_w - s(24)).max(200);
    let c0 = s(46);
    let c4 = s(64);
    let c5 = s(88);
    let rem = (usable - c0 - c4 - c5).max(160);
    let c1 = (rem * 44) / 100;
    let c2 = (rem * 24) / 100;
    let c3 = (rem - c1 - c2).max(60);
    let widths = [c0, c1, c2, c3, c4, c5];
    unsafe {
        for (i, &w) in widths.iter().enumerate() {
            SendMessageW(lv, LVM_SETCOLUMNWIDTH, WPARAM(i), LPARAM(w as isize));
        }
        let _ = InvalidateRect(lv, None, true);
    }
}

pub fn set_listview_count(lv: HWND, count: usize) {
    unsafe {
        SendMessageW(
            lv,
            LVM_SETITEMCOUNT,
            WPARAM(count),
            LPARAM(LVSICF_NOSCROLL as isize),
        );
        let _ = InvalidateRect(lv, None, true);
    }
}

pub fn listview_selected_index(lv: HWND) -> Option<usize> {
    unsafe {
        let idx = SendMessageW(
            lv,
            LVM_GETNEXTITEM,
            WPARAM(usize::MAX),
            LPARAM(LVNI_SELECTED as isize),
        )
        .0;
        if idx >= 0 {
            Some(idx as usize)
        } else {
            None
        }
    }
}

pub fn listview_focus_and_center(lv: HWND, idx: usize) {
    unsafe {
        let sel_mask = LIST_VIEW_ITEM_STATE_FLAGS(LVIS_SELECTED.0 | LVIS_FOCUSED.0);
        let clear = LVITEMW {
            stateMask: sel_mask,
            state: LIST_VIEW_ITEM_STATE_FLAGS(0),
            ..Default::default()
        };
        SendMessageW(
            lv,
            LVM_SETITEMSTATE,
            WPARAM(usize::MAX),
            LPARAM(&clear as *const _ as isize),
        );

        let sel = LVITEMW {
            stateMask: sel_mask,
            state: sel_mask,
            ..Default::default()
        };
        SendMessageW(lv, LVM_SETITEMSTATE, WPARAM(idx), LPARAM(&sel as *const _ as isize));
        let per_page = SendMessageW(lv, LVM_GETCOUNTPERPAGE, WPARAM(0), LPARAM(0))
            .0
            .max(1) as usize;
        let total = SendMessageW(lv, LVM_GETITEMCOUNT, WPARAM(0), LPARAM(0))
            .0
            .max(0) as usize;
        if total > 0 {
            let bottom = (idx + per_page / 2).min(total - 1);
            let top = idx.saturating_sub(per_page / 2);
            SendMessageW(lv, LVM_ENSUREVISIBLE, WPARAM(bottom), LPARAM(0));
            SendMessageW(lv, LVM_ENSUREVISIBLE, WPARAM(top), LPARAM(0));
            SendMessageW(lv, LVM_ENSUREVISIBLE, WPARAM(idx), LPARAM(0));
        }
        let _ = InvalidateRect(lv, None, true);
    }
}

pub fn draw_card_box(hdc: HDC, rc: &RECT, fill: COLORREF, border: COLORREF, radius: i32) {
    let w = (rc.right - rc.left) as f32;
    let h = (rc.bottom - rc.top) as f32;
    if w <= 1.0 || h <= 1.0 {
        return;
    }
    if let Some(g) = gp() {
        unsafe {
            let mut gfx = 0usize;
            if (g.create_from_hdc)(hdc, &mut gfx) == 0 && gfx != 0 {
                let _ = (g.set_smoothing)(gfx, 4);
                let _ = (g.set_pixel_offset)(gfx, 4);
                let r = (radius as f32 * 0.6).max(2.0);
                let path = gp_make_round_path(
                    g,
                    rc.left as f32 + 0.5,
                    rc.top as f32 + 0.5,
                    (w - 1.0).max(1.0),
                    (h - 1.0).max(1.0),
                    r,
                );
                if path != 0 {
                    let mut br = 0usize;
                    if (g.create_solid)(cr_to_argb(fill), &mut br) == 0 && br != 0 {
                        let _ = (g.fill_path)(gfx, br, path);
                        let _ = (g.delete_brush)(br);
                    }
                    let mut pen = 0usize;
                    if (g.create_pen)(cr_to_argb(border), 1.0, 2, &mut pen) == 0 && pen != 0 {
                        let _ = (g.draw_path)(gfx, pen, path);
                        let _ = (g.delete_pen)(pen);
                    }
                    let _ = (g.delete_path)(path);
                }
                let _ = (g.delete_graphics)(gfx);
                return;
            }
        }
    }
    unsafe {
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
}

/// 现代 Fluent 悬浮卡片：柔和双层微阴影 + 圆角纯色填充 + 顶部微高光 + 精致描边
pub fn draw_elevated_card(
    hdc: HDC,
    rc: &RECT,
    fill: COLORREF,
    border: COLORREF,
    radius: i32,
    is_dark: bool,
) {
    let w = (rc.right - rc.left) as f32;
    let h = (rc.bottom - rc.top) as f32;
    if w <= 2.0 || h <= 2.0 {
        return;
    }
    if let Some(g) = gp() {
        unsafe {
            let mut gfx = 0usize;
            if (g.create_from_hdc)(hdc, &mut gfx) == 0 && gfx != 0 {
                let _ = (g.set_smoothing)(gfx, 4);
                let _ = (g.set_pixel_offset)(gfx, 4);
                let r = (radius as f32 * 0.65).max(3.0);

                // 柔滑双层 Fluent 投影
                let shadow_alpha1: u32 = if is_dark { 0x26 } else { 0x10 };
                let shadow_alpha2: u32 = if is_dark { 0x16 } else { 0x08 };
                for (dy, spread, a) in [(2.5f32, 0.5f32, shadow_alpha1), (4.5f32, 1.5f32, shadow_alpha2)] {
                    let sp = gp_make_round_path(
                        g,
                        rc.left as f32 - spread + 0.5,
                        rc.top as f32 + dy,
                        (w + spread * 2.0 - 1.0).max(1.0),
                        (h - 1.0).max(1.0),
                        r + 1.0,
                    );
                    if sp != 0 {
                        let mut sbr = 0usize;
                        if (g.create_solid)(a << 24, &mut sbr) == 0 && sbr != 0 {
                            let _ = (g.fill_path)(gfx, sbr, sp);
                            let _ = (g.delete_brush)(sbr);
                        }
                        let _ = (g.delete_path)(sp);
                    }
                }

                let path = gp_make_round_path(
                    g,
                    rc.left as f32 + 0.5,
                    rc.top as f32 + 0.5,
                    (w - 1.0).max(1.0),
                    (h - 1.0).max(1.0),
                    r,
                );
                if path != 0 {
                    let mut br = 0usize;
                    if (g.create_solid)(cr_to_argb(fill), &mut br) == 0 && br != 0 {
                        let _ = (g.fill_path)(gfx, br, path);
                        let _ = (g.delete_brush)(br);
                    }
                    let mut pen = 0usize;
                    if (g.create_pen)(cr_to_argb(border), 1.0, 2, &mut pen) == 0 && pen != 0 {
                        let _ = (g.draw_path)(gfx, pen, path);
                        let _ = (g.delete_pen)(pen);
                    }
                    let _ = (g.delete_path)(path);
                }

                // 顶部 1px 玻璃镜面微高光
                let hi_argb = if is_dark { 0x16FF_FFFF } else { 0x90FF_FFFF };
                let mut hpen = 0usize;
                if (g.create_pen)(hi_argb, 1.0, 2, &mut hpen) == 0 && hpen != 0 {
                    let _ = (g.draw_line)(
                        gfx,
                        hpen,
                        rc.left as f32 + r,
                        rc.top as f32 + 1.5,
                        rc.right as f32 - r,
                        rc.top as f32 + 1.5,
                    );
                    let _ = (g.delete_pen)(hpen);
                }
                let _ = (g.delete_graphics)(gfx);
                return;
            }
        }
    }
    draw_card_box(hdc, rc, fill, border, radius);
}

pub fn draw_gradient_card(
    hdc: HDC,
    rc: &RECT,
    c1: COLORREF,
    c2: COLORREF,
    border: COLORREF,
    radius: i32,
) {
    let w = (rc.right - rc.left) as f32;
    let h = (rc.bottom - rc.top) as f32;
    if w <= 1.0 || h <= 1.0 {
        return;
    }
    if let Some(g) = gp() {
        unsafe {
            let mut gfx = 0usize;
            if (g.create_from_hdc)(hdc, &mut gfx) == 0 && gfx != 0 {
                let _ = (g.set_smoothing)(gfx, 4);
                let _ = (g.set_pixel_offset)(gfx, 4);
                let r = (radius as f32 * 0.6).max(2.0);
                let x = rc.left as f32 + 0.5;
                let y = rc.top as f32 + 0.5;
                let rw = (w - 1.0).max(1.0);
                let rh = (h - 1.0).max(1.0);
                let path = gp_make_round_path(g, x, y, rw, rh, r);
                if path != 0 {
                    let grc = GpRectF {
                        x: rc.left as f32,
                        y: rc.top as f32,
                        w: w.max(1.0),
                        h: h.max(1.0),
                    };
                    let mut br = 0usize;
                    if (g.create_line_brush)(&grc, cr_to_argb(c1), cr_to_argb(c2), 0, 3, &mut br) == 0
                        && br != 0
                    {
                        let _ = (g.fill_path)(gfx, br, path);
                        let _ = (g.delete_brush)(br);
                    }
                    let mut pen = 0usize;
                    if (g.create_pen)(cr_to_argb(border), 1.0, 2, &mut pen) == 0 && pen != 0 {
                        let _ = (g.draw_path)(gfx, pen, path);
                        let _ = (g.delete_pen)(pen);
                    }
                    let _ = (g.delete_path)(path);
                }
                let _ = (g.delete_graphics)(gfx);
                return;
            }
        }
    }
    unsafe {
        let rgn = CreateRoundRectRgn(rc.left, rc.top, rc.right + 1, rc.bottom + 1, radius, radius);
        let saved = SaveDC(hdc);
        let _ = SelectClipRgn(hdc, rgn);
        fill_gradient_rect(hdc, rc, c1, c2, true);
        let _ = RestoreDC(hdc, saved);
        let _ = DeleteObject(rgn);

        let pen = CreatePen(PS_SOLID, 1, border);
        let null_br = GetStockObject(NULL_BRUSH);
        let ob = SelectObject(hdc, null_br);
        let op = SelectObject(hdc, pen);
        let _ = RoundRect(hdc, rc.left, rc.top, rc.right, rc.bottom, radius, radius);
        SelectObject(hdc, ob);
        SelectObject(hdc, op);
        let _ = DeleteObject(pen);
    }
}

/// 红心 Radio 专属现代 Hero 卡片：柔滑投影 + 纯净通透卡片底（与所有子控件 100% 零色差融合）+ 右侧同心声波装饰环 + 左侧霓光竖条
pub fn draw_hero_card(hdc: HDC, rc: &RECT, pal: &Palette, radius: i32) {
    let w = (rc.right - rc.left) as f32;
    let h = (rc.bottom - rc.top) as f32;
    if w <= 4.0 || h <= 4.0 {
        return;
    }
    draw_elevated_card(hdc, rc, pal.card, pal.border, radius, pal.is_dark);
    if let Some(g) = gp() {
        unsafe {
            let mut gfx = 0usize;
            if (g.create_from_hdc)(hdc, &mut gfx) == 0 && gfx != 0 {
                let _ = (g.set_smoothing)(gfx, 4);
                let _ = (g.set_pixel_offset)(gfx, 4);

                // 右下角柔和同心声波装饰弧
                let cx = rc.right as f32 - 22.0;
                let cy = rc.bottom as f32 - 20.0;
                let arc_a: u8 = if pal.is_dark { 30 } else { 32 };
                for (rad, sw) in [(24.0f32, 1.5f32), (42.0, 1.4), (60.0, 1.2)] {
                    let mut apen = 0usize;
                    if (g.create_pen)(cr_to_argb_alpha(pal.primary_start, arc_a), sw, 2, &mut apen) == 0
                        && apen != 0
                    {
                        let _ = (g.draw_arc)(
                            gfx,
                            apen,
                            cx - rad,
                            cy - rad,
                            rad * 2.0,
                            rad * 2.0,
                            180.0,
                            90.0,
                        );
                        let _ = (g.delete_pen)(apen);
                    }
                }

                // 左侧霓光圆角竖条
                let bar_p = gp_make_round_path(
                    g,
                    rc.left as f32 + 3.0,
                    rc.top as f32 + 16.0,
                    4.0,
                    (h - 32.0).max(12.0),
                    2.0,
                );
                if bar_p != 0 {
                    let brc = GpRectF {
                        x: rc.left as f32 + 3.0,
                        y: rc.top as f32 + 16.0,
                        w: 4.0,
                        h: (h - 32.0).max(12.0),
                    };
                    let mut bbr = 0usize;
                    if (g.create_line_brush)(
                        &brc,
                        cr_to_argb(pal.primary_start),
                        cr_to_argb(pal.accent_start),
                        1,
                        3,
                        &mut bbr,
                    ) == 0
                        && bbr != 0
                    {
                        let _ = (g.fill_path)(gfx, bbr, bar_p);
                        let _ = (g.delete_brush)(bbr);
                    }
                    let _ = (g.delete_path)(bar_p);
                }

                let _ = (g.delete_graphics)(gfx);
            }
        }
    }
}

/// 现代搜索/筛选框外层圆角容器 + 可选 Lucide 搜索图标
pub fn draw_input_frame(hdc: HDC, rc: &RECT, pal: &Palette, with_search_icon: bool) {
    draw_card_box(hdc, rc, pal.card, pal.border, 10);
    if with_search_icon {
        let h = (rc.bottom - rc.top) as f32;
        let isz = (h * 0.46).clamp(12.0, 16.0);
        let ix = rc.left as f32 + 10.0;
        let iy = rc.top as f32 + (h - isz) * 0.5;
        draw_lucide_icon(hdc, LucideIcon::Search, ix, iy, isz, pal.dim, 1.85, false);
    }
}

/// 顶部侧栏现代品牌标志：圆角渐变声波图标 + KuLite 标题 + Hi-Fi 胶囊徽章
pub fn draw_brand_header(
    hdc: HDC,
    rc: &RECT,
    pal: &Palette,
    font_title: HFONT,
    font_small: HFONT,
    dpi: u32,
) {
    let s = |v: f32| v * dpi as f32 / 96.0;
    let h = (rc.bottom - rc.top) as f32;
    let box_sz = s(30.0).min(h - 2.0).max(20.0);
    let bx = rc.left as f32;
    let by = rc.top as f32 + (h - box_sz) * 0.5;

    // 渐变圆角方标
    let logo_rc = RECT {
        left: bx.round() as i32,
        top: by.round() as i32,
        right: (bx + box_sz).round() as i32,
        bottom: (by + box_sz).round() as i32,
    };
    draw_gradient_card(hdc, &logo_rc, pal.primary_start, pal.primary_end, pal.primary_end, 10);

    // 白色 2026 Lucide AudioLines 声波矢量图标
    let isz = box_sz * 0.58;
    draw_lucide_icon(
        hdc,
        LucideIcon::AudioLines,
        bx + (box_sz - isz) * 0.5,
        by + (box_sz - isz) * 0.5,
        isz,
        COLORREF(0x00FFFFFF),
        2.1,
        false,
    );

    // "KuLite" 品牌名
    unsafe {
        SetBkMode(hdc, TRANSPARENT);
        SetTextColor(hdc, pal.text);
        let old_f = SelectObject(hdc, font_title);
        let mut wt = wide("KuLite");
        let mut tr = RECT {
            left: (bx + box_sz + s(9.0)).round() as i32,
            top: rc.top,
            right: rc.right - s(48.0).round() as i32,
            bottom: rc.bottom,
        };
        let len = wt.len().saturating_sub(1);
        let _ = DrawTextW(hdc, &mut wt[..len], &mut tr, DT_LEFT | DT_VCENTER | DT_SINGLELINE);
        SelectObject(hdc, old_f);
    }

    // 右侧 "LITE" 轻盈渐变胶囊标签
    let badge_w = s(44.0).round() as i32;
    let badge_h = s(19.0).round() as i32;
    let badge_rc = RECT {
        left: rc.right - badge_w,
        top: rc.top + ((rc.bottom - rc.top - badge_h) / 2),
        right: rc.right,
        bottom: rc.top + ((rc.bottom - rc.top + badge_h) / 2),
    };
    let pill_bg = blend_color(pal.side_top, pal.primary_end, if pal.is_dark { 0.28 } else { 0.14 });
    draw_card_box(hdc, &badge_rc, pill_bg, pal.border, 10);
    unsafe {
        SetBkMode(hdc, TRANSPARENT);
        SetTextColor(hdc, pal.sel_text);
        let old_f = SelectObject(hdc, font_small);
        let mut wt = wide("Hi-Fi");
        let mut tr = badge_rc;
        let len = wt.len().saturating_sub(1);
        let _ = DrawTextW(hdc, &mut wt[..len], &mut tr, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
        SelectObject(hdc, old_f);
    }
}

/// 专辑封面艺术卡：支持真实专辑封面圆角抗锯齿渲染 + 柔滑环境阴影；无封面时自动绘制精致黑胶唱片渐变占位图
pub fn draw_album_art(
    hdc: HDC,
    rc: &RECT,
    bmp: Option<(HBITMAP, u32, u32)>,
    is_playing: bool,
    pal: &Palette,
    radius: f32,
) {
    let w = (rc.right - rc.left) as f32;
    let h = (rc.bottom - rc.top) as f32;
    if w <= 4.0 || h <= 4.0 {
        return;
    }

    // 1. 柔和环境投影（播放中带有淡雅主题流光）
    if let Some(g) = gp() {
        unsafe {
            let mut gfx = 0usize;
            if (g.create_from_hdc)(hdc, &mut gfx) == 0 && gfx != 0 {
                let _ = (g.set_smoothing)(gfx, 4);
                let glow_col = if is_playing {
                    cr_to_argb_alpha(pal.primary_end, if pal.is_dark { 64 } else { 44 })
                } else {
                    if pal.is_dark { 0x4000_0000 } else { 0x1A00_0000 }
                };
                let sp = gp_make_round_path(
                    g,
                    rc.left as f32 - 0.5,
                    rc.top as f32 + 2.5,
                    w + 1.0,
                    h + 0.5,
                    radius + 1.0,
                );
                if sp != 0 {
                    let mut br = 0usize;
                    if (g.create_solid)(glow_col, &mut br) == 0 && br != 0 {
                        let _ = (g.fill_path)(gfx, br, sp);
                        let _ = (g.delete_brush)(br);
                    }
                    let _ = (g.delete_path)(sp);
                }
                let _ = (g.delete_graphics)(gfx);
            }
        }
    }

    // 2. 绘制真实专辑封面或高颜值渐变黑胶占位
    let border_argb = if is_playing {
        Some(cr_to_argb_alpha(pal.primary_start, 200))
    } else {
        Some(cr_to_argb_alpha(pal.border, 220))
    };
    if let Some((hbm, bw, bh)) = bmp {
        if draw_rounded_hbitmap(hdc, hbm, bw, bh, rc, radius, border_argb, if is_playing { 1.5 } else { 1.0 }) {
            return;
        }
    }

    // 无封面回退：135° 渐变黑胶艺术卡 + Lucide Disc3 矢量图标
    draw_gradient_card(hdc, rc, pal.primary_start, pal.primary_end, pal.primary_end, (radius * 1.6) as i32);
    let isz = (w.min(h) * 0.52).clamp(18.0, 42.0);
    draw_lucide_icon(
        hdc,
        LucideIcon::Disc3,
        rc.left as f32 + (w - isz) * 0.5,
        rc.top as f32 + (h - isz) * 0.5,
        isz,
        COLORREF(0x00FFFFFF),
        1.8,
        false,
    );
}

/// 侧边栏圆形用户头像（支持 VIP 金/珊瑚微光环，未登录时展示渐变耳机头像）
pub fn draw_user_avatar(
    hdc: HDC,
    rc: &RECT,
    bmp: Option<(HBITMAP, u32, u32)>,
    is_vip: bool,
    pal: &Palette,
) {
    let w = (rc.right - rc.left) as f32;
    let h = (rc.bottom - rc.top) as f32;
    let r = w.min(h) * 0.5;
    if r <= 4.0 {
        return;
    }

    let ring_col = if is_vip {
        cr_to_argb(pal.accent_start)
    } else {
        cr_to_argb(pal.border)
    };

    if let Some((hbm, bw, bh)) = bmp {
        if draw_rounded_hbitmap(hdc, hbm, bw, bh, rc, r, Some(ring_col), if is_vip { 2.0 } else { 1.2 }) {
            return;
        }
    }

    // 默认渐变圆形耳机头像
    if let Some(g) = gp() {
        unsafe {
            let mut gfx = 0usize;
            if (g.create_from_hdc)(hdc, &mut gfx) == 0 && gfx != 0 {
                let _ = (g.set_smoothing)(gfx, 4);
                let grc = GpRectF {
                    x: rc.left as f32,
                    y: rc.top as f32,
                    w,
                    h,
                };
                let mut br = 0usize;
                if (g.create_line_brush_angle)(
                    &grc,
                    cr_to_argb(pal.primary_start),
                    cr_to_argb(if is_vip { pal.accent_start } else { pal.primary_end }),
                    45.0,
                    1,
                    3,
                    &mut br,
                ) == 0
                    && br != 0
                {
                    let _ = (g.fill_ellipse)(gfx, br, rc.left as f32 + 0.5, rc.top as f32 + 0.5, w - 1.0, h - 1.0);
                    let _ = (g.delete_brush)(br);
                }
                let _ = (g.delete_graphics)(gfx);
            }
        }
    }
    let isz = (w.min(h) * 0.52).clamp(14.0, 22.0);
    draw_lucide_icon(
        hdc,
        LucideIcon::Headphones,
        rc.left as f32 + (w - isz) * 0.5,
        rc.top as f32 + (h - isz) * 0.5,
        isz,
        COLORREF(0x00FFFFFF),
        1.9,
        false,
    );
}

/// 底部播放栏状态胶囊徽章（带圆点状态灯 + 柔和半透明底色）
pub fn draw_status_pill(
    hdc: HDC,
    rc: &RECT,
    text: &str,
    accent: COLORREF,
    pal: &Palette,
    font: HFONT,
) {
    if text.trim().is_empty() {
        return;
    }
    let pill_bg = blend_color(pal.elev, accent, if pal.is_dark { 0.22 } else { 0.13 });
    let pill_bd = blend_color(pal.elev, accent, if pal.is_dark { 0.42 } else { 0.30 });
    draw_card_box(hdc, rc, pill_bg, pill_bd, 12);

    // 左侧小状态圆点
    if let Some(g) = gp() {
        unsafe {
            let mut gfx = 0usize;
            if (g.create_from_hdc)(hdc, &mut gfx) == 0 && gfx != 0 {
                let _ = (g.set_smoothing)(gfx, 4);
                let mut br = 0usize;
                if (g.create_solid)(cr_to_argb(accent), &mut br) == 0 && br != 0 {
                    let cy = (rc.top + rc.bottom) as f32 * 0.5;
                    let _ = (g.fill_ellipse)(gfx, br, rc.left as f32 + 8.0, cy - 3.0, 6.0, 6.0);
                    let _ = (g.delete_brush)(br);
                }
                let _ = (g.delete_graphics)(gfx);
            }
        }
    }

    unsafe {
        SetBkMode(hdc, TRANSPARENT);
        SetTextColor(hdc, accent);
        let old_f = SelectObject(hdc, font);
        let mut wt = wide(text);
        let mut tr = RECT {
            left: rc.left + 19,
            top: rc.top,
            right: rc.right - 7,
            bottom: rc.bottom,
        };
        let len = wt.len().saturating_sub(1);
        let _ = DrawTextW(
            hdc,
            &mut wt[..len],
            &mut tr,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
        );
        SelectObject(hdc, old_f);
    }
}

/// 自绘圆角渐变/纯色现代按钮（支持悬停微光、可选 2026 Lucide 矢量图标、侧栏激活竖条）
#[allow(clippy::too_many_arguments)]
pub fn draw_modern_button(
    hdc: HDC,
    rc: &RECT,
    text: &str,
    icon: Option<LucideIcon>,
    icon_filled: bool,
    parent_bg: COLORREF,
    bg_start: COLORREF,
    bg_end: COLORREF,
    border: COLORREF,
    fg: COLORREF,
    font: HFONT,
    hovered: bool,
    pressed: bool,
    align_left: bool,
    radius: i32,
    left_pill_accent: Option<(COLORREF, COLORREF)>,
) {
    unsafe {
        let pbr = CreateSolidBrush(parent_bg);
        FillRect(hdc, rc, pbr);
        let _ = DeleteObject(pbr);
    }

    let white = COLORREF(0x00FFFFFF);
    let (mut c1, mut c2) = if pressed {
        (bg_end, bg_start)
    } else {
        (bg_start, bg_end)
    };
    let mut bd = border;
    if hovered && !pressed {
        if bg_start == parent_bg && bg_end == parent_bg {
            // 透明导航按钮悬停时呈现柔和高亮胶囊
            c1 = blend_color(parent_bg, fg, 0.08);
            c2 = c1;
            bd = blend_color(parent_bg, fg, 0.12);
        } else if bg_start == bg_end {
            c1 = blend_color(bg_start, fg, 0.07);
            c2 = c1;
            bd = blend_color(border, fg, 0.25);
        } else {
            // 渐变主按钮悬停略微提亮流光
            c1 = blend_color(bg_start, white, 0.12);
            c2 = blend_color(bg_end, white, 0.08);
        }
    }

    if c1 == c2 {
        if c1 != parent_bg || bd != parent_bg {
            draw_card_box(hdc, rc, c1, bd, radius);
        }
    } else {
        draw_gradient_card(hdc, rc, c1, c2, bd, radius);
    }

    // Windows 11 Fluent 侧边栏激活竖条指示器
    if let Some((a1, a2)) = left_pill_accent {
        if let Some(g) = gp() {
            unsafe {
                let mut gfx = 0usize;
                if (g.create_from_hdc)(hdc, &mut gfx) == 0 && gfx != 0 {
                    let _ = (g.set_smoothing)(gfx, 4);
                    let ph = ((rc.bottom - rc.top) as f32 * 0.48).max(12.0);
                    let py = rc.top as f32 + ((rc.bottom - rc.top) as f32 - ph) * 0.5;
                    let px = rc.left as f32 + 3.0;
                    let p = gp_make_round_path(g, px, py, 3.2, ph, 1.6);
                    if p != 0 {
                        let grc = GpRectF { x: px, y: py, w: 3.2, h: ph };
                        let mut br = 0usize;
                        if (g.create_line_brush)(&grc, cr_to_argb(a1), cr_to_argb(a2), 1, 3, &mut br) == 0
                            && br != 0
                        {
                            let _ = (g.fill_path)(gfx, br, p);
                            let _ = (g.delete_brush)(br);
                        }
                        let _ = (g.delete_path)(p);
                    }
                    let _ = (g.delete_graphics)(gfx);
                }
            }
        }
    }

    let w = (rc.right - rc.left) as f32;
    let h = (rc.bottom - rc.top) as f32;
    let press_dy = if pressed { 0.8f32 } else { 0.0f32 };

    if let Some(ic) = icon {
        let isz = (h * 0.46).clamp(13.0, 18.0);
        if text.is_empty() {
            let ix = rc.left as f32 + (w - isz) * 0.5;
            let iy = rc.top as f32 + (h - isz) * 0.5 + press_dy;
            draw_lucide_icon(hdc, ic, ix, iy, isz, fg, 1.9, icon_filled);
            return;
        }
        unsafe {
            SetBkMode(hdc, TRANSPARENT);
            SetTextColor(hdc, fg);
            let old_font = SelectObject(hdc, font);
            let mut wt = wide(text);
            let wt_len = wt.len().saturating_sub(1);

            if align_left {
                let ix = rc.left as f32 + 13.0;
                let iy = rc.top as f32 + (h - isz) * 0.5 + press_dy;
                draw_lucide_icon(hdc, ic, ix, iy, isz, fg, 1.9, icon_filled);
                let mut tr = RECT {
                    left: (ix + isz + 9.0).round() as i32,
                    top: rc.top + press_dy.round() as i32,
                    right: rc.right - 8,
                    bottom: rc.bottom + press_dy.round() as i32,
                };
                let _ = DrawTextW(
                    hdc,
                    &mut wt[..wt_len],
                    &mut tr,
                    DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
                );
            } else {
                // 居中组合：精确测量文字宽度后让 [图标 + 间距 + 文字] 整体居中
                let mut calc = RECT::default();
                let _ = DrawTextW(
                    hdc,
                    &mut wt[..wt_len],
                    &mut calc,
                    DT_CALCRECT | DT_SINGLELINE,
                );
                let tw = (calc.right - calc.left) as f32;
                let gap = 5.0f32;
                let total = (isz + gap + tw).min(w - 10.0);
                let start_x = rc.left as f32 + ((w - total) * 0.5).max(5.0);
                let iy = rc.top as f32 + (h - isz) * 0.5 + press_dy;
                draw_lucide_icon(hdc, ic, start_x, iy, isz, fg, 1.85, icon_filled);
                let mut tr = RECT {
                    left: (start_x + isz + gap).round() as i32,
                    top: rc.top + press_dy.round() as i32,
                    right: rc.right - 5,
                    bottom: rc.bottom + press_dy.round() as i32,
                };
                let _ = DrawTextW(
                    hdc,
                    &mut wt[..wt_len],
                    &mut tr,
                    DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
                );
            }
            SelectObject(hdc, old_font);
        }
        return;
    }

    unsafe {
        SetBkMode(hdc, TRANSPARENT);
        SetTextColor(hdc, fg);
        let old_font = SelectObject(hdc, font);
        let mut wt = wide(text);
        let mut tr = *rc;
        tr.top += press_dy.round() as i32;
        tr.bottom += press_dy.round() as i32;
        let flags = if align_left {
            tr.left += 12;
            tr.right -= 8;
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS
        } else {
            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS
        };
        let wt_len = wt.len().saturating_sub(1);
        let _ = DrawTextW(hdc, &mut wt[..wt_len], &mut tr, flags);
        SelectObject(hdc, old_font);
    }
}

/// 底部播控中心：圆形流光渐变播放/暂停主按钮（带柔和主题晕光与 2026 Lucide 矢量图标）
#[allow(clippy::too_many_arguments)]
pub fn draw_circle_icon_button(
    hdc: HDC,
    rc: &RECT,
    parent_bg: COLORREF,
    c1: COLORREF,
    c2: COLORREF,
    fg: COLORREF,
    icon: LucideIcon,
    filled: bool,
    hovered: bool,
    pressed: bool,
) {
    unsafe {
        let pbr = CreateSolidBrush(parent_bg);
        FillRect(hdc, rc, pbr);
        let _ = DeleteObject(pbr);
    }
    let w = (rc.right - rc.left) as f32;
    let h = (rc.bottom - rc.top) as f32;
    let d = w.min(h).max(16.0);
    let pad = if hovered && !pressed { 1.0f32 } else { 2.0f32 };
    let cx = (rc.left + rc.right) as f32 * 0.5;
    let cy = (rc.top + rc.bottom) as f32 * 0.5;
    let cd = (d - pad * 2.0).max(12.0);
    let ex = cx - cd * 0.5;
    let ey = cy - cd * 0.5;

    let white = COLORREF(0x00FFFFFF);
    let (g1, g2) = if pressed {
        (c2, c1)
    } else if hovered {
        (blend_color(c1, white, 0.14), blend_color(c2, white, 0.08))
    } else {
        (c1, c2)
    };

    if let Some(g) = gp() {
        unsafe {
            let mut gfx = 0usize;
            if (g.create_from_hdc)(hdc, &mut gfx) == 0 && gfx != 0 {
                let _ = (g.set_smoothing)(gfx, 4);
                let _ = (g.set_pixel_offset)(gfx, 4);

                // 外圈柔和光晕阴影
                let mut gbr = 0usize;
                let glow_a = if hovered { 75u8 } else { 42u8 };
                if (g.create_solid)(cr_to_argb_alpha(c2, glow_a), &mut gbr) == 0 && gbr != 0 {
                    let _ = (g.fill_ellipse)(gfx, gbr, ex - 1.0, ey + 1.5, cd + 2.0, cd + 2.0);
                    let _ = (g.delete_brush)(gbr);
                }

                // 圆形对角线渐变填充
                let grc = GpRectF { x: ex, y: ey, w: cd, h: cd };
                let mut br = 0usize;
                if (g.create_line_brush_angle)(
                    &grc,
                    cr_to_argb(g1),
                    cr_to_argb(g2),
                    45.0,
                    1,
                    3,
                    &mut br,
                ) == 0
                    && br != 0
                {
                    let _ = (g.fill_ellipse)(gfx, br, ex, ey, cd, cd);
                    let _ = (g.delete_brush)(br);
                }

                // 精致玻璃内高光环
                let mut pen = 0usize;
                if (g.create_pen)(0x44FF_FFFF, 1.0, 2, &mut pen) == 0 && pen != 0 {
                    let _ = (g.draw_ellipse)(gfx, pen, ex + 0.8, ey + 0.8, cd - 1.6, cd - 1.6);
                    let _ = (g.delete_pen)(pen);
                }
                let _ = (g.delete_graphics)(gfx);
            }
        }
    }

    let isz = (cd * 0.44).clamp(14.0, 20.0);
    // Play 三角形视觉重心微右移 1px 达到完美光学居中
    let opt_dx = if icon == LucideIcon::Play { 1.0f32 } else { 0.0f32 };
    draw_lucide_icon(
        hdc,
        icon,
        cx - isz * 0.5 + opt_dx,
        cy - isz * 0.5 + if pressed { 0.8 } else { 0.0 },
        isz,
        fg,
        2.0,
        filled,
    );
}

/// 设置页主题皮肤色卡胶囊按钮（左侧双色渐变色球 + 主题名 + 选中高光描边）
#[allow(clippy::too_many_arguments)]
pub fn draw_theme_swatch_btn(
    hdc: HDC,
    rc: &RECT,
    parent_bg: COLORREF,
    tp: &Palette,
    active_pal: &Palette,
    selected: bool,
    hovered: bool,
    pressed: bool,
    font: HFONT,
) {
    unsafe {
        let pbr = CreateSolidBrush(parent_bg);
        FillRect(hdc, rc, pbr);
        let _ = DeleteObject(pbr);
    }
    let fill = if selected {
        active_pal.sel_bg
    } else if hovered {
        blend_color(active_pal.card, tp.primary_end, 0.08)
    } else {
        active_pal.card
    };
    let border = if selected {
        tp.primary_end
    } else if hovered {
        blend_color(active_pal.border, tp.primary_end, 0.5)
    } else {
        active_pal.border
    };
    draw_card_box(hdc, rc, fill, border, 10);

    let h = (rc.bottom - rc.top) as f32;
    let orb = (h * 0.48).clamp(11.0, 15.0);
    let ox = rc.left as f32 + 9.0;
    let oy = rc.top as f32 + (h - orb) * 0.5 + if pressed { 0.6 } else { 0.0 };

    if let Some(g) = gp() {
        unsafe {
            let mut gfx = 0usize;
            if (g.create_from_hdc)(hdc, &mut gfx) == 0 && gfx != 0 {
                let _ = (g.set_smoothing)(gfx, 4);
                let grc = GpRectF { x: ox, y: oy, w: orb, h: orb };
                let mut br = 0usize;
                if (g.create_line_brush_angle)(
                    &grc,
                    cr_to_argb(tp.primary_start),
                    cr_to_argb(tp.primary_end),
                    45.0,
                    1,
                    3,
                    &mut br,
                ) == 0
                    && br != 0
                {
                    let _ = (g.fill_ellipse)(gfx, br, ox, oy, orb, orb);
                    let _ = (g.delete_brush)(br);
                }
                if selected {
                    let mut pen = 0usize;
                    if (g.create_pen)(cr_to_argb(active_pal.card), 1.5, 2, &mut pen) == 0 && pen != 0 {
                        let _ = (g.draw_ellipse)(gfx, pen, ox + 2.0, oy + 2.0, orb - 4.0, orb - 4.0);
                        let _ = (g.delete_pen)(pen);
                    }
                }
                let _ = (g.delete_graphics)(gfx);
            }
        }
    }

    unsafe {
        SetBkMode(hdc, TRANSPARENT);
        SetTextColor(hdc, if selected { active_pal.sel_text } else { active_pal.text });
        let old_f = SelectObject(hdc, font);
        let mut wt = wide(tp.label);
        let mut tr = RECT {
            left: (ox + orb + 6.0).round() as i32,
            top: rc.top + if pressed { 1 } else { 0 },
            right: rc.right - 6,
            bottom: rc.bottom + if pressed { 1 } else { 0 },
        };
        let len = wt.len().saturating_sub(1);
        let _ = DrawTextW(
            hdc,
            &mut wt[..len],
            &mut tr,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
        );
        SelectObject(hdc, old_f);
    }
}

/// 自绘现代圆形准星定位悬浮球（柔滑投影 + 45° 渐变 + 2026 Lucide Crosshair 矢量图标）
pub fn draw_crosshair_fab(hdc: HDC, rc: &RECT, pal: &Palette, hovered: bool, pressed: bool) {
    draw_circle_icon_button(
        hdc,
        rc,
        pal.bg,
        pal.primary_start,
        pal.primary_end,
        COLORREF(0x00FFFFFF),
        LucideIcon::Crosshair,
        false,
        hovered,
        pressed,
    );
}

/// 自绘渐变进度条 & 音量条（支持 Spotify 式悬停放大流光滑块与胶囊轨道）
pub fn draw_progress_bar(
    hdc: HDC,
    rc: &RECT,
    ratio: f64,
    pal: &Palette,
    c1: COLORREF,
    c2: COLORREF,
    hovered: bool,
) {
    draw_progress_bar_ex(hdc, rc, ratio, pal.elev, pal.border, c1, c2, hovered);
}

#[allow(dead_code)]
pub fn draw_progress_bar_on(
    hdc: HDC,
    rc: &RECT,
    ratio: f64,
    bg: COLORREF,
    track_col: COLORREF,
    c1: COLORREF,
    c2: COLORREF,
) {
    draw_progress_bar_ex(hdc, rc, ratio, bg, track_col, c1, c2, true);
}

pub fn draw_progress_bar_ex(
    hdc: HDC,
    rc: &RECT,
    ratio: f64,
    bg: COLORREF,
    track_col: COLORREF,
    c1: COLORREF,
    c2: COLORREF,
    hovered: bool,
) {
    unsafe {
        let br_bg = CreateSolidBrush(bg);
        FillRect(hdc, rc, br_bg);
        let _ = DeleteObject(br_bg);
    }

    let cy = (rc.top + rc.bottom) / 2;
    let half_th = if hovered { 3 } else { 2 };
    let track = RECT {
        left: rc.left + 7,
        top: cy - half_th,
        right: rc.right - 7,
        bottom: cy + half_th,
    };
    draw_card_box(hdc, &track, track_col, track_col, 6);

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
        draw_gradient_card(hdc, &filled, c1, c2, c2, 6);
    }

    // GDI+ 抗锯齿圆润滑块（悬停或拖动时呈现柔和外圈光晕）
    if let Some(g) = gp() {
        unsafe {
            let mut gfx = 0usize;
            if (g.create_from_hdc)(hdc, &mut gfx) == 0 && gfx != 0 {
                let _ = (g.set_smoothing)(gfx, 4);
                let _ = (g.set_pixel_offset)(gfx, 4);
                let kr = if hovered { 6.5f32 } else { 5.0f32 };
                if hovered {
                    let mut hbr = 0usize;
                    if (g.create_solid)(cr_to_argb_alpha(c2, 54), &mut hbr) == 0 && hbr != 0 {
                        let hr = kr + 3.0;
                        let _ = (g.fill_ellipse)(
                            gfx,
                            hbr,
                            filled_x as f32 - hr,
                            cy as f32 - hr,
                            hr * 2.0,
                            hr * 2.0,
                        );
                        let _ = (g.delete_brush)(hbr);
                    }
                }
                let kx = filled_x as f32 - kr;
                let ky = cy as f32 - kr;
                let kd = kr * 2.0;
                let mut br = 0usize;
                if (g.create_solid)(0xFFFF_FFFF, &mut br) == 0 && br != 0 {
                    let _ = (g.fill_ellipse)(gfx, br, kx, ky, kd, kd);
                    let _ = (g.delete_brush)(br);
                }
                let mut pen = 0usize;
                if (g.create_pen)(cr_to_argb(c2), if hovered { 2.2 } else { 1.8 }, 2, &mut pen) == 0
                    && pen != 0
                {
                    let _ = (g.draw_ellipse)(gfx, pen, kx, ky, kd, kd);
                    let _ = (g.delete_pen)(pen);
                }
                let _ = (g.delete_graphics)(gfx);
                return;
            }
        }
    }
    unsafe {
        let br_k = CreateSolidBrush(COLORREF(0x00FFFFFF));
        let pen_k = CreatePen(PS_SOLID, 2, c2);
        let ob = SelectObject(hdc, br_k);
        let op = SelectObject(hdc, pen_k);
        let _ = Ellipse(hdc, filled_x - 6, cy - 6, filled_x + 6, cy + 6);
        SelectObject(hdc, ob);
        SelectObject(hdc, op);
        let _ = DeleteObject(br_k);
        let _ = DeleteObject(pen_k);
    }
}

pub fn draw_meter_bar(hdc: HDC, rc: &RECT, ratio: f64, pal: &Palette) {
    draw_card_box(hdc, rc, pal.bg, pal.border, 8);
    let clamped = ratio.clamp(0.0, 1.0);
    let inner_w = (rc.right - rc.left - 2).max(0);
    let fill_w = ((inner_w as f64) * clamped).round() as i32;
    if fill_w > 3 {
        let fill_rc = RECT {
            left: rc.left + 1,
            top: rc.top + 1,
            right: rc.left + 1 + fill_w,
            bottom: rc.bottom - 1,
        };
        let (c1, c2) = if clamped > 0.85 {
            (pal.amber, pal.accent_end)
        } else {
            (pal.primary_start, pal.primary_end)
        };
        draw_gradient_card(hdc, &fill_rc, c1, c2, c2, 6);
    }
}

/// 与 draw_progress_bar_ex 完全对齐的 7px 内缩轨道比例计算
#[inline]
pub fn slider_ratio_from_x(rc: &RECT, x: i32) -> f64 {
    let left = rc.left + 7;
    let right = (rc.right - 7).max(left + 1);
    ((x - left) as f64 / (right - left) as f64).clamp(0.0, 1.0)
}

#[inline]
pub fn rect_intersects(a: &RECT, b: &RECT) -> bool {
    a.right > a.left
        && a.bottom > a.top
        && b.right > b.left
        && b.bottom > b.top
        && a.left < b.right
        && a.right > b.left
        && a.top < b.bottom
        && a.bottom > b.top
}

/// 利用 1xH 极小 ImageList 优雅撑开 SysListView32 行高（零额外内存开销）
pub fn set_listview_row_height(lv: HWND, height_px: i32) -> HIMAGELIST {
    unsafe {
        let il = ImageList_Create(1, height_px.max(20), ILC_COLOR32, 1, 0);
        if !il.is_invalid() {
            SendMessageW(
                lv,
                LVM_SETIMAGELIST,
                WPARAM(LVSIL_SMALL as usize),
                LPARAM(il.0),
            );
        }
        il
    }
}

pub fn open_folder_in_explorer(dir: &Path) {
    let verb = wide("open");
    let path = wide(&dir.to_string_lossy());
    unsafe {
        let _ = ShellExecuteW(
            HWND::default(),
            PCWSTR(verb.as_ptr()),
            PCWSTR(path.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        );
    }
}

pub fn reveal_file_in_explorer(file: &Path) {
    let verb = wide("open");
    let exe = wide("explorer.exe");
    let args = wide(&format!("/select,\"{}\"", file.to_string_lossy()));
    unsafe {
        let _ = ShellExecuteW(
            HWND::default(),
            PCWSTR(verb.as_ptr()),
            PCWSTR(exe.as_ptr()),
            PCWSTR(args.as_ptr()),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        );
    }
}

pub fn confirm_dialog(parent: HWND, title: &str, message: &str) -> bool {
    let wt = wide(title);
    let wm = wide(message);
    unsafe {
        MessageBoxW(
            parent,
            PCWSTR(wm.as_ptr()),
            PCWSTR(wt.as_ptr()),
            MB_YESNO | MB_ICONWARNING | MB_DEFBUTTON2,
        ) == IDYES
    }
}
