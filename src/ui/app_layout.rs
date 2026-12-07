use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::HFONT;
use windows::Win32::UI::Controls::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::ui::app_state::ActiveView;
use crate::ui::controls::*;
use crate::ui::theme::*;

const SS_RIGHT_ST: u32 = 0x0000_0002;
const SS_ENDELLIPSIS_ST: u32 = 0x0000_4000;

// ===== 控件 ID 常量 =====
pub const ID_BTN_LOGIN: i32 = 1001;
pub const ID_BTN_CLAIM_VIP: i32 = 1002;
pub const ID_BTN_LOGOUT: i32 = 1003;
pub const ID_NAV_RADIO: i32 = 1010;
pub const ID_NAV_HISTORY: i32 = 1011;
pub const ID_NAV_SEARCH: i32 = 1012;
pub const ID_NAV_SETTINGS: i32 = 1013;
pub const ID_BTN_REFRESH_PL: i32 = 1014;
pub const ID_LB_PLAYLISTS: i32 = 1015;

// 红心 Radio
pub const ID_RADIO_CH_BASE: i32 = 1020; // 1020..1025 (6 channels)
pub const ID_CHK_RADIO_CACHE: i32 = 1028;
pub const ID_BTN_RADIO_PLAY: i32 = 1030;
pub const ID_BTN_RADIO_LIKE: i32 = 1031;
pub const ID_BTN_RADIO_DISLIKE: i32 = 1032;
pub const ID_BTN_RADIO_NEXT: i32 = 1033;
pub const ID_BTN_RADIO_RELOAD: i32 = 1034;

// 歌单详情
pub const ID_CHK_PL_CACHE: i32 = 1040;
pub const ID_BTN_PL_PLAYALL: i32 = 1041;
pub const ID_BTN_PL_REFRESH: i32 = 1042;
pub const ID_BTN_PL_MORE: i32 = 1043;
pub const ID_BTN_PL_ALL: i32 = 1044;
pub const ID_ED_PL_FILTER: i32 = 1045;

// 最近播放
pub const ID_BTN_HIST_PLAYALL: i32 = 1050;
pub const ID_BTN_HIST_CLEAR: i32 = 1051;
pub const ID_ED_HIST_FILTER: i32 = 1052;

// 搜索
pub const ID_ED_SEARCH: i32 = 1060;
pub const ID_BTN_SEARCH_GO: i32 = 1061;

// 缓存与设置
pub const ID_ED_MAX_CACHE: i32 = 1070;
pub const ID_BTN_SAVE_CACHE: i32 = 1071;
pub const ID_BTN_PRESET_100: i32 = 1072;
pub const ID_BTN_PRESET_500: i32 = 1073;
pub const ID_BTN_PRESET_1G: i32 = 1074;
pub const ID_BTN_PRESET_20G: i32 = 1075;
pub const ID_BTN_CLEAR_CACHE: i32 = 1076;
pub const ID_BTN_Q_128: i32 = 1077;
pub const ID_CHK_AUTO_RESUME: i32 = 1078;
pub const ID_CHK_AUTO_VIP: i32 = 1079;
pub const ID_CHK_AUTO_UPGRADE: i32 = 1080;
pub const ID_CHK_TRAY_MIN: i32 = 1081;
pub const ID_BTN_VIP_NOW: i32 = 1082;
pub const ID_BTN_VIP_REFRESH: i32 = 1083;
pub const ID_BTN_TOGGLE_LOGS: i32 = 1084;
pub const ID_BTN_CLEAR_LOGS: i32 = 1085;
pub const ID_ED_LOGS: i32 = 1086;
pub const ID_ED_CACHE_FILTER: i32 = 1087;
pub const ID_BTN_CACHE_UNIT: i32 = 1088;
pub const ID_BTN_Q_320: i32 = 1089;
pub const ID_THEME_BTN_BASE: i32 = 1090; // 1090..1094 (5 gradient presets)
pub const ID_BTN_OPEN_CACHE_DIR: i32 = 1095;
pub const ID_CHK_PRECACHE_NEXT: i32 = 1096;

// 主虚拟列表、排序条 & 歌词抽屉
pub const ID_LV_MAIN: i32 = 1100;
pub const ID_LB_LYRICS: i32 = 1101;
pub const ID_BTN_SORT_DEFAULT: i32 = 1110;
pub const ID_BTN_SORT_TIME: i32 = 1111;
pub const ID_BTN_SORT_NAME: i32 = 1112;
pub const ID_BTN_SORT_ARTIST: i32 = 1113;
pub const ID_BTN_SORT_DUR: i32 = 1114;

// 底部播放栏、悬浮提示条 & 右下角瞄准定位按钮
pub const ID_BTN_MODE: i32 = 1200;
pub const ID_BTN_PREV: i32 = 1201;
pub const ID_BTN_PLAYPAUSE: i32 = 1202;
pub const ID_BTN_NEXT: i32 = 1203;
pub const ID_BTN_BAR_LIKE: i32 = 1204;
pub const ID_BTN_LYRICS: i32 = 1205;
pub const ID_BTN_LOCATE: i32 = 1206;
pub const ID_TOAST_BANNER: i32 = 1207;
pub const ID_BTN_MUTE: i32 = 1208;

// 列表右键菜单
pub const CTX_PLAY: usize = 3001;
pub const CTX_LIKE: usize = 3002;
pub const CTX_CACHE: usize = 3003;
pub const CTX_DEL_HIST: usize = 3004;
pub const CTX_DEL_CACHE: usize = 3005;
pub const CTX_OPEN_DIR: usize = 3006;
pub const CTX_CLEAR_PL_CACHE: usize = 3007;

pub const RADIO_CHANNELS: [(&str, &str); 6] = [
    ("normal", "红心发现"),
    ("heart", "专属红心"),
    ("small", "小众宝藏"),
    ("peak", "30s副歌"),
    ("radio", "风格电台"),
    ("daily", "每日推荐"),
];

pub struct UiControls {
    // 左侧边栏
    pub lbl_brand: HWND,
    pub lbl_user: HWND,
    pub lbl_vip: HWND,
    pub btn_login: HWND,
    pub btn_claim_vip: HWND,
    pub btn_logout: HWND,
    pub nav_radio: HWND,
    pub nav_history: HWND,
    pub nav_search: HWND,
    pub nav_settings: HWND,
    pub lbl_pl_hdr: HWND,
    pub btn_refresh_pl: HWND,
    pub lb_playlists: HWND,

