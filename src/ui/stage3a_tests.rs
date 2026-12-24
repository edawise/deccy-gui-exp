//! Stage 3A design-system contract tests (red-step).
//!
//! These tests pin the token names and semantic-widget API for the Stage 3A
//! redesign step. They are additive: existing views are not migrated until
//! Stage 3B, but the new tokens/widgets must exist and encode their basic
//! semantics.

use std::fs;
use std::path::{Path, PathBuf};

use rune::tok;
use rune::{el, Color, El, Shadow, TextStyle};

use super::theme::Theme;
use super::widgets::{self, ButtonVariant};

const WIDGETS_SRC: &str = include_str!("widgets.rs");
const THEME_SRC: &str = include_str!("theme.rs");

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn assert_valid_color(label: &str, color: Color) {
    for (channel, value) in [
        ("r", color.r),
        ("g", color.g),
        ("b", color.b),
        ("a", color.a),
    ] {
        assert!(
            value.is_finite() && (0.0..=1.0).contains(&value),
            "{label}.{channel} must be a finite colour component in [0, 1], got {value}"
        );
    }
    assert!(
        color.a > 0.0,
        "{label} must not be fully transparent (alpha = {})",
        color.a
    );
}

fn assert_distinct_colors(label: &str, colors: &[(&str, Color)]) {
    for &(name, color) in colors {
        assert_valid_color(&format!("{label}.{name}"), color);
    }
    for i in 0..colors.len() {
        for j in (i + 1)..colors.len() {
            let (left_name, left) = colors[i];
            let (right_name, right) = colors[j];
            assert!(
                left != right,
                "{label}: {left_name} and {right_name} must be distinct colours (both {left:?})"
            );
        }
    }
}

fn assert_has_visible_content(element: &El, name: &str) {
    assert!(
        element.text.is_some() || !element.children.is_empty(),
        "{name} must contain text or child elements"
    );
}

/// Finds a function by name and returns the source inside its braced body.
/// Tolerant of `pub`, attributes and formatting; ignores braces inside
/// strings, chars and comments.
fn function_body<'a>(source: &'a str, fn_name: &str) -> &'a str {
    let bytes = source.as_bytes();
    let mut search = 0usize;
    while let Some(rel) = source[search..].find("fn") {
        let fn_idx = search + rel;
        let before = fn_idx == 0 || {
            let previous = bytes[fn_idx - 1] as char;
            !(previous.is_alphanumeric() || previous == '_')
        };
        if before {
            let after = &source[fn_idx + 2..];
            let trimmed = after.trim_start();
            if let Some(rest) = trimmed.strip_prefix(fn_name) {
                let name_boundary = rest
                    .chars()
                    .next()
                    .is_none_or(|c| !(c.is_alphanumeric() || c == '_'));
                if name_boundary {
                    let signature_rest = &after[after.len() - rest.len()..];
                    let open_rel = signature_rest
                        .find('{')
                        .unwrap_or_else(|| panic!("fn {fn_name} has no braced body"));
                    let body_start = fn_idx + 2 + (after.len() - rest.len()) + open_rel + 1;

                    let mut depth = 1usize;
                    let mut i = body_start;
                    let mut in_string = false;
                    let mut in_char = false;
                    let mut in_line_comment = false;
                    let mut in_block_comment = false;
                    let mut escaped = false;

                    while i < source.len() {
                        let c = bytes[i] as char;
                        let next = bytes.get(i + 1).map(|&b| b as char);
                        if in_line_comment {
                            if c == '\n' {
                                in_line_comment = false;
                            }
                        } else if in_block_comment {
                            if c == '*' && next == Some('/') {
                                in_block_comment = false;
                                i += 1;
                            }
                        } else if in_string {
                            if escaped {
                                escaped = false;
                            } else if c == '\\' {
                                escaped = true;
                            } else if c == '"' {
                                in_string = false;
                            }
                        } else if in_char {
                            if escaped {
                                escaped = false;
                            } else if c == '\\' {
                                escaped = true;
                            } else if c == '\'' {
                                in_char = false;
                            }
                        } else if c == '/' && next == Some('/') {
                            in_line_comment = true;
                            i += 1;
                        } else if c == '/' && next == Some('*') {
                            in_block_comment = true;
                            i += 1;
                        } else if c == '"' {
                            in_string = true;
                        } else if c == '\'' {
                            in_char = true;
                        } else if c == '{' {
                            depth += 1;
                        } else if c == '}' {
                            depth -= 1;
                            if depth == 0 {
                                return &source[body_start..i];
                            }
                        }
                        i += 1;
                    }
                    panic!("unterminated body for fn {fn_name}");
                }
            }
        }
        search = fn_idx + 2;
    }
    panic!("function {fn_name} not found in widgets.rs");
}

