// Direct2D + DirectWrite rendering for the overlay.
//
// The overlay window is layered with per-pixel alpha. Each frame is drawn
// into a 32-bit DIB section through an ID2D1DCRenderTarget, then presented
// with UpdateLayeredWindow. All drawing coordinates are logical pixels
// (720x140); a scale transform maps them to
// physical pixels for the current DPI.

use crate::input::DisplayKey;
use std::collections::{HashMap, HashSet};
use windows::{
    core::{w, Result},
    Foundation::Numerics::Matrix3x2,
    Win32::{
        Foundation::{COLORREF, HWND, POINT, RECT, SIZE},
        Graphics::{
            Direct2D::{
                Common::{
                    D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_GRADIENT_STOP,
                    D2D1_PIXEL_FORMAT, D2D_POINT_2F, D2D_RECT_F,
                },
                D2D1CreateFactory, ID2D1Brush, ID2D1DCRenderTarget, ID2D1Factory,
                ID2D1SolidColorBrush, D2D1_DRAW_TEXT_OPTIONS_NONE, D2D1_EXTEND_MODE_CLAMP,
                D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1_FEATURE_LEVEL_DEFAULT, D2D1_GAMMA_2_2,
                D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES, D2D1_RENDER_TARGET_PROPERTIES,
                D2D1_RENDER_TARGET_TYPE_DEFAULT, D2D1_RENDER_TARGET_USAGE_NONE, D2D1_ROUNDED_RECT,
                D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE,
            },
            DirectWrite::{
                DWriteCreateFactory, IDWriteFactory, IDWriteTextFormat, DWRITE_FACTORY_TYPE_SHARED,
                DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT_BOLD,
                DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
                DWRITE_TEXT_ALIGNMENT_CENTER, DWRITE_WORD_WRAPPING_NO_WRAP,
            },
            Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM,
            Gdi::{
                CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, SelectObject,
                AC_SRC_ALPHA, AC_SRC_OVER, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, BLENDFUNCTION,
                DIB_RGB_COLORS, HBITMAP, HDC, HGDIOBJ,
            },
        },
        UI::WindowsAndMessaging::{UpdateLayeredWindow, ULW_ALPHA},
    },
};

pub const LOGICAL_WIDTH: f32 = 720.0;
pub const LOGICAL_HEIGHT: f32 = 140.0;

const WIDE_KEYS: [&str; 10] = [
    "Ctrl",
    "Shift",
    "Alt",
    "Win",
    "Enter",
    "Space",
    "Backspace",
    "Tab",
    "Esc",
    "PrtSc",
];

/// Everything the renderer needs for one frame. Animation state lives in
/// main.rs; this struct is just a snapshot of values for this frame.
pub struct Frame<'a> {
    pub keys: &'a [DisplayKey],
    pub pressed: &'a HashSet<u16>,
    /// 0.0 = fully up, 1.0 = fully pressed, per key id.
    pub pressed_amount: &'a HashMap<u16, f32>,
    pub repeat_count: u32,
    /// Pill opacity 0.0..=1.0.
    pub opacity: f32,
    /// Pill vertical slide offset in logical pixels (5 when hidden).
    pub slide_y: f32,
    /// Pill scale (0.985 hidden, 1.0 shown, up to 1.012 on repeat pulse).
    pub pill_scale: f32,
    /// Key pop progress 0.0..=1.0, already eased.
    pub pop: f32,
    /// Status toast: text, opacity, slide offset.
    pub toast: Option<(&'a str, f32, f32)>,
}

pub struct Renderer {
    target: ID2D1DCRenderTarget,
    write_factory: IDWriteFactory,
    key_format: IDWriteTextFormat,
    sub_format: IDWriteTextFormat,
    plus_format: IDWriteTextFormat,
    badge_format: IDWriteTextFormat,
    toast_format: IDWriteTextFormat,
    memory_dc: HDC,
    bitmap: HBITMAP,
    old_bitmap: HGDIOBJ,
    width: i32,
    height: i32,
    scale: f32,
}

impl Renderer {
    pub fn new(width: i32, height: i32, scale: f32) -> Result<Self> {
        unsafe {
            let factory: ID2D1Factory = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
            let properties = D2D1_RENDER_TARGET_PROPERTIES {
                r#type: D2D1_RENDER_TARGET_TYPE_DEFAULT,
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                },
                dpiX: 96.0,
                dpiY: 96.0,
                usage: D2D1_RENDER_TARGET_USAGE_NONE,
                minLevel: D2D1_FEATURE_LEVEL_DEFAULT,
            };
            let target = factory.CreateDCRenderTarget(&properties)?;
            target.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);

