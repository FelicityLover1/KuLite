//! 2026 Lucide Icons (ISC License) 原生 GDI+ 抗锯齿矢量渲染引擎 & 圆角高质量位图绘制器。
//! - 零外部图形库依赖，直接动态加载 Windows 原生 gdiplus.dll
//! - 完整支持 SVG Path (M/m/L/l/H/h/V/v/C/c/S/s/Q/q/A/a/Z/z)、Circle、Rect、Line
//! - 使用 TextureBrush + FillPath 实现真正的亚像素抗锯齿圆角专辑封面与圆形头像

use std::f32::consts::PI;
use std::sync::OnceLock;
use windows::core::{PCSTR, PCWSTR};
use windows::Win32::Foundation::{COLORREF, RECT};
use windows::Win32::Graphics::Gdi::{HBITMAP, HDC};
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};

use crate::ui::theme::wide;

#[repr(C)]
struct GdiplusStartupInput {
    version: u32,
    debug_cb: usize,
    suppress_bg: i32,
    suppress_codecs: i32,
}

#[repr(C)]
pub struct GpRectF {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

pub struct GpApi {
    pub create_from_hdc: unsafe extern "system" fn(HDC, *mut usize) -> i32,
    pub delete_graphics: unsafe extern "system" fn(usize) -> i32,
    pub set_smoothing: unsafe extern "system" fn(usize, i32) -> i32,
    pub set_pixel_offset: unsafe extern "system" fn(usize, i32) -> i32,
    pub set_interpolation: unsafe extern "system" fn(usize, i32) -> i32,
    pub create_path: unsafe extern "system" fn(i32, *mut usize) -> i32,
    pub delete_path: unsafe extern "system" fn(usize) -> i32,
    pub start_figure: unsafe extern "system" fn(usize) -> i32,
    pub close_figure: unsafe extern "system" fn(usize) -> i32,
    pub add_line: unsafe extern "system" fn(usize, f32, f32, f32, f32) -> i32,
    pub add_bezier: unsafe extern "system" fn(usize, f32, f32, f32, f32, f32, f32, f32, f32) -> i32,
    pub add_arc: unsafe extern "system" fn(usize, f32, f32, f32, f32, f32, f32) -> i32,
    pub add_ellipse: unsafe extern "system" fn(usize, f32, f32, f32, f32) -> i32,
    pub create_solid: unsafe extern "system" fn(u32, *mut usize) -> i32,
    pub create_line_brush: unsafe extern "system" fn(*const GpRectF, u32, u32, i32, i32, *mut usize) -> i32,
    pub create_line_brush_angle: unsafe extern "system" fn(*const GpRectF, u32, u32, f32, i32, i32, *mut usize) -> i32,
    pub delete_brush: unsafe extern "system" fn(usize) -> i32,
    pub create_pen: unsafe extern "system" fn(u32, f32, i32, *mut usize) -> i32,
    pub set_pen_start_cap: unsafe extern "system" fn(usize, i32) -> i32,
    pub set_pen_end_cap: unsafe extern "system" fn(usize, i32) -> i32,
    pub set_pen_line_join: unsafe extern "system" fn(usize, i32) -> i32,
    pub delete_pen: unsafe extern "system" fn(usize) -> i32,
    pub fill_path: unsafe extern "system" fn(usize, usize, usize) -> i32,
    pub draw_path: unsafe extern "system" fn(usize, usize, usize) -> i32,
    pub fill_ellipse: unsafe extern "system" fn(usize, usize, f32, f32, f32, f32) -> i32,
    pub draw_ellipse: unsafe extern "system" fn(usize, usize, f32, f32, f32, f32) -> i32,
    pub draw_arc: unsafe extern "system" fn(usize, usize, f32, f32, f32, f32, f32, f32) -> i32,
    pub draw_line: unsafe extern "system" fn(usize, usize, f32, f32, f32, f32) -> i32,
    pub create_bitmap_from_hbitmap: unsafe extern "system" fn(HBITMAP, usize, *mut usize) -> i32,
    pub create_bitmap_from_stream: unsafe extern "system" fn(*mut core::ffi::c_void, *mut usize) -> i32,
    pub create_bitmap_from_scan0: unsafe extern "system" fn(i32, i32, i32, i32, *mut u8, *mut usize) -> i32,
    pub get_image_width: unsafe extern "system" fn(usize, *mut u32) -> i32,
    pub get_image_height: unsafe extern "system" fn(usize, *mut u32) -> i32,
    pub get_image_graphics: unsafe extern "system" fn(usize, *mut usize) -> i32,
    pub draw_image_rect_i: unsafe extern "system" fn(usize, usize, i32, i32, i32, i32) -> i32,
    pub dispose_image: unsafe extern "system" fn(usize) -> i32,
    pub create_texture: unsafe extern "system" fn(usize, i32, *mut usize) -> i32,
    pub scale_texture: unsafe extern "system" fn(usize, f32, f32, i32) -> i32,
    pub translate_texture: unsafe extern "system" fn(usize, f32, f32, i32) -> i32,
}

static GP_API: OnceLock<Option<GpApi>> = OnceLock::new();

#[inline]
pub fn cr_to_argb(c: COLORREF) -> u32 {
    cr_to_argb_alpha(c, 0xFF)
}

#[inline]
pub fn cr_to_argb_alpha(c: COLORREF, alpha: u8) -> u32 {
    let r = c.0 & 0xFF;
    let g = (c.0 >> 8) & 0xFF;
    let b = (c.0 >> 16) & 0xFF;
    ((alpha as u32) << 24) | (r << 16) | (g << 8) | b
}

pub fn gp() -> Option<&'static GpApi> {
    GP_API
        .get_or_init(|| unsafe {
            let lib = wide("gdiplus.dll");
            let hmod = LoadLibraryW(PCWSTR(lib.as_ptr())).ok()?;
            macro_rules! sym {
                ($name:literal) => {{
                    let p = GetProcAddress(hmod, PCSTR(concat!($name, "\0").as_ptr()))?;
                    std::mem::transmute(p)
                }};
            }
            let startup: unsafe extern "system" fn(*mut usize, *const GdiplusStartupInput, usize) -> i32 =
                sym!("GdiplusStartup");
            let mut token = 0usize;
            let input = GdiplusStartupInput {
                version: 1,
                debug_cb: 0,
                suppress_bg: 0,
                suppress_codecs: 0,
            };
            if startup(&mut token, &input, 0) != 0 {
                return None;
            }
            Some(GpApi {
                create_from_hdc: sym!("GdipCreateFromHDC"),
                delete_graphics: sym!("GdipDeleteGraphics"),
                set_smoothing: sym!("GdipSetSmoothingMode"),
                set_pixel_offset: sym!("GdipSetPixelOffsetMode"),
                set_interpolation: sym!("GdipSetInterpolationMode"),
                create_path: sym!("GdipCreatePath"),
                delete_path: sym!("GdipDeletePath"),
                start_figure: sym!("GdipStartPathFigure"),
                close_figure: sym!("GdipClosePathFigure"),
                add_line: sym!("GdipAddPathLine"),
                add_bezier: sym!("GdipAddPathBezier"),
                add_arc: sym!("GdipAddPathArc"),
                add_ellipse: sym!("GdipAddPathEllipse"),
                create_solid: sym!("GdipCreateSolidFill"),
                create_line_brush: sym!("GdipCreateLineBrushFromRect"),
                create_line_brush_angle: sym!("GdipCreateLineBrushFromRectWithAngle"),
                delete_brush: sym!("GdipDeleteBrush"),
                create_pen: sym!("GdipCreatePen1"),
                set_pen_start_cap: sym!("GdipSetPenStartCap"),
                set_pen_end_cap: sym!("GdipSetPenEndCap"),
                set_pen_line_join: sym!("GdipSetPenLineJoin"),
                delete_pen: sym!("GdipDeletePen"),
                fill_path: sym!("GdipFillPath"),
                draw_path: sym!("GdipDrawPath"),
                fill_ellipse: sym!("GdipFillEllipse"),
                draw_ellipse: sym!("GdipDrawEllipse"),
                draw_arc: sym!("GdipDrawArc"),
                draw_line: sym!("GdipDrawLine"),
                create_bitmap_from_hbitmap: sym!("GdipCreateBitmapFromHBITMAP"),
                create_bitmap_from_stream: sym!("GdipCreateBitmapFromStream"),
                create_bitmap_from_scan0: sym!("GdipCreateBitmapFromScan0"),
                get_image_width: sym!("GdipGetImageWidth"),
                get_image_height: sym!("GdipGetImageHeight"),
                get_image_graphics: sym!("GdipGetImageGraphicsContext"),
                draw_image_rect_i: sym!("GdipDrawImageRectI"),
                dispose_image: sym!("GdipDisposeImage"),
                create_texture: sym!("GdipCreateTexture"),
                scale_texture: sym!("GdipScaleTextureTransform"),
                translate_texture: sym!("GdipTranslateTextureTransform"),
            })
        })
        .as_ref()
}