    // 红心 Radio 顶部区域
    pub radio_chips: [HWND; 6],
    pub chk_radio_cache: HWND,
    pub lbl_radio_title: HWND,
    pub lbl_radio_sub: HWND,
    pub btn_radio_play: HWND,
    pub btn_radio_like: HWND,
    pub btn_radio_dislike: HWND,
    pub btn_radio_next: HWND,
    pub btn_radio_reload: HWND,

    // 歌单顶部区域
    pub lbl_pl_title: HWND,
    pub lbl_pl_meta: HWND,
    pub chk_pl_cache: HWND,
    pub btn_pl_playall: HWND,
    pub btn_pl_refresh: HWND,
    pub btn_pl_more: HWND,
    pub btn_pl_all: HWND,
    pub ed_pl_filter: HWND,

    // 最近播放顶部区域
    pub lbl_hist_title: HWND,
    pub btn_hist_playall: HWND,
    pub btn_hist_clear: HWND,
    pub ed_hist_filter: HWND,

    // 搜索顶部区域
    pub lbl_search_title: HWND,
    pub ed_search: HWND,
    pub btn_search_go: HWND,

    // 缓存与设置区域
    pub lbl_set_summary: HWND,
    pub lbl_set_cache_lbl: HWND,
    pub ed_max_cache: HWND,
    pub btn_cache_unit: HWND,
    pub btn_save_cache: HWND,
    pub btn_p100: HWND,
    pub btn_p500: HWND,
    pub btn_p1g: HWND,
    pub btn_p20g: HWND,
    pub btn_open_cache_dir: HWND,
    pub btn_clear_cache: HWND,
    pub lbl_q_lbl: HWND,
    pub btn_q_128: HWND,
    pub btn_q_320: HWND,
    pub chk_auto_resume: HWND,
    pub chk_auto_vip: HWND,
    pub chk_auto_upgrade: HWND,
    pub chk_tray_min: HWND,
    pub chk_precache_next: HWND,
    pub btn_vip_now: HWND,
    pub btn_vip_refresh: HWND,
    pub btn_toggle_logs: HWND,
    pub btn_clear_logs: HWND,
    pub ed_logs: HWND,
    pub ed_cache_filter: HWND,
    pub lbl_theme_hdr: HWND,
    pub theme_btns: [HWND; 5],

    // 列表通用排序工具条（所有视图共用）
    pub lbl_sort: HWND,
    pub btn_sort_default: HWND,
    pub btn_sort_time: HWND,
    pub btn_sort_name: HWND,
    pub btn_sort_artist: HWND,
    pub btn_sort_dur: HWND,

    // 共用主虚拟列表、表头、行高 ImageList & 歌词抽屉
    pub lv_main: HWND,
    pub lv_header: HWND,
    pub lv_imglist: HIMAGELIST,
    pub lb_lyrics: HWND,

    // 底部播放栏
    pub btn_bar_like: HWND,
    pub btn_mode: HWND,
    pub btn_prev: HWND,
    pub btn_playpause: HWND,
    pub btn_next: HWND,
    pub lbl_time_cur: HWND,
    pub lbl_time_dur: HWND,
    pub btn_lyrics: HWND,
    pub btn_mute: HWND,

    // 右下角瞄准定位按钮
    pub btn_locate: HWND,

    // 自绘卡片、封面、头像、歌名、进度条、缓存条、悬浮提示锚点矩形
    pub rc_brand: RECT,
    pub rc_acct_card: RECT,
    pub rc_avatar: RECT,
    pub rc_radio_card: RECT,
    pub rc_radio_cover: RECT,
    pub rc_search_box: RECT,
    pub rc_max_cache_box: RECT,
    pub rc_set_card1: RECT,
    pub rc_set_card2: RECT,
    pub rc_set_card3: RECT,
    pub rc_cache_meter: RECT,
    pub rc_lyrics_panel: RECT,
    pub rc_lyrics_hdr: RECT,
    pub rc_now_cover: RECT,
    pub rc_now_title: RECT,
    pub rc_now_artist: RECT,
    pub rc_now_badge: RECT,
    pub rc_seek: RECT,
    pub rc_vol: RECT,
    pub rc_toast_anchor: RECT,
}

impl Drop for UiControls {
    fn drop(&mut self) {
        if !self.lv_imglist.is_invalid() {
            unsafe {
                let _ = ImageList_Destroy(self.lv_imglist);
            }
            self.lv_imglist = HIMAGELIST::default();
        }
    }
}

