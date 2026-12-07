use std::sync::atomic::Ordering;
use std::sync::Arc;

use windows::core::PCWSTR;
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::*;
use windows::Win32::UI::HiDpi::{GetDpiForSystem, GetDpiForWindow};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetFocus, GetKeyState, ReleaseCapture, SetCapture, SetFocus, TrackMouseEvent, TME_LEAVE,
    TRACKMOUSEEVENT,
};
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::audio::{current_private_mb, trim_process_memory};
use crate::ipc::*;
use crate::kugou::KugouClient;
use crate::models::*;
use crate::store::{beijing_date_string, unix_millis, DataStore};
use crate::ui::app_layout::*;
use crate::ui::app_state::*;
use crate::ui::controls::*;
use crate::ui::icons::{draw_lucide_icon, LucideIcon};
use crate::ui::login_dialog::show_login_dialog;
use crate::ui::theme::*;
use crate::ui::toast::FloatingToast;
use crate::ui::tray::*;

const TIMER_UI_HOUSEKEEPING: usize = 100;

struct MainWnd {
    hwnd: HWND,
    dpi: u32,
    theme: Theme,
    ctrl: UiControls,
    ipc: Option<IpcClient>,
    app_icon: HICON,
    toast: FloatingToast,
    model: PlayerModel,
    dragging_seek: bool,
    dragging_vol: bool,
    hover_seek: bool,
    hover_vol: bool,
    tracking_mouse: bool,
    cover_bmp: Option<(HBITMAP, u32, u32)>,
    cover_hash: String,
    avatar_bmp: Option<(HBITMAP, u32, u32)>,
    avatar_uid: u64,
    lv_text_buf: Vec<u16>,
    last_logged_in_layout: bool,
    last_layout_size: (i32, i32),
    was_minimized: bool,
    restore_cloaked: bool,
    force_exit: bool,
}

impl Drop for MainWnd {
    fn drop(&mut self) {
        unsafe {
            if let Some((hbm, _, _)) = self.cover_bmp.take() {
                let _ = DeleteObject(hbm);
            }
            if let Some((hbm, _, _)) = self.avatar_bmp.take() {
                let _ = DeleteObject(hbm);
            }
            if !self.app_icon.is_invalid() {
                let _ = DestroyIcon(self.app_icon);
            }
        }
    }
}

