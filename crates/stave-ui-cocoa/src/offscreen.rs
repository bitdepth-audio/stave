//! Text for the portable `stave-raster` renderer, and the blit: CoreText
//! paints text straight into the canvas's pixels ([`CoreText`], the
//! macOS `TextPainter`), and [`Blitter`] shows a canvas in a view while
//! reusing CoreGraphics color spaces, data providers and images.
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
    fn CGContextSaveGState(c: *mut c_void);
    fn CGContextRestoreGState(c: *mut c_void);
    fn CGContextClipToRect(c: *mut c_void, rect: CGRect);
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

#[derive(Copy, Clone, PartialEq, Eq)]
struct CtxKey {
    ptr: *const u8,
    w: usize,
    h: usize,
    scale_bits: u64,
}

/// macOS text for the software renderer: CoreText, drawn straight into
/// the canvas (a bitmap context over its pixels), so text keeps its
/// place in the paint order. It draws through a context scaled by the
/// backing factor at the font's POINT size, so glyph hinting and line
/// metrics are the Mac's own.
///
/// Reused across frames: the bitmap context and its color space are
/// created once for a canvas buffer and backing scale, and rebuilt only
/// if the canvas resizes or the window moves to a different scale.
pub struct CoreText {
    pub scale: f64,
    device_rgb: Option<CfRef>,
    ctx: Option<(CfRef, CtxKey)>,
}

impl CoreText {
    pub fn new(scale: f64) -> Self {
        Self {
            scale,
            device_rgb: None,
            ctx: None,
        }
    }

    /// The context over `canvas`'s pixels, made if need be.
    fn context(&mut self, canvas: &mut Canvas) -> Option<*mut c_void> {
        let (w, h) = (canvas.w(), canvas.h());
        if w == 0 || h == 0 {
            return None;
        }
        let key = CtxKey {
            ptr: canvas.pixels().as_ptr(),
            w,
            h,
            scale_bits: self.scale.to_bits(),
        };
        if self.ctx.as_ref().is_none_or(|(_, k)| *k != key) {
            self.ctx = None;
            assert!(
                canvas.pixels().len() >= w * h * 4,
                "a canvas holds its pixels"
            );
            if self.device_rgb.is_none() {
                // SAFETY: CoreGraphics constructor returning a +1 CF object.
                self.device_rgb = unsafe { CfRef::from_create(CGColorSpaceCreateDeviceRGB()) };
            }
            let cs = self.device_rgb.as_ref()?;
            // SAFETY: the context draws into `w × h × 4` bytes the canvas
            // owns; `key` invalidates it whenever the pointer, size or
            // scale changes.
            let ctx = unsafe {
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
            self.ctx = Some((ctx, key));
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

#[derive(Copy, Clone, PartialEq, Eq)]
struct ImageKey {
    ptr: *const u8,
    w: usize,
    h: usize,
    generation: u64,
}

/// Persistent CoreGraphics blitter for one `FaceView`: caches the sRGB
/// color space, the `CGDataProvider` over `Canvas`'s pixel slice, and the
/// `CGImage` for the current canvas generation, blitting dirty sub-rects
/// via `CGContextClipToRect` with zero pixel-buffer allocations.
#[derive(Default)]
pub(crate) struct Blitter {
    srgb: Option<CfRef>,
    provider: Option<(CfRef, *const u8, usize)>,
    image: Option<(CfRef, ImageKey)>,
}

impl Blitter {
    /// Blit the `dirty` region (view points, y-up) of `canvas` (`w × h`
    /// points, pixel generation `generation`) into `ctx`.
    ///
    /// # Safety
    /// `ctx` is the live `CGContext` of the current drawing pass, and
    /// `canvas` outlives this call (its backing buffer stays valid while
    /// `Blitter` belongs to the same `Ui`).
    pub(crate) unsafe fn draw(
        &mut self,
        ctx: *mut c_void,
        canvas: &Canvas,
        generation: u64,
        w: f64,
        h: f64,
        dirty: CGRect,
    ) {
        let (cw, ch) = (canvas.w(), canvas.h());
        let byte_len = cw.saturating_mul(ch).saturating_mul(4);
        if cw == 0 || ch == 0 || w <= 0.0 || h <= 0.0 || canvas.pixels().len() < byte_len {
            return;
        }
        let x0 = dirty.origin.x.max(0.0);
        let y0 = dirty.origin.y.max(0.0);
        let x1 = (dirty.origin.x + dirty.size.width).min(w);
        let y1 = (dirty.origin.y + dirty.size.height).min(h);
        if x1 <= x0 || y1 <= y0 {
            return;
        }
        if self.srgb.is_none() {
            // sRGB: what a window context takes the scenes' (DeviceRGB)
            // fill colours to mean; tagging DeviceRGB shifts every pixel.
            // SAFETY: CoreGraphics named color space constructor (+1 CF).
            self.srgb =
                unsafe { CfRef::from_create(CGColorSpaceCreateWithName(kCGColorSpaceSRGB)) };
        }
        let Some(cs) = self.srgb.as_ref() else {
            return;
        };
        let ptr = canvas.pixels().as_ptr();
        if self
            .provider
            .as_ref()
            .is_none_or(|(_, p, len)| *p != ptr || *len != byte_len)
        {
            self.image = None;
            // SAFETY: borrows `canvas.pixels()` (`byte_len` checked above).
            let provider = unsafe {
                CfRef::from_create(CGDataProviderCreateWithData(
                    core::ptr::null_mut(),
                    ptr,
                    byte_len,
                    None,
                ))
            };
            let Some(provider) = provider else {
                return;
            };
            self.provider = Some((provider, ptr, byte_len));
        }
        let provider = &self.provider.as_ref().expect("set above").0;
        let key = ImageKey {
            ptr,
            w: cw,
            h: ch,
            generation,
        };
        if self.image.as_ref().is_none_or(|(_, k)| *k != key) {
            // SAFETY: `provider` and `cs` are valid CF objects covering
            // `cw × ch × 4` bytes. Refreshing the lightweight CGImage
            // header when `generation` advances ensures macOS 14+
            // CGDisplayList backing stores never reuse a stale texture
            // from an earlier frame while reusing the image across
            // unchanged expose/scroll redraws.
            let image = unsafe {
                CfRef::from_create(CGImageCreate(
                    cw,
                    ch,
                    8,
                    32,
                    cw * 4,
                    cs.as_ptr(),
                    RGBA_PREMULTIPLIED,
                    provider.as_ptr(),
                    core::ptr::null(),
                    false,
                    0,
                ))
            };
            let Some(image) = image else {
                return;
            };
            self.image = Some((image, key));
        }
        let image = &self.image.as_ref().expect("set above").0;
        let bounds = CGRect::new(0.0, 0.0, w, h);
        let full = x0 <= 0.0 && y0 <= 0.0 && x1 >= w && y1 >= h;
        // SAFETY: `ctx` and `image` are live for this draw pass.
        unsafe {
            if full {
                CGContextDrawImage(ctx, bounds, image.as_ptr());
            } else {
                CGContextSaveGState(ctx);
                CGContextClipToRect(ctx, CGRect::new(x0, y0, x1 - x0, y1 - y0));
                CGContextDrawImage(ctx, bounds, image.as_ptr());
                CGContextRestoreGState(ctx);
            }
        }
    }

    /// Drop cached provider/image references before `Canvas` reallocates
    /// if needed (drop order in `Ui` also drops `blitter` before `canvas`).
    pub(crate) fn clear_image(&mut self) {
        self.image = None;
        self.provider = None;
    }
}
