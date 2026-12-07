use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use windows::core::PCWSTR;
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::DRAWITEMSTRUCT;
use windows::Win32::UI::Input::KeyboardAndMouse::EnableWindow;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::kugou::{KugouClient, QrCheckResult, QrCreateResult};
use crate::ui::controls::{
    draw_elevated_card, draw_modern_button, get_text, install_button_hover, is_btn_hovered, set_text,
};
use crate::ui::icons::LucideIcon;
use crate::ui::theme::*;

const WM_LOGIN_EVENT: u32 = WM_APP + 60;
const TIMER_QR_POLL: usize = 1;
const TIMER_SMS_CD: usize = 2;

const ID_TAB_SMS: i32 = 2001;
const ID_TAB_QR: i32 = 2002;
const ID_TAB_WX: i32 = 2003;
const ID_EDIT_MOBILE: i32 = 2010;
const ID_EDIT_CODE: i32 = 2011;
const ID_BTN_SEND_SMS: i32 = 2012;
const ID_BTN_SMS_LOGIN: i32 = 2013;
const ID_LBL_STATUS: i32 = 2014;
const ID_BTN_REFRESH_QR: i32 = 2015;

static LOGIN_CLASS_REG: OnceLock<()> = OnceLock::new();

enum LoginEvent {
    SmsSent(Result<String, String>),
    SmsLoggedIn(Result<String, String>),
    QrCreated { is_wx: bool, res: QrCreateResult },
    QrChecked { is_wx: bool, res: QrCheckResult },
}

struct LoginState {
    api: Arc<KugouClient>,
    theme: Theme,
    hwnd: HWND,
    alive: Arc<AtomicBool>,
    events: Arc<Mutex<VecDeque<LoginEvent>>>,
    mode: i32, // 0=SMS, 1=Kugou QR, 2=WX QR
    qr_key: String,
    qr_bitmap: Option<(HBITMAP, u32, u32)>,
    qr_polling: bool,
    sms_cd: i32,
    succeeded: bool,
    btn_tab_sms: HWND,
    btn_tab_qr: HWND,
    btn_tab_wx: HWND,
    ed_mobile: HWND,
    ed_code: HWND,
    btn_send: HWND,
    btn_login: HWND,
    lbl_status: HWND,
    btn_refresh_qr: HWND,
    lbl_m: HWND,
    lbl_c: HWND,
    lbl_tip: HWND,
}

impl Drop for LoginState {
    fn drop(&mut self) {
        self.alive.store(false, Ordering::SeqCst);
        if let Some((hbm, _, _)) = self.qr_bitmap.take() {
            unsafe {
                let _ = DeleteObject(hbm);
            }
        }
    }
}

