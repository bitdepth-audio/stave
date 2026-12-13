//! Text for the portable `stave-raster` renderer, and the blit: CoreText
//! paints text straight into the canvas's pixels ([`CoreText`], the
//! macOS `TextPainter`), and `draw_canvas` shows a canvas in a view.
//! Pixels are premultiplied RGBA8, row 0 at the top.

use core::ffi::c_void;

use stave_raster::{Canvas, TextPainter};
use stave_ui::scene::Pt;
use stave_ui::style::Color;

use crate::cf::{CGRect, CfRef};

#[link(name = "CoreGraphics", kind = "framework")]
extern "C" {
    fn CGColorSpaceCreateDeviceRGB() -> *mut c_void;
    fn CGColorSpaceCreateWithName(name: *const c_void) -> *mut c_void;
    static kCGColorSpaceSRGB: *const c_void;
    fn CGBitmapContextCreate(
        data: *mut c_void,
        width: usize,
        height: usize,
        bits_per_component: usize,
        bytes_per_row: usize,
        space: *mut c_void,
        bitmap_info: u32,
    ) -> *mut c_void;
    fn CGContextScaleCTM(c: *mut c_void, sx: f64, sy: f64);
    fn CGDataProviderCreateWithData(
        info: *mut c_void,
        data: *const u8,
        size: usize,
        release: Option<unsafe extern "C" fn(*mut c_void, *const u8, usize)>,
    ) -> *mut c_void;
    fn CGImageCreate(
        width: usize,
        height: usize,
        bits_per_component: usize,
        bits_per_pixel: usize,
        bytes_per_row: usize,
        colorspace: *mut c_void,
        bitmap_info: u32,
        provider: *mut c_void,
        decode: *const f32,
        should_interpolate: bool,
        intent: i32,
    ) -> *mut c_void;
    fn CGContextDrawImage(c: *mut c_void, rect: CGRect, image: *mut c_void);
}

/// kCGImageAlphaPremultipliedLast: RGBA, premultiplied.
const RGBA_PREMULTIPLIED: u32 = 1;

/// macOS text for the software renderer: CoreText, drawn straight into
/// the canvas (a bitmap context over its pixels), so text keeps its
/// place in the paint order. It draws through a context scaled by the
/// backing factor at the font's POINT size, so glyph hinting and line
/// metrics are the Mac's own.
///
/// One bitmap context serves a whole frame: made on the first text of
/// the frame, over the canvas's pixels (which do not move while the
/// frame renders; a different buffer gets a new context), released when
/// the painter drops.
pub struct CoreText {
    pub scale: f64,
    /// The context, and the pixels it draws into.
    ctx: Option<(CfRef, *const u8)>,
}

impl CoreText {
    pub fn new(scale: f64) -> Self {
        Self { scale, ctx: None }
    }

    /// The context over `canvas`'s pixels, made if need be.
    fn context(&mut self, canvas: &mut Canvas) -> Option<*mut c_void> {
        let over = canvas.pixels().as_ptr();
        if self.ctx.as_ref().is_none_or(|(_, p)| *p != over) {
            self.ctx = None;
            let (w, h) = (canvas.w(), canvas.h());
            assert!(
                canvas.pixels().len() >= w * h * 4,
                "a canvas holds its pixels"
            );
            // SAFETY: the context draws into `w × h × 4` bytes the canvas
            // owns; it is used only while those pixels stay put (the next
            // call with moved pixels replaces it).
            let ctx = unsafe {
                let cs = CfRef::from_create(CGColorSpaceCreateDeviceRGB())?;
                let ctx = CGBitmapContextCreate(
                    canvas.pixels_mut().as_mut_ptr().cast(),
                    w,
                    h,
                    8,
                    w * 4,
                    cs.as_ptr(),
                    RGBA_PREMULTIPLIED,
                );
                CfRef::from_create(ctx)?
            };
            // SAFETY: a live context.
            unsafe { CGContextScaleCTM(ctx.as_ptr(), self.scale, self.scale) };
            self.ctx = Some((ctx, over));
        }
        self.ctx.as_ref().map(|(c, _)| c.as_ptr())
    }
}

impl TextPainter for CoreText {
    fn text(
        &mut self,
        canvas: &mut Canvas,
        at: Pt,
        text: &str,
        size: f64,
        color: Color,
        font: &stave_ui::scene::Font,
    ) {
        let (h, k) = (canvas.h() as f64, self.scale);
        let Some(ctx) = self.context(canvas) else {
            return;
        };
        // The context is y-up in points; the canvas is y-down px.
        // SAFETY: a live context over the canvas.
        unsafe { crate::text::draw(ctx, at.x / k, (h - at.y) / k, text, size / k, &color, font) };
    }

    /// In px at `size` px: CoreText measures in points.
    fn width(&self, text: &str, size: f64, font: &stave_ui::scene::Font) -> f64 {
        let k = self.scale;
        crate::text::measure(text, size / k, font) * k
    }
}

