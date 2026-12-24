//! Small hand-built Rune widgets shared by the shell.
//!
//! They return plain [`El`]s; the call site adds keys and handlers, so these
//! helpers stay generic over the app state. Every view uses these semantic
//! widgets (`button`, `menu_item_with_shortcut`, `checkbox_row`, ...).

use rune::{el, row, text, Color, Cursor, El, TextStyle};

use super::theme::Theme;

/// Semantic button variants used across the shell.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ButtonVariant {
    Primary,
    Secondary,
    Ghost,
    Icon,
    Danger,
}

/// A semantic button with hover, press, focus-ring and variant treatment.
pub fn button(label: &str, variant: ButtonVariant, t: &Theme) -> El {
    let (fill, hover_fill, press_fill, fg, border, hover_border, press_border, min_h) =
        match variant {
            ButtonVariant::Primary => (
                t.accent,
                t.accent_hover,
                t.accent_press,
                t.canvas,
                t.accent,
                t.accent_hover,
                t.accent_press,
                30.0,
            ),
            ButtonVariant::Secondary => (
                t.surface_raised,
                t.border,
                t.surface_overlay,
                t.text,
                t.border,
                t.border_strong,
                t.border_strong,
                30.0,
            ),
            ButtonVariant::Ghost => (
                Color::TRANSPARENT,
                t.hover,
                t.pressed,
                t.text_secondary,
                Color::TRANSPARENT,
                t.border_subtle,
                Color::TRANSPARENT,
                28.0,
            ),
            ButtonVariant::Icon => (
                Color::TRANSPARENT,
                t.hover,
                t.pressed,
                t.text_secondary,
                Color::TRANSPARENT,
                t.border_subtle,
                Color::TRANSPARENT,
                28.0,
            ),
            ButtonVariant::Danger => (
                Color::TRANSPARENT,
                t.danger.alpha(0.18),
                t.danger.alpha(0.28),
                t.danger,
                t.danger.alpha(0.45),
                t.danger,
                t.danger.alpha(0.7),
                30.0,
            ),
        };

    let is_icon = matches!(variant, ButtonVariant::Icon);
    let px = if is_icon { 0.0 } else { t.space_3 };
    let label_style = if is_icon {
        // The gear glyph's ink is visually smaller than the reload arrow at the
        // same point size; size it up so both toolbar icons read equally strong.
        let size = if label == "⚙" { 21.0 } else { 17.0 };
        TextStyle::new(size, 500.0)
    } else {
        t.text_body()
    };
    let label_el = text(label)
        .font(label_style)
        .color(fg)
        .truncate()
        .min_w(0.0);

    let mut el = el()
        .min_h(min_h)
        .px(px)
        .py(if is_icon { 0.0 } else { t.space_1 })
        .items_center()
        .justify_center()
        .gap(t.space_1)
        .radius(t.radius_md)
        .fill(fill)
        .border(1.0, border)
        .hover_fill(hover_fill)
        .hover_border(hover_border)
        .press_fill(press_fill)
        .press_border(press_border)
        .focusable(true)
        .focus_ring(2.0, 2.0, t.accent)
        .cursor(Cursor::Pointer)
        .role("button")
        .label(label)
        .child(label_el);

    if is_icon {
        el = el.w(min_h);
    }
    el
}

/// Applies disabled treatment (dimmed, unfocusable, default cursor) to a control.
pub fn set_disabled(el: El, disabled: bool) -> El {
    if disabled {
        el.disabled(true)
            .opacity(0.45)
            .cursor(Cursor::Default)
            .no_focus_ring()
    } else {
        el
    }
}

/// A disabled-aware button builder.
pub fn button_with_disabled(label: &str, variant: ButtonVariant, disabled: bool, t: &Theme) -> El {
    set_disabled(button(label, variant, t), disabled)
}

/// A horizontal segmented/tab control; the active segment uses the accent wash.
pub fn segmented_control(segments: &[(&str, bool)], t: &Theme) -> El {
    let mut strip = row()
        .items_center()
        .gap(2.0)
        .padding(2.0)
        .radius(t.radius_md)
        .fill(t.surface_raised)
        .border(1.0, t.border_subtle)
        .role("tablist")
        .label("View");

    for &(label, active) in segments {
        let segment = el()
            .min_h(24.0)
            .px(t.space_2)
            .py(2.0)
            .items_center()
            .justify_center()
            .radius(t.radius_sm)
            .fill(if active {
                t.accent_selected
            } else {
                Color::TRANSPARENT
            })
            .hover_fill(if active { t.accent_selected } else { t.hover })
            .press_fill(t.pressed)
            .focusable(true)
            .focus_ring(2.0, -2.0, t.accent)
            .cursor(Cursor::Pointer)
            .role("tab")
            .label(label)
            .checked(active)
            .child(
                text(label)
                    .font(t.text_body())
                    .color(if active { t.text } else { t.text_secondary })
                    .truncate()
                    .min_w(0.0),
            );
        strip = strip.child(segment);
    }
    strip
}

