//! Fallback glyphs for egui's built-in fonts, which lack arrows (→) and
//! other symbols Bloom's text uses: they drew as empty boxes.

use eframe::egui::Context;

/// macOS's symbols font (under 1 MB), present on every Mac.
#[cfg(target_os = "macos")]
const SYMBOLS: &str = "/System/Library/Fonts/Apple Symbols.ttf";

/// Add the system symbols font after egui's own fonts in every family, so
/// it only supplies glyphs they lack. Without the file nothing changes.
pub fn install(ctx: &Context) {
    #[cfg(target_os = "macos")]
    {
        use eframe::egui::{FontData, FontDefinitions, FontFamily};
        let Ok(bytes) = std::fs::read(SYMBOLS) else {
            return;
        };
        let mut fonts = FontDefinitions::default();
        fonts
            .font_data
            .insert("symbols".into(), FontData::from_owned(bytes));
        for family in [FontFamily::Proportional, FontFamily::Monospace] {
            fonts
                .families
                .entry(family)
                .or_default()
                .push("symbols".into());
        }
        ctx.set_fonts(fonts);
    }
    #[cfg(not(target_os = "macos"))]
    let _ = ctx;
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use eframe::egui::Context;

    use crate::theme::{sans, TITLE};

    fn has_arrow(ctx: &Context) -> bool {
        let _ = ctx.run(Default::default(), |_| {});
        ctx.fonts(|f| f.has_glyph(&sans(TITLE), '→'))
    }

    #[test]
    fn arrows_draw_with_the_fallback_and_not_without() {
        assert!(
            !has_arrow(&Context::default()),
            "egui's own fonts lack → (else this fallback is unneeded)"
        );
        let ctx = Context::default();
        super::install(&ctx);
        assert!(has_arrow(&ctx));
    }
}
