mod actions;
mod editor_native;
mod layout;
mod graph_pane;
mod panels;
mod model;
mod theme;
mod terminal;
mod view;
mod watch;

use std::env;
use std::fs;
use std::path::PathBuf;
use std::process::exit;

use gpui::prelude::*;
use gpui::*;

use crate::view::AppView;

const USAGE: &str = "usage: deccy-vis [PATH] [--deccy-bin PATH] [--help] [--version]\n\n  PATH            store directory (default: .)\n  --deccy-bin     deccy CLI to use for actions (overrides $DECCY_BIN)\n";

fn main() {
    let mut paths = Vec::new();
    let mut deccy_bin_flag: Option<PathBuf> = None;
    let mut help = false;
    let mut version = false;
    let mut unknown: Option<String> = None;
    let mut arguments = env::args().skip(1);
    while let Some(argument) = arguments.next() {
        match argument.as_str() {
            "--deccy-bin" => match arguments.next() {
                Some(value) => deccy_bin_flag = Some(PathBuf::from(value)),
                None => {
                    eprint!("{USAGE}");
                    eprintln!("deccy-vis: --deccy-bin needs a PATH");
                    exit(2);
                }
            },
            "--help" | "-h" => help = true,
            "--version" | "-V" => version = true,
            _ if argument.starts_with('-') => {
                if unknown.is_none() {
                    unknown = Some(argument);
                }
            }
            _ => paths.push(argument),
        }
    }
    if help {
        print!("{USAGE}");
        return;
    }
    if version {
        println!("deccy-vis 0.0.0");
        return;
    }
    if let Some(flag) = unknown {
        eprint!("{USAGE}");
        eprintln!("deccy-vis: unknown flag {flag}");
        exit(2);
    }
    if paths.len() > 1 {
        eprint!("{USAGE}");
        eprintln!("deccy-vis: expected at most one PATH, got {}", paths.len());
        exit(2);
    }

    let given = paths.pop().unwrap_or_else(|| ".".to_string());
    let root = fs::canonicalize(&given).unwrap_or_else(|_| PathBuf::from(given));

    Application::new().run(move |cx: &mut App| {
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                    None,
                    size(px(1440.), px(900.)),
                    cx,
                ))),
                ..Default::default()
            },
            |window, cx| {
                cx.new(|cx| {
                    AppView::new(root.clone(), deccy_bin_flag.clone(), window, cx)
                })
            },
        )
        .expect("open window");
        cx.activate(true);
    });
}

#[cfg(test)]
mod readme_tests {
    const README: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/README.md");

    fn read() -> String {
        std::fs::read_to_string(README)
            .unwrap_or_else(|error| panic!("README.md is missing or unreadable at {README}: {error}"))
    }

    fn contains_ignore_case(haystack: &str, needle: &str) -> bool {
        haystack
            .to_ascii_lowercase()
            .contains(&needle.to_ascii_lowercase())
    }

    /// A level-two heading's title; `None` for anything else.
    fn section_title(line: &str) -> Option<&str> {
        let trimmed = line.trim();
        let hashes = trimmed.bytes().take_while(|byte| *byte == b'#').count();
        if hashes != 2 || !trimmed.starts_with("## ") {
            return None;
        }
        Some(trimmed[2..].trim().trim_end_matches('#').trim())
    }

    fn section(readme: &str, name: &str) -> String {
        let lines: Vec<&str> = readme.lines().collect();
        let start = lines
            .iter()
            .position(|line| {
                section_title(line).is_some_and(|title| {
                    let lower = title.to_ascii_lowercase();
                    let wanted = name.to_ascii_lowercase();
                    lower == wanted
                        || lower
                            .strip_prefix(&wanted)
                            .is_some_and(|rest| {
                                rest.is_empty()
                                    || !rest
                                        .chars()
                                        .next()
                                        .is_some_and(char::is_alphanumeric)
                            })
                })
            })
            .unwrap_or_else(|| panic!("README missing section ## {name}"));
        let end = lines
            .iter()
            .enumerate()
            .skip(start + 1)
            .find(|(_, line)| section_title(line).is_some() || line.trim().starts_with("# "))
            .map_or(lines.len(), |(index, _)| index);
        lines[start + 1..end].join("\n")
    }