fn assert_body_has(widgets: &str, name: &str, tokens: &[&str]) {
    let body = function_body(widgets, name);
    for token in tokens {
        assert!(
            body.contains(token),
            "widgets::{name} body must contain {token:?}; body:\n{body}"
        );
    }
}

fn collect_rs_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let entries = fs::read_dir(dir).unwrap_or_else(|error| {
        panic!("read_dir {} failed: {error}", dir.display());
    });
    for entry in entries {
        let entry = entry.expect("directory entry");
        let path = entry.path();
        if path.is_dir() {
            collect_rs_files(&path, out);
        } else if path.extension().and_then(|ext| ext.to_str()) == Some("rs") {
            out.push(path);
        }
    }
}

// ---------------------------------------------------------------------------
// Theme tokens
// ---------------------------------------------------------------------------

#[test]
fn dark_theme_keeps_existing_compat_fields() {
    let t = Theme::dark();
    let _: tok::Theme = t.base;
    let _: Color = t.accent;
    let _: Color = t.warn;
    let _: Color = t.danger;
    let _: Color = t.ok;
    let _: Color = t.purple;
    let _: Color = t.border;
    let _: Color = t.raised;
    let _: Color = t.selection;
    let _: Color = t.overlay;
    let _: Color = t.canvas;
    let _: Color = t.base.bg;
    let _: Color = t.base.card;
    let _: Color = t.base.text;
}

#[test]
fn dark_theme_surface_tokens_are_distinct_and_valid() {
    let t = Theme::dark();
    assert_distinct_colors(
        "surface",
        &[
            ("canvas", t.canvas),
            ("surface", t.surface),
            ("surface_raised", t.surface_raised),
            ("surface_overlay", t.surface_overlay),
        ],
    );
    assert!(
        t.canvas.a >= 0.99,
        "canvas must be opaque, got alpha {}",
        t.canvas.a
    );
    assert!(
        t.surface.a >= 0.99,
        "surface must be opaque, got alpha {}",
        t.surface.a
    );
    assert!(
        t.surface_raised.a >= 0.99,
        "surface_raised must be opaque, got alpha {}",
        t.surface_raised.a
    );
}

#[test]
fn dark_theme_border_tokens_are_distinct_and_valid() {
    let t = Theme::dark();
    assert_distinct_colors(
        "border",
        &[
            ("border_subtle", t.border_subtle),
            ("border", t.border),
            ("border_strong", t.border_strong),
        ],
    );
}

#[test]
fn dark_theme_text_tokens_are_distinct_and_valid() {
    let t = Theme::dark();
    assert_distinct_colors(
        "text",
        &[
            ("text", t.text),
            ("text_secondary", t.text_secondary),
            ("text_tertiary", t.text_tertiary),
        ],
    );
}

#[test]
fn dark_theme_accent_states_are_distinct_and_selected_has_alpha_or_tint() {
    let t = Theme::dark();
    assert_distinct_colors(
        "accent",
        &[
            ("accent", t.accent),
            ("accent_hover", t.accent_hover),
            ("accent_press", t.accent_press),
            ("accent_selected", t.accent_selected),
        ],
    );
    let rgb_delta = (t.accent_selected.r - t.accent.r).abs()
        + (t.accent_selected.g - t.accent.g).abs()
        + (t.accent_selected.b - t.accent.b).abs();
    assert!(
        t.accent_selected.a < 1.0 || rgb_delta > 1e-6,
        "accent_selected must have alpha < 1 or a distinct tint from accent (both {:?})",
        t.accent
    );
}

#[test]
fn dark_theme_interaction_washes_are_low_alpha_and_distinct() {
    let t = Theme::dark();
    assert_valid_color("hover", t.hover);
    assert_valid_color("pressed", t.pressed);
    assert!(
        t.hover.a < 0.5,
        "hover wash must be low-alpha, got alpha {}",
        t.hover.a
    );
    assert!(
        t.pressed.a < 0.5,
        "pressed wash must be low-alpha, got alpha {}",
        t.pressed.a
    );
    assert!(
        t.hover != t.pressed,
        "hover and pressed washes must be distinct"
    );
}

