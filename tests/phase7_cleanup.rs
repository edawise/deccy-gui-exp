//! Phase 7 cleanup gate: the port is Rune-only and the tree has no dead legacy files.
//!
//! These are static, headless checks over the repository text. The behavioural suites
//! (`port_smoke`, `phase1_core` … `phase6_terminal_agent`) still cover the app itself.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

const RUNE_REV: &str = "42a2073936bd98a4bc24c3029bb7245ebdb3808e";

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn read(relative: &str) -> String {
    let path = root().join(relative);
    fs::read_to_string(&path).unwrap_or_else(|error| panic!("read {}: {error}", path.display()))
}

fn assert_no_toolkit_mention(relative: &str, text: &str) {
    assert!(
        !text.to_ascii_lowercase().contains("gpui"),
        "{relative} must not mention the pre-port UI toolkit"
    );
}

/// Module names declared by `mod name;` / `pub mod name;` / `pub(crate) mod name;`.
fn declared_modules(source: &str) -> Vec<String> {
    let mut names = Vec::new();
    for line in source.lines() {
        let line = line.trim();
        let line = line
            .strip_prefix("pub(crate) ")
            .or_else(|| line.strip_prefix("pub "))
            .unwrap_or(line);
        let Some(rest) = line.strip_prefix("mod ") else {
            continue;
        };
        let Some(name) = rest.strip_suffix(';') else {
            continue;
        };
        let name = name.trim();
        if !name.is_empty() {
            names.push(name.to_string());
        }
    }
    names
}

/// Every source file reachable from `src/main.rs`, following `mod` declarations.
fn reachable_sources() -> BTreeSet<PathBuf> {
    let mut seen = BTreeSet::new();
    let mut pending = vec![root().join("src/main.rs")];
    while let Some(path) = pending.pop() {
        let path = path.canonicalize().unwrap_or(path);
        if !seen.insert(path.clone()) {
            continue;
        }
        let source = fs::read_to_string(&path)
            .unwrap_or_else(|error| panic!("read {}: {error}", path.display()));
        // Rust puts a file module's children beside it for `main.rs`/`mod.rs`, and in a
        // directory named after the module otherwise (`src/ui.rs` -> `src/ui/`).
        let parent = path.parent().expect("source file has a parent");
        let stem = path.file_stem().expect("source file has a name");
        let directory = if stem == "main" || stem == "lib" || stem == "mod" {
            parent.to_path_buf()
        } else {
            parent.join(stem)
        };
        for name in declared_modules(&source) {
            let file = directory.join(format!("{name}.rs"));
            let nested = directory.join(&name).join("mod.rs");
            if file.is_file() {
                pending.push(file);
            } else if nested.is_file() {
                pending.push(nested);
            } else {
                panic!("module `{name}` declared by {} has no file", path.display());
            }
        }
    }
    seen
}

#[test]
fn cargo_manifest_is_rune_only_and_declares_the_rust_floor() {
    let manifest = read("Cargo.toml");
    assert!(
        !manifest.to_ascii_lowercase().contains("gpui"),
        "Cargo.toml must not depend on the pre-port UI toolkit:\n{manifest}"
    );
    assert!(
        manifest.contains("rust-version = \"1.100\""),
        "Cargo.toml must declare rust-version = \"1.100\""
    );
    for dependency in ["rune", "rune-kit"] {
        let line = manifest
            .lines()
            .find(|line| line.trim_start().starts_with(&format!("{dependency} =")))
            .unwrap_or_else(|| panic!("Cargo.toml must depend on {dependency}"));
        assert!(
            line.contains(RUNE_REV),
            "`{dependency}` must be pinned to Rune rev {RUNE_REV}: {line}"
        );
        assert!(
            line.contains("https://github.com/anomalyco/rune"),
            "`{dependency}` must come from the Rune git repository: {line}"
        );
    }
}

