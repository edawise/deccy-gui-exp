//! RED gate tests for the portable-editor refactor. Tests only; no production behaviour.

use std::fs;
use std::path::PathBuf;

// The fallback module is cfg-gated off on macOS; include its tests here so the
// source-level gates still run on every platform.
#[path = "editor_fallback.rs"]
mod fallback_tests;

fn source(name: &str) -> String {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src").join(name);
    fs::read_to_string(&path).unwrap_or_else(|error| panic!("read {}: {error}", path.display()))
}

fn production(text: &str) -> &str {
    text.split("\n#[cfg(test)]\nmod tests {").next().unwrap_or(text)
}

fn section(text: &str, header: &str) -> String {
    let start = text
        .find(header)
        .unwrap_or_else(|| panic!("missing Cargo.toml section {header:?}"));
    let rest = &text[start + header.len()..];
    let end = rest.find("\n[").unwrap_or(rest.len());
    rest[..end].to_string()
}

fn module_cfg(lines: &[&str], module: &str) -> (usize, String) {
    let index = lines
        .iter()
        .position(|line| line.trim() == module)
        .unwrap_or_else(|| panic!("missing {module:?} in src/main.rs"));
    let cfg = lines[..index]
        .iter()
        .rev()
        .find(|line| !line.trim().is_empty())
        .map(|line| line.trim().to_string())
        .unwrap_or_default();
    (index, cfg)
}

#[test]
fn editor_is_platform_gated() {
    let manifest = source("../Cargo.toml");
    let target_header = "[target.'cfg(target_os = \"macos\")'.dependencies]";
    assert!(manifest.contains(target_header), "macOS-only Cargo section must exist");
    let mac = section(&manifest, target_header);
    let global = section(&manifest, "[dependencies]");
    for crate_name in ["objc2", "objc2-app-kit", "objc2-foundation", "block2"] {
        let entry = format!("{crate_name} =");
        assert!(mac.contains(&entry), "{crate_name} must be macOS-only: {mac:?}");
        assert!(!global.contains(&entry), "{crate_name} must leave [dependencies]: {global:?}");
    }
    for crate_name in ["gpui", "deccy", "notify", "portable-pty", "vt100", "serde_json"] {
        assert!(global.contains(&format!("{crate_name} =")), "{crate_name} must stay global");
    }

    let main_text = source("main.rs");
    let main_lines: Vec<&str> = main_text.lines().collect();
    let (_, editor_cfg) = module_cfg(&main_lines, "mod editor;");
    assert!(editor_cfg.is_empty() || !editor_cfg.starts_with("#[cfg"), "`mod editor;` must be unconditional, found {editor_cfg:?}");
    let (_, native_cfg) = module_cfg(&main_lines, "mod editor_native;");
    assert_eq!(native_cfg, "#[cfg(target_os = \"macos\")]", "native editor must be macOS-gated");
    let (_, fallback_cfg) = module_cfg(&main_lines, "mod editor_fallback;");
    assert_eq!(fallback_cfg, "#[cfg(not(target_os = \"macos\"))]", "fallback must be non-macOS-gated");

    for name in ["view.rs", "panels.rs"] {
        assert!(
            !production(&source(name)).contains("editor_native::"),
            "src/{name} must refer to crate::editor:: only"
        );
    }
}

#[test]
fn editor_selects_the_platform_session() {
    let editor_text = source("editor.rs");
    let lines: Vec<&str> = editor_text.lines().collect();
    for (cfg, use_line) in [
        ("#[cfg(target_os = \"macos\")]", "pub use crate::editor_native::Session;"),
        ("#[cfg(not(target_os = \"macos\"))]", "pub use crate::editor_fallback::Session;"),
    ] {
        let use_at = lines
            .iter()
            .position(|line| line.trim() == use_line)
            .unwrap_or_else(|| panic!("src/editor.rs must contain {use_line:?}"));
        let cfg_at = lines[..use_at]
            .iter()
            .rposition(|line| line.trim() == cfg)
            .unwrap_or_else(|| panic!("{use_line:?} must be behind {cfg:?}"));
        assert_eq!(use_at - cfg_at, 1, "{use_line:?} must directly follow {cfg:?}");
    }
}

#[test]
fn fallback_source_gate() {
    let text = source("editor_fallback.rs");
    let prod = production(&text);
    assert!(
        prod.contains("pub fn editor_command(visual: Option<&str>, editor: Option<&str>) -> String"),
        "expose a pure $VISUAL/$EDITOR helper"
    );
    for needed in ["trim()", "is_empty()", "\"vi\"", "std::process::Command", ".arg(path)", "Err("] {
        assert!(prod.contains(needed), "fallback must use {needed:?}: {prod:?}");
    }
    for banned in ["AppKit", "objc2", "unwrap()"] {
        assert!(!prod.contains(banned), "fallback must not use {banned:?}: {prod:?}");
    }
    assert!(prod.contains("pub struct Session"), "fallback must define Session");
    for method in [
        "fn open(", "fn layout(", "fn save(", "fn path(", "fn is_dirty(", "fn warn(",
        "fn arm_warning(", "fn current_text(", "fn toggle_wrap(", "fn wrap_enabled(",
        "fn take_command(", "fn sync_focus(", "fn refresh_ruler(",
    ] {
        assert!(prod.contains(method), "fallback Session must expose {method:?}");
    }
}
