use crate::services::markdown::{MdBlock, MdSpan};
use std::ffi::c_void;
use std::path::Path;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{GENERIC_WRITE, HWND, POINT, RECT, SIZE};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_GRADIENT_STOP, D2D1_PIXEL_FORMAT,
    D2D_POINT_2F, D2D_RECT_F, D2D_SIZE_F, D2D_SIZE_U,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1CreateFactory, ID2D1DCRenderTarget, ID2D1Factory, ID2D1SolidColorBrush,
    D2D1_ANTIALIAS_MODE_PER_PRIMITIVE, D2D1_BRUSH_PROPERTIES, D2D1_DRAW_TEXT_OPTIONS_CLIP,
    D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT, D2D1_ELLIPSE, D2D1_FACTORY_TYPE_SINGLE_THREADED,
    D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES, D2D1_RENDER_TARGET_PROPERTIES,
    D2D1_RENDER_TARGET_TYPE_SOFTWARE, D2D1_RENDER_TARGET_USAGE_NONE, D2D1_ROUNDED_RECT,
    D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE,
};
use windows::Win32::Graphics::DirectWrite::{
    DWriteCreateFactory, IDWriteFactory, IDWriteTextFormat, IDWriteTextLayout,
    DWRITE_FACTORY_TYPE_SHARED, DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE,
    DWRITE_FONT_STYLE_ITALIC, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT,
    DWRITE_FONT_WEIGHT_BOLD, DWRITE_FONT_WEIGHT_LIGHT, DWRITE_FONT_WEIGHT_REGULAR,
    DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_HIT_TEST_METRICS, DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
    DWRITE_PARAGRAPH_ALIGNMENT_NEAR, DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_TEXT_METRICS,
    DWRITE_TEXT_RANGE, DWRITE_WORD_WRAPPING_NO_WRAP, DWRITE_WORD_WRAPPING_WRAP,
};
use windows::Win32::Graphics::Gdi::{
    BitBlt, CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GetDC, ReleaseDC,
    SelectObject, AC_SRC_ALPHA, AC_SRC_OVER, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, BLENDFUNCTION,
    DIB_RGB_COLORS, HBITMAP, HDC, HGDIOBJ, SRCCOPY,
};
use windows::Win32::Graphics::Imaging::{
    CLSID_WICImagingFactory, GUID_ContainerFormatPng, GUID_WICPixelFormat32bppPBGRA,
    IWICBitmapEncoder, IWICBitmapFrameEncode, IWICImagingFactory, WICBitmapEncoderNoCache,
};
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER};
use windows::Win32::UI::WindowsAndMessaging::{UpdateLayeredWindow, ULW_ALPHA};

pub const UI_FONT_FAMILY: &str = "Segoe UI";
pub const CODE_FONT_FAMILY: &str = "Consolas";

#[inline]
pub const fn rgba(r: u8, g: u8, b: u8, a: f32) -> D2D1_COLOR_F {
    D2D1_COLOR_F {
        r: (r as f32) / 255.0,
        g: (g as f32) / 255.0,
        b: (b as f32) / 255.0,
        a,
    }
}

#[inline]
pub const fn argb_hex(argb: u32) -> D2D1_COLOR_F {
    let a = ((argb >> 24) & 0xFF) as f32 / 255.0;
    let r = ((argb >> 16) & 0xFF) as f32 / 255.0;
    let g = ((argb >> 8) & 0xFF) as f32 / 255.0;
    let b = (argb & 0xFF) as f32 / 255.0;
    D2D1_COLOR_F { r, g, b, a }
}

#[inline]
pub const fn rect_f(left: f32, top: f32, right: f32, bottom: f32) -> D2D_RECT_F {
    D2D_RECT_F {
        left,
        top,
        right,
        bottom,
    }
}

#[inline]
pub const fn rounded_rect(rect: D2D_RECT_F, radius: f32) -> D2D1_ROUNDED_RECT {
    D2D1_ROUNDED_RECT {
        rect,
        radiusX: radius,
        radiusY: radius,
    }
}

#[inline]
pub fn point_in_rect(x: f32, y: f32, r: D2D_RECT_F) -> bool {
    x >= r.left && x <= r.right && y >= r.top && y <= r.bottom
}

pub struct D2dEngine {
    pub d2d_factory: ID2D1Factory,
    pub dwrite_factory: IDWriteFactory,
}