pub fn show_login_dialog(parent: HWND, api: Arc<KugouClient>, pal: Palette) -> bool {
    unsafe {
        let hinst = GetModuleHandleW(None).unwrap_or_default();
        let cls = wide("KuLiteLoginDialog");
        LOGIN_CLASS_REG.get_or_init(|| {
            let wc = WNDCLASSW {
                lpfnWndProc: Some(login_wnd_proc),
                hInstance: hinst.into(),
                lpszClassName: PCWSTR(cls.as_ptr()),
                hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
                hbrBackground: HBRUSH::default(),
                ..Default::default()
            };
            let _ = RegisterClassW(&wc);
        });

        let dpi = windows::Win32::UI::HiDpi::GetDpiForWindow(parent);
        let dpi = if dpi == 0 { 96 } else { dpi };
        let s = |v: i32| (v as f32 * dpi as f32 / 96.0).round() as i32;

        let mut pr = RECT::default();
        let _ = GetWindowRect(parent, &mut pr);
        let w = s(436);
        let h = s(426);
        let x = pr.left + (pr.right - pr.left - w) / 2;
        let y = pr.top + (pr.bottom - pr.top - h) / 2;

        let title = wide("登录酷狗概念版账号");
        let st = Box::new(LoginState {
            api,
            theme: Theme::with_palette(dpi, pal),
            hwnd: HWND::default(),
            alive: Arc::new(AtomicBool::new(true)),
            events: Arc::new(Mutex::new(VecDeque::new())),
            mode: 0,
            qr_key: String::new(),
            qr_bitmap: None,
            qr_polling: false,
            sms_cd: 0,
            succeeded: false,
            btn_tab_sms: HWND::default(),
            btn_tab_qr: HWND::default(),
            btn_tab_wx: HWND::default(),
            ed_mobile: HWND::default(),
            ed_code: HWND::default(),
            btn_send: HWND::default(),
            btn_login: HWND::default(),
            lbl_status: HWND::default(),
            btn_refresh_qr: HWND::default(),
            lbl_m: HWND::default(),
            lbl_c: HWND::default(),
            lbl_tip: HWND::default(),
        });
        let raw_ptr = Box::into_raw(st);

        let Ok(hwnd) = CreateWindowExW(
            WS_EX_DLGMODALFRAME,
            PCWSTR(cls.as_ptr()),
            PCWSTR(title.as_ptr()),
            WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_VISIBLE,
            x,
            y,
            w,
            h,
            parent,
            None,
            hinst,
            Some(raw_ptr as *const _),
        ) else {
            drop(Box::from_raw(raw_ptr));
            return false;
        };

        let _ = EnableWindow(parent, false);
        let mut msg = MSG::default();
        while IsWindow(hwnd).as_bool() && GetMessageW(&mut msg, None, 0, 0).as_bool() {
            if !IsDialogMessageW(hwnd, &msg).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        let _ = EnableWindow(parent, true);
        let _ = SetForegroundWindow(parent);

        let boxed = Box::from_raw(raw_ptr);
        boxed.succeeded
    }
}

unsafe fn post_event(
    hwnd_raw: usize,
    alive: &Arc<AtomicBool>,
    evs: &Arc<Mutex<VecDeque<LoginEvent>>>,
    ev: LoginEvent,
) {
    if !alive.load(Ordering::SeqCst) {
        return;
    }
    if let Ok(mut q) = evs.lock() {
        q.push_back(ev);
    }
    let _ = PostMessageW(HWND(hwnd_raw as *mut _), WM_LOGIN_EVENT, WPARAM(0), LPARAM(0));
}

unsafe fn switch_tab(st: &mut LoginState, mode: i32) {
    st.mode = mode;
    let _ = KillTimer(st.hwnd, TIMER_QR_POLL);
    st.qr_polling = false;
    let is_sms = mode == 0;
    let show_sms = if is_sms { SW_SHOW } else { SW_HIDE };
    let show_qr = if !is_sms { SW_SHOW } else { SW_HIDE };
    let _ = ShowWindow(st.lbl_tip, show_sms);
    let _ = ShowWindow(st.lbl_m, show_sms);
    let _ = ShowWindow(st.ed_mobile, show_sms);
    let _ = ShowWindow(st.lbl_c, show_sms);
    let _ = ShowWindow(st.ed_code, show_sms);
    let _ = ShowWindow(st.btn_send, show_sms);
    let _ = ShowWindow(st.btn_login, show_sms);
    let _ = ShowWindow(st.btn_refresh_qr, show_qr);

    for b in [st.btn_tab_sms, st.btn_tab_qr, st.btn_tab_wx] {
        let _ = InvalidateRect(b, None, false);
    }
    if !is_sms {
        start_qr_fetch(st, mode == 2);
    } else {
        set_text(st.lbl_status, "推荐使用手机验证码登录，重启长期保持自动登录");
    }
    let _ = InvalidateRect(st.hwnd, None, true);
}

unsafe fn start_qr_fetch(st: &mut LoginState, is_wx: bool) {
    let _ = KillTimer(st.hwnd, TIMER_QR_POLL);
    st.qr_polling = false;
    st.qr_key.clear();
    if let Some((hbm, _, _)) = st.qr_bitmap.take() {
        let _ = DeleteObject(hbm);
    }
    set_text(
        st.lbl_status,
        if is_wx {
            "正在获取微信登录二维码..."
        } else {
            "正在获取酷狗概念版二维码..."
        },
    );
    let _ = InvalidateRect(st.hwnd, None, true);

    let api = Arc::clone(&st.api);
    let evs = Arc::clone(&st.events);
    let alive = Arc::clone(&st.alive);
    let hwnd_raw = st.hwnd.0 as usize;
    std::thread::spawn(move || {
        let res = if is_wx {
            api.create_wx_qr()
        } else {
            api.get_qr_code()
        };
        post_event(hwnd_raw, &alive, &evs, LoginEvent::QrCreated { is_wx, res });
    });
}

unsafe extern "system" fn login_wnd_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if msg == WM_NCCREATE {
        let cs = &*(lp.0 as *const CREATESTRUCTW);
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, cs.lpCreateParams as isize);
        return DefWindowProcW(hwnd, msg, wp, lp);
    }
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut LoginState;
    if ptr.is_null() {
        return DefWindowProcW(hwnd, msg, wp, lp);
    }
    let st = &mut *ptr;

    match msg {
        WM_CREATE => {
            st.hwnd = hwnd;
            apply_win11_window_style(hwnd, &st.theme.pal);
            let hinst = GetModuleHandleW(None).unwrap_or_default();
            let dpi = windows::Win32::UI::HiDpi::GetDpiForWindow(hwnd).max(96);
            let s = |v: i32| (v as f32 * dpi as f32 / 96.0).round() as i32;

            let mk = |cls: &str, text: &str, style: WINDOW_STYLE, x: i32, y: i32, w: i32, h: i32, id: i32, font: HFONT| -> HWND {
                let wc = wide(cls);
                let wt = wide(text);
                let c = CreateWindowExW(
                    WINDOW_EX_STYLE(0),
                    PCWSTR(wc.as_ptr()),
                    PCWSTR(wt.as_ptr()),
                    WS_CHILD | WS_VISIBLE | style,
                    s(x),
                    s(y),
                    s(w),
                    s(h),
                    hwnd,
                    HMENU(id as *mut _),
                    hinst,
                    None,
                )
                .unwrap_or_default();
                SendMessageW(c, WM_SETFONT, WPARAM(font.0 as usize), LPARAM(1));
                if cls.eq_ignore_ascii_case("BUTTON") && (style.0 & BS_OWNERDRAW as u32) != 0 {
                    install_button_hover(c);
                }
                c
            };

            let od = WINDOW_STYLE(BS_OWNERDRAW as u32);
            let fn_norm = st.theme.font_normal;
            let fn_sm = st.theme.font_small;
            st.btn_tab_sms = mk("BUTTON", "手机验证码(推荐)", od, 16, 12, 140, 32, ID_TAB_SMS, fn_sm);
            st.btn_tab_qr = mk("BUTTON", "酷狗扫码", od, 162, 12, 118, 32, ID_TAB_QR, fn_sm);
            st.btn_tab_wx = mk("BUTTON", "微信扫码", od, 286, 12, 118, 32, ID_TAB_WX, fn_sm);

            st.lbl_tip = mk("STATIC", "使用手机号验证码可获取移动端 t1 凭据，重启长期保持自动登录。", WINDOW_STYLE(0), 20, 56, 384, 42, 0, fn_sm);
            st.lbl_m = mk("STATIC", "手机号", WINDOW_STYLE(0), 20, 106, 120, 22, 0, fn_sm);
            st.ed_mobile = mk("EDIT", "", WINDOW_STYLE(ES_AUTOHSCROLL as u32) | WS_BORDER | WS_TABSTOP, 20, 130, 380, 32, ID_EDIT_MOBILE, fn_norm);
            st.lbl_c = mk("STATIC", "短信验证码", WINDOW_STYLE(0), 20, 174, 140, 22, 0, fn_sm);
            st.ed_code = mk("EDIT", "", WINDOW_STYLE(ES_AUTOHSCROLL as u32) | WS_BORDER | WS_TABSTOP, 20, 198, 240, 32, ID_EDIT_CODE, fn_norm);
            st.btn_send = mk("BUTTON", "获取验证码", od | WS_TABSTOP, 270, 197, 130, 34, ID_BTN_SEND_SMS, fn_norm);
            st.btn_login = mk("BUTTON", "登  录", od | WS_TABSTOP, 20, 248, 380, 38, ID_BTN_SMS_LOGIN, st.theme.font_bold);

            st.btn_refresh_qr = mk("BUTTON", "刷新二维码", od, 150, 282, 120, 34, ID_BTN_REFRESH_QR, fn_norm);
            let _ = ShowWindow(st.btn_refresh_qr, SW_HIDE);

            st.lbl_status = mk("STATIC", "推荐使用手机验证码登录", WINDOW_STYLE(0x0000_0001), 16, 328, 388, 44, ID_LBL_STATUS, fn_sm);

            apply_control_theme(st.ed_mobile, st.theme.pal.is_dark, "Explorer", "DarkMode_Explorer");
            apply_control_theme(st.ed_code, st.theme.pal.is_dark, "Explorer", "DarkMode_Explorer");
            LRESULT(0)
        }
        WM_ERASEBKGND => {
            let hdc = HDC(wp.0 as *mut _);
            let mut rc = RECT::default();
            let _ = GetClientRect(hwnd, &mut rc);
            FillRect(hdc, &rc, st.theme.br_bg);
            LRESULT(1)
        }
        WM_CTLCOLORSTATIC | WM_CTLCOLORBTN => {
            let hdc = HDC(wp.0 as *mut _);
            let ch = HWND(lp.0 as *mut _);
            SetBkMode(hdc, TRANSPARENT);
            let col = if ch == st.lbl_tip || ch == st.lbl_status {
                st.theme.pal.dim
            } else {
                st.theme.pal.text
            };
            SetTextColor(hdc, col);
            LRESULT(st.theme.br_bg.0 as isize)
        }
        WM_CTLCOLOREDIT => {
            let hdc = HDC(wp.0 as *mut _);
            SetBkColor(hdc, st.theme.pal.card);
            SetTextColor(hdc, st.theme.pal.text);
            LRESULT(st.theme.br_card.0 as isize)
        }
        WM_DRAWITEM => {
            let dis = &*(lp.0 as *const DRAWITEMSTRUCT);
            let id = dis.CtlID as i32;
            let p = st.theme.pal;
            let hovered = is_btn_hovered(dis.hwndItem);
            let pressed = (dis.itemState.0 & windows::Win32::UI::Controls::ODS_SELECTED.0) != 0;
            let text = get_text(dis.hwndItem);
            let white = COLORREF(0x00FFFFFF);
            let active_tab = (id == ID_TAB_SMS && st.mode == 0)
                || (id == ID_TAB_QR && st.mode == 1)
                || (id == ID_TAB_WX && st.mode == 2);
            let (bg1, bg2, border, fg, font) = if id == ID_BTN_SMS_LOGIN || active_tab {
                (p.primary_start, p.primary_end, p.primary_end, white, st.theme.font_bold)
            } else if id == ID_BTN_SEND_SMS || id == ID_BTN_REFRESH_QR {
                (p.sel_bg, p.card, p.primary_start, p.sel_text, st.theme.font_normal)
            } else {
                (p.card, p.card, p.border, p.text, st.theme.font_small)
            };
            let icon = match id {
                ID_BTN_SMS_LOGIN => Some(LucideIcon::LogIn),
                ID_BTN_REFRESH_QR => Some(LucideIcon::RefreshCw),
                _ => None,
            };
            draw_modern_button(
                dis.hDC,
                &dis.rcItem,
                &text,
                icon,
                false,
                p.bg,
                bg1,
                bg2,
                border,
                fg,
                font,
                hovered,
                pressed,
                false,
                11,
                None,
            );
            LRESULT(1)
        }
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut ps);
            if st.mode != 0 {
                let dpi = windows::Win32::UI::HiDpi::GetDpiForWindow(hwnd).max(96);
                let s = |v: i32| (v as f32 * dpi as f32 / 96.0).round() as i32;
                let mut cr = RECT::default();
                let _ = GetClientRect(hwnd, &mut cr);
                let bs = s(204);
                let bx = (cr.right - bs) / 2;
                let by = s(58);
                let white_rc = RECT { left: bx, top: by, right: bx + bs, bottom: by + bs };
                draw_elevated_card(hdc, &white_rc, COLORREF(0x00FFFFFF), st.theme.pal.border, 16, st.theme.pal.is_dark);

                if let Some((hbm, bw, bh)) = st.qr_bitmap {
                    let mem = CreateCompatibleDC(hdc);
                    let old = SelectObject(mem, hbm);
                    let _ = SetStretchBltMode(hdc, HALFTONE);
                    let pad = s(8);
                    let _ = StretchBlt(
                        hdc,
                        bx + pad,
                        by + pad,
                        bs - pad * 2,
                        bs - pad * 2,
                        mem,
                        0,
                        0,
                        bw as i32,
                        bh as i32,
                        SRCCOPY,
                    );
                    SelectObject(mem, old);
                    let _ = DeleteDC(mem);
                }
            }
            let _ = EndPaint(hwnd, &mut ps);
            LRESULT(0)
        }
        WM_COMMAND => {
            let id = (wp.0 & 0xFFFF) as i32;
            match id {
                2 => {
                    // IDCANCEL (Esc)
                    let _ = PostMessageW(hwnd, WM_CLOSE, WPARAM(0), LPARAM(0));
                }
                1 if st.mode == 0 => {
                    // IDOK (Enter)
                    let _ = PostMessageW(hwnd, WM_COMMAND, WPARAM(ID_BTN_SMS_LOGIN as usize), LPARAM(0));
                }
                ID_TAB_SMS => switch_tab(st, 0),
                ID_TAB_QR => switch_tab(st, 1),
                ID_TAB_WX => switch_tab(st, 2),
                ID_BTN_REFRESH_QR => start_qr_fetch(st, st.mode == 2),
                ID_BTN_SEND_SMS => {
                    if st.sms_cd > 0 {
                        return LRESULT(0);
                    }
                    let mobile = get_text(st.ed_mobile);
                    let _ = EnableWindow(st.btn_send, false);
                    set_text(st.lbl_status, "正在发送验证码...");
                    let api = Arc::clone(&st.api);
                    let evs = Arc::clone(&st.events);
                    let alive = Arc::clone(&st.alive);
                    let h = hwnd.0 as usize;
                    std::thread::spawn(move || {
                        let r = api.send_sms_code(&mobile);
                        post_event(h, &alive, &evs, LoginEvent::SmsSent(r));
                    });
                }
                ID_BTN_SMS_LOGIN => {
                    let mobile = get_text(st.ed_mobile);
                    let code = get_text(st.ed_code);
                    let _ = EnableWindow(st.btn_login, false);
                    set_text(st.lbl_status, "正在登录...");
                    let api = Arc::clone(&st.api);
                    let evs = Arc::clone(&st.events);
                    let alive = Arc::clone(&st.alive);
                    let h = hwnd.0 as usize;
                    std::thread::spawn(move || {
                        let r = api.login_by_sms(&mobile, &code);
                        post_event(h, &alive, &evs, LoginEvent::SmsLoggedIn(r));
                    });
                }
                _ => {}
            }
            LRESULT(0)
        }
        WM_TIMER => {
            if wp.0 == TIMER_SMS_CD {
                st.sms_cd -= 1;
                if st.sms_cd <= 0 {
                    let _ = KillTimer(hwnd, TIMER_SMS_CD);
                    let _ = EnableWindow(st.btn_send, true);
                    set_text(st.btn_send, "获取验证码");
                } else {
                    set_text(st.btn_send, &format!("{}s", st.sms_cd));
                }
                let _ = InvalidateRect(st.btn_send, None, false);
            } else if wp.0 == TIMER_QR_POLL && !st.qr_key.is_empty() && !st.qr_polling {
                st.qr_polling = true;
                let key = st.qr_key.clone();
                let is_wx = st.mode == 2;
                let api = Arc::clone(&st.api);
                let evs = Arc::clone(&st.events);
                let alive = Arc::clone(&st.alive);
                let h = hwnd.0 as usize;
                std::thread::spawn(move || {
                    let res = if is_wx {
                        api.check_wx_qr(&key)
                    } else {
                        api.check_qr_code(&key)
                    };
                    post_event(h, &alive, &evs, LoginEvent::QrChecked { is_wx, res });
                });
            }
            LRESULT(0)
        }
        WM_LOGIN_EVENT => {
            let drained: Vec<LoginEvent> = st
                .events
                .lock()
                .map(|mut q| q.drain(..).collect())
                .unwrap_or_default();
            for ev in drained {
                match ev {
                    LoginEvent::SmsSent(Ok(msg)) => {
                        set_text(st.lbl_status, &msg);
                        st.sms_cd = 60;
                        set_text(st.btn_send, "60s");
                        let _ = InvalidateRect(st.btn_send, None, false);
                        SetTimer(hwnd, TIMER_SMS_CD, 1000, None);
                    }
                    LoginEvent::SmsSent(Err(err)) => {
                        let _ = EnableWindow(st.btn_send, true);
                        set_text(st.lbl_status, &err);
                        let _ = InvalidateRect(st.btn_send, None, false);
                    }
                    LoginEvent::SmsLoggedIn(Ok(_)) => {
                        st.succeeded = true;
                        st.alive.store(false, Ordering::SeqCst);
                        let _ = DestroyWindow(hwnd);
                        return LRESULT(0);
                    }
                    LoginEvent::SmsLoggedIn(Err(err)) => {
                        let _ = EnableWindow(st.btn_login, true);
                        set_text(st.lbl_status, &err);
                        let _ = InvalidateRect(st.btn_login, None, false);
                    }
                    LoginEvent::QrCreated { is_wx, res } => {
                        if (is_wx && st.mode != 2) || (!is_wx && st.mode != 1) {
                            continue;
                        }
                        if res.ok {
                            st.qr_key = res.key;
                            if let Some(bytes) = res.image_bytes {
                                if let Some((old, _, _)) = st.qr_bitmap.take() {
                                    let _ = DeleteObject(old);
                                }
                                st.qr_bitmap = decode_image_to_hbitmap(&bytes);
                            }
                            set_text(
                                st.lbl_status,
                                if is_wx {
                                    "请使用手机微信扫码授权登录"
                                } else {
                                    "请打开手机「酷狗概念版」App 扫一扫"
                                },
                            );
                            SetTimer(hwnd, TIMER_QR_POLL, 2500, None);
                            let _ = InvalidateRect(hwnd, None, true);
                        } else {
                            set_text(
                                st.lbl_status,
                                res.error.as_deref().unwrap_or("获取二维码失败，请点击刷新"),
                            );
                        }
                    }
                    LoginEvent::QrChecked { is_wx, res } => {
                        st.qr_polling = false;
                        if (is_wx && st.mode != 2) || (!is_wx && st.mode != 1) {
                            continue;
                        }
                        if (!is_wx && res.status == 4) || (is_wx && res.status == 405 && res.ok) {
                            let _ = KillTimer(hwnd, TIMER_QR_POLL);
                            st.succeeded = true;
                            st.alive.store(false, Ordering::SeqCst);
                            let _ = DestroyWindow(hwnd);
                            return LRESULT(0);
                        } else if (!is_wx && res.status == 2) || (is_wx && res.status == 404) {
                            let tip = if res.nickname.is_empty() {
                                "已扫码，请在手机上点击确认...".to_string()
                            } else {
                                format!("已扫码（{}），请在手机上点击确认...", res.nickname)
                            };
                            set_text(st.lbl_status, &tip);
                        } else if (!is_wx && res.status == 0) || (is_wx && (res.status == 402 || res.status == 403)) {
                            let _ = KillTimer(hwnd, TIMER_QR_POLL);
                            set_text(st.lbl_status, "二维码已过期，请点击刷新");
                        } else if let Some(err) = res.error {
                            if !err.is_empty() {
                                set_text(st.lbl_status, &err);
                            }
                        }
                    }
                }
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            st.alive.store(false, Ordering::SeqCst);
            let _ = KillTimer(hwnd, TIMER_QR_POLL);
            let _ = KillTimer(hwnd, TIMER_SMS_CD);
            let _ = DestroyWindow(hwnd);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}
