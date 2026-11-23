mod actions;
mod editor;
#[cfg(target_os = "macos")]
mod editor_native;
#[cfg(not(target_os = "macos"))]
mod editor_fallback;
mod layout;
mod graph_pane;
mod panels;
mod model;
mod settings;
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

// Gate tests for the portable-editor refactor; compiled only for `cargo test`.
#[cfg(test)]
#[path = "portability_gate.rs"]
mod portability_gate;