impl D2dEngine {
    pub fn new() -> Result<Self, String> {
        unsafe {
            let d2d_factory: ID2D1Factory =
                D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)
                    .map_err(|e| format!("D2D1CreateFactory failed: {e}"))?;
            let dwrite_factory: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)
                .map_err(|e| format!("DWriteCreateFactory failed: {e}"))?;
            Ok(Self {
                d2d_factory,
                dwrite_factory,
            })
        }
    }

    pub fn create_dc_render_target(&self) -> Result<ID2D1DCRenderTarget, String> {
        // Software WARP/SIMD rasterizer writes directly into the CPU DIBSection without loading
        // 50+ MB of 3D GPU user-mode drivers, 18+ driver threads, or PCIe readback stalls!
        let props = D2D1_RENDER_TARGET_PROPERTIES {
            r#type: D2D1_RENDER_TARGET_TYPE_SOFTWARE,
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
            },
            dpiX: 96.0,
            dpiY: 96.0,
            usage: D2D1_RENDER_TARGET_USAGE_NONE,
            minLevel: Default::default(),
        };
        unsafe {
            let rt = self
                .d2d_factory
                .CreateDCRenderTarget(&props)
                .map_err(|e| format!("CreateDCRenderTarget failed: {e}"))?;
            rt.SetAntialiasMode(D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
            rt.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
            Ok(rt)
        }
    }

    pub fn create_text_format(
        &self,
        family: &str,
        size: f32,
        weight: DWRITE_FONT_WEIGHT,
        style: DWRITE_FONT_STYLE,
        wrap: bool,
    ) -> Result<IDWriteTextFormat, String> {
        let fam_w: Vec<u16> = family.encode_utf16().chain(std::iter::once(0)).collect();
        let locale_w: Vec<u16> = "ko-KR\0".encode_utf16().collect();
        unsafe {
            let fmt = self
                .dwrite_factory
                .CreateTextFormat(
                    PCWSTR(fam_w.as_ptr()),
                    None,
                    weight,
                    style,
                    DWRITE_FONT_STRETCH_NORMAL,
                    size.max(1.0),
                    PCWSTR(locale_w.as_ptr()),
                )
                .map_err(|e| format!("CreateTextFormat failed: {e}"))?;
            let _ = fmt.SetWordWrapping(if wrap {
                DWRITE_WORD_WRAPPING_WRAP
            } else {
                DWRITE_WORD_WRAPPING_NO_WRAP
            });
            let _ = fmt.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_LEADING);
            let _ = fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_NEAR);
            Ok(fmt)
        }
    }

    pub fn create_text_layout(
        &self,
        text: &str,
        format: &IDWriteTextFormat,
        max_w: f32,
        max_h: f32,
    ) -> Result<IDWriteTextLayout, String> {
        let utf16: Vec<u16> = text.encode_utf16().collect();
        unsafe {
            self.dwrite_factory
                .CreateTextLayout(&utf16, format, max_w.max(1.0), max_h.max(1.0))
                .map_err(|e| format!("CreateTextLayout failed: {e}"))
        }
    }
}

/// Reusable 32-bit premultiplied BGRA DIBSection + Direct2D DC render target.
/// Reallocates pixel memory ONLY when `(width, height)` changes.
pub struct DibSurface {
    mem_dc: HDC,
    dib: HBITMAP,
    old_bmp: HGDIOBJ,
    bits: *mut u8,
    pub width: i32,
    pub height: i32,
    pub rt: ID2D1DCRenderTarget,
}

impl DibSurface {
    pub fn new(engine: &D2dEngine) -> Result<Self, String> {
        let rt = engine.create_dc_render_target()?;
        Ok(Self {
            mem_dc: HDC::default(),
            dib: HBITMAP::default(),
            old_bmp: HGDIOBJ::default(),
            bits: std::ptr::null_mut(),
            width: 0,
            height: 0,
            rt,
        })
    }

