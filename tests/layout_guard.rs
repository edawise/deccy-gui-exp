//! Stage 0 layout guard: parse `--tree` JSON and assert key elements and
//! children stay inside parents/window at the three plan viewports.
//!
//! The current-build test uses the documented lenient policy while the UI has
//! known pre-Stage-2/3B overflows; the helper itself is ready for the strict
//! Stage 3B gate.

mod common;

use std::path::Path;

use common::{gui_tree, LayoutPolicy, TempDir, TreeSnapshot, ViolationKind};

fn parse_size(size: &str) -> (f32, f32) {
    let (width, height) = size.split_once('x').expect("WIDTHxHEIGHT");
    (
        width.parse().expect("width"),
        height.parse().expect("height"),
    )
}

#[test]
fn layout_guard_detects_overflow_in_a_synthetic_tree() {
    let json = r##"{
      "viewport": [100.0, 80.0],
      "elements": [
        {"path": "#0", "role": "group", "rect": [0.0, 0.0, 100.0, 80.0]},
        {"path": "#0/#0", "key": "inside", "role": "group", "rect": [5.0, 5.0, 20.0, 20.0]},
        {"path": "#0/#1", "key": "outside_parent", "role": "group", "rect": [90.0, 5.0, 20.0, 20.0]},
        {"path": "#0/#2", "role": "group", "rect": [0.0, 0.0, 50.0, 50.0], "clips": true},
        {"path": "#0/#2/#0", "role": "group", "rect": [0.0, 0.0, 200.0, 200.0]}
      ]
    }"##;
    let snapshot = TreeSnapshot::parse(json);
    let violations = snapshot.violations(&LayoutPolicy::strict());
    assert!(
        violations
            .iter()
            .any(|violation| violation.kind == ViolationKind::OutsideWindow),
        "expected outside-window violation: {violations:?}"
    );
    assert!(
        violations
            .iter()
            .any(|violation| violation.kind == ViolationKind::OutsideParent),
        "expected outside-parent violation: {violations:?}"
    );
    // The clipped child (inside the clips:true container) is exempt from
    // parent/window checks under the strict policy's clipping rule.
    assert!(
        !violations.iter().any(|violation| violation.path == "#0/#2/#0"),
        "clipped content should be exempt: {violations:?}"
    );

    let mut required = LayoutPolicy::strict();
    required.required_keys = vec!["missing".into()];
    assert!(snapshot
        .violations(&required)
        .iter()
        .any(|violation| violation.kind == ViolationKind::MissingKey));
}

#[test]
fn current_build_keeps_key_elements_contained_at_three_viewports() {
    let scratch = TempDir::new("layout-guard");
    let store = Path::new("/deccy-new");
    for size in ["1440x900", "1100x720", "900x600"] {
        let tree = gui_tree(
            &scratch,
            &format!("layout-{size}.json"),
            store,
            size,
            &[],
        );
        let snapshot = TreeSnapshot::parse(&tree);
        assert_eq!(snapshot.viewport, parse_size(size), "viewport mismatch for {size}");

        for key in [
            "search",
            "actions-button",
            "filters-button",
            "settings-button",
            "reload-button",
            "reset-button",
            "graph-canvas",
        ] {
            snapshot.assert_key_in_window(key, 0.5);
            snapshot.assert_key_inside_parent(key, 0.5);
        }
        snapshot.assert_keys_no_overlap(
            &[
                "search",
                "actions-button",
                "filters-button",
                "settings-button",
                "reload-button",
                "reset-button",
            ],
            0.5,
        );

        // Lenient current-build policy documents the known pre-Stage-2/3B
        // exemptions (see LayoutPolicy::lenient_current) while still checking
        // all other non-clipped elements for parent/window containment.
        snapshot.assert_policy(&LayoutPolicy::lenient_current());
    }
}
