use windows::core::PCWSTR;
use windows::Win32::Foundation::{GlobalFree, COLORREF, HWND, RECT};
use windows::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWINDOWATTRIBUTE, DWMWA_USE_IMMERSIVE_DARK_MODE};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};

pub const fn rgb(r: u8, g: u8, b: u8) -> COLORREF {
    COLORREF((r as u32) | ((g as u32) << 8) | ((b as u32) << 16))
}

/// 线性颜色混合（用于优雅悬停态、半透明徽章底色与高光描边）
#[inline]
pub fn blend_color(a: COLORREF, b: COLORREF, t: f32) -> COLORREF {
    let t = t.clamp(0.0, 1.0);
    let r1 = (a.0 & 0xFF) as f32;
    let g1 = ((a.0 >> 8) & 0xFF) as f32;
    let b1 = ((a.0 >> 16) & 0xFF) as f32;
    let r2 = (b.0 & 0xFF) as f32;
    let g2 = ((b.0 >> 8) & 0xFF) as f32;
    let b2 = ((b.0 >> 16) & 0xFF) as f32;
    rgb(
        (r1 + (r2 - r1) * t).round() as u8,
        (g1 + (g2 - g1) * t).round() as u8,
        (b1 + (b2 - b1) * t).round() as u8,
    )
}

#[derive(Clone, Copy, Debug)]
pub struct Palette {
    pub id: &'static str,
    pub label: &'static str,
    pub is_dark: bool,
    pub bg: COLORREF,
    pub bg_alt_row: COLORREF,
    pub elev: COLORREF,
    pub side_top: COLORREF,
    pub side_bot: COLORREF,
    pub card: COLORREF,
    pub card_grad_end: COLORREF,
    pub hover: COLORREF,
    pub border: COLORREF,
    pub header_bg: COLORREF,
    pub text: COLORREF,
    pub dim: COLORREF,
    pub primary_start: COLORREF,
    pub primary_end: COLORREF,
    pub accent_start: COLORREF,
    pub accent_end: COLORREF,
    pub green: COLORREF,
    pub amber: COLORREF,
    pub sel_bg: COLORREF,
    pub sel_text: COLORREF,
}

