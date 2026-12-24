//! Persistent `.deccy/settings.json` helpers: pure parsing, rendering and type merging.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use serde_json::{Map, Value};

/// How grouped-by-type nodes are arranged: aligned lanes or compact clusters.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum GroupLayout {
    #[default]
    Lanes,
    Clusters,
}

/// A merged settings document. Unknown top-level keys are kept verbatim for re-emission.
#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    pub hide_evaluation: bool,
    pub group_by_type: bool,
    pub group_layout: GroupLayout,
    pub node_colors: BTreeMap<String, String>,
    pub agent: Option<crate::agent::AgentConfig>,
    pub agent_error: Option<String>,
    /// Raw invalid `agent` JSON, preserved verbatim for re-emission.
    agent_raw: Option<Value>,
    /// Unknown fields inside a valid `agent` object, preserved for re-emission.
    agent_extra: Map<String, Value>,
    extra: Map<String, Value>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            hide_evaluation: false,
            group_by_type: true,
            group_layout: GroupLayout::default(),
            node_colors: BTreeMap::new(),
            agent: None,
            agent_error: None,
            agent_raw: None,
            agent_extra: Map::new(),
            extra: Map::new(),
        }
    }
}

impl Settings {
    /// Replace the configured agent command, leaving `settings.json` untouched on invalid input.
    ///
    /// An empty command clears the `agent` setting (and any malformed raw value) entirely.
    /// A valid command clears any stored parse error while preserving unknown fields that were
    /// nested inside a previously valid `agent` object.
    #[allow(dead_code)]
    pub fn set_agent_command(&mut self, command: Vec<String>) -> Result<(), String> {
        if command.is_empty() {
            self.agent = None;
            self.agent_error = None;
            self.agent_raw = None;
            self.agent_extra.clear();
            return Ok(());
        }
        let config = crate::agent::AgentConfig { command };
        config
            .validate()
            .map_err(|error| format!("agent command is invalid: {error}"))?;
        self.agent = Some(config);
        self.agent_error = None;
        self.agent_raw = None;
        Ok(())
    }
}

/// Split a single-line agent command into argv without executing or expanding anything.
///
/// Whitespace separates arguments outside quotes. Single quotes are literal (including
/// backslashes); double quotes accept backslash escapes for any next character, with
/// `\n`, `\r`, and `\t` decoding to newline, carriage return, and tab so single-line
/// editing can round-trip control whitespace; outside quotes a backslash escapes the next
/// character. Adjacent quoted and unquoted fragments concatenate, and empty quoted
/// arguments are preserved as empty strings.
#[allow(dead_code)]
pub fn parse_agent_command(line: &str) -> Result<Vec<String>, String> {
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Mode {
        Plain,
        Single,
        Double,
    }

    let mut args = Vec::new();
    let mut current = String::new();
    let mut has_token = false;
    let mut mode = Mode::Plain;
    let mut chars = line.chars();
    while let Some(ch) = chars.next() {
        match mode {
            Mode::Plain => match ch {
                c if c.is_whitespace() => {
                    if has_token {
                        args.push(std::mem::take(&mut current));
                        has_token = false;
                    }
                }
                '\'' => {
                    mode = Mode::Single;
                    has_token = true;
                }
                '"' => {
                    mode = Mode::Double;
                    has_token = true;
                }
                '\\' => {
                    let Some(escaped) = chars.next() else {
                        return Err(
                            "trailing backslash in agent command (no character to escape)".into(),
                        );
                    };
                    current.push(escaped);
                    has_token = true;
                }
                other => {
                    current.push(other);
                    has_token = true;
                }
            },
            Mode::Single => {
                if ch == '\'' {
                    mode = Mode::Plain;
                } else {
                    current.push(ch);
                }
            }
            Mode::Double => match ch {
                '"' => mode = Mode::Plain,
                '\\' => {
                    let Some(escaped) = chars.next() else {
                        return Err(
                            "unterminated double quote in agent command (trailing backslash)"
                                .into(),
                        );
                    };
                    match escaped {
                        'n' => current.push('\n'),
                        'r' => current.push('\r'),
                        't' => current.push('\t'),
                        other => current.push(other),
                    }
                }
                other => current.push(other),
            },
        }
    }
    match mode {
        Mode::Plain => {}
        Mode::Single => {
            return Err("unterminated single quote in agent command".into());
        }
        Mode::Double => {
            return Err("unterminated double quote in agent command".into());
        }
    }
    if has_token {
        args.push(current);
    }
    Ok(args)
}

/// Format an argv back into a single-line command that `parse_agent_command` round-trips.
#[allow(dead_code)]
pub fn format_agent_command(command: &[String]) -> String {
    let mut out = String::new();
    for (index, token) in command.iter().enumerate() {
        if index > 0 {
            out.push(' ');
        }
        let needs_quotes = token.is_empty()
            || token
                .chars()
                .any(|ch| ch.is_whitespace() || matches!(ch, '\'' | '"' | '\\'));
        if !needs_quotes {
            out.push_str(token);
            continue;
        }
        out.push('"');
        for ch in token.chars() {
            match ch {
                '\\' => out.push_str("\\\\"),
                '"' => out.push_str("\\\""),
                '\n' => out.push_str("\\n"),
                '\r' => out.push_str("\\r"),
                '\t' => out.push_str("\\t"),
                other => out.push(other),
            }
        }
        out.push('"');
    }
    out
}

/// The store's settings file lives beside its `.deccy/nodes` directory.
pub fn path(root: &Path) -> PathBuf {
    root.join(".deccy").join("settings.json")
}

fn parse_agent(value: &Value) -> Result<(crate::agent::AgentConfig, Map<String, Value>), String> {
    let fields = match value {
        Value::Object(fields) => fields,
        _ => return Err("agent must be a JSON object with a \"command\" array of strings".into()),
    };
    let command = match fields.get("command") {
        Some(Value::Array(items)) => items
            .iter()
            .enumerate()
            .map(|(index, item)| match item {
                Value::String(text) => Ok(text.clone()),
                _ => Err(format!("agent.command[{index}] must be a string")),
            })
            .collect::<Result<Vec<_>, _>>()?,
        Some(_) => return Err("agent.command must be an array of strings".into()),
        None => return Err("agent.command is required and must be an array of strings".into()),
    };
    let config = crate::agent::AgentConfig { command };
    config
        .validate()
        .map_err(|error| format!("agent command is invalid: {error}"))?;
    let extra = fields
        .iter()
        .filter(|(key, _)| key.as_str() != "command")
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect();
    Ok((config, extra))
}