#[test]
fn dark_theme_radius_scale_is_strictly_increasing_and_positive() {
    let t = Theme::dark();
    let scale = [
        ("radius_sm", t.radius_sm),
        ("radius_md", t.radius_md),
        ("radius_lg", t.radius_lg),
        ("radius_xl", t.radius_xl),
    ];
    for &(name, value) in &scale {
        assert!(
            value.is_finite() && value > 0.0,
            "{name} must be a positive finite float, got {value}"
        );
    }
    for pair in scale.windows(2) {
        assert!(
            pair[0].1 < pair[1].1,
            "radius scale must be strictly increasing: {} ({}) < {} ({}) failed",
            pair[0].0,
            pair[0].1,
            pair[1].0,
            pair[1].1
        );
    }
}

#[test]
fn dark_theme_spacing_scale_is_strictly_increasing_and_positive() {
    let t = Theme::dark();
    let scale = [
        ("space_1", t.space_1),
        ("space_2", t.space_2),
        ("space_3", t.space_3),
        ("space_4", t.space_4),
    ];
    for &(name, value) in &scale {
        assert!(
            value.is_finite() && value > 0.0,
            "{name} must be a positive finite float, got {value}"
        );
    }
    for pair in scale.windows(2) {
        assert!(
            pair[0].1 < pair[1].1,
            "spacing scale must be strictly increasing: {} ({}) < {} ({}) failed",
            pair[0].0,
            pair[0].1,
            pair[1].0,
            pair[1].1
        );
    }
}

#[test]
fn dark_theme_type_scale_has_clear_hierarchy() {
    let t = Theme::dark();
    let title: TextStyle = t.text_title();
    let section: TextStyle = t.text_section();
    let body: TextStyle = t.text_body();
    let caption: TextStyle = t.text_caption();

    for (name, style) in [
        ("text_title", title),
        ("text_section", section),
        ("text_body", body),
        ("text_caption", caption),
    ] {
        assert!(
            style.size.is_finite() && style.size > 0.0,
            "{name}().size must be positive and finite, got {}",
            style.size
        );
        assert!(
            style.weight.is_finite() && style.weight > 0.0,
            "{name}().weight must be positive and finite, got {}",
            style.weight
        );
    }

    assert!(
        title.size > section.size,
        "title size ({}) must be greater than section size ({})",
        title.size,
        section.size
    );
    assert!(
        title.size > body.size,
        "title size ({}) must be greater than body size ({})",
        title.size,
        body.size
    );
    assert!(
        section.size > caption.size,
        "section size ({}) must be greater than caption size ({})",
        section.size,
        caption.size
    );
    assert!(
        body.size > caption.size,
        "body size ({}) must be greater than caption size ({})",
        body.size,
        caption.size
    );
    assert!(
        title.weight >= body.weight,
        "title weight ({}) must be at least body weight ({})",
        title.weight,
        body.weight
    );
}

#[test]
fn dark_theme_shadow_is_a_valid_rune_shadow_token() {
    let t = Theme::dark();
    let shadow: Shadow = t.shadow;
    assert!(
        shadow.x.is_finite() && shadow.y.is_finite(),
        "shadow offsets must be finite, got ({}, {})",
        shadow.x,
        shadow.y
    );
    assert!(
        shadow.blur.is_finite() && shadow.blur > 0.0,
        "shadow blur must be positive and finite, got {}",
        shadow.blur
    );
    assert!(
        shadow.spread.is_finite(),
        "shadow spread must be finite, got {}",
        shadow.spread
    );
    assert_valid_color("shadow.color", shadow.color);

    // The token must be usable directly with Rune's box_shadow builder.
    let elevated: El = el().box_shadow(t.shadow);
    drop(elevated);
}

#[test]
fn theme_source_declares_the_new_token_surface() {
    for token in [
        "surface_raised",
        "surface_overlay",
        "border_subtle",
        "border_strong",
        "text_tertiary",
        "accent_hover",
        "accent_press",
        "accent_selected",
        "radius_sm",
        "radius_md",
        "radius_lg",
        "radius_xl",
        "space_1",
        "space_2",
        "space_3",
        "space_4",
    ] {
        assert!(
            THEME_SRC.contains(token),
            "theme.rs must expose the {token} token"
        );
    }
    for method in ["text_title", "text_section", "text_body", "text_caption"] {
        assert!(
            THEME_SRC.contains(method),
            "theme.rs must expose Theme::{method}"
        );
    }
}

// ---------------------------------------------------------------------------
// Widget construction
// ---------------------------------------------------------------------------