/// 5 套 2026 现代 Fluent 渐变配色方案（默认「晴空淡蓝」通透空气感）
pub const PALETTES: [Palette; 5] = [
    // 1. 晴空淡蓝（默认 · Tailwind v4 Sky/Cobalt 空气感渐变）
    Palette {
        id: "sky",
        label: "晴空淡蓝",
        is_dark: false,
        bg: rgb(246, 250, 255),          // #F6FAFF 柔雪通透主底
        bg_alt_row: rgb(239, 246, 255),  // #EFF6FF 轻盈隔行
        elev: rgb(236, 245, 255),        // #ECF5FF 底部播控玻璃感底
        side_top: rgb(220, 237, 255),    // #DCEDFF 侧栏顶部与标题栏无缝衔接
        side_bot: rgb(241, 247, 255),    // #F1F7FF 侧栏底部柔白蓝
        card: rgb(255, 255, 255),        // #FFFFFF 纯净白卡
        card_grad_end: rgb(229, 242, 255),
        hover: rgb(219, 237, 255),       // #DBEDFF
        border: rgb(198, 223, 252),      // #C6DFFC 丝滑天蓝细边
        header_bg: rgb(227, 241, 255),   // #E3F1FF 表头淡蓝
        text: rgb(18, 36, 66),           // #122442 高对比深海蓝墨
        dim: rgb(90, 116, 152),          // #5A7498 清雅灰蓝副字
        primary_start: rgb(56, 189, 248),// #38BDF8 澄澈天蓝
        primary_end: rgb(37, 99, 235),   // #2563EB 宝石蔚蓝
        accent_start: rgb(251, 113, 133),// #FB7185 珊瑚粉红（红心/VIP）
        accent_end: rgb(225, 29, 72),    // #E11D48 绯红玫瑰
        green: rgb(16, 185, 129),        // #10B981 薄荷翠绿
        amber: rgb(245, 158, 11),        // #F59E0B 暖金琥珀
        sel_bg: rgb(219, 234, 254),      // #DBEAFE 当前播放行高光
        sel_text: rgb(29, 78, 216),      // #1D4ED8
    },
    // 2. 海风蔚蓝（Breeze Indigo · 蓝靛霓光渐变）
    Palette {
        id: "breeze",
        label: "海风蔚蓝",
        is_dark: false,
        bg: rgb(244, 247, 255),
        bg_alt_row: rgb(235, 241, 255),
        elev: rgb(229, 237, 255),
        side_top: rgb(214, 226, 255),
        side_bot: rgb(238, 243, 255),
        card: rgb(255, 255, 255),
        card_grad_end: rgb(224, 233, 255),
        hover: rgb(210, 223, 255),
        border: rgb(186, 204, 252),
        header_bg: rgb(220, 231, 255),
        text: rgb(22, 33, 68),
        dim: rgb(88, 104, 146),
        primary_start: rgb(59, 130, 246),
        primary_end: rgb(79, 70, 229),
        accent_start: rgb(244, 114, 182),
        accent_end: rgb(219, 39, 119),
        green: rgb(16, 185, 129),
        amber: rgb(245, 158, 11),
        sel_bg: rgb(219, 228, 255),
        sel_text: rgb(55, 48, 163),
    },
    // 3. 湖光薄荷（Lake Emerald · 青绿晨雾渐变）
    Palette {
        id: "lake",
        label: "湖光薄荷",
        is_dark: false,
        bg: rgb(242, 252, 249),
        bg_alt_row: rgb(232, 249, 244),
        elev: rgb(225, 247, 241),
        side_top: rgb(208, 244, 234),
        side_bot: rgb(236, 251, 247),
        card: rgb(255, 255, 255),
        card_grad_end: rgb(219, 247, 239),
        hover: rgb(201, 241, 229),
        border: rgb(169, 229, 213),
        header_bg: rgb(216, 245, 237),
        text: rgb(14, 52, 48),
        dim: rgb(70, 118, 112),
        primary_start: rgb(20, 184, 166),
        primary_end: rgb(14, 165, 233),
        accent_start: rgb(251, 113, 133),
        accent_end: rgb(225, 29, 72),
        green: rgb(5, 150, 105),
        amber: rgb(217, 119, 6),
        sel_bg: rgb(204, 243, 232),
        sel_text: rgb(15, 118, 110),
    },
    // 4. 薰衣草梦（Lavender Mist · 淡紫星雾渐变）
    Palette {
        id: "lavender",
        label: "薰衣草梦",
        is_dark: false,
        bg: rgb(248, 246, 255),
        bg_alt_row: rgb(241, 237, 255),
        elev: rgb(236, 232, 255),
        side_top: rgb(228, 220, 255),
        side_bot: rgb(243, 244, 255),
        card: rgb(255, 255, 255),
        card_grad_end: rgb(235, 231, 255),
        hover: rgb(223, 216, 254),
        border: rgb(205, 196, 250),
        header_bg: rgb(233, 227, 255),
        text: rgb(42, 31, 74),
        dim: rgb(104, 94, 144),
        primary_start: rgb(139, 92, 246),
        primary_end: rgb(56, 189, 248),
        accent_start: rgb(244, 114, 182),
        accent_end: rgb(236, 72, 153),
        green: rgb(16, 185, 129),
        amber: rgb(245, 158, 11),
        sel_bg: rgb(229, 222, 255),
        sel_text: rgb(109, 40, 217),
    },
    // 5. 极夜蓝调（Midnight Velvet · 深邃护眼星夜渐变暗色）
    Palette {
        id: "night",
        label: "极夜蓝调",
        is_dark: true,
        bg: rgb(13, 19, 33),             // #0D1321 深邃丝绒夜空
        bg_alt_row: rgb(18, 26, 44),     // #121A2C 柔滑隔行
        elev: rgb(19, 27, 46),           // #131B2E 底部播控沉静黑蓝
        side_top: rgb(16, 24, 41),       // #101829 侧栏顶部与标题栏无缝融合
        side_bot: rgb(23, 35, 59),       // #17233B 侧栏底部柔光
        card: rgb(26, 38, 64),           // #1A2640 精致暗夜卡片
        card_grad_end: rgb(35, 52, 86),  // #233456 渐变微光终点
        hover: rgb(40, 58, 92),          // #283A5C
        border: rgb(46, 65, 100),        // #2E4164 精致暗蓝边框
        header_bg: rgb(21, 32, 54),      // #152036 表头
        text: rgb(238, 244, 255),        // #EEF4FF 晶莹雪白正文
        dim: rgb(142, 165, 200),         // #8EA5C8 柔和星灰副文
        primary_start: rgb(99, 102, 241),// #6366F1 霓虹靛紫
        primary_end: rgb(56, 189, 248),  // #38BDF8 极光天青
        accent_start: rgb(251, 113, 133),// #FB7185 珊瑚霓粉
        accent_end: rgb(244, 63, 94),    // #F43F5E
        green: rgb(52, 211, 153),        // #34D399 极光翡翠
        amber: rgb(251, 191, 36),        // #FBBF24 暖星琥珀
        sel_bg: rgb(34, 54, 94),         // #22365E 当前行深海蓝光
        sel_text: rgb(147, 197, 253),    // #93C5FD
    },
];