/// Parse a settings document. Missing fields default; any wrong type is an error.
pub fn parse(text: &str) -> Result<Settings, String> {
    let value: Value =
        serde_json::from_str(text).map_err(|error| format!("invalid settings JSON: {error}"))?;
    let fields = match value {
        Value::Object(fields) => fields,
        _ => return Err("settings must be a JSON object".into()),
    };
    let hide_evaluation = match fields.get("hideEvaluation") {
        None => false,
        Some(Value::Bool(value)) => *value,
        Some(_) => return Err("hideEvaluation must be a boolean".into()),
    };
    let group_by_type = match fields.get("groupByType") {
        None => true,
        Some(Value::Bool(value)) => *value,
        Some(_) => return Err("groupByType must be a boolean".into()),
    };
    let group_layout = match fields.get("groupLayout") {
        None => GroupLayout::default(),
        Some(Value::String(value)) => match value.as_str() {
            "lanes" => GroupLayout::Lanes,
            "clusters" => GroupLayout::Clusters,
            other => {
                return Err(format!(
                    "groupLayout must be \"lanes\" or \"clusters\", got {other:?}"
                ))
            }
        },
        Some(_) => return Err("groupLayout must be a string (\"lanes\" or \"clusters\")".into()),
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
    let (agent, agent_error, agent_raw, agent_extra) = match fields.get("agent") {
        None => (None, None, None, Map::new()),
        Some(value) => match parse_agent(value) {
            Ok((config, extras)) => (Some(config), None, None, extras),
            Err(error) => (None, Some(error), Some(value.clone()), Map::new()),
        },
    };
    let extra = fields
        .into_iter()
        .filter(|(key, _)| {
            key != "hideEvaluation"
                && key != "groupByType"
                && key != "groupLayout"
                && key != "nodeColors"
                && key != "agent"
        })
        .collect();
    Ok(Settings {
        hide_evaluation,
        group_by_type,
        group_layout,
        node_colors,
        agent,
        agent_error,
        agent_raw,
        agent_extra,
        extra,
    })
}

/// Render stable, pretty settings with known fields first and unknown keys kept after.
pub fn render(settings: &Settings) -> String {
    let mut fields: Vec<(String, Value)> = Vec::new();
    fields.push((
        "hideEvaluation".into(),
        Value::Bool(settings.hide_evaluation),
    ));
    fields.push(("groupByType".into(), Value::Bool(settings.group_by_type)));
    fields.push((
        "groupLayout".into(),
        Value::String(
            match settings.group_layout {
                GroupLayout::Lanes => "lanes",
                GroupLayout::Clusters => "clusters",
            }
            .to_string(),
        ),
    ));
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
    if let Some(config) = &settings.agent {
        let mut agent = Map::new();
        agent.insert(
            "command".into(),
            Value::Array(config.command.iter().cloned().map(Value::String).collect()),
        );
        for (key, value) in &settings.agent_extra {
            agent.entry(key.clone()).or_insert_with(|| value.clone());
        }
        fields.push(("agent".into(), Value::Object(agent)));
    } else if let Some(raw) = &settings.agent_raw {
        fields.push(("agent".into(), raw.clone()));
    }
    fields.extend(
        settings
            .extra
            .iter()
            .map(|(key, value)| (key.clone(), value.clone())),
    );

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
#[allow(dead_code)]
const PALETTE: &[&str] = &[
    "#6fb6ff", "#f0b95c", "#61d39a", "#ff9ff3", "#8dd9e8", "#ffc48c", "#c4a3ff", "#b7e36b",
];

/// Add palette colours for every distinct, non-empty node type without an entry.
#[allow(dead_code)]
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
        settings
            .node_colors
            .insert(kind, PALETTE[index % PALETTE.len()].to_string());
    }
    (settings, added)
}

/// Parse `#rrggbb` or `rrggbb`; anything else is not a colour.
#[allow(dead_code)]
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
#[allow(dead_code)]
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
    if black_contrast > white_contrast {
        "#000000"
    } else {
        "#ffffff"
    }
}

/// Exact, case-sensitive lookup of a node type's configured colour.
#[allow(dead_code)]
pub fn color_for<'a>(settings: &'a Settings, kind_type: &str) -> Option<&'a str> {
    settings.node_colors.get(kind_type).map(String::as_str)
}