pub fn run_app(store: Arc<DataStore>, api: Arc<KugouClient>) {
    unsafe {
        let icc = INITCOMMONCONTROLSEX {
            dwSize: std::mem::size_of::<INITCOMMONCONTROLSEX>() as u32,
            dwICC: ICC_LISTVIEW_CLASSES | ICC_STANDARD_CLASSES,
        };
        let _ = InitCommonControlsEx(&icc);

        let pal = palette_by_id(&store.state_snapshot().settings.theme);
        set_win11_app_theme_mode(pal.is_dark);
        let hinst = GetModuleHandleW(None).unwrap_or_default();
        let cls = wide("KuLiteNativeMainWindow");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(main_wnd_proc),
            hInstance: hinst.into(),
            lpszClassName: PCWSTR(cls.as_ptr()),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            hbrBackground: HBRUSH::default(),
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);

        let model = PlayerModel::new(store, api);
        let init_box = Box::new(InitPayload { model });
        let raw_init = Box::into_raw(init_box);

        let sys_dpi = GetDpiForSystem().max(96) as i32;
        let mut work = RECT { left: 0, top: 0, right: 1920, bottom: 1040 };
        let _ = SystemParametersInfoW(
            SPI_GETWORKAREA,
            0,
            Some(&mut work as *mut RECT as *mut _),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        );
        let work_w = (work.right - work.left).max(960);
        let work_h = (work.bottom - work.top).max(640);
        let init_w = (1180 * sys_dpi / 96).min(work_w - 40).max(960);
        let init_h = (760 * sys_dpi / 96).min(work_h - 40).max(620);
        let init_x = work.left + (work_w - init_w) / 2;
        let init_y = work.top + (work_h - init_h) / 2;

        let title = wide("KuLite · 酷狗概念版极简听歌");
        // 先隐藏创建主窗口（不带 WS_VISIBLE），待同步拿到 Daemon 快照、加载当前歌单、
        // 解码本地缓存头像/封面并完成首帧布局后，再通过 DWMWA_CLOAK 原子单帧显示
        let Ok(hwnd) = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            PCWSTR(cls.as_ptr()),
            PCWSTR(title.as_ptr()),
            WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
            init_x,
            init_y,
            init_w,
            init_h,
            None,
            None,
            hinst,
            Some(raw_init as *const _),
        ) else {
            drop(Box::from_raw(raw_init));
            return;
        };

        // 原子单帧呈现：DWM 隐身斗篷下先完成全部子控件离屏绘制并刷新合成帧，再一键解除隐身前置
        set_window_cloaked(hwnd, true);
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = RedrawWindow(
            hwnd,
            None,
            None,
            RDW_INVALIDATE | RDW_ERASE | RDW_ALLCHILDREN | RDW_UPDATENOW | RDW_FRAME,
        );
        let _ = windows::Win32::Graphics::Dwm::DwmFlush();
        set_window_cloaked(hwnd, false);
        let _ = SetForegroundWindow(hwnd);

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            // 快捷键：Enter 搜索/保存/播放选中行，Esc 清空筛选框，Space 播放/暂停，Alt+←/→ 切歌，Alt+↑/↓ 音量±10%，Ctrl+M 静音，Ctrl+L 歌词，Ctrl+F 筛选
            if msg.message == WM_KEYDOWN || msg.message == WM_SYSKEYDOWN {
                let focus = GetFocus();
                let mut cls_buf = [0u16; 32];
                let n = GetClassNameW(focus, &mut cls_buf);
                let cls_name = String::from_utf16_lossy(&cls_buf[..n as usize]);
                let is_edit = cls_name.eq_ignore_ascii_case("Edit");
                let is_lv = cls_name.eq_ignore_ascii_case("SysListView32");
                let alt_down = (msg.lParam.0 & (1 << 29)) != 0;
                let ctrl_down = (GetKeyState(0x11) as u16 & 0x8000) != 0;
                if msg.wParam.0 == 0x0D && is_edit {
                    let fid = GetDlgCtrlID(focus);
                    if fid == ID_ED_SEARCH {
                        let _ = PostMessageW(hwnd, WM_COMMAND, WPARAM(ID_BTN_SEARCH_GO as usize), LPARAM(0));
                        continue;
                    } else if fid == ID_ED_MAX_CACHE {
                        let _ = PostMessageW(hwnd, WM_COMMAND, WPARAM(ID_BTN_SAVE_CACHE as usize), LPARAM(0));
                        continue;
                    }
                } else if msg.wParam.0 == 0x0D && is_lv {
                    let _ = PostMessageW(hwnd, WM_COMMAND, WPARAM(CTX_PLAY), LPARAM(0));
                    continue;
                } else if msg.wParam.0 == 0x1B && is_edit {
                    let fid = GetDlgCtrlID(focus);
                    if matches!(fid, ID_ED_PL_FILTER | ID_ED_HIST_FILTER | ID_ED_CACHE_FILTER) {
                        set_text(focus, "");
                        continue;
                    }
                } else if msg.wParam.0 == 0x20 && !is_edit {
                    let _ = PostMessageW(hwnd, WM_COMMAND, WPARAM(ID_BTN_PLAYPAUSE as usize), LPARAM(0));
                    continue;
                } else if alt_down && msg.wParam.0 == 0x25 {
                    let _ = PostMessageW(hwnd, WM_COMMAND, WPARAM(ID_BTN_PREV as usize), LPARAM(0));
                    continue;
                } else if alt_down && msg.wParam.0 == 0x27 {
                    let _ = PostMessageW(hwnd, WM_COMMAND, WPARAM(ID_BTN_NEXT as usize), LPARAM(0));
                    continue;
                } else if alt_down && msg.wParam.0 == 0x26 {
                    let _ = PostMessageW(hwnd, WM_COMMAND, WPARAM(TRAY_CMD_VOL_UP), LPARAM(0));
                    continue;
                } else if alt_down && msg.wParam.0 == 0x28 {
                    let _ = PostMessageW(hwnd, WM_COMMAND, WPARAM(TRAY_CMD_VOL_DOWN), LPARAM(0));
                    continue;
                } else if ctrl_down && msg.wParam.0 == b'M' as usize {
                    let _ = PostMessageW(hwnd, WM_COMMAND, WPARAM(ID_BTN_MUTE as usize), LPARAM(0));
                    continue;
                } else if ctrl_down && msg.wParam.0 == b'L' as usize {
                    let _ = PostMessageW(hwnd, WM_COMMAND, WPARAM(ID_BTN_LYRICS as usize), LPARAM(0));
                    continue;
                } else if ctrl_down && msg.wParam.0 == b'F' as usize {
                    let _ = PostMessageW(hwnd, WM_COMMAND, WPARAM(TRAY_CMD_FOCUS_SEARCH), LPARAM(0));
                    continue;
                }
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

struct InitPayload {
    model: PlayerModel,
}

impl MainWnd {
    fn send_cmd(&self, cmd: &IpcCmd) {
        if let Some(ref ipc) = self.ipc {
            ipc.send(cmd);
        }
    }

    fn begin_cloaked_restore(&mut self) {
        if !self.restore_cloaked {
            set_window_cloaked(self.hwnd, true);
            self.restore_cloaked = true;
        }
    }

    fn finish_cloaked_restore(&mut self) {
        if !self.restore_cloaked {
            return;
        }
        self.restore_cloaked = false;
        self.was_minimized = false;
        unsafe {
            let _ = RedrawWindow(
                self.hwnd,
                None,
                None,
                RDW_INVALIDATE | RDW_ALLCHILDREN | RDW_UPDATENOW | RDW_FRAME,
            );
            let _ = windows::Win32::Graphics::Dwm::DwmFlush();
        }
        set_window_cloaked(self.hwnd, false);
    }

    fn do_layout(&mut self) {
        let mut rc = RECT::default();
        unsafe { let _ = GetClientRect(self.hwnd, &mut rc); }
        let cw = rc.right - rc.left;
        let ch = rc.bottom - rc.top;
        if cw <= 0 || ch <= 0 {
            return;
        }
        self.last_layout_size = (cw, ch);
        let snap = self.model.store.state_snapshot();
        let logged_in = snap.auth.is_logged_in();
        self.last_logged_in_layout = logged_in;
        let pl_has_more = self.model.current_pl_tracks.len() < self.model.current_pl_total;
        let live_paint = !self.restore_cloaked && unsafe { IsWindowVisible(self.hwnd).as_bool() };
        if live_paint {
            unsafe {
                SendMessageW(self.hwnd, WM_SETREDRAW, WPARAM(0), LPARAM(0));
            }
        }
        self.ctrl.layout(
            cw,
            ch,
            self.dpi,
            self.model.active_view,
            self.model.lyrics_open,
            self.model.logs_visible,
            self.model.current_track.is_some(),
            logged_in,
            pl_has_more,
        );
        if live_paint {
            unsafe {
                SendMessageW(self.hwnd, WM_SETREDRAW, WPARAM(1), LPARAM(0));
                let _ = RedrawWindow(
                    self.hwnd,
                    None,
                    None,
                    RDW_INVALIDATE | RDW_ERASE | RDW_ALLCHILDREN | RDW_UPDATENOW,
                );
            }
        }
        self.toast.reposition(self.hwnd, &self.ctrl.rc_toast_anchor);
    }

    fn restore_from_tray(&mut self) {
        unsafe {
            if IsIconic(self.hwnd).as_bool() {
                self.begin_cloaked_restore();
                let _ = ShowWindow(self.hwnd, SW_RESTORE);
                self.finish_cloaked_restore();
            } else {
                let _ = ShowWindow(self.hwnd, SW_SHOW);
            }
            let _ = SetForegroundWindow(self.hwnd);
        }
        self.refresh_now_bar();
        self.sync_lyrics_scroll(self.model.last_pos_sec);
    }

    fn is_vip_claimed_today(&self) -> bool {
        let snap = self.model.store.state_snapshot();
        snap.vip.last_claim_day == beijing_date_string()
            && (snap.vip.last_claim_status == "claimed" || snap.vip.last_claim_status == "already")
    }

    fn apply_theme_id(&mut self, theme_id: &str) {
        let pal = palette_by_id(theme_id);
        self.model.store.update_state(|s| s.settings.theme = pal.id.to_string());
        self.send_cmd(&IpcCmd::ReloadState { account_changed: false });
        // 仅更新画刷与调色板，绝不销毁已有 HFONT（避免子控件丢失字体变锯齿）
        self.theme.update_palette(pal);
        set_win11_app_theme_mode(pal.is_dark);
        apply_win11_window_style(self.hwnd, &pal);
        self.ctrl.apply_theme_to_controls(&self.theme.pal);
        self.show_toast(format!("已切换外观皮肤：{}", pal.label));
        self.do_layout();
        self.refresh_now_bar();
    }

    fn clear_avatar_bmp(&mut self) {
        if let Some((hbm, _, _)) = self.avatar_bmp.take() {
            unsafe { let _ = DeleteObject(hbm); }
        }
        self.avatar_uid = 0;
        self.model.avatar_loaded_url.clear();
    }

    fn clear_cover_bmp(&mut self) {
        if let Some((hbm, _, _)) = self.cover_bmp.take() {
            unsafe { let _ = DeleteObject(hbm); }
        }
        self.cover_hash.clear();
    }

    fn refresh_sidebar(&mut self) {
        let snap = self.model.store.state_snapshot();
        let logged_in = snap.auth.is_logged_in();
        let claimed_today = self.is_vip_claimed_today();
        if logged_in {
            if self.avatar_uid != 0 && self.avatar_uid != snap.auth.userid {
                self.clear_avatar_bmp();
            }
            if !snap.auth.pic.is_empty() {
                self.model.fetch_avatar_bg(self.hwnd, snap.auth.userid, &snap.auth.pic);
            }
            let nick = if snap.auth.nickname.is_empty() {
                format!("UID {}", snap.auth.userid)
            } else {
                snap.auth.nickname.clone()
            };
            set_text(self.ctrl.lbl_user, &nick);
            let vip_line = if snap.auth.session_expired {
                "登录已失效，请重新登录".to_string()
            } else if let Some(ref d) = snap.vip.detail {
                if d.is_vip {
                    let exp = d.expire_time.chars().take(10).collect::<String>();
                    format!("{} · 至 {exp}", d.product_name)
                } else {
                    "已登录 · 可领今日VIP".into()
                }
            } else {
                "已登录 · 可领今日VIP".into()
            };
            set_text(self.ctrl.lbl_vip, &vip_line);
            set_text(self.ctrl.btn_claim_vip, if claimed_today { "已领VIP" } else { "领今日VIP" });
        } else {
            self.clear_avatar_bmp();
            set_text(self.ctrl.lbl_user, "未登录");
            set_text(self.ctrl.lbl_vip, "登录后同步歌单与VIP");
        }
        set_text(self.ctrl.btn_vip_now, if claimed_today { "已领VIP" } else { "领今日VIP" });

        // 直接使用后台内核同步过来的缓存总字节数（零本地扫描）
        let total_bytes = self.model.cache_total_bytes;
        set_text(self.ctrl.nav_history, &format!("最近播放 ({})", self.model.history_items.len()));
        set_text(self.ctrl.nav_settings, &format!("缓存与设置 · {}", fmt_bytes(total_bytes)));

        unsafe {
            SendMessageW(self.ctrl.lb_playlists, LB_RESETCONTENT, WPARAM(0), LPARAM(0));
            for pl in &self.model.playlists {
                let w = wide(&pl.name);
                SendMessageW(self.ctrl.lb_playlists, LB_ADDSTRING, WPARAM(0), LPARAM(w.as_ptr() as isize));
            }
        }
        if logged_in != self.last_logged_in_layout {
            self.do_layout();
        } else {
            unsafe {
                let _ = InvalidateRect(self.hwnd, Some(&self.ctrl.rc_avatar), false);
                for h in [self.ctrl.btn_claim_vip, self.ctrl.nav_history, self.ctrl.nav_settings, self.ctrl.lb_playlists] {
                    let _ = InvalidateRect(h, None, false);
                }
            }
        }
    }

    fn sync_toast_ctrl(&mut self) {
        let active = !self.model.toast_text.is_empty() && unix_millis() < self.model.toast_expire_ms;
        if active {
            self.toast.show_or_update(
                self.hwnd,
                &self.ctrl.rc_toast_anchor,
                self.theme.pal,
                self.theme.font_bold,
                self.dpi,
                &self.model.toast_text,
            );
        } else {
            self.toast.hide();
        }
    }

    fn show_toast(&mut self, msg: impl Into<String>) {
        self.model.set_toast(msg);
        self.sync_toast_ctrl();
    }

    fn set_volume_pct(&mut self, pct: i32, with_toast: bool) {
        let clamped = pct.clamp(0, 100);
        let ratio = clamped as f64 / 100.0;
        if ratio > 0.005 {
            self.model.pre_mute_vol = ratio;
        }
        self.model.volume = ratio;
        self.send_cmd(&IpcCmd::SetVolume(ratio));
        self.refresh_now_bar();
        if with_toast {
            if clamped == 0 {
                self.show_toast("已静音 (0%)");
            } else {
                self.show_toast(format!("音量：{clamped}%"));
            }
        }
    }

    fn toggle_mute(&mut self, with_toast: bool) {
        let cur = self.model.volume;
        if cur > 0.005 {
            self.model.pre_mute_vol = cur;
            self.set_volume_pct(0, with_toast);
        } else {
            let restore = (self.model.pre_mute_vol * 100.0).round() as i32;
            self.set_volume_pct(if restore > 0 { restore } else { 80 }, with_toast);
        }
    }

    fn refresh_now_bar(&mut self) {
        let vol = self.model.volume;
        let vol_pct = (vol * 100.0).round().clamp(0.0, 100.0) as u32;
        set_text(self.ctrl.btn_mute, &format!("{vol_pct}%"));

        let need_clear_cover = match self.model.current_track {
            Some(ref trk) => {
                let cur_h = trk.hash.trim().to_ascii_uppercase();
                !cur_h.is_empty() && self.cover_hash != cur_h
            }
            None => !self.cover_hash.is_empty() || self.cover_bmp.is_some(),
        };
        if need_clear_cover {
            self.clear_cover_bmp();
        }
        let playing = self.model.is_playing;
        set_text(
            self.ctrl.btn_radio_play,
            if self.model.source_type == "radio" && playing { "暂停电台" } else { "播放电台" },
        );
        set_text(self.ctrl.lbl_time_cur, &fmt_time(self.model.last_pos_sec as u32));
        set_text(self.ctrl.lbl_time_dur, &fmt_time(self.model.last_dur_sec as u32));
        unsafe {
            let _ = InvalidateRect(self.hwnd, Some(&self.ctrl.rc_seek), false);
            let _ = InvalidateRect(self.hwnd, Some(&self.ctrl.rc_vol), false);
            let _ = InvalidateRect(self.hwnd, Some(&self.ctrl.rc_now_cover), false);
            let _ = InvalidateRect(self.hwnd, Some(&self.ctrl.rc_now_title), false);
            let _ = InvalidateRect(self.hwnd, Some(&self.ctrl.rc_now_artist), false);
            let _ = InvalidateRect(self.hwnd, Some(&self.ctrl.rc_now_badge), false);
            if self.model.active_view == ActiveView::Radio {
                let _ = InvalidateRect(self.hwnd, Some(&self.ctrl.rc_radio_cover), false);
                let _ = InvalidateRect(self.ctrl.btn_radio_play, None, false);
            }
            if self.model.lyrics_open {
                let _ = InvalidateRect(self.hwnd, Some(&self.ctrl.rc_lyrics_hdr), false);
            }
            for b in [
                self.ctrl.btn_mode,
                self.ctrl.btn_prev,
                self.ctrl.btn_playpause,
                self.ctrl.btn_next,
                self.ctrl.btn_bar_like,
                self.ctrl.btn_mute,
                self.ctrl.btn_lyrics,
            ] {
                let _ = InvalidateRect(b, None, false);
            }
        }
    }

    fn refresh_sort_bar(&self) {
        let spec = self.model.active_sort();
        let arrow = if spec.asc { " ▲" } else { " ▼" };
        let time_base = match self.model.active_view {
            ActiveView::History => "播放时间",
            ActiveView::Settings => "缓存时间",
            _ => "时间",
        };
        set_text(self.ctrl.btn_sort_default, "默认");
        set_text(
            self.ctrl.btn_sort_time,
            &if spec.key == SortKey::Time { format!("{time_base}{arrow}") } else { time_base.into() },
        );
        set_text(
            self.ctrl.btn_sort_name,
            &if spec.key == SortKey::Name { format!("歌名{arrow}") } else { "歌名".into() },
        );
        set_text(
            self.ctrl.btn_sort_artist,
            &if spec.key == SortKey::Artist { format!("歌手{arrow}") } else { "歌手".into() },
        );
        set_text(
            self.ctrl.btn_sort_dur,
            &if spec.key == SortKey::Duration { format!("时长{arrow}") } else { "时长".into() },
        );
        unsafe {
            for b in [
                self.ctrl.btn_sort_default,
                self.ctrl.btn_sort_time,
                self.ctrl.btn_sort_name,
                self.ctrl.btn_sort_artist,
                self.ctrl.btn_sort_dur,
            ] {
                let _ = InvalidateRect(b, None, false);
            }
            if !self.ctrl.lv_header.0.is_null() {
                let _ = InvalidateRect(self.ctrl.lv_header, None, true);
            }
        }
    }

    fn apply_sort_key(&mut self, key: SortKey) {
        let msg = self.model.toggle_sort_for_active_view(key);
        self.show_toast(msg);
        self.refresh_active_view_data();
    }

    fn refresh_active_view_data(&mut self) {
        match self.model.active_view {
            ActiveView::Radio => {
                set_check(self.ctrl.chk_radio_cache, self.model.store.is_playlist_auto_cache("radio:heart"));
                if self.model.source_type == "radio" {
                    if let Some(ref t) = self.model.current_track {
                        set_text(self.ctrl.lbl_radio_title, &format!("{} - {}", t.name, t.artist));
                        set_text(self.ctrl.lbl_radio_sub, &format!("{} · 待播 {} 首", channel_label(&self.model.radio_channel), self.model.radio_queue.len()));
                    }
                } else {
                    set_text(self.ctrl.lbl_radio_title, &format!("红心 Radio · {}", channel_label(&self.model.radio_channel)));
                    set_text(self.ctrl.lbl_radio_sub, &format!("待播 {} 首 · 支持红心/不喜欢反馈与自动续播", self.model.radio_queue.len()));
                }
                set_listview_count(self.ctrl.lv_main, self.model.radio_filtered.len());
            }
            ActiveView::Playlist => {
                if let Some(ref pl) = self.model.current_playlist {
                    set_text(self.ctrl.lbl_pl_title, &pl.name);
                    let cached_n = self.model.current_pl_tracks.iter().filter(|t| self.model.is_hash_cached(&t.hash)).count();
                    let total = self.model.current_pl_total.max(self.model.current_pl_tracks.len());
                    let meta = if self.model.pl_filter.trim().is_empty() {
                        format!("已加载 {}/{total} 首 · 已缓存 {cached_n} 首", self.model.current_pl_tracks.len())
                    } else {
                        format!("筛选命中 {} 首 · 共 {}/{total} 首", self.model.current_pl_filtered.len(), self.model.current_pl_tracks.len())
                    };
                    set_text(self.ctrl.lbl_pl_meta, &meta);
                    set_check(self.ctrl.chk_pl_cache, self.model.store.is_playlist_auto_cache(&pl.key));
                }
                set_listview_count(self.ctrl.lv_main, self.model.current_pl_filtered.len());
            }
            ActiveView::History => {
                let title = if self.model.history_filter.trim().is_empty() {
                    format!("最近播放（共 {} 首，最多保留 100 首）", self.model.history_items.len())
                } else {
                    format!("最近播放（筛选命中 {} / {} 首）", self.model.history_filtered.len(), self.model.history_items.len())
                };
                set_text(self.ctrl.lbl_hist_title, &title);
                set_listview_count(self.ctrl.lv_main, self.model.history_filtered.len());
            }
            ActiveView::Search => {
                let q = self.model.store.state_snapshot().settings.quality;
                let stitle = if self.model.search_keyword.is_empty() {
                    format!("搜索酷狗曲库（当前音质 {q}k）")
                } else {
                    format!("搜索「{}」· 共 {} 首结果", self.model.search_keyword, self.model.search_filtered.len())
                };
                set_text(self.ctrl.lbl_search_title, &stitle);
                set_listview_count(self.ctrl.lv_main, self.model.search_filtered.len());
            }
            ActiveView::Settings => {
                let snap = self.model.store.state_snapshot();
                let ui_mb = current_private_mb();
                let d_mb = self.model.daemon_private_mb;
                let mem_part = if d_mb > 0.05 && ui_mb > 0.1 {
                    format!(" · 内核 {d_mb:.1} MB / 界面 {ui_mb:.1} MB")
                } else if ui_mb > 0.1 {
                    format!(" · 内存 {ui_mb:.1} MB")
                } else {
                    String::new()
                };
                let saved_part = if self.model.cache_saved_bytes > 0 {
                    format!(" · 省流 {}", fmt_bytes(self.model.cache_saved_bytes))
                } else {
                    String::new()
                };
                set_text(
                    self.ctrl.lbl_set_summary,
                    &format!(
                        "已缓存 {} / {} · {} 首{saved_part}{mem_part}",
                        fmt_bytes(self.model.cache_total_bytes),
                        fmt_cache_limit_label(snap.settings.max_cache_mb),
                        self.model.cache_count
                    ),
                );
                let claimed_today = self.is_vip_claimed_today();
                set_text(self.ctrl.btn_vip_now, if claimed_today { "已领VIP" } else { "领今日VIP" });
                set_text(self.ctrl.ed_max_cache, &fmt_cache_limit_input(snap.settings.max_cache_mb, self.model.cache_unit_gb));
                set_text(self.ctrl.btn_cache_unit, if self.model.cache_unit_gb { "GB ⇄" } else { "MB ⇄" });
                set_check(self.ctrl.chk_auto_resume, snap.settings.auto_resume);
                set_check(self.ctrl.chk_auto_vip, snap.settings.auto_claim_vip);
                set_check(self.ctrl.chk_auto_upgrade, snap.settings.auto_upgrade_vip);
                set_check(self.ctrl.chk_tray_min, snap.settings.minimize_to_tray);
                set_check(self.ctrl.chk_precache_next, snap.settings.precache_next);
                unsafe {
                    let _ = InvalidateRect(self.ctrl.btn_q_128, None, false);
                    let _ = InvalidateRect(self.ctrl.btn_q_320, None, false);
                    let _ = InvalidateRect(self.ctrl.btn_cache_unit, None, false);
                    let _ = InvalidateRect(self.ctrl.btn_vip_now, None, false);
                }
                if self.model.logs_visible {
                    set_text(self.ctrl.ed_logs, &self.model.store.read_recent_logs(160));
                } else {
                    set_listview_count(self.ctrl.lv_main, self.model.cached_filtered.len());
                }
            }
        }
        self.refresh_sort_bar();
        unsafe { let _ = InvalidateRect(self.hwnd, None, false); }
    }

    fn switch_view(&mut self, view: ActiveView) {
        let prev = self.model.active_view;
        self.model.active_view = view;
        if prev == ActiveView::Settings && view != ActiveView::Settings {
            // 离开设置页主动释放缓存详情副本
            self.model.cached_entries_view.clear();
            self.model.cached_entries_view.shrink_to_fit();
            self.model.cached_filtered.clear();
            self.model.cached_filtered.shrink_to_fit();
        }
        if view == ActiveView::History {
            self.model.history_items = self.model.store.load_history();
            self.model.rebuild_history_filter();
        } else if view == ActiveView::Settings {
            self.send_cmd(&IpcCmd::GetCacheSummary);
        }
        self.do_layout();
        self.refresh_active_view_data();
    }

    fn reload_account_context(&mut self) {
        self.clear_avatar_bmp();
        let playlists = self.model.store.load_playlists_meta().playlists.unwrap_or_default();
        self.model.playlists = playlists;
        self.model.current_playlist = None;
        self.model.current_pl_tracks.clear();
        self.model.current_pl_filtered.clear();
        self.model.current_pl_total = 0;
        self.model.current_pl_pages = 1;
        self.model.history_items = self.model.store.load_history();
        self.model.rebuild_history_filter();
        self.model.liked_hashes.clear();
        if let Some(like_pl) = self.model.like_playlist().cloned() {
            if let Some(cached) = self.model.store.load_playlist_tracks(&like_pl.key) {
                self.model.sync_liked_hashes_from_tracks(&cached.tracks);
            }
        }
        if self.model.active_view == ActiveView::Playlist {
            self.model.active_view = ActiveView::Radio;
        }
        self.refresh_sidebar();
        self.refresh_active_view_data();
        self.refresh_now_bar();
    }

    fn open_playlist(&mut self, pl: PlaylistInfo, force_refresh: bool) {
        self.model.current_playlist = Some(pl.clone());
        self.model.pl_filter.clear();
        set_text(self.ctrl.ed_pl_filter, "");
        self.model.active_view = ActiveView::Playlist;

        if let Some(cached) = self.model.store.load_playlist_tracks(&pl.key) {
            if pl.is_like {
                self.model.sync_liked_hashes_from_tracks(&cached.tracks);
            }
            self.model.current_pl_tracks = cached.tracks;
            self.model.current_pl_total = cached.total.max(self.model.current_pl_tracks.len());
            self.model.current_pl_pages = cached.loaded_pages.max(1);
            self.model.rebuild_playlist_filter();
            self.do_layout();
            self.refresh_active_view_data();
            self.refresh_now_bar();
            if !force_refresh {
                return;
            }
            // 强制刷新大歌单时：先保留已加载的完整曲目展示，后台增量合并第 1 页最新曲目，绝不退回 199 首
            self.fetch_playlist_page(pl, 1, false);
            return;
        }

        self.model.current_pl_tracks.clear();
        self.model.current_pl_filtered.clear();
        self.model.current_pl_total = pl.count as usize;
        self.model.current_pl_pages = 1;
        self.do_layout();
        self.refresh_active_view_data();
        self.fetch_playlist_page(pl, 1, false);
    }

    fn fetch_playlist_page(&self, pl: PlaylistInfo, page: u32, append: bool) {
        let api = Arc::clone(&self.model.api);
        let store = Arc::clone(&self.model.store);
        let events = Arc::clone(&self.model.events);
        let h = self.hwnd.0 as usize;
        std::thread::spawn(move || {
            if let Ok((tracks, total)) = api.get_playlist_tracks_page(&pl.gid, pl.listid, page, 200) {
                let mut final_tracks = tracks;
                let mut final_pages = page;
                let mut final_total = total;
                if !append {
                    // 若本地已加载过该歌单的更多页（如 1428 首），增量合并第 1 页新歌，不丢弃后续已加载曲目
                    if let Some(prev) = store.load_playlist_tracks(&pl.key) {
                        if prev.tracks.len() > final_tracks.len() {
                            let seen: std::collections::HashSet<String> =
                                final_tracks.iter().map(|t| t.hash.to_uppercase()).collect();
                            for old_t in prev.tracks {
                                if !seen.contains(&old_t.hash.to_uppercase()) {
                                    final_tracks.push(old_t);
                                }
                            }
                            final_pages = prev.loaded_pages.max(final_pages);
                            final_total = final_total.max(final_tracks.len());
                        }
                    }
                    store.save_playlist_tracks(
                        &pl.key,
                        &PlaylistTracksCache {
                            tracks: final_tracks.clone(),
                            total: final_total.max(final_tracks.len()),
                            loaded_pages: final_pages,
                            pagesize: 200,
                            updated_at: unix_millis(),
                        },
                    );
                }
                post_ui_event(
                    h,
                    &events,
                    UiEvent::PlaylistTracksLoaded {
                        key: pl.key,
                        tracks: final_tracks,
                        total: final_total,
                        loaded_pages: final_pages,
                        append,
                        already_saved: !append,
                    },
                );
            }
        });
    }

    fn load_all_playlist_pages(&mut self) {
        let Some(pl) = self.model.current_playlist.clone() else { return };
        if self
            .model
            .playlist_loading_all
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            self.show_toast("正在加载全部曲目，请稍候...");
            return;
        }
        let existing_tracks = self.model.current_pl_tracks.clone();
        let already = existing_tracks.len();
        let start_page = if already == 0 {
            1
        } else {
            ((already + 199) / 200) as u32 + 1
        };
        let total_est = self.model.current_pl_total;
        self.show_toast(format!("正在分页加载全部曲目 ({already}/{total_est})..."));
        let api = Arc::clone(&self.model.api);
        let store = Arc::clone(&self.model.store);
        let events = Arc::clone(&self.model.events);
        let loading_flag = Arc::clone(&self.model.playlist_loading_all);
        let h = self.hwnd.0 as usize;
        std::thread::spawn(move || {
            struct ResetFlag(Arc<std::sync::atomic::AtomicBool>);
            impl Drop for ResetFlag {
                fn drop(&mut self) {
                    self.0.store(false, Ordering::SeqCst);
                }
            }
            let _guard = ResetFlag(loading_flag);

            let mut page = start_page;
            let mut merged = existing_tracks;
            let mut seen: std::collections::HashSet<String> =
                merged.iter().map(|t| t.hash.to_uppercase()).collect();
            let mut all_new = Vec::new();
            let mut final_total = total_est;
            let mut pages_since_save = 0u32;

            // 支持最多 30 页（6000 首超大歌单），每 3 页批量落盘降低磁盘写放大
            while page <= 30 {
                match api.get_playlist_tracks_page(&pl.gid, pl.listid, page, 200) {
                    Ok((batch, tot)) if !batch.is_empty() => {
                        final_total = final_total.max(tot);
                        let len = batch.len();
                        for t in batch {
                            let hu = t.hash.to_uppercase();
                            if seen.insert(hu) {
                                merged.push(t.clone());
                                all_new.push(t);
                            }
                        }
                        let loaded_now = merged.len();
                        pages_since_save += 1;
                        if pages_since_save >= 3 {
                            pages_since_save = 0;
                            store.save_playlist_tracks(
                                &pl.key,
                                &PlaylistTracksCache {
                                    tracks: merged.clone(),
                                    total: final_total.max(loaded_now),
                                    loaded_pages: page,
                                    pagesize: 200,
                                    updated_at: unix_millis(),
                                },
                            );
                        }
                        post_ui_event(
                            h,
                            &events,
                            UiEvent::PlaylistLoadProgress {
                                key: pl.key.clone(),
                                loaded: loaded_now,
                                total: final_total.max(loaded_now),
                            },
                        );
                        if loaded_now >= final_total && final_total > 0 {
                            break;
                        }
                        if len < 50 {
                            break;
                        }
                        page += 1;
                    }
                    _ => break,
                }
            }
            if !all_new.is_empty() || pages_since_save > 0 {
                store.save_playlist_tracks(
                    &pl.key,
                    &PlaylistTracksCache {
                        tracks: merged.clone(),
                        total: final_total.max(merged.len()),
                        loaded_pages: page,
                        pagesize: 200,
                        updated_at: unix_millis(),
                    },
                );
            }
            post_ui_event(
                h,
                &events,
                UiEvent::PlaylistTracksLoaded {
                    key: pl.key,
                    tracks: all_new,
                    total: final_total.max(merged.len()),
                    loaded_pages: page,
                    append: true,
                    already_saved: true,
                },
            );
        });
    }

    fn refresh_playlists_bg(&self, force: bool) {
        if !force {
            if let Some(list) = self.model.store.load_playlists_meta().playlists {
                if !list.is_empty() {
                    post_ui_event(self.hwnd.0 as usize, &self.model.events, UiEvent::PlaylistsLoaded(Ok(list)));
                    return;
                }
            }
        }
        let api = Arc::clone(&self.model.api);
        let store = Arc::clone(&self.model.store);
        let events = Arc::clone(&self.model.events);
        let h = self.hwnd.0 as usize;
        std::thread::spawn(move || {
            let res = api.get_user_playlists();
            if let Ok(ref list) = res {
                store.save_playlists_meta(list);
            }
            post_ui_event(h, &events, UiEvent::PlaylistsLoaded(res));
        });
    }

    fn play_from_current_view_row(&mut self, row: usize) {
        match self.model.active_view {
            ActiveView::Radio => {
                if row < self.model.radio_filtered.len() {
                    let queue: Vec<TrackInfo> = self
                        .model
                        .radio_filtered
                        .iter()
                        .filter_map(|&i| self.model.radio_queue.get(i).cloned())
                        .collect();
                    self.send_cmd(&IpcCmd::PlayQueue {
                        queue,
                        index: row,
                        source_type: "radio".into(),
                        source_key: "radio:heart".into(),
                        playlist_meta: None,
                    });
                }
            }
            ActiveView::Playlist => {
                if let Some(pl) = self.model.current_playlist.clone() {
                    if row < self.model.current_pl_filtered.len() {
                        let queue: Vec<TrackInfo> = self
                            .model
                            .current_pl_filtered
                            .iter()
                            .filter_map(|&i| self.model.current_pl_tracks.get(i).cloned())
                            .collect();
                        self.send_cmd(&IpcCmd::PlayQueue {
                            queue,
                            index: row,
                            source_type: "playlist".into(),
                            source_key: pl.key.clone(),
                            playlist_meta: Some(PlaylistRef {
                                key: pl.key,
                                gid: pl.gid,
                                listid: pl.listid,
                                name: pl.name,
                            }),
                        });
                    }
                }
            }
            ActiveView::History => {
                if let Some(&orig_idx) = self.model.history_filtered.get(row) {
                    let queue: Vec<TrackInfo> = self
                        .model
                        .history_filtered
                        .iter()
                        .filter_map(|&i| self.model.history_items.get(i).map(|h| h.to_track()))
                        .collect();
                    let source_key = self
                        .model
                        .history_items
                        .get(orig_idx)
                        .map(|h| h.source_key.clone())
                        .unwrap_or_else(|| "local:history".into());
                    self.send_cmd(&IpcCmd::PlayQueue {
                        queue,
                        index: row,
                        source_type: "history".into(),
                        source_key,
                        playlist_meta: None,
                    });
                }
            }
            ActiveView::Search => {
                if row < self.model.search_filtered.len() {
                    let queue: Vec<TrackInfo> = self
                        .model
                        .search_filtered
                        .iter()
                        .filter_map(|&i| self.model.search_tracks.get(i).cloned())
                        .collect();
                    self.send_cmd(&IpcCmd::PlayQueue {
                        queue,
                        index: row,
                        source_type: "search".into(),
                        source_key: "search".into(),
                        playlist_meta: None,
                    });
                }
            }
            ActiveView::Settings => {
                if row < self.model.cached_filtered.len() {
                    let queue: Vec<TrackInfo> = self
                        .model
                        .cached_filtered
                        .iter()
                        .filter_map(|&i| self.model.cached_entries_view.get(i))
                        .map(|e| TrackInfo {
                            hash: e.hash.clone(),
                            name: e.name.clone(),
                            artist: e.artist.clone(),
                            album: e.album.clone(),
                            duration: e.duration,
                            ..Default::default()
                        })
                        .collect();
                    self.send_cmd(&IpcCmd::PlayQueue {
                        queue,
                        index: row,
                        source_type: "cache".into(),
                        source_key: "local:cache".into(),
                        playlist_meta: None,
                    });
                }
            }
        }
    }

    fn toggle_play_pause(&mut self) {
        self.send_cmd(&IpcCmd::TogglePlayPause);
    }

    fn play_next(&mut self, _from_end: bool) {
        self.send_cmd(&IpcCmd::PlayNext);
    }

    fn play_prev(&mut self) {
        self.send_cmd(&IpcCmd::PlayPrev);
    }

    fn start_or_toggle_radio(&mut self) {
        self.send_cmd(&IpcCmd::StartOrToggleRadio);
    }

    fn like_track(&mut self, track: TrackInfo, radio_fb: bool) {
        let snap = self.model.store.state_snapshot();
        if !snap.auth.is_logged_in() {
            self.show_toast("请先登录后再红心收藏");
            return;
        }
        let Some(like_pl) = self.model.like_playlist().cloned() else {
            self.show_toast("未找到我喜欢歌单，请刷新歌单");
            return;
        };
        if radio_fb {
            self.send_cmd(&IpcCmd::RadioLikeFeedback { track: track.clone() });
        }
        let api = Arc::clone(&self.model.api);
        let store = Arc::clone(&self.model.store);
        let events = Arc::clone(&self.model.events);
        let h = self.hwnd.0 as usize;

        std::thread::spawn(move || {
            let r = api.add_song_to_playlist(like_pl.listid, &track).map(|_| {
                store.prepend_track_to_playlist_cache(&like_pl.key, &track);
                (track.hash.clone(), format!("已红心收藏「{}」到我喜欢", track.name))
            });
            post_ui_event(h, &events, UiEvent::FavoriteDone(r));
        });
    }

    fn dislike_radio_current(&mut self) {
        if let Some(ref trk) = self.model.current_track {
            self.show_toast(format!("已标记不喜欢「{}」，为你切歌", trk.name));
        }
        self.send_cmd(&IpcCmd::DislikeRadioCurrent);
    }

    /// 右下角瞄准按钮核心逻辑：切回当前播放歌曲所在视图并精准滚到居中+高亮闪烁
    fn locate_current_track(&mut self) {
        let Some(trk) = self.model.current_track.clone() else {
            self.show_toast("当前没有正在播放的歌曲");
            return;
        };
        let hash = trk.hash.clone();
        self.model.locate_flash_hash = hash.clone();
        self.model.locate_flash_until_ms = unix_millis() + 1400;

        match self.model.source_type.as_str() {
            "playlist" => {
                if let Some(pl) = self.model.playlists.iter().find(|p| p.key == self.model.source_key).cloned() {
                    if self.model.active_view != ActiveView::Playlist
                        || self.model.current_playlist.as_ref().map(|p| p.key.as_str()) != Some(pl.key.as_str())
                    {
                        self.open_playlist(pl, false);
                    }
                    if !self.model.pl_filter.is_empty() {
                        self.model.pl_filter.clear();
                        set_text(self.ctrl.ed_pl_filter, "");
                        self.model.rebuild_playlist_filter();
                        self.refresh_active_view_data();
                    }
                    if let Some(pos) = self.model.current_pl_filtered.iter().position(|&orig| {
                        self.model.current_pl_tracks.get(orig).map(|t| t.hash.eq_ignore_ascii_case(&hash)).unwrap_or(false)
                    }) {
                        listview_focus_and_center(self.ctrl.lv_main, pos);
                        return;
                    }
                }
            }
            "radio" => {
                self.switch_view(ActiveView::Radio);
                if let Some(pos) = self.model.radio_filtered.iter().position(|&orig| {
                    self.model.radio_queue.get(orig).map(|t| t.hash.eq_ignore_ascii_case(&hash)).unwrap_or(false)
                }) {
                    listview_focus_and_center(self.ctrl.lv_main, pos);
                    return;
                }
            }
            "history" => {
                self.model.history_filter.clear();
                set_text(self.ctrl.ed_hist_filter, "");
                self.switch_view(ActiveView::History);
                if let Some(pos) = self.model.history_filtered.iter().position(|&orig| {
                    self.model.history_items.get(orig).map(|t| t.hash.eq_ignore_ascii_case(&hash)).unwrap_or(false)
                }) {
                    listview_focus_and_center(self.ctrl.lv_main, pos);
                    return;
                }
            }
            "search" => {
                self.switch_view(ActiveView::Search);
                if let Some(pos) = self.model.search_filtered.iter().position(|&orig| {
                    self.model.search_tracks.get(orig).map(|t| t.hash.eq_ignore_ascii_case(&hash)).unwrap_or(false)
                }) {
                    listview_focus_and_center(self.ctrl.lv_main, pos);
                    return;
                }
            }
            "cache" => {
                self.model.logs_visible = false;
                self.model.cached_filter.clear();
                set_text(self.ctrl.ed_cache_filter, "");
                self.switch_view(ActiveView::Settings);
                if let Some(pos) = self.model.cached_filtered.iter().position(|&orig| {
                    self.model.cached_entries_view.get(orig).map(|e| e.hash.eq_ignore_ascii_case(&hash)).unwrap_or(false)
                }) {
                    listview_focus_and_center(self.ctrl.lv_main, pos);
                    return;
                }
            }
            _ => {}
        }
        self.show_toast(format!("当前播放：{} - {}", trk.artist, trk.name));
    }

    fn refresh_lyrics_listbox(&mut self) {
        unsafe {
            SendMessageW(self.ctrl.lb_lyrics, LB_RESETCONTENT, WPARAM(0), LPARAM(0));
            if self.model.lyrics_loading {
                let w = wide("正在加载歌词...");
                SendMessageW(self.ctrl.lb_lyrics, LB_ADDSTRING, WPARAM(0), LPARAM(w.as_ptr() as isize));
            } else if self.model.lyrics_lines.is_empty() {
                let w = wide("暂无歌词（播放歌曲后按需加载）");
                SendMessageW(self.ctrl.lb_lyrics, LB_ADDSTRING, WPARAM(0), LPARAM(w.as_ptr() as isize));
            } else {
                for l in &self.model.lyrics_lines {
                    let w = wide(&l.text);
                    SendMessageW(self.ctrl.lb_lyrics, LB_ADDSTRING, WPARAM(0), LPARAM(w.as_ptr() as isize));
                }
            }
        }
    }

    fn sync_lyrics_scroll(&mut self, cur_sec: f64) {
        if !self.model.lyrics_open || self.model.lyrics_lines.is_empty() {
            return;
        }
        // O(log N) 二分查找当前歌词行，并按歌词抽屉实际可见高度居中对齐
        let pos = self.model.lyrics_lines.partition_point(|line| line.sec <= cur_sec);
        let active = if pos > 0 { Some(pos - 1) } else { None };
        if active != self.model.active_lyric_idx {
            self.model.active_lyric_idx = active;
            if let Some(idx) = active {
                unsafe {
                    let mut rc = RECT::default();
                    let _ = GetClientRect(self.ctrl.lb_lyrics, &mut rc);
                    let item_h = SendMessageW(self.ctrl.lb_lyrics, LB_GETITEMHEIGHT, WPARAM(0), LPARAM(0)).0.max(24) as i32;
                    let vis_rows = ((rc.bottom - rc.top) / item_h).max(2) as usize;
                    let top = idx.saturating_sub(vis_rows / 2);
                    SendMessageW(self.ctrl.lb_lyrics, LB_SETTOPINDEX, WPARAM(top), LPARAM(0));
                    let _ = InvalidateRect(self.ctrl.lb_lyrics, None, false);
                }
            }
        }
    }

    fn try_preload_local_images(&mut self) {
        let uid = self.model.store.active_account_id();
        if uid != 0 && self.avatar_bmp.is_none() {
            if let Some(bytes) = self.model.load_disk_avatar_bytes(uid) {
                if let Some((hbm, bw, bh)) = decode_image_to_hbitmap_max(&bytes, 128) {
                    self.avatar_bmp = Some((hbm, bw, bh));
                    self.avatar_uid = uid;
                }
            }
        }
        if let Some(ref trk) = self.model.current_track {
            let key = trk.hash.trim().to_ascii_uppercase();
            if !key.is_empty() && (self.cover_bmp.is_none() || self.cover_hash != key) {
                if let Some(bytes) = self.model.load_disk_cover_bytes(&key) {
                    if let Some((hbm, bw, bh)) = decode_image_to_hbitmap_max(&bytes, 240) {
                        if let Some((old, _, _)) = self.cover_bmp.replace((hbm, bw, bh)) {
                            unsafe { let _ = DeleteObject(old); }
                        }
                        self.cover_hash = key.clone();
                        self.model.remember_cover_bytes(&key, bytes);
                    }
                }
            }
        }
    }

    fn apply_snapshot_state(&mut self, snap: DaemonSnapshot, is_initial_sync: bool) {
        let had_track = self.model.current_track.is_some();
        let track_changed = self.model.apply_daemon_snapshot(snap);
        if is_initial_sync {
            self.try_preload_local_images();
        }
        if let Some(trk) = self.model.current_track.clone() {
            let need_cover = track_changed
                || self.cover_bmp.is_none()
                || !self.cover_hash.eq_ignore_ascii_case(&trk.hash);
            if need_cover {
                self.model.fetch_cover_art_bg(self.hwnd, &trk);
            }
            if self.model.lyrics_open && (track_changed || self.model.lyrics_lines.is_empty()) {
                self.model.fetch_lyrics_bg(self.hwnd, trk);
                self.refresh_lyrics_listbox();
            }
        }
        if !self.model.initial_sync_done {
            self.model.initial_sync_done = true;
            if self.model.source_type == "playlist" {
                if let Some(ref pm) = self.model.playlist_meta {
                    if let Some(pl) = self.model.playlists.iter().find(|p| p.key == pm.key).cloned() {
                        self.open_playlist(pl, false);
                    }
                }
            } else if self.model.source_type == "history" {
                self.switch_view(ActiveView::History);
            }
        }
        if !had_track && self.model.current_track.is_some() {
            show_ctrl(self.ctrl.btn_locate, true);
        }
        self.refresh_sidebar();
        self.refresh_now_bar();
        self.refresh_active_view_data();
        if self.model.lyrics_open {
            self.sync_lyrics_scroll(self.model.last_pos_sec);
        }
        if unsafe { IsWindowVisible(self.hwnd).as_bool() } {
            unsafe {
                let _ = InvalidateRect(self.ctrl.lv_main, None, false);
            }
        }
    }

    fn startup_bootstrap(&mut self) {
        // 同步连接后台播放内核并获取首帧快照（窗口仍隐藏，全部状态与布局一次成型后再原子显示）
        match IpcClient::connect_with_snapshot(self.hwnd) {
            Ok((cli, init_snap)) => {
                self.ipc = Some(cli);
                if let Some(snap) = init_snap {
                    self.apply_snapshot_state(snap, true);
                } else {
                    self.try_preload_local_images();
                    self.send_cmd(&IpcCmd::GetSnapshot);
                    self.refresh_sidebar();
                    self.refresh_active_view_data();
                    self.refresh_now_bar();
                }
            }
            Err(e) => {
                self.try_preload_local_images();
                self.refresh_sidebar();
                self.refresh_active_view_data();
                self.refresh_now_bar();
                self.show_toast(e);
            }
        }
        self.do_layout();

        if self.model.store.state_snapshot().auth.is_logged_in() {
            self.refresh_playlists_bg(false);
        }
    }

    fn handle_ipc_events(&mut self) {
        let evs = self
            .ipc
            .as_ref()
            .map(|c| c.drain_events())
            .unwrap_or_default();

        for ev in evs {
            match ev {
                IpcEvent::Snapshot(snap) => {
                    self.apply_snapshot_state(*snap, false);
                }
                IpcEvent::Tick {
                    pos_sec,
                    dur_sec,
                    playing,
                    volume,
                    status_badge,
                    status_color_kind,
                    loading_hash,
                    daemon_private_mb,
                } => {
                    let state_changed = playing != self.model.is_playing
                        || status_badge != self.model.status_badge
                        || loading_hash != self.model.loading_hash;
                    self.model.is_playing = playing;
                    self.model.status_badge = status_badge;
                    self.model.status_color_kind = status_color_kind;
                    self.model.loading_hash = loading_hash;
                    self.model.daemon_private_mb = daemon_private_mb;

                    if !self.dragging_vol {
                        self.model.volume = volume.clamp(0.0, 1.0);
                    }
                    if !self.dragging_seek {
                        self.model.last_pos_sec = pos_sec;
                        if dur_sec > 0.0 {
                            self.model.last_dur_sec = dur_sec;
                        }
                        let cur_u = self.model.last_pos_sec as u32;
                        let dur_u = self.model.last_dur_sec as u32;
                        if cur_u != self.model.last_painted_sec {
                            self.model.last_painted_sec = cur_u;
                            set_text(self.ctrl.lbl_time_cur, &fmt_time(cur_u));
                            unsafe {
                                let _ = InvalidateRect(self.hwnd, Some(&self.ctrl.rc_seek), false);
                            }
                        }
                        if dur_u != self.model.last_painted_dur {
                            self.model.last_painted_dur = dur_u;
                            set_text(self.ctrl.lbl_time_dur, &fmt_time(dur_u));
                        }
                        if playing {
                            self.sync_lyrics_scroll(self.model.last_pos_sec);
                        }
                    }
                    if state_changed {
                        self.refresh_now_bar();
                    }
                }
                IpcEvent::CacheUpdated {
                    hashes,
                    total_bytes,
                    max_bytes,
                    saved_bytes,
                    count,
                } => {
                    self.model.cached_hashes = hashes.into_iter().collect();
                    self.model.cache_total_bytes = total_bytes;
                    self.model.cache_max_bytes = max_bytes;
                    self.model.cache_saved_bytes = saved_bytes;
                    self.model.cache_count = count;
                    self.refresh_sidebar();
                    unsafe {
                        let _ = InvalidateRect(self.ctrl.lv_main, None, false);
                    }
                    if self.model.active_view == ActiveView::Settings {
                        self.send_cmd(&IpcCmd::GetCacheSummary);
                    } else if self.model.active_view == ActiveView::Playlist {
                        self.refresh_active_view_data();
                    }
                }
                IpcEvent::CacheSummary {
                    total_bytes,
                    max_bytes,
                    saved_traffic_bytes,
                    entries,
                    daemon_private_mb,
                } => {
                    self.model.cache_total_bytes = total_bytes;
                    self.model.cache_max_bytes = max_bytes;
                    self.model.cache_saved_bytes = saved_traffic_bytes;
                    self.model.cache_count = entries.len();
                    self.model.daemon_private_mb = daemon_private_mb;
                    self.model.cached_hashes = entries.iter().map(|e| e.hash.to_uppercase()).collect();
                    self.model.cached_entries_view = entries;
                    self.model.rebuild_cached_filter();
                    self.refresh_sidebar();
                    if self.model.active_view == ActiveView::Settings {
                        self.refresh_active_view_data();
                    }
                }
                IpcEvent::HistoryUpdated => {
                    self.model.history_items = self.model.store.load_history();
                    self.model.rebuild_history_filter();
                    self.refresh_sidebar();
                    if self.model.active_view == ActiveView::History {
                        self.refresh_active_view_data();
                    }
                }
                IpcEvent::Toast(msg) => {
                    self.model.set_toast(msg);
                }
                IpcEvent::StateReloaded { .. } => {
                    self.model.store.reload_from_disk();
                    self.refresh_sidebar();
                    if self.model.active_view == ActiveView::Settings {
                        self.refresh_active_view_data();
                    }
                }
                IpcEvent::Shutdown => {
                    self.force_exit = true;
                    unsafe {
                        let _ = DestroyWindow(self.hwnd);
                    }
                    return;
                }
            }
        }
        self.sync_toast_ctrl();
    }

    fn handle_ui_events(&mut self) {
        let evs: Vec<UiEvent> = self
            .model
            .events
            .lock()
            .map(|mut q| q.drain(..).collect())
            .unwrap_or_default();

        for ev in evs {
            match ev {
                UiEvent::PlaylistsLoaded(Ok(list)) => {
                    self.model.playlists = list;
                    if let Some(like_pl) = self.model.like_playlist().cloned() {
                        if let Some(cached) = self.model.store.load_playlist_tracks(&like_pl.key) {
                            self.model.sync_liked_hashes_from_tracks(&cached.tracks);
                        }
                    }
                    if self.model.source_type == "playlist" && self.model.current_playlist.is_none() {
                        if let Some(ref pm) = self.model.playlist_meta {
                            if let Some(pl) = self.model.playlists.iter().find(|p| p.key == pm.key).cloned() {
                                self.open_playlist(pl, false);
                            }
                        }
                    }
                    self.refresh_sidebar();
                    self.refresh_now_bar();
                }
                UiEvent::PlaylistsLoaded(Err(err)) => {
                    self.model.set_toast(err);
                }
                UiEvent::PlaylistLoadProgress { key, loaded, total } => {
                    if self.model.current_playlist.as_ref().map(|p| p.key.as_str()) == Some(key.as_str()) {
                        self.model.set_toast(format!("正在加载歌单曲目：{loaded} / {total} 首..."));
                    }
                }
                UiEvent::PlaylistTracksLoaded { key, tracks, total, loaded_pages, append, already_saved } => {
                    if self.model.current_playlist.as_ref().map(|p| p.key.as_str()) == Some(key.as_str()) {
                        let prev_len = self.model.current_pl_tracks.len();
                        let mut newly_added = Vec::new();
                        if append {
                            let existing: std::collections::HashSet<String> = self
                                .model
                                .current_pl_tracks
                                .iter()
                                .map(|t| t.hash.to_uppercase())
                                .collect();
                            for t in tracks {
                                if !existing.contains(&t.hash.to_uppercase()) {
                                    newly_added.push(t.clone());
                                    self.model.current_pl_tracks.push(t);
                                }
                            }
                            if !already_saved {
                                self.model.store.save_playlist_tracks(
                                    &key,
                                    &PlaylistTracksCache {
                                        tracks: self.model.current_pl_tracks.clone(),
                                        total: total.max(self.model.current_pl_tracks.len()),
                                        loaded_pages,
                                        pagesize: 200,
                                        updated_at: unix_millis(),
                                    },
                                );
                            }
                            if self.model.source_type == "playlist" && self.model.source_key == key && !newly_added.is_empty() {
                                self.send_cmd(&IpcCmd::AppendPlaylistTracks {
                                    playlist_key: key.clone(),
                                    tracks: newly_added,
                                });
                            }
                            if self.model.current_pl_tracks.len() > prev_len {
                                self.model.set_toast(format!(
                                    "歌单已加载完成：共 {} 首",
                                    self.model.current_pl_tracks.len()
                                ));
                            }
                        } else {
                            self.model.current_pl_tracks = tracks;
                        }
                        if self.model.current_playlist.as_ref().map(|p| p.is_like).unwrap_or(false) {
                            let all_like = self.model.current_pl_tracks.clone();
                            self.model.sync_liked_hashes_from_tracks(&all_like);
                            self.refresh_now_bar();
                        }
                        self.model.current_pl_total = total.max(self.model.current_pl_tracks.len());
                        self.model.current_pl_pages = loaded_pages;
                        self.model.rebuild_playlist_filter();
                        self.do_layout();
                        self.refresh_active_view_data();
                        if self.model.current_pl_tracks.len() >= 400 {
                            trim_process_memory();
                        }
                    }
                }
                UiEvent::SearchDone { keyword, res } => match res {
                    Ok(tracks) => {
                        self.model.search_keyword = keyword;
                        self.model.search_tracks = tracks;
                        self.model.rebuild_search_filter();
                        self.refresh_active_view_data();
                    }
                    Err(e) => self.model.set_toast(format!("搜索失败: {e}")),
                },
                UiEvent::LyricsLoaded { hash, lrc } => {
                    if self.model.lyrics_hash.eq_ignore_ascii_case(&hash) {
                        self.model.lyrics_loading = false;
                        self.model.lyrics_lines = parse_lrc(&lrc);
                        self.refresh_lyrics_listbox();
                        self.sync_lyrics_scroll(self.model.last_pos_sec);
                    }
                }
                UiEvent::FavoriteDone(Ok((hash, msg))) => {
                    self.model.mark_hash_liked(&hash);
                    self.model.set_toast(msg);
                    self.refresh_now_bar();
                }
                UiEvent::FavoriteDone(Err(e)) => self.model.set_toast(format!("收藏失败: {e}")),
                UiEvent::CoverArtLoaded { hash, bytes } => {
                    if self.model.cover_fetching_hash == hash {
                        self.model.cover_fetching_hash.clear();
                    }
                    self.model.save_disk_cover_bytes(&hash, &bytes);
                    self.model.remember_cover_bytes(&hash, bytes.clone());
                    let cur_match = self
                        .model
                        .current_track
                        .as_ref()
                        .map(|t| t.hash.eq_ignore_ascii_case(&hash))
                        .unwrap_or(false);
                    if cur_match {
                        if let Some((hbm, bw, bh)) = decode_image_to_hbitmap_max(&bytes, 240) {
                            if let Some((old, _, _)) = self.cover_bmp.replace((hbm, bw, bh)) {
                                unsafe { let _ = DeleteObject(old); }
                            }
                            self.cover_hash = hash;
                            unsafe {
                                let _ = InvalidateRect(self.hwnd, Some(&self.ctrl.rc_now_cover), false);
                                if self.model.active_view == ActiveView::Radio {
                                    let _ = InvalidateRect(self.hwnd, Some(&self.ctrl.rc_radio_cover), false);
                                }
                            }
                        }
                    }
                }
                UiEvent::AvatarLoaded { uid, bytes } => {
                    self.model.save_disk_avatar_bytes(uid, &bytes);
                    if self.model.store.active_account_id() == uid {
                        if let Some((hbm, bw, bh)) = decode_image_to_hbitmap_max(&bytes, 128) {
                            if let Some((old, _, _)) = self.avatar_bmp.replace((hbm, bw, bh)) {
                                unsafe { let _ = DeleteObject(old); }
                            }
                            self.avatar_uid = uid;
                            unsafe {
                                let _ = InvalidateRect(self.hwnd, Some(&self.ctrl.rc_avatar), false);
                            }
                        }
                    }
                }
            }
        }
        self.sync_toast_ctrl();
    }

    fn show_row_context_menu(&mut self, row: usize) {
        let track_opt: Option<(TrackInfo, String)> = match self.model.active_view {
            ActiveView::Radio => self
                .model
                .radio_filtered
                .get(row)
                .and_then(|&i| self.model.radio_queue.get(i).cloned())
                .map(|t| (t, "radio:heart".into())),
            ActiveView::Playlist => self
                .model
                .current_pl_filtered
                .get(row)
                .and_then(|&i| self.model.current_pl_tracks.get(i).cloned())
                .map(|t| (t, self.model.current_playlist.as_ref().map(|p| p.key.clone()).unwrap_or_default())),
            ActiveView::History => self
                .model
                .history_filtered
                .get(row)
                .and_then(|&i| self.model.history_items.get(i))
                .map(|h| (h.to_track(), h.source_key.clone())),
            ActiveView::Search => self
                .model
                .search_filtered
                .get(row)
                .and_then(|&i| self.model.search_tracks.get(i).cloned())
                .map(|t| (t, "search".into())),
            ActiveView::Settings => self
                .model
                .cached_filtered
                .get(row)
                .and_then(|&i| self.model.cached_entries_view.get(i))
                .map(|e| {
                    (
                        TrackInfo { hash: e.hash.clone(), name: e.name.clone(), artist: e.artist.clone(), duration: e.duration, ..Default::default() },
                        e.key.clone(),
                    )
                }),
        };
        let Some((trk, key_or_pl)) = track_opt else { return };
        let is_cached = self.model.is_hash_cached(&trk.hash);

        unsafe {
            let Ok(menu) = CreatePopupMenu() else { return };
            let w_play = wide("▶ 立即播放");
            let w_like = wide("♥ 红心收藏到我喜欢");
            let w_cache = wide("↓ 缓存到本地 (歌手 - 歌名)");
            let w_open_dir = wide("📂 在文件夹中显示");
            let w_clear_pl = wide("🧹 清理当前歌单独占缓存");
            let w_del_h = wide("✕ 从播放历史移除");
            let w_del_c = wide("✕ 删除此本地缓存文件");

            let _ = AppendMenuW(menu, MF_STRING, CTX_PLAY, PCWSTR(w_play.as_ptr()));
            if self.model.active_view != ActiveView::Settings {
                let _ = AppendMenuW(menu, MF_STRING, CTX_LIKE, PCWSTR(w_like.as_ptr()));
                if !is_cached {
                    let _ = AppendMenuW(menu, MF_STRING, CTX_CACHE, PCWSTR(w_cache.as_ptr()));
                }
            }
            if is_cached {
                let _ = AppendMenuW(menu, MF_STRING, CTX_OPEN_DIR, PCWSTR(w_open_dir.as_ptr()));
            }
            if self.model.active_view == ActiveView::Playlist && !key_or_pl.is_empty() {
                let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
                let _ = AppendMenuW(menu, MF_STRING, CTX_CLEAR_PL_CACHE, PCWSTR(w_clear_pl.as_ptr()));
            } else if self.model.active_view == ActiveView::History {
                let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
                let _ = AppendMenuW(menu, MF_STRING, CTX_DEL_HIST, PCWSTR(w_del_h.as_ptr()));
            } else if self.model.active_view == ActiveView::Settings {
                let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
                let _ = AppendMenuW(menu, MF_STRING, CTX_DEL_CACHE, PCWSTR(w_del_c.as_ptr()));
            }

            let mut pt = POINT::default();
            let _ = GetCursorPos(&mut pt);
            let cmd = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_RIGHTBUTTON, pt.x, pt.y, 0, self.hwnd, None).0 as usize;
            let _ = DestroyMenu(menu);

            match cmd {
                CTX_PLAY => self.play_from_current_view_row(row),
                CTX_LIKE => self.like_track(trk, self.model.active_view == ActiveView::Radio),
                CTX_CACHE => {
                    self.show_toast(format!("正在后台缓存「{}」...", trk.name));
                    self.send_cmd(&IpcCmd::ManualCacheTrack {
                        track: trk,
                        playlist_key: key_or_pl,
                    });
                }
                CTX_OPEN_DIR => {
                    let q = self.model.store.state_snapshot().settings.quality;
                    let path_opt = if self.model.active_view == ActiveView::Settings {
                        self.model
                            .cached_entries_view
                            .iter()
                            .find(|e| e.key == key_or_pl)
                            .map(|e| self.model.cache_dir().join(&e.filename))
                            .filter(|p| p.exists())
                    } else {
                        self.model.find_cached_file_path(&trk.hash, &q)
                    };
                    if let Some(p) = path_opt {
                        reveal_file_in_explorer(&p);
                    } else {
                        self.show_toast("未找到对应本地缓存文件");
                    }
                }
                CTX_CLEAR_PL_CACHE => {
                    if confirm_dialog(
                        self.hwnd,
                        "清理歌单缓存",
                        "确定要清理当前歌单的本地缓存吗？\n（与其他歌单共享的歌曲文件将自动保留，不会被误删）",
                    ) {
                        self.send_cmd(&IpcCmd::ClearPlaylistCache {
                            playlist_key: key_or_pl,
                        });
                    }
                }
                CTX_DEL_HIST => {
                    self.send_cmd(&IpcCmd::RemoveHistory { hash: trk.hash });
                }
                CTX_DEL_CACHE => {
                    self.send_cmd(&IpcCmd::DeleteCacheEntry { key: key_or_pl });
                }
                _ => {}
            }
        }
    }
}