#[test]
fn compiled_sources_do_not_mention_the_pre_port_toolkit() {
    let sources = reachable_sources();
    assert!(
        sources.iter().any(|path| path.ends_with("src/ui.rs")),
        "the module walk should reach the Rune view layer"
    );
    for path in sources {
        let source = fs::read_to_string(&path)
            .unwrap_or_else(|error| panic!("read {}: {error}", path.display()));
        let relative = path
            .strip_prefix(root().canonicalize().unwrap_or_else(|_| root()))
            .unwrap_or(&path)
            .display()
            .to_string();
        assert_no_toolkit_mention(&relative, &source);
    }
}

#[test]
fn docs_and_project_config_do_not_mention_the_pre_port_toolkit() {
    let mut documents = vec![
        "README.md".to_string(),
        "PLAN.md".to_string(),
        ".pi-box.yaml".to_string(),
    ];
    let docs = root().join("docs");
    let mut pending = vec![docs];
    while let Some(directory) = pending.pop() {
        let Ok(entries) = fs::read_dir(&directory) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                pending.push(path);
            } else if path.extension().is_some_and(|extension| extension == "md") {
                let relative = path
                    .strip_prefix(root())
                    .expect("document under the repository root")
                    .display()
                    .to_string();
                documents.push(relative);
            }
        }
    }
    for document in documents {
        let text = read(&document);
        assert_no_toolkit_mention(&document, &text);
    }
}

#[test]
fn legacy_ui_source_files_are_gone() {
    for legacy in [
        "src/view.rs",
        "src/panels.rs",
        "src/graph_pane.rs",
        "src/diff_view.rs",
        "src/conflict_view.rs",
        "src/editor.rs",
        "src/theme.rs",
    ] {
        assert!(
            !root().join(legacy).exists(),
            "{legacy} is legacy UI code and must be deleted"
        );
    }
}

#[test]
fn every_top_level_source_file_is_reachable_from_main() {
    let reachable = reachable_sources();
    let root = root().canonicalize().unwrap_or_else(|_| root());
    let mut declared: BTreeSet<PathBuf> = reachable
        .iter()
        .filter(|path| path.parent() == Some(root.join("src").as_path()))
        .cloned()
        .collect();
    let entries = fs::read_dir(root.join("src")).expect("read src/");
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().is_some_and(|extension| extension == "rs") {
            declared.insert(path.canonicalize().unwrap_or(path));
        }
    }
    let reachable: BTreeSet<PathBuf> = reachable.into_iter().collect();
    let orphans: Vec<String> = declared
        .difference(&reachable)
        .map(|path| path.display().to_string())
        .collect();
    assert!(
        orphans.is_empty(),
        "src/*.rs files not reachable from src/main.rs: {orphans:#?}"
    );
}

#[test]
fn readme_plan_and_getting_started_describe_rune() {
    for document in ["README.md", "PLAN.md", "docs/getting-started.md"] {
        let text = read(document);
        assert!(
            text.contains("Rune"),
            "{document} should describe the Rune port"
        );
    }
}

#[test]
fn main_bootstrap_uses_rune_app_spec() {
    let main = read("src/main.rs");
    assert!(main.contains("AppSpec::<AppState>::new"));
    assert!(main.contains("ui::view"));
    assert!(main.contains("App::new(spec)"));
}

#[test]
fn no_legacy_source_file_names_are_still_referenced() {
    let sources = reachable_sources();
    for path in sources {
        let source = fs::read_to_string(&path)
            .unwrap_or_else(|error| panic!("read {}: {error}", path.display()));
        for legacy in [
            "src/view.rs",
            "src/panels.rs",
            "src/graph_pane.rs",
            "src/diff_view.rs",
            "src/conflict_view.rs",
            "src/editor.rs",
            "src/theme.rs",
        ] {
            assert!(
                !source.contains(legacy),
                "{} still refers to deleted {legacy}",
                path.display()
            );
        }
    }
}

#[test]
fn test_sources_are_kept_out_of_the_module_walk() {
    // The walk starts at main.rs; `tests/` integration files are separate crates and are
    // intentionally not scanned (they may assert on the port's history).
    let src = Path::new("src");
    assert!(root().join(src).is_dir());
}
