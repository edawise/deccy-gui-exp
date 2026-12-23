//! Small hand-built Rune widgets shared by the shell.
//!
//! They return plain [`El`]s; the call site adds keys and handlers, so these
//! helpers stay generic over the app state.

use rune::{el, text, tok::type_, El};

use super::theme::Theme;

/// A compact toolbar button.
pub fn toolbar_button(label: &str, t: &Theme) -> El {
    el().h(28.0)
        .px(10.0)
        .radius(6.0)
        .center()
        .gap(6.0)
        .fill(t.raised)
        .child(text(label).font(type_::LABEL).color(t.base.text))
}

/// An icon-ish square toolbar button (text glyph, no icon font dependency).
pub fn icon_button(glyph: &str, t: &Theme) -> El {
    el().size(28.0, 28.0)
        .radius(6.0)
        .center()
        .fill(t.raised)
        .child(text(glyph).font(type_::LABEL).color(t.base.text))
}

/// A quiet row inside a menu or list.
pub fn menu_row(label: &str, t: &Theme) -> El {
    el().w_full()
        .h(28.0)
        .px(8.0)
        .radius(5.0)
        .items_center()
        .gap(8.0)
        .child(text(label).font(type_::BODY).color(t.base.text))
}

/// A menu row with a leading check mark column.
pub fn check_row(label: &str, checked: bool, t: &Theme) -> El {
    el().w_full()
        .h(28.0)
        .px(8.0)
        .radius(5.0)
        .items_center()
        .gap(8.0)
        .child(
            text(if checked { "✓" } else { " " })
                .font(type_::BODY)
                .color(t.accent),
        )
        .child(text(label).font(type_::BODY).color(t.base.text))
}

/// A one-line section heading.
pub fn heading(label: &str, t: &Theme) -> El {
    text(label)
        .font(type_::SECTION)
        .color(t.base.text_secondary)
}

/// A small rounded badge.
pub fn badge(label: &str, color: rune::Color, t: &Theme) -> El {
    el().h(18.0)
        .px(6.0)
        .radius(9.0)
        .center()
        .fill(t.raised)
        .child(text(label).font(type_::MONO_CAPTION).color(color))
}

/// A one-point divider.
pub fn divider(t: &Theme) -> El {
    el().w_full().h(1.0).fill(t.border)
}
