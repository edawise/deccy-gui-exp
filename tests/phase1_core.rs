//! Phase 1 acceptance contract: pure core modules and the state skeleton.
//!
//! Written before the Phase 1 port. These tests must fail on the Phase 0
//! bootstrap (no pure modules declared yet, and `src/actions.rs` still has its
//! gpui `AppView` tail) and pass once the pure core is compiled gpui-free with
//! an `AppSpec` state type that owns store/model state.
//!
//! Std only, like `tests/port_smoke.rs`: no extra dependencies.

use std::fs;
use std::path::PathBuf;

/// Modules the Phase 1 core must compile. UI modules are deliberately absent:
/// their files may stay in the tree uncompiled until later phases.
const PURE_MODULES: &[&str] = &[
    "model",
    "layout",
    "expansion",
    "selection",
    "settings",
    "conflicts",
    "revisions",
    "diff_engine",
    "actions",
    "agent",
    "agent_run",
    "agent_ui",
    "terminal",
    "watch",
    "prose",
];

/// The Rune revision agreed for the port.
const RUNE_REV: &str = "42a2073936bd98a4bc24c3029bb7245ebdb3808e";

fn manifest_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn read_src(relative: &str) -> String {
    let path = manifest_dir().join(relative);
    fs::read_to_string(&path)
        .unwrap_or_else(|err| panic!("{} must be readable: {err}", path.display()))
}

/// Module names declared by `mod <name>;` / `pub mod <name>;` in main.rs,
/// ignoring declarations in comments.
fn module_declarations(main_rs: &str) -> Vec<String> {
    main_rs
        .lines()
        .filter_map(|line| {
            let code = line.split("//").next().unwrap_or("").trim();
            let index = code.find("mod ")?;
            let visibility = code[..index].trim();
            if !matches!(
                visibility,
                "" | "pub" | "pub(crate)" | "pub(super)" | "pub(self)"
            ) {
                return None;
            }
            let rest = code[index + "mod ".len()..].trim();
            let name = rest.strip_suffix(';')?.trim();
            if name.is_empty() || name.contains('{') {
                return None;
            }
            Some(name.to_string())
        })
        .collect()
}

/// Lines that contain gpui in executable code. Line comments (including the
/// port notes in doc comments) are ignored on purpose.
fn gpui_code_lines(source: &str) -> Vec<(usize, String)> {
    source
        .lines()
        .enumerate()
        .filter_map(|(index, line)| {
            let code = line.split("//").next().unwrap_or("");
            if code.contains("gpui") {
                Some((index + 1, line.trim().to_string()))
            } else {
                None
            }
        })
        .collect()
}

fn dependency_line<'a>(manifest: &'a str, name: &str) -> &'a str {
    manifest
        .lines()
        .find(|line| {
            line.split_once('=')
                .is_some_and(|(key, _)| key.trim() == name)
        })
        .unwrap_or_else(|| panic!("Cargo.toml should declare `{name}`:\n{manifest}"))
}

fn pinned_rev(line: &str) -> &str {
    line.split("rev = \"")
        .nth(1)
        .and_then(|rest| rest.split('"').next())
        .unwrap_or_else(|| panic!("Rune dependency should pin a git rev: {line}"))
}

/// The state type passed to `AppSpec::<...>` in main.rs.
fn app_spec_state_type(main_rs: &str) -> Option<String> {
    let marker = "AppSpec::<";
    let start = main_rs.find(marker)? + marker.len();
    let mut depth = 1usize;
    let mut out = String::new();
    for ch in main_rs[start..].chars() {
        match ch {
            '<' => {
                depth += 1;
                out.push(ch);
            }
            '>' => {
                depth -= 1;
                if depth == 0 {
                    break;
                }
                out.push(ch);
            }
            _ => out.push(ch),
        }
    }
    let ty = out.trim();
    if ty.is_empty() {
        None
    } else {
        Some(ty.to_string())
    }
}

/// One level of `type Foo = path::Bar;` resolution, enough for a state alias.
fn resolve_alias(source: &str, name: &str) -> String {
    let needle = format!("type {name} =");
    for line in source.lines() {
        let code = line.split("//").next().unwrap_or("").trim();
        let code = code.strip_prefix("pub ").unwrap_or(code);
        if let Some(rest) = code.strip_prefix(&needle) {
            let target = rest.trim().trim_end_matches(';').trim();
            let target = target.rsplit("::").next().unwrap_or(target).trim();
            if !target.is_empty() {
                return target.to_string();
            }
        }
    }
    name.to_string()
}