pub unsafe fn gp_make_round_path(g: &GpApi, x: f32, y: f32, w: f32, h: f32, radius: f32) -> usize {
    let mut path = 0usize;
    if (g.create_path)(0, &mut path) != 0 || path == 0 {
        return 0;
    }
    let d = (radius * 2.0).min(w).min(h).max(1.0);
    let _ = (g.add_arc)(path, x, y, d, d, 180.0, 90.0);
    let _ = (g.add_arc)(path, x + w - d, y, d, d, 270.0, 90.0);
    let _ = (g.add_arc)(path, x + w - d, y + h - d, d, d, 0.0, 90.0);
    let _ = (g.add_arc)(path, x, y + h - d, d, d, 90.0, 90.0);
    let _ = (g.close_figure)(path);
    path
}

/// 2026 Lucide Icons (ISC License, Copyright (c) 2026 Lucide Icons and Contributors)
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LucideIcon {
    Play,
    Pause,
    SkipBack,
    SkipForward,
    Repeat,
    Repeat1,
    Shuffle,
    Heart,
    ThumbsDown,
    Volume2,
    Volume1,
    VolumeX,
    Radio,
    Clock,
    Search,
    Settings,
    ListMusic,
    Disc3,
    RefreshCw,
    FolderOpen,
    Trash,
    Crown,
    LogIn,
    LogOut,
    Crosshair,
    MicVocal,
    Sparkles,
    Palette,
    Headphones,
    AudioLines,
}