/// Show a rendered canvas in a view's (y-up) context, filling `w × h`
/// points. The image borrows the canvas's pixels for the one draw (CG
/// draws synchronously; the image is released before returning).
///
/// # Safety
/// `ctx` is a live CGContext for the current drawing pass.
pub(crate) unsafe fn draw_canvas(ctx: *mut c_void, canvas: &Canvas, w: f64, h: f64) {
    if canvas.w() == 0 || canvas.h() == 0 || canvas.pixels().len() < canvas.w() * canvas.h() * 4 {
        return;
    }
    // SAFETY: the provider borrows the canvas's pixels (length checked
    // above) and the image made from it is drawn and released before this
    // returns; `ctx` is live (this function's contract).
    unsafe {
        let Some(provider) = CfRef::from_create(CGDataProviderCreateWithData(
            core::ptr::null_mut(),
            canvas.pixels().as_ptr(),
            canvas.pixels().len(),
            None,
        )) else {
            return;
        };
        // sRGB: what a window context takes the scenes' (DeviceRGB) fill
        // colours to mean; tagging the image DeviceRGB shifts every pixel.
        let Some(cs) = CfRef::from_create(CGColorSpaceCreateWithName(kCGColorSpaceSRGB)) else {
            return;
        };
        let image = CGImageCreate(
            canvas.w(),
            canvas.h(),
            8,
            32,
            canvas.w() * 4,
            cs.as_ptr(),
            RGBA_PREMULTIPLIED,
            provider.as_ptr(),
            core::ptr::null(),
            false,
            0,
        );
        let Some(image) = CfRef::from_create(image) else {
            return;
        };
        CGContextDrawImage(ctx, CGRect::new(0.0, 0.0, w, h), image.as_ptr());
    }
}

/// Draw the part of `canvas` (a `w × h`-point face) under `dirty` (view
/// coordinates, y up) into `ctx`: a sub-image over the canvas's own
/// pixels, rounded out to whole pixels, so a small invalid rect costs
/// its own pixels, not the window's.
///
/// # Safety
/// `ctx` is the live CGContext of the current drawing pass.
pub(crate) unsafe fn draw_canvas_part(
    ctx: *mut c_void,
    canvas: &Canvas,
    w: f64,
    h: f64,
    dirty: CGRect,
) {
    let (cw, ch) = (canvas.w(), canvas.h());
    if cw == 0 || ch == 0 || w <= 0.0 || h <= 0.0 || canvas.pixels().len() < cw * ch * 4 {
        return;
    }
    let (sx, sy) = (cw as f64 / w, ch as f64 / h);
    // Face rows run down from the top; the view's y runs up.
    let x0 = ((dirty.origin.x * sx).floor().max(0.0) as usize).min(cw);
    let x1 = (((dirty.origin.x + dirty.size.width) * sx).ceil().max(0.0) as usize).min(cw);
    let top = h - (dirty.origin.y + dirty.size.height);
    let y0 = ((top * sy).floor().max(0.0) as usize).min(ch);
    let y1 = (((top + dirty.size.height) * sy).ceil().max(0.0) as usize).min(ch);
    if x1 <= x0 || y1 <= y0 {
        return;
    }
    if (x0, y0, x1, y1) == (0, 0, cw, ch) {
        // SAFETY: this function's contract.
        return unsafe { draw_canvas(ctx, canvas, w, h) };
    }
    let start = (y0 * cw + x0) * 4;
    let length = (y1 - y0 - 1) * cw * 4 + (x1 - x0) * 4;
    let pixels = &canvas.pixels()[start..start + length];
    // SAFETY: the provider borrows the sub-rect's rows of the canvas's
    // pixels (in bounds by the clamps above), and the image made from it
    // is drawn and released before this returns; `ctx` is live.
    unsafe {
        let Some(provider) = CfRef::from_create(CGDataProviderCreateWithData(
            core::ptr::null_mut(),
            pixels.as_ptr(),
            pixels.len(),
            None,
        )) else {
            return;
        };
        let Some(cs) = CfRef::from_create(CGColorSpaceCreateWithName(kCGColorSpaceSRGB)) else {
            return;
        };
        let image = CGImageCreate(
            x1 - x0,
            y1 - y0,
            8,
            32,
            cw * 4,
            cs.as_ptr(),
            RGBA_PREMULTIPLIED,
            provider.as_ptr(),
            core::ptr::null(),
            false,
            0,
        );
        let Some(image) = CfRef::from_create(image) else {
            return;
        };
        let at = CGRect::new(
            x0 as f64 / sx,
            h - y1 as f64 / sy,
            (x1 - x0) as f64 / sx,
            (y1 - y0) as f64 / sy,
        );
        CGContextDrawImage(ctx, at, image.as_ptr());
    }
}