pub fn palette_by_id(id: &str) -> Palette {
    PALETTES
        .iter()
        .copied()
        .find(|p| p.id.eq_ignore_ascii_case(id))
        .unwrap_or(PALETTES[0])
}

pub fn wide(s: &str) -> Vec<u16> {
    let mut v: Vec<u16> = s.encode_utf16().collect();
    v.push(0);
    v
}

pub fn set_window_titlebar_mode(hwnd: HWND, dark: bool) {
    unsafe {
        let val: i32 = if dark { 1 } else { 0 };
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            &val as *const i32 as *const _,
            std::mem::size_of::<i32>() as u32,
        );
    }
}

/// Windows 11 现代 DWM 窗口外观：无缝主题标题栏着色 + 圆角窗口 + 柔和边框色
pub fn apply_win11_window_style(hwnd: HWND, pal: &Palette) {
    set_window_titlebar_mode(hwnd, pal.is_dark);
    unsafe {
        // DWMWA_WINDOW_CORNER_PREFERENCE (33) = DWMWCP_ROUND (2)
        let corner: u32 = 2;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWINDOWATTRIBUTE(33),
            &corner as *const u32 as *const _,
            std::mem::size_of::<u32>() as u32,
        );
        // DWMWA_BORDER_COLOR (34)
        let border: u32 = pal.border.0;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWINDOWATTRIBUTE(34),
            &border as *const u32 as *const _,
            std::mem::size_of::<u32>() as u32,
        );
        // DWMWA_CAPTION_COLOR (35): 标题栏底色无缝衔接侧边栏顶部
        let caption: u32 = pal.side_top.0;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWINDOWATTRIBUTE(35),
            &caption as *const u32 as *const _,
            std::mem::size_of::<u32>() as u32,
        );
        // DWMWA_TEXT_COLOR (36)
        let text_col: u32 = pal.text.0;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWINDOWATTRIBUTE(36),
            &text_col as *const u32 as *const _,
            std::mem::size_of::<u32>() as u32,
        );
    }
}

/// Windows 11 托盘/浮层圆角与原生阴影样式
pub fn apply_win11_popup_style(hwnd: HWND, dark: bool) {
    set_window_titlebar_mode(hwnd, dark);
    unsafe {
        let corner: u32 = 2; // DWMWCP_ROUND
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWINDOWATTRIBUTE(33),
            &corner as *const u32 as *const _,
            std::mem::size_of::<u32>() as u32,
        );
    }
}

/// Win10/11 DWM 隐身斗篷（DWMWA_CLOAK = 13）：
/// 在窗口首次显示前保持隐身并完成全部子控件离屏绘制，解除后单帧原子呈现，彻底消除组件逐个渲染闪屏
pub fn set_window_cloaked(hwnd: HWND, cloaked: bool) {
    unsafe {
        let val: i32 = if cloaked { 1 } else { 0 };
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWINDOWATTRIBUTE(13),
            &val as *const i32 as *const _,
            std::mem::size_of::<i32>() as u32,
        );
    }
}

pub fn enable_win11_dark_mode_app() {
    set_win11_app_theme_mode(false);
}