enum SvgElem {
    Path(&'static str),
    Circle(f32, f32, f32),
    RoundRect(f32, f32, f32, f32, f32),
    Line(f32, f32, f32, f32),
}

fn icon_elements(icon: LucideIcon) -> &'static [SvgElem] {
    use SvgElem::*;
    match icon {
        LucideIcon::Play => &[Path("M5 5a2 2 0 0 1 3.008-1.728l11.997 6.998a2 2 0 0 1 .003 3.458l-12 7A2 2 0 0 1 5 19z")],
        LucideIcon::Pause => &[RoundRect(14.0, 3.0, 5.0, 18.0, 1.0), RoundRect(5.0, 3.0, 5.0, 18.0, 1.0)],
        LucideIcon::SkipBack => &[
            Path("M17.971 4.285A2 2 0 0 1 21 6v12a2 2 0 0 1-3.029 1.715l-9.997-5.998a2 2 0 0 1-.003-3.432z"),
            Path("M3 20V4"),
        ],
        LucideIcon::SkipForward => &[
            Path("M21 4v16"),
            Path("M6.029 4.285A2 2 0 0 0 3 6v12a2 2 0 0 0 3.029 1.715l9.997-5.998a2 2 0 0 0 .003-3.432z"),
        ],
        LucideIcon::Repeat => &[
            Path("m17 2 4 4-4 4"),
            Path("M3 11v-1a4 4 0 0 1 4-4h14"),
            Path("m7 22-4-4 4-4"),
            Path("M21 13v1a4 4 0 0 1-4 4H3"),
        ],
        LucideIcon::Repeat1 => &[
            Path("m17 2 4 4-4 4"),
            Path("M3 11v-1a4 4 0 0 1 4-4h14"),
            Path("m7 22-4-4 4-4"),
            Path("M21 13v1a4 4 0 0 1-4 4H3"),
            Path("M11 10h1v4"),
        ],
        LucideIcon::Shuffle => &[
            Path("m18 14 4 4-4 4"),
            Path("m18 2 4 4-4 4"),
            Path("M2 18h1.973a4 4 0 0 0 3.3-1.7l5.454-8.6a4 4 0 0 1 3.3-1.7H22"),
            Path("M2 6h1.972a4 4 0 0 1 3.6 2.2"),
            Path("M22 18h-6.041a4 4 0 0 1-3.3-1.8l-.359-.45"),
        ],
        LucideIcon::Heart => &[Path(
            "M2 9.5a5.5 5.5 0 0 1 9.591-3.676.56.56 0 0 0 .818 0A5.49 5.49 0 0 1 22 9.5c0 2.29-1.5 4-3 5.5l-5.492 5.313a2 2 0 0 1-3 .019L5 15c-1.5-1.5-3-3.2-3-5.5",
        )],
        LucideIcon::ThumbsDown => &[
            Path("M9 18.12 10 14H4.17a2 2 0 0 1-1.92-2.56l2.33-8A2 2 0 0 1 6.5 2H20a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2h-2.76a2 2 0 0 0-1.79 1.11L12 22a3.13 3.13 0 0 1-3-3.88"),
            Path("M17 14V2"),
        ],
        LucideIcon::Volume2 => &[
            Path("M11 4.702a.705.705 0 0 0-1.203-.498L6.413 7.587A1.4 1.4 0 0 1 5.416 8H3a1 1 0 0 0-1 1v6a1 1 0 0 0 1 1h2.416a1.4 1.4 0 0 1 .997.413l3.383 3.384A.705.705 0 0 0 11 19.298z"),
            Path("M16 9a5 5 0 0 1 0 6"),
            Path("M19.364 18.364a9 9 0 0 0 0-12.728"),
        ],
        LucideIcon::Volume1 => &[
            Path("M11 4.702a.705.705 0 0 0-1.203-.498L6.413 7.587A1.4 1.4 0 0 1 5.416 8H3a1 1 0 0 0-1 1v6a1 1 0 0 0 1 1h2.416a1.4 1.4 0 0 1 .997.413l3.383 3.384A.705.705 0 0 0 11 19.298z"),
            Path("M16 9a5 5 0 0 1 0 6"),
        ],
        LucideIcon::VolumeX => &[
            Path("M11 4.702a.7.7 0 0 0-1.203-.498L6.413 7.587A1.4 1.4 0 0 1 5.416 8H3a1 1 0 0 0-1 1v6a1 1 0 0 0 1 1h2.416a1.4 1.4 0 0 1 .997.413l3.383 3.384A.7.7 0 0 0 11 19.298z"),
            Path("m16.5 14.5 5-5"),
            Path("m16.5 9.5 5 5"),
        ],
        LucideIcon::Radio => &[
            Path("M16.247 7.761a6 6 0 0 1 0 8.478"),
            Path("M19.075 4.933a10 10 0 0 1 0 14.134"),
            Path("M4.925 19.067a10 10 0 0 1 0-14.134"),
            Path("M7.753 16.239a6 6 0 0 1 0-8.478"),
            Circle(12.0, 12.0, 2.0),
        ],
        LucideIcon::Clock => &[Circle(12.0, 12.0, 10.0), Path("M12 6v6l4 2")],
        LucideIcon::Search => &[Path("m21 21-4.34-4.34"), Circle(11.0, 11.0, 8.0)],
        LucideIcon::Settings => &[
            Path("M9.671 4.136a2.34 2.34 0 0 1 4.659 0 2.34 2.34 0 0 0 3.319 1.915 2.34 2.34 0 0 1 2.33 4.033 2.34 2.34 0 0 0 0 3.831 2.34 2.34 0 0 1-2.33 4.033 2.34 2.34 0 0 0-3.319 1.915 2.34 2.34 0 0 1-4.659 0 2.34 2.34 0 0 0-3.32-1.915 2.34 2.34 0 0 1-2.33-4.033 2.34 2.34 0 0 0 0-3.831A2.34 2.34 0 0 1 6.35 6.051a2.34 2.34 0 0 0 3.319-1.915"),
            Circle(12.0, 12.0, 3.0),
        ],
        LucideIcon::ListMusic => &[
            Path("M16 5H3"),
            Path("M11 12H3"),
            Path("M11 19H3"),
            Path("M21 16V5"),
            Circle(18.0, 16.0, 3.0),
        ],
        LucideIcon::Disc3 => &[
            Circle(12.0, 12.0, 10.0),
            Path("M6 12c0-1.7.7-3.2 1.8-4.2"),
            Circle(12.0, 12.0, 2.0),
            Path("M18 12c0 1.7-.7 3.2-1.8 4.2"),
        ],
        LucideIcon::RefreshCw => &[
            Path("M3 12a9 9 0 0 1 9-9 9.75 9.75 0 0 1 6.74 2.74L21 8"),
            Path("M21 3v5h-5"),
            Path("M21 12a9 9 0 0 1-9 9 9.75 9.75 0 0 1-6.74-2.74L3 16"),
            Path("M8 16H3v5"),
        ],
        LucideIcon::FolderOpen => &[Path(
            "m6 14 1.5-2.9A2 2 0 0 1 9.24 10H20a2 2 0 0 1 1.94 2.5l-1.54 6a2 2 0 0 1-1.95 1.5H4a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2h3.9a2 2 0 0 1 1.69.9l.81 1.2a2 2 0 0 0 1.67.9H18a2 2 0 0 1 2 2v2",
        )],
        LucideIcon::Trash => &[
            Path("M10 11v6"),
            Path("M14 11v6"),
            Path("M19 6v14a2 2 0 0 1-2 2H7a2 2 0 0 1-2-2V6"),
            Path("M3 6h18"),
            Path("M8 6V4a2 2 0 0 1 2-2h4a2 2 0 0 1 2 2v2"),
        ],
        LucideIcon::Crown => &[
            Path("M11.562 3.266a.5.5 0 0 1 .876 0L15.39 8.87a1 1 0 0 0 1.516.294L21.183 5.5a.5.5 0 0 1 .798.519l-2.834 10.246a1 1 0 0 1-.956.734H5.81a1 1 0 0 1-.957-.734L2.02 6.02a.5.5 0 0 1 .798-.519l4.276 3.664a1 1 0 0 0 1.516-.294z"),
            Path("M5 21h14"),
        ],
        LucideIcon::LogIn => &[
            Path("m10 17 5-5-5-5"),
            Path("M15 12H3"),
            Path("M15 3h4a2 2 0 0 1 2 2v14a2 2 0 0 1-2 2h-4"),
        ],
        LucideIcon::LogOut => &[
            Path("m16 17 5-5-5-5"),
            Path("M21 12H9"),
            Path("M9 21H5a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2h4"),
        ],
        LucideIcon::Crosshair => &[
            Circle(12.0, 12.0, 10.0),
            Line(22.0, 12.0, 18.0, 12.0),
            Line(6.0, 12.0, 2.0, 12.0),
            Line(12.0, 6.0, 12.0, 2.0),
            Line(12.0, 22.0, 12.0, 18.0),
        ],
        LucideIcon::MicVocal => &[
            Path("m11 7.601-5.994 8.19a1 1 0 0 0 .1 1.298l.817.818a1 1 0 0 0 1.314.087L15.09 12"),
            Path("M16.5 21.174C15.5 20.5 14.372 20 13 20c-2.058 0-3.928 2.356-6 2s-2.775-3.369-1.5-4.5"),
            Circle(16.0, 7.0, 5.0),
        ],
        LucideIcon::Sparkles => &[
            Path("M11.017 2.814a1 1 0 0 1 1.966 0l1.051 5.558a2 2 0 0 0 1.594 1.594l5.558 1.051a1 1 0 0 1 0 1.966l-5.558 1.051a2 2 0 0 0-1.594 1.594l-1.051 5.558a1 1 0 0 1-1.966 0l-1.051-5.558a2 2 0 0 0-1.594-1.594l-5.558-1.051a1 1 0 0 1 0-1.966l5.558-1.051a2 2 0 0 0 1.594-1.594z"),
            Path("M20 2v4"),
            Path("M22 4h-4"),
            Circle(4.0, 20.0, 2.0),
        ],
        LucideIcon::Palette => &[
            Path("M12 22a1 1 0 0 1 0-20 10 9 0 0 1 10 9 5 5 0 0 1-5 5h-2.25a1.75 1.75 0 0 0-1.4 2.8l.3.4a1.75 1.75 0 0 1-1.4 2.8z"),
            Circle(13.5, 6.5, 0.8),
            Circle(17.5, 10.5, 0.8),
            Circle(6.5, 12.5, 0.8),
            Circle(8.5, 7.5, 0.8),
        ],
        LucideIcon::Headphones => &[Path(
            "M3 14h3a2 2 0 0 1 2 2v3a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2v-7a9 9 0 0 1 18 0v7a2 2 0 0 1-2 2h-1a2 2 0 0 1-2-2v-3a2 2 0 0 1 2-2h3",
        )],
        LucideIcon::AudioLines => &[
            Path("M2 10v3"),
            Path("M6 6v11"),
            Path("M10 3v18"),
            Path("M14 8v7"),
            Path("M18 5v13"),
            Path("M22 10v3"),
        ],
    }
}