            let write_factory: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
            let key_format = make_format(&write_factory, 26.0, DWRITE_FONT_WEIGHT_SEMI_BOLD)?;
            let sub_format = make_format(&write_factory, 14.0, DWRITE_FONT_WEIGHT_SEMI_BOLD)?;
            let plus_format = make_format(&write_factory, 20.0, DWRITE_FONT_WEIGHT_SEMI_BOLD)?;
            let badge_format = make_format(&write_factory, 16.0, DWRITE_FONT_WEIGHT_BOLD)?;
            let toast_format = make_format(&write_factory, 14.0, DWRITE_FONT_WEIGHT_SEMI_BOLD)?;

            let memory_dc = CreateCompatibleDC(None);
            let (bitmap, old_bitmap) = create_dib(memory_dc, width, height);

            Ok(Self {
                target,
                write_factory,
                key_format,
                sub_format,
                plus_format,
                badge_format,
                toast_format,
                memory_dc,
                bitmap,
                old_bitmap,
                width,
                height,
                scale,
            })
        }
    }

    pub fn resize(&mut self, width: i32, height: i32, scale: f32) {
        if width == self.width && height == self.height {
            self.scale = scale;
            return;
        }
        unsafe {
            let (bitmap, _) = create_dib(self.memory_dc, width, height);
            let _ = DeleteObject(self.bitmap);
            self.bitmap = bitmap;
            self.width = width;
            self.height = height;
            self.scale = scale;
        }
    }

    /// Draw one frame and present it on the layered window at (x, y) in
    /// physical screen pixels.
    pub fn draw(&self, window: HWND, x: i32, y: i32, frame: &Frame) {
        unsafe {
            let rect = RECT {
                left: 0,
                top: 0,
                right: self.width,
                bottom: self.height,
            };
            if self.target.BindDC(self.memory_dc, &rect).is_err() {
                return;
            }
            self.target.BeginDraw();
            self.target.SetTransform(&Matrix3x2 {
                M11: self.scale,
                M12: 0.0,
                M21: 0.0,
                M22: self.scale,
                M31: 0.0,
                M32: 0.0,
            });
            self.target.Clear(Some(&color(0, 0, 0, 0.0)));

            if frame.opacity > 0.001 && !frame.keys.is_empty() {
                self.draw_pill(frame);
            }
            if let Some((text, opacity, slide_y)) = frame.toast {
                if opacity > 0.001 {
                    self.draw_toast(text, opacity, slide_y);
                }
            }

            if self.target.EndDraw(None, None).is_err() {
                return;
            }

            let destination = POINT { x, y };
            let size = SIZE {
                cx: self.width,
                cy: self.height,
            };
            let source = POINT { x: 0, y: 0 };
            let blend = BLENDFUNCTION {
                BlendOp: AC_SRC_OVER as u8,
                BlendFlags: 0,
                SourceConstantAlpha: 255,
                AlphaFormat: AC_SRC_ALPHA as u8,
            };
            let _ = UpdateLayeredWindow(
                window,
                None,
                Some(&destination),
                Some(&size),
                self.memory_dc,
                Some(&source),
                COLORREF(0),
                Some(&blend),
                ULW_ALPHA,
            );
        }
    }

    fn draw_pill(&self, frame: &Frame) {
        // Layout: keycaps + plus separators + optional repeat badge,
        // mirroring the CSS flex row (gap 10, pill padding 22x14/16).
        let key_widths: Vec<f32> = frame.keys.iter().map(|k| self.key_width(k)).collect();
        let badge_width = if frame.repeat_count > 1 {
            let label = format!("\u{00d7}{}", frame.repeat_count);
            (self.measure(&label, &self.badge_format) + 20.0).max(38.0)
        } else {
            0.0
        };
        let plus_count = frame.keys.len().saturating_sub(1) as f32;
        let track_width: f32 = key_widths.iter().sum::<f32>()
            + plus_count * (14.0 + 20.0)
            + if badge_width > 0.0 {
                14.0 + badge_width
            } else {
                0.0
            };
        let pill_width = track_width + 44.0;
        let pill_height = 84.0;
        let center_x = LOGICAL_WIDTH / 2.0;
        let center_y = LOGICAL_HEIGHT / 2.0 + frame.slide_y;
        let scaled_w = pill_width * frame.pill_scale;
        let scaled_h = pill_height * frame.pill_scale;
        let pill = D2D_RECT_F {
            left: center_x - scaled_w / 2.0,
            top: center_y - scaled_h / 2.0,
            right: center_x + scaled_w / 2.0,
            bottom: center_y + scaled_h / 2.0,
        };
        let opacity = frame.opacity;

        // Soft shadow: a few offset translucent layers instead of a blur,
        // kept faint so the pill stays low-profile.
        for i in 1..=3 {
            let grow = i as f32 * 3.0;
            let shadow = D2D_RECT_F {
                left: pill.left - grow,
                top: pill.top - grow + 4.0,
                right: pill.right + grow,
                bottom: pill.bottom + grow + 4.0,
            };
            self.fill_rounded(shadow, 20.0 + grow, color(0, 0, 0, 0.06 * opacity));
        }
        self.fill_rounded(pill, 20.0, color(16, 16, 20, 0.80 * opacity));
        self.stroke_rounded(pill, 20.0, color(255, 255, 255, 0.10 * opacity), 1.0);

        // Keycaps, centered as a track inside the pill.
        let scale = frame.pill_scale;
        let mut cursor = center_x - (track_width * scale) / 2.0;
        let key_top = center_y - (54.0 * scale) / 2.0;
        for (index, key) in frame.keys.iter().enumerate() {
            if index > 0 {
                cursor += 14.0 * scale;
                let plus_rect = D2D_RECT_F {
                    left: cursor,
                    top: key_top,
                    right: cursor + 20.0 * scale,
                    bottom: key_top + 54.0 * scale,
                };
                self.draw_text(
                    "+",
                    &self.plus_format,
                    plus_rect,
                    color(255, 255, 255, 0.35 * opacity),
                );
                cursor += 20.0 * scale;
            }
            let width = key_widths[index] * scale;
            let amount = frame.pressed_amount.get(&key.id).copied().unwrap_or(
                if frame.pressed.contains(&key.id) {
                    1.0
                } else {
                    0.0
                },
            );
            self.draw_keycap(key, cursor, key_top, width, 54.0 * scale, amount, frame);
            cursor += width;
            if index + 1 < frame.keys.len() {
                cursor += 0.0; // gap is added before the plus sign
            }
        }
        if badge_width > 0.0 {
            cursor += 14.0 * scale;
            let badge = D2D_RECT_F {
                left: cursor,
                top: center_y - 16.0 * scale,
                right: cursor + badge_width * scale,
                bottom: center_y + 16.0 * scale,
            };
            self.fill_rounded(badge, 16.0 * scale, color(165, 180, 252, 0.12 * opacity));
            self.stroke_rounded(
                badge,
                16.0 * scale,
                color(165, 180, 252, 0.28 * opacity),
                1.0,
            );
            let label = format!("\u{00d7}{}", frame.repeat_count);
            self.draw_text(
                &label,
                &self.badge_format,
                badge,
                color(165, 180, 252, opacity),
            );
        }
    }

    fn draw_keycap(
        &self,
        key: &DisplayKey,
        x: f32,
        y: f32,
        width: f32,
        height: f32,
        pressed_amount: f32,
        frame: &Frame,
    ) {
        let opacity = frame.opacity;
        // Key pop, kept subtle: scale 0.96 -> 1.0, translateY 2 -> 0.
        let pop_scale = 0.96 + 0.04 * frame.pop;
        let pop_y = 2.0 * (1.0 - frame.pop);
        // Pressed: translateY 2, lip 3 -> 1, scale 0.99.
        let press_y = 2.0 * pressed_amount;
        let lip = 3.0 - 2.0 * pressed_amount;
        let total_scale = pop_scale * (1.0 - 0.01 * pressed_amount);

        let w = width * total_scale;
        let h = height * total_scale;
        let left = x + (width - w) / 2.0;
        let top = y + (height - h) / 2.0 + pop_y + press_y;
        let rect = D2D_RECT_F {
            left,
            top,
            right: left + w,
            bottom: top + h,
        };

        // Shadow under the cap.
        let shadow = D2D_RECT_F {
            left: rect.left,
            top: rect.top + 4.0 - 3.0 * pressed_amount,
            right: rect.right,
            bottom: rect.bottom + 4.0 - 3.0 * pressed_amount,
        };
        self.fill_rounded(shadow, 12.0, color(0, 0, 0, 0.20 * opacity * frame.pop));

        // Lip: dark rounded rect behind, visible at the bottom edge.
        self.fill_rounded(rect, 12.0, color(16, 16, 20, opacity * frame.pop));

        // Cap face with vertical gradient, stopping above the lip.
        let face = D2D_RECT_F {
            bottom: rect.bottom - lip,
            ..rect
        };
        let (top_color, bottom_color) = if pressed_amount > 0.5 {
            ((59, 59, 71), (42, 42, 51))
        } else {
            ((45, 45, 53), (34, 34, 41))
        };
        if let Ok(brush) = self.gradient_brush(face, top_color, bottom_color, opacity * frame.pop) {
            unsafe {
                self.target.FillRoundedRectangle(
                    &D2D1_ROUNDED_RECT {
                        rect: face,
                        radiusX: 12.0,
                        radiusY: 12.0,
                    },
                    &brush,
                );
            }
        }

        // Border, accent-tinted while pressed, plus the outer accent ring.
        let border = if pressed_amount > 0.01 {
            color(
                165,
                180,
                252,
                (0.12 + 0.18 * pressed_amount) * opacity * frame.pop,
            )
        } else {
            color(255, 255, 255, 0.16 * opacity * frame.pop)
        };
        self.stroke_rounded(face, 12.0, border, 1.0);
        if pressed_amount > 0.01 {
            let ring = D2D_RECT_F {
                left: face.left - 2.0,
                top: face.top - 2.0,
                right: face.right + 2.0,
                bottom: face.bottom + 2.0,
            };
            self.stroke_rounded(
                ring,
                14.0,
                color(165, 180, 252, 0.08 * pressed_amount * opacity * frame.pop),
                2.0,
            );
        }

        match &key.sub_label {
            // Dual legend like a real keycap face: produced symbol on top,
            // base key smaller and dimmer below it.
            Some(sub_label) => {
                let face_height = face.bottom - face.top;
                let main_rect = D2D_RECT_F {
                    top: face.top + face_height * 0.02,
                    bottom: face.top + face_height * 0.64,
                    ..face
                };
                let sub_rect = D2D_RECT_F {
                    top: face.top + face_height * 0.58,
                    bottom: face.bottom - face_height * 0.02,
                    ..face
                };
                self.draw_text(
                    &key.label,
                    &self.key_format,
                    main_rect,
                    color(247, 247, 250, opacity * frame.pop),
                );
                self.draw_text(
                    sub_label,
                    &self.sub_format,
                    sub_rect,
                    color(247, 247, 250, 0.55 * opacity * frame.pop),
                );
            }
            None => {
                self.draw_text(
                    &key.label,
                    &self.key_format,
                    face,
                    color(247, 247, 250, opacity * frame.pop),
                );
            }
        }
    }

    fn draw_toast(&self, text: &str, opacity: f32, slide_y: f32) {
        let width = self.measure(text, &self.toast_format) + 32.0;
        let height = 34.0;
        let rect = D2D_RECT_F {
            left: (LOGICAL_WIDTH - width) / 2.0,
            top: LOGICAL_HEIGHT - 14.0 - height + slide_y,
            right: (LOGICAL_WIDTH + width) / 2.0,
            bottom: LOGICAL_HEIGHT - 14.0 + slide_y,
        };
        self.fill_rounded(rect, 17.0, color(16, 16, 20, 0.84 * opacity));
        self.stroke_rounded(rect, 17.0, color(255, 255, 255, 0.14 * opacity), 1.0);
        self.draw_text(
            text,
            &self.toast_format,
            rect,
            color(228, 228, 236, opacity),
        );
    }

    fn key_width(&self, key: &DisplayKey) -> f32 {
        // Width follows the main legend; dual-legend caps are single
        // characters and keep the standard 54px width.
        let label = key.label.as_str();
        let text_width = self.measure(label, &self.key_format);
        let padding = if WIDE_KEYS.contains(&label) || label.chars().count() > 2 {
            44.0
        } else {
            36.0
        };
        let minimum = if WIDE_KEYS.contains(&label) {
            78.0
        } else {
            54.0
        };
        (text_width + padding).max(minimum)
    }

    fn measure(&self, text: &str, format: &IDWriteTextFormat) -> f32 {
        let wide: Vec<u16> = text.encode_utf16().collect();
        unsafe {
            match self
                .write_factory
                .CreateTextLayout(&wide, format, LOGICAL_WIDTH, LOGICAL_HEIGHT)
            {
                Ok(layout) => {
                    let mut metrics = Default::default();
                    if layout.GetMetrics(&mut metrics).is_ok() {
                        return metrics.width;
                    }
                    0.0
                }
                Err(_) => 0.0,
            }
        }
    }

    fn draw_text(
        &self,
        text: &str,
        format: &IDWriteTextFormat,
        rect: D2D_RECT_F,
        fill: D2D1_COLOR_F,
    ) {
        let wide: Vec<u16> = text.encode_utf16().collect();
        unsafe {
            let Ok(layout) = self.write_factory.CreateTextLayout(
                &wide,
                format,
                (rect.right - rect.left).max(1.0),
                (rect.bottom - rect.top).max(1.0),
            ) else {
                return;
            };
            let Ok(brush) = self.target.CreateSolidColorBrush(&fill, None) else {
                return;
            };
            self.target.DrawTextLayout(
                D2D_POINT_2F {
                    x: rect.left,
                    y: rect.top,
                },
                &layout,
                &brush,
                D2D1_DRAW_TEXT_OPTIONS_NONE,
            );
        }
    }

    fn fill_rounded(&self, rect: D2D_RECT_F, radius: f32, fill: D2D1_COLOR_F) {
        unsafe {
            if let Ok(brush) = self.target.CreateSolidColorBrush(&fill, None) {
                self.target.FillRoundedRectangle(
                    &D2D1_ROUNDED_RECT {
                        rect,
                        radiusX: radius,
                        radiusY: radius,
                    },
                    &brush,
                );
            }
        }
    }

    fn stroke_rounded(&self, rect: D2D_RECT_F, radius: f32, stroke: D2D1_COLOR_F, width: f32) {
        unsafe {
            if let Ok(brush) = self.target.CreateSolidColorBrush(&stroke, None) {
                self.target.DrawRoundedRectangle(
                    &D2D1_ROUNDED_RECT {
                        rect,
                        radiusX: radius,
                        radiusY: radius,
                    },
                    &brush,
                    width,
                    None,
                );
            }
        }
    }

    fn gradient_brush(
        &self,
        rect: D2D_RECT_F,
        top: (u8, u8, u8),
        bottom: (u8, u8, u8),
        alpha: f32,
    ) -> Result<ID2D1Brush> {
        unsafe {
            let stops = [
                D2D1_GRADIENT_STOP {
                    position: 0.0,
                    color: color(top.0, top.1, top.2, alpha),
                },
                D2D1_GRADIENT_STOP {
                    position: 1.0,
                    color: color(bottom.0, bottom.1, bottom.2, alpha),
                },
            ];
            let collection = self.target.CreateGradientStopCollection(
                &stops,
                D2D1_GAMMA_2_2,
                D2D1_EXTEND_MODE_CLAMP,
            )?;
            let properties = D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES {
                startPoint: D2D_POINT_2F {
                    x: rect.left,
                    y: rect.top,
                },
                endPoint: D2D_POINT_2F {
                    x: rect.left,
                    y: rect.bottom,
                },
            };
            let brush = self
                .target
                .CreateLinearGradientBrush(&properties, None, &collection)?;
            Ok(windows::core::Interface::cast(&brush)?)
        }
    }

    // Kept so the solid brush type is named once for readability of the
    // helper signatures above.
    #[allow(dead_code)]
    fn solid(&self, fill: D2D1_COLOR_F) -> Result<ID2D1SolidColorBrush> {
        unsafe { self.target.CreateSolidColorBrush(&fill, None) }
    }
}