/// A menu/list row with hover and press fills.
pub fn menu_item(label: &str, t: &Theme) -> El {
    row()
        .w_full()
        .min_h(30.0)
        .px(t.space_3)
        .py(t.space_1)
        .gap(t.space_2)
        .items_center()
        .radius(t.radius_sm)
        .fill(Color::TRANSPARENT)
        .hover_fill(t.hover)
        .press_fill(t.pressed)
        .focusable(true)
        .focus_ring(2.0, -2.0, t.accent)
        .cursor(Cursor::Pointer)
        .role("menuitem")
        .label(label)
        .child(
            text(label)
                .font(t.text_body())
                .color(t.text)
                .truncate()
                .min_w(0.0)
                .grow(1.0),
        )
}

/// A menu row with a right-aligned keyboard shortcut hint.
pub fn menu_item_with_shortcut(label: &str, shortcut: &str, t: &Theme) -> El {
    menu_item(label, t).child(
        text(shortcut)
            .font(t.text_caption())
            .color(t.text_tertiary)
            .truncate()
            .min_w(0.0),
    )
}

/// A checkbox row with an indicator box and accessible checkbox role.
pub fn checkbox_row(label: &str, checked: bool, t: &Theme) -> El {
    let mark = if checked { "✓" } else { "" };
    row()
        .w_full()
        .min_h(30.0)
        .px(t.space_2)
        .py(t.space_1)
        .gap(t.space_2)
        .items_center()
        .radius(t.radius_sm)
        .fill(Color::TRANSPARENT)
        .hover_fill(t.hover)
        .press_fill(t.pressed)
        .focusable(true)
        .focus_ring(2.0, -2.0, t.accent)
        .cursor(Cursor::Pointer)
        .role("checkbox")
        .label(label)
        .checked(checked)
        .child(
            el().size(15.0, 15.0)
                .center()
                .radius(t.radius_sm)
                .fill(if checked { t.accent } else { t.surface_raised })
                .border(1.0, if checked { t.accent } else { t.border_strong })
                .child(text(mark).font(t.text_caption()).color(t.canvas)),
        )
        .child(
            text(label)
                .font(t.text_body())
                .color(if checked { t.text } else { t.text_secondary })
                .truncate()
                .min_w(0.0)
                .grow(1.0),
        )
}

/// A label + switch row with accessible switch role and checked state.
pub fn toggle_row(label: &str, checked: bool, t: &Theme) -> El {
    let knob_x = if checked { 18.0 } else { 2.0 };
    row()
        .w_full()
        .min_h(30.0)
        .px(t.space_2)
        .py(t.space_1)
        .gap(t.space_2)
        .items_center()
        .radius(t.radius_sm)
        .fill(Color::TRANSPARENT)
        .hover_fill(t.hover)
        .press_fill(t.pressed)
        .focusable(true)
        .focus_ring(2.0, -2.0, t.accent)
        .cursor(Cursor::Pointer)
        .role("switch")
        .label(label)
        .checked(checked)
        .child(
            text(label)
                .font(t.text_body())
                .color(t.text)
                .truncate()
                .min_w(0.0)
                .grow(1.0),
        )
        .child(
            el().w(34.0)
                .h(18.0)
                .radius(t.radius_md)
                .fill(if checked { t.accent } else { t.border })
                .hover_fill(if checked {
                    t.accent_hover
                } else {
                    t.border_strong
                })
                .child(
                    el().size(14.0, 14.0)
                        .radius(7.0)
                        .absolute(knob_x, 2.0)
                        .fill(t.text),
                ),
        )
}

/// A one-line section heading using the section type style.
pub fn section_heading(label: &str, t: &Theme) -> El {
    text(label)
        .font(t.text_section())
        .color(t.text_secondary)
        .role("heading")
}

/// A quiet empty-state / helper note in the supplied colour.
pub fn quiet_note(label: &str, color: Color, t: &Theme) -> El {
    el().w_full().py(t.space_1).child(
        text(label)
            .font(t.text_caption())
            .color(color)
            .truncate()
            .min_w(0.0)
            .grow(1.0),
    )
}

/// An error/refusal note using the theme danger colour.
pub fn error_note(label: &str, t: &Theme) -> El {
    row()
        .w_full()
        .min_h(28.0)
        .px(t.space_2)
        .py(t.space_1)
        .gap(t.space_2)
        .items_center()
        .radius(t.radius_sm)
        .fill(t.danger.alpha(0.12))
        .border(1.0, t.danger.alpha(0.35))
        .child(status_dot(t.danger, t))
        .child(
            text(label)
                .font(t.text_caption())
                .color(t.danger)
                .truncate()
                .min_w(0.0)
                .grow(1.0),
        )
}

