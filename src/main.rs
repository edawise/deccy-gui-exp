// The graph pane will consume `layout` in step 3; keep its pure contract warning-free now.
#[allow(dead_code)]
mod layout;
mod model;
mod theme;
mod view;

use std::env;
use std::fs;
use std::path::PathBuf;
use std::process::exit;

use gpui::prelude::*;
use gpui::*;

use crate::view::AppView;

const USAGE: &str = "usage: deccy-vis [PATH] [--help] [--version]\n\n  PATH  store directory (default: .)\n";

fn main() {
    let mut paths = Vec::new();
    let mut help = false;
    let mut version = false;
    let mut unknown: Option<String> = None;
    for argument in env::args().skip(1) {
        match argument.as_str() {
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
            |window, cx| cx.new(|cx| AppView::new(root.clone(), window, cx)),
        )
        .expect("open window");
        cx.activate(true);
    });
}
