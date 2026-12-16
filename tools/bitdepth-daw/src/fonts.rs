//! Fallback glyphs for egui's built-in fonts, which lack arrows (→) and
//! other symbols Bloom's text uses: they drew as empty boxes.

use eframe::egui::Context;

/// macOS's symbols font (under 1 MB), present on every Mac.
#[cfg(target_os = "macos")]
fn symbols() -> Option<std::path::PathBuf> {
    Some("/System/Library/Fonts/Apple Symbols.ttf".into())
}

/// Segoe UI Symbol (about 2 MB), part of every Windows since 7.
#[cfg(windows)]
fn symbols() -> Option<std::path::PathBuf> {
    let windows = std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
    Some(
        std::path::Path::new(&windows)
            .join("Fonts")
            .join("seguisym.ttf"),
    )
}

/// No symbols font is part of every other system.
#[cfg(not(any(target_os = "macos", windows)))]
fn symbols() -> Option<std::path::PathBuf> {
    None
}

/// Add the system symbols font after egui's own fonts in every family, so
/// it only supplies glyphs they lack. Without the file nothing changes.
pub fn install(ctx: &Context) {
    use eframe::egui::{FontData, FontDefinitions, FontFamily};
    let Some(bytes) = symbols().and_then(|path| std::fs::read(path).ok()) else {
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

#[cfg(all(test, any(target_os = "macos", windows)))]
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
