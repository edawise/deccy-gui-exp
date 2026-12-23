//! Rune bootstrap for deccy-gui.
//!
//! Parse the app's own command line, let Rune parse its tooling flags (such as
//! `--snap`, `--tree` and `--size`), then drive the shell view in `src/ui`.
//! Startup loads the store synchronously so the first frame (and a headless
//! snapshot) already has data; the watcher, background reloads and CLI actions
//! run through `src/background.rs` afterwards. Pure modules (model, layout,
//! graph, conflicts, expansion, …) stay free of UI types so they remain
//! testable headlessly; `src/ui` is the Rune view layer.

use std::env;
use std::fs;
use std::path::PathBuf;
use std::process::exit;

use rune::tooling::{flags, FlagSpec, FlagValue};
use rune::{App, AppSpec};

mod actions;
mod agent;
mod agent_run;
mod agent_ui;
mod app_state;
mod background;
mod conflicts;
mod diff_engine;
mod editor_state;
mod expansion;
mod field;
mod graph;
mod graph_cache;
mod history;
mod history_view;
mod layout;
mod model;
mod prose;
mod revisions;
mod selection;
mod settings;
mod terminal;
mod ui;
mod watch;

use app_state::AppState;

const USAGE: &str = "usage: deccy-gui [PATH] [--deccy-bin PATH] [--help] [--version]\n\n  PATH            store directory (default: .)\n  --deccy-bin     deccy CLI to use for actions (overrides $DECCY_BIN)\n";

/// The Rune flag spec matching `argument`, honouring `--flag=value` spelling
/// and short aliases. `None` means the flag is not Rune's.
fn rune_flag(argument: &str) -> Option<&'static FlagSpec> {
    let name = argument
        .split_once('=')
        .filter(|(key, _)| key.starts_with("--"))
        .map_or(argument, |(key, _)| key);
    flags()
        .iter()
        .find(|spec| spec.name == name || spec.short == Some(name))
}

fn main() {
    let mut paths = Vec::new();
    let mut deccy_bin_flag: Option<PathBuf> = None;
    let mut help = false;
    let mut version = false;
    let mut unknown: Option<String> = None;
    // Only what Rune should parse; our own flags and the PATH are removed.
    let mut rune_args: Vec<String> = Vec::new();

    let mut arguments = env::args().skip(1).peekable();
    while let Some(argument) = arguments.next() {
        match argument.as_str() {
            "--deccy-bin" => match arguments.next() {
                Some(value) => deccy_bin_flag = Some(PathBuf::from(value)),
                None => {
                    eprint!("{USAGE}");
                    eprintln!("deccy-gui: --deccy-bin needs a PATH");
                    exit(2);
                }
            },
            "--help" | "-h" => help = true,
            "--version" | "-V" => version = true,
            _ if argument.starts_with('-') => match rune_flag(&argument) {
                Some(spec) => {
                    let inline_value = argument.starts_with("--") && argument.contains('=');
                    rune_args.push(argument);
                    if inline_value {
                        continue;
                    }
                    match spec.value {
                        FlagValue::Required(_) => {
                            if let Some(value) = arguments.next() {
                                rune_args.push(value);
                            }
                        }
                        // An optional value is only taken from the next token when
                        // that token is not another flag (as Rune's parser does).
                        FlagValue::Optional(_) => {
                            if arguments.peek().is_some_and(|next| !next.starts_with('-')) {
                                if let Some(value) = arguments.next() {
                                    rune_args.push(value);
                                }
                            }
                        }
                        _ => {}
                    }
                }
                None => {
                    if unknown.is_none() {
                        unknown = Some(argument);
                    }
                }
            },
            _ => paths.push(argument),
        }
    }

    if help {
        print!("{USAGE}");
        return;
    }
    if version {
        println!("deccy-gui 0.0.0");
        return;
    }
    if let Some(flag) = unknown {
        eprint!("{USAGE}");
        eprintln!("deccy-gui: unknown flag {flag}");
        exit(2);
    }
    if paths.len() > 1 {
        eprint!("{USAGE}");
        eprintln!("deccy-gui: expected at most one PATH, got {}", paths.len());
        exit(2);
    }

    let given = paths.pop().unwrap_or_else(|| ".".to_string());
    let root = fs::canonicalize(&given).unwrap_or_else(|_| PathBuf::from(given));

    let mut spec =
        AppSpec::<AppState>::new("deccy-gui", (1440.0, 900.0), AppState::default, ui::view);
    spec.setup = Some(background::setup);
    spec.poll = Some(background::poll);
    spec.on_key = Some(ui::on_key);
    spec.scenes = &[
        ("drawer", |s: &mut AppState| {
            s.panels.drawer_open = true;
            s.panels.drawer_tab = app_state::DrawerTab::Outputs;
        }),
        // Stage 2/4 will mount the history overlay slot here. Until then the
        // persistent history panel is the closest real state: ensure it is
        // expanded so the scene renders the full history surface.
        ("history", |s: &mut AppState| {
            if s.history().is_collapsed() {
                s.toggle_history_panel();
            }
        }),
        ("compare", |s: &mut AppState| {
            s.open_compare();
        }),
        // Stage 4A/4B will turn on the accumulated multi-branch view here
        // (primary branch working-tree focus, base at its fork/root, plus
        // marks from every selected branch). Today set the closest existing
        // real state: the expanded history panel with an anchored range
        // (head -> working tree) so the range/provisional path renders.
        ("accumulated-diff", |s: &mut AppState| {
            if s.history().is_collapsed() {
                s.toggle_history_panel();
            }
            s.toggle_history_anchor();
        }),
        ("conflict", |s: &mut AppState| {
            s.open_conflict_mode();
        }),
        ("settings", |s: &mut AppState| s.panels.settings_open = true),
        ("actions", |s: &mut AppState| s.panels.actions_open = true),
        ("filters", |s: &mut AppState| s.panels.filters_open = true),
        ("agent", |s: &mut AppState| s.agent.composer_open = true),
        ("selection", |s: &mut AppState| {
            let id = s.model.as_ref().and_then(|m| m.order.first().cloned());
            if let Some(id) = id {
                let order = s
                    .model
                    .as_ref()
                    .map(|m| m.order.clone())
                    .unwrap_or_default();
                s.selection.select_only(&id, &order);
                s.graph.focused = Some(id);
                s.refresh_rationale_cache();
            }
        }),
        ("context", |s: &mut AppState| {
            let id = s
                .layout
                .as_ref()
                .and_then(|l| l.cards.first().map(|c| c.id.clone()));
            if let Some(id) = id {
                let order = s
                    .model
                    .as_ref()
                    .map(|m| m.order.clone())
                    .unwrap_or_default();
                s.selection.select_only(&id, &order);
                s.panels.context_menu = Some(id);
                s.refresh_rationale_cache();
            }
        }),
        ("hover", |s: &mut AppState| {
            s.panels.hover_card = s
                .layout
                .as_ref()
                .and_then(|l| l.cards.first().map(|c| c.id.clone()));
        }),
    ];
    App::new(spec)
        .with_state(AppState::new(root, deccy_bin_flag))
        .on_quit_request(ui::on_quit_request)
        .args(rune_args)
        .run();
}

// Pure, UI-free suites kept as separate files for their own module scope.
#[cfg(test)]
mod conflict_core_tests;
#[cfg(test)]
mod conflict_resolve_tests;
#[cfg(test)]
mod history_tests;
#[cfg(test)]
mod stage1a_tests;
#[cfg(test)]
mod stage1a_judge_tests;