impl UiControls {
    pub fn create_all(hwnd: HWND, hinst: HINSTANCE, theme: &Theme, dpi: u32) -> Self {
        let od = WINDOW_STYLE(BS_OWNERDRAW as u32);
        let chk = WINDOW_STYLE(BS_AUTOCHECKBOX as u32);
        let ed_flat = WINDOW_STYLE(ES_AUTOHSCROLL as u32) | WS_TABSTOP;
        let fn_n = theme.font_normal;
        let fn_b = theme.font_bold;
        let fn_t = theme.font_title;
        let fn_s = theme.font_small;
        let no_ex = WINDOW_EX_STYLE(0);

        let c = |cls, txt, st, id, f| create_ctrl(hwnd, hinst, cls, txt, st, no_ex, id, f);

        let mut radio_chips = [HWND::default(); 6];
        for (i, (_, label)) in RADIO_CHANNELS.iter().enumerate() {
            radio_chips[i] = c("BUTTON", label, od, ID_RADIO_CH_BASE + i as i32, fn_s);
        }
        let mut theme_btns = [HWND::default(); 5];
        for (i, pal) in PALETTES.iter().enumerate() {
            theme_btns[i] = c("BUTTON", pal.label, od, ID_THEME_BTN_BASE + i as i32, fn_s);
        }

        let lv_main = create_ctrl(
            hwnd,
            hinst,
            "SysListView32",
            "",
            WINDOW_STYLE(LVS_REPORT | LVS_OWNERDATA | LVS_SINGLESEL | LVS_SHOWSELALWAYS | LVS_SHAREIMAGELISTS) | WS_TABSTOP,
            no_ex,
            ID_LV_MAIN,
            fn_n,
        );
        let s = |v: i32| (v as f32 * dpi as f32 / 96.0).round() as i32;
        let lv_header = setup_themed_listview(
            lv_main,
            &[
                ("#", s(44)),
                ("歌曲", s(240)),
                ("歌手", s(140)),
                ("专辑 / 来源", s(170)),
                ("时长", s(64)),
                ("状态", s(96)),
            ],
            &theme.pal,
        );
        let lv_imglist = set_listview_row_height(lv_main, s(36));

        let lb_playlists = create_ctrl(
            hwnd,
            hinst,
            "LISTBOX",
            "",
            WINDOW_STYLE((LBS_NOTIFY | LBS_OWNERDRAWFIXED | LBS_HASSTRINGS | LBS_NOINTEGRALHEIGHT) as u32) | WS_VSCROLL,
            no_ex,
            ID_LB_PLAYLISTS,
            fn_n,
        );
        apply_control_theme(lb_playlists, theme.pal.is_dark, "Explorer", "DarkMode_Explorer");
        unsafe {
            SendMessageW(
                lb_playlists,
                LB_SETITEMHEIGHT,
                WPARAM(0),
                LPARAM(s(35) as isize),
            );
        }

        let lb_lyrics = create_ctrl(
            hwnd,
            hinst,
            "LISTBOX",
            "",
            WINDOW_STYLE((LBS_NOTIFY | LBS_NOINTEGRALHEIGHT | LBS_OWNERDRAWFIXED | LBS_HASSTRINGS) as u32) | WS_VSCROLL,
            no_ex,
            ID_LB_LYRICS,
            fn_n,
        );
        apply_control_theme(lb_lyrics, theme.pal.is_dark, "Explorer", "DarkMode_Explorer");
        unsafe {
            SendMessageW(
                lb_lyrics,
                LB_SETITEMHEIGHT,
                WPARAM(0),
                LPARAM(s(36) as isize),
            );
        }

        let ed_logs = create_ctrl(
            hwnd,
            hinst,
            "EDIT",
            "",
            WINDOW_STYLE((ES_MULTILINE | ES_READONLY | ES_AUTOVSCROLL) as u32) | WS_VSCROLL | WS_BORDER,
            no_ex,
            ID_ED_LOGS,
            fn_s,
        );
        apply_control_theme(ed_logs, theme.pal.is_dark, "Explorer", "DarkMode_Explorer");

        let ed_pl_filter = c("EDIT", "", ed_flat, ID_ED_PL_FILTER, fn_n);
        let ed_hist_filter = c("EDIT", "", ed_flat, ID_ED_HIST_FILTER, fn_n);
        let ed_search = c("EDIT", "", ed_flat, ID_ED_SEARCH, fn_n);
        let ed_max_cache = c("EDIT", "500", ed_flat, ID_ED_MAX_CACHE, fn_n);
        let ed_cache_filter = c("EDIT", "", ed_flat, ID_ED_CACHE_FILTER, fn_n);
        for e in [ed_pl_filter, ed_hist_filter, ed_search, ed_max_cache, ed_cache_filter] {
            apply_control_theme(e, theme.pal.is_dark, "Explorer", "DarkMode_Explorer");
        }
        unsafe {
            for (e, cue) in [
                (ed_pl_filter, "歌单内快速筛选（歌名 / 歌手 / 专辑 · Esc 清空）..."),
                (ed_hist_filter, "筛选最近 100 首播放历史（Esc 清空）..."),
                (ed_search, "输入歌名、歌手或专辑，按 Enter 搜索..."),
                (ed_cache_filter, "筛选本地已缓存音频（按歌手或歌名 · Esc 清空）..."),
            ] {
                let w = wide(cue);
                SendMessageW(e, EM_SETCUEBANNER, WPARAM(1), LPARAM(w.as_ptr() as isize));
            }
        }

        let btn_locate = create_ctrl(
            hwnd,
            hinst,
            "BUTTON",
            "",
            od,
            no_ex,
            ID_BTN_LOCATE,
            fn_n,
        );
        unsafe {
            let _ = SetWindowPos(btn_locate, HWND_TOP, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE);
        }

        let lbl_brand = c("STATIC", "KuLite", WINDOW_STYLE(0), 0, fn_t);
        show_ctrl(lbl_brand, false);

        Self {
            lbl_brand,
            lbl_user: c("STATIC", "未登录", WINDOW_STYLE(SS_ENDELLIPSIS_ST), 0, fn_b),
            lbl_vip: c("STATIC", "登录后同步歌单与VIP", WINDOW_STYLE(SS_ENDELLIPSIS_ST), 0, fn_s),
            btn_login: c("BUTTON", "登录账号", od, ID_BTN_LOGIN, fn_s),
            btn_claim_vip: c("BUTTON", "领今日VIP", od, ID_BTN_CLAIM_VIP, fn_s),
            btn_logout: c("BUTTON", "退出", od, ID_BTN_LOGOUT, fn_s),
            nav_radio: c("BUTTON", "红心 Radio", od, ID_NAV_RADIO, fn_n),
            nav_history: c("BUTTON", "最近播放 (0)", od, ID_NAV_HISTORY, fn_n),
            nav_search: c("BUTTON", "搜索音乐", od, ID_NAV_SEARCH, fn_n),
            nav_settings: c("BUTTON", "缓存与设置", od, ID_NAV_SETTINGS, fn_n),
            lbl_pl_hdr: c("STATIC", "我的歌单", WINDOW_STYLE(0), 0, fn_s),
            btn_refresh_pl: c("BUTTON", "", od, ID_BTN_REFRESH_PL, fn_s),
            lb_playlists,

            radio_chips,
            chk_radio_cache: c("BUTTON", "电台自动缓存", chk, ID_CHK_RADIO_CACHE, fn_s),
            lbl_radio_title: c("STATIC", "红心 Radio · 点击开始收听", WINDOW_STYLE(SS_ENDELLIPSIS_ST), 0, fn_t),
            lbl_radio_sub: c("STATIC", "酷狗概念版个性推荐 · 自动续播", WINDOW_STYLE(SS_ENDELLIPSIS_ST), 0, fn_s),
            btn_radio_play: c("BUTTON", "开始播放", od, ID_BTN_RADIO_PLAY, fn_b),
            btn_radio_like: c("BUTTON", "红心收藏", od, ID_BTN_RADIO_LIKE, fn_n),
            btn_radio_dislike: c("BUTTON", "不喜欢", od, ID_BTN_RADIO_DISLIKE, fn_n),
            btn_radio_next: c("BUTTON", "换一首", od, ID_BTN_RADIO_NEXT, fn_n),
            btn_radio_reload: c("BUTTON", "刷新推荐", od, ID_BTN_RADIO_RELOAD, fn_n),

            lbl_pl_title: c("STATIC", "歌单", WINDOW_STYLE(SS_ENDELLIPSIS_ST), 0, fn_t),
            lbl_pl_meta: c("STATIC", "0 首", WINDOW_STYLE(SS_ENDELLIPSIS_ST), 0, fn_s),
            chk_pl_cache: c("BUTTON", "播放此歌单时自动缓存", chk, ID_CHK_PL_CACHE, fn_n),
            btn_pl_playall: c("BUTTON", "播放全部", od, ID_BTN_PL_PLAYALL, fn_n),
            btn_pl_refresh: c("BUTTON", "刷新", od, ID_BTN_PL_REFRESH, fn_s),
            btn_pl_more: c("BUTTON", "加载更多", od, ID_BTN_PL_MORE, fn_s),
            btn_pl_all: c("BUTTON", "加载全部", od, ID_BTN_PL_ALL, fn_s),
            ed_pl_filter,

            lbl_hist_title: c("STATIC", "最近播放（最多保留 100 首）", WINDOW_STYLE(0), 0, fn_t),
            btn_hist_playall: c("BUTTON", "播放全部", od, ID_BTN_HIST_PLAYALL, fn_n),
            btn_hist_clear: c("BUTTON", "清空历史", od, ID_BTN_HIST_CLEAR, fn_s),
            ed_hist_filter,

            lbl_search_title: c("STATIC", "搜索酷狗曲库（默认 128k 省流）", WINDOW_STYLE(SS_ENDELLIPSIS_ST), 0, fn_t),
            ed_search,
            btn_search_go: c("BUTTON", "搜索", od, ID_BTN_SEARCH_GO, fn_b),

            lbl_set_summary: c("STATIC", "缓存统计加载中...", WINDOW_STYLE(SS_ENDELLIPSIS_ST), 0, fn_b),
            lbl_set_cache_lbl: c("STATIC", "最大共用上限:", WINDOW_STYLE(0), 0, fn_s),
            ed_max_cache,
            btn_cache_unit: c("BUTTON", "MB ⇄", od, ID_BTN_CACHE_UNIT, fn_b),
            btn_save_cache: c("BUTTON", "应用上限", od, ID_BTN_SAVE_CACHE, fn_s),
            btn_p100: c("BUTTON", "100M", od, ID_BTN_PRESET_100, fn_s),
            btn_p500: c("BUTTON", "500M", od, ID_BTN_PRESET_500, fn_s),
            btn_p1g: c("BUTTON", "2G", od, ID_BTN_PRESET_1G, fn_s),
            btn_p20g: c("BUTTON", "20G", od, ID_BTN_PRESET_20G, fn_s),
            btn_open_cache_dir: c("BUTTON", "缓存目录", od, ID_BTN_OPEN_CACHE_DIR, fn_s),
            btn_clear_cache: c("BUTTON", "清空缓存", od, ID_BTN_CLEAR_CACHE, fn_s),
            lbl_q_lbl: c("STATIC", "播放音质:", WINDOW_STYLE(0), 0, fn_s),
            btn_q_128: c("BUTTON", "128kbps 省流", od, ID_BTN_Q_128, fn_s),
            btn_q_320: c("BUTTON", "320kbps 高品", od, ID_BTN_Q_320, fn_s),
            chk_auto_resume: c("BUTTON", "启动自动续播上次进度", chk, ID_CHK_AUTO_RESUME, fn_s),
            chk_auto_vip: c("BUTTON", "启动/登录自动领今日VIP", chk, ID_CHK_AUTO_VIP, fn_s),
            chk_auto_upgrade: c("BUTTON", "领VIP后自动升级畅听VIP", chk, ID_CHK_AUTO_UPGRADE, fn_s),
            chk_tray_min: c("BUTTON", "关闭窗口缩入系统托盘", chk, ID_CHK_TRAY_MIN, fn_s),
            chk_precache_next: c("BUTTON", "智能预缓存下一首（稳定播放 20 秒后静默预取，切歌 0ms 瞬开）", chk, ID_CHK_PRECACHE_NEXT, fn_s),
            btn_vip_now: c("BUTTON", "领今日VIP", od, ID_BTN_VIP_NOW, fn_s),
            btn_vip_refresh: c("BUTTON", "刷新VIP", od, ID_BTN_VIP_REFRESH, fn_s),
            btn_toggle_logs: c("BUTTON", "运行日志", od, ID_BTN_TOGGLE_LOGS, fn_s),
            btn_clear_logs: c("BUTTON", "清空日志", od, ID_BTN_CLEAR_LOGS, fn_s),
            ed_logs,
            ed_cache_filter,
            lbl_theme_hdr: c("STATIC", "外观皮肤:", WINDOW_STYLE(0), 0, fn_s),
            theme_btns,

            lbl_sort: c("STATIC", "排序:", WINDOW_STYLE(0), 0, fn_s),
            btn_sort_default: c("BUTTON", "默认", od, ID_BTN_SORT_DEFAULT, fn_s),
            btn_sort_time: c("BUTTON", "时间", od, ID_BTN_SORT_TIME, fn_s),
            btn_sort_name: c("BUTTON", "歌名", od, ID_BTN_SORT_NAME, fn_s),
            btn_sort_artist: c("BUTTON", "歌手", od, ID_BTN_SORT_ARTIST, fn_s),
            btn_sort_dur: c("BUTTON", "时长", od, ID_BTN_SORT_DUR, fn_s),

            lv_main,
            lv_header,
            lv_imglist,
            lb_lyrics,

            btn_bar_like: c("BUTTON", "", od, ID_BTN_BAR_LIKE, fn_n),
            btn_mode: c("BUTTON", "", od, ID_BTN_MODE, fn_s),
            btn_prev: c("BUTTON", "", od, ID_BTN_PREV, fn_n),
            btn_playpause: c("BUTTON", "", od, ID_BTN_PLAYPAUSE, fn_b),
            btn_next: c("BUTTON", "", od, ID_BTN_NEXT, fn_n),
            lbl_time_cur: c("STATIC", "00:00", WINDOW_STYLE(SS_RIGHT_ST), 0, fn_s),
            lbl_time_dur: c("STATIC", "00:00", WINDOW_STYLE(0), 0, fn_s),
            btn_lyrics: c("BUTTON", "歌词", od, ID_BTN_LYRICS, fn_s),
            btn_mute: c("BUTTON", "80%", od, ID_BTN_MUTE, fn_s),

            btn_locate,
            rc_brand: RECT::default(),
            rc_acct_card: RECT::default(),
            rc_avatar: RECT::default(),
            rc_radio_card: RECT::default(),
            rc_radio_cover: RECT::default(),
            rc_search_box: RECT::default(),
            rc_max_cache_box: RECT::default(),
            rc_set_card1: RECT::default(),
            rc_set_card2: RECT::default(),
            rc_set_card3: RECT::default(),
            rc_cache_meter: RECT::default(),
            rc_lyrics_panel: RECT::default(),
            rc_lyrics_hdr: RECT::default(),
            rc_now_cover: RECT::default(),
            rc_now_title: RECT::default(),
            rc_now_artist: RECT::default(),
            rc_now_badge: RECT::default(),
            rc_seek: RECT::default(),
            rc_vol: RECT::default(),
            rc_toast_anchor: RECT::default(),
        }
    }

