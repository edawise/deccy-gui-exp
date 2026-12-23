//! Stage 0 scene coverage: every named scene renders at all three plan
//! viewports, and snapshots render a valid PNG at 1440x900 without panicking.

mod common;

use std::fs;
use std::path::Path;

use common::{gui_tree, run_gui, TempDir, TreeSnapshot};

const SCENES: &[&str] = &[
    "drawer",
    "history",
    "compare",
    "accumulated-diff",
    "conflict",
    "settings",
    "actions",
    "filters",
    "agent",
    "selection",
    "context",
    "hover",
];

fn parse_size(size: &str) -> (f32, f32) {
    let (width, height) = size.split_once('x').expect("WIDTHxHEIGHT");
    (
        width.parse().expect("width"),
        height.parse().expect("height"),
    )
}

#[test]
fn list_scenes_lists_every_stage_zero_scene() {
    let out = run_gui(&["--list-scenes", "/deccy-new"]);
    assert!(
        out.status.success(),
        "deccy-gui --list-scenes failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let listed: Vec<String> = String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(str::to_string)
        .collect();
    for scene in SCENES {
        assert!(
            listed.iter().any(|line| line == scene),
            "scene {scene:?} missing from --list-scenes output: {listed:?}"
        );
    }
}

#[test]
fn every_scene_renders_a_png_and_trees_at_three_viewports() {
    let scratch = TempDir::new("scenes");
    let store = Path::new("/deccy-new");
    let store_str = store.to_str().expect("utf-8 store path");

    for scene in SCENES {
        let png = scratch.file(&format!("{scene}.png"));
        let out = run_gui(&[
            "--scene",
            scene,
            "--snap",
            png.to_str().unwrap(),
            "--size",
            "1440x900",
            store_str,
        ]);
        assert!(
            out.status.success(),
            "scene {scene:?} --snap failed with {:?}:\n{}",
            out.status,
            String::from_utf8_lossy(&out.stderr)
        );
        let bytes =
            fs::read(&png).unwrap_or_else(|error| panic!("scene {scene}: read PNG: {error}"));
        assert!(
            bytes.len() > 100,
            "scene {scene}: snapshot PNG suspiciously small ({} bytes)",
            bytes.len()
        );
        assert_eq!(
            &bytes[..8],
            &[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a],
            "scene {scene}: snapshot is not a PNG"
        );

        for size in ["1100x720", "900x600"] {
            let tree = gui_tree(
                &scratch,
                &format!("{scene}-{size}.json"),
                store,
                size,
                &["--scene", scene],
            );
            let snapshot = TreeSnapshot::parse(&tree);
            assert_eq!(
                snapshot.viewport,
                parse_size(size),
                "scene {scene} viewport"
            );
            assert!(
                !snapshot.elements.is_empty(),
                "scene {scene} rendered no elements"
            );
            check_scene_key(scene, &snapshot);
        }
    }
}

fn check_scene_key(scene: &str, snapshot: &TreeSnapshot) {
    let expected = match scene {
        "history" => Some("history-overlay"),
        "accumulated-diff" => Some("history-overlay"),
        "compare" => Some("diff-mode"),
        "conflict" => Some("conflict-mode"),
        "settings" => Some("settings-dialog"),
        "actions" => Some("actions-menu"),
        "filters" => Some("filters-menu"),
        "agent" => Some("agent-composer"),
        "drawer" => Some("drawer-tab-Outputs"),
        "selection" => Some("inspector-details"),
        "context" => Some("context-menu"),
        "hover" => Some("hover-card"),
        _ => None,
    };
    if let Some(key) = expected {
        assert!(
            snapshot.element_by_key(key).is_some(),
            "scene {scene:?} did not expose key {key:?} at viewport {:?}",
            snapshot.viewport
        );
    }
}