    pub fn ensure_size(&mut self, width: i32, height: i32) -> Result<(), String> {
        let w = width.max(1);
        let h = height.max(1);
        if self.width == w && self.height == h && !self.mem_dc.0.is_null() && !self.bits.is_null() {
            return Ok(());
        }
        self.release_pixels();

        unsafe {
            let mem_dc = CreateCompatibleDC(HDC::default());
            if mem_dc.0.is_null() {
                return Err("CreateCompatibleDC failed.".to_string());
            }

            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: w,
                    biHeight: -h, // top-down
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };

            let mut bits: *mut c_void = std::ptr::null_mut();
            let dib = CreateDIBSection(mem_dc, &bmi, DIB_RGB_COLORS, &mut bits, None, 0).map_err(
                |e| {
                    let _ = DeleteDC(mem_dc);
                    format!("CreateDIBSection failed: {e}")
                },
            )?;

            let old_bmp = SelectObject(mem_dc, HGDIOBJ(dib.0));
            self.mem_dc = mem_dc;
            self.dib = dib;
            self.old_bmp = old_bmp;
            self.bits = bits as *mut u8;
            self.width = w;
            self.height = h;
        }
        Ok(())
    }

    /// Releases pixel memory (used when hiding SettingsWindow so closed UI holds 0 KB of bitmaps).
    pub fn release_pixels(&mut self) {
        unsafe {
            if !self.mem_dc.0.is_null() {
                if !self.old_bmp.0.is_null() {
                    let _ = SelectObject(self.mem_dc, self.old_bmp);
                    self.old_bmp = HGDIOBJ::default();
                }
                if !self.dib.0.is_null() {
                    let _ = DeleteObject(HGDIOBJ(self.dib.0));
                    self.dib = HBITMAP::default();
                }
                let _ = DeleteDC(self.mem_dc);
                self.mem_dc = HDC::default();
            }
            self.bits = std::ptr::null_mut();
            self.width = 0;
            self.height = 0;
        }
    }

    pub fn begin_draw(&mut self, width: i32, height: i32, dpi_scale: f32) -> Result<(), String> {
        self.ensure_size(width, height)?;
        let sub_rect = RECT {
            left: 0,
            top: 0,
            right: self.width,
            bottom: self.height,
        };
        unsafe {
            self.rt
                .BindDC(self.mem_dc, &sub_rect)
                .map_err(|e| format!("BindDC failed: {e}"))?;
            let dpi = (96.0 * dpi_scale).max(96.0);
            self.rt.SetDpi(dpi, dpi);
            self.rt.BeginDraw();
            self.rt.Clear(Some(&rgba(0, 0, 0, 0.0)));
        }
        Ok(())
    }

    pub fn end_draw(&mut self) -> Result<(), String> {
        unsafe {
            self.rt
                .EndDraw(None, None)
                .map_err(|e| format!("D2D EndDraw failed: {e}"))
        }
    }

    pub fn present_layered(&self, hwnd: HWND, screen_x: i32, screen_y: i32, alpha: u8) -> bool {
        if self.mem_dc.0.is_null() || hwnd.0.is_null() {
            return false;
        }
        let dst_pt = POINT {
            x: screen_x,
            y: screen_y,
        };
        let size = SIZE {
            cx: self.width,
            cy: self.height,
        };
        let src_pt = POINT { x: 0, y: 0 };
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: alpha,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        unsafe {
            let screen_dc = GetDC(HWND::default());
            let res = UpdateLayeredWindow(
                hwnd,
                screen_dc,
                Some(&dst_pt),
                Some(&size),
                self.mem_dc,
                Some(&src_pt),
                windows::Win32::Foundation::COLORREF(0),
                Some(&blend),
                ULW_ALPHA,
            );
            let _ = ReleaseDC(HWND::default(), screen_dc);
            res.is_ok()
        }
    }

    pub fn blit_to_hdc(&self, target_dc: HDC) {
        if self.mem_dc.0.is_null() || target_dc.0.is_null() {
            return;
        }
        unsafe {
            let _ = BitBlt(
                target_dc,
                0,
                0,
                self.width,
                self.height,
                self.mem_dc,
                0,
                0,
                SRCCOPY,
            );
        }
    }

    pub fn pixels(&self) -> &[u8] {
        if self.bits.is_null() || self.width <= 0 || self.height <= 0 {
            &[]
        } else {
            unsafe {
                std::slice::from_raw_parts(
                    self.bits,
                    (self.width as usize) * (self.height as usize) * 4,
                )
            }
        }
    }

    pub fn pixel_bgra(&self, x: i32, y: i32) -> [u8; 4] {
        if x < 0 || y < 0 || x >= self.width || y >= self.height || self.bits.is_null() {
            return [0, 0, 0, 0];
        }
        let idx = ((y as usize) * (self.width as usize) + (x as usize)) * 4;
        let slice = self.pixels();
        [slice[idx], slice[idx + 1], slice[idx + 2], slice[idx + 3]]
    }

    /// Saves the rendered premultiplied BGRA surface as a PNG file using Windows Imaging Component (WIC).
    pub fn save_png(&self, path: &Path) -> Result<(), String> {
        let bytes = self.pixels();
        if bytes.is_empty() {
            return Err("Surface has no pixel data.".to_string());
        }
        unsafe {
            let factory: IWICImagingFactory =
                CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)
                    .map_err(|e| format!("WIC factory failed: {e}"))?;
            let stream = factory
                .CreateStream()
                .map_err(|e| format!("CreateStream failed: {e}"))?;
            let wide_path: Vec<u16> = path
                .to_string_lossy()
                .encode_utf16()
                .chain(std::iter::once(0))
                .collect();
            stream
                .InitializeFromFilename(PCWSTR(wide_path.as_ptr()), GENERIC_WRITE.0)
                .map_err(|e| format!("InitializeFromFilename failed: {e}"))?;

            let encoder: IWICBitmapEncoder = factory
                .CreateEncoder(&GUID_ContainerFormatPng, std::ptr::null())
                .map_err(|e| format!("CreateEncoder failed: {e}"))?;
            encoder
                .Initialize(&stream, WICBitmapEncoderNoCache)
                .map_err(|e| format!("Encoder Initialize failed: {e}"))?;

            let mut frame: Option<IWICBitmapFrameEncode> = None;
            encoder
                .CreateNewFrame(&mut frame, std::ptr::null_mut())
                .map_err(|e| format!("CreateNewFrame failed: {e}"))?;
            let frame = frame.ok_or_else(|| "Missing WIC frame.".to_string())?;
            frame
                .Initialize(None::<&windows::Win32::System::Com::StructuredStorage::IPropertyBag2>)
                .map_err(|e| format!("Frame Initialize failed: {e}"))?;
            frame
                .SetSize(self.width as u32, self.height as u32)
                .map_err(|e| format!("Frame SetSize failed: {e}"))?;

            let mut pf = GUID_WICPixelFormat32bppPBGRA;
            frame
                .SetPixelFormat(&mut pf)
                .map_err(|e| format!("Frame SetPixelFormat failed: {e}"))?;

            let stride = (self.width as u32) * 4;
            frame
                .WritePixels(self.height as u32, stride, bytes)
                .map_err(|e| format!("Frame WritePixels failed: {e}"))?;
            frame
                .Commit()
                .map_err(|e| format!("Frame Commit failed: {e}"))?;
            encoder
                .Commit()
                .map_err(|e| format!("Encoder Commit failed: {e}"))?;
            Ok(())
        }
    }
}