impl Drop for Renderer {
    fn drop(&mut self) {
        unsafe {
            let _ = SelectObject(self.memory_dc, self.old_bitmap);
            let _ = DeleteObject(self.bitmap);
            let _ = DeleteDC(self.memory_dc);
        }
    }
}

fn make_format(
    factory: &IDWriteFactory,
    size: f32,
    weight: windows::Win32::Graphics::DirectWrite::DWRITE_FONT_WEIGHT,
) -> Result<IDWriteTextFormat> {
    unsafe {
        let format = factory.CreateTextFormat(
            w!("Segoe UI"),
            None,
            weight,
            DWRITE_FONT_STYLE_NORMAL,
            DWRITE_FONT_STRETCH_NORMAL,
            size,
            w!("en-us"),
        )?;
        format.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER)?;
        format.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER)?;
        format.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
        Ok(format)
    }
}

unsafe fn create_dib(dc: HDC, width: i32, height: i32) -> (HBITMAP, HGDIOBJ) {
    let info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width,
            // Negative height = top-down bitmap, matching screen coordinates.
            biHeight: -height,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
    let bitmap = CreateDIBSection(dc, &info, DIB_RGB_COLORS, &mut bits, None, 0)
        .expect("CreateDIBSection failed");
    let old = SelectObject(dc, bitmap);
    (bitmap, old)
}

fn color(red: u8, green: u8, blue: u8, alpha: f32) -> D2D1_COLOR_F {
    D2D1_COLOR_F {
        r: red as f32 / 255.0,
        g: green as f32 / 255.0,
        b: blue as f32 / 255.0,
        a: alpha.clamp(0.0, 1.0),
    }
}