pub fn set_win11_app_theme_mode(dark: bool) {
    unsafe {
        let lib_name = wide("uxtheme.dll");
        if let Ok(hmod) = LoadLibraryW(PCWSTR(lib_name.as_ptr())) {
            if let Some(f) = GetProcAddress(hmod, windows::core::PCSTR(135usize as *const u8)) {
                let set_pref: extern "system" fn(i32) -> i32 = std::mem::transmute(f);
                // 0 = Default (Light), 2 = ForceDark
                let _ = set_pref(if dark { 2 } else { 0 });
            }
            if let Some(f) = GetProcAddress(hmod, windows::core::PCSTR(136usize as *const u8)) {
                let flush: extern "system" fn() = std::mem::transmute(f);
                flush();
            }
        }
    }
}

pub fn apply_control_theme(hwnd: HWND, dark: bool, light_name: &str, dark_name: &str) {
    if hwnd.0.is_null() {
        return;
    }
    unsafe {
        let lib_name = wide("uxtheme.dll");
        if let Ok(hmod) = LoadLibraryW(PCWSTR(lib_name.as_ptr())) {
            if let Some(f) = GetProcAddress(hmod, windows::core::s!("SetWindowTheme")) {
                let set_theme: extern "system" fn(HWND, *const u16, *const u16) -> i32 =
                    std::mem::transmute(f);
                let wt = wide(if dark { dark_name } else { light_name });
                let _ = set_theme(hwnd, wt.as_ptr(), std::ptr::null());
            }
        }
    }
}

/// 纯原生 GDI 线性渐变填充（零内存开销，支持水平/垂直方向）
pub fn fill_gradient_rect(hdc: HDC, rc: &RECT, c1: COLORREF, c2: COLORREF, horizontal: bool) {
    if rc.right <= rc.left || rc.bottom <= rc.top {
        return;
    }
    let (r1, g1, b1) = ((c1.0 & 0xFF) as u16, ((c1.0 >> 8) & 0xFF) as u16, ((c1.0 >> 16) & 0xFF) as u16);
    let (r2, g2, b2) = ((c2.0 & 0xFF) as u16, ((c2.0 >> 8) & 0xFF) as u16, ((c2.0 >> 16) & 0xFF) as u16);
    let verts = [
        TRIVERTEX {
            x: rc.left,
            y: rc.top,
            Red: r1 << 8,
            Green: g1 << 8,
            Blue: b1 << 8,
            Alpha: 0,
        },
        TRIVERTEX {
            x: rc.right,
            y: rc.bottom,
            Red: r2 << 8,
            Green: g2 << 8,
            Blue: b2 << 8,
            Alpha: 0,
        },
    ];
    let mesh = GRADIENT_RECT { UpperLeft: 0, LowerRight: 1 };
    unsafe {
        let mode = if horizontal { GRADIENT_FILL_RECT_H } else { GRADIENT_FILL_RECT_V };
        let _ = GdiGradientFill(
            hdc,
            &verts,
            &mesh as *const GRADIENT_RECT as *const _,
            1,
            mode,
        );
    }
}

pub struct Theme {
    pub pal: Palette,
    pub br_bg: HBRUSH,
    pub br_elev: HBRUSH,
    pub br_card: HBRUSH,
    pub br_card_grad_end: HBRUSH,
    pub br_side_top: HBRUSH,
    pub br_side_bot: HBRUSH,
    pub br_header: HBRUSH,
    pub br_hover: HBRUSH,
    pub br_primary: HBRUSH,
    pub br_accent: HBRUSH,
    pub br_border: HBRUSH,
    pub font_normal: HFONT,
    pub font_bold: HFONT,
    pub font_now_title: HFONT,
    pub font_title: HFONT,
    pub font_small: HFONT,
}

