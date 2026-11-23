//! Persistent `.deccy/settings.json` helpers: pure parsing, rendering and type merging.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use serde_json::{Map, Value};

/// A merged settings document. Unknown top-level keys are kept verbatim for re-emission.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Settings {
    pub hide_evaluation: bool,
    pub node_colors: BTreeMap<String, String>,
    extra: Map<String, Value>,
}

/// The store's settings file lives beside its `.deccy/nodes` directory.
pub fn path(root: &Path) -> PathBuf {
    root.join(".deccy").join("settings.json")
}

/// Parse a settings document. Missing fields default; any wrong type is an error.
pub fn parse(text: &str) -> Result<Settings, String> {
    let value: Value = serde_json::from_str(text)
        .map_err(|error| format!("invalid settings JSON: {error}"))?;
    let fields = match value {
        Value::Object(fields) => fields,
        _ => return Err("settings must be a JSON object".into()),
    };
    let hide_evaluation = match fields.get("hideEvaluation") {
        None => false,
        Some(Value::Bool(value)) => *value,
        Some(_) => return Err("hideEvaluation must be a boolean".into()),
    };
    let node_colors = match fields.get("nodeColors") {
        None => BTreeMap::new(),
        Some(Value::Object(colors)) => colors
            .iter()
            .map(|(key, value)| match value {
                Value::String(color) => Ok((key.clone(), color.clone())),
                _ => Err(format!("nodeColors[{key:?}] must be a string")),
            })
            .collect::<Result<_, _>>()?,
        Some(_) => return Err("nodeColors must be a JSON object".into()),
    };
    let extra = fields
        .into_iter()
        .filter(|(key, _)| key != "hideEvaluation" && key != "nodeColors")
        .collect();
    Ok(Settings { hide_evaluation, node_colors, extra })
}

/// Render stable, pretty settings with known fields first and unknown keys kept after.
pub fn render(settings: &Settings) -> String {
    let mut fields: Vec<(String, Value)> = Vec::new();
    fields.push(("hideEvaluation".into(), Value::Bool(settings.hide_evaluation)));
    fields.push((
        "nodeColors".into(),
        Value::Object(
            settings
                .node_colors
                .iter()
                .map(|(key, color)| (key.clone(), Value::String(color.clone())))
                .collect(),
        ),
    ));
    fields.extend(settings.extra.iter().map(|(key, value)| (key.clone(), value.clone())));

    let mut out = String::from("{\n");
    for (index, (key, value)) in fields.iter().enumerate() {
        let name = serde_json::to_string(key).unwrap_or_else(|_| "\"\"".into());
        let pretty = serde_json::to_string_pretty(value).unwrap_or_else(|_| "null".into());
        out.push_str("  ");
        out.push_str(&name);
        out.push_str(": ");
        for (line, text) in pretty.lines().enumerate() {
            if line > 0 {
                out.push_str("\n  ");
            }
            out.push_str(text);
        }
        if index + 1 < fields.len() {
            out.push(',');
        }
        out.push('\n');
    }
    out.push_str("}\n");
    out
}

/// Fixed palette for newly discovered node types, cycled in sorted type order.
const PALETTE: &[&str] = &[
    "#6fb6ff", "#f0b95c", "#61d39a", "#ff9ff3", "#8dd9e8", "#ffc48c", "#c4a3ff", "#b7e36b",
];

/// Add palette colours for every distinct, non-empty node type without an entry.
pub fn merge<I>(settings: Settings, types: I) -> (Settings, bool)
where
    I: IntoIterator<Item = String>,
{
    let missing: BTreeSet<String> = types
        .into_iter()
        .map(|kind| kind.trim().to_string())
        .filter(|kind| !kind.is_empty())
        .filter(|kind| !settings.node_colors.contains_key(kind))
        .collect();
    let added = !missing.is_empty();
    let mut settings = settings;
    for (index, kind) in missing.into_iter().enumerate() {
        settings.node_colors.insert(kind, PALETTE[index % PALETTE.len()].to_string());
    }
    (settings, added)
}

/// Parse `#rrggbb` or `rrggbb`; anything else is not a colour.
pub fn hex_to_rgb(text: &str) -> Option<(u8, u8, u8)> {
    let digits = text.strip_prefix('#').unwrap_or(text);
    if digits.len() != 6 || !digits.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    let red = u8::from_str_radix(&digits[0..2], 16).ok()?;
    let green = u8::from_str_radix(&digits[2..4], 16).ok()?;
    let blue = u8::from_str_radix(&digits[4..6], 16).ok()?;
    Some((red, green, blue))
}