struct PathScanner<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> PathScanner<'a> {
    fn new(s: &'a str) -> Self {
        Self { bytes: s.as_bytes(), pos: 0 }
    }

    fn skip_sep(&mut self) {
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            if b == b' ' || b == b',' || b == b'\t' || b == b'\r' || b == b'\n' {
                self.pos += 1;
            } else {
                break;
            }
        }
    }

    fn peek_cmd(&mut self) -> Option<u8> {
        self.skip_sep();
        let b = *self.bytes.get(self.pos)?;
        if b.is_ascii_alphabetic() {
            Some(b)
        } else {
            None
        }
    }

    fn next_cmd(&mut self) -> Option<u8> {
        let c = self.peek_cmd()?;
        self.pos += 1;
        Some(c)
    }

    fn has_number(&mut self) -> bool {
        self.skip_sep();
        matches!(
            self.bytes.get(self.pos),
            Some(b'0'..=b'9' | b'.' | b'+' | b'-')
        )
    }

    fn next_num(&mut self) -> Option<f32> {
        self.skip_sep();
        let start = self.pos;
        if self.pos >= self.bytes.len() {
            return None;
        }
        if matches!(self.bytes[self.pos], b'+' | b'-') {
            self.pos += 1;
        }
        let mut seen_dot = false;
        let mut seen_digit = false;
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            if b.is_ascii_digit() {
                seen_digit = true;
                self.pos += 1;
            } else if b == b'.' && !seen_dot {
                seen_dot = true;
                self.pos += 1;
            } else {
                break;
            }
        }
        if !seen_digit {
            self.pos = start;
            return None;
        }
        if self.pos < self.bytes.len() && matches!(self.bytes[self.pos], b'e' | b'E') {
            let exp_start = self.pos;
            self.pos += 1;
            if self.pos < self.bytes.len() && matches!(self.bytes[self.pos], b'+' | b'-') {
                self.pos += 1;
            }
            let d_start = self.pos;
            while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_digit() {
                self.pos += 1;
            }
            if self.pos == d_start {
                self.pos = exp_start;
            }
        }
        std::str::from_utf8(&self.bytes[start..self.pos]).ok()?.parse::<f32>().ok()
    }

    fn next_flag(&mut self) -> Option<bool> {
        self.skip_sep();
        let b = *self.bytes.get(self.pos)?;
        if b == b'0' || b == b'1' {
            self.pos += 1;
            Some(b == b'1')
        } else {
            None
        }
    }
}