/// Field lines of `struct <name>` in `source` (the whole body, as written).
fn struct_fields(source: &str, name: &str) -> Option<Vec<String>> {
    let mut lines = source.lines();
    while let Some(line) = lines.next() {
        let code = line.split("//").next().unwrap_or("").trim();
        let after_struct = code
            .strip_prefix("pub(crate) struct ")
            .or_else(|| code.strip_prefix("pub struct "))
            .or_else(|| code.strip_prefix("struct "));
        let Some(after_struct) = after_struct else {
            continue;
        };
        let ident: String = after_struct
            .chars()
            .take_while(|ch| ch.is_alphanumeric() || *ch == '_')
            .collect();
        if ident != name {
            continue;
        }

        let mut depth = code.matches('{').count() as isize - code.matches('}').count() as isize;
        let mut fields = Vec::new();
        for line in lines.by_ref() {
            let code = line.split("//").next().unwrap_or("").trim();
            depth += code.matches('{').count() as isize;
            depth -= code.matches('}').count() as isize;
            if depth <= 0 {
                break;
            }
            if code.contains(':') && !code.starts_with('#') {
                fields.push(code.to_string());
            }
        }
        return Some(fields);
    }
    None
}

/// Whether a struct field looks like it owns store/model/app state rather than
/// just launch configuration (root path, binary path).
fn field_is_stateful(field: &str) -> bool {
    let Some((name, ty)) = field.split_once(':') else {
        return false;
    };
    let name = name.trim().trim_start_matches("pub ").trim().to_lowercase();
    let ty = ty.trim().trim_end_matches(',').trim().to_lowercase();
    let markers = ["model", "store", "state", "app", "workspace", "view"];
    markers
        .iter()
        .any(|marker| name.split('_').any(|segment| segment == *marker) || ty.contains(marker))
}

/// main.rs plus every module it declares (only files that exist on disk).
fn compiled_source(main_rs: &str) -> String {
    let mut source = main_rs.to_string();
    for module in module_declarations(main_rs) {
        let path = manifest_dir().join("src").join(format!("{module}.rs"));
        if let Ok(text) = fs::read_to_string(path) {
            source.push_str("\n\n");
            source.push_str(&text);
        }
    }
    source
}

// ---------------------------------------------------------------------------
// 1. main.rs declares the pure core.
// ---------------------------------------------------------------------------

#[test]
fn main_declares_every_pure_module() {
    let main_rs = read_src("src/main.rs");
    let declared = module_declarations(&main_rs);
    let missing: Vec<&str> = PURE_MODULES
        .iter()
        .copied()
        .filter(|module| !declared.iter().any(|name| name == module))
        .collect();

    assert!(
        missing.is_empty(),
        "src/main.rs must declare the Phase 1 pure modules; missing: {missing:?}\ndeclared: {declared:?}\n\n{main_rs}"
    );
}

// ---------------------------------------------------------------------------
// 2. The pure modules are gpui-free in executable code.
// ---------------------------------------------------------------------------

#[test]
fn pure_modules_have_no_gpui_code() {
    let mut failures = Vec::new();
    for module in PURE_MODULES {
        let relative = format!("src/{module}.rs");
        let path = manifest_dir().join(&relative);
        if !path.exists() {
            failures.push(format!("{relative}: file is missing"));
            continue;
        }
        let source = read_src(&relative);
        for (line, text) in gpui_code_lines(&source) {
            failures.push(format!("{relative}:{line}: {text}"));
        }
    }

    assert!(
        failures.is_empty(),
        "Phase 1 pure modules must not use gpui in code (comments are fine):\n{}",
        failures.join("\n")
    );
}

// ---------------------------------------------------------------------------
// 3. Cargo.toml stays Rune-only and pins both crates to the agreed rev.
// ---------------------------------------------------------------------------

#[test]
fn manifest_is_rune_only_and_pins_the_agreed_rev() {
    let manifest = read_src("Cargo.toml");

    assert!(
        !manifest.contains("gpui"),
        "Cargo.toml must not depend on gpui or gpui-kit:\n{manifest}"
    );

    let rune = dependency_line(&manifest, "rune");
    let rune_kit = dependency_line(&manifest, "rune-kit");
    assert_eq!(pinned_rev(rune), RUNE_REV, "`rune` rev: {rune}");
    assert_eq!(pinned_rev(rune_kit), RUNE_REV, "`rune-kit` rev: {rune_kit}");
}

