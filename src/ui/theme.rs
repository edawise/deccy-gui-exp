//! The Rune-only dark palette and fixed chrome sizes for the shell.
//!
//! Rune's semantic tokens ([`tok::theme`]) cover the standard surfaces and
//! text; the extra colours here are the app's own accents (validate problems,
//! stale pins, drift, selection) authored as sRGB hex and converted once per
//! view. Nothing in this module mentions the old toolkit.

use rune::tok;
use rune::{hex, Color};

/// Window background.
pub const TOOLBAR_H: f32 = 44.0;
pub const STATUS_H: f32 = 26.0;
pub const DRAWER_HEADER_H: f32 = 30.0;
pub const MIN_RAIL_W: f32 = 180.0;
pub const MIN_DRAWER_H: f32 = 120.0;
pub const MAX_DRAWER_H: f32 = 620.0;

/// Alpha an edge fades to when it lies outside the selected neighbourhood
/// (the legacy pane's `theme::DIFF_EDGE_DIM_ALPHA`).
pub const DIFF_EDGE_DIM_ALPHA: f32 = 0.15;

/// The dark palette used by every surface in the shell.
pub struct Theme {
    /// Rune's own semantic tokens (background, card, text, separators, ...).
    pub base: tok::Theme,
    pub accent: Color,
    pub warn: Color,
    pub danger: Color,
    pub ok: Color,
    pub purple: Color,
    pub border: Color,
    pub raised: Color,
    pub selection: Color,
    pub overlay: Color,
    pub canvas: Color,
}

fn c(value: &str) -> Color {
    hex(value).unwrap_or_default()
}

impl Theme {
    pub fn dark() -> Self {
        Self {
            base: tok::theme(true),
            accent: c("#38bdf8"),
            warn: c("#fbbf24"),
            danger: c("#fb7185"),
            ok: c("#34d399"),
            purple: c("#a78bfa"),
            border: c("#3f3f46"),
            raised: c("#27272a"),
            selection: c("#38bdf82e"),
            overlay: c("#09090ba6"),
            canvas: c("#0c0c0e"),
        }
    }
}