/// W3C SVG 1.1 F.6.5-F.6.6 椭圆弧精确转为 1~4 段三次贝塞尔曲线并写入 GDI+ Path
unsafe fn add_svg_arc_to_path(
    g: &GpApi,
    path: usize,
    tx: impl Fn(f32) -> f32,
    ty: impl Fn(f32) -> f32,
    x1: f32,
    y1: f32,
    rx_in: f32,
    ry_in: f32,
    x_rot_deg: f32,
    large_arc: bool,
    sweep: bool,
    x2: f32,
    y2: f32,
) {
    if (x1 - x2).abs() < 1e-5 && (y1 - y2).abs() < 1e-5 {
        return;
    }
    let mut rx = rx_in.abs();
    let mut ry = ry_in.abs();
    if rx < 1e-5 || ry < 1e-5 {
        let _ = (g.add_line)(path, tx(x1), ty(y1), tx(x2), ty(y2));
        return;
    }

    let phi = x_rot_deg.to_radians();
    let cos_p = phi.cos();
    let sin_p = phi.sin();

    let dx2 = (x1 - x2) * 0.5;
    let dy2 = (y1 - y2) * 0.5;
    let x1p = cos_p * dx2 + sin_p * dy2;
    let y1p = -sin_p * dx2 + cos_p * dy2;

    let mut rx2 = rx * rx;
    let mut ry2 = ry * ry;
    let x1p2 = x1p * x1p;
    let y1p2 = y1p * y1p;

    let lambda = x1p2 / rx2 + y1p2 / ry2;
    if lambda > 1.0 {
        let s = lambda.sqrt();
        rx *= s;
        ry *= s;
        rx2 = rx * rx;
        ry2 = ry * ry;
    }

    let sign = if large_arc == sweep { -1.0 } else { 1.0 };
    let num = (rx2 * ry2 - rx2 * y1p2 - ry2 * x1p2).max(0.0);
    let den = (rx2 * y1p2 + ry2 * x1p2).max(1e-9);
    let coef = sign * (num / den).sqrt();
    let cxp = coef * (rx * y1p / ry);
    let cyp = coef * (-ry * x1p / rx);

    let cx = cos_p * cxp - sin_p * cyp + (x1 + x2) * 0.5;
    let cy = sin_p * cxp + cos_p * cyp + (y1 + y2) * 0.5;

    let vec_angle = |ux: f32, uy: f32, vx: f32, vy: f32| -> f32 {
        let dot = ux * vx + uy * vy;
        let len = ((ux * ux + uy * uy) * (vx * vx + vy * vy)).sqrt().max(1e-9);
        let a = (dot / len).clamp(-1.0, 1.0).acos();
        if ux * vy - uy * vx < 0.0 { -a } else { a }
    };

    let ux = (x1p - cxp) / rx;
    let uy = (y1p - cyp) / ry;
    let vx = (-x1p - cxp) / rx;
    let vy = (-y1p - cyp) / ry;

    let theta1 = vec_angle(1.0, 0.0, ux, uy);
    let mut dtheta = vec_angle(ux, uy, vx, vy);
    if !sweep && dtheta > 0.0 {
        dtheta -= 2.0 * PI;
    } else if sweep && dtheta < 0.0 {
        dtheta += 2.0 * PI;
    }

    let segs = ((dtheta.abs() / (PI * 0.5)).ceil() as i32).max(1);
    let delta = dtheta / segs as f32;
    let alpha = (4.0 / 3.0) * (delta * 0.25).tan();

    let pt = |t: f32| -> (f32, f32) {
        let ct = t.cos();
        let st = t.sin();
        (
            cx + cos_p * rx * ct - sin_p * ry * st,
            cy + sin_p * rx * ct + cos_p * ry * st,
        )
    };
    let deriv = |t: f32| -> (f32, f32) {
        let ct = t.cos();
        let st = t.sin();
        (
            -cos_p * rx * st - sin_p * ry * ct,
            -sin_p * rx * st + cos_p * ry * ct,
        )
    };

    let mut t0 = theta1;
    for _ in 0..segs {
        let t1 = t0 + delta;
        let (p0x, p0y) = pt(t0);
        let (p3x, p3y) = pt(t1);
        let (d0x, d0y) = deriv(t0);
        let (d1x, d1y) = deriv(t1);
        let p1x = p0x + alpha * d0x;
        let p1y = p0y + alpha * d0y;
        let p2x = p3x - alpha * d1x;
        let p2y = p3y - alpha * d1y;
        let _ = (g.add_bezier)(
            path,
            tx(p0x),
            ty(p0y),
            tx(p1x),
            ty(p1y),
            tx(p2x),
            ty(p2y),
            tx(p3x),
            ty(p3y),
        );
        t0 = t1;
    }
}

