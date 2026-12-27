//! Рисование текста и фигур в картинку с прозрачностью. Общее для оверлея и окна
//! настроек. Direct2D в программном режиме, чтобы не отнимать у игры видеокарту.

use std::cell::Cell;
use std::ffi::c_void;
use std::mem::size_of;

use windows::core::{w, Interface, Result, PCWSTR};
use windows::Win32::Foundation::{HANDLE, RECT};
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::*;

pub const SURFACE: u32 = 0x191919;
pub const INK: u32 = 0xefefef;
pub const INK_DIM: u32 = 0xb4b4b4;
pub const ACCENT: u32 = 0x338ced;
pub const GOOD: u32 = 0x0aac23;
pub const WARNING: u32 = 0xfbb315;
pub const CRITICAL: u32 = 0xdc3c3d;

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

pub fn rect(x: f32, y: f32, w: f32, h: f32) -> Rect {
    Rect { x, y, w, h }
}

impl Rect {
    pub fn contains(&self, x: f32, y: f32) -> bool {
        (self.x..self.x + self.w).contains(&x) && (self.y..self.y + self.h).contains(&y)
    }

    fn d2d(&self) -> D2D_RECT_F {
        D2D_RECT_F { left: self.x, top: self.y, right: self.x + self.w, bottom: self.y + self.h }
    }
}

#[derive(Clone, Copy)]
pub enum Font {
    Small,
    Strong,
    Middle,
    Hero,
}

#[derive(Clone, Copy)]
pub enum Align {
    Left,
    Center,
    Right,
}

/// Картинка в памяти, которую Windows потом кладёт на экран.
struct Canvas {
    dc: HDC,
    bitmap: HBITMAP,
    /// Сами пиксели читают только тесты.
    #[cfg_attr(not(test), allow(dead_code))]
    bits: *mut c_void,
    width: i32,
    height: i32,
}

impl Canvas {
    fn new(width: i32, height: i32) -> Result<Self> {
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width,
                biHeight: -height, // строки сверху вниз
                biPlanes: 1,
                biBitCount: 32,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits = std::ptr::null_mut();
        unsafe {
            let bitmap = CreateDIBSection(None, &info, DIB_RGB_COLORS, &mut bits, HANDLE::default(), 0)?;
            let dc = CreateCompatibleDC(None);
            SelectObject(dc, bitmap);
            Ok(Canvas { dc, bitmap, bits, width, height })
        }
    }
}

impl Drop for Canvas {
    fn drop(&mut self) {
        unsafe {
            let _ = DeleteDC(self.dc);
            let _ = DeleteObject(self.bitmap);
        }
    }
}

pub struct Painter {
    factory: ID2D1Factory,
    dwrite: IDWriteFactory,
    target: ID2D1DCRenderTarget,
    /// Скруглённые изломы: острые на пиках вылезают за пределы графика.
    round: ID2D1StrokeStyle,
    fonts: [IDWriteTextFormat; 4],
    canvas: Option<Canvas>,
    /// Примерка: всё измеряем, но ничего не рисуем.
    dry: Cell<bool>,
}

fn color(rgb: u32, alpha: f32) -> D2D1_COLOR_F {
    let part = |shift: u32| (rgb >> shift & 0xff) as f32 / 255.0;
    D2D1_COLOR_F { r: part(16), g: part(8), b: part(0), a: alpha }
}