impl Drop for DibSurface {
    fn drop(&mut self) {
        self.release_pixels();
    }
}

// ─── Drawing Helpers & Rich Markdown Renderer ────────────────────────────────

pub fn solid_brush(
    rt: &ID2D1DCRenderTarget,
    color: D2D1_COLOR_F,
) -> Result<ID2D1SolidColorBrush, String> {
    let props = D2D1_BRUSH_PROPERTIES {
        opacity: 1.0,
        transform: windows::Foundation::Numerics::Matrix3x2::identity(),
    };
    unsafe {
        rt.CreateSolidColorBrush(&color, Some(&props))
            .map_err(|e| format!("CreateSolidColorBrush failed: {e}"))
    }
}

pub fn draw_gradient_rounded_card(
    rt: &ID2D1DCRenderTarget,
    rect: D2D_RECT_F,
    radius: f32,
    c0: D2D1_COLOR_F,
    c1: D2D1_COLOR_F,
) -> Result<(), String> {
    let stops = [
        D2D1_GRADIENT_STOP {
            position: 0.0,
            color: c0,
        },
        D2D1_GRADIENT_STOP {
            position: 1.0,
            color: c1,
        },
    ];
    unsafe {
        let stop_col = rt
            .CreateGradientStopCollection(&stops, Default::default(), Default::default())
            .map_err(|e| e.to_string())?;
        let gprops = D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES {
            startPoint: D2D_POINT_2F {
                x: rect.left,
                y: rect.top,
            },
            endPoint: D2D_POINT_2F {
                x: rect.right,
                y: rect.bottom,
            },
        };
        let brush = rt
            .CreateLinearGradientBrush(&gprops, None, &stop_col)
            .map_err(|e| e.to_string())?;
        rt.FillRoundedRectangle(&rounded_rect(rect, radius), &brush);
    }
    Ok(())
}