impl Theme {
    fn create_fonts(dpi: u32) -> (HFONT, HFONT, HFONT, HFONT, HFONT) {
        let scale = (dpi as f32 / 96.0).max(1.0);
        // CLEARTYPE_NATURAL_QUALITY (6) + OUT_TT_ONLY_PRECIS (7):
        // 严格采用原生字重 FW_NORMAL(400) / FW_BOLD(700)，直接命中真字体 msyh.ttc / msyhbd.ttc，
        // 彻底避免 FW_SEMIBOLD(600) 触发 GDI 合成伪粗体导致的发糊与发虚。
        const CLEARTYPE_NATURAL: u32 = 6;
        const OUT_TT_ONLY: u32 = 7;
        let mk_font = |pt: f32, weight: i32| -> HFONT {
            let h = -((pt * scale * 96.0 / 72.0).round() as i32);
            let face = wide("Microsoft YaHei UI");
            unsafe {
                CreateFontW(
                    h,
                    0,
                    0,
                    0,
                    weight,
                    0,
                    0,
                    0,
                    DEFAULT_CHARSET.0 as u32,
                    OUT_TT_ONLY,
                    CLIP_DEFAULT_PRECIS.0 as u32,
                    CLEARTYPE_NATURAL,
                    (DEFAULT_PITCH.0 | FF_SWISS.0) as u32,
                    PCWSTR(face.as_ptr()),
                )
            }
        };
        (
            mk_font(10.5, FW_NORMAL.0 as i32),
            mk_font(10.5, FW_BOLD.0 as i32),
            mk_font(12.5, FW_BOLD.0 as i32),
            mk_font(15.5, FW_BOLD.0 as i32),
            mk_font(9.5, FW_NORMAL.0 as i32),
        )
    }

    pub fn with_palette(dpi: u32, pal: Palette) -> Self {
        let (font_normal, font_bold, font_now_title, font_title, font_small) = Self::create_fonts(dpi);
        unsafe {
            Self {
                pal,
                br_bg: CreateSolidBrush(pal.bg),
                br_elev: CreateSolidBrush(pal.elev),
                br_card: CreateSolidBrush(pal.card),
                br_card_grad_end: CreateSolidBrush(pal.card_grad_end),
                br_side_top: CreateSolidBrush(pal.side_top),
                br_side_bot: CreateSolidBrush(pal.side_bot),
                br_header: CreateSolidBrush(pal.header_bg),
                br_hover: CreateSolidBrush(pal.hover),
                br_primary: CreateSolidBrush(pal.primary_end),
                br_accent: CreateSolidBrush(pal.accent_end),
                br_border: CreateSolidBrush(pal.border),
                font_normal,
                font_bold,
                font_now_title,
                font_title,
                font_small,
            }
        }
    }

    /// 跨显示器 DPI 变化时重建字体，返回旧字体数组由调用方在子控件全部 WM_SETFONT 后安全销毁
    pub fn rebuild_fonts(&mut self, dpi: u32) -> [HFONT; 5] {
        let old = [
            self.font_normal,
            self.font_bold,
            self.font_now_title,
            self.font_title,
            self.font_small,
        ];
        let (fn_n, fn_b, fn_now, fn_t, fn_s) = Self::create_fonts(dpi);
        self.font_normal = fn_n;
        self.font_bold = fn_b;
        self.font_now_title = fn_now;
        self.font_title = fn_t;
        self.font_small = fn_s;
        old
    }

    /// 切换配色主题时只更新画刷与调色板，绝不销毁已有 HFONT（防止子控件回退为锯齿系统位图字体！）
    pub fn update_palette(&mut self, pal: Palette) {
        unsafe {
            let _ = DeleteObject(self.br_bg);
            let _ = DeleteObject(self.br_elev);
            let _ = DeleteObject(self.br_card);
            let _ = DeleteObject(self.br_card_grad_end);
            let _ = DeleteObject(self.br_side_top);
            let _ = DeleteObject(self.br_side_bot);
            let _ = DeleteObject(self.br_header);
            let _ = DeleteObject(self.br_hover);
            let _ = DeleteObject(self.br_primary);
            let _ = DeleteObject(self.br_accent);
            let _ = DeleteObject(self.br_border);
            self.pal = pal;
            self.br_bg = CreateSolidBrush(pal.bg);
            self.br_elev = CreateSolidBrush(pal.elev);
            self.br_card = CreateSolidBrush(pal.card);
            self.br_card_grad_end = CreateSolidBrush(pal.card_grad_end);
            self.br_side_top = CreateSolidBrush(pal.side_top);
            self.br_side_bot = CreateSolidBrush(pal.side_bot);
            self.br_header = CreateSolidBrush(pal.header_bg);
            self.br_hover = CreateSolidBrush(pal.hover);
            self.br_primary = CreateSolidBrush(pal.primary_end);
            self.br_accent = CreateSolidBrush(pal.accent_end);
            self.br_border = CreateSolidBrush(pal.border);
        }
    }
}