impl Painter {
    pub fn new() -> Result<Self> {
        unsafe {
            let factory: ID2D1Factory = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
            let dwrite: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
            let target = factory.CreateDCRenderTarget(&D2D1_RENDER_TARGET_PROPERTIES {
                r#type: D2D1_RENDER_TARGET_TYPE_SOFTWARE,
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                },
                ..Default::default()
            })?;
            target.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
            let style = D2D1_STROKE_STYLE_PROPERTIES { lineJoin: D2D1_LINE_JOIN_ROUND, ..Default::default() };
            let round = factory.CreateStrokeStyle(&style, None)?;

            let font = |size: f32, weight| -> Result<IDWriteTextFormat> {
                let f = dwrite.CreateTextFormat(
                    w!("Segoe UI"),
                    None,
                    weight,
                    DWRITE_FONT_STYLE_NORMAL,
                    DWRITE_FONT_STRETCH_NORMAL,
                    size,
                    w!("ru-ru"),
                )?;
                f.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
                let dots = dwrite.CreateEllipsisTrimmingSign(&f)?;
                let trimming = DWRITE_TRIMMING { granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER, ..Default::default() };
                f.SetTrimming(&trimming, &dots)?;
                Ok(f)
            };
            let fonts = [
                font(12.0, DWRITE_FONT_WEIGHT_NORMAL)?,
                font(12.5, DWRITE_FONT_WEIGHT_SEMI_BOLD)?,
                font(24.0, DWRITE_FONT_WEIGHT_SEMI_BOLD)?,
                font(52.0, DWRITE_FONT_WEIGHT_SEMI_BOLD)?,
            ];
            Ok(Painter { factory, dwrite, target, round, fonts, canvas: None, dry: Cell::new(false) })
        }
    }

    /// Рисует картинку `width`×`height` (в единицах 1/96 дюйма) и возвращает
    /// контекст с ней и её размер в пикселях.
    pub fn draw(&mut self, width: f32, height: f32, scale: f32, paint: impl FnOnce(&Self) -> Result<()>) -> Result<(HDC, i32, i32)> {
        let (w, h) = ((width * scale).ceil().max(1.0) as i32, (height * scale).ceil().max(1.0) as i32);
        let canvas = match self.canvas.take() {
            Some(c) if c.width == w && c.height == h => c,
            _ => Canvas::new(w, h)?,
        };
        let dc = canvas.dc;
        self.canvas = Some(canvas);
        unsafe {
            self.target.BindDC(dc, &RECT { left: 0, top: 0, right: w, bottom: h })?;
            self.target.SetDpi(96.0 * scale, 96.0 * scale);
            self.target.BeginDraw();
            self.target.Clear(None);
        }
        let drawn = paint(self);
        unsafe { self.target.EndDraw(None, None)? };
        drawn.map(|()| (dc, w, h))
    }

    /// Прогоняет рисование вхолостую: так узнаём размер до того, как рисовать.
    pub fn rehearse<T>(&self, paint: impl FnOnce(&Self) -> T) -> T {
        self.dry.set(true);
        let result = paint(self);
        self.dry.set(false);
        result
    }

    #[cfg(test)]
    pub fn pixels(&self) -> (Vec<u8>, i32, i32) {
        let c = self.canvas.as_ref().unwrap();
        let bytes = unsafe { std::slice::from_raw_parts(c.bits as *const u8, (c.width * c.height * 4) as usize) };
        (bytes.to_vec(), c.width, c.height)
    }

    fn brush(&self, rgb: u32, alpha: f32) -> Result<ID2D1SolidColorBrush> {
        unsafe { self.target.CreateSolidColorBrush(&color(rgb, alpha), None) }
    }

    pub fn fill(&self, r: Rect, radius: f32, rgb: u32, alpha: f32) -> Result<()> {
        if self.dry.get() {
            return Ok(());
        }
        let shape = D2D1_ROUNDED_RECT { rect: r.d2d(), radiusX: radius, radiusY: radius };
        unsafe { self.target.FillRoundedRectangle(&shape, &self.brush(rgb, alpha)?) };
        Ok(())
    }

    pub fn outline(&self, r: Rect, radius: f32, thickness: f32, rgb: u32, alpha: f32) -> Result<()> {
        if self.dry.get() {
            return Ok(());
        }
        let shape = D2D1_ROUNDED_RECT { rect: r.d2d(), radiusX: radius, radiusY: radius };
        unsafe { self.target.DrawRoundedRectangle(&shape, &self.brush(rgb, alpha)?, thickness, None) };
        Ok(())
    }

    pub fn dot(&self, x: f32, y: f32, rgb: u32) -> Result<()> {
        self.fill(rect(x, y, 9.0, 9.0), 4.5, rgb, 1.0)
    }

    pub fn text(&self, s: &str, font: Font, align: Align, r: Rect, rgb: u32) -> Result<()> {
        if self.dry.get() {
            return Ok(());
        }
        let wide: Vec<u16> = s.encode_utf16().collect();
        let format = &self.fonts[font as usize];
        unsafe {
            format.SetTextAlignment(match align {
                Align::Left => DWRITE_TEXT_ALIGNMENT_LEADING,
                Align::Center => DWRITE_TEXT_ALIGNMENT_CENTER,
                Align::Right => DWRITE_TEXT_ALIGNMENT_TRAILING,
            })?;
            self.target.DrawText(
                &wide,
                format,
                &r.d2d(),
                &self.brush(rgb, 1.0)?,
                D2D1_DRAW_TEXT_OPTIONS_CLIP,
                DWRITE_MEASURING_MODE_NATURAL,
            )
        };
        Ok(())
    }

    pub fn measure(&self, s: &str, font: Font) -> Result<f32> {
        let wide: Vec<u16> = s.encode_utf16().collect();
        let mut m = DWRITE_TEXT_METRICS::default();
        unsafe {
            let format = &self.fonts[font as usize];
            format.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_LEADING)?;
            self.dwrite.CreateTextLayout(&wide, format, 4000.0, 100.0)?.GetMetrics(&mut m)?;
        }
        Ok(m.widthIncludingTrailingWhitespace)
    }

    pub fn line(&self, points: &[(f32, f32)], thickness: f32, rgb: u32) -> Result<()> {
        if self.dry.get() || points.len() < 2 {
            return Ok(());
        }
        let point = |&(x, y): &(f32, f32)| D2D_POINT_2F { x, y };
        unsafe {
            let shape = self.factory.CreatePathGeometry()?;
            let sink = shape.Open()?;
            sink.BeginFigure(point(&points[0]), D2D1_FIGURE_BEGIN_HOLLOW);
            for p in &points[1..] {
                sink.AddLine(point(p));
            }
            sink.EndFigure(D2D1_FIGURE_END_OPEN);
            sink.Close()?;
            let shape: ID2D1Geometry = shape.cast()?;
            self.target.DrawGeometry(&shape, &self.brush(rgb, 1.0)?, thickness, &self.round);
        }
        Ok(())
    }
}

pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

pub fn pcwstr(s: &[u16]) -> PCWSTR {
    PCWSTR(s.as_ptr())
}

/// Склейка картинок в один BMP, чтобы посмотреть на результат глазами.
#[cfg(test)]
pub mod sheet {
    pub struct Sheet {
        pixels: Vec<u8>,
        size: (usize, usize),
        next: (usize, usize, usize),
    }

    impl Sheet {
        pub fn new(w: usize, h: usize) -> Self {
            let mut pixels = vec![0u8; w * h * 4];
            for (i, px) in pixels.chunks_mut(4).enumerate() {
                let v = if (i / w / 40 + i % w / 40) % 2 == 0 { 235 } else { 90 };
                px.copy_from_slice(&[v, v, v, 255]);
            }
            Sheet { pixels, size: (w, h), next: (20, 20, 0) }
        }

        pub fn add(&mut self, (px, w, h): (Vec<u8>, i32, i32)) {
            let (w, h) = (w as usize, h as usize);
            assert!(px.chunks(4).any(|p| p[3] > 50), "картинка пуста");
            let (mut x, mut y, mut row) = self.next;
            if x + w > self.size.0 {
                (x, y, row) = (20, y + row + 20, 0);
            }
            assert!(x + w <= self.size.0 && y + h <= self.size.1, "не помещается на лист");
            for line in 0..h {
                for col in 0..w {
                    let s = &px[(line * w + col) * 4..][..4];
                    let d = &mut self.pixels[((y + line) * self.size.0 + x + col) * 4..][..4];
                    for c in 0..3 {
                        d[c] = (s[c] as u32 + d[c] as u32 * (255 - s[3] as u32) / 255).min(255) as u8;
                    }
                }
            }
            self.next = (x + w + 20, y, row.max(h));
        }

        pub fn save(self, name: &str) {
            let (w, h) = (self.size.0 as u32, -(self.size.1 as i32));
            let mut bmp = b"BM".to_vec();
            for v in [54 + self.pixels.len() as u32, 0, 54, 40, w, h as u32, 1 | 32 << 16, 0, 0, 0, 0, 0, 0] {
                bmp.extend(v.to_le_bytes());
            }
            bmp.extend(&self.pixels);
            std::fs::write(std::env::temp_dir().join(name), bmp).unwrap();
        }
    }
}
