//! GDI+ 绘图辅助：统一字体、抗锯齿圆角、圆环、折线、文本排版
//!
//! 主窗口与悬浮卡片共用，替代 GDI 默认字体（System 位图字体）绘制。

use windows::core::PCWSTR;
use windows::Win32::Graphics::Gdi::HDC;
use windows::Win32::Graphics::GdiPlus::*;

/// 绘制上下文（包装 GpGraphics，Drop 时释放）
pub struct Gfx {
    g: *mut GpGraphics,
}

impl Gfx {
    /// 由 HDC 创建绘图上下文。`clear_type` 用于不透明窗口（主窗口），
    /// 分层/透明窗口（悬浮卡片）用灰度抗锯齿避免彩边。
    pub unsafe fn new(hdc: HDC, clear_type: bool) -> Option<Self> {
        let mut g: *mut GpGraphics = std::ptr::null_mut();
        if GdipCreateFromHDC(hdc, &mut g).0 != 0 || g.is_null() {
            return None;
        }
        let _ = GdipSetSmoothingMode(g, SmoothingModeAntiAlias);
        let _ = GdipSetPixelOffsetMode(g, PixelOffsetModeHighQuality);
        let _ = GdipSetTextRenderingHint(
            g,
            if clear_type {
                TextRenderingHintClearTypeGridFit
            } else {
                TextRenderingHintAntiAliasGridFit
            },
        );
        Some(Gfx { g })
    }

    unsafe fn make_pen(&self, argb: u32, width: f32, round: bool) -> *mut GpPen {
        let mut pen: *mut GpPen = std::ptr::null_mut();
        if GdipCreatePen1(argb, width, UnitPixel, &mut pen).0 != 0 || pen.is_null() {
            return std::ptr::null_mut();
        }
        if round {
            let _ = GdipSetPenStartCap(pen, LineCapRound);
            let _ = GdipSetPenEndCap(pen, LineCapRound);
            let _ = GdipSetPenLineJoin(pen, LineJoinRound);
        }
        pen
    }

    pub unsafe fn fill_rect(&self, x: f32, y: f32, w: f32, h: f32, argb: u32) {
        let mut b: *mut GpSolidFill = std::ptr::null_mut();
        if GdipCreateSolidFill(argb, &mut b).0 == 0 && !b.is_null() {
            let _ = GdipFillRectangle(self.g, b as *mut GpBrush, x, y, w, h);
            let _ = GdipDeleteBrush(b as *mut GpBrush);
        }
    }

    pub unsafe fn fill_round(&self, x: f32, y: f32, w: f32, h: f32, radius: f32, argb: u32) {
        let path = round_path(x, y, w, h, radius);
        if path.is_null() {
            return;
        }
        let mut b: *mut GpSolidFill = std::ptr::null_mut();
        if GdipCreateSolidFill(argb, &mut b).0 == 0 && !b.is_null() {
            let _ = GdipFillPath(self.g, b as *mut GpBrush, path);
            let _ = GdipDeleteBrush(b as *mut GpBrush);
        }
        let _ = GdipDeletePath(path);
    }

    pub unsafe fn stroke_round(
        &self,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        radius: f32,
        line_width: f32,
        argb: u32,
    ) {
        let path = round_path(x, y, w, h, radius);
        if path.is_null() {
            return;
        }
        let pen = self.make_pen(argb, line_width, false);
        if !pen.is_null() {
            let _ = GdipDrawPath(self.g, pen, path);
            let _ = GdipDeletePen(pen);
        }
        let _ = GdipDeletePath(path);
    }

    pub unsafe fn fill_circle(&self, cx: f32, cy: f32, r: f32, argb: u32) {
        let mut b: *mut GpSolidFill = std::ptr::null_mut();
        if GdipCreateSolidFill(argb, &mut b).0 == 0 && !b.is_null() {
            let _ = GdipFillEllipse(self.g, b as *mut GpBrush, cx - r, cy - r, r * 2.0, r * 2.0);
            let _ = GdipDeleteBrush(b as *mut GpBrush);
        }
    }

