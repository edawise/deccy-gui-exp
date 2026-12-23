mod actions;
mod agent;
mod conflicts;
mod conflict_view;
mod agent_run;
mod agent_ui;
mod diff_engine;
mod diff_view;
mod editor;
mod expansion;
mod graph_pane;
mod history;
mod history_view;
mod layout;
mod model;
mod panels;
mod prose;
mod revisions;
mod selection;
mod settings;
mod terminal;
mod theme;
mod view;
mod watch;

#[cfg(test)]
mod agent_ui_tests;
#[cfg(test)]
mod conflict_core_tests;
#[cfg(test)]
mod conflict_ui_tests;
#[cfg(test)]
mod conflict_resolve_tests;
#[cfg(test)]
mod conflict_management_tests;
#[cfg(test)]
mod conflict_regions_tests;
#[cfg(test)]
mod expansion_regression_tests;
#[cfg(test)]
mod expansion_tests;
#[cfg(test)]
mod layout_stability_tests;
#[cfg(test)]
mod history_tests;
#[cfg(test)]
mod history_ui_tests;
#[cfg(test)]
mod history_range_tests;
#[cfg(test)]
mod history_conflict_tests;

use std::env;
use std::fs;
use std::path::PathBuf;
use std::process::exit;

use gpui::prelude::*;
use gpui::*;

use crate::view::AppView;

const USAGE: &str = "usage: deccy-gui [PATH] [--deccy-bin PATH] [--help] [--version]\n\n  PATH            store directory (default: .)\n  --deccy-bin     deccy CLI to use for actions (overrides $DECCY_BIN)\n";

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
                    eprintln!("deccy-gui: --deccy-bin needs a PATH");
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

    gpui::application()
        .with_assets(gpui::assets::Assets)
        .run(move |cx: &mut App| {
            gpui::init(cx);
            // The component library starts light; the app is dark-only.
            theme::install(cx);
            gpui::open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                        None,
                        size(px(1440.), px(900.)),
                        cx,
                    ))),
                    ..Default::default()
                },
                cx,
                // Official GPUI requires a `'static` builder, so move the
                // owned paths in instead of borrowing the `run` closure's.
                move |window, cx| {
                    let view =
                        cx.new(|cx| AppView::new(root.clone(), deccy_bin_flag.clone(), window, cx));
                    // The component Root renders dialogs, notifications and popovers above the
                    // panes and keeps their input in step with the window focus.
                    cx.new(|cx| gpui::component::Root::new(view, window, cx))
                },
            )
            // Official GPUI's `open_window` is async: it returns a `Task`
            // instead of the snapshot crates' `Result`. Log instead of
            // panicking, matching the gpui-component examples.
            .detach_and_log_err(cx);
            cx.activate(true);
        });
}