unsafe fn append_svg_path_d(g: &GpApi, path: usize, d: &str, ox: f32, oy: f32, scale: f32) -> bool {
    let tx = |v: f32| ox + v * scale;
    let ty = |v: f32| oy + v * scale;
    let mut sc = PathScanner::new(d);
    let mut cur_x = 0.0f32;
    let mut cur_y = 0.0f32;
    let mut start_x = 0.0f32;
    let mut start_y = 0.0f32;
    let mut last_ctrl_x = 0.0f32;
    let mut last_ctrl_y = 0.0f32;
    let mut prev_cmd = 0u8;
    let mut cmd = 0u8;

    loop {
        if let Some(c) = sc.next_cmd() {
            cmd = c;
        } else if cmd == 0 || !sc.has_number() {
            break;
        }

        match cmd {
            b'M' | b'm' => {
                let (Some(nx), Some(ny)) = (sc.next_num(), sc.next_num()) else {
                    return false;
                };
                if cmd == b'm' && prev_cmd != 0 {
                    cur_x += nx;
                    cur_y += ny;
                } else {
                    cur_x = nx;
                    cur_y = ny;
                }
                start_x = cur_x;
                start_y = cur_y;
                let _ = (g.start_figure)(path);
                prev_cmd = cmd;
                // 后续隐式坐标对转为 L/l
                cmd = if cmd == b'm' { b'l' } else { b'L' };
            }
            b'L' | b'l' => {
                let (Some(nx), Some(ny)) = (sc.next_num(), sc.next_num()) else {
                    return false;
                };
                let (ex, ey) = if cmd == b'l' { (cur_x + nx, cur_y + ny) } else { (nx, ny) };
                let _ = (g.add_line)(path, tx(cur_x), ty(cur_y), tx(ex), ty(ey));
                cur_x = ex;
                cur_y = ey;
                prev_cmd = cmd;
            }
            b'H' | b'h' => {
                let Some(nx) = sc.next_num() else { return false };
                let ex = if cmd == b'h' { cur_x + nx } else { nx };
                let _ = (g.add_line)(path, tx(cur_x), ty(cur_y), tx(ex), ty(cur_y));
                cur_x = ex;
                prev_cmd = cmd;
            }
            b'V' | b'v' => {
                let Some(ny) = sc.next_num() else { return false };
                let ey = if cmd == b'v' { cur_y + ny } else { ny };
                let _ = (g.add_line)(path, tx(cur_x), ty(cur_y), tx(cur_x), ty(ey));
                cur_y = ey;
                prev_cmd = cmd;
            }
            b'C' | b'c' => {
                let (Some(x1), Some(y1), Some(x2), Some(y2), Some(x), Some(y)) = (
                    sc.next_num(),
                    sc.next_num(),
                    sc.next_num(),
                    sc.next_num(),
                    sc.next_num(),
                    sc.next_num(),
                ) else {
                    return false;
                };
                let (c1x, c1y, c2x, c2y, ex, ey) = if cmd == b'c' {
                    (cur_x + x1, cur_y + y1, cur_x + x2, cur_y + y2, cur_x + x, cur_y + y)
                } else {
                    (x1, y1, x2, y2, x, y)
                };
                let _ = (g.add_bezier)(
                    path,
                    tx(cur_x),
                    ty(cur_y),
                    tx(c1x),
                    ty(c1y),
                    tx(c2x),
                    ty(c2y),
                    tx(ex),
                    ty(ey),
                );
                last_ctrl_x = c2x;
                last_ctrl_y = c2y;
                cur_x = ex;
                cur_y = ey;
                prev_cmd = cmd;
            }
            b'S' | b's' => {
                let (Some(x2), Some(y2), Some(x), Some(y)) = (sc.next_num(), sc.next_num(), sc.next_num(), sc.next_num())
                else {
                    return false;
                };
                let (c1x, c1y) = if matches!(prev_cmd, b'C' | b'c' | b'S' | b's') {
                    (2.0 * cur_x - last_ctrl_x, 2.0 * cur_y - last_ctrl_y)
                } else {
                    (cur_x, cur_y)
                };
                let (c2x, c2y, ex, ey) = if cmd == b's' {
                    (cur_x + x2, cur_y + y2, cur_x + x, cur_y + y)
                } else {
                    (x2, y2, x, y)
                };
                let _ = (g.add_bezier)(
                    path,
                    tx(cur_x),
                    ty(cur_y),
                    tx(c1x),
                    ty(c1y),
                    tx(c2x),
                    ty(c2y),
                    tx(ex),
                    ty(ey),
                );
                last_ctrl_x = c2x;
                last_ctrl_y = c2y;
                cur_x = ex;
                cur_y = ey;
                prev_cmd = cmd;
            }
            b'Q' | b'q' => {
                let (Some(qx), Some(qy), Some(x), Some(y)) = (sc.next_num(), sc.next_num(), sc.next_num(), sc.next_num())
                else {
                    return false;
                };
                let (cx, cy, ex, ey) = if cmd == b'q' {
                    (cur_x + qx, cur_y + qy, cur_x + x, cur_y + y)
                } else {
                    (qx, qy, x, y)
                };
                let c1x = cur_x + (2.0 / 3.0) * (cx - cur_x);
                let c1y = cur_y + (2.0 / 3.0) * (cy - cur_y);
                let c2x = ex + (2.0 / 3.0) * (cx - ex);
                let c2y = ey + (2.0 / 3.0) * (cy - ey);
                let _ = (g.add_bezier)(
                    path,
                    tx(cur_x),
                    ty(cur_y),
                    tx(c1x),
                    ty(c1y),
                    tx(c2x),
                    ty(c2y),
                    tx(ex),
                    ty(ey),
                );
                last_ctrl_x = cx;
                last_ctrl_y = cy;
                cur_x = ex;
                cur_y = ey;
                prev_cmd = cmd;
            }
            b'A' | b'a' => {
                let (Some(rx), Some(ry), Some(rot), Some(la), Some(sw), Some(x), Some(y)) = (
                    sc.next_num(),
                    sc.next_num(),
                    sc.next_num(),
                    sc.next_flag(),
                    sc.next_flag(),
                    sc.next_num(),
                    sc.next_num(),
                ) else {
                    return false;
                };
                let (ex, ey) = if cmd == b'a' { (cur_x + x, cur_y + y) } else { (x, y) };
                add_svg_arc_to_path(g, path, tx, ty, cur_x, cur_y, rx, ry, rot, la, sw, ex, ey);
                cur_x = ex;
                cur_y = ey;
                prev_cmd = cmd;
            }
            b'Z' | b'z' => {
                let _ = (g.close_figure)(path);
                cur_x = start_x;
                cur_y = start_y;
                prev_cmd = cmd;
                cmd = 0;
            }
            _ => return false,
        }
    }
    true
}