    /// 画圆弧（角度：0°=3 点方向，顺时针递增；start=-90 从顶部开始）
    pub unsafe fn arc(
        &self,
        cx: f32,
        cy: f32,
        r: f32,
        start_deg: f32,
        sweep_deg: f32,
        width: f32,
        argb: u32,
        round_cap: bool,
    ) {
        let pen = self.make_pen(argb, width, round_cap);
        if pen.is_null() {
            return;
        }
        let _ = GdipDrawArc(self.g, pen, cx - r, cy - r, r * 2.0, r * 2.0, start_deg, sweep_deg);
        let _ = GdipDeletePen(pen);
    }

    pub unsafe fn line(&self, x1: f32, y1: f32, x2: f32, y2: f32, width: f32, argb: u32) {
        let pen = self.make_pen(argb, width, false);
        if pen.is_null() {
            return;
        }
        let _ = GdipDrawLine(self.g, pen, x1, y1, x2, y2);
        let _ = GdipDeletePen(pen);
    }

    pub unsafe fn polyline(&self, pts: &[PointF], width: f32, argb: u32) {
        if pts.len() < 2 {
            return;
        }
        let pen = self.make_pen(argb, width, true);
        if pen.is_null() {
            return;
        }
        let _ = GdipDrawLines(self.g, pen, pts.as_ptr(), pts.len() as i32);
        let _ = GdipDeletePen(pen);
    }

    pub unsafe fn fill_polygon(&self, pts: &[PointF], argb: u32) {
        if pts.len() < 3 {
            return;
        }
        let mut path: *mut GpPath = std::ptr::null_mut();
        if GdipCreatePath(FillModeWinding, &mut path).0 != 0 || path.is_null() {
            return;
        }
        let _ = GdipAddPathLine2(path, pts.as_ptr(), pts.len() as i32);
        let _ = GdipClosePathFigure(path);
        let mut b: *mut GpSolidFill = std::ptr::null_mut();
        if GdipCreateSolidFill(argb, &mut b).0 == 0 && !b.is_null() {
            let _ = GdipFillPath(self.g, b as *mut GpBrush, path);
            let _ = GdipDeleteBrush(b as *mut GpBrush);
        }
        let _ = GdipDeletePath(path);
    }

    /// 文本测量（单行，返回宽高）
    pub unsafe fn measure(&self, text: &str, px: f32, bold: bool) -> (f32, f32) {
        let wide: Vec<u16> = text.encode_utf16().collect();
        let (font, family) = match make_font(px, bold) {
            Some(v) => v,
            None => return (0.0, 0.0),
        };
        let fmt = make_format(StringAlignmentNear, StringAlignmentNear);
        let layout = RectF { X: 0.0, Y: 0.0, Width: 10000.0, Height: 1000.0 };
        let mut bb = RectF::default();
        if !fmt.is_null() {
            let _ = GdipMeasureString(
                self.g,
                PCWSTR(wide.as_ptr()),
                wide.len() as i32,
                font,
                &layout,
                fmt,
                &mut bb,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            );
            let _ = GdipDeleteStringFormat(fmt);
        }
        let _ = GdipDeleteFont(font);
        let _ = GdipDeleteFontFamily(family);
        (bb.Width, bb.Height)
    }