fn pt_in_rect(rc: &RECT, x: i32, y: i32) -> bool {
    x >= rc.left && x <= rc.right && y >= rc.top && y <= rc.bottom
}

unsafe extern "system" fn main_wnd_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if msg == WM_NCCREATE {
        let cs = &*(lp.0 as *const CREATESTRUCTW);
        let init = Box::from_raw(cs.lpCreateParams as *mut InitPayload);
        let dpi = GetDpiForWindow(hwnd).max(96);
        let pal = palette_by_id(&init.model.store.state_snapshot().settings.theme);
        let theme = Theme::with_palette(dpi, pal);
        let hinst = GetModuleHandleW(None).unwrap_or_default();
        let ctrl = UiControls::create_all(hwnd, hinst.into(), &theme, dpi);
        let logged_in = init.model.store.state_snapshot().auth.is_logged_in();
        let wnd = Box::new(MainWnd {
            hwnd,
            dpi,
            theme,
            ctrl,
            ipc: None,
            app_icon: HICON::default(),
            toast: FloatingToast::new(),
            model: init.model,
            dragging_seek: false,
            dragging_vol: false,
            hover_seek: false,
            hover_vol: false,
            tracking_mouse: false,
            cover_bmp: None,
            cover_hash: String::new(),
            avatar_bmp: None,
            avatar_uid: 0,
            lv_text_buf: Vec::with_capacity(128),
            last_logged_in_layout: logged_in,
            last_layout_size: (0, 0),
            was_minimized: false,
            restore_cloaked: false,
            force_exit: false,
        });
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, Box::into_raw(wnd) as isize);
        return DefWindowProcW(hwnd, msg, wp, lp);
    }

    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut MainWnd;
    if ptr.is_null() {
        return DefWindowProcW(hwnd, msg, wp, lp);
    }
    let app = &mut *ptr;

    match msg {
        WM_CREATE => {
            apply_win11_window_style(hwnd, &app.theme.pal);
            let hicon = load_app_icon();
            SendMessageW(hwnd, WM_SETICON, WPARAM(ICON_BIG as usize), LPARAM(hicon.0 as isize));
            SendMessageW(hwnd, WM_SETICON, WPARAM(ICON_SMALL as usize), LPARAM(hicon.0 as isize));
            app.app_icon = hicon;

            SetTimer(hwnd, TIMER_UI_HOUSEKEEPING, 1000, None);
            app.startup_bootstrap();
            LRESULT(0)
        }
        WM_GETMINMAXINFO => {
            let mmi = &mut *(lp.0 as *mut MINMAXINFO);
            let s = |v: i32| (v as f32 * app.dpi as f32 / 96.0).round() as i32;
            mmi.ptMinTrackSize.x = s(960);
            mmi.ptMinTrackSize.y = s(580);
            LRESULT(0)
        }
        WM_DPICHANGED => {
            let new_dpi = ((wp.0 & 0xFFFF) as u32).max(96);
            if new_dpi != app.dpi {
                app.dpi = new_dpi;
                let old_fonts = app.theme.rebuild_fonts(new_dpi);
                app.ctrl.reapply_fonts(&app.theme, new_dpi);
                app.toast.update_font(app.theme.font_bold, new_dpi);
                for f in old_fonts {
                    let _ = DeleteObject(f);
                }
            }
            let suggested = &*(lp.0 as *const RECT);
            let _ = SetWindowPos(
                hwnd,
                None,
                suggested.left,
                suggested.top,
                suggested.right - suggested.left,
                suggested.bottom - suggested.top,
                SWP_NOZORDER | SWP_NOACTIVATE,
            );
            app.do_layout();
            LRESULT(0)
        }
        WM_MOVE => {
            app.toast.reposition(hwnd, &app.ctrl.rc_toast_anchor);
            LRESULT(0)
        }
        WM_SETCURSOR => {
            if (lp.0 & 0xFFFF) as u32 == HTCLIENT {
                let mut pt = POINT::default();
                if GetCursorPos(&mut pt).is_ok() && ScreenToClient(hwnd, &mut pt).as_bool() {
                    if pt_in_rect(&app.ctrl.rc_seek, pt.x, pt.y) || pt_in_rect(&app.ctrl.rc_vol, pt.x, pt.y) {
                        if let Ok(hand) = LoadCursorW(None, IDC_HAND) {
                            SetCursor(hand);
                            return LRESULT(1);
                        }
                    }
                }
            }
            DefWindowProcW(hwnd, msg, wp, lp)
        }
        WM_SYSCOMMAND => {
            let sc = (wp.0 & 0xFFF0) as u32;
            if (sc == SC_RESTORE || sc == SC_MAXIMIZE) && IsIconic(hwnd).as_bool() {
                // 复用首帧原子呈现策略：从任务栏还原时先 DWM 隐身，待完整离屏绘制后一键解除隐身
                app.begin_cloaked_restore();
                let res = DefWindowProcW(hwnd, msg, wp, lp);
                if !IsIconic(hwnd).as_bool() {
                    app.finish_cloaked_restore();
                }
                return res;
            }
            DefWindowProcW(hwnd, msg, wp, lp)
        }
        WM_WINDOWPOSCHANGING => {
            if app.was_minimized && !app.restore_cloaked {
                let wp_pos = &*(lp.0 as *const WINDOWPOS);
                let restoring_size =
                    (wp_pos.flags.0 & SWP_NOSIZE.0) == 0 && wp_pos.cx >= 400 && wp_pos.cy >= 300;
                let restoring_pos =
                    (wp_pos.flags.0 & SWP_NOMOVE.0) == 0 && wp_pos.x > -16000 && wp_pos.y > -16000;
                if restoring_size || restoring_pos || (wp_pos.flags.0 & SWP_SHOWWINDOW.0) != 0 {
                    app.begin_cloaked_restore();
                }
            }
            DefWindowProcW(hwnd, msg, wp, lp)
        }
        WM_WINDOWPOSCHANGED => {
            let res = DefWindowProcW(hwnd, msg, wp, lp);
            if app.restore_cloaked && !IsIconic(hwnd).as_bool() && IsWindowVisible(hwnd).as_bool() {
                app.finish_cloaked_restore();
            }
            res
        }
        WM_SIZE => {
            if wp.0 == SIZE_MINIMIZED as usize {
                app.was_minimized = true;
                app.toast.hide();
                // 最小化保留在任务栏：保留热内存页避免还原时软缺页与重绘闪烁（仅关闭入托盘时退出释放）
                return LRESULT(0);
            }
            let mut rc = RECT::default();
            let _ = GetClientRect(hwnd, &mut rc);
            let sz = (rc.right - rc.left, rc.bottom - rc.top);
            if sz.0 > 0 && sz.1 > 0 {
                if app.was_minimized && sz == app.last_layout_size {
                    // 任务栏还原且窗口尺寸未变：跳过整窗 70 控件重排与 RDW_ERASE，单帧瞬间呈现
                    app.was_minimized = false;
                    app.toast.reposition(hwnd, &app.ctrl.rc_toast_anchor);
                } else {
                    app.was_minimized = false;
                    app.do_layout();
                }
            }
            LRESULT(0)
        }
        WM_CTLCOLORSTATIC | WM_CTLCOLORBTN => {
            let hdc = HDC(wp.0 as *mut _);
            let ch = HWND(lp.0 as *mut _);
            let p = app.theme.pal;
            SetBkMode(hdc, TRANSPARENT);
            let is_card = ch == app.ctrl.lbl_user
                || ch == app.ctrl.lbl_vip
                || ch == app.ctrl.lbl_radio_title
                || ch == app.ctrl.lbl_radio_sub
                || ch == app.ctrl.lbl_set_summary
                || ch == app.ctrl.lbl_set_cache_lbl
                || ch == app.ctrl.lbl_q_lbl
                || ch == app.ctrl.lbl_theme_hdr
                || ch == app.ctrl.chk_auto_resume
                || ch == app.ctrl.chk_auto_vip
                || ch == app.ctrl.chk_auto_upgrade
                || ch == app.ctrl.chk_tray_min
                || ch == app.ctrl.chk_precache_next;
            let is_bar = ch == app.ctrl.lbl_time_cur || ch == app.ctrl.lbl_time_dur;
            let text_col = if ch == app.ctrl.lbl_vip
                || ch == app.ctrl.lbl_pl_meta
                || ch == app.ctrl.lbl_radio_sub
                || ch == app.ctrl.lbl_time_cur
                || ch == app.ctrl.lbl_time_dur
                || ch == app.ctrl.lbl_pl_hdr
                || ch == app.ctrl.lbl_sort
                || ch == app.ctrl.lbl_set_cache_lbl
                || ch == app.ctrl.lbl_q_lbl
                || ch == app.ctrl.lbl_theme_hdr
            {
                p.dim
            } else {
                p.text
            };
            SetTextColor(hdc, text_col);
            let br = if ch == app.ctrl.lbl_pl_hdr {
                app.theme.br_side_bot.0
            } else if is_card || ch == app.ctrl.chk_radio_cache {
                app.theme.br_card.0
            } else if is_bar {
                app.theme.br_elev.0
            } else {
                app.theme.br_bg.0
            };
            LRESULT(br as isize)
        }
        WM_CTLCOLOREDIT | WM_CTLCOLORLISTBOX => {
            let hdc = HDC(wp.0 as *mut _);
            let ch = HWND(lp.0 as *mut _);
            let p = app.theme.pal;
            if ch == app.ctrl.lb_playlists {
                SetBkColor(hdc, p.side_bot);
                SetTextColor(hdc, p.text);
                return LRESULT(app.theme.br_side_bot.0 as isize);
            }
            SetBkColor(hdc, p.card);
            SetTextColor(hdc, p.text);
            LRESULT(app.theme.br_card.0 as isize)
        }
        WM_ERASEBKGND => LRESULT(1),
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut ps);
            let mut rc = RECT::default();
            let _ = GetClientRect(hwnd, &mut rc);
            let w = (rc.right - rc.left).max(1);
            let h = (rc.bottom - rc.top).max(1);
            let paint_rc = RECT {
                left: ps.rcPaint.left.max(0),
                top: ps.rcPaint.top.max(0),
                right: ps.rcPaint.right.min(w),
                bottom: ps.rcPaint.bottom.min(h),
            };
            let pw = paint_rc.right - paint_rc.left;
            let ph = paint_rc.bottom - paint_rc.top;
            if pw <= 0 || ph <= 0 {
                let _ = EndPaint(hwnd, &mut ps);
                return LRESULT(0);
            }
            let p = app.theme.pal;

            // 局部脏矩形离屏双缓冲：每秒刷进度条仅分配 ~44KB 位图而非整窗 ~8MB，采用显式坐标偏移确保 GDI+ 与 GDI 完全对齐
            let ox = paint_rc.left;
            let oy = paint_rc.top;
            let off = |r: &RECT| RECT {
                left: r.left - ox,
                top: r.top - oy,
                right: r.right - ox,
                bottom: r.bottom - oy,
            };
            let mem_dc = CreateCompatibleDC(hdc);
            let mem_bm = CreateCompatibleBitmap(hdc, pw, ph);
            let old_bm = SelectObject(mem_dc, mem_bm);

            let s = |v: i32| (v as f32 * app.dpi as f32 / 96.0).round() as i32;
            let side_w = s(252);
            let bar_h = s(96);
            let body_h = (h - bar_h).max(120);

            let side_rc = RECT { left: 0, top: 0, right: side_w, bottom: body_h };
            let main_rc = RECT { left: side_w, top: 0, right: w, bottom: body_h };
            let bar_rc = RECT { left: 0, top: body_h, right: w, bottom: h };

            let is_playing_now = app.model.is_playing;

            if rect_intersects(&paint_rc, &side_rc) {
                fill_gradient_rect(mem_dc, &off(&side_rc), p.side_top, p.side_bot, false);
                if rect_intersects(&paint_rc, &app.ctrl.rc_brand) {
                    draw_brand_header(
                        mem_dc,
                        &off(&app.ctrl.rc_brand),
                        &p,
                        app.theme.font_title,
                        app.theme.font_small,
                        app.dpi,
                    );
                }
                if rect_intersects(&paint_rc, &app.ctrl.rc_acct_card) {
                    draw_elevated_card(mem_dc, &off(&app.ctrl.rc_acct_card), p.card, p.border, 16, p.is_dark);
                }
                if rect_intersects(&paint_rc, &app.ctrl.rc_avatar) {
                    let is_vip = app
                        .model
                        .store
                        .state_snapshot()
                        .vip
                        .detail
                        .as_ref()
                        .map(|d| d.is_vip)
                        .unwrap_or(false);
                    draw_user_avatar(mem_dc, &off(&app.ctrl.rc_avatar), app.avatar_bmp, is_vip, &p);
                }
            }

            if rect_intersects(&paint_rc, &main_rc) {
                FillRect(mem_dc, &off(&main_rc), app.theme.br_bg);
                if app.model.active_view == ActiveView::Radio {
                    if rect_intersects(&paint_rc, &app.ctrl.rc_radio_card) {
                        draw_hero_card(mem_dc, &off(&app.ctrl.rc_radio_card), &p, 16);
                    }
                    if rect_intersects(&paint_rc, &app.ctrl.rc_radio_cover) {
                        draw_album_art(
                            mem_dc,
                            &off(&app.ctrl.rc_radio_cover),
                            app.cover_bmp,
                            is_playing_now && app.model.source_type == "radio",
                            &p,
                            14.0,
                        );
                    }
                }
                if app.model.active_view == ActiveView::Settings {
                    if rect_intersects(&paint_rc, &app.ctrl.rc_set_card1) {
                        draw_elevated_card(mem_dc, &off(&app.ctrl.rc_set_card1), p.card, p.border, 14, p.is_dark);
                    }
                    if rect_intersects(&paint_rc, &app.ctrl.rc_set_card2) {
                        draw_elevated_card(mem_dc, &off(&app.ctrl.rc_set_card2), p.card, p.border, 14, p.is_dark);
                    }
                    if rect_intersects(&paint_rc, &app.ctrl.rc_set_card3) {
                        let c3 = off(&app.ctrl.rc_set_card3);
                        draw_elevated_card(mem_dc, &c3, p.card, p.border, 14, p.is_dark);
                        draw_lucide_icon(
                            mem_dc,
                            LucideIcon::Palette,
                            (c3.left + s(14)) as f32,
                            (c3.top + s(15)) as f32,
                            s(15) as f32,
                            p.primary_end,
                            1.85,
                            false,
                        );
                    }
                    if rect_intersects(&paint_rc, &app.ctrl.rc_cache_meter) {
                        let ratio = if app.model.cache_max_bytes > 0 {
                            app.model.cache_total_bytes as f64 / app.model.cache_max_bytes as f64
                        } else {
                            0.0
                        };
                        draw_meter_bar(mem_dc, &off(&app.ctrl.rc_cache_meter), ratio, &p);
                    }
                    if rect_intersects(&paint_rc, &app.ctrl.rc_max_cache_box) {
                        draw_input_frame(mem_dc, &off(&app.ctrl.rc_max_cache_box), &p, false);
                    }
                }
                if rect_intersects(&paint_rc, &app.ctrl.rc_search_box) {
                    draw_input_frame(mem_dc, &off(&app.ctrl.rc_search_box), &p, true);
                }
                if app.model.lyrics_open && rect_intersects(&paint_rc, &app.ctrl.rc_lyrics_panel) {
                    draw_elevated_card(mem_dc, &off(&app.ctrl.rc_lyrics_panel), p.card, p.border, 14, p.is_dark);
                    if rect_intersects(&paint_rc, &app.ctrl.rc_lyrics_hdr) {
                        let hdr = off(&app.ctrl.rc_lyrics_hdr);
                        let isz = s(15) as f32;
                        draw_lucide_icon(
                            mem_dc,
                            LucideIcon::MicVocal,
                            hdr.left as f32 + s(12) as f32,
                            hdr.top as f32 + ((hdr.bottom - hdr.top) as f32 - isz) * 0.5,
                            isz,
                            p.primary_end,
                            1.9,
                            false,
                        );
                        SetBkMode(mem_dc, TRANSPARENT);
                        let (title, sub) = if let Some(ref t) = app.model.current_track {
                            (t.name.as_str(), t.artist.as_str())
                        } else {
                            ("同步歌词", "播放歌曲后自动展示")
                        };
                        SetTextColor(mem_dc, p.text);
                        let old_f = SelectObject(mem_dc, app.theme.font_bold);
                        let mut wt = wide(title);
                        let mut tr1 = RECT {
                            left: hdr.left + s(34),
                            top: hdr.top + s(6),
                            right: hdr.right - s(10),
                            bottom: hdr.top + s(27),
                        };
                        let l1 = wt.len().saturating_sub(1);
                        let _ = DrawTextW(mem_dc, &mut wt[..l1], &mut tr1, DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS);
                        SetTextColor(mem_dc, p.dim);
                        SelectObject(mem_dc, app.theme.font_small);
                        let mut ws = wide(sub);
                        let mut tr2 = RECT {
                            left: hdr.left + s(34),
                            top: hdr.top + s(27),
                            right: hdr.right - s(10),
                            bottom: hdr.bottom - s(3),
                        };
                        let l2 = ws.len().saturating_sub(1);
                        let _ = DrawTextW(mem_dc, &mut ws[..l2], &mut tr2, DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS);
                        SelectObject(mem_dc, old_f);
                        let div = RECT { left: hdr.left + s(10), top: hdr.bottom - 1, right: hdr.right - s(10), bottom: hdr.bottom };
                        FillRect(mem_dc, &div, app.theme.br_border);
                    }
                }
            }

            if rect_intersects(&paint_rc, &bar_rc) {
                FillRect(mem_dc, &off(&bar_rc), app.theme.br_elev);
                if rect_intersects(&paint_rc, &app.ctrl.rc_now_cover) {
                    draw_album_art(
                        mem_dc,
                        &off(&app.ctrl.rc_now_cover),
                        app.cover_bmp,
                        is_playing_now,
                        &p,
                        11.0,
                    );
                }
                if rect_intersects(&paint_rc, &app.ctrl.rc_now_title) {
                    let title_str = app
                        .model
                        .current_track
                        .as_ref()
                        .map(|t| t.name.as_str())
                        .unwrap_or("未在播放");
                    SetBkMode(mem_dc, TRANSPARENT);
                    SetTextColor(mem_dc, p.text);
                    let old_f = SelectObject(mem_dc, app.theme.font_now_title);
                    let mut wt = wide(title_str);
                    let mut tr = off(&app.ctrl.rc_now_title);
                    let len = wt.len().saturating_sub(1);
                    let _ = DrawTextW(
                        mem_dc,
                        &mut wt[..len],
                        &mut tr,
                        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
                    );
                    SelectObject(mem_dc, old_f);
                }
                if rect_intersects(&paint_rc, &app.ctrl.rc_now_artist) {
                    let artist_str = app
                        .model
                        .current_track
                        .as_ref()
                        .map(|t| t.artist.as_str())
                        .unwrap_or("选择歌单或红心 Radio 开始听歌");
                    SetBkMode(mem_dc, TRANSPARENT);
                    SetTextColor(mem_dc, p.dim);
                    let old_f = SelectObject(mem_dc, app.theme.font_small);
                    let mut ws = wide(artist_str);
                    let mut tr = off(&app.ctrl.rc_now_artist);
                    let len = ws.len().saturating_sub(1);
                    let _ = DrawTextW(
                        mem_dc,
                        &mut ws[..len],
                        &mut tr,
                        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
                    );
                    SelectObject(mem_dc, old_f);
                }
                if rect_intersects(&paint_rc, &app.ctrl.rc_now_badge) && !app.model.status_badge.is_empty() {
                    let accent = match app.model.status_color_kind {
                        1 => p.green,
                        2 => p.primary_end,
                        3 => p.amber,
                        4 => p.accent_end,
                        _ => p.dim,
                    };
                    draw_status_pill(
                        mem_dc,
                        &off(&app.ctrl.rc_now_badge),
                        &app.model.status_badge,
                        accent,
                        &p,
                        app.theme.font_small,
                    );
                }
                if rect_intersects(&paint_rc, &app.ctrl.rc_seek) {
                    let ratio = if app.model.last_dur_sec > 0.0 {
                        app.model.last_pos_sec / app.model.last_dur_sec
                    } else {
                        0.0
                    };
                    draw_progress_bar(
                        mem_dc,
                        &off(&app.ctrl.rc_seek),
                        ratio,
                        &p,
                        p.primary_start,
                        p.primary_end,
                        app.hover_seek || app.dragging_seek,
                    );
                }
                if rect_intersects(&paint_rc, &app.ctrl.rc_vol) {
                    let vol = app.model.volume;
                    draw_progress_bar(
                        mem_dc,
                        &off(&app.ctrl.rc_vol),
                        vol,
                        &p,
                        p.primary_start,
                        p.primary_end,
                        app.hover_vol || app.dragging_vol,
                    );
                }
            }

            let v_sep = RECT { left: side_w - 1, top: 0, right: side_w, bottom: body_h };
            let h_sep = RECT { left: 0, top: body_h, right: w, bottom: body_h + 1 };
            if rect_intersects(&paint_rc, &v_sep) {
                FillRect(mem_dc, &off(&v_sep), app.theme.br_border);
            }
            if rect_intersects(&paint_rc, &h_sep) {
                FillRect(mem_dc, &off(&h_sep), app.theme.br_border);
            }

            let _ = BitBlt(hdc, ox, oy, pw, ph, mem_dc, 0, 0, SRCCOPY);
            SelectObject(mem_dc, old_bm);
            let _ = DeleteObject(mem_bm);
            let _ = DeleteDC(mem_dc);

            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        }
        WM_DRAWITEM => {
            let dis = &*(lp.0 as *const DRAWITEMSTRUCT);
            let id = dis.CtlID as i32;
            let p = app.theme.pal;
            let hovered = is_btn_hovered(dis.hwndItem);
            let pressed = (dis.itemState.0 & ODS_SELECTED.0) != 0;

            if id == ID_BTN_LOCATE {
                draw_crosshair_fab(dis.hDC, &dis.rcItem, &p, hovered, pressed);
                return LRESULT(1);
            }
            if id == ID_LB_PLAYLISTS {
                let idx = dis.itemID as usize;
                let selected = (dis.itemState.0 & ODS_SELECTED.0) != 0;
                let is_cur = app.model.active_view == ActiveView::Playlist
                    && app.model.playlists.get(idx).and_then(|pl| app.model.current_playlist.as_ref().map(|c| c.key == pl.key)).unwrap_or(false);
                FillRect(dis.hDC, &dis.rcItem, app.theme.br_side_bot);
                if selected || is_cur {
                    let pill = RECT {
                        left: dis.rcItem.left + 2,
                        top: dis.rcItem.top + 2,
                        right: dis.rcItem.right - 2,
                        bottom: dis.rcItem.bottom - 2,
                    };
                    draw_card_box(
                        dis.hDC,
                        &pill,
                        if is_cur { p.card } else { p.sel_bg },
                        if is_cur { p.primary_start } else { p.border },
                        10,
                    );
                }
                if let Some(pl) = app.model.playlists.get(idx) {
                    let rh = (dis.rcItem.bottom - dis.rcItem.top) as f32;
                    let isz = (rh * 0.44).clamp(13.0, 16.0);
                    let ix = dis.rcItem.left as f32 + 11.0;
                    let iy = dis.rcItem.top as f32 + (rh - isz) * 0.5;
                    let ic_col = if pl.is_like {
                        p.accent_end
                    } else if is_cur {
                        p.primary_end
                    } else {
                        p.dim
                    };
                    draw_lucide_icon(
                        dis.hDC,
                        if pl.is_like { LucideIcon::Heart } else { LucideIcon::ListMusic },
                        ix,
                        iy,
                        isz,
                        ic_col,
                        1.85,
                        pl.is_like,
                    );

                    let auto_c = app.model.store.is_playlist_auto_cache(&pl.key);
                    SetBkMode(dis.hDC, TRANSPARENT);
                    SetTextColor(dis.hDC, if is_cur { p.sel_text } else { p.text });
                    let old_f = SelectObject(dis.hDC, if is_cur { app.theme.font_bold } else { app.theme.font_normal });
                    let mut wt = wide(&pl.name);
                    let mut tr = dis.rcItem;
                    tr.left = (ix + isz + 8.0).round() as i32;
                    tr.right -= if auto_c { 46 } else { 36 };
                    let wt_len = wt.len().saturating_sub(1);
                    let _ = DrawTextW(dis.hDC, &mut wt[..wt_len], &mut tr, DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS);

                    if pl.count > 0 {
                        SelectObject(dis.hDC, app.theme.font_small);
                        SetTextColor(dis.hDC, p.dim);
                        let mut wc = wide(&pl.count.to_string());
                        let mut cr = dis.rcItem;
                        cr.left = dis.rcItem.right - if auto_c { 44 } else { 34 };
                        cr.right = dis.rcItem.right - if auto_c { 18 } else { 8 };
                        let clen = wc.len().saturating_sub(1);
                        let _ = DrawTextW(dis.hDC, &mut wc[..clen], &mut cr, DT_RIGHT | DT_VCENTER | DT_SINGLELINE);
                    }
                    SelectObject(dis.hDC, old_f);

                    if auto_c {
                        let br = CreateSolidBrush(p.green);
                        let pen = CreatePen(PS_SOLID, 1, p.green);
                        let ob = SelectObject(dis.hDC, br);
                        let op = SelectObject(dis.hDC, pen);
                        let cy = (dis.rcItem.top + dis.rcItem.bottom) / 2;
                        let cx = dis.rcItem.right - 10;
                        let _ = Ellipse(dis.hDC, cx - 3, cy - 3, cx + 3, cy + 3);
                        SelectObject(dis.hDC, ob);
                        SelectObject(dis.hDC, op);
                        let _ = DeleteObject(br);
                        let _ = DeleteObject(pen);
                    }
                }
                return LRESULT(1);
            }
            if id == ID_LB_LYRICS {
                let idx = dis.itemID as usize;
                let active = app.model.active_lyric_idx == Some(idx);
                FillRect(dis.hDC, &dis.rcItem, app.theme.br_card);
                if active {
                    let pill = RECT {
                        left: dis.rcItem.left + 8,
                        top: dis.rcItem.top + 3,
                        right: dis.rcItem.right - 8,
                        bottom: dis.rcItem.bottom - 3,
                    };
                    draw_card_box(dis.hDC, &pill, p.sel_bg, p.primary_start, 12);
                }
                let txt = if app.model.lyrics_loading {
                    "正在加载歌词..."
                } else {
                    app.model
                        .lyrics_lines
                        .get(idx)
                        .map(|l| l.text.as_str())
                        .unwrap_or("暂无歌词")
                };
                SetBkMode(dis.hDC, TRANSPARENT);
                SetTextColor(dis.hDC, if active { p.sel_text } else { p.dim });
                let old_f = SelectObject(dis.hDC, if active { app.theme.font_bold } else { app.theme.font_normal });
                let mut wt = wide(txt);
                let mut tr = dis.rcItem;
                tr.left += 12;
                tr.right -= 12;
                let wt_len = wt.len().saturating_sub(1);
                let _ = DrawTextW(dis.hDC, &mut wt[..wt_len], &mut tr, DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS);
                SelectObject(dis.hDC, old_f);
                return LRESULT(1);
            }

            // 底部圆形发光主播放/暂停键
            if id == ID_BTN_PLAYPAUSE {
                let playing = app.model.is_playing;
                let loading = !app.model.loading_hash.is_empty();
                let icon = if loading {
                    LucideIcon::Disc3
                } else if playing {
                    LucideIcon::Pause
                } else {
                    LucideIcon::Play
                };
                draw_circle_icon_button(
                    dis.hDC,
                    &dis.rcItem,
                    p.elev,
                    p.primary_start,
                    p.primary_end,
                    COLORREF(0x00FFFFFF),
                    icon,
                    !loading,
                    hovered,
                    pressed,
                );
                return LRESULT(1);
            }

            // 设置页 5 套主题配色色卡胶囊
            if (ID_THEME_BTN_BASE..ID_THEME_BTN_BASE + 5).contains(&id) {
                let tp = PALETTES[(id - ID_THEME_BTN_BASE) as usize];
                let selected = tp.id == p.id;
                draw_theme_swatch_btn(
                    dis.hDC,
                    &dis.rcItem,
                    p.card,
                    &tp,
                    &p,
                    selected,
                    hovered,
                    pressed,
                    if selected { app.theme.font_bold } else { app.theme.font_small },
                );
                return LRESULT(1);
            }

            // 通用现代圆角矢量按钮（悬停态 + 2026 Lucide 矢量图标 + Fluent 侧栏激活竖条）
            let text = get_text(dis.hwndItem);
            let is_nav = matches!(id, ID_NAV_RADIO | ID_NAV_HISTORY | ID_NAV_SEARCH | ID_NAV_SETTINGS);
            let is_active_nav = (id == ID_NAV_RADIO && app.model.active_view == ActiveView::Radio)
                || (id == ID_NAV_HISTORY && app.model.active_view == ActiveView::History)
                || (id == ID_NAV_SEARCH && app.model.active_view == ActiveView::Search)
                || (id == ID_NAV_SETTINGS && app.model.active_view == ActiveView::Settings);
            let is_active_chip = (ID_RADIO_CH_BASE..ID_RADIO_CH_BASE + 6).contains(&id)
                && RADIO_CHANNELS[(id - ID_RADIO_CH_BASE) as usize].0 == app.model.radio_channel;
            let active_sort_key = app.model.active_sort().key;
            let is_active_sort = (id == ID_BTN_SORT_DEFAULT && active_sort_key == SortKey::Default)
                || (id == ID_BTN_SORT_TIME && active_sort_key == SortKey::Time)
                || (id == ID_BTN_SORT_NAME && active_sort_key == SortKey::Name)
                || (id == ID_BTN_SORT_ARTIST && active_sort_key == SortKey::Artist)
                || (id == ID_BTN_SORT_DUR && active_sort_key == SortKey::Duration);
            let cur_quality = if id == ID_BTN_Q_128 || id == ID_BTN_Q_320 {
                app.model.store.state_snapshot().settings.quality
            } else {
                String::new()
            };
            let is_active_quality = (id == ID_BTN_Q_128 && cur_quality != "320")
                || (id == ID_BTN_Q_320 && cur_quality == "320");

            let is_settings_card_btn = matches!(
                id,
                ID_BTN_OPEN_CACHE_DIR
                    | ID_BTN_CLEAR_CACHE
                    | ID_BTN_CACHE_UNIT
                    | ID_BTN_SAVE_CACHE
                    | ID_BTN_PRESET_100
                    | ID_BTN_PRESET_500
                    | ID_BTN_PRESET_1G
                    | ID_BTN_PRESET_20G
                    | ID_BTN_Q_128
                    | ID_BTN_Q_320
                    | ID_BTN_VIP_NOW
                    | ID_BTN_VIP_REFRESH
                    | ID_BTN_TOGGLE_LOGS
                    | ID_BTN_CLEAR_LOGS
            );
            let parent_bg = match id {
                ID_BTN_LOGIN
                | ID_BTN_CLAIM_VIP
                | ID_BTN_LOGOUT
                | ID_BTN_RADIO_PLAY
                | ID_BTN_RADIO_LIKE
                | ID_BTN_RADIO_DISLIKE
                | ID_BTN_RADIO_NEXT
                | ID_BTN_RADIO_RELOAD => p.card,
                _ if is_settings_card_btn => p.card,
                ID_NAV_RADIO | ID_NAV_HISTORY | ID_NAV_SEARCH | ID_NAV_SETTINGS | ID_BTN_REFRESH_PL => p.side_bot,
                ID_BTN_MODE | ID_BTN_PREV | ID_BTN_NEXT | ID_BTN_BAR_LIKE | ID_BTN_LYRICS | ID_BTN_MUTE => p.elev,
                _ => p.bg,
            };

            let is_liked_now = id == ID_BTN_BAR_LIKE
                && app
                    .model
                    .current_track
                    .as_ref()
                    .map(|t| app.model.is_track_liked(&t.hash))
                    .unwrap_or(false);
            let vip_claimed_today = (id == ID_BTN_CLAIM_VIP || id == ID_BTN_VIP_NOW) && app.is_vip_claimed_today();
            let playing = app.model.is_playing;
            let vol = app.model.volume;

            let (icon_opt, icon_filled): (Option<LucideIcon>, bool) = match id {
                ID_BTN_LOGIN => (Some(LucideIcon::LogIn), false),
                ID_BTN_CLAIM_VIP | ID_BTN_VIP_NOW => (Some(LucideIcon::Crown), false),
                ID_BTN_LOGOUT => (Some(LucideIcon::LogOut), false),
                ID_NAV_RADIO => (Some(LucideIcon::Radio), false),
                ID_NAV_HISTORY => (Some(LucideIcon::Clock), false),
                ID_NAV_SEARCH => (Some(LucideIcon::Search), false),
                ID_NAV_SETTINGS => (Some(LucideIcon::Settings), false),
                ID_BTN_REFRESH_PL | ID_BTN_RADIO_RELOAD | ID_BTN_PL_REFRESH | ID_BTN_VIP_REFRESH => (Some(LucideIcon::RefreshCw), false),
                ID_BTN_RADIO_PLAY => (
                    Some(if app.model.source_type == "radio" && playing { LucideIcon::Pause } else { LucideIcon::Play }),
                    true,
                ),
                ID_BTN_RADIO_LIKE => (Some(LucideIcon::Heart), true),
                ID_BTN_RADIO_DISLIKE => (Some(LucideIcon::ThumbsDown), false),
                ID_BTN_RADIO_NEXT | ID_BTN_NEXT => (Some(LucideIcon::SkipForward), id == ID_BTN_NEXT),
                ID_BTN_PREV => (Some(LucideIcon::SkipBack), true),
                ID_BTN_PL_PLAYALL | ID_BTN_HIST_PLAYALL => (Some(LucideIcon::Play), true),
                ID_BTN_SEARCH_GO => (Some(LucideIcon::Search), false),
                ID_BTN_OPEN_CACHE_DIR => (Some(LucideIcon::FolderOpen), false),
                ID_BTN_CLEAR_CACHE | ID_BTN_HIST_CLEAR => (Some(LucideIcon::Trash), false),
                ID_BTN_BAR_LIKE => (Some(LucideIcon::Heart), is_liked_now),
                ID_BTN_LYRICS => (Some(LucideIcon::MicVocal), false),
                ID_BTN_MODE => (
                    Some(match app.model.play_mode.as_str() {
                        "one" => LucideIcon::Repeat1,
                        "shuffle" => LucideIcon::Shuffle,
                        _ => LucideIcon::Repeat,
                    }),
                    false,
                ),
                ID_BTN_MUTE => (
                    Some(if vol <= 0.005 {
                        LucideIcon::VolumeX
                    } else if vol < 0.5 {
                        LucideIcon::Volume1
                    } else {
                        LucideIcon::Volume2
                    }),
                    false,
                ),
                _ => (None, false),
            };

            let white = COLORREF(0x00FFFFFF);
            let (bg1, bg2, border, fg) = match id {
                ID_BTN_LOGIN | ID_BTN_RADIO_PLAY | ID_BTN_PL_PLAYALL | ID_BTN_HIST_PLAYALL | ID_BTN_SEARCH_GO | ID_BTN_SAVE_CACHE => {
                    (p.primary_start, p.primary_end, p.primary_end, white)
                }
                ID_BTN_MODE | ID_BTN_PREV | ID_BTN_NEXT => {
                    (p.elev, p.elev, p.elev, p.text)
                }
                ID_BTN_BAR_LIKE if is_liked_now => {
                    (p.accent_start, p.accent_end, p.accent_end, white)
                }
                ID_BTN_BAR_LIKE => (p.elev, p.elev, p.elev, p.dim),
                ID_BTN_CLAIM_VIP | ID_BTN_VIP_NOW if vip_claimed_today => {
                    (p.card, p.card, p.green, p.green)
                }
                ID_BTN_CLAIM_VIP | ID_BTN_VIP_NOW | ID_BTN_RADIO_LIKE => {
                    (p.accent_start, p.accent_end, p.accent_end, white)
                }
                ID_BTN_CLEAR_CACHE | ID_BTN_HIST_CLEAR => (p.card, p.card, p.accent_end, p.accent_end),
                ID_BTN_CACHE_UNIT => (p.sel_bg, p.sel_bg, p.primary_end, p.sel_text),
                ID_BTN_MUTE => (p.elev, p.elev, p.elev, p.text),
                ID_BTN_REFRESH_PL => (p.side_bot, p.side_bot, p.side_bot, p.dim),
                _ if is_active_chip || is_active_sort || is_active_quality => {
                    (p.primary_start, p.primary_end, p.primary_end, white)
                }
                _ if is_active_nav => (p.card, p.card, p.border, p.sel_text),
                _ if is_nav => (parent_bg, parent_bg, parent_bg, p.text),
                ID_BTN_LYRICS if app.model.lyrics_open => (p.primary_start, p.primary_end, p.primary_end, white),
                ID_BTN_LYRICS => (p.card, p.card, p.border, p.text),
                _ => (p.card, p.card, p.border, p.text),
            };
            let font = if is_active_nav
                || matches!(id, ID_BTN_CACHE_UNIT | ID_BTN_RADIO_PLAY | ID_BTN_PL_PLAYALL | ID_BTN_HIST_PLAYALL | ID_BTN_SEARCH_GO)
                || (id == ID_BTN_LYRICS && app.model.lyrics_open)
                || is_active_quality
                || is_active_sort
                || vip_claimed_today
            {
                app.theme.font_bold
            } else if is_nav || matches!(id, ID_BTN_LOGIN | ID_BTN_CLAIM_VIP | ID_BTN_RADIO_LIKE) {
                app.theme.font_normal
            } else {
                app.theme.font_small
            };
            let radius = if matches!(id, ID_BTN_MODE | ID_BTN_PREV | ID_BTN_NEXT | ID_BTN_BAR_LIKE | ID_BTN_REFRESH_PL) {
                14
            } else {
                11
            };
            let nav_accent = if is_active_nav {
                Some((p.primary_start, p.primary_end))
            } else {
                None
            };
            draw_modern_button(
                dis.hDC,
                &dis.rcItem,
                &text,
                icon_opt,
                icon_filled,
                parent_bg,
                bg1,
                bg2,
                border,
                fg,
                font,
                hovered,
                pressed,
                is_nav,
                radius,
                nav_accent,
            );
            LRESULT(1)
        }
        WM_LBUTTONDOWN => {
            let x = (lp.0 & 0xFFFF) as i16 as i32;
            let y = ((lp.0 >> 16) & 0xFFFF) as i16 as i32;
            if pt_in_rect(&app.ctrl.rc_seek, x, y) {
                app.dragging_seek = true;
                SetCapture(hwnd);
                let ratio = slider_ratio_from_x(&app.ctrl.rc_seek, x);
                if app.model.last_dur_sec > 0.0 {
                    app.model.last_pos_sec = ratio * app.model.last_dur_sec;
                    set_text(app.ctrl.lbl_time_cur, &fmt_time(app.model.last_pos_sec as u32));
                    let _ = InvalidateRect(hwnd, Some(&app.ctrl.rc_seek), false);
                }
            } else if pt_in_rect(&app.ctrl.rc_vol, x, y) {
                app.dragging_vol = true;
                SetCapture(hwnd);
                let ratio = slider_ratio_from_x(&app.ctrl.rc_vol, x);
                if ratio > 0.005 {
                    app.model.pre_mute_vol = ratio;
                }
                app.model.volume = ratio;
                app.send_cmd(&IpcCmd::SetVolume(ratio));
                app.refresh_now_bar();
            }
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            let x = (lp.0 & 0xFFFF) as i16 as i32;
            let y = ((lp.0 >> 16) & 0xFFFF) as i16 as i32;
            if !app.tracking_mouse {
                let mut tme = TRACKMOUSEEVENT {
                    cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: hwnd,
                    dwHoverTime: 0,
                };
                if TrackMouseEvent(&mut tme).is_ok() {
                    app.tracking_mouse = true;
                }
            }
            if app.dragging_seek {
                let ratio = slider_ratio_from_x(&app.ctrl.rc_seek, x);
                if app.model.last_dur_sec > 0.0 {
                    app.model.last_pos_sec = ratio * app.model.last_dur_sec;
                    set_text(app.ctrl.lbl_time_cur, &fmt_time(app.model.last_pos_sec as u32));
                    let _ = InvalidateRect(hwnd, Some(&app.ctrl.rc_seek), false);
                }
            } else if app.dragging_vol {
                let ratio = slider_ratio_from_x(&app.ctrl.rc_vol, x);
                if ratio > 0.005 {
                    app.model.pre_mute_vol = ratio;
                }
                app.model.volume = ratio;
                app.send_cmd(&IpcCmd::SetVolume(ratio));
                let pct = (ratio * 100.0).round() as u32;
                set_text(app.ctrl.btn_mute, &format!("{pct}%"));
                let _ = InvalidateRect(app.ctrl.btn_mute, None, false);
                let _ = InvalidateRect(hwnd, Some(&app.ctrl.rc_vol), false);
            } else {
                let hs = pt_in_rect(&app.ctrl.rc_seek, x, y);
                let hv = pt_in_rect(&app.ctrl.rc_vol, x, y);
                if hs != app.hover_seek {
                    app.hover_seek = hs;
                    let _ = InvalidateRect(hwnd, Some(&app.ctrl.rc_seek), false);
                }
                if hv != app.hover_vol {
                    app.hover_vol = hv;
                    let _ = InvalidateRect(hwnd, Some(&app.ctrl.rc_vol), false);
                }
            }
            LRESULT(0)
        }
        WM_MOUSELEAVE => {
            app.tracking_mouse = false;
            if app.hover_seek {
                app.hover_seek = false;
                let _ = InvalidateRect(hwnd, Some(&app.ctrl.rc_seek), false);
            }
            if app.hover_vol {
                app.hover_vol = false;
                let _ = InvalidateRect(hwnd, Some(&app.ctrl.rc_vol), false);
            }
            LRESULT(0)
        }
        WM_MOUSEWHEEL => {
            // 仅当鼠标悬停在底部音量条上时滚轮微调音量 ±5%（绝不影响音质等设置项）
            let mut pt = POINT {
                x: (lp.0 & 0xFFFF) as i16 as i32,
                y: ((lp.0 >> 16) & 0xFFFF) as i16 as i32,
            };
            let _ = ScreenToClient(hwnd, &mut pt);
            if pt_in_rect(&app.ctrl.rc_vol, pt.x, pt.y) {
                let delta = ((wp.0 >> 16) & 0xFFFF) as i16;
                let cur = (app.model.volume * 100.0).round() as i32;
                let step = if delta > 0 { 5 } else { -5 };
                app.set_volume_pct(cur + step, false);
                return LRESULT(0);
            }
            DefWindowProcW(hwnd, msg, wp, lp)
        }
        WM_LBUTTONUP => {
            if app.dragging_seek {
                app.dragging_seek = false;
                let _ = ReleaseCapture();
                if app.model.last_dur_sec > 0.0 {
                    app.send_cmd(&IpcCmd::SeekSecs(app.model.last_pos_sec));
                    app.sync_lyrics_scroll(app.model.last_pos_sec);
                }
            } else if app.dragging_vol {
                app.dragging_vol = false;
                let _ = ReleaseCapture();
                app.send_cmd(&IpcCmd::SetVolume(app.model.volume));
            }
            LRESULT(0)
        }
        WM_CAPTURECHANGED => {
            app.dragging_seek = false;
            app.dragging_vol = false;
            LRESULT(0)
        }
        WM_NOTIFY => {
            let hdr = &*(lp.0 as *const NMHDR);
            // 自绘列表表头 SysHeader32，复用 Theme 预创建画刷零泄漏
            if hdr.hwndFrom == app.ctrl.lv_header && hdr.code == NM_CUSTOMDRAW {
                let cd = &mut *(lp.0 as *mut NMCUSTOMDRAW);
                let p = app.theme.pal;
                match cd.dwDrawStage {
                    CDDS_PREPAINT => {
                        FillRect(cd.hdc, &cd.rc, app.theme.br_header);
                        return LRESULT(CDRF_NOTIFYITEMDRAW as isize);
                    }
                    CDDS_ITEMPREPAINT => {
                        FillRect(cd.hdc, &cd.rc, app.theme.br_header);
                        let sep = RECT { left: cd.rc.right - 1, top: cd.rc.top + 4, right: cd.rc.right, bottom: cd.rc.bottom - 4 };
                        FillRect(cd.hdc, &sep, app.theme.br_border);
                        let btm = RECT { left: cd.rc.left, top: cd.rc.bottom - 1, right: cd.rc.right, bottom: cd.rc.bottom };
                        FillRect(cd.hdc, &btm, app.theme.br_border);

                        let col = cd.dwItemSpec;
                        let col3_title = match app.model.active_view {
                            ActiveView::History => "来源 / 播放时间",
                            ActiveView::Settings => "品质 / 缓存时间",
                            _ => "专辑",
                        };
                        let col5_title = if app.model.active_view == ActiveView::Settings { "大小" } else { "状态" };
                        let titles = ["#", "歌曲", "歌手", col3_title, "时长", col5_title];
                        let base = titles.get(col).copied().unwrap_or("");
                        let spec = app.model.active_sort();
                        let col_active = match (col, spec.key) {
                            (1, SortKey::Name) => true,
                            (2, SortKey::Artist) => true,
                            (3, SortKey::Time) if matches!(app.model.active_view, ActiveView::History | ActiveView::Settings) => true,
                            (3, SortKey::Album) => true,
                            (4, SortKey::Duration) => true,
                            (4, SortKey::Time) if matches!(app.model.active_view, ActiveView::Radio | ActiveView::Search) => true,
                            (0, SortKey::Time) if app.model.active_view == ActiveView::Playlist => true,
                            (5, SortKey::Status) => true,
                            _ => false,
                        };
                        let label = if col_active {
                            format!("{base}{}", if spec.asc { " ▲" } else { " ▼" })
                        } else {
                            base.to_string()
                        };
                        SetBkMode(cd.hdc, TRANSPARENT);
                        SetTextColor(cd.hdc, if col_active { p.sel_text } else { p.dim });
                        let old_f = SelectObject(cd.hdc, app.theme.font_bold);
                        let mut wt = wide(&label);
                        let mut tr = cd.rc;
                        tr.left += 8;
                        tr.right -= 4;
                        let wt_len = wt.len().saturating_sub(1);
                        let _ = DrawTextW(cd.hdc, &mut wt[..wt_len], &mut tr, DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS);
                        SelectObject(cd.hdc, old_f);
                        return LRESULT(CDRF_SKIPDEFAULT as isize);
                    }
                    _ => {}
                }
            }
            if hdr.idFrom == ID_LV_MAIN as usize {
                match hdr.code {
                    LVN_GETDISPINFOW => {
                        let di = &mut *(lp.0 as *mut NMLVDISPINFOW);
                        let row = di.item.iItem as usize;
                        let col = di.item.iSubItem;
                        let cell_text = get_virtual_cell_text(app, row, col);
                        app.lv_text_buf.clear();
                        app.lv_text_buf.extend(cell_text.encode_utf16());
                        app.lv_text_buf.push(0);
                        di.item.pszText = windows::core::PWSTR(app.lv_text_buf.as_mut_ptr());
                        return LRESULT(0);
                    }
                    NM_CUSTOMDRAW => {
                        let cd = &mut *(lp.0 as *mut NMLVCUSTOMDRAW);
                        let p = app.theme.pal;
                        const SUBITEM_STAGE: NMCUSTOMDRAW_DRAW_STAGE =
                            NMCUSTOMDRAW_DRAW_STAGE(CDDS_ITEMPREPAINT.0 | CDDS_SUBITEM.0);
                        match cd.nmcd.dwDrawStage {
                            CDDS_PREPAINT => return LRESULT(CDRF_NOTIFYITEMDRAW as isize),
                            CDDS_ITEMPREPAINT => return LRESULT(CDRF_NOTIFYSUBITEMDRAW as isize),
                            SUBITEM_STAGE => {
                                let row = cd.nmcd.dwItemSpec;
                                let sub = cd.iSubItem;
                                let row_hash = get_row_hash(app, row);
                                let is_playing = app
                                    .model
                                    .current_track
                                    .as_ref()
                                    .map(|t| !row_hash.is_empty() && t.hash.eq_ignore_ascii_case(row_hash))
                                    .unwrap_or(false);
                                let is_flash = !app.model.locate_flash_hash.is_empty()
                                    && unix_millis() < app.model.locate_flash_until_ms
                                    && !row_hash.is_empty()
                                    && app.model.locate_flash_hash.eq_ignore_ascii_case(row_hash);
                                if is_flash {
                                    cd.clrTextBk = p.primary_end;
                                    cd.clrText = COLORREF(0x00FFFFFF);
                                    SelectObject(cd.nmcd.hdc, app.theme.font_bold);
                                    return LRESULT(CDRF_NEWFONT as isize);
                                }
                                if is_playing {
                                    cd.clrTextBk = p.sel_bg;
                                    cd.clrText = if sub == 5 && app.model.active_view != ActiveView::Settings && app.model.is_hash_cached(row_hash) {
                                        p.green
                                    } else {
                                        p.sel_text
                                    };
                                    SelectObject(cd.nmcd.hdc, if sub <= 1 { app.theme.font_bold } else { app.theme.font_normal });
                                    return LRESULT(CDRF_NEWFONT as isize);
                                }
                                cd.clrTextBk = if row % 2 == 0 { p.bg } else { p.bg_alt_row };
                                cd.clrText = match sub {
                                    1 => p.text,
                                    5 => {
                                        if app.model.active_view == ActiveView::Settings {
                                            p.sel_text
                                        } else if app.model.is_hash_cached(row_hash) {
                                            p.green
                                        } else {
                                            p.dim
                                        }
                                    }
                                    _ => p.dim,
                                };
                                SelectObject(cd.nmcd.hdc, app.theme.font_normal);
                                return LRESULT(CDRF_NEWFONT as isize);
                            }
                            _ => {}
                        }
                    }
                    LVN_COLUMNCLICK => {
                        let nm = &*(lp.0 as *const NMLISTVIEW);
                        let key = match nm.iSubItem {
                            0 => {
                                if app.model.active_view == ActiveView::Playlist {
                                    SortKey::Time
                                } else {
                                    SortKey::Default
                                }
                            }
                            1 => SortKey::Name,
                            2 => SortKey::Artist,
                            3 => {
                                if matches!(app.model.active_view, ActiveView::History | ActiveView::Settings) {
                                    SortKey::Time
                                } else {
                                    SortKey::Album
                                }
                            }
                            4 => {
                                if matches!(app.model.active_view, ActiveView::Radio | ActiveView::Search) {
                                    SortKey::Time
                                } else {
                                    SortKey::Duration
                                }
                            }
                            5 => SortKey::Status,
                            _ => SortKey::Default,
                        };
                        app.apply_sort_key(key);
                    }
                    NM_DBLCLK => {
                        if let Some(row) = listview_selected_index(app.ctrl.lv_main) {
                            app.play_from_current_view_row(row);
                        }
                    }
                    NM_RCLICK => {
                        if let Some(row) = listview_selected_index(app.ctrl.lv_main) {
                            app.show_row_context_menu(row);
                        }
                    }
                    _ => {}
                }
            }
            LRESULT(0)
        }
        WM_COMMAND => {
            let id = (wp.0 & 0xFFFF) as i32;
            let code = ((wp.0 >> 16) & 0xFFFF) as u32;

            // 托盘菜单命令 & 快捷操作
            match id as usize {
                CTX_PLAY => {
                    if let Some(row) = listview_selected_index(app.ctrl.lv_main) {
                        app.play_from_current_view_row(row);
                    }
                    return LRESULT(0);
                }
                TRAY_CMD_SHOW => {
                    app.restore_from_tray();
                    return LRESULT(0);
                }
                TRAY_CMD_PLAY_PAUSE => {
                    app.toggle_play_pause();
                    return LRESULT(0);
                }
                TRAY_CMD_PREV => {
                    app.play_prev();
                    return LRESULT(0);
                }
                TRAY_CMD_NEXT => {
                    app.play_next(false);
                    return LRESULT(0);
                }
                TRAY_CMD_VOL_UP => {
                    let cur = (app.model.volume * 100.0).round() as i32;
                    app.set_volume_pct(cur + 10, true);
                    return LRESULT(0);
                }
                TRAY_CMD_VOL_DOWN => {
                    let cur = (app.model.volume * 100.0).round() as i32;
                    app.set_volume_pct(cur - 10, true);
                    return LRESULT(0);
                }
                TRAY_CMD_MODE => {
                    let _ = PostMessageW(hwnd, WM_COMMAND, WPARAM(ID_BTN_MODE as usize), LPARAM(0));
                    return LRESULT(0);
                }
                TRAY_CMD_FOCUS_SEARCH => {
                    // Ctrl+F：聚焦当前视图搜索/筛选框
                    let target = match app.model.active_view {
                        ActiveView::Playlist => app.ctrl.ed_pl_filter,
                        ActiveView::History => app.ctrl.ed_hist_filter,
                        ActiveView::Search => app.ctrl.ed_search,
                        ActiveView::Settings => app.ctrl.ed_cache_filter,
                        ActiveView::Radio => {
                            app.switch_view(ActiveView::Search);
                            app.ctrl.ed_search
                        }
                    };
                    let _ = SetFocus(target);
                    return LRESULT(0);
                }
                TRAY_CMD_EXIT => {
                    app.force_exit = true;
                    app.send_cmd(&IpcCmd::ExitApp);
                    let _ = DestroyWindow(hwnd);
                    return LRESULT(0);
                }
                _ => {}
            }

            if id == ID_LB_PLAYLISTS && code == LBN_SELCHANGE {
                let sel = SendMessageW(app.ctrl.lb_playlists, LB_GETCURSEL, WPARAM(0), LPARAM(0)).0;
                if sel >= 0 {
                    if let Some(pl) = app.model.playlists.get(sel as usize).cloned() {
                        app.open_playlist(pl, false);
                    }
                }
                return LRESULT(0);
            }
            if id == ID_LB_LYRICS && code == LBN_DBLCLK {
                let sel = SendMessageW(app.ctrl.lb_lyrics, LB_GETCURSEL, WPARAM(0), LPARAM(0)).0;
                if sel >= 0 {
                    if let Some(line) = app.model.lyrics_lines.get(sel as usize) {
                        let target = line.sec;
                        app.model.last_pos_sec = target;
                        app.send_cmd(&IpcCmd::SeekSecs(target));
                        app.sync_lyrics_scroll(target);
                        app.refresh_now_bar();
                    }
                }
                return LRESULT(0);
            }
            if id == ID_ED_CACHE_FILTER && code == EN_CHANGE {
                app.model.cached_filter = get_text(app.ctrl.ed_cache_filter);
                app.model.rebuild_cached_filter();
                set_listview_count(app.ctrl.lv_main, app.model.cached_filtered.len());
                return LRESULT(0);
            }
            if id == ID_ED_PL_FILTER && code == EN_CHANGE {
                app.model.pl_filter = get_text(app.ctrl.ed_pl_filter);
                app.model.rebuild_playlist_filter();
                set_listview_count(app.ctrl.lv_main, app.model.current_pl_filtered.len());
                let total = app.model.current_pl_total.max(app.model.current_pl_tracks.len());
                let meta = if app.model.pl_filter.trim().is_empty() {
                    let cached_n = app.model.current_pl_tracks.iter().filter(|t| app.model.is_hash_cached(&t.hash)).count();
                    format!("已加载 {}/{total} 首 · 已缓存 {cached_n} 首", app.model.current_pl_tracks.len())
                } else {
                    format!("筛选命中 {} 首 · 共 {}/{total} 首", app.model.current_pl_filtered.len(), app.model.current_pl_tracks.len())
                };
                set_text(app.ctrl.lbl_pl_meta, &meta);
                return LRESULT(0);
            }
            if id == ID_ED_HIST_FILTER && code == EN_CHANGE {
                app.model.history_filter = get_text(app.ctrl.ed_hist_filter);
                app.model.rebuild_history_filter();
                set_listview_count(app.ctrl.lv_main, app.model.history_filtered.len());
                let title = if app.model.history_filter.trim().is_empty() {
                    format!("最近播放（共 {} 首，最多保留 100 首）", app.model.history_items.len())
                } else {
                    format!("最近播放（筛选命中 {} / {} 首）", app.model.history_filtered.len(), app.model.history_items.len())
                };
                set_text(app.ctrl.lbl_hist_title, &title);
                return LRESULT(0);
            }

            // 频道切换芯片 1020..1025
            if (ID_RADIO_CH_BASE..ID_RADIO_CH_BASE + 6).contains(&id) {
                let ch = RADIO_CHANNELS[(id - ID_RADIO_CH_BASE) as usize].0;
                app.model.radio_channel = ch.into();
                app.show_toast(format!("切换红心 Radio：{}", channel_label(ch)));
                app.send_cmd(&IpcCmd::SetRadioChannel {
                    channel: ch.into(),
                    auto_play: true,
                });
                app.refresh_active_view_data();
                return LRESULT(0);
            }
            // 5 套渐变配色主题一键切换 1090..1094
            if (ID_THEME_BTN_BASE..ID_THEME_BTN_BASE + 5).contains(&id) {
                let pal = PALETTES[(id - ID_THEME_BTN_BASE) as usize];
                app.apply_theme_id(pal.id);
                return LRESULT(0);
            }

            match id {
                ID_BTN_LOGIN => {
                    let prev_uid = app.model.store.active_account_id();
                    if show_login_dialog(hwnd, Arc::clone(&app.model.api), app.theme.pal) {
                        let new_uid = app.model.store.active_account_id();
                        let switched = prev_uid != 0 && new_uid != 0 && new_uid != prev_uid;
                        app.send_cmd(&IpcCmd::ReloadState { account_changed: true });
                        if switched {
                            app.reload_account_context();
                            app.show_toast("已切换账号，正在同步该账号歌单（相同歌曲音频缓存自动共享）");
                        } else {
                            app.show_toast("登录成功，正在同步歌单与 VIP...");
                            app.refresh_sidebar();
                        }
                        app.refresh_playlists_bg(true);
                        if app.model.store.state_snapshot().settings.auto_claim_vip {
                            app.send_cmd(&IpcCmd::ClaimDailyVip { force: false });
                        }
                    }
                }
                ID_BTN_CLAIM_VIP | ID_BTN_VIP_NOW => {
                    app.model.set_toast("正在请求酷狗概念版每日 VIP...");
                    app.send_cmd(&IpcCmd::ClaimDailyVip { force: true });
                }
                ID_BTN_VIP_REFRESH => {
                    app.send_cmd(&IpcCmd::RefreshVip);
                }
                ID_BTN_LOGOUT => {
                    app.model.store.clear_auth();
                    app.model.api.clear_runtime_cache();
                    app.send_cmd(&IpcCmd::ReloadState { account_changed: true });
                    app.show_toast("已退出登录（本地歌单、历史与音频缓存已保留）");
                    app.refresh_sidebar();
                    app.refresh_active_view_data();
                }
                ID_NAV_RADIO => app.switch_view(ActiveView::Radio),
                ID_NAV_HISTORY => app.switch_view(ActiveView::History),
                ID_NAV_SEARCH => app.switch_view(ActiveView::Search),
                ID_NAV_SETTINGS => app.switch_view(ActiveView::Settings),
                ID_BTN_REFRESH_PL => {
                    app.model.set_toast("正在刷新歌单...");
                    app.refresh_playlists_bg(true);
                }
                ID_CHK_RADIO_CACHE => {
                    let on = is_checked(app.ctrl.chk_radio_cache);
                    app.model.store.toggle_playlist_auto_cache("radio:heart", Some(on));
                    app.send_cmd(&IpcCmd::ReloadState { account_changed: false });
                    app.model.set_toast(if on { "已开启红心 Radio 自动缓存" } else { "已关闭红心 Radio 自动缓存" });
                }
                ID_BTN_RADIO_PLAY => app.start_or_toggle_radio(),
                ID_BTN_RADIO_LIKE | ID_BTN_BAR_LIKE => {
                    if let Some(t) = app.model.current_track.clone() {
                        if app.model.is_track_liked(&t.hash) {
                            app.show_toast(format!("「{}」已在「我喜欢」中 ♥", t.name));
                        } else {
                            app.like_track(t, app.model.source_type == "radio");
                        }
                    }
                }
                ID_BTN_RADIO_DISLIKE => app.dislike_radio_current(),
                ID_BTN_RADIO_NEXT => {
                    if app.model.source_type == "radio" { app.play_next(false); } else { app.start_or_toggle_radio(); }
                }
                ID_BTN_RADIO_RELOAD => {
                    app.model.set_toast("正在刷新红心 Radio 推荐...");
                    app.send_cmd(&IpcCmd::PullRadio {
                        action: "login".into(),
                        replace: true,
                        auto_play: false,
                    });
                }
                ID_CHK_PL_CACHE => {
                    if let Some(ref pl) = app.model.current_playlist {
                        let on = is_checked(app.ctrl.chk_pl_cache);
                        app.model.store.toggle_playlist_auto_cache(&pl.key, Some(on));
                        app.send_cmd(&IpcCmd::ReloadState { account_changed: false });
                        app.model.set_toast(if on { "已开启该歌单播放时自动缓存" } else { "已关闭该歌单自动缓存" });
                        app.refresh_sidebar();
                    }
                }
                ID_BTN_PL_PLAYALL => {
                    if !app.model.current_pl_tracks.is_empty() {
                        app.play_from_current_view_row(0);
                    }
                }
                ID_BTN_PL_REFRESH => {
                    if let Some(pl) = app.model.current_playlist.clone() {
                        app.open_playlist(pl, true);
                    }
                }
                ID_BTN_PL_MORE => {
                    if let Some(pl) = app.model.current_playlist.clone() {
                        app.fetch_playlist_page(pl, app.model.current_pl_pages + 1, true);
                    }
                }
                ID_BTN_PL_ALL => app.load_all_playlist_pages(),
                ID_BTN_HIST_PLAYALL => {
                    if !app.model.history_items.is_empty() {
                        app.play_from_current_view_row(0);
                    }
                }
                ID_BTN_HIST_CLEAR => {
                    if !app.model.history_items.is_empty()
                        && confirm_dialog(hwnd, "清空播放历史", "确定要清空当前账号的全部播放历史记录吗？\n（不会删除已缓存的本地音频文件）")
                    {
                        app.send_cmd(&IpcCmd::ClearHistory);
                        app.model.set_toast("已清空播放历史");
                    }
                }
                ID_BTN_SEARCH_GO => {
                    let kw = get_text(app.ctrl.ed_search);
                    let trimmed = kw.trim().to_string();
                    if !trimmed.is_empty() {
                        app.model.set_toast(format!("正在搜索「{trimmed}」..."));
                        let api = Arc::clone(&app.model.api);
                        let evs = Arc::clone(&app.model.events);
                        let h = hwnd.0 as usize;
                        std::thread::spawn(move || {
                            let res = api.search_songs(&trimmed, 1, 50);
                            post_ui_event(h, &evs, UiEvent::SearchDone { keyword: trimmed, res });
                        });
                    }
                }
                ID_BTN_CACHE_UNIT => {
                    let raw = get_text(app.ctrl.ed_max_cache);
                    let cur_val = raw.trim().parse::<f64>().ok();
                    app.model.cache_unit_gb = !app.model.cache_unit_gb;
                    set_text(app.ctrl.btn_cache_unit, if app.model.cache_unit_gb { "GB ⇄" } else { "MB ⇄" });
                    if let Some(v) = cur_val {
                        let converted = if app.model.cache_unit_gb {
                            trim_float_str(v / 1024.0)
                        } else {
                            ((v * 1024.0).round() as u64).to_string()
                        };
                        set_text(app.ctrl.ed_max_cache, &converted);
                    }
                    let _ = InvalidateRect(app.ctrl.btn_cache_unit, None, false);
                }
                ID_BTN_SAVE_CACHE => {
                    if let Ok(val) = get_text(app.ctrl.ed_max_cache).trim().parse::<f64>() {
                        if val.is_finite() && val > 0.0 {
                            let mb = if app.model.cache_unit_gb {
                                (val * 1024.0).round() as u64
                            } else {
                                val.round() as u64
                            };
                            if mb >= 20 {
                                app.model.store.update_state(|s| s.settings.max_cache_mb = mb);
                                app.send_cmd(&IpcCmd::EnforceCacheLimit);
                                app.show_toast(format!(
                                    "全局共用最大缓存上限已更新为 {}",
                                    fmt_cache_limit_label(mb)
                                ));
                            } else {
                                app.show_toast("最大缓存上限不能低于 20 MB");
                            }
                        } else {
                            app.show_toast("请输入有效的正数缓存上限");
                        }
                    } else {
                        app.show_toast("请输入有效数字，例如 2 (GB) 或 500 (MB)");
                    }
                }
                ID_BTN_PRESET_100 | ID_BTN_PRESET_500 | ID_BTN_PRESET_1G | ID_BTN_PRESET_20G => {
                    let (mb, use_gb) = match id {
                        ID_BTN_PRESET_100 => (100u64, false),
                        ID_BTN_PRESET_500 => (500u64, false),
                        ID_BTN_PRESET_1G => (2048u64, true),
                        _ => (20480u64, true),
                    };
                    app.model.cache_unit_gb = use_gb;
                    app.model.store.update_state(|s| s.settings.max_cache_mb = mb);
                    app.send_cmd(&IpcCmd::EnforceCacheLimit);
                    app.show_toast(format!("全局共用缓存上限已设为 {}", fmt_cache_limit_label(mb)));
                }
                ID_BTN_Q_128 | ID_BTN_Q_320 => {
                    let q = if id == ID_BTN_Q_320 { "320" } else { "128" };
                    app.model.store.update_state(|s| s.settings.quality = q.into());
                    app.send_cmd(&IpcCmd::ReloadState { account_changed: false });
                    app.show_toast(format!("播放音质已切换为 {q}kbps"));
                    let _ = InvalidateRect(app.ctrl.btn_q_128, None, false);
                    let _ = InvalidateRect(app.ctrl.btn_q_320, None, false);
                }
                ID_BTN_SORT_DEFAULT => app.apply_sort_key(SortKey::Default),
                ID_BTN_SORT_TIME => app.apply_sort_key(SortKey::Time),
                ID_BTN_SORT_NAME => app.apply_sort_key(SortKey::Name),
                ID_BTN_SORT_ARTIST => app.apply_sort_key(SortKey::Artist),
                ID_BTN_SORT_DUR => app.apply_sort_key(SortKey::Duration),
                ID_BTN_OPEN_CACHE_DIR => {
                    let dir = app.model.cache_dir();
                    open_folder_in_explorer(&dir);
                }
                ID_BTN_CLEAR_CACHE => {
                    let bytes = app.model.cache_total_bytes;
                    let cnt = app.model.cache_count;
                    if cnt == 0 {
                        app.show_toast("当前没有可清空的本地缓存");
                    } else if confirm_dialog(
                        hwnd,
                        "清空全部本地缓存",
                        &format!("确定要删除全部 {cnt} 首本地缓存音频（共 {}）及歌词缓存吗？\n正在播放的当前歌曲文件将被安全保留。", fmt_bytes(bytes)),
                    ) {
                        app.send_cmd(&IpcCmd::ClearAllCache);
                    }
                }
                ID_CHK_AUTO_RESUME => {
                    let v = is_checked(app.ctrl.chk_auto_resume);
                    app.model.store.update_state(|s| s.settings.auto_resume = v);
                    app.send_cmd(&IpcCmd::ReloadState { account_changed: false });
                }
                ID_CHK_AUTO_VIP => {
                    let v = is_checked(app.ctrl.chk_auto_vip);
                    app.model.store.update_state(|s| s.settings.auto_claim_vip = v);
                    app.send_cmd(&IpcCmd::ReloadState { account_changed: false });
                }
                ID_CHK_AUTO_UPGRADE => {
                    let v = is_checked(app.ctrl.chk_auto_upgrade);
                    app.model.store.update_state(|s| s.settings.auto_upgrade_vip = v);
                    app.send_cmd(&IpcCmd::ReloadState { account_changed: false });
                }
                ID_CHK_TRAY_MIN => {
                    let v = is_checked(app.ctrl.chk_tray_min);
                    app.model.store.update_state(|s| s.settings.minimize_to_tray = v);
                    app.send_cmd(&IpcCmd::ReloadState { account_changed: false });
                }
                ID_CHK_PRECACHE_NEXT => {
                    let v = is_checked(app.ctrl.chk_precache_next);
                    app.model.store.update_state(|s| s.settings.precache_next = v);
                    app.send_cmd(&IpcCmd::ReloadState { account_changed: false });
                    app.model.set_toast(if v {
                        "已开启智能预缓存下一首（稳定播放 20 秒后静默预取）"
                    } else {
                        "已关闭全局预缓存下一首"
                    });
                }
                ID_BTN_TOGGLE_LOGS => {
                    app.model.logs_visible = !app.model.logs_visible;
                    set_text(app.ctrl.btn_toggle_logs, if app.model.logs_visible { "缓存列表" } else { "运行日志" });
                    app.do_layout();
                    app.refresh_active_view_data();
                }
                ID_BTN_CLEAR_LOGS => {
                    app.model.store.clear_logs();
                    if app.model.logs_visible {
                        set_text(app.ctrl.ed_logs, "日志已清空");
                    }
                    app.model.set_toast("运行日志已清空");
                }
                ID_BTN_PLAYPAUSE => app.toggle_play_pause(),
                ID_BTN_PREV => app.play_prev(),
                ID_BTN_NEXT => app.play_next(false),
                ID_BTN_MODE => {
                    app.send_cmd(&IpcCmd::CyclePlayMode);
                }
                ID_BTN_LYRICS => {
                    app.model.lyrics_open = !app.model.lyrics_open;
                    if app.model.lyrics_open {
                        if let Some(t) = app.model.current_track.clone() {
                            app.model.fetch_lyrics_bg(hwnd, t);
                        }
                        app.refresh_lyrics_listbox();
                        app.sync_lyrics_scroll(app.model.last_pos_sec);
                    }
                    app.do_layout();
                }
                ID_BTN_LOCATE => app.locate_current_track(),
                ID_BTN_MUTE => app.toggle_mute(true),
                ID_TOAST_BANNER => {
                    app.model.toast_text.clear();
                    app.model.toast_expire_ms = 0;
                    app.sync_toast_ctrl();
                }
                _ => {}
            }
            app.sync_toast_ctrl();
            LRESULT(0)
        }
        WM_TIMER => {
            if wp.0 == TIMER_UI_HOUSEKEEPING {
                if app.restore_cloaked && !IsIconic(hwnd).as_bool() {
                    app.finish_cloaked_restore();
                }
                let now = unix_millis();
                if !app.model.startup_trimmed && now.saturating_sub(app.model.started_at_ms) >= 4000 {
                    app.model.startup_trimmed = true;
                    trim_process_memory();
                }
                if !app.model.locate_flash_hash.is_empty() && now >= app.model.locate_flash_until_ms {
                    app.model.locate_flash_hash.clear();
                    let _ = InvalidateRect(app.ctrl.lv_main, None, false);
                }
                if !app.model.toast_text.is_empty() && now >= app.model.toast_expire_ms {
                    app.model.toast_text.clear();
                    app.sync_toast_ctrl();
                }
            }
            LRESULT(0)
        }
        WM_APP_UI_EVENT => {
            app.handle_ui_events();
            LRESULT(0)
        }
        WM_APP_IPC_EVENT => {
            app.handle_ipc_events();
            LRESULT(0)
        }
        WM_CLOSE => {
            app.toast.hide();
            if !app.force_exit && app.model.store.state_snapshot().settings.minimize_to_tray {
                // 方案三：关闭到托盘直接退出 UI 进程释放 100% 界面与输入法内存，后台播放内核无缝持续运行
                let _ = DestroyWindow(hwnd);
                return LRESULT(0);
            }
            app.send_cmd(&IpcCmd::ExitApp);
            let _ = DestroyWindow(hwnd);
            LRESULT(0)
        }
        WM_DESTROY => {
            app.toast.hide();
            let _ = KillTimer(hwnd, TIMER_UI_HOUSEKEEPING);
            app.ipc = None;
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            drop(Box::from_raw(ptr));
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

fn trim_float_str(v: f64) -> String {
    let s = format!("{v:.2}");
    s.trim_end_matches('0').trim_end_matches('.').to_string()
}

fn fmt_cache_limit_input(mb: u64, unit_gb: bool) -> String {
    if unit_gb {
        trim_float_str(mb as f64 / 1024.0)
    } else {
        mb.to_string()
    }
}

fn fmt_cache_limit_label(mb: u64) -> String {
    if mb >= 1024 {
        let gb_str = trim_float_str(mb as f64 / 1024.0);
        if mb % 1024 == 0 {
            format!("{gb_str} GB")
        } else {
            format!("{gb_str} GB ({mb} MB)")
        }
    } else {
        format!("{mb} MB")
    }
}

fn get_row_hash(app: &MainWnd, row: usize) -> &str {
    match app.model.active_view {
        ActiveView::Radio => app
            .model
            .radio_filtered
            .get(row)
            .and_then(|&i| app.model.radio_queue.get(i))
            .map(|t| t.hash.as_str())
            .unwrap_or(""),
        ActiveView::Playlist => app
            .model
            .current_pl_filtered
            .get(row)
            .and_then(|&i| app.model.current_pl_tracks.get(i))
            .map(|t| t.hash.as_str())
            .unwrap_or(""),
        ActiveView::History => app
            .model
            .history_filtered
            .get(row)
            .and_then(|&i| app.model.history_items.get(i))
            .map(|t| t.hash.as_str())
            .unwrap_or(""),
        ActiveView::Search => app
            .model
            .search_filtered
            .get(row)
            .and_then(|&i| app.model.search_tracks.get(i))
            .map(|t| t.hash.as_str())
            .unwrap_or(""),
        ActiveView::Settings => app
            .model
            .cached_filtered
            .get(row)
            .and_then(|&i| app.model.cached_entries_view.get(i))
            .map(|e| e.hash.as_str())
            .unwrap_or(""),
    }
}

fn get_virtual_cell_text(app: &MainWnd, row: usize, col: i32) -> String {
    let active_hash = app.model.current_track.as_ref().map(|t| t.hash.as_str()).unwrap_or("");
    let idx_cell = |h: &str| {
        if !active_hash.is_empty() && active_hash.eq_ignore_ascii_case(h) {
            "▶".to_string()
        } else {
            (row + 1).to_string()
        }
    };
    let status_cell = |h: &str| {
        if app.model.is_hash_cached(h) {
            "已缓存".to_string()
        } else {
            "在线".to_string()
        }
    };

    match app.model.active_view {
        ActiveView::Radio => {
            let Some(t) = app.model.radio_filtered.get(row).and_then(|&i| app.model.radio_queue.get(i)) else {
                return String::new();
            };
            match col {
                0 => idx_cell(&t.hash),
                1 => t.name.clone(),
                2 => t.artist.clone(),
                3 => t.album.clone(),
                4 => fmt_time(t.duration),
                5 => status_cell(&t.hash),
                _ => String::new(),
            }
        }
        ActiveView::Playlist => {
            let Some(t) = app.model.current_pl_filtered.get(row).and_then(|&i| app.model.current_pl_tracks.get(i)) else {
                return String::new();
            };
            match col {
                0 => idx_cell(&t.hash),
                1 => t.name.clone(),
                2 => t.artist.clone(),
                3 => t.album.clone(),
                4 => fmt_time(t.duration),
                5 => status_cell(&t.hash),
                _ => String::new(),
            }
        }
        ActiveView::History => {
            let Some(h) = app.model.history_filtered.get(row).and_then(|&i| app.model.history_items.get(i)) else {
                return String::new();
            };
            match col {
                0 => idx_cell(&h.hash),
                1 => h.name.clone(),
                2 => h.artist.clone(),
                3 => format!("{} · {}", h.source_name, fmt_relative_time(h.played_at)),
                4 => fmt_time(h.duration),
                5 => status_cell(&h.hash),
                _ => String::new(),
            }
        }
        ActiveView::Search => {
            let Some(t) = app.model.search_filtered.get(row).and_then(|&i| app.model.search_tracks.get(i)) else {
                return String::new();
            };
            match col {
                0 => idx_cell(&t.hash),
                1 => t.name.clone(),
                2 => t.artist.clone(),
                3 => t.album.clone(),
                4 => fmt_time(t.duration),
                5 => status_cell(&t.hash),
                _ => String::new(),
            }
        }
        ActiveView::Settings => {
            let Some(e) = app
                .model
                .cached_filtered
                .get(row)
                .and_then(|&i| app.model.cached_entries_view.get(i))
            else {
                return String::new();
            };
            match col {
                0 => idx_cell(&e.hash),
                1 => e.filename.clone(),
                2 => e.artist.clone(),
                3 => {
                    let rt = fmt_relative_time(e.last_accessed.max(e.created_at));
                    if rt.is_empty() {
                        format!("{}kbps · 命中 {} 次", e.quality, e.hits)
                    } else {
                        format!("{}kbps · {rt} · 命中{}次", e.quality, e.hits)
                    }
                }
                4 => fmt_time(e.duration),
                5 => fmt_bytes(e.size),
                _ => String::new(),
            }
        }
    }
}