    fn table_rows(section: &str) -> Vec<String> {
        let lines: Vec<&str> = section.lines().collect();
        assert!(
            lines
                .iter()
                .any(|line| line.contains('|') && line.contains("---")),
            "README ## Keys must contain a markdown table"
        );
        lines
            .iter()
            .filter(|line| line.contains('|') && !line.contains("---"))
            .map(|line| line.trim().to_string())
            .collect()
    }

    /// Single-letter keys must stand alone; longer needles may be substrings of a cell.
    fn row_mentions_key(row: &str, key: &str) -> bool {
        let lower = row.to_ascii_lowercase();
        if key.len() == 1 && key.as_bytes()[0].is_ascii_alphanumeric() {
            let byte = key.as_bytes()[0];
            return lower.as_bytes().iter().enumerate().any(|(index, found)| {
                *found == byte
                    && (index == 0 || !lower.as_bytes()[index - 1].is_ascii_alphanumeric())
                    && (index + 1 == lower.len()
                        || !lower.as_bytes()[index + 1].is_ascii_alphanumeric())
            });
        }
        lower.contains(&key.to_ascii_lowercase())
    }

    fn require_needle(section: &str, name: &str, needle: &str) {
        assert!(
            contains_ignore_case(section, needle),
            "README ## {name} must mention `{needle}`"
        );
    }

    #[test]
    fn readme_exists_and_is_not_a_stub() {
        assert!(
            std::path::Path::new(README).exists(),
            "README.md is missing at {README}"
        );
        let readme = read();
        assert!(
            readme.len() > 2000,
            "README.md is a stub: expected more than 2000 bytes, got {}",
            readme.len()
        );
        for line in readme.lines() {
            let lower = line.to_ascii_lowercase();
            if lower.contains("todo:") || lower.contains("tbd") {
                assert!(
                    lower.contains("screenshot pending"),
                    "README.md has a TODO/TBD marker that is not an explicit screenshot pending note: {line:?}"
                );
            }
        }
    }

    #[test]
    fn readme_documents_run_recipe_and_binary_discovery() {
        let section = section(&read(), "Run");
        for needle in [
            "cargo run",
            "deccy-vis",
            "--deccy-bin",
            "DECCY_BIN",
            "PATH",
            "cargo test",
        ] {
            require_needle(&section, "Run", needle);
        }
        assert!(
            contains_ignore_case(&section, "xcodebuild -downloadComponent MetalToolchain")
                || contains_ignore_case(&section, "Metal"),
            "README ## Run must mention the Metal toolchain prerequisite"
        );
    }

    #[test]
    fn readme_documents_the_keymap() {
        let section = section(&read(), "Keys");
        let rows = table_rows(&section);
        for key in ["/", "Esc", "Enter", "j", "k", "f", "r", "v", "⌘c", "⌘q"] {
            assert!(
                rows.iter().any(|row| row_mentions_key(row, key)),
                "Keys table must mention {key}"
            );
        }
        assert!(
            rows.iter().any(|row| {
                row_mentions_key(row, "↓") || contains_ignore_case(row, "down")
            }),
            "Keys table must mention the down arrow (↓ / down)"
        );
        assert!(
            rows.iter().any(|row| {
                row_mentions_key(row, "↑") || contains_ignore_case(row, "up")
            }),
            "Keys table must mention the up arrow (↑ / up)"
        );
        assert!(
            rows.iter().any(|row| contains_ignore_case(row, "wheel")),
            "Keys table must mention wheel (pan/zoom)"
        );
        for word in [
            "search",
            "selection",
            "fit",
            "reload",
            "validate",
            "copy",
        ] {
            require_needle(&section, "Keys", word);
        }
    }

    #[test]
    fn readme_documents_actions_and_the_builtin_editor() {
        let readme = read();
        let section = section(&readme, "Actions");
        for needle in [
            "validate",
            "validate --merge",
            "link",
            "--repin",
            "claim",
            "--refresh",
            "repin all",
        ] {
            require_needle(&section, "Actions", needle);
        }
        assert!(
            contains_ignore_case(&section, "editor"),
            "README ## Actions must mention the built-in editor"
        );
        assert!(
            !contains_ignore_case(&readme, "open rationale"),
            "README must not mention the removed `open rationale` button anywhere"
        );
        require_needle(&section, "Actions", "drawer");
    }