/// 在指定矩形中心绘制 2026 Lucide 抗锯齿矢量图标（支持描边与可选实心填充）
pub fn draw_lucide_icon(
    hdc: HDC,
    icon: LucideIcon,
    x: f32,
    y: f32,
    size: f32,
    color: COLORREF,
    stroke_w: f32,
    filled: bool,
) {
    let Some(g) = gp() else { return };
    if size <= 1.0 {
        return;
    }
    unsafe {
        let mut gfx = 0usize;
        if (g.create_from_hdc)(hdc, &mut gfx) != 0 || gfx == 0 {
            return;
        }
        let _ = (g.set_smoothing)(gfx, 4); // SmoothingModeAntiAlias
        let _ = (g.set_pixel_offset)(gfx, 4); // PixelOffsetModeHighQuality

        let scale = size / 24.0;
        let argb = cr_to_argb(color);
        let mut pen = 0usize;
        let pen_w = (stroke_w * (size / 20.0).clamp(0.8, 1.5)).max(1.25);
        if (g.create_pen)(argb, pen_w, 2, &mut pen) == 0 && pen != 0 {
            let _ = (g.set_pen_start_cap)(pen, 2); // LineCapRound
            let _ = (g.set_pen_end_cap)(pen, 2); // LineCapRound
            let _ = (g.set_pen_line_join)(pen, 2); // LineJoinRound
        }
        let mut fill_br = 0usize;
        if filled {
            let _ = (g.create_solid)(argb, &mut fill_br);
        }

        for elem in icon_elements(icon) {
            match *elem {
                SvgElem::Path(d) => {
                    let mut path = 0usize;
                    if (g.create_path)(0, &mut path) == 0 && path != 0 {
                        if append_svg_path_d(g, path, d, x, y, scale) {
                            if fill_br != 0 {
                                let _ = (g.fill_path)(gfx, fill_br, path);
                            }
                            if pen != 0 {
                                let _ = (g.draw_path)(gfx, pen, path);
                            }
                        }
                        let _ = (g.delete_path)(path);
                    }
                }
                SvgElem::Circle(cx, cy, r) => {
                    let ex = x + (cx - r) * scale;
                    let ey = y + (cy - r) * scale;
                    let ed = r * 2.0 * scale;
                    if fill_br != 0 || r <= 1.0 {
                        let br = if fill_br != 0 {
                            fill_br
                        } else {
                            let mut tmp = 0usize;
                            let _ = (g.create_solid)(argb, &mut tmp);
                            tmp
                        };
                        if br != 0 {
                            let _ = (g.fill_ellipse)(gfx, br, ex, ey, ed, ed);
                            if br != fill_br {
                                let _ = (g.delete_brush)(br);
                            }
                        }
                    } else if pen != 0 {
                        let _ = (g.draw_ellipse)(gfx, pen, ex, ey, ed, ed);
                    }
                }
                SvgElem::RoundRect(rx, ry, rw, rh, rad) => {
                    let path = gp_make_round_path(
                        g,
                        x + rx * scale,
                        y + ry * scale,
                        rw * scale,
                        rh * scale,
                        (rad * scale).max(1.0),
                    );
                    if path != 0 {
                        if fill_br != 0 {
                            let _ = (g.fill_path)(gfx, fill_br, path);
                        }
                        if pen != 0 {
                            let _ = (g.draw_path)(gfx, pen, path);
                        }
                        let _ = (g.delete_path)(path);
                    }
                }
                SvgElem::Line(x1, y1, x2, y2) => {
                    if pen != 0 {
                        let _ = (g.draw_line)(
                            gfx,
                            pen,
                            x + x1 * scale,
                            y + y1 * scale,
                            x + x2 * scale,
                            y + y2 * scale,
                        );
                    }
                }
            }
        }

        if fill_br != 0 {
            let _ = (g.delete_brush)(fill_br);
        }
        if pen != 0 {
            let _ = (g.delete_pen)(pen);
        }
        let _ = (g.delete_graphics)(gfx);
    }
}