    /// 单行文本（支持水平/垂直对齐与省略号）
    #[allow(clippy::too_many_arguments)]
    pub unsafe fn text(
        &self,
        text: &str,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        px: f32,
        bold: bool,
        argb: u32,
        h_align: StringAlignment,
        v_align: StringAlignment,
    ) {
        if text.is_empty() || w <= 0.0 || h <= 0.0 {
            return;
        }
        let wide: Vec<u16> = text.encode_utf16().collect();
        let (font, family) = match make_font(px, bold) {
            Some(v) => v,
            None => return,
        };
        let fmt = make_format(h_align, v_align);
        let mut brush: *mut GpSolidFill = std::ptr::null_mut();
        if GdipCreateSolidFill(argb, &mut brush).0 == 0 && !brush.is_null() {
            if !fmt.is_null() {
                let rect = RectF { X: x, Y: y, Width: w, Height: h };
                let _ = GdipDrawString(
                    self.g,
                    PCWSTR(wide.as_ptr()),
                    wide.len() as i32,
                    font,
                    &rect,
                    fmt,
                    brush as *const GpBrush,
                );
            }
            let _ = GdipDeleteBrush(brush as *mut GpBrush);
        }
        if !fmt.is_null() {
            let _ = GdipDeleteStringFormat(fmt);
        }
        let _ = GdipDeleteFont(font);
        let _ = GdipDeleteFontFamily(family);
    }
}

impl Drop for Gfx {
    fn drop(&mut self) {
        unsafe {
            if !self.g.is_null() {
                let _ = GdipDeleteGraphics(self.g);
            }
        }
    }
}

unsafe fn round_path(x: f32, y: f32, w: f32, h: f32, radius: f32) -> *mut GpPath {
    let r = radius.min(w / 2.0).min(h / 2.0).max(0.0);
    let mut p: *mut GpPath = std::ptr::null_mut();
    if GdipCreatePath(FillModeWinding, &mut p).0 != 0 || p.is_null() {
        return std::ptr::null_mut();
    }
    if r <= 0.5 {
        let _ = GdipAddPathRectangle(p, x, y, w, h);
        return p;
    }
    let d = r * 2.0;
    let _ = GdipAddPathArc(p, x, y, d, d, 180.0, 90.0);
    let _ = GdipAddPathArc(p, x + w - d, y, d, d, 270.0, 90.0);
    let _ = GdipAddPathArc(p, x + w - d, y + h - d, d, d, 0.0, 90.0);
    let _ = GdipAddPathArc(p, x, y + h - d, d, d, 90.0, 90.0);
    let _ = GdipClosePathFigure(p);
    p
}

unsafe fn make_font(px: f32, bold: bool) -> Option<(*mut GpFont, *mut GpFontFamily)> {
    let mut family: *mut GpFontFamily = std::ptr::null_mut();
    for name in ["Microsoft YaHei UI", "Microsoft YaHei", "Segoe UI"] {
        let wide: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
        if GdipCreateFontFamilyFromName(PCWSTR(wide.as_ptr()), std::ptr::null_mut(), &mut family).0
            == 0
            && !family.is_null()
        {
            break;
        }
        family = std::ptr::null_mut();
    }
    if family.is_null() {
        return None;
    }
    let style = if bold { FontStyleBold.0 } else { FontStyleRegular.0 };
    let mut font: *mut GpFont = std::ptr::null_mut();
    if GdipCreateFont(family, px, style, UnitPixel, &mut font).0 != 0 || font.is_null() {
        let _ = GdipDeleteFontFamily(family);
        return None;
    }
    Some((font, family))
}

unsafe fn make_format(h_align: StringAlignment, v_align: StringAlignment) -> *mut GpStringFormat {
    let mut fmt: *mut GpStringFormat = std::ptr::null_mut();
    if GdipCreateStringFormat(0, 0, &mut fmt).0 != 0 || fmt.is_null() {
        return std::ptr::null_mut();
    }
    let _ = GdipSetStringFormatFlags(fmt, StringFormatFlagsNoWrap.0);
    let _ = GdipSetStringFormatAlign(fmt, h_align);
    let _ = GdipSetStringFormatLineAlign(fmt, v_align);
    let _ = GdipSetStringFormatTrimming(fmt, StringTrimmingEllipsisCharacter);
    fmt
}