#[test]
fn semantic_widgets_construct_with_representative_inputs() {
    let t = Theme::dark();
    let long_label = "a-very-long-decision-label-".repeat(24);

    for variant in [
        ButtonVariant::Primary,
        ButtonVariant::Secondary,
        ButtonVariant::Ghost,
        ButtonVariant::Icon,
        ButtonVariant::Danger,
    ] {
        let button: El = widgets::button("Apply", variant, &t);
        assert_has_visible_content(&button, "widgets::button");
    }
    let long_button = widgets::button(&long_label, ButtonVariant::Secondary, &t);
    assert_has_visible_content(&long_button, "widgets::button(long)");

    let segmented = widgets::segmented_control(&[("Changes", true), ("History", false)], &t);
    assert_has_visible_content(&segmented, "widgets::segmented_control");
    let empty_segmented = widgets::segmented_control(&[], &t);
    let _: El = empty_segmented;

    let menu = widgets::menu_item("Reload store", &t);
    assert_has_visible_content(&menu, "widgets::menu_item");
    let menu_shortcut = widgets::menu_item_with_shortcut("Reload store", "r", &t);
    assert_has_visible_content(&menu_shortcut, "widgets::menu_item_with_shortcut");

    for checked in [true, false] {
        let checkbox = widgets::checkbox_row("Hide connectors", checked, &t);
        assert_has_visible_content(&checkbox, "widgets::checkbox_row");
        let toggle = widgets::toggle_row("Follow focus", checked, &t);
        assert_has_visible_content(&toggle, "widgets::toggle_row");
    }

    let heading = widgets::section_heading("Inspector", &t);
    assert_has_visible_content(&heading, "widgets::section_heading");
    let quiet = widgets::quiet_note("No warnings", t.text_tertiary, &t);
    assert_has_visible_content(&quiet, "widgets::quiet_note");
    let error = widgets::error_note("Failed to load store", &t);
    assert_has_visible_content(&error, "widgets::error_note");

    let short_trunc = widgets::truncating("short label", t.text_body(), t.text);
    assert_has_visible_content(&short_trunc, "widgets::truncating(short)");
    let long_trunc = widgets::truncating(&long_label, t.text_caption(), t.text_secondary);
    assert_has_visible_content(&long_trunc, "widgets::truncating(long)");

    // Compact primitives are leaves and may have no text/children.
    let _: El = widgets::status_dot(t.danger, &t);
    let _: El = widgets::status_dot(t.ok, &t);
    let _: El = widgets::slider_handle(&t, t.accent, true);
    let _: El = widgets::slider_handle(&t, t.accent, false);
    let _: El = widgets::slider_track(false, 160.0, &t, t.accent);
    let _: El = widgets::slider_track(true, 96.0, &t, t.accent);
}

fn contains_identifier_call(source: &str, name: &str) -> bool {
    // Strip `//` line comments while preserving newlines so a call split
    // across lines is still recognized.
    let mut cleaned = String::with_capacity(source.len());
    for line in source.lines() {
        let code = line.split("//").next().unwrap_or("");
        cleaned.push_str(code);
        cleaned.push('\n');
    }
    let mut search = 0usize;
    while let Some(rel) = cleaned[search..].find(name) {
        let index = search + rel;
        let before = cleaned[..index].chars().next_back();
        let boundary_before = before.is_none_or(|c| !(c.is_alphanumeric() || c == '_'));
        if boundary_before {
            let rest = cleaned[index + name.len()..].trim_start();
            if rest.starts_with('(') {
                return true;
            }
        }
        search = index + name.len();
    }
    false
}

fn defines_function(source: &str, name: &str) -> bool {
    for line in source.lines() {
        let code = line.split("//").next().unwrap_or("");
        let mut search = 0usize;
        while let Some(rel) = code[search..].find("fn") {
            let index = search + rel;
            let before = code[..index].chars().next_back();
            let boundary_before = before.is_none_or(|c| !(c.is_alphanumeric() || c == '_'));
            if boundary_before {
                let rest = code[index + 2..].trim_start();
                if let Some(after) = rest.strip_prefix(name) {
                    let boundary_after = after
                        .chars()
                        .next()
                        .is_none_or(|c| !(c.is_alphanumeric() || c == '_'));
                    if boundary_after {
                        return true;
                    }
                }
            }
            search = index + 2;
        }
    }
    false
}