impl Drop for Theme {
    fn drop(&mut self) {
        unsafe {
            let _ = DeleteObject(self.br_bg);
            let _ = DeleteObject(self.br_elev);
            let _ = DeleteObject(self.br_card);
            let _ = DeleteObject(self.br_card_grad_end);
            let _ = DeleteObject(self.br_side_top);
            let _ = DeleteObject(self.br_side_bot);
            let _ = DeleteObject(self.br_header);
            let _ = DeleteObject(self.br_hover);
            let _ = DeleteObject(self.br_primary);
            let _ = DeleteObject(self.br_accent);
            let _ = DeleteObject(self.br_border);
            let _ = DeleteObject(self.font_normal);
            let _ = DeleteObject(self.font_bold);
            let _ = DeleteObject(self.font_now_title);
            let _ = DeleteObject(self.font_title);
            let _ = DeleteObject(self.font_small);
        }
    }
}

pub fn decode_image_to_hbitmap(bytes: &[u8]) -> Option<(HBITMAP, u32, u32)> {
    decode_image_to_hbitmap_max(bytes, 512)
}

#[link(name = "ole32")]
extern "system" {
    fn CreateStreamOnHGlobal(
        hglobal: *mut core::ffi::c_void,
        fdeleteonrelease: i32,
        ppstm: *mut *mut core::ffi::c_void,
    ) -> i32;
}

/// 纯 GDI+ 解码（零 WinRT BitmapDecoder / StorageStreams 依赖），按需双三次等比缩放到 max_dim 以内
pub fn decode_image_to_hbitmap_max(bytes: &[u8], max_dim: u32) -> Option<(HBITMAP, u32, u32)> {
    if bytes.is_empty() {
        return None;
    }
    let g = crate::ui::icons::gp()?;
    unsafe {
        let hmem = GlobalAlloc(GMEM_MOVEABLE, bytes.len()).ok()?;
        let ptr = GlobalLock(hmem);
        if ptr.is_null() {
            let _ = GlobalFree(hmem);
            return None;
        }
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr as *mut u8, bytes.len());
        let _ = GlobalUnlock(hmem);

        let mut pstm: *mut core::ffi::c_void = std::ptr::null_mut();
        if CreateStreamOnHGlobal(hmem.0, 1, &mut pstm) < 0 || pstm.is_null() {
            let _ = GlobalFree(hmem);
            return None;
        }

        let mut src_bmp = 0usize;
        let st = (g.create_bitmap_from_stream)(pstm, &mut src_bmp);
        // 释放 IStream（其 vtable 索引 2 为 IUnknown::Release，自动释放底层 HGLOBAL）
        let vtbl = *(pstm as *const *const usize);
        let release: unsafe extern "system" fn(*mut core::ffi::c_void) -> u32 =
            std::mem::transmute(*vtbl.add(2));
        release(pstm);

        if st != 0 || src_bmp == 0 {
            return None;
        }

        let mut src_w = 0u32;
        let mut src_h = 0u32;
        let _ = (g.get_image_width)(src_bmp, &mut src_w);
        let _ = (g.get_image_height)(src_bmp, &mut src_h);
        if src_w == 0 || src_h == 0 || src_w > 4096 || src_h > 4096 {
            let _ = (g.dispose_image)(src_bmp);
            return None;
        }

        let (w, h) = if max_dim > 0 && (src_w > max_dim || src_h > max_dim) {
            let scale = (max_dim as f64 / src_w as f64).min(max_dim as f64 / src_h as f64);
            (
                ((src_w as f64 * scale).round() as u32).max(1),
                ((src_h as f64 * scale).round() as u32).max(1),
            )
        } else {
            (src_w, src_h)
        };

        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w as i32,
                biHeight: -(h as i32),
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
        let Ok(hbm) = CreateDIBSection(HDC::default(), &bmi, DIB_RGB_COLORS, &mut bits, None, 0) else {
            let _ = (g.dispose_image)(src_bmp);
            return None;
        };
        if bits.is_null() {
            let _ = DeleteObject(hbm);
            let _ = (g.dispose_image)(src_bmp);
            return None;
        }

        // PixelFormat32bppARGB = 0x0026200A，直接渲染进 DIBSection 像素缓冲区（零二次拷贝）
        let mut dst_bmp = 0usize;
        let mut ok = false;
        if (g.create_bitmap_from_scan0)(
            w as i32,
            h as i32,
            (w * 4) as i32,
            0x0026_200A,
            bits as *mut u8,
            &mut dst_bmp,
        ) == 0
            && dst_bmp != 0
        {
            let mut gfx = 0usize;
            if (g.get_image_graphics)(dst_bmp, &mut gfx) == 0 && gfx != 0 {
                let _ = (g.set_interpolation)(gfx, 7); // InterpolationModeHighQualityBicubic
                let _ = (g.set_pixel_offset)(gfx, 4);
                let _ = (g.draw_image_rect_i)(gfx, src_bmp, 0, 0, w as i32, h as i32);
                let _ = (g.delete_graphics)(gfx);
                ok = true;
            }
            let _ = (g.dispose_image)(dst_bmp);
        }
        let _ = (g.dispose_image)(src_bmp);

        if ok {
            Some((hbm, w, h))
        } else {
            let _ = DeleteObject(hbm);
            None
        }
    }
}

