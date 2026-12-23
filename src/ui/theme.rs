//! The Rune-only dark palette, token scales and fixed chrome sizes for the shell.
//!
//! Rune's semantic tokens ([`tok::theme`]) cover the standard surfaces and
//! text; the extra colours here are the app's own surface hierarchy, accents
//! (validate problems, stale pins, drift, selection) and widget state tokens.
//! Nothing in this module mentions the old toolkit.

use rune::tok;
use rune::{hex, Color, Shadow, TextStyle};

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
#[derive(Clone)]
pub struct Theme {
    /// Rune's own semantic tokens (background, card, text, separators, ...).
    pub base: tok::Theme,

    // ---- semantic palette (kept for existing views) ----
    pub accent: Color,
    pub warn: Color,
    pub danger: Color,
    pub ok: Color,
    pub purple: Color,
    pub raised: Color,
    pub selection: Color,
    pub overlay: Color,

    // ---- surface hierarchy ----
    /// Recessed canvas behind the graph and panes.
    pub canvas: Color,
    /// Base application surface (toolbar, rails, panels).
    pub surface: Color,
    /// Raised control / grouped card surface.
    pub surface_raised: Color,
    /// Popover, menu and modal surface above everything else.
    pub surface_overlay: Color,

    // ---- borders ----
    /// Hairline separator.
    pub border_subtle: Color,
    /// Standard control / panel border.
    pub border: Color,
    /// Emphasised border (hovered control, active divider).
    pub border_strong: Color,

    // ---- text hierarchy ----
    /// Primary text.
    pub text: Color,
    /// Secondary labels and inactive controls.
    pub text_secondary: Color,
    /// Hints, timestamps, shortcuts and quiet notes.
    pub text_tertiary: Color,

    // ---- accent interaction states ----
    pub accent_hover: Color,
    pub accent_press: Color,
    /// Low-alpha accent wash for selected rows/segments.
    pub accent_selected: Color,

    // ---- neutral interaction washes ----
    /// Low-alpha fill for hovered controls.
    pub hover: Color,
    /// Low-alpha fill for held controls.
    pub pressed: Color,

    // ---- radius scale ----
    pub radius_sm: f32,
    pub radius_md: f32,
    pub radius_lg: f32,
    pub radius_xl: f32,

    // ---- spacing scale ----
    pub space_1: f32,
    pub space_2: f32,
    pub space_3: f32,
    pub space_4: f32,

    // ---- elevation ----
    pub shadow: Shadow,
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

            surface: c("#141417"),
            surface_raised: c("#1c1c20"),
            surface_overlay: c("#202029"),

            border_subtle: c("#2a2a30"),
            border_strong: c("#5a5a66"),

            text: c("#f4f4f5"),
            text_secondary: c("#b4b4be"),
            text_tertiary: c("#7c7c88"),

            accent_hover: c("#7dd3fc"),
            accent_press: c("#0ea5e9"),
            accent_selected: c("#38bdf82e"),

            hover: c("#ffffff0f"),
            pressed: c("#ffffff1f"),

            radius_sm: 4.0,
            radius_md: 6.0,
            radius_lg: 10.0,
            radius_xl: 14.0,

            space_1: 4.0,
            space_2: 8.0,
            space_3: 12.0,
            space_4: 16.0,

            shadow: Shadow {
                x: 0.0,
                y: 8.0,
                blur: 24.0,
                spread: 0.0,
                color: c("#00000080"),
                inset: false,
            },
        }
    }

    /// Page/dialog title.
    pub fn text_title(&self) -> TextStyle {
        TextStyle::new(16.0, 600.0)
    }

    /// Section heading inside a panel or dialog.
    pub fn text_section(&self) -> TextStyle {
        TextStyle::new(12.0, 600.0)
    }

    /// Default body/control text.
    pub fn text_body(&self) -> TextStyle {
        TextStyle::new(13.0, 400.0)
    }

    /// Caption, metadata and shortcut hint text.
    pub fn text_caption(&self) -> TextStyle {
        TextStyle::new(11.0, 500.0)
    }

    /// Monospaced text for ids, paths and diffs.
    pub fn text_mono(&self) -> TextStyle {
        self.text_body().mono()
    }
}