/// 亚像素抗锯齿绘制圆角/圆形位图（基于 GDI+ TextureBrush + FillPath，绝无锯齿毛边），支持自动 Center-Crop 铺满
pub fn draw_rounded_hbitmap(
    hdc: HDC,
    hbm: HBITMAP,
    src_w: u32,
    src_h: u32,
    rc: &RECT,
    radius: f32,
    border_argb: Option<u32>,
    border_w: f32,
) -> bool {
    if hbm.0.is_null() || src_w == 0 || src_h == 0 {
        return false;
    }
    let dw = (rc.right - rc.left) as f32;
    let dh = (rc.bottom - rc.top) as f32;
    if dw <= 1.0 || dh <= 1.0 {
        return false;
    }
    let Some(g) = gp() else { return false };
    unsafe {
        let mut gp_bmp = 0usize;
        if (g.create_bitmap_from_hbitmap)(hbm, 0, &mut gp_bmp) != 0 || gp_bmp == 0 {
            return false;
        }
        let mut gfx = 0usize;
        if (g.create_from_hdc)(hdc, &mut gfx) != 0 || gfx == 0 {
            let _ = (g.dispose_image)(gp_bmp);
            return false;
        }
        let _ = (g.set_smoothing)(gfx, 4);
        let _ = (g.set_pixel_offset)(gfx, 4);
        let _ = (g.set_interpolation)(gfx, 7); // InterpolationModeHighQualityBicubic

        // Center-crop 等比铺满目标矩形
        let sw = src_w as f32;
        let sh = src_h as f32;
        let scale = (dw / sw).max(dh / sh);
        let scaled_w = sw * scale;
        let scaled_h = sh * scale;
        let dx = rc.left as f32 + (dw - scaled_w) * 0.5;
        let dy = rc.top as f32 + (dh - scaled_h) * 0.5;

        let mut tex = 0usize;
        let mut ok = false;
        if (g.create_texture)(gp_bmp, 4, &mut tex) == 0 && tex != 0 {
            let _ = (g.scale_texture)(tex, scale, scale, 1);
            let _ = (g.translate_texture)(tex, dx, dy, 1);

            let path = if radius >= dw.min(dh) * 0.49 {
                let mut p = 0usize;
                if (g.create_path)(0, &mut p) == 0 && p != 0 {
                    let _ = (g.add_ellipse)(p, rc.left as f32, rc.top as f32, dw, dh);
                }
                p
            } else {
                gp_make_round_path(g, rc.left as f32, rc.top as f32, dw, dh, radius)
            };

            if path != 0 {
                let _ = (g.fill_path)(gfx, tex, path);
                if let Some(bargb) = border_argb {
                    let mut pen = 0usize;
                    if (g.create_pen)(bargb, border_w, 2, &mut pen) == 0 && pen != 0 {
                        let _ = (g.draw_path)(gfx, pen, path);
                        let _ = (g.delete_pen)(pen);
                    }
                }
                let _ = (g.delete_path)(path);
                ok = true;
            }
            let _ = (g.delete_brush)(tex);
        }

        let _ = (g.delete_graphics)(gfx);
        let _ = (g.dispose_image)(gp_bmp);
        ok
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Graphics::Gdi::*;

    #[test]
    fn test_all_lucide_icons_render_and_parse_cleanly() {
        let g = gp().expect("gdiplus.dll should load on Windows");
        let all = [
            LucideIcon::Play,
            LucideIcon::Pause,
            LucideIcon::SkipBack,
            LucideIcon::SkipForward,
            LucideIcon::Repeat,
            LucideIcon::Repeat1,
            LucideIcon::Shuffle,
            LucideIcon::Heart,
            LucideIcon::ThumbsDown,
            LucideIcon::Volume2,
            LucideIcon::Volume1,
            LucideIcon::VolumeX,
            LucideIcon::Radio,
            LucideIcon::Clock,
            LucideIcon::Search,
            LucideIcon::Settings,
            LucideIcon::ListMusic,
            LucideIcon::Disc3,
            LucideIcon::RefreshCw,
            LucideIcon::FolderOpen,
            LucideIcon::Trash,
            LucideIcon::Crown,
            LucideIcon::LogIn,
            LucideIcon::LogOut,
            LucideIcon::Crosshair,
            LucideIcon::MicVocal,
            LucideIcon::Sparkles,
            LucideIcon::Palette,
            LucideIcon::Headphones,
            LucideIcon::AudioLines,
        ];
        unsafe {
            let screen = GetDC(None);
            let mem = CreateCompatibleDC(screen);
            let bm = CreateCompatibleBitmap(screen, 48, 48);
            let old = SelectObject(mem, bm);

            for icon in all {
                for elem in icon_elements(icon) {
                    if let SvgElem::Path(d) = elem {
                        let mut path = 0usize;
                        assert_eq!((g.create_path)(0, &mut path), 0);
                        assert!(append_svg_path_d(g, path, d, 0.0, 0.0, 1.0), "Failed parsing SVG path for {icon:?}: {d}");
                        let _ = (g.delete_path)(path);
                    }
                }
                draw_lucide_icon(mem, icon, 8.0, 8.0, 24.0, COLORREF(0x00FF8800), 2.0, false);
            }

            SelectObject(mem, old);
            let _ = DeleteObject(bm);
            let _ = DeleteDC(mem);
            ReleaseDC(None, screen);
        }
    }
}