pub fn fmt_time(sec: u32) -> String {
    format!("{:02}:{:02}", sec / 60, sec % 60)
}

pub fn fmt_bytes(bytes: u64) -> String {
    if bytes < 1024 {
        format!("{bytes} B")
    } else if bytes < 1024 * 1024 {
        format!("{:.1} KB", bytes as f64 / 1024.0)
    } else if bytes < 1024 * 1024 * 1024 {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    } else {
        format!("{:.2} GB", bytes as f64 / (1024.0 * 1024.0 * 1024.0))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::write::ZlibEncoder;
    use flate2::Compression;
    use std::io::Write;

    fn make_solid_png(width: u32, height: u32) -> Vec<u8> {
        fn crc32(data: &[u8]) -> u32 {
            let mut c = 0xFFFF_FFFFu32;
            for &b in data {
                c ^= b as u32;
                for _ in 0..8 {
                    c = if (c & 1) != 0 { 0xEDB8_8320 ^ (c >> 1) } else { c >> 1 };
                }
            }
            !c
        }
        fn push_chunk(out: &mut Vec<u8>, tag: &[u8; 4], body: &[u8]) {
            out.extend_from_slice(&(body.len() as u32).to_be_bytes());
            let start = out.len();
            out.extend_from_slice(tag);
            out.extend_from_slice(body);
            let crc = crc32(&out[start..]);
            out.extend_from_slice(&crc.to_be_bytes());
        }
        let mut png = vec![137, 80, 78, 71, 13, 10, 26, 10];
        let mut ihdr = Vec::with_capacity(13);
        ihdr.extend_from_slice(&width.to_be_bytes());
        ihdr.extend_from_slice(&height.to_be_bytes());
        ihdr.extend_from_slice(&[8, 6, 0, 0, 0]); // 8-bit RGBA
        push_chunk(&mut png, b"IHDR", &ihdr);

        let mut raw = Vec::with_capacity((height * (1 + width * 4)) as usize);
        for _ in 0..height {
            raw.push(0); // filter type 0
            for _ in 0..width {
                raw.extend_from_slice(&[56, 189, 248, 255]);
            }
        }
        let mut enc = ZlibEncoder::new(Vec::new(), Compression::fast());
        enc.write_all(&raw).unwrap();
        let idat = enc.finish().unwrap();
        push_chunk(&mut png, b"IDAT", &idat);
        push_chunk(&mut png, b"IEND", &[]);
        png
    }

    #[test]
    fn test_gdiplus_decode_png_and_resize() {
        let bytes = make_solid_png(128, 128);
        let (hbm, w, h) = decode_image_to_hbitmap_max(&bytes, 64).expect("decode_image_to_hbitmap_max");
        assert_eq!(w, 64);
        assert_eq!(h, 64);
        assert!(!hbm.0.is_null());
        unsafe {
            let _ = DeleteObject(hbm);
        }
    }
}
