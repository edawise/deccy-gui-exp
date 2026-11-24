//! Dark palette and the few fixed chrome sizes shared by the panes.
//!
//! Colors are statics because gpui's `rgb`/`rgba` helpers are not `const fn`; dereference them at
//! the call site (`.bg(*theme::PANEL)`). The palette and chrome sizes are shared by the panes,
//! so every surface scales its explicit px values the same way.

use std::sync::LazyLock;

use gpui::{Rgba, rgb};

pub static BACKGROUND: LazyLock<Rgba> = LazyLock::new(|| rgb(0x11151b));
pub static PANEL: LazyLock<Rgba> = LazyLock::new(|| rgb(0x171d26));
pub static BORDER: LazyLock<Rgba> = LazyLock::new(|| rgb(0x2b3442));
pub static EDGE: LazyLock<Rgba> = LazyLock::new(|| rgb(0x526176));
pub static TEXT: LazyLock<Rgba> = LazyLock::new(|| rgb(0xdce4ee));
pub static MUTED: LazyLock<Rgba> = LazyLock::new(|| rgb(0x8b98ab));
pub static ACCENT: LazyLock<Rgba> = LazyLock::new(|| rgb(0x6fb6ff));
pub static WARN: LazyLock<Rgba> = LazyLock::new(|| rgb(0xf0b95c));
pub static DANGER: LazyLock<Rgba> = LazyLock::new(|| rgb(0xff7070));
pub static OK: LazyLock<Rgba> = LazyLock::new(|| rgb(0x61d39a));

pub const TEXT_MONO: f32 = 11.;
pub const TEXT_SMALL: f32 = 12.;
pub const TEXT_BASE: f32 = 13.;
pub const TEXT_LARGE: f32 = 16.;

pub const TOOLBAR_H: f32 = 44.;
pub const EDITOR_HEADER_H: f32 = 30.;
pub const STATUS_H: f32 = 26.;
pub const DRAWER_H: f32 = 240.;
pub const RIGHT_W: f32 = 380.;
pub const SPLIT_W: f32 = 6.;
pub const MIN_RAIL_W: f32 = 240.;
pub const MIN_GRAPH_W: f32 = 320.;

pub const MIN_ZOOM: f32 = 0.35;
pub const MAX_ZOOM: f32 = 2.5;

/// Scale one explicit px value by a clamped zoom.
pub fn scale(value: f32, zoom: f32) -> f32 {
    value * zoom.clamp(MIN_ZOOM, MAX_ZOOM)
}