    /// PerMonitorV2 跨显示器 DPI 变化时刷新所有子控件字体与行高
    pub fn reapply_fonts(&mut self, theme: &Theme, dpi: u32) {
        let s = |v: i32| (v as f32 * dpi as f32 / 96.0).round() as i32;
        let set_f = |h: HWND, f: HFONT| unsafe {
            if !h.0.is_null() {
                SendMessageW(h, WM_SETFONT, WPARAM(f.0 as usize), LPARAM(0));
            }
        };
        let fn_t = theme.font_title;
        let fn_b = theme.font_bold;
        let fn_n = theme.font_normal;
        let fn_s = theme.font_small;

        for h in [self.lbl_brand, self.lbl_radio_title, self.lbl_pl_title, self.lbl_hist_title, self.lbl_search_title] {
            set_f(h, fn_t);
        }
        for h in [self.lbl_user, self.btn_radio_play, self.btn_search_go, self.lbl_set_summary, self.btn_cache_unit, self.btn_playpause] {
            set_f(h, fn_b);
        }
        for h in [
            self.nav_radio, self.nav_history, self.nav_search, self.nav_settings, self.lb_playlists,
            self.btn_radio_like, self.btn_radio_dislike, self.btn_radio_next, self.btn_radio_reload,
            self.chk_pl_cache, self.btn_pl_playall, self.ed_pl_filter, self.btn_hist_playall,
            self.ed_hist_filter, self.ed_search, self.ed_max_cache, self.ed_cache_filter,
            self.lv_main, self.lb_lyrics, self.btn_bar_like, self.btn_prev, self.btn_next, self.btn_locate,
        ] {
            set_f(h, fn_n);
        }
        for h in [
            self.lbl_vip, self.btn_login, self.btn_claim_vip, self.btn_logout, self.lbl_pl_hdr,
            self.btn_refresh_pl, self.chk_radio_cache, self.lbl_radio_sub, self.lbl_pl_meta,
            self.btn_pl_refresh, self.btn_pl_more, self.btn_pl_all, self.btn_hist_clear,
            self.lbl_set_cache_lbl, self.btn_save_cache, self.btn_p100, self.btn_p500, self.btn_p1g,
            self.btn_p20g, self.btn_open_cache_dir, self.btn_clear_cache, self.lbl_q_lbl,
            self.btn_q_128, self.btn_q_320, self.chk_auto_resume, self.chk_auto_vip,
            self.chk_auto_upgrade, self.chk_tray_min, self.chk_precache_next, self.btn_vip_now,
            self.btn_vip_refresh, self.btn_toggle_logs, self.btn_clear_logs, self.ed_logs,
            self.lbl_theme_hdr, self.lbl_sort, self.btn_sort_default, self.btn_sort_time,
            self.btn_sort_name, self.btn_sort_artist, self.btn_sort_dur,
            self.btn_mode, self.lbl_time_cur, self.lbl_time_dur, self.btn_lyrics, self.btn_mute,
        ] {
            set_f(h, fn_s);
        }
        for h in self.radio_chips { set_f(h, fn_s); }
        for h in self.theme_btns { set_f(h, fn_s); }

        let old_il = self.lv_imglist;
        self.lv_imglist = set_listview_row_height(self.lv_main, s(36));
        if !old_il.is_invalid() {
            unsafe {
                let _ = ImageList_Destroy(old_il);
            }
        }
        unsafe {
            SendMessageW(self.lb_playlists, LB_SETITEMHEIGHT, WPARAM(0), LPARAM(s(35) as isize));
            SendMessageW(self.lb_lyrics, LB_SETITEMHEIGHT, WPARAM(0), LPARAM(s(36) as isize));
        }
    }