pub fn draw_soft_drop_shadow(
    rt: &ID2D1DCRenderTarget,
    card_rect: D2D_RECT_F,
    radius: f32,
    max_spread: f32,
) {
    let layers = 10;
    for i in (1..=layers).rev() {
        let t = (i as f32) / (layers as f32);
        let expand = max_spread * t;
        let alpha = 0.055 * (1.0 - t * 0.72);
        let r = rect_f(
            card_rect.left - expand,
            card_rect.top - expand * 0.85 + 2.0,
            card_rect.right + expand,
            card_rect.bottom + expand + 2.0,
        );
        if let Ok(b) = solid_brush(rt, rgba(0, 0, 16, alpha)) {
            unsafe {
                rt.FillRoundedRectangle(&rounded_rect(r, radius + expand * 0.55), &b);
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub fn draw_text_simple(
    engine: &D2dEngine,
    rt: &ID2D1DCRenderTarget,
    text: &str,
    rect: D2D_RECT_F,
    size: f32,
    weight: DWRITE_FONT_WEIGHT,
    color: D2D1_COLOR_F,
    vcenter: bool,
    clip: bool,
) -> f32 {
    if text.is_empty() || rect.right <= rect.left || rect.bottom <= rect.top {
        return 0.0;
    }
    let Ok(fmt) = engine.create_text_format(
        UI_FONT_FAMILY,
        size,
        weight,
        DWRITE_FONT_STYLE_NORMAL,
        !vcenter,
    ) else {
        return 0.0;
    };
    unsafe {
        if vcenter {
            let _ = fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
        }
    }
    let w = (rect.right - rect.left).max(1.0);
    let h = (rect.bottom - rect.top).max(1.0);
    let Ok(layout) = engine.create_text_layout(text, &fmt, w, h) else {
        return 0.0;
    };
    let Ok(brush) = solid_brush(rt, color) else {
        return 0.0;
    };
    let mut opts = D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT;
    if clip {
        opts |= D2D1_DRAW_TEXT_OPTIONS_CLIP;
    }
    unsafe {
        rt.DrawTextLayout(
            D2D_POINT_2F {
                x: rect.left,
                y: rect.top,
            },
            &layout,
            &brush,
            opts,
        );
        let mut metrics = DWRITE_TEXT_METRICS::default();
        if layout.GetMetrics(&mut metrics).is_ok() {
            metrics.widthIncludingTrailingWhitespace
        } else {
            0.0
        }
    }
}

pub fn measure_text_size(
    engine: &D2dEngine,
    text: &str,
    size: f32,
    weight: DWRITE_FONT_WEIGHT,
    max_w: f32,
    wrap: bool,
) -> (f32, f32) {
    if text.is_empty() {
        return (0.0, size * 1.35);
    }
    let Ok(fmt) =
        engine.create_text_format(UI_FONT_FAMILY, size, weight, DWRITE_FONT_STYLE_NORMAL, wrap)
    else {
        return (0.0, size * 1.35);
    };
    let Ok(layout) = engine.create_text_layout(text, &fmt, max_w.max(1.0), 10_000.0) else {
        return (0.0, size * 1.35);
    };
    unsafe {
        let mut m = DWRITE_TEXT_METRICS::default();
        if layout.GetMetrics(&mut m).is_ok() {
            (m.widthIncludingTrailingWhitespace, m.height)
        } else {
            (0.0, size * 1.35)
        }
    }
}

pub fn draw_spinner_arc(
    rt: &ID2D1DCRenderTarget,
    cx: f32,
    cy: f32,
    radius: f32,
    phase_rad: f32,
    color: D2D1_COLOR_F,
) {
    // Draw 8 animated dots around the circle for crisp, smooth GPU-friendly loading feedback
    for i in 0..8 {
        let angle = phase_rad + (i as f32) * std::f32::consts::TAU / 8.0;
        let alpha = color.a * (0.25 + 0.75 * ((i as f32) / 7.0));
        let dot_c = D2D1_COLOR_F {
            r: color.r,
            g: color.g,
            b: color.b,
            a: alpha,
        };
        if let Ok(b) = solid_brush(rt, dot_c) {
            let px = cx + radius * angle.cos();
            let py = cy + radius * angle.sin();
            unsafe {
                rt.FillEllipse(
                    &D2D1_ELLIPSE {
                        point: D2D_POINT_2F { x: px, y: py },
                        radiusX: 2.6,
                        radiusY: 2.6,
                    },
                    &b,
                );
            }
        }
    }
}

// ─── Rich Markdown Layout & Painter (for Overlay ResultViewer) ───────────────

struct RichSpanRange {
    start_utf16: u32,
    len_utf16: u32,
    bold: bool,
    italic: bool,
    code: bool,
}

fn build_rich_spans_layout(
    engine: &D2dEngine,
    spans: &[MdSpan],
    base_size: f32,
    base_weight: DWRITE_FONT_WEIGHT,
    max_width: f32,
) -> Option<(IDWriteTextLayout, Vec<RichSpanRange>, f32)> {
    let mut full = String::new();
    let mut ranges = Vec::with_capacity(spans.len());
    let mut pos16 = 0u32;

    for s in spans {
        if s.text.is_empty() {
            continue;
        }
        let len16 = s.text.encode_utf16().count() as u32;
        ranges.push(RichSpanRange {
            start_utf16: pos16,
            len_utf16: len16,
            bold: s.bold,
            italic: s.italic,
            code: s.code,
        });
        full.push_str(&s.text);
        pos16 += len16;
    }

    let fmt = engine
        .create_text_format(
            UI_FONT_FAMILY,
            base_size,
            base_weight,
            DWRITE_FONT_STYLE_NORMAL,
            true,
        )
        .ok()?;
    let layout = engine
        .create_text_layout(&full, &fmt, max_width.max(20.0), 50_000.0)
        .ok()?;

    let code_fam: Vec<u16> = format!("{CODE_FONT_FAMILY}\0").encode_utf16().collect();
    unsafe {
        for r in &ranges {
            let tr = DWRITE_TEXT_RANGE {
                startPosition: r.start_utf16,
                length: r.len_utf16,
            };
            if r.bold {
                let _ = layout.SetFontWeight(DWRITE_FONT_WEIGHT_BOLD, tr);
            }
            if r.italic {
                let _ = layout.SetFontStyle(DWRITE_FONT_STYLE_ITALIC, tr);
            }
            if r.code {
                let _ = layout.SetFontFamilyName(PCWSTR(code_fam.as_ptr()), tr);
                let _ = layout.SetFontSize((base_size * 0.92).max(11.0), tr);
            }
        }
        let mut metrics = DWRITE_TEXT_METRICS::default();
        let h = if layout.GetMetrics(&mut metrics).is_ok() {
            metrics.height
        } else {
            base_size * 1.4
        };
        Some((layout, ranges, h))
    }
}

/// Measures and optionally draws parsed Markdown blocks onto `rt` starting at `(x, y - scroll_y)` clipped to `viewport`.
/// Returns total content height in DIPs.
pub fn render_markdown_document(
    engine: &D2dEngine,
    rt: Option<&ID2D1DCRenderTarget>,
    blocks: &[MdBlock],
    x: f32,
    y_origin: f32,
    width: f32,
    font_scale: f32,
) -> f32 {
    let base_size = 16.0 * font_scale;
    let mut cur_y = y_origin;

    for (idx, block) in blocks.iter().enumerate() {
        if idx > 0 {
            cur_y += 10.0 * font_scale;
        }
        match block {
            MdBlock::Heading { level, spans } => {
                let mult = match level {
                    1 => 1.55,
                    2 => 1.32,
                    _ => 1.18,
                };
                let color = if *level <= 2 {
                    argb_hex(0xFF60_CDFF)
                } else {
                    argb_hex(0xFF90_D0F0)
                };
                if idx > 0 {
                    cur_y += 4.0 * font_scale;
                }
                cur_y += draw_rich_spans(
                    engine,
                    rt,
                    spans,
                    x,
                    cur_y,
                    width,
                    base_size * mult,
                    DWRITE_FONT_WEIGHT_BOLD,
                    color,
                );
            }
            MdBlock::Paragraph { spans } => {
                cur_y += draw_rich_spans(
                    engine,
                    rt,
                    spans,
                    x,
                    cur_y,
                    width,
                    base_size,
                    DWRITE_FONT_WEIGHT_REGULAR,
                    argb_hex(0xE6FF_FFFF),
                );
            }
            MdBlock::BlockQuote { blocks: inner } => {
                let pad_x = 14.0 * font_scale;
                let pad_y = 10.0 * font_scale;
                let inner_h = render_markdown_document(
                    engine,
                    None,
                    inner,
                    x + pad_x,
                    0.0,
                    (width - pad_x * 2.0).max(40.0),
                    font_scale,
                );
                let total_h = inner_h + pad_y * 2.0;
                if let Some(target) = rt {
                    let box_rect = rect_f(x, cur_y, x + width, cur_y + total_h);
                    if let Ok(bg) = solid_brush(target, argb_hex(0x1E80_C0FF)) {
                        unsafe {
                            target.FillRoundedRectangle(&rounded_rect(box_rect, 6.0), &bg);
                        }
                    }
                    if let Ok(bar) = solid_brush(target, argb_hex(0x9060_CDFF)) {
                        let bar_rect = rect_f(x, cur_y + 2.0, x + 3.5, cur_y + total_h - 2.0);
                        unsafe {
                            target.FillRoundedRectangle(&rounded_rect(bar_rect, 1.75), &bar);
                        }
                    }
                    let _ = render_markdown_document(
                        engine,
                        rt,
                        inner,
                        x + pad_x,
                        cur_y + pad_y,
                        (width - pad_x * 2.0).max(40.0),
                        font_scale,
                    );
                }
                cur_y += total_h;
            }
            MdBlock::CodeBlock { code, .. } => {
                let pad = 12.0 * font_scale;
                let code_size = (14.5 * font_scale).max(11.0);
                let inner_w = (width - pad * 2.0).max(30.0);
                if let Ok(fmt) = engine.create_text_format(
                    CODE_FONT_FAMILY,
                    code_size,
                    DWRITE_FONT_WEIGHT_REGULAR,
                    DWRITE_FONT_STYLE_NORMAL,
                    true,
                ) {
                    if let Ok(layout) = engine.create_text_layout(code, &fmt, inner_w, 50_000.0) {
                        let mut m = DWRITE_TEXT_METRICS::default();
                        let text_h = unsafe {
                            if layout.GetMetrics(&mut m).is_ok() {
                                m.height
                            } else {
                                code_size * 1.4
                            }
                        };
                        let box_h = text_h + pad * 2.0;
                        if let Some(target) = rt {
                            let box_rect = rect_f(x, cur_y, x + width, cur_y + box_h);
                            if let Ok(bg) = solid_brush(target, rgba(10, 12, 22, 0.55)) {
                                unsafe {
                                    target.FillRoundedRectangle(&rounded_rect(box_rect, 8.0), &bg);
                                }
                            }
                            if let Ok(border) = solid_brush(target, rgba(255, 255, 255, 0.10)) {
                                unsafe {
                                    target.DrawRoundedRectangle(
                                        &rounded_rect(box_rect, 8.0),
                                        &border,
                                        1.0,
                                        None,
                                    );
                                }
                            }
                            if let Ok(fg) = solid_brush(target, argb_hex(0xFFE6_B85C)) {
                                unsafe {
                                    target.DrawTextLayout(
                                        D2D_POINT_2F {
                                            x: x + pad,
                                            y: cur_y + pad,
                                        },
                                        &layout,
                                        &fg,
                                        D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT,
                                    );
                                }
                            }
                        }
                        cur_y += box_h;
                    }
                }
            }
            MdBlock::List {
                ordered,
                start,
                items,
            } => {
                let indent = 22.0 * font_scale;
                for (i, item_spans) in items.iter().enumerate() {
                    if i > 0 {
                        cur_y += 6.0 * font_scale;
                    }
                    if let Some(target) = rt {
                        let marker = if *ordered {
                            format!("{}.", *start + i as u64)
                        } else {
                            "•".to_string()
                        };
                        draw_text_simple(
                            engine,
                            target,
                            &marker,
                            rect_f(x + 2.0, cur_y, x + indent, cur_y + base_size * 1.6),
                            base_size,
                            DWRITE_FONT_WEIGHT_SEMI_BOLD,
                            argb_hex(0xB060_CDFF),
                            false,
                            false,
                        );
                    }
                    cur_y += draw_rich_spans(
                        engine,
                        rt,
                        item_spans,
                        x + indent,
                        cur_y,
                        (width - indent).max(30.0),
                        base_size,
                        DWRITE_FONT_WEIGHT_REGULAR,
                        argb_hex(0xE6FF_FFFF),
                    );
                }
            }
            MdBlock::Table { headers, rows } => {
                let cols = headers
                    .len()
                    .max(rows.iter().map(|r| r.len()).max().unwrap_or(0))
                    .max(1);
                let col_w = (width / cols as f32).max(40.0);
                let cell_pad = 6.0 * font_scale;

                if !headers.is_empty() {
                    let mut row_h = base_size * 1.4;
                    for cell in headers {
                        let h = draw_rich_spans(
                            engine,
                            None,
                            cell,
                            0.0,
                            0.0,
                            (col_w - cell_pad * 2.0).max(20.0),
                            base_size * 0.92,
                            DWRITE_FONT_WEIGHT_SEMI_BOLD,
                            argb_hex(0xFFFF_FFFF),
                        );
                        row_h = row_h.max(h);
                    }
                    let total_row_h = row_h + cell_pad * 2.0;
                    if let Some(target) = rt {
                        if let Ok(bg) = solid_brush(target, rgba(255, 255, 255, 0.08)) {
                            unsafe {
                                target.FillRectangle(
                                    &rect_f(x, cur_y, x + width, cur_y + total_row_h),
                                    &bg,
                                );
                            }
                        }
                        for (c_idx, cell) in headers.iter().enumerate() {
                            let cx = x + (c_idx as f32) * col_w + cell_pad;
                            let _ = draw_rich_spans(
                                engine,
                                rt,
                                cell,
                                cx,
                                cur_y + cell_pad,
                                (col_w - cell_pad * 2.0).max(20.0),
                                base_size * 0.92,
                                DWRITE_FONT_WEIGHT_SEMI_BOLD,
                                argb_hex(0xFFFF_FFFF),
                            );
                        }
                    }
                    cur_y += total_row_h;
                }

                for row in rows {
                    let mut row_h = base_size * 1.35;
                    for cell in row {
                        let h = draw_rich_spans(
                            engine,
                            None,
                            cell,
                            0.0,
                            0.0,
                            (col_w - cell_pad * 2.0).max(20.0),
                            base_size * 0.92,
                            DWRITE_FONT_WEIGHT_REGULAR,
                            argb_hex(0xE0FF_FFFF),
                        );
                        row_h = row_h.max(h);
                    }
                    let total_row_h = row_h + cell_pad * 2.0;
                    if let Some(target) = rt {
                        if let Ok(line_b) = solid_brush(target, rgba(255, 255, 255, 0.12)) {
                            unsafe {
                                target.DrawLine(
                                    D2D_POINT_2F { x, y: cur_y },
                                    D2D_POINT_2F {
                                        x: x + width,
                                        y: cur_y,
                                    },
                                    &line_b,
                                    1.0,
                                    None,
                                );
                            }
                        }
                        for (c_idx, cell) in row.iter().enumerate() {
                            let cx = x + (c_idx as f32) * col_w + cell_pad;
                            let _ = draw_rich_spans(
                                engine,
                                rt,
                                cell,
                                cx,
                                cur_y + cell_pad,
                                (col_w - cell_pad * 2.0).max(20.0),
                                base_size * 0.92,
                                DWRITE_FONT_WEIGHT_REGULAR,
                                argb_hex(0xE0FF_FFFF),
                            );
                        }
                    }
                    cur_y += total_row_h;
                }
            }
            MdBlock::Rule => {
                cur_y += 6.0 * font_scale;
                if let Some(target) = rt {
                    if let Ok(b) = solid_brush(target, argb_hex(0x30FF_FFFF)) {
                        unsafe {
                            target.DrawLine(
                                D2D_POINT_2F { x, y: cur_y },
                                D2D_POINT_2F {
                                    x: x + width,
                                    y: cur_y,
                                },
                                &b,
                                1.0,
                                None,
                            );
                        }
                    }
                }
                cur_y += 6.0 * font_scale;
            }
        }
    }

    (cur_y - y_origin).max(0.0)
}

#[allow(clippy::too_many_arguments)]
fn draw_rich_spans(
    engine: &D2dEngine,
    rt: Option<&ID2D1DCRenderTarget>,
    spans: &[MdSpan],
    x: f32,
    y: f32,
    max_width: f32,
    font_size: f32,
    base_weight: DWRITE_FONT_WEIGHT,
    default_color: D2D1_COLOR_F,
) -> f32 {
    let Some((layout, ranges, height)) =
        build_rich_spans_layout(engine, spans, font_size, base_weight, max_width)
    else {
        return 0.0;
    };

    if let Some(target) = rt {
        unsafe {
            // Apply per-span brushes using IDWriteTextLayout::SetDrawingEffect (supported natively by Direct2D!)
            for r in &ranges {
                let tr = DWRITE_TEXT_RANGE {
                    startPosition: r.start_utf16,
                    length: r.len_utf16,
                };
                if r.code {
                    // Draw subtle inline code pill background using HitTestTextRange
                    let mut actual_count = 0u32;
                    let _ = layout.HitTestTextRange(
                        r.start_utf16,
                        r.len_utf16,
                        x,
                        y,
                        None,
                        &mut actual_count,
                    );
                    if actual_count > 0 {
                        let mut metrics =
                            vec![DWRITE_HIT_TEST_METRICS::default(); actual_count as usize];
                        if layout
                            .HitTestTextRange(
                                r.start_utf16,
                                r.len_utf16,
                                x,
                                y,
                                Some(&mut metrics),
                                &mut actual_count,
                            )
                            .is_ok()
                        {
                            if let Ok(pill_bg) = solid_brush(target, rgba(255, 255, 255, 0.10)) {
                                for m in &metrics[..actual_count as usize] {
                                    let pr = rect_f(
                                        m.left - 3.0,
                                        m.top + 1.0,
                                        m.left + m.width + 3.0,
                                        m.top + m.height - 1.0,
                                    );
                                    target.FillRoundedRectangle(&rounded_rect(pr, 4.0), &pill_bg);
                                }
                            }
                        }
                    }
                    if let Ok(code_b) = solid_brush(target, argb_hex(0xFFE6_B85C)) {
                        let _ = layout.SetDrawingEffect(&code_b, tr);
                    }
                } else if r.bold {
                    if let Ok(bold_b) = solid_brush(target, argb_hex(0xFFFF_FFFF)) {
                        let _ = layout.SetDrawingEffect(&bold_b, tr);
                    }
                } else if r.italic {
                    if let Ok(ital_b) = solid_brush(target, argb_hex(0xD8CC_DDFF)) {
                        let _ = layout.SetDrawingEffect(&ital_b, tr);
                    }
                }
            }

            if let Ok(def_brush) = solid_brush(target, default_color) {
                target.DrawTextLayout(
                    D2D_POINT_2F { x, y },
                    &layout,
                    &def_brush,
                    D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT,
                );
            }
        }
    }

    let _ = DWRITE_FONT_WEIGHT_LIGHT;
    let _ = D2D_SIZE_F::default();
    let _ = D2D_SIZE_U::default();
    height
}
