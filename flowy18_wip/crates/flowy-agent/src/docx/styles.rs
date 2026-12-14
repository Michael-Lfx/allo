//! Fixed A4 layout. Callers cannot choose fonts, sizes, or margins.

use docx_rs::{LineSpacing, LineSpacingType, RunFonts};

pub(super) const BODY_HALF_POINTS: usize = 22;
pub(super) const TITLE_HALF_POINTS: usize = 44;

pub(super) const fn heading_half_points(level: u8) -> usize {
    match level {
        1 => 32,
        2 => 28,
        3 => 24,
        _ => BODY_HALF_POINTS,
    }
}

pub(super) fn office_fonts() -> RunFonts {
    RunFonts::new()
        .ascii("Calibri")
        .hi_ansi("Calibri")
        .east_asia("Microsoft YaHei")
        .cs("Calibri")
}

/// 1.15 line spacing and 8 pt of space after the paragraph.
pub(super) fn body_spacing() -> LineSpacing {
    LineSpacing::new()
        .after(160)
        .line(276)
        .line_rule(LineSpacingType::Auto)
}