// Gate tests for persistent `.deccy/settings.json` helpers.
// These tests only exercise the pure API: they never touch the filesystem.

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use serde_json::Value;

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
        assert!(
            empty.group_by_type,
            "groupByType must default to true when missing"
        );
        assert!(empty.node_colors.is_empty());
        assert!(
            super::Settings::default().group_by_type,
            "the default Settings value must agree with the missing-field default (true)"
        );

        let parsed = settings(r##"{"nodeColors":{"Text":"#AbCdEf","raw":"not-a-colour"}}"##);
        assert!(!parsed.hide_evaluation);
        assert!(
            parsed.group_by_type,
            "missing groupByType defaults to true alongside other fields"
        );
        assert_eq!(
            parsed.node_colors.get("Text").map(String::as_str),
            Some("#AbCdEf")
        );
        assert_eq!(
            parsed.node_colors.get("raw").map(String::as_str),
            Some("not-a-colour")
        );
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
            r##"{"groupByType":"yes"}"##,
            r##"{"groupByType":1}"##,
            r##"{"groupByType":null}"##,
            r##"{"groupByType":[]}"##,
            r##"{"groupByType":{}}"##,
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
        let text = r##"{"nodeColors":{"A":"#112233"},"groupByType":false,"theme":"dark","hideEvaluation":true,"extras":{"n":1}}"##;
        let parsed = settings(text);
        assert!(
            !parsed.group_by_type,
            "an explicit groupByType=false must be honoured"
        );
        let rendered = super::render(&parsed);
        for needle in [
            "\"theme\": \"dark\"",
            "\"extras\": {",
            "\"n\": 1",
            "\"groupByType\": false",
        ] {
            assert!(
                rendered.contains(needle),
                "unknown values must round-trip: {needle:?} in {rendered:?}"
            );
        }
        let keys = [
            "hideEvaluation",
            "groupByType",
            "nodeColors",
            "theme",
            "extras",
        ];
        let positions: Vec<usize> = keys
            .iter()
            .map(|key| {
                rendered
                    .find(&format!("\"{key}\":"))
                    .expect("key in rendered settings")
            })
            .collect();
        assert!(
            positions.windows(2).all(|pair| pair[0] < pair[1]),
            "field order must be hideEvaluation, groupByType, nodeColors, then unknown keys: {positions:?}"
        );
    }

    #[test]
    fn group_by_type_defaults_true_and_only_explicit_false_disables_it() {
        for text in [
            "{}",
            r##"{"hideEvaluation":true}"##,
            r##"{"nodeColors":{"A":"#112233"}}"##,
            r##"{"groupByType":true}"##,
        ] {
            assert!(
                settings(text).group_by_type,
                "{text:?} must yield groupByType=true"
            );
        }
        assert!(!settings(r##"{"groupByType":false}"##).group_by_type);
        // hideEvaluation keeps its own, independent default/behaviour.
        assert!(!settings(r##"{"groupByType":false}"##).hide_evaluation);
        assert!(settings(r##"{"hideEvaluation":true}"##).group_by_type);
    }

    #[test]
    fn group_by_type_wrong_types_are_errors_naming_the_field() {
        for text in [
            r##"{"groupByType":"true"}"##,
            r##"{"groupByType":0}"##,
            r##"{"groupByType":1}"##,
            r##"{"groupByType":null}"##,
            r##"{"groupByType":[]}"##,
            r##"{"groupByType":{}}"##,
        ] {
            match super::parse(text) {
                Ok(_) => panic!("groupByType must reject wrong-typed value in {text:?}"),
                Err(error) => assert!(
                    error.contains("groupByType"),
                    "error for {text:?} must name groupByType, got {error:?}"
                ),
            }
        }
    }

    #[test]
    fn group_by_type_round_trips_as_a_known_field_not_an_unknown_key() {
        for value in [true, false] {
            let text = format!(r##"{{"nodeColors":{{}},"groupByType":{value},"zz":1}}"##);
            let parsed = settings(&text);
            assert_eq!(parsed.group_by_type, value);
            let rendered = super::render(&parsed);
            assert_eq!(
                rendered.matches("\"groupByType\":").count(),
                1,
                "groupByType must be emitted exactly once as a known field: {rendered:?}"
            );
            assert_eq!(
                super::render(&settings(&rendered)),
                rendered,
                "groupByType={value} must round-trip stably: {rendered:?}"
            );
            let group_pos = rendered
                .find("\"groupByType\":")
                .expect("groupByType in rendered");
            let colors_pos = rendered
                .find("\"nodeColors\":")
                .expect("nodeColors in rendered");
            let unknown_pos = rendered.find("\"zz\":").expect("unknown key in rendered");
            assert!(
                group_pos < colors_pos && colors_pos < unknown_pos,
                "order hideEvaluation < groupByType < nodeColors < unknown keys: {rendered:?}"
            );
        }
        // A merely similar key is unknown: preserved verbatim and does not set the setting.
        let parsed = settings(r##"{"groupByTypeExtra":false}"##);
        assert!(parsed.group_by_type, "groupByTypeExtra is not groupByType");
        let rendered = super::render(&parsed);
        assert!(
            rendered.contains("\"groupByTypeExtra\": false"),
            "similar unknown key preserved: {rendered:?}"
        );
        assert!(
            rendered.find("\"nodeColors\":").expect("nodeColors")
                < rendered
                    .find("\"groupByTypeExtra\":")
                    .expect("groupByTypeExtra"),
            "unknown keys render after nodeColors: {rendered:?}"
        );
    }

    #[test]
    fn merge_preserves_group_by_type() {
        let (merged, added) = super::merge(settings(r##"{"groupByType":false}"##), ["new".into()]);
        assert!(added);
        assert!(
            !merged.group_by_type,
            "merge must not reset an explicit groupByType=false"
        );
        let (merged, _) = super::merge(settings("{}"), ["new".into()]);
        assert!(
            merged.group_by_type,
            "merge must not reset the groupByType=true default"
        );
    }

    #[test]
    fn render_is_stable_pretty_json_with_sorted_colours() {
        assert_eq!(
            super::render(&settings("{}")),
            "{\n  \"hideEvaluation\": false,\n  \"groupByType\": true,\n  \"groupLayout\": \"lanes\",\n  \"nodeColors\": {}\n}\n"
        );

        let parsed =
            settings(r##"{"nodeColors":{"z":"#222222","a":"#111111"},"hideEvaluation":true}"##);
        let expected = "{\n  \"hideEvaluation\": true,\n  \"groupByType\": true,\n  \"groupLayout\": \"lanes\",\n  \"nodeColors\": {\n    \"a\": \"#111111\",\n    \"z\": \"#222222\"\n  }\n}\n";
        assert_eq!(super::render(&parsed), expected);
        assert_eq!(super::render(&settings(&super::render(&parsed))), expected);
    }

    // ---------------------------------------------------------------------------------
    // Group layout mode (lanes vs clusters). The enum/field/default live in production,
    // so the shape is pinned from source; parsing/rendering is exercised behaviourally.

    fn production_source() -> &'static str {
        include_str!("settings.rs")
            .split("#[cfg(test)]")
            .next()
            .expect("settings production source before the test module")
    }

    #[test]
    fn group_layout_enum_field_and_defaults_are_declared() {
        let production = production_source();
        let enum_at = production.find("pub enum GroupLayout").unwrap_or_else(|| {
            panic!("settings must declare `pub enum GroupLayout`: {production:?}")
        });
        let before = &production[..enum_at];
        let derive = before
            .lines()
            .rev()
            .find(|line| line.trim_start().starts_with("#[derive"))
            .expect("GroupLayout must derive its traits");
        for trait_name in ["Clone", "Copy", "Debug", "PartialEq", "Eq", "Default"] {
            assert!(
                derive.contains(trait_name),
                "GroupLayout must derive {trait_name}: {derive:?}"
            );
        }
        let enum_body = &production[enum_at..];
        let enum_body = &enum_body[..enum_body.find('}').expect("end of GroupLayout enum")];
        assert!(
            enum_body.contains("Lanes"),
            "GroupLayout must have a Lanes variant: {enum_body:?}"
        );
        assert!(
            enum_body.contains("Clusters"),
            "GroupLayout must have a Clusters variant: {enum_body:?}"
        );
        let default_is_lanes = enum_body.contains("#[default]")
            && enum_body
                .split("#[default]")
                .nth(1)
                .is_some_and(|rest| rest.trim_start().starts_with("Lanes"))
            || production
                .find("impl Default for GroupLayout")
                .is_some_and(|at| production[at..].contains("Lanes"));
        assert!(default_is_lanes, "GroupLayout::default() must be Lanes");

        assert!(
            production.contains("pub group_layout: GroupLayout"),
            "Settings must own `pub group_layout: GroupLayout`"
        );
        let default_at = production
            .find("impl Default for Settings")
            .expect("Settings Default impl");
        let default_body = &production[default_at..];
        let default_body = &default_body[..default_body
            .find('}')
            .expect("end of Settings Default impl")];
        assert!(
            default_body.contains("group_layout: GroupLayout::default()")
                || default_body.contains("group_layout: GroupLayout::Lanes"),
            "Settings::default() must set group_layout to Lanes: {default_body:?}"
        );
    }

    #[test]
    fn group_layout_parses_missing_as_lanes_and_rejects_bad_values_naming_the_field() {
        // The missing-field arm and the exact accepted strings are source-pinned because
        // the parsed field itself is production state.
        let production = production_source();
        let parse_at = production.find("pub fn parse(").expect("parse function");
        let parse = &production[parse_at..];
        let field_at = parse
            .find("\"groupLayout\"")
            .unwrap_or_else(|| panic!("parse must handle the groupLayout key: {parse:?}"));
        let window = &parse[field_at..(field_at + 1200).min(parse.len())];
        assert!(
            window.contains("None =>")
                && (window.contains("Lanes") || window.contains("default()")),
            "a missing groupLayout must default to Lanes: {window:?}"
        );
        assert!(
            production.contains("\"lanes\"") && production.contains("\"clusters\""),
            "parse must accept exactly the strings lanes and clusters: {production:?}"
        );

        for text in [
            r##"{"groupLayout":"grid"}"##,
            r##"{"groupLayout":"Lanes"}"##,
            r##"{"groupLayout":""}"##,
            r##"{"groupLayout":true}"##,
            r##"{"groupLayout":1}"##,
            r##"{"groupLayout":null}"##,
            r##"{"groupLayout":[]}"##,
            r##"{"groupLayout":{}}"##,
        ] {
            match super::parse(text) {
                Ok(_) => panic!("groupLayout must reject {text:?}"),
                Err(error) => assert!(
                    error.contains("groupLayout"),
                    "error for {text:?} must name groupLayout, got {error:?}"
                ),
            }
        }
    }

    #[test]
    fn group_layout_renders_after_group_by_type_and_round_trips_as_a_known_field() {
        for value in ["lanes", "clusters"] {
            let text = format!(
                r##"{{"nodeColors":{{"A":"#112233"}},"groupByType":false,"groupLayout":"{value}","zz":1}}"##
            );
            let parsed = settings(&text);
            let rendered = super::render(&parsed);
            let group_at = rendered
                .find("\"groupByType\":")
                .expect("groupByType in rendered");
            let layout_at = rendered
                .find("\"groupLayout\":")
                .expect("groupLayout in rendered");
            let colors_at = rendered
                .find("\"nodeColors\":")
                .expect("nodeColors in rendered");
            let unknown_at = rendered.find("\"zz\":").expect("unknown key in rendered");
            assert!(
                group_at < layout_at && layout_at < colors_at && colors_at < unknown_at,
                "order must be hideEvaluation < groupByType < groupLayout < nodeColors < unknown keys: {rendered:?}"
            );
            assert_eq!(
                rendered.matches("\"groupLayout\":").count(),
                1,
                "groupLayout must be emitted exactly once as a known field: {rendered:?}"
            );
            assert!(
                rendered.contains(&format!("\"groupLayout\": \"{value}\"")),
                "groupLayout={value} must render its value: {rendered:?}"
            );
            assert_eq!(
                super::render(&settings(&rendered)),
                rendered,
                "groupLayout={value} must round-trip stably: {rendered:?}"
            );
        }

        // A merely similar key is unknown: preserved verbatim and does not set the setting.
        let parsed = settings(r##"{"groupLayoutX":"clusters"}"##);
        let rendered = super::render(&parsed);
        assert!(
            rendered.contains("\"groupLayoutX\": \"clusters\""),
            "similar unknown key preserved: {rendered:?}"
        );
        assert!(
            rendered.contains("\"groupLayout\": \"lanes\""),
            "groupLayoutX must not change the groupLayout default (lanes): {rendered:?}"
        );

        // Merging a type must not drop the chosen layout.
        let (merged, _) = super::merge(settings(r##"{"groupLayout":"clusters"}"##), ["new".into()]);
        let merged_rendered = super::render(&merged);
        assert!(
            merged_rendered.contains("\"groupLayout\": \"clusters\""),
            "merge must preserve groupLayout=clusters: {merged_rendered:?}"
        );
        assert!(
            merged_rendered
                .find("\"groupLayout\":")
                .expect("groupLayout")
                < merged_rendered.find("\"nodeColors\":").expect("nodeColors"),
            "merge must keep groupLayout as a known field before nodeColors: {merged_rendered:?}"
        );
    }

    #[test]
    fn merge_adds_only_missing_types_with_a_deterministic_palette() {
        let (merged, added) = super::merge(
            settings(r##"{"nodeColors":{"keep":"#abcdef"}}"##),
            [
                "z".into(),
                "a".into(),
                "keep".into(),
                "".into(),
                "  ".into(),
                "a".into(),
            ],
        );
        assert!(added, "merge must report new types");
        assert_eq!(
            merged.node_colors.get("keep").map(String::as_str),
            Some("#abcdef")
        );
        for key in ["a", "z"] {
            assert!(
                merged.node_colors.contains_key(key),
                "missing type {key:?} must be added"
            );
        }
        assert!(!merged.node_colors.contains_key(""));
        assert!(!merged.node_colors.contains_key("  "));

        let (first, _) = super::merge(settings("{}"), ["z".into(), "a".into()]);
        let (second, _) = super::merge(settings("{}"), ["a".into(), "z".into()]);
        assert_eq!(
            first.node_colors, second.node_colors,
            "palette must not depend on input order"
        );
        for hex in first.node_colors.values() {
            assert!(
                super::hex_to_rgb(hex).is_some(),
                "palette must emit #rrggbb, got {hex:?}"
            );
        }
    }

    #[test]
    fn merge_does_not_overwrite_existing_entries_or_case() {
        let original = r##"{"nodeColors":{"Case":"#111111"}}"##;
        let (merged, added) = super::merge(settings(original), ["Case".into(), "case".into()]);
        assert!(added);
        assert_eq!(
            merged.node_colors.get("Case").map(String::as_str),
            Some("#111111")
        );
        assert!(
            merged.node_colors.contains_key("case"),
            "case is a distinct, case-sensitive type"
        );

        let both = r##"{"nodeColors":{"Case":"#111111","case":"#222222"}}"##;
        let (unchanged, added) =
            super::merge(settings(both), ["Case".into(), "case".into(), "".into()]);
        assert!(!added, "nothing new means no write");
        assert_eq!(super::render(&unchanged), super::render(&settings(both)));
    }

    #[test]
    fn hex_to_rgb_accepts_six_digits_with_or_without_hash() {
        assert_eq!(super::hex_to_rgb("#123456"), Some((0x12, 0x34, 0x56)));
        assert_eq!(super::hex_to_rgb("123456"), Some((0x12, 0x34, 0x56)));
        assert_eq!(super::hex_to_rgb("#ABCDEF"), Some((0xab, 0xcd, 0xef)));
        assert_eq!(super::hex_to_rgb("aBcDeF"), Some((0xab, 0xcd, 0xef)));
        for invalid in [
            "",
            "#",
            "12345",
            "1234567",
            "#12345g",
            "  #123456",
            "#123456\n",
            "rgb(1,2,3)",
        ] {
            assert_eq!(super::hex_to_rgb(invalid), None, "must reject {invalid:?}");
        }
    }

    #[test]
    fn contrast_text_picks_black_on_light_and_white_on_dark() {
        for light in [
            "#ffffff", "ffffff", "#dddddd", "#F0F0F0", "#6fb6ff", "#c4a3ff", "#f0f0f0",
        ] {
            assert_eq!(
                super::contrast_text(light),
                "#000000",
                "light colour {light:?}"
            );
        }
        for dark in ["#000000", "123456", "nope", "#abc", "#101010", "#5a5a5a"] {
            assert_eq!(
                super::contrast_text(dark),
                "#ffffff",
                "dark/invalid colour {dark:?}"
            );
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

    // ---------------------------------------------------------------------------------
    // Optional CLI-agent configuration. Parsing a bad agent must not poison visual settings.
    // `Settings` exposes `pub agent: Option<crate::agent::AgentConfig>` and
    // `pub agent_error: Option<String>`; raw invalid JSON is preserved for re-emission.

    #[test]
    fn agent_missing_is_accepted_and_not_injected_by_render() {
        let parsed = settings("{}");
        assert_eq!(parsed.agent, None);
        assert_eq!(parsed.agent_error, None);
        assert_eq!(super::Settings::default().agent, None);
        assert_eq!(super::Settings::default().agent_error, None);
        let rendered = super::render(&parsed);
        assert!(
            !rendered.contains("\"agent\""),
            "render must not inject an agent key when none was configured: {rendered:?}"
        );

        // A merely similar key is unknown, not the agent setting.
        let parsed = settings(r##"{"hideEvaluation":true,"agentExtra":{"command":["x"]}}"##);
        assert_eq!(parsed.agent, None);
        assert_eq!(parsed.agent_error, None);
        assert!(parsed.hide_evaluation);
        let rendered = super::render(&parsed);
        assert!(
            !rendered.contains("\"agent\":"),
            "agentExtra must not become agent: {rendered:?}"
        );
        assert!(
            rendered.contains("\"agentExtra\""),
            "unknown agentExtra stays verbatim: {rendered:?}"
        );
    }

    #[test]
    fn valid_agent_parses_renders_round_trips_and_survives_merge() {
        let commands = [
            vec!["simple-agent".to_string()],
            vec![
                "agent".to_string(),
                "--stdin".to_string(),
                "--model".to_string(),
                "fast mode".to_string(),
            ],
            vec!["agent".to_string(), "{prompt}".to_string()],
            vec![
                "/opt/bin/agent".to_string(),
                "--prompt".to_string(),
                "{prompt}".to_string(),
                "--quiet".to_string(),
            ],
        ];
        for command in commands {
            let document = serde_json::json!({
                "hideEvaluation": true,
                "groupByType": false,
                "groupLayout": "clusters",
                "nodeColors": { "Keep": "#112233" },
                "agent": { "command": command },
            });
            let parsed = settings(&document.to_string());
            assert_eq!(
                parsed.agent_error, None,
                "valid command {command:?} must not report an error"
            );
            let expected = crate::agent::AgentConfig {
                command: command.clone(),
            };
            assert_eq!(parsed.agent, Some(expected.clone()));
            assert!(parsed.hide_evaluation);
            assert!(!parsed.group_by_type);
            assert_eq!(parsed.group_layout, super::GroupLayout::Clusters);
            assert_eq!(
                parsed.node_colors.get("Keep").map(String::as_str),
                Some("#112233")
            );

            let rendered = super::render(&parsed);
            assert_eq!(
                rendered.matches("\"agent\":").count(),
                1,
                "valid agent must render exactly once as a known field: {rendered:?}"
            );
            let rendered_value: Value =
                serde_json::from_str(&rendered).expect("rendered settings JSON");
            assert_eq!(
                rendered_value.get("agent"),
                Some(&serde_json::json!({ "command": command })),
                "valid agent must render its command verbatim: {rendered:?}"
            );
            let reparsed = settings(&rendered);
            assert_eq!(reparsed.agent, Some(expected.clone()));
            assert_eq!(reparsed.agent_error, None);
            assert_eq!(
                super::render(&reparsed),
                rendered,
                "valid agent must round-trip stably: {rendered:?}"
            );

            let (merged, added) = super::merge(parsed, ["NewType".into()]);
            assert!(added, "merge must add the missing node type colour");
            assert_eq!(
                merged.agent,
                Some(expected.clone()),
                "merge must preserve a valid agent"
            );
            assert_eq!(merged.agent_error, None);
            assert!(merged.node_colors.contains_key("NewType"));
            let merged_rendered = super::render(&merged);
            let merged_value: Value =
                serde_json::from_str(&merged_rendered).expect("merged rendered settings JSON");
            assert_eq!(
                merged_value.get("agent"),
                Some(&serde_json::json!({ "command": command })),
                "merge plus render must leave a valid agent unchanged: {merged_rendered:?}"
            );
            let after_merge = settings(&merged_rendered);
            assert_eq!(after_merge.agent, Some(expected));
            assert_eq!(after_merge.agent_error, None);
        }
    }

    #[test]
    fn invalid_agent_is_reported_separately_and_visual_settings_still_parse() {
        let invalid_agents = [
            serde_json::json!(42),
            serde_json::Value::Null,
            serde_json::json!({}),
            serde_json::json!({ "command": [] }),
            serde_json::json!({ "command": "agent" }),
            serde_json::json!({ "command": ["agent", 7] }),
            serde_json::json!({ "command": [""] }),
            serde_json::json!({ "command": ["   "] }),
            serde_json::json!({ "command": ["agent", "{prompt}", "{prompt}"] }),
        ];
        for agent_value in invalid_agents {
            let document = serde_json::json!({
                "hideEvaluation": true,
                "groupByType": false,
                "groupLayout": "clusters",
                "nodeColors": { "Text": "#abcdef" },
                "agent": agent_value.clone(),
            });
            let parsed = match super::parse(&document.to_string()) {
                Ok(parsed) => parsed,
                Err(error) => panic!(
                    "invalid agent {agent_value} must be reported separately, not fail parse: {error}"
                ),
            };
            let error = parsed
                .agent_error
                .as_deref()
                .unwrap_or_else(|| panic!("invalid agent {agent_value} must set agent_error"));
            assert!(
                !error.is_empty(),
                "agent_error must explain why {agent_value} is invalid"
            );
            assert!(
                error.to_lowercase().contains("agent"),
                "agent_error must name the setting for {agent_value}: {error:?}"
            );
            assert_eq!(
                parsed.agent, None,
                "invalid agent {agent_value} must not produce an AgentConfig"
            );
            assert!(
                parsed.hide_evaluation,
                "hideEvaluation must survive invalid agent {agent_value}"
            );
            assert!(
                !parsed.group_by_type,
                "groupByType must survive invalid agent {agent_value}"
            );
            assert_eq!(parsed.group_layout, super::GroupLayout::Clusters);
            assert_eq!(
                parsed.node_colors.get("Text").map(String::as_str),
                Some("#abcdef"),
                "nodeColors must survive invalid agent {agent_value}"
            );
        }
    }

    #[test]
    fn invalid_agent_raw_value_survives_render_and_merge_while_other_fields_update() {
        let invalid_agents = [
            serde_json::json!(42),
            serde_json::json!({ "command": [] }),
            serde_json::json!({ "command": ["agent", 7] }),
            serde_json::json!({ "command": ["agent", "{prompt}", "{prompt}"] }),
        ];
        for agent_value in invalid_agents {
            let original = serde_json::json!({
                "hideEvaluation": true,
                "groupByType": false,
                "nodeColors": { "Existing": "#010203" },
                "agent": agent_value.clone(),
            });
            let parsed = settings(&original.to_string());
            let original_error = parsed
                .agent_error
                .clone()
                .unwrap_or_else(|| panic!("invalid agent {agent_value} must set agent_error"));
            assert_eq!(parsed.agent, None);

            let rendered = super::render(&parsed);
            let value: Value = serde_json::from_str(&rendered).expect("rendered settings JSON");
            assert_eq!(
                value.get("agent"),
                Some(&agent_value),
                "render must preserve the raw invalid agent value, not drop or rewrite it: {rendered:?}"
            );
            let reparsed = settings(&rendered);
            assert_eq!(reparsed.agent, None);
            assert_eq!(
                reparsed.agent_error,
                Some(original_error.clone()),
                "re-parsing rendered invalid agent must report the same error: {rendered:?}"
            );
            assert!(reparsed.hide_evaluation);
            assert!(!reparsed.group_by_type);

            let (merged, added) = super::merge(reparsed, ["MissingType".into()]);
            assert!(added);
            assert_eq!(merged.agent, None);
            assert_eq!(
                merged.agent_error,
                Some(original_error.clone()),
                "merge must carry the agent error alongside the raw value"
            );
            let merged_rendered = super::render(&merged);
            let merged_value: Value =
                serde_json::from_str(&merged_rendered).expect("merged rendered settings JSON");
            assert_eq!(
                merged_value.get("agent"),
                Some(&agent_value),
                "merge plus render must preserve the raw invalid agent value: {merged_rendered:?}"
            );
            assert_eq!(merged_value["nodeColors"]["Existing"], "#010203");
            assert!(
                merged_value["nodeColors"].get("MissingType").is_some(),
                "normal merge must still add the missing node colour: {merged_rendered:?}"
            );
            assert_eq!(merged_value["hideEvaluation"], true);
            assert_eq!(merged_value["groupByType"], false);
            let round_trip = settings(&merged_rendered);
            assert_eq!(round_trip.agent_error, merged.agent_error);
            assert_eq!(
                round_trip.node_colors.get("MissingType"),
                merged.node_colors.get("MissingType")
            );
        }
    }

    #[test]
    fn valid_agent_preserves_unknown_nested_fields_and_top_level_keys_across_render_and_merge() {
        let original = r##"{
            "zz": {"nested": true},
            "hideEvaluation": true,
            "agent": {
                "mode": "fast",
                "command": ["agent", "--flag", "value with spaces"],
                "template": "{prompt}",
                "env": {"A": "B"},
                "timeout": 30
            },
            "nodeColors": {"Keep": "#112233"},
            "groupLayout": "clusters"
        }"##;
        let parsed = settings(original);
        assert_eq!(
            parsed.agent_error, None,
            "unknown nested agent fields must not invalidate it"
        );
        let expected = crate::agent::AgentConfig {
            command: vec![
                "agent".to_string(),
                "--flag".to_string(),
                "value with spaces".to_string(),
            ],
        };
        assert_eq!(parsed.agent, Some(expected.clone()));
        assert!(parsed.hide_evaluation);
        assert_eq!(parsed.group_layout, super::GroupLayout::Clusters);

        let rendered = super::render(&parsed);
        assert_eq!(
            rendered.matches("\"agent\":").count(),
            1,
            "agent must render exactly once even with unknown nested fields: {rendered:?}"
        );
        let value: Value = serde_json::from_str(&rendered).expect("rendered JSON");
        assert_eq!(
            value.get("agent"),
            Some(&serde_json::json!({
                "command": ["agent", "--flag", "value with spaces"],
                "mode": "fast",
                "template": "{prompt}",
                "env": {"A": "B"},
                "timeout": 30,
            })),
            "valid agent unknown nested fields must round-trip verbatim: {rendered:?}"
        );
        assert_eq!(
            value.get("zz"),
            Some(&serde_json::json!({"nested": true})),
            "unknown top-level keys must survive alongside a valid agent: {rendered:?}"
        );
        assert_eq!(value.get("hideEvaluation"), Some(&Value::Bool(true)));

        let reparsed = settings(&rendered);
        assert_eq!(reparsed.agent, Some(expected.clone()));
        assert_eq!(reparsed.agent_error, None);
        assert_eq!(
            super::render(&reparsed),
            rendered,
            "valid agent with extras must round-trip stably"
        );

        let (merged, added) = super::merge(reparsed, ["NewType".into()]);
        assert!(added);
        assert_eq!(merged.agent, Some(expected));
        assert_eq!(merged.agent_error, None);
        let merged_value: Value =
            serde_json::from_str(&super::render(&merged)).expect("merged rendered JSON");
        assert_eq!(
            merged_value.get("agent"),
            value.get("agent"),
            "merge must preserve unknown nested agent fields: {:?}",
            super::render(&merged)
        );
        assert_eq!(merged_value.get("zz"), value.get("zz"));
        assert!(merged_value["nodeColors"].get("NewType").is_some());
    }

    #[test]
    fn additional_malformed_agent_shapes_report_agent_error_and_preserve_raw_through_merge() {
        let invalid_agents = [
            serde_json::json!([]),
            serde_json::json!(true),
            serde_json::json!("agent"),
            serde_json::json!({"command": null}),
            serde_json::json!({"command": {}}),
            serde_json::json!({"command": [null]}),
            serde_json::json!({"command": [true]}),
            serde_json::json!({"command": ["agent", true]}),
            serde_json::json!({"command": ["agent", ["nested"]]}),
            serde_json::json!({"command": ["agent", {"x": 1}], "keep": {"a": [1, 2]}}),
            serde_json::json!({"command": ["agent", "{prompt}", "{prompt}"], "keep": 1}),
        ];
        for agent_value in invalid_agents {
            let document = serde_json::json!({
                "hideEvaluation": true,
                "groupByType": false,
                "nodeColors": {"Text": "#abcdef"},
                "agent": agent_value.clone(),
            });
            let parsed = match super::parse(&document.to_string()) {
                Ok(parsed) => parsed,
                Err(error) => panic!(
                    "malformed agent {agent_value} must not fail visual settings parsing: {error}"
                ),
            };
            let error = parsed
                .agent_error
                .clone()
                .unwrap_or_else(|| panic!("malformed agent {agent_value} must set agent_error"));
            assert!(
                error.to_lowercase().contains("agent"),
                "agent_error must name the agent setting for {agent_value}: {error:?}"
            );
            assert_eq!(parsed.agent, None);
            assert!(parsed.hide_evaluation);
            assert!(!parsed.group_by_type);

            // Direct parse -> merge -> render must keep the raw invalid value intact.
            let (merged, added) = super::merge(parsed, ["NewType".into()]);
            assert!(added);
            assert_eq!(merged.agent, None);
            assert_eq!(merged.agent_error.as_deref(), Some(error.as_str()));
            let rendered = super::render(&merged);
            let value: Value = serde_json::from_str(&rendered).expect("merged rendered JSON");
            assert_eq!(
                value.get("agent"),
                Some(&agent_value),
                "merge plus render must preserve invalid agent {agent_value} verbatim: {rendered:?}"
            );
            assert_eq!(value["nodeColors"]["Text"], "#abcdef");
            assert!(value["nodeColors"].get("NewType").is_some());
            assert_eq!(value["hideEvaluation"], true);
            assert_eq!(value["groupByType"], false);
        }
    }

    // ---------------------------------------------------------------------------------
    // Settings dialog agent command: pure tokenization, formatting and mutation.
    // Required production API in `src/settings.rs`:
    //   pub fn parse_agent_command(line: &str) -> Result<Vec<String>, String>
    //   pub fn format_agent_command(command: &[String]) -> String
    //   impl Settings { pub fn set_agent_command(&mut self, command: Vec<String>) -> Result<(), String> }

    fn argv(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| (*item).to_string()).collect()
    }

    #[test]
    fn parse_agent_command_tokenizes_like_a_shell_without_executing_one() {
        assert_eq!(
            super::parse_agent_command("").expect("empty line"),
            Vec::<String>::new()
        );
        assert_eq!(
            super::parse_agent_command(" \t\n ").expect("blank line"),
            Vec::<String>::new()
        );
        assert_eq!(
            super::parse_agent_command("claude -p").expect("plain split"),
            argv(&["claude", "-p"])
        );
        assert_eq!(
            super::parse_agent_command("  agent   --flag\tvalue  ").expect("collapse whitespace"),
            argv(&["agent", "--flag", "value"])
        );
        // Single quotes are literal: backslashes and double quotes stay as typed.
        assert_eq!(
            super::parse_agent_command(r#"agent 'two words' '"quoted"' 'back\slash' {prompt}"#)
                .expect("single quotes"),
            argv(&[
                "agent",
                "two words",
                "\"quoted\"",
                "back\\slash",
                "{prompt}"
            ])
        );
        // Double quotes escape `"`, `\` and any other escaped character.
        assert_eq!(
            super::parse_agent_command(r#"agent "a\"b" "c\\d" "e\qf""#).expect("double quotes"),
            argv(&["agent", "a\"b", "c\\d", "eqf"])
        );
        // Backslash escapes outside quotes, including whitespace and quotes.
        assert_eq!(
            super::parse_agent_command(r#"agent\ with\ spaces foo\ bar say \"hi\""#)
                .expect("outside escapes"),
            argv(&["agent with spaces", "foo bar", "say", "\"hi\""])
        );
        // Adjacent quoted and unquoted fragments concatenate into one token.
        assert_eq!(
            super::parse_agent_command(r#"pre"mid"'post' --flag="value with spaces""#)
                .expect("adjacent fragments"),
            argv(&["premidpost", "--flag=value with spaces"])
        );
        // Empty quoted arguments are real empty argv elements.
        assert_eq!(
            super::parse_agent_command(r#"agent "" '' end"#).expect("empty quoted args"),
            argv(&["agent", "", "", "end"])
        );
        // Braces are ordinary characters and no shell expansion/globbing/substitution/comments happen.
        assert_eq!(
            super::parse_agent_command("echo $HOME * $(cmd) `cmd` # comment {prompt}")
                .expect("literal metacharacters"),
            argv(&["echo", "$HOME", "*", "$(cmd)", "`cmd`", "#", "comment", "{prompt}"])
        );
    }

    #[test]
    fn parse_agent_command_rejects_unterminated_quotes_and_trailing_backslash() {
        for (line, expected_word) in [
            ("agent 'unterminated", "quote"),
            ("agent \"unterminated", "quote"),
            ("agent trailing\\", "backslash"),
        ] {
            let error = match super::parse_agent_command(line) {
                Ok(argv) => panic!("{line:?} must be rejected, got {argv:?}"),
                Err(error) => error,
            };
            assert!(
                !error.is_empty(),
                "{line:?} must produce a descriptive error, got an empty string"
            );
            assert!(
                error.to_lowercase().contains(expected_word),
                "{line:?} error must mention {expected_word:?}: {error:?}"
            );
        }
    }

    #[test]
    fn format_agent_command_quotes_unsafe_tokens_and_round_trips() {
        assert_eq!(super::format_agent_command(&[]), "");
        assert_eq!(
            super::format_agent_command(&argv(&["claude", "-p"])),
            "claude -p",
            "plain safe tokens stay unquoted"
        );
        assert_eq!(
            super::format_agent_command(&argv(&["agent", "{prompt}"])),
            "agent {prompt}",
            "the prompt placeholder stays readable and literal"
        );

        let commands = [
            argv(&["claude", "-p"]),
            argv(&["/path/with spaces/agent", "--flag", "two words", "{prompt}"]),
            argv(&[
                "agent",
                "say \"hi\"",
                "back\\slash",
                "",
                "single'quote",
                "tab\there",
                "{prompt}",
            ]),
            argv(&["only"]),
            argv(&[""]),
        ];
        for command in commands {
            let line = super::format_agent_command(&command);
            let reparsed = match super::parse_agent_command(&line) {
                Ok(reparsed) => reparsed,
                Err(error) => panic!("formatted {command:?} as {line:?} must parse: {error}"),
            };
            assert_eq!(
                reparsed, command,
                "format/parse must round-trip: line={line:?}"
            );
        }

        let spaced = super::format_agent_command(&argv(&["two words"]));
        assert_ne!(
            spaced, "two words",
            "a token containing whitespace must not be emitted bare"
        );
        assert_eq!(
            super::parse_agent_command(&spaced).expect("parse spaced token"),
            argv(&["two words"])
        );
    }

    #[test]
    fn set_agent_command_validates_persists_and_clears_in_render() {
        let command = argv(&["agent", "--flag", "value with spaces", "{prompt}"]);
        let mut doc = settings(
            r##"{"zz":{"nested":true},"hideEvaluation":true,"nodeColors":{"Keep":"#112233"}}"##,
        );
        doc.set_agent_command(command.clone())
            .expect("a valid command must be set");
        assert_eq!(
            doc.agent,
            Some(crate::agent::AgentConfig {
                command: command.clone()
            })
        );
        assert_eq!(
            doc.agent_error, None,
            "setting a valid command clears any agent error"
        );
        let rendered = super::render(&doc);
        let value: Value = serde_json::from_str(&rendered).expect("rendered settings JSON");
        assert_eq!(
            value.get("agent"),
            Some(&serde_json::json!({ "command": command })),
            "render must emit the exact command argv: {rendered:?}"
        );
        assert_eq!(value["nodeColors"]["Keep"], "#112233");
        assert_eq!(value["hideEvaluation"], true);
        assert_eq!(value.get("zz"), Some(&serde_json::json!({"nested": true})));
        let reparsed = settings(&rendered);
        assert_eq!(reparsed.agent, doc.agent);
        assert_eq!(reparsed.agent_error, None);
        assert_eq!(
            super::render(&reparsed),
            rendered,
            "valid agent must round-trip stably"
        );

        // Empty vector clears the agent key entirely.
        doc.set_agent_command(Vec::new())
            .expect("empty command clears the agent");
        assert_eq!(doc.agent, None, "empty vector must clear settings.agent");
        assert_eq!(doc.agent_error, None);
        let cleared = super::render(&doc);
        let cleared_value: Value = serde_json::from_str(&cleared).expect("cleared settings JSON");
        assert!(
            cleared_value.get("agent").is_none(),
            "clearing must omit the agent key from render: {cleared:?}"
        );
        assert!(
            !cleared.contains("\"agent\""),
            "cleared JSON must not mention agent: {cleared:?}"
        );
        assert_eq!(
            cleared_value.get("zz"),
            Some(&serde_json::json!({"nested": true}))
        );
        assert_eq!(settings(&cleared).agent, None);
    }

    #[test]
    fn set_agent_command_rejects_invalid_commands_without_mutating_settings() {
        let invalid_commands = [
            argv(&["agent", "{prompt}", "{prompt}"]),
            argv(&[""]),
            argv(&["   "]),
        ];
        let mut empty = super::Settings::default();
        for command in &invalid_commands {
            let error = empty
                .set_agent_command(command.clone())
                .expect_err("invalid command must be rejected");
            assert!(
                !error.is_empty(),
                "invalid {command:?} must explain the error"
            );
            let lower = error.to_lowercase();
            assert!(
                lower.contains("agent") || lower.contains("command"),
                "error for {command:?} must name the agent/command setting: {error:?}"
            );
            assert_eq!(
                empty.agent, None,
                "invalid {command:?} must not set an agent"
            );
            assert_eq!(empty.agent_error, None);
        }

        let valid = argv(&["/bin/agent", "{prompt}"]);
        let mut doc = super::Settings::default();
        doc.set_agent_command(valid.clone()).expect("valid command");
        let before_render = super::render(&doc);
        let before_agent = doc.agent.clone();
        for command in &invalid_commands {
            let error = doc
                .set_agent_command(command.clone())
                .expect_err("invalid command after a valid one must be rejected");
            assert!(!error.is_empty());
            assert_eq!(
                doc.agent, before_agent,
                "invalid {command:?} must leave the previous valid command unchanged"
            );
            assert_eq!(doc.agent_error, None);
            assert_eq!(
                super::render(&doc),
                before_render,
                "invalid {command:?} must leave rendering unchanged"
            );
        }
    }

    #[test]
    fn set_agent_command_fixes_malformed_raw_and_preserves_valid_extras_until_cleared() {
        // Malformed raw agent: fixing with a valid command removes the error and raw value.
        let mut broken =
            settings(r##"{"hideEvaluation":true,"agent":{"command":["agent",7],"keep":{"a":1}}}"##);
        assert_eq!(broken.agent, None);
        let broken_error = broken
            .agent_error
            .clone()
            .expect("malformed agent must set agent_error");
        assert!(!broken_error.is_empty());
        broken
            .set_agent_command(argv(&["fixed", "{prompt}"]))
            .expect("a valid command must fix a malformed raw agent");
        assert_eq!(
            broken.agent,
            Some(crate::agent::AgentConfig {
                command: argv(&["fixed", "{prompt}"])
            })
        );
        assert_eq!(
            broken.agent_error, None,
            "valid save must clear the malformed agent error: {broken_error:?}"
        );
        let rendered = super::render(&broken);
        let value: Value = serde_json::from_str(&rendered).expect("rendered JSON");
        assert_eq!(
            value.get("agent"),
            Some(&serde_json::json!({ "command": ["fixed", "{prompt}"] })),
            "raw invalid agent must be replaced by the canonical rendered object: {rendered:?}"
        );
        assert_eq!(value["hideEvaluation"], true, "unrelated settings survive");
        assert_eq!(settings(&rendered).agent_error, None);

        // Malformed raw agent: clearing removes it completely.
        let mut broken =
            settings(r##"{"agent":{"command":["agent",7],"keep":1},"groupByType":false}"##);
        assert!(broken.agent_error.is_some());
        broken
            .set_agent_command(Vec::new())
            .expect("clear malformed agent");
        assert_eq!(broken.agent, None);
        assert_eq!(
            broken.agent_error, None,
            "clearing must drop the malformed agent error"
        );
        let cleared = super::render(&broken);
        let cleared_value: Value = serde_json::from_str(&cleared).expect("cleared JSON");
        assert!(
            cleared_value.get("agent").is_none(),
            "clearing malformed raw agent must omit the key: {cleared:?}"
        );
        assert_eq!(cleared_value.get("groupByType"), Some(&Value::Bool(false)));
        assert_eq!(settings(&cleared).agent_error, None);

        // Valid agent with unknown nested fields: a new command preserves extras, clearing drops them.
        let mut with_extras =
            settings(r##"{"agent":{"command":["old"],"mode":"fast","env":{"A":"B"}}}"##);
        with_extras
            .set_agent_command(argv(&["new", "--x"]))
            .expect("update command while keeping extras");
        let updated = super::render(&with_extras);
        let updated_value: Value = serde_json::from_str(&updated).expect("updated JSON");
        assert_eq!(
            updated_value.get("agent"),
            Some(&serde_json::json!({
                "command": ["new", "--x"],
                "mode": "fast",
                "env": {"A": "B"}
            })),
            "valid agent extras must be preserved when the command changes: {updated:?}"
        );
        with_extras
            .set_agent_command(Vec::new())
            .expect("clear valid agent");
        let cleared = super::render(&with_extras);
        let cleared_value: Value = serde_json::from_str(&cleared).expect("cleared JSON");
        assert!(
            cleared_value.get("agent").is_none(),
            "clearing must drop preserved agent extras too: {cleared:?}"
        );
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
            assert!(
                !tests.contains(api),
                "settings gate tests must not touch disk; found {api:?}"
            );
        }
    }
}