// ---------------------------------------------------------------------------
// 4. The state skeleton: AppSpec is driven by a state type that owns model /
//    store / app state, not the Phase 0 placeholder view.
// ---------------------------------------------------------------------------

#[test]
fn main_keeps_a_state_skeleton_for_appspec() {
    let main_rs = read_src("src/main.rs");
    assert!(
        main_rs.contains("AppSpec"),
        "src/main.rs should still build an AppSpec:\n{main_rs}"
    );

    let state_type = app_spec_state_type(&main_rs).unwrap_or_else(|| {
        panic!("src/main.rs should pass a state type to `AppSpec::<...>`:\n{main_rs}")
    });
    let base = state_type.split('<').next().unwrap_or(&state_type).trim();

    let compiled = compiled_source(&main_rs);
    let resolved = resolve_alias(&compiled, base);
    let fields = struct_fields(&compiled, &resolved).unwrap_or_else(|| {
        panic!(
            "expected `struct {resolved}` (the AppSpec state type, directly or via alias) in the compiled source"
        )
    });

    assert!(
        fields.iter().any(|field| field_is_stateful(field)),
        "`struct {resolved}` should own model/store/app state for Phase 1, not just launch config; fields: {fields:?}\n\n{main_rs}"
    );
}

// ---------------------------------------------------------------------------
// Added by the Phase 1 review: criteria the contract above did not encode.
// ---------------------------------------------------------------------------

/// UI modules that may stay in the tree uncompiled until later phases. Their
/// files still use gpui, so main.rs must not declare them yet.
const UI_MODULES: &[&str] = &[
    "conflict_view",
    "diff_view",
    "editor",
    "graph_pane",
    "panels",
    "theme",
    "view",
];

#[test]
fn main_does_not_compile_ui_modules() {
    let main_rs = read_src("src/main.rs");
    let declared = module_declarations(&main_rs);
    let compiled: Vec<&str> = UI_MODULES
        .iter()
        .copied()
        .filter(|module| declared.iter().any(|name| name == module))
        .collect();

    assert!(
        compiled.is_empty(),
        "Phase 1 must not compile UI modules yet; main.rs declares: {compiled:?}\ndeclared: {declared:?}"
    );
}

/// Production part of a source file: everything before its test module.
fn production_source(relative: &str) -> String {
    let source = read_src(relative);
    match source.find("\n#[cfg(test)]\nmod tests {") {
        Some(cut) => source[..cut].to_string(),
        None => source,
    }
}

#[test]
fn actions_is_pure_with_no_view_wiring() {
    let production = production_source("src/actions.rs");
    // Doc comments legitimately mention the old toolkit; only code counts.
    let code: String = production
        .lines()
        .map(|line| line.split("//").next().unwrap_or(""))
        .collect::<Vec<_>>()
        .join("\n");

    for forbidden in [
        "impl AppView",
        "gpui",
        "std::process",
        "Command::new",
        "background_executor",
        "cx.spawn",
    ] {
        assert!(
            !code.contains(forbidden),
            "src/actions.rs production code must stay pure, found {forbidden:?}"
        );
    }
}

#[test]
fn app_state_is_plain_data_covering_every_phase_subsystem() {
    let source = read_src("src/app_state.rs");

    let fields = struct_fields(&source, "AppState")
        .unwrap_or_else(|| panic!("src/app_state.rs should define `struct AppState`:\n{source}"));
    let joined = fields.join("\n");
    for expected in [
        ("model:", "the loaded store model"),
        ("layout:", "the computed layout"),
        ("selection:", "selection state"),
        ("expansion:", "expansion state"),
        ("settings:", "settings"),
        ("runs:", "action results"),
        ("watcher:", "store watching"),
        ("graph:", "graph pane state"),
        ("diff:", "diff pane state"),
        ("conflicts:", "conflict pane state"),
        ("panels:", "drawer/toast/search state"),
        ("agent:", "agent state"),
        ("terminal:", "terminal state"),
    ] {
        assert!(
            joined.contains(expected.0),
            "AppState should own {} (`{}`); fields: {fields:?}",
            expected.1,
            expected.0
        );
    }

    for forbidden in ["rune::", "El::", "col()", "row()"] {
        assert!(
            !source.contains(forbidden),
            "src/app_state.rs must stay plain data, found {forbidden:?}"
        );
    }
}