#[test]
fn legacy_widget_helpers_are_removed_and_views_use_semantic_widgets() {
    // Replaces the Stage 3A `legacy_widgets_remain_available_until_stage_3b_migrates_views`
    // test: Stage 3B removes the legacy helpers entirely and migrates every
    // production view onto the semantic widget API. This test never calls the
    // removed functions, so the module still compiles after the migration.
    const LEGACY: &[&str] = &[
        "toolbar_button",
        "icon_button",
        "menu_row",
        "check_row",
        "heading",
    ];
    for legacy in LEGACY {
        assert!(
            !defines_function(WIDGETS_SRC, legacy),
            "widgets.rs must remove the legacy fn {legacy}; Stage 3B migrates every view to semantic widgets"
        );
    }

    let ui_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/ui");
    let mut production = Vec::new();
    for entry in fs::read_dir(&ui_dir).expect("read src/ui") {
        let path = entry.expect("directory entry").path();
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if !name.ends_with(".rs")
            || matches!(name, "widgets.rs" | "theme.rs" | "stage3a_tests.rs")
        {
            continue;
        }
        let source = fs::read_to_string(&path)
            .unwrap_or_else(|error| panic!("read {} failed: {error}", path.display()));
        production.push((name.to_string(), source));
    }
    assert!(
        production.len() >= 8,
        "expected the production view modules beside src/ui.rs, found {:?}",
        production.iter().map(|(name, _)| name).collect::<Vec<_>>()
    );

    for (name, source) in &production {
        for (line_index, line) in source.lines().enumerate() {
            let code = line.split("//").next().unwrap_or("");
            for legacy in LEGACY {
                if contains_identifier_call(code, legacy) {
                    panic!(
                        "src/ui/{name}:{} still calls removed legacy helper {legacy}(...): {}",
                        line_index + 1,
                        line.trim()
                    );
                }
            }
            assert!(
                !code.contains("t.raised") && !code.contains("theme.raised"),
                "src/ui/{name}:{} still uses the flat compat `raised` fill instead of Stage 3A surface/accent tokens: {}",
                line_index + 1,
                line.trim()
            );
        }
    }

    let combined = production
        .iter()
        .map(|(_, source)| source.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    for helper in ["button", "checkbox_row", "toggle_row", "section_heading"] {
        assert!(
            contains_identifier_call(&combined, helper),
            "production views must use the semantic widgets::{helper} helper after Stage 3B migration"
        );
    }
    assert!(
        contains_identifier_call(&combined, "menu_item")
            || contains_identifier_call(&combined, "menu_item_with_shortcut"),
        "production views must use widgets::menu_item / menu_item_with_shortcut for menu rows"
    );
}

// ---------------------------------------------------------------------------
// Source-level invariants for widget semantics
// ---------------------------------------------------------------------------

#[test]
fn button_source_encodes_roles_states_and_variant_treatment() {
    let body = function_body(WIDGETS_SRC, "button");
    for token in [
        "hover_fill",
        "press_fill",
        "focus_ring",
        "cursor",
        "role",
        "label",
        "focusable",
        "min_h",
        "radius",
    ] {
        assert!(
            body.contains(token),
            "widgets::button body must contain {token:?} for semantic/styled buttons; body:\n{body}"
        );
    }
    assert!(
        body.contains("px") || body.contains("py") || body.contains("padding"),
        "widgets::button must set consistent horizontal/vertical padding; body:\n{body}"
    );
    assert!(
        body.contains("Danger") && body.contains("danger"),
        "widgets::button must handle ButtonVariant::Danger with the theme danger colour; body:\n{body}"
    );
    assert!(
        WIDGETS_SRC.contains("disabled"),
        "widgets must encode disabled treatment for controls"
    );
}

#[test]
fn segmented_control_source_encodes_horizontal_strip_and_active_state() {
    let body = function_body(WIDGETS_SRC, "segmented_control");
    assert!(
        body.contains("row(") || body.contains("row ()") || body.contains("direction("),
        "segmented_control must lay items out horizontally; body:\n{body}"
    );
    assert!(
        body.contains("role"),
        "segmented_control must expose an accessible role; body:\n{body}"
    );
    assert!(
        body.contains("active")
            || body.contains("selected")
            || body.contains("checked")
            || body.contains("fill"),
        "segmented_control must style the active segment; body:\n{body}"
    );
}

#[test]
fn menu_item_sources_encode_hover_filled_rows_and_shortcut_hint() {
    let menu = function_body(WIDGETS_SRC, "menu_item");
    assert!(
        menu.contains("hover"),
        "menu_item must have hover-fill styling; body:\n{menu}"
    );
    let with_shortcut = function_body(WIDGETS_SRC, "menu_item_with_shortcut");
    assert!(
        with_shortcut.contains("hover") || with_shortcut.contains("menu_item"),
        "menu_item_with_shortcut must be hover-filled (directly or via menu_item); body:\n{with_shortcut}"
    );
    assert!(
        with_shortcut.contains("shortcut") || with_shortcut.contains("menu_item"),
        "menu_item_with_shortcut must render the shortcut hint; body:\n{with_shortcut}"
    );
}

#[test]
fn checkbox_and_toggle_sources_use_checked_state_and_roles() {
    let checkbox = function_body(WIDGETS_SRC, "checkbox_row");
    assert!(
        checkbox.contains("checked"),
        "checkbox_row must reflect checked state; body:\n{checkbox}"
    );
    assert!(
        checkbox.contains("checkbox") || WIDGETS_SRC.contains("checkbox"),
        "checkbox_row must use a checkbox role"
    );

    let toggle = function_body(WIDGETS_SRC, "toggle_row");
    assert!(
        toggle.contains("checked"),
        "toggle_row must reflect checked state; body:\n{toggle}"
    );
    assert!(
        toggle.contains("switch") || WIDGETS_SRC.contains("switch"),
        "toggle_row must use a switch role"
    );
}

#[test]
fn headings_and_notes_sources_use_theme_styles_and_colours() {
    let section = function_body(WIDGETS_SRC, "section_heading");
    assert!(
        section.contains("text(") || section.contains("text ("),
        "section_heading must render a text label; body:\n{section}"
    );
    assert!(
        section.contains("font") || section.contains("text_section") || section.contains("SECTION"),
        "section_heading must use the section type style; body:\n{section}"
    );

    let quiet = function_body(WIDGETS_SRC, "quiet_note");
    assert!(
        quiet.contains("color"),
        "quiet_note must apply the passed colour; body:\n{quiet}"
    );
    let error = function_body(WIDGETS_SRC, "error_note");
    assert!(
        error.contains("danger"),
        "error_note must use the theme danger colour; body:\n{error}"
    );
}

#[test]
fn truncating_source_applies_truncation_with_flex_width_discipline() {
    assert_body_has(WIDGETS_SRC, "truncating", &["truncate", "min_w", "grow"]);
}

#[test]
fn status_dot_source_renders_compact_circle_without_badge_pill() {
    let body = function_body(WIDGETS_SRC, "status_dot");
    assert!(
        body.contains("fill"),
        "status_dot must fill the dot with the passed colour; body:\n{body}"
    );
    assert!(
        body.contains("size") || (body.contains("w(") && body.contains("h(")),
        "status_dot must be a small fixed-size dot; body:\n{body}"
    );
    assert!(
        body.contains("radius") || body.contains("circle") || body.contains("corners"),
        "status_dot must be circular; body:\n{body}"
    );
    assert!(
        !body.contains("badge"),
        "status_dot must not use a badge/pill container; body:\n{body}"
    );
}

#[test]
fn slider_primitives_source_encode_handle_and_track_geometry() {
    let handle = function_body(WIDGETS_SRC, "slider_handle");
    for token in ["size", "radius"] {
        assert!(
            handle.contains(token),
            "slider_handle must define circular size/radius; missing {token:?}; body:\n{handle}"
        );
    }
    assert!(
        handle.contains("active"),
        "slider_handle must vary by active state; body:\n{handle}"
    );
    assert!(
        handle.contains("color") || handle.contains("fill") || handle.contains("border"),
        "slider_handle must use the passed colour for fill/border; body:\n{handle}"
    );

    let track = function_body(WIDGETS_SRC, "slider_track");
    assert!(
        track.contains("radius") || track.contains("clip_rounded"),
        "slider_track must be rounded; body:\n{track}"
    );
    assert!(
        track.contains("vertical"),
        "slider_track must handle vertical orientation; body:\n{track}"
    );
    assert!(
        track.contains("length"),
        "slider_track must use the requested length; body:\n{track}"
    );
    assert!(
        track.contains("fill") || track.contains("border"),
        "slider_track must paint the track with the passed colour; body:\n{track}"
    );
}

// ---------------------------------------------------------------------------
// Removed legacy API
// ---------------------------------------------------------------------------

#[test]
fn badge_widget_is_removed_and_has_no_call_sites() {
    let badge_fn = concat!("fn ", "badge");
    assert!(
        !WIDGETS_SRC.contains(badge_fn),
        "widgets::{badge_fn} must be removed entirely"
    );

    let needle = concat!("widgets::", "badge");
    let src_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = Vec::new();
    collect_rs_files(&src_dir, &mut files);
    assert!(
        !files.is_empty(),
        "expected Rust sources under {}",
        src_dir.display()
    );

    for path in files {
        let source = fs::read_to_string(&path)
            .unwrap_or_else(|error| panic!("read {} failed: {error}", path.display()));
        for (line_index, line) in source.lines().enumerate() {
            let code = line.split("//").next().unwrap_or("");
            assert!(
                !code.contains(needle),
                "{}:{} still references removed {needle}: {}",
                path.display(),
                line_index + 1,
                line.trim()
            );
        }
    }
}

// ---------------------------------------------------------------------------
// Judge additions: stronger semantic checks and missing Stage 3A contract
// ---------------------------------------------------------------------------

fn brightness(color: Color) -> f32 {
    color.r + color.g + color.b
}

#[test]
fn dark_theme_surfaces_borders_and_texts_are_ordered_by_elevation_and_contrast() {
    let t = Theme::dark();
    assert!(
        brightness(t.canvas) < brightness(t.surface)
            && brightness(t.surface) < brightness(t.surface_raised)
            && brightness(t.surface_raised) < brightness(t.surface_overlay),
        "surface hierarchy must increase in brightness: canvas={:?} surface={:?} raised={:?} overlay={:?}",
        t.canvas,
        t.surface,
        t.surface_raised,
        t.surface_overlay
    );
    assert!(
        brightness(t.border_subtle) < brightness(t.border)
            && brightness(t.border) < brightness(t.border_strong),
        "border hierarchy must increase in strength: subtle={:?} border={:?} strong={:?}",
        t.border_subtle,
        t.border,
        t.border_strong
    );
    assert!(
        brightness(t.text_tertiary) < brightness(t.text_secondary)
            && brightness(t.text_secondary) < brightness(t.text),
        "text hierarchy must increase in contrast: tertiary={:?} secondary={:?} text={:?}",
        t.text_tertiary,
        t.text_secondary,
        t.text
    );
    assert!(
        brightness(t.accent_press) < brightness(t.accent)
            && brightness(t.accent) < brightness(t.accent_hover),
        "accent states must progress press < rest < hover: press={:?} accent={:?} hover={:?}",
        t.accent_press,
        t.accent,
        t.accent_hover
    );
    assert_distinct_colors(
        "semantic",
        &[
            ("ok", t.ok),
            ("warn", t.warn),
            ("danger", t.danger),
            ("accent", t.accent),
        ],
    );
}

#[test]
fn widget_source_scans_match_real_builder_calls_not_comment_text() {
    let button = function_body(WIDGETS_SRC, "button");
    for call in [
        ".hover_fill(",
        ".hover_border(",
        ".press_fill(",
        ".press_border(",
        ".focus_ring(",
        ".focusable(true)",
        ".cursor(",
        ".role(\"button\")",
        ".label(",
        ".min_h(",
        ".radius(",
        ".px(",
        ".py(",
    ] {
        assert!(
            button.contains(call),
            "widgets::button must call {call} (not merely mention it); body:\n{button}"
        );
    }

    let disabled = function_body(WIDGETS_SRC, "set_disabled");
    for call in [".disabled(true)", ".cursor(Cursor::Default)"] {
        assert!(
            disabled.contains(call),
            "set_disabled must call {call}; body:\n{disabled}"
        );
    }
    assert!(
        disabled.contains("no_focus_ring") || disabled.contains("focusable(false)"),
        "set_disabled must suppress focus indication; body:\n{disabled}"
    );
    let with_disabled = function_body(WIDGETS_SRC, "button_with_disabled");
    assert!(
        with_disabled.contains("set_disabled(") && with_disabled.contains("button("),
        "button_with_disabled must wrap button with set_disabled; body:\n{with_disabled}"
    );

    let segmented = function_body(WIDGETS_SRC, "segmented_control");
    for call in [".role(\"tablist\")", ".role(\"tab\")", ".checked(active)"] {
        assert!(
            segmented.contains(call),
            "segmented_control must call {call}; body:\n{segmented}"
        );
    }

    let menu = function_body(WIDGETS_SRC, "menu_item");
    assert!(
        menu.contains(".hover_fill(") && menu.contains(".press_fill("),
        "menu_item must call hover/press fill builders; body:\n{menu}"
    );
    let menu_shortcut = function_body(WIDGETS_SRC, "menu_item_with_shortcut");
    assert!(
        menu_shortcut.contains("text(shortcut)"),
        "menu_item_with_shortcut must render the shortcut text; body:\n{menu_shortcut}"
    );

    let checkbox = function_body(WIDGETS_SRC, "checkbox_row");
    assert!(
        checkbox.contains(".role(\"checkbox\")") && checkbox.contains(".checked(checked)"),
        "checkbox_row must call role(\"checkbox\") and checked(checked); body:\n{checkbox}"
    );
    let toggle = function_body(WIDGETS_SRC, "toggle_row");
    assert!(
        toggle.contains(".role(\"switch\")") && toggle.contains(".checked(checked)"),
        "toggle_row must call role(\"switch\") and checked(checked); body:\n{toggle}"
    );

    let dot = function_body(WIDGETS_SRC, "status_dot");
    assert!(
        dot.contains(".radius(") && dot.contains(".size(") && dot.contains(".fill("),
        "status_dot must size, round and fill the dot; body:\n{dot}"
    );

    let track = function_body(WIDGETS_SRC, "slider_track");
    assert!(
        track.contains("(thickness, length)") && track.contains("(length, thickness)"),
        "slider_track must swap dimensions for vertical/horizontal orientation; body:\n{track}"
    );
}

#[test]
fn widgets_expose_a_tooltip_primitive_for_hover_help() {
    // Rune's hover tooltip is `El::help`. Stage 3A lists a tooltip widget
    // primitive alongside the other semantic widgets.
    let has_tooltip = WIDGETS_SRC.contains("fn tooltip")
        || WIDGETS_SRC.contains(".help(")
        || WIDGETS_SRC.contains(".help_row(");
    assert!(
        has_tooltip,
        "Stage 3A requires a tooltip primitive (a widgets helper wrapping Rune's El::help); \
         widgets.rs defines no tooltip/help helper and calls no .help() builder"
    );

    let tooltip = function_body(WIDGETS_SRC, "tooltip");
    assert!(
        tooltip.contains(".help(") && tooltip.contains(".help_side("),
        "widgets::tooltip must attach Rune's real El::help and set its side; body:\n{tooltip}"
    );
    let with_shortcut = function_body(WIDGETS_SRC, "tooltip_with_shortcut");
    for call in [".help(", ".help_keys(", ".help_side("] {
        assert!(
            with_shortcut.contains(call),
            "widgets::tooltip_with_shortcut must call Rune's {call} builder; body:\n{with_shortcut}"
        );
    }
}

#[test]
fn tooltip_helpers_attach_real_rune_help_and_preserve_empty_input() {
    let t = Theme::dark();

    let helped = widgets::tooltip(
        widgets::button("Apply", ButtonVariant::Primary, &t),
        "Apply the selected action",
        &t,
    );
    assert_eq!(
        helped.cold.help.as_deref(),
        Some("Apply the selected action"),
        "tooltip must store the help text on Rune's element"
    );
    assert_eq!(
        helped.cold.help_side,
        Some(rune::Side::Top),
        "tooltip must open above the widget by default"
    );

    let with_shortcut = widgets::tooltip_with_shortcut(
        widgets::button("History", ButtonVariant::Ghost, &t),
        "Toggle history",
        "h",
        &t,
    );
    let help = with_shortcut
        .cold
        .help
        .as_deref()
        .expect("tooltip_with_shortcut must attach help text");
    assert!(
        help.starts_with("Toggle history") && help.contains('h'),
        "tooltip_with_shortcut must include the label and shortcut keycap, got {help:?}"
    );
    assert_eq!(with_shortcut.cold.help_side, Some(rune::Side::Top));

    let plain = widgets::tooltip(widgets::button("Plain", ButtonVariant::Ghost, &t), "", &t);
    assert!(
        plain.cold.help.is_none(),
        "an empty tooltip must leave the element without help text"
    );
}

#[test]
fn status_text_and_count_label_are_compact_plain_text_helpers() {
    let t = Theme::dark();
    let status = widgets::status_text("stale", t.warn, &t);
    let count = widgets::count_label(7, t.danger, &t);
    for (name, element) in [("status_text", &status), ("count_label", &count)] {
        assert!(
            element.text.is_some(),
            "widgets::{name} must render a plain text label"
        );
        assert!(
            element.children.is_empty(),
            "widgets::{name} must not wrap the label in a pill/badge container"
        );
    }

    let status_body = function_body(WIDGETS_SRC, "status_text");
    for token in ["text(", ".color(", ".truncate(", ".min_w(", "text_caption"] {
        assert!(
            status_body.contains(token),
            "widgets::status_text must use the compact caption type style ({token:?} missing); body:\n{status_body}"
        );
    }
    for forbidden in [".fill(", ".border(", ".radius(", "badge"] {
        assert!(
            !status_body.contains(forbidden),
            "widgets::status_text must be plain text, not a pill/badge ({forbidden:?} found); body:\n{status_body}"
        );
    }
    let count_body = function_body(WIDGETS_SRC, "count_label");
    assert!(
        count_body.contains("to_string()") && count_body.contains("status_text("),
        "widgets::count_label must render the numeric count through status_text; body:\n{count_body}"
    );
}