    #[test]
    fn readme_documents_watching_and_limits() {
        let readme = read();
        let watching = section(&readme, "Watching");
        for needle in ["notify", "150", ".deccy/nodes", ".deccy/rationale"] {
            require_needle(&watching, "Watching", needle);
        }

        let limits = section(&readme, "Limits");
        assert!(
            contains_ignore_case(&limits, "editor") && contains_ignore_case(&limits, "save"),
            "README ## Limits must describe the editor and its explicit save"
        );
        require_needle(&limits, "Limits", "macOS");
        assert!(
            (contains_ignore_case(&limits, "cli") || contains_ignore_case(&limits, "deccy"))
                && contains_ignore_case(&limits, "write"),
            "README ## Limits must keep the CLI as the writer of record structure"
        );
    }

    #[test]
    fn readme_records_the_acceptance_script() {
        let section = section(&read(), "Acceptance");
        for needle in [
            "deccy-new",
            "vis-demo",
            "7 cards",
            "6 arrows",
            "stale",
            "drift",
            "repin",
            "validate",
            "rename",
            "deccy init",
            "deccy new",
            "deccy describe",
        ] {
            require_needle(&section, "Acceptance", needle);
        }
    }

    #[test]
    fn readme_layout_matches_the_cli() {
        let readme = read();
        let lower = readme.to_ascii_lowercase();
        for forbidden in [
            "left rail",
            "left-rail",
            "status bar counts",
            "nodes ·",
            "vcs jj",
        ] {
            assert!(
                !lower.contains(forbidden),
                "README must not claim {forbidden:?} after the UI cleanup"
            );
        }
        let layout = section(&readme, "Layout");
        for forbidden in ["NODES", "FINDINGS"] {
            assert!(
                !layout.contains(forbidden),
                "README ## Layout must not show a {forbidden} list"
            );
        }
        assert!(
            !contains_ignore_case(&layout, "vcs"),
            "README ## Layout must not show a vcs summary"
        );
        for needle in [
            "graph",
            "width",
            "right",
            "detail",
            "thin",
            "feedback",
            "bar",
            "drawer",
            "toggle",
            "arrow",
            "Rationale",
        ] {
            assert!(
                contains_ignore_case(&layout, needle),
                "README ## Layout must mention {needle}"
            );
        }
    }

    /// The acceptance pass promises a claim row can be clicked to open its file; verify the
    /// claim-row renderer actually has an editor click handler (not just the record/prose ones).
    #[test]
    fn readme_claim_row_click_matches_editor_handler() {
        let acceptance = section(&read(), "Acceptance").to_ascii_lowercase();
        let documents_claim_click = acceptance.contains("claim row")
            && acceptance.contains("click")
            && ["built-in", "in-app", "embedded"]
                .iter()
                .any(|word| acceptance.contains(word))
            && acceptance.contains("editor");
        let panels = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/src/panels.rs"))
            .expect("read src/panels.rs");
        let start = panels
            .find("for claim in &node.claims")
            .expect("claim-row renderer in src/panels.rs");
        let end = panels[start..]
            .find("for (label, pins)")
            .expect("end of claim-row renderer in src/panels.rs");
        let claim_rows = &panels[start..start + end];
        assert!(
            claim_rows.contains("on_mouse_down")
                && claim_rows.contains("open_editor")
                && claim_rows.contains("window"),
            "claim rows in src/panels.rs must call the built-in editor via \
             `open_editor(path, window, cx)`: {claim_rows:?}"
        );
        assert!(
            documents_claim_click,
            "README ## Acceptance must say clicking a claim row opens the built-in editor"
        );
    }

    #[test]
    fn readme_documents_the_terminal() {
        let readme = read();
        for needle in ["terminal", "pty", "outputs"] {
            assert!(
                contains_ignore_case(&readme, needle),
                "README must document the embedded terminal: missing `{needle}`"
            );
        }
    }
}