/// WCAG relative luminance: pick whichever text has the higher contrast ratio.
pub fn contrast_text(color: &str) -> &'static str {
    let Some((red, green, blue)) = hex_to_rgb(color) else {
        return "#ffffff";
    };
    let channel = |value: u8| {
        let value = f64::from(value) / 255.0;
        if value <= 0.04045 {
            value / 12.92
        } else {
            ((value + 0.055) / 1.055).powf(2.4)
        }
    };
    let luminance = 0.2126 * channel(red) + 0.7152 * channel(green) + 0.0722 * channel(blue);
    let white_contrast = 1.05 / (luminance + 0.05);
    let black_contrast = (luminance + 0.05) / 0.05;
    if black_contrast > white_contrast { "#000000" } else { "#ffffff" }
}

/// Exact, case-sensitive lookup of a node type's configured colour.
pub fn color_for<'a>(settings: &'a Settings, kind_type: &str) -> Option<&'a str> {
    settings.node_colors.get(kind_type).map(String::as_str)
}

// Gate tests for persistent `.deccy/settings.json` helpers.
// These tests only exercise the pure API: they never touch the filesystem.

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    fn settings(text: &str) -> super::Settings {
        super::parse(text).expect("parse settings fixture")
    }

    #[test]
    fn path_joins_deccy_settings_json() {
        assert_eq!(
            super::path(Path::new("/store")),
            PathBuf::from("/store/.deccy/settings.json")
        );
        assert_eq!(
            super::path(Path::new("relative/root")),
            PathBuf::from("relative/root/.deccy/settings.json")
        );
    }

    #[test]
    fn parse_defaults_missing_fields_and_keeps_values_verbatim() {
        let empty = settings("{}");
        assert!(!empty.hide_evaluation);
        assert!(empty.node_colors.is_empty());

        let parsed = settings(r##"{"nodeColors":{"Text":"#AbCdEf","raw":"not-a-colour"}}"##);
        assert!(!parsed.hide_evaluation);
        assert_eq!(parsed.node_colors.get("Text").map(String::as_str), Some("#AbCdEf"));
        assert_eq!(parsed.node_colors.get("raw").map(String::as_str), Some("not-a-colour"));
    }

    #[test]
    fn parse_rejects_non_objects_and_wrong_typed_fields() {
        for text in [
            "[]",
            "null",
            "3",
            "\"text\"",
            "{",
            r##"{"hideEvaluation":"yes"}"##,
            r##"{"hideEvaluation":1}"##,
            r##"{"nodeColors":[]}"##,
            r##"{"nodeColors":{"A":7}}"##,
        ] {
            match super::parse(text) {
                Ok(_) => panic!("settings parse must reject {text:?}"),
                Err(error) => assert!(!error.is_empty(), "parse({text:?}) must explain the error"),
            }
        }
    }

    #[test]
    fn parse_preserves_unknown_top_level_keys_for_rewriting() {
        let text = r##"{"hideEvaluation":true,"nodeColors":{"A":"#112233"},"theme":"dark","extras":{"n":1}}"##;
        let rendered = super::render(&settings(text));
        for needle in ["\"theme\": \"dark\"", "\"extras\": {", "\"n\": 1"] {
            assert!(rendered.contains(needle), "unknown values must round-trip: {needle:?} in {rendered:?}");
        }
        let keys = ["hideEvaluation", "nodeColors", "theme", "extras"];
        let positions: Vec<usize> = keys
            .iter()
            .map(|key| rendered.find(&format!("\"{key}\":")).expect("key in rendered settings"))
            .collect();
        assert!(
            positions.windows(2).all(|pair| pair[0] < pair[1]),
            "unknown keys must follow hideEvaluation/nodeColors: {positions:?}"
        );
    }

    #[test]
    fn render_is_stable_pretty_json_with_sorted_colours() {
        assert_eq!(
            super::render(&settings("{}")),
            "{\n  \"hideEvaluation\": false,\n  \"nodeColors\": {}\n}\n"
        );

        let parsed = settings(r##"{"nodeColors":{"z":"#222222","a":"#111111"},"hideEvaluation":true}"##);
        let expected = "{\n  \"hideEvaluation\": true,\n  \"nodeColors\": {\n    \"a\": \"#111111\",\n    \"z\": \"#222222\"\n  }\n}\n";
        assert_eq!(super::render(&parsed), expected);
        assert_eq!(super::render(&settings(&super::render(&parsed))), expected);
    }

    #[test]
    fn merge_adds_only_missing_types_with_a_deterministic_palette() {
        let (merged, added) = super::merge(
            settings(r##"{"nodeColors":{"keep":"#abcdef"}}"##),
            ["z".into(), "a".into(), "keep".into(), "".into(), "  ".into(), "a".into()],
        );
        assert!(added, "merge must report new types");
        assert_eq!(merged.node_colors.get("keep").map(String::as_str), Some("#abcdef"));
        for key in ["a", "z"] {
            assert!(merged.node_colors.contains_key(key), "missing type {key:?} must be added");
        }
        assert!(!merged.node_colors.contains_key(""));
        assert!(!merged.node_colors.contains_key("  "));

        let (first, _) = super::merge(settings("{}"), ["z".into(), "a".into()]);
        let (second, _) = super::merge(settings("{}"), ["a".into(), "z".into()]);
        assert_eq!(first.node_colors, second.node_colors, "palette must not depend on input order");
        for hex in first.node_colors.values() {
            assert!(super::hex_to_rgb(hex).is_some(), "palette must emit #rrggbb, got {hex:?}");
        }
    }

    #[test]
    fn merge_does_not_overwrite_existing_entries_or_case() {
        let original = r##"{"nodeColors":{"Case":"#111111"}}"##;
        let (merged, added) = super::merge(settings(original), ["Case".into(), "case".into()]);
        assert!(added);
        assert_eq!(merged.node_colors.get("Case").map(String::as_str), Some("#111111"));
        assert!(merged.node_colors.contains_key("case"), "case is a distinct, case-sensitive type");

        let both = r##"{"nodeColors":{"Case":"#111111","case":"#222222"}}"##;
        let (unchanged, added) = super::merge(settings(both), ["Case".into(), "case".into(), "".into()]);
        assert!(!added, "nothing new means no write");
        assert_eq!(super::render(&unchanged), super::render(&settings(both)));
    }

    #[test]
    fn hex_to_rgb_accepts_six_digits_with_or_without_hash() {
        assert_eq!(super::hex_to_rgb("#123456"), Some((0x12, 0x34, 0x56)));
        assert_eq!(super::hex_to_rgb("123456"), Some((0x12, 0x34, 0x56)));
        assert_eq!(super::hex_to_rgb("#ABCDEF"), Some((0xab, 0xcd, 0xef)));
        assert_eq!(super::hex_to_rgb("aBcDeF"), Some((0xab, 0xcd, 0xef)));
        for invalid in ["", "#", "12345", "1234567", "#12345g", "  #123456", "#123456\n", "rgb(1,2,3)"] {
            assert_eq!(super::hex_to_rgb(invalid), None, "must reject {invalid:?}");
        }
    }

    #[test]
    fn contrast_text_picks_black_on_light_and_white_on_dark() {
        for light in [
            "#ffffff", "ffffff", "#dddddd", "#F0F0F0", "#6fb6ff", "#c4a3ff", "#f0f0f0",
        ] {
            assert_eq!(super::contrast_text(light), "#000000", "light colour {light:?}");
        }
        for dark in ["#000000", "123456", "nope", "#abc", "#101010", "#5a5a5a"] {
            assert_eq!(super::contrast_text(dark), "#ffffff", "dark/invalid colour {dark:?}");
        }
    }

    #[test]
    fn color_for_matches_the_exact_type_and_nothing_else() {
        let parsed = settings(r##"{"nodeColors":{"text":"#123456","Text":"raw-value"}}"##);
        assert_eq!(super::color_for(&parsed, "text"), Some("#123456"));
        assert_eq!(super::color_for(&parsed, "Text"), Some("raw-value"));
        assert_eq!(super::color_for(&parsed, "TEXT"), None);
        assert_eq!(super::color_for(&parsed, "missing"), None);
    }

    #[test]
    fn settings_tests_are_pure_and_disk_free() {
        let tests = include_str!("settings.rs")
            .split("#[cfg(test)]")
            .nth(1)
            .expect("settings test module");
        for api in [
            concat!("std", "::", "fs"),
            concat!("fs", "::"),
            concat!("Open", "Options"),
            concat!("File", "::"),
            concat!("current", "_dir"),
            concat!("create", "_dir"),
            concat!("remove", "_file"),
        ] {
            assert!(!tests.contains(api), "settings gate tests must not touch disk; found {api:?}");
        }
    }
}