    pub fn apply_theme_to_controls(&self, pal: &Palette) {
        retheme_listview(self.lv_main, pal);
        if !self.lv_header.0.is_null() {
            unsafe {
                let _ = windows::Win32::Graphics::Gdi::InvalidateRect(self.lv_header, None, true);
            }
        }
        for h in [self.lb_playlists, self.lb_lyrics, self.ed_logs, self.ed_pl_filter, self.ed_hist_filter, self.ed_search, self.ed_max_cache, self.ed_cache_filter] {
            apply_control_theme(h, pal.is_dark, "Explorer", "DarkMode_Explorer");
        }
    }

    pub fn layout(&mut self, w: i32, h: i32, dpi: u32, view: ActiveView, lyrics_open: bool, logs_visible: bool, has_track: bool, logged_in: bool, pl_has_more: bool) {
        let s = |v: i32| (v as f32 * dpi as f32 / 96.0).round() as i32;
        let side_w = s(252);
        let bar_h = s(96);
        let lyr_w = if lyrics_open { s(304).min((w - side_w - s(360)).max(s(224))) } else { 0 };
        let body_h = (h - bar_h).max(120);
        let main_x = side_w + s(18);
        let main_w = (w - side_w - lyr_w - s(36)).max(260);

        // 左侧边栏：自绘现代品牌标志 + 悬浮账号卡（带圆形头像）+ Fluent 导航项 + 歌单列表
        self.rc_brand = RECT { left: s(14), top: s(10), right: side_w - s(14), bottom: s(44) };
        self.rc_acct_card = RECT { left: s(12), top: s(50), right: side_w - s(12), bottom: s(150) };
        self.rc_avatar = RECT { left: s(20), top: s(59), right: s(58), bottom: s(97) };
        move_ctrl(self.lbl_user, s(66), s(58), side_w - s(84), s(22));
        move_ctrl(self.lbl_vip, s(66), s(80), side_w - s(84), s(20));
        if logged_in {
            show_ctrl(self.btn_login, false);
            show_ctrl(self.btn_claim_vip, true);
            show_ctrl(self.btn_logout, true);
            move_ctrl(self.btn_claim_vip, s(20), s(108), s(134), s(32));
            move_ctrl(self.btn_logout, s(160), s(108), s(72), s(32));
        } else {
            show_ctrl(self.btn_login, true);
            show_ctrl(self.btn_claim_vip, false);
            show_ctrl(self.btn_logout, false);
            move_ctrl(self.btn_login, s(20), s(108), side_w - s(40), s(32));
        }

        move_ctrl(self.nav_radio, s(12), s(160), side_w - s(24), s(38));
        move_ctrl(self.nav_history, s(12), s(202), side_w - s(24), s(38));
        move_ctrl(self.nav_search, s(12), s(244), side_w - s(24), s(38));
        move_ctrl(self.nav_settings, s(12), s(286), side_w - s(24), s(38));

        move_ctrl(self.lbl_pl_hdr, s(16), s(336), s(160), s(22));
        move_ctrl(self.btn_refresh_pl, side_w - s(42), s(332), s(30), s(28));
        move_ctrl(self.lb_playlists, s(12), s(364), side_w - s(24), (body_h - s(374)).max(40));

        // 显隐切换各视图头部
        let is_radio = view == ActiveView::Radio;
        let is_pl = view == ActiveView::Playlist;
        let is_hist = view == ActiveView::History;
        let is_search = view == ActiveView::Search;
        let is_set = view == ActiveView::Settings;

        for ch in self.radio_chips { show_ctrl(ch, is_radio); }
        for ctrl in [self.chk_radio_cache, self.lbl_radio_title, self.lbl_radio_sub, self.btn_radio_play, self.btn_radio_like, self.btn_radio_dislike, self.btn_radio_next, self.btn_radio_reload] {
            show_ctrl(ctrl, is_radio);
        }
        for ctrl in [self.lbl_pl_title, self.lbl_pl_meta, self.chk_pl_cache, self.btn_pl_playall, self.btn_pl_refresh, self.ed_pl_filter] {
            show_ctrl(ctrl, is_pl);
        }
        show_ctrl(self.btn_pl_more, is_pl && pl_has_more);
        show_ctrl(self.btn_pl_all, is_pl && pl_has_more);
        for ctrl in [self.lbl_hist_title, self.btn_hist_playall, self.btn_hist_clear, self.ed_hist_filter] {
            show_ctrl(ctrl, is_hist);
        }
        for ctrl in [self.lbl_search_title, self.ed_search, self.btn_search_go] {
            show_ctrl(ctrl, is_search);
        }
        for ctrl in [
            self.lbl_set_summary, self.lbl_set_cache_lbl, self.ed_max_cache,
            self.btn_cache_unit, self.btn_save_cache, self.btn_p100, self.btn_p500, self.btn_p1g, self.btn_p20g,
            self.btn_open_cache_dir, self.btn_clear_cache, self.lbl_q_lbl, self.btn_q_128, self.btn_q_320,
            self.chk_auto_resume, self.chk_auto_vip, self.chk_auto_upgrade, self.chk_tray_min,
            self.chk_precache_next, self.btn_vip_now, self.btn_vip_refresh, self.btn_toggle_logs,
            self.btn_clear_logs, self.lbl_theme_hdr,
        ] {
            show_ctrl(ctrl, is_set);
        }
        for tb in self.theme_btns { show_ctrl(tb, is_set); }
        let show_list = !(is_set && logs_visible);
        show_ctrl(self.ed_logs, is_set && logs_visible);
        show_ctrl(self.ed_cache_filter, is_set && !logs_visible);
        show_ctrl(self.lv_main, show_list);
        for ctrl in [self.lbl_sort, self.btn_sort_default, self.btn_sort_time, self.btn_sort_name, self.btn_sort_artist] {
            show_ctrl(ctrl, show_list);
        }
        let show_dur_btn = show_list && matches!(view, ActiveView::Playlist | ActiveView::History | ActiveView::Settings);
        show_ctrl(self.btn_sort_dur, show_dur_btn);
        show_ctrl(self.lb_lyrics, lyrics_open);

        self.rc_radio_card = RECT::default();
        self.rc_radio_cover = RECT::default();
        self.rc_search_box = RECT::default();
        self.rc_max_cache_box = RECT::default();
        self.rc_set_card1 = RECT::default();
        self.rc_set_card2 = RECT::default();
        self.rc_set_card3 = RECT::default();
        self.rc_cache_meter = RECT::default();
        self.rc_lyrics_panel = RECT::default();
        self.rc_lyrics_hdr = RECT::default();

        // 布局当前活动视图顶部与列表区（自适应 main_w 防止打开歌词抽屉时溢出）
        let list_top;
        match view {
            ActiveView::Radio => {
                let chip_gap = s(6);
                let chip_w = ((main_w - chip_gap * 5) / 6).clamp(s(56), s(88));
                let mut cx = main_x;
                for ch in self.radio_chips {
                    move_ctrl(ch, cx, s(14), chip_w, s(32));
                    cx += chip_w + chip_gap;
                }
                self.rc_radio_card = RECT { left: main_x, top: s(54), right: main_x + main_w, bottom: s(180) };
                self.rc_radio_cover = RECT { left: main_x + s(18), top: s(70), right: main_x + s(110), bottom: s(162) };
                let tx = main_x + s(124);
                let tw = (main_w - s(140)).max(180);
                move_ctrl(self.lbl_radio_title, tx, s(66), (tw - s(134)).max(90), s(30));
                move_ctrl(self.chk_radio_cache, main_x + main_w - s(138), s(68), s(126), s(24));
                move_ctrl(self.lbl_radio_sub, tx, s(98), tw, s(22));

                let bgap = s(6);
                let base_ws = [110, 102, 86, 86, 98];
                let base_sum: i32 = base_ws.iter().map(|&v| s(v)).sum::<i32>() + bgap * 4;
                let scale = if tw < base_sum { tw as f32 / base_sum as f32 } else { 1.0 };
                let r_btns = [self.btn_radio_play, self.btn_radio_like, self.btn_radio_dislike, self.btn_radio_next, self.btn_radio_reload];
                let mut rx = tx;
                for (btn, &bw) in r_btns.iter().zip(base_ws.iter()) {
                    let aw = (s(bw) as f32 * scale).round() as i32;
                    move_ctrl(*btn, rx, s(130), aw, s(34));
                    rx += aw + bgap;
                }
                list_top = s(192);
            }
            ActiveView::Playlist => {
                let right_btns_w = if pl_has_more { s(364) } else { s(190) };
                move_ctrl(self.lbl_pl_title, main_x, s(12), (main_w - right_btns_w - s(12)).max(100), s(34));
                let meta_w = (main_w - s(222)).clamp(s(140), s(340));
                move_ctrl(self.lbl_pl_meta, main_x, s(50), meta_w, s(24));
                move_ctrl(self.chk_pl_cache, main_x + meta_w + s(8), s(48), s(210), s(26));
                if pl_has_more {
                    move_ctrl(self.btn_pl_playall, main_x + main_w - s(358), s(14), s(104), s(32));
                    move_ctrl(self.btn_pl_refresh, main_x + main_w - s(248), s(14), s(74), s(32));
                    move_ctrl(self.btn_pl_more, main_x + main_w - s(168), s(14), s(80), s(32));
                    move_ctrl(self.btn_pl_all, main_x + main_w - s(82), s(14), s(82), s(32));
                } else {
                    move_ctrl(self.btn_pl_playall, main_x + main_w - s(184), s(14), s(104), s(32));
                    move_ctrl(self.btn_pl_refresh, main_x + main_w - s(74), s(14), s(74), s(32));
                }
                self.rc_search_box = RECT { left: main_x, top: s(82), right: main_x + main_w, bottom: s(116) };
                move_ctrl(self.ed_pl_filter, main_x + s(32), s(88), (main_w - s(42)).max(60), s(22));
                list_top = s(126);
            }
            ActiveView::History => {
                move_ctrl(self.lbl_hist_title, main_x, s(12), (main_w - s(212)).max(120), s(34));
                move_ctrl(self.btn_hist_playall, main_x + main_w - s(204), s(14), s(104), s(32));
                move_ctrl(self.btn_hist_clear, main_x + main_w - s(94), s(14), s(94), s(32));
                self.rc_search_box = RECT { left: main_x, top: s(56), right: main_x + main_w, bottom: s(90) };
                move_ctrl(self.ed_hist_filter, main_x + s(32), s(62), (main_w - s(42)).max(60), s(22));
                list_top = s(100);
            }
            ActiveView::Search => {
                move_ctrl(self.lbl_search_title, main_x, s(12), main_w, s(32));
                let box_w = (main_w - s(104)).max(120);
                self.rc_search_box = RECT { left: main_x, top: s(52), right: main_x + box_w, bottom: s(88) };
                move_ctrl(self.ed_search, main_x + s(32), s(59), (box_w - s(42)).max(60), s(22));
                move_ctrl(self.btn_search_go, main_x + main_w - s(96), s(52), s(96), s(36));
                list_top = s(98);
            }
            ActiveView::Settings => {
                let pad = s(14);
                let in_x = main_x + pad;
                let in_w = (main_w - pad * 2).max(200);

                // 卡片 1：缓存统计 + 容量条 + 上限控制
                self.rc_set_card1 = RECT { left: main_x, top: s(10), right: main_x + main_w, bottom: s(106) };
                let top_btns_w = s(214);
                move_ctrl(self.lbl_set_summary, in_x, s(21), (in_w - top_btns_w - s(8)).max(100), s(24));
                move_ctrl(self.btn_open_cache_dir, in_x + in_w - s(208), s(17), s(100), s(28));
                move_ctrl(self.btn_clear_cache, in_x + in_w - s(102), s(17), s(102), s(28));
                self.rc_cache_meter = RECT { left: in_x, top: s(51), right: in_x + in_w, bottom: s(60) };

                let row1_need = s(586);
                let sc1 = if in_w < row1_need { in_w as f32 / row1_need as f32 } else { 1.0 };
                let sw1 = |v: i32| (s(v) as f32 * sc1).round() as i32;
                let mut x1 = in_x;
                move_ctrl(self.lbl_set_cache_lbl, x1, s(71), sw1(106), s(22)); x1 += sw1(110);
                let mc_w = sw1(68);
                self.rc_max_cache_box = RECT { left: x1, top: s(67), right: x1 + mc_w, bottom: s(95) };
                move_ctrl(self.ed_max_cache, x1 + s(8), s(71), (mc_w - s(14)).max(24), s(20)); x1 += mc_w + sw1(6);
                move_ctrl(self.btn_cache_unit, x1, s(67), sw1(58), s(28)); x1 += sw1(64);
                move_ctrl(self.btn_save_cache, x1, s(67), sw1(82), s(28)); x1 += sw1(88);
                move_ctrl(self.btn_p100, x1, s(67), sw1(52), s(28)); x1 += sw1(58);
                move_ctrl(self.btn_p500, x1, s(67), sw1(52), s(28)); x1 += sw1(58);
                move_ctrl(self.btn_p1g, x1, s(67), sw1(46), s(28)); x1 += sw1(52);
                move_ctrl(self.btn_p20g, x1, s(67), sw1(50), s(28));

                // 卡片 2：音质 + VIP + 播放偏好开关
                self.rc_set_card2 = RECT { left: main_x, top: s(114), right: main_x + main_w, bottom: s(240) };
                let row2_need = s(560);
                let sc2 = if in_w < row2_need { in_w as f32 / row2_need as f32 } else { 1.0 };
                let sw2 = |v: i32| (s(v) as f32 * sc2).round() as i32;
                let mut x2 = in_x;
                move_ctrl(self.lbl_q_lbl, x2, s(128), sw2(72), s(22)); x2 += sw2(76);
                move_ctrl(self.btn_q_128, x2, s(124), sw2(126), s(28)); x2 += sw2(132);
                move_ctrl(self.btn_q_320, x2, s(124), sw2(126), s(28)); x2 += sw2(136);
                move_ctrl(self.btn_vip_now, x2, s(124), sw2(108), s(28)); x2 += sw2(114);
                move_ctrl(self.btn_vip_refresh, x2, s(124), sw2(96), s(28));

                let col_w = (in_w / 2 - s(6)).clamp(s(160), s(280));
                move_ctrl(self.chk_auto_resume, in_x, s(161), col_w, s(22));
                move_ctrl(self.chk_auto_vip, in_x + col_w + s(10), s(161), (in_w - col_w - s(10)).max(s(150)), s(22));
                move_ctrl(self.chk_auto_upgrade, in_x, s(187), col_w, s(22));
                move_ctrl(self.chk_tray_min, in_x + col_w + s(10), s(187), (in_w - col_w - s(10)).max(s(150)), s(22));
                move_ctrl(self.chk_precache_next, in_x, s(212), in_w, s(22));

                // 卡片 3：5 套配色皮肤色卡 + 日志与缓存搜索
                self.rc_set_card3 = RECT { left: main_x, top: s(248), right: main_x + main_w, bottom: s(336) };
                move_ctrl(self.lbl_theme_hdr, in_x + s(20), s(262), s(62), s(22));
                let tb_gap = s(6);
                let tb_w = ((in_w - s(86) - tb_gap * 4) / 5).clamp(s(56), s(108));
                let mut tx = in_x + s(86);
                for tb in self.theme_btns {
                    move_ctrl(tb, tx, s(258), tb_w, s(30));
                    tx += tb_w + tb_gap;
                }

                move_ctrl(self.btn_toggle_logs, in_x, s(297), s(104), s(30));
                move_ctrl(self.btn_clear_logs, in_x + s(110), s(297), s(86), s(30));
                if !logs_visible {
                    let fx = in_x + s(204);
                    let fw = (in_w - s(204)).max(100);
                    self.rc_search_box = RECT { left: fx, top: s(297), right: fx + fw, bottom: s(327) };
                    move_ctrl(self.ed_cache_filter, fx + s(30), s(302), (fw - s(38)).max(50), s(20));
                }
                list_top = s(346);
            }
        }

        if show_list {
            let sy = list_top;
            move_ctrl(self.lbl_sort, main_x, sy + s(4), s(44), s(24));
            let sgap = s(5);
            let avail_s = (main_w - s(46)).max(200);
            let base_sort = if show_dur_btn {
                [62, 102, 82, 82, 82]
            } else {
                [62, 102, 82, 82, 0]
            };
            let cnt = if show_dur_btn { 5 } else { 4 };
            let need_s: i32 = base_sort[..cnt].iter().map(|&v| s(v)).sum::<i32>() + sgap * (cnt as i32 - 1);
            let sc_s = if avail_s < need_s { avail_s as f32 / need_s as f32 } else { 1.0 };
            let mut sx = main_x + s(46);
            let sort_btns = [self.btn_sort_default, self.btn_sort_time, self.btn_sort_name, self.btn_sort_artist, self.btn_sort_dur];
            for i in 0..cnt {
                let bw = (s(base_sort[i]) as f32 * sc_s).round() as i32;
                move_ctrl(sort_btns[i], sx, sy, bw, s(28));
                sx += bw + sgap;
            }
            let actual_list_top = list_top + s(34);
            let list_h = (body_h - actual_list_top - s(10)).max(60);
            move_ctrl(self.lv_main, main_x, actual_list_top, main_w, list_h);
            resize_listview_columns(self.lv_main, main_w, dpi);
        } else {
            let list_h = (body_h - list_top - s(10)).max(60);
            move_ctrl(self.ed_logs, main_x, list_top, main_w, list_h);
        }

        if lyrics_open {
            let lx = w - lyr_w + s(4);
            let lw = lyr_w - s(14);
            self.rc_lyrics_panel = RECT { left: lx, top: s(10), right: lx + lw, bottom: body_h - s(10) };
            self.rc_lyrics_hdr = RECT { left: lx + s(1), top: s(11), right: lx + lw - s(1), bottom: s(60) };
            move_ctrl(self.lb_lyrics, lx + s(4), s(62), (lw - s(8)).max(80), (body_h - s(76)).max(60));
        }

        // 右下角圆形瞄准定位按钮
        let fab_sz = s(46);
        let fab_x = w - lyr_w - fab_sz - s(28);
        let fab_y = body_h - fab_sz - s(18);
        show_ctrl(self.btn_locate, has_track);
        move_ctrl(self.btn_locate, fab_x, fab_y, fab_sz, fab_sz);
        unsafe {
            let _ = SetWindowPos(self.btn_locate, HWND_TOP, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
        }

        // 底部播放栏（96px Apple Music / Spotify 级排版：60×60 圆角专辑封面 + 离屏抗锯齿大号歌名 + 状态胶囊 + 圆形主播放键 + 带文字歌词按钮）
        let by = body_h;
        let left_w = s(340).min((w * 35) / 100);
        self.rc_now_cover = RECT { left: s(16), top: by + s(18), right: s(76), bottom: by + s(78) };
        let txt_x = s(88);
        let txt_r = (left_w - s(46)).max(txt_x + s(72));
        self.rc_now_title = RECT { left: txt_x, top: by + s(11), right: txt_r, bottom: by + s(37) };
        self.rc_now_artist = RECT { left: txt_x, top: by + s(38), right: txt_r, bottom: by + s(58) };
        self.rc_now_badge = RECT { left: txt_x, top: by + s(62), right: txt_r, bottom: by + s(84) };
        move_ctrl(self.btn_bar_like, left_w - s(40), by + s(29), s(36), s(36));

        let right_w = s(306);
        let cx = left_w + (w - left_w - right_w) / 2;
        let sbw = s(38);
        let sbh = s(34);
        let play_d = s(44);
        let gap = s(12);
        let total_bw = sbw * 3 + play_d + gap * 3;
        let bx0 = cx - total_bw / 2;
        move_ctrl(self.btn_mode, bx0, by + s(13), sbw, sbh);
        move_ctrl(self.btn_prev, bx0 + sbw + gap, by + s(13), sbw, sbh);
        move_ctrl(self.btn_playpause, bx0 + (sbw + gap) * 2, by + s(8), play_d, play_d);
        move_ctrl(self.btn_next, bx0 + (sbw + gap) * 2 + play_d + gap, by + s(13), sbw, sbh);

        let seek_w = (w - left_w - right_w - s(128)).max(110);
        let seek_x = left_w + (w - left_w - right_w - seek_w) / 2;
        move_ctrl(self.lbl_time_cur, seek_x - s(54), by + s(62), s(50), s(20));
        move_ctrl(self.lbl_time_dur, seek_x + seek_w + s(6), by + s(62), s(54), s(20));
        self.rc_seek = RECT {
            left: seek_x,
            top: by + s(58),
            right: seek_x + seek_w,
            bottom: by + s(86),
        };

        let rx = w - right_w;
        move_ctrl(self.btn_lyrics, rx + s(8), by + s(31), s(66), s(34));
        move_ctrl(self.btn_mute, rx + s(80), by + s(31), s(72), s(34));
        self.rc_vol = RECT {
            left: rx + s(158),
            top: by + s(34),
            right: w - s(16),
            bottom: by + s(62),
        };

        // 独立无闪烁悬浮提示条锚点（右上角顶部区域，Owned WS_POPUP 绝不与底层控件冲突闪动）
        let toast_w = s(356).min(main_w);
        let toast_x = (main_x + main_w - toast_w).max(main_x);
        let toast_y = match view {
            ActiveView::Playlist => s(52),
            ActiveView::Radio => s(52),
            ActiveView::History => s(52),
            ActiveView::Search => s(48),
            ActiveView::Settings => s(48),
        };
        self.rc_toast_anchor = RECT {
            left: toast_x,
            top: toast_y,
            right: toast_x + toast_w,
            bottom: toast_y + s(34),
        };
    }
}