/// Single-line truncating text with flex-width discipline.
pub fn truncating(label: &str, style: TextStyle, color: Color) -> El {
    text(label)
        .font(style)
        .color(color)
        .truncate()
        .min_w(0.0)
        .grow(1.0)
}

/// A compact circular status dot (never a pill/badge container).
pub fn status_dot(color: Color, t: &Theme) -> El {
    let size = t.space_1 * 2.0;
    el().size(size, size).radius(size / 2.0).fill(color)
}

/// Compact semantic count/status text: plain caption text in the supplied
/// semantic colour, with no pill, fill or background. Used for counts and
/// status readouts in place of the removed pill helper.
pub fn status_text(label: &str, color: Color, t: &Theme) -> El {
    text(label)
        .font(t.text_caption())
        .color(color)
        .truncate()
        .min_w(0.0)
}

/// Convenience for a numeric count rendered with [`status_text`].
pub fn count_label(count: usize, color: Color, t: &Theme) -> El {
    status_text(&count.to_string(), color, t)
}

/// Attaches Rune hover help (`El::help`) to an arbitrary widget or control.
///
/// The tooltip opens above the element by default and flips below when there
/// is no room. The `Theme` parameter keeps the widget API uniform and leaves
/// room for tooltip theming without changing call sites.
pub fn tooltip(el: El, text: &str, _t: &Theme) -> El {
    if text.is_empty() {
        return el;
    }
    el.help(text).help_side(rune::Side::Top)
}

/// Attaches hover help with a keyboard shortcut keycap, e.g.
/// `tooltip_with_shortcut(button, "Toggle history", "h", &t)`.
pub fn tooltip_with_shortcut(el: El, text: &str, shortcut: &str, _t: &Theme) -> El {
    if text.is_empty() {
        return el;
    }
    el.help(text)
        .help_keys([shortcut])
        .help_side(rune::Side::Top)
}

/// Circular slider handle, larger and accent-filled while active.
pub fn slider_handle(t: &Theme, color: Color, active: bool) -> El {
    let size = if active { 16.0 } else { 12.0 };
    el().size(size, size)
        .radius(size / 2.0)
        .fill(if active { color } else { t.surface_raised })
        .border(
            if active { 2.0 } else { 1.5 },
            if active { t.surface } else { color.alpha(0.7) },
        )
        .box_shadow(t.shadow)
}

/// Rounded slider track in horizontal or vertical orientation.
pub fn slider_track(vertical: bool, length: f32, t: &Theme, color: Color) -> El {
    let thickness = 4.0;
    let (w, h) = if vertical {
        (thickness, length)
    } else {
        (length, thickness)
    };
    el().size(w, h)
        .radius(thickness / 2.0)
        .fill(t.border)
        .border(1.0, color.alpha(0.35))
}

/// A compact semantic button for dense strips (status bar, dialog rows).
pub fn compact_button(label: &str, variant: ButtonVariant, t: &Theme) -> El {
    let is_icon = matches!(variant, ButtonVariant::Icon);
    let mut el = button(label, variant, t)
        .h(22.0)
        .min_h(22.0)
        .py(if is_icon { 0.0 } else { 1.0 })
        .px(if is_icon { 0.0 } else { t.space_2 });
    if is_icon {
        el = el.w(22.0);
    }
    el
}

/// A semantic tab button used by headers (drawer, inspector).
pub fn tab_button(label: &str, active: bool, t: &Theme) -> El {
    el()
        .min_h(24.0)
        .h(24.0)
        .px(t.space_2)
        .py(1.0)
        .items_center()
        .justify_center()
        .radius(t.radius_md)
        .fill(if active {
            t.accent_selected
        } else {
            Color::TRANSPARENT
        })
        .border(
            1.0,
            if active {
                t.accent.alpha(0.65)
            } else {
                Color::TRANSPARENT
            },
        )
        .hover_fill(if active { t.accent_selected } else { t.hover })
        .hover_border(if active {
            t.accent
        } else {
            t.border_subtle
        })
        .press_fill(t.pressed)
        .focusable(true)
        .focus_ring(2.0, -2.0, t.accent)
        .cursor(Cursor::Pointer)
        .role("tab")
        .label(label)
        .checked(active)
        .child(
            text(label)
                .font(t.text_body())
                .color(if active { t.text } else { t.text_secondary })
                .truncate()
                .min_w(0.0),
        )
}

/// A quiet one-point divider between sections.
pub fn divider(t: &Theme) -> El {
    el().w_full().h(1.0).fill(t.border)
}

