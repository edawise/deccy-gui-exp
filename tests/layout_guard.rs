//! Stage 0 layout guard updated for the Stage 3B strict contract: parse
//! `--tree` JSON and assert every non-clipped element (including the status
//! bar drawer toggle) stays inside its parent and the window at the three plan
//! viewports, including all scenes and a long-content fixture.

mod common;

use std::fs;
use std::path::{Path, PathBuf};

use common::{
    gui_tree, write_deccy_store, write_script, DecisionSpec, LayoutPolicy, TempDir, TreeElement,
    TreeSnapshot, ViolationKind,
};
use serde_json::json;

const STORE: &str = "/deccy-new";
const SIZES: &[&str] = &["1440x900", "1100x720", "900x600"];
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

fn strict_policy(required: &[&str], nonzero: &[&str]) -> LayoutPolicy {
    let mut policy = LayoutPolicy::strict();
    policy.required_keys = required.iter().map(|key| (*key).to_string()).collect();
    policy.require_nonzero_keys = nonzero.iter().map(|key| (*key).to_string()).collect();
    policy
}

fn format_violations(violations: &[common::LayoutViolation], limit: usize) -> String {
    let mut report = String::new();
    for violation in violations.iter().take(limit) {
        report.push_str(&format!("  - {violation}\n"));
    }
    if violations.len() > limit {
        report.push_str(&format!("  ... and {} more\n", violations.len() - limit));
    }
    report
}

fn assert_no_pills(snap: &TreeSnapshot, context: &str) -> Vec<String> {
    let mut failures = Vec::new();
    for element in &snap.elements {
        if element.radius >= 8.0 && element.rect.h <= 20.0 && element.rect.w > 24.0 {
            failures.push(format!(
                "{context}: pill container at {} key={:?} role={} rect={:?} radius={}",
                element.path, element.key, element.role, element.rect, element.radius
            ));
        }
    }
    failures
}

fn rect_reaches_container(inner: &common::Rect, outer: &common::Rect) -> bool {
    inner.right() >= outer.x - 1.0
        && inner.x <= outer.right() + 1.0
        && inner.bottom() >= outer.y - 1.0
        && inner.y <= outer.bottom() + 1.0
}

fn is_visible_text(snap: &TreeSnapshot, element: &TreeElement) -> bool {
    let window = common::Rect {
        x: 0.0,
        y: 0.0,
        w: snap.viewport.0,
        h: snap.viewport.1,
    };
    if !rect_reaches_container(&element.rect, &window) {
        return false;
    }
    let mut current = element.path.as_str();
    while let Some((parent, _)) = current.rsplit_once('/') {
        if let Some(ancestor) = snap.element_by_path(parent) {
            if ancestor.clips && !rect_reaches_container(&element.rect, &ancestor.rect) {
                return false;
            }
        }
        current = parent;
    }
    true
}

fn card_text_containment_problems(snap: &TreeSnapshot, context: &str) -> Vec<String> {
    let mut failures = Vec::new();
    for element in &snap.elements {
        if element.role != "text" || element.opacity <= 0.01 {
            continue;
        }
        let Some(text) = &element.text else {
            continue;
        };
        if text.trim().is_empty() {
            continue;
        }
        let mut current = element.path.as_str();
        while let Some((parent, _)) = current.rsplit_once('/') {
            if let Some(ancestor) = snap.element_by_path(parent) {
                if ancestor
                    .key
                    .as_deref()
                    .is_some_and(|key| key.starts_with("card-") && !key.contains(':'))
                {
                    if !ancestor.rect.contains(&element.rect, 1.0) {
                        failures.push(format!(
                            "{context}: card text {} key={:?} rect {:?} overflows card {} {:?}",
                            element.path,
                            element.key,
                            element.rect,
                            ancestor.key.as_deref().unwrap_or("?"),
                            ancestor.rect
                        ));
                    }
                    break;
                }
            }
            current = parent;
        }
    }
    failures
}

fn assert_visible_text_has_extent(snap: &TreeSnapshot, context: &str) -> Vec<String> {
    let mut failures = Vec::new();
    for element in &snap.elements {
        if element.role != "text" || element.opacity <= 0.01 || !is_visible_text(snap, element) {
            continue;
        }
        let Some(text) = &element.text else {
            continue;
        };
        if text.trim().is_empty() {
            continue;
        }
        if element.rect.w <= 0.5 || element.rect.h <= 0.5 {
            failures.push(format!(
                "{context}: visible text {} key={:?} has degenerate rect {:?} for text {:?}",
                element.path,
                element.key,
                element.rect,
                text.chars().take(60).collect::<String>()
            ));
        }
    }
    failures
}

fn find_ancestor<'a>(
    snap: &'a TreeSnapshot,
    start: &'a TreeElement,
    mut matches: impl FnMut(&TreeElement) -> bool,
) -> Option<&'a TreeElement> {
    let mut node = start;
    while let Some(parent) = snap.parent_of(node) {
        if matches(parent) {
            return Some(parent);
        }
        node = parent;
    }
    None
}

fn toolbar_control_problems(snap: &TreeSnapshot, context: &str) -> Vec<String> {
    let mut failures = Vec::new();
    let Some(search) = snap.element_by_key("search") else {
        failures.push(format!("{context}: missing search textbox"));
        return failures;
    };
    let Some(toggle) = snap.element_by_key("drawer-toggle") else {
        failures.push(format!("{context}: missing drawer-toggle"));
        return failures;
    };
    if search.rect.w <= 0.5 || search.rect.h <= 0.5 {
        failures.push(format!(
            "{context}: search textbox has degenerate rect {:?}",
            search.rect
        ));
    }
    if let Some(canvas) = snap.element_by_key("graph-canvas") {
        if canvas.rect.w <= 0.5 || canvas.rect.h <= 0.5 {
            failures.push(format!(
                "{context}: graph-canvas has degenerate rect {:?}",
                canvas.rect
            ));
        }
    }

    let Some(header) = snap.parent_of(toggle) else {
        failures.push(format!(
            "{context}: drawer-toggle has no parent drawer header"
        ));
        return failures;
    };
    if header.key.as_deref() != Some("drawer-header") {
        failures.push(format!(
            "{context}: drawer-toggle parent must be drawer-header, got key {:?}",
            header.key
        ));
    }
    if !(24.0..=36.0).contains(&header.rect.h) {
        failures.push(format!(
            "{context}: drawer header height {} is outside the expected compact range: {:?}",
            header.rect.h, header.rect
        ));
    }
    if header.rect.bottom() > snap.viewport.1 + 0.5 {
        failures.push(format!(
            "{context}: drawer header {:?} overflows the {}px viewport",
            header.rect, snap.viewport.1
        ));
    }
    if !header.rect.contains(&toggle.rect, 0.5) {
        failures.push(format!(
            "{context}: drawer-toggle {:?} must stay inside its drawer header {:?}",
            toggle.rect, header.rect
        ));
    }
    if toggle.rect.h < 18.0 || toggle.rect.h > header.rect.h + 0.5 {
        failures.push(format!(
            "{context}: drawer-toggle height {} does not fit drawer header height {} (rect {:?})",
            toggle.rect.h, header.rect.h, toggle.rect
        ));
    }
    let Some(status) = snap.element_by_key("status-bar") else {
        failures.push(format!("{context}: missing status-bar"));
        return failures;
    };
    if !(18.0..=34.0).contains(&status.rect.h) {
        failures.push(format!(
            "{context}: status bar height {} is outside the expected compact range: {:?}",
            status.rect.h, status.rect
        ));
    }
    if status.rect.bottom() > snap.viewport.1 + 0.5 {
        failures.push(format!(
            "{context}: status bar {:?} overflows the {}px viewport",
            status.rect, snap.viewport.1
        ));
    }

    let toolbar = find_ancestor(snap, search, |element| {
        (element.rect.w - snap.viewport.0).abs() <= 1.0
            && (38.0..=50.0).contains(&element.rect.h)
    });
    let Some(toolbar) = toolbar else {
        failures.push(format!(
            "{context}: could not locate the 44px toolbar row above search"
        ));
        return failures;
    };
    if (toolbar.rect.h - 44.0).abs() > 2.0 {
        failures.push(format!(
            "{context}: toolbar height {} must stay 44px: {:?}",
            toolbar.rect.h, toolbar.rect
        ));
    }
    let keys = [
        "search",
        "history-button",
        "diff-button",
        "actions-button",
        "filters-button",
        "settings-button",
        "reload-button",
    ];
    let toolbar_center = toolbar.rect.y + toolbar.rect.h * 0.5;
    for key in keys {
        let Some(control) = snap.element_by_key(key) else {
            failures.push(format!("{context}: missing toolbar control {key:?}"));
            continue;
        };
        if !toolbar.rect.contains(&control.rect, 0.5) {
            failures.push(format!(
                "{context}: toolbar control {key:?} {:?} must stay inside toolbar {:?}",
                control.rect, toolbar.rect
            ));
        }
        let center = control.rect.y + control.rect.h * 0.5;
        if (center - toolbar_center).abs() > 2.5 {
            failures.push(format!(
                "{context}: toolbar control {key:?} center y {} is not centered in toolbar center y {}",
                center, toolbar_center
            ));
        }
        if control.rect.h < 24.0 || control.rect.h > 36.0 {
            failures.push(format!(
                "{context}: toolbar control {key:?} height {} must be between 24 and 36: {:?}",
                control.rect.h, control.rect
            ));
        }
    }
    // No two toolbar controls may overlap.
    let mut seen: Vec<(&str, common::Rect)> = Vec::new();
    for key in keys {
        let Some(control) = snap.element_by_key(key) else {
            continue;
        };
        for (other_key, other) in &seen {
            let x_overlap = control.rect.x < other.right() - 0.5
                && other.x < control.rect.right() - 0.5;
            let y_overlap = control.rect.y < other.bottom() - 0.5
                && other.y < control.rect.bottom() - 0.5;
            if x_overlap && y_overlap {
                failures.push(format!(
                    "{context}: toolbar controls {other_key:?} {:?} and {key:?} {:?} overlap",
                    other, control.rect
                ));
            }
        }
        seen.push((key, control.rect));
    }
    failures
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
        !violations
            .iter()
            .any(|violation| violation.path == "#0/#2/#0"),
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
    let store = Path::new(STORE);
    for size in SIZES {
        let tree = gui_tree(&scratch, &format!("layout-{size}.json"), store, size, &[]);
        let snapshot = TreeSnapshot::parse(&tree);
        assert_eq!(
            snapshot.viewport,
            parse_size(size),
            "viewport mismatch for {size}"
        );

        for key in [
            "search",
            "history-button",
            "diff-button",
            "actions-button",
            "filters-button",
            "settings-button",
            "reload-button",
            "drawer-toggle",
            "graph-canvas",
            "right-grip",
            "drawer-tab-Terminal",
            "drawer-tab-Outputs",
            "drawer-tab-Agent",
            "inspector-tab-details",
            "inspector-tab-rationale",
        ] {
            snapshot.assert_key_in_window(key, 0.5);
            snapshot.assert_key_inside_parent(key, 0.5);
        }
        snapshot.assert_keys_no_overlap(
            &[
                "search",
                "history-button",
                "diff-button",
                "actions-button",
                "filters-button",
                "settings-button",
                "reload-button",
            ],
            0.5,
        );

        let required = [
            "search",
            "history-button",
            "diff-button",
            "actions-button",
            "filters-button",
            "settings-button",
            "reload-button",
            "drawer-toggle",
            "graph-canvas",
            "right-grip",
            "drawer-tab-Terminal",
            "drawer-tab-Outputs",
            "drawer-tab-Agent",
            "inspector-tab-details",
            "inspector-tab-rationale",
        ];
        let nonzero = [
            "search",
            "history-button",
            "diff-button",
            "actions-button",
            "filters-button",
            "settings-button",
            "reload-button",
            "drawer-toggle",
            "graph-canvas",
            "right-grip",
            "drawer-tab-Terminal",
            "drawer-tab-Outputs",
            "drawer-tab-Agent",
            "inspector-tab-details",
            "inspector-tab-rationale",
        ];
        let policy = strict_policy(&required, &nonzero);
        let violations = snapshot.violations(&policy);
        assert!(
            violations.is_empty(),
            "{size}: strict layout policy failed with {} violation(s):\n{}",
            violations.len(),
            format_violations(&violations, 40)
        );

        let mut problems = toolbar_control_problems(&snapshot, &format!("baseline {size}"));
        problems.extend(assert_no_pills(&snapshot, &format!("baseline {size}")));
        problems.extend(assert_visible_text_has_extent(
            &snapshot,
            &format!("baseline {size}"),
        ));
        assert!(
            problems.is_empty(),
            "{size}: baseline alignment/pill/text problems:\n  - {}",
            problems.join("\n  - ")
        );
    }
}

fn scene_required_keys(scene: &str) -> Vec<&'static str> {
    let mut keys = vec![
        "search",
        "history-button",
        "diff-button",
        "actions-button",
        "filters-button",
        "settings-button",
        "reload-button",
        "drawer-toggle",
        "drawer-tab-Outputs",
    ];
    match scene {
        "drawer" => keys.extend([
            "drawer-panel",
            "drawer-grip",
            "drawer-tab-Terminal",
            "drawer-tab-Agent",
        ]),
        "history" | "accumulated-diff" => {
            keys.extend(["history-overlay", "vcs-graph", "vcs-scroll"])
        }
        "compare" => keys.extend(["diff-mode", "diff-changelist", "vcs-graph"]),
        "conflict" => keys.extend(["conflict-mode", "conflict-list", "conflict-document"]),
        "settings" => keys.push("settings-dialog"),
        "actions" => keys.push("actions-menu"),
        "filters" => keys.push("filters-menu"),
        "agent" => keys.extend(["agent-composer", "agent-dialog", "agent-note"]),
        "selection" => keys.push("inspector-details"),
        "context" => keys.push("context-menu"),
        "hover" => keys.push("hover-card"),
        other => panic!("unknown scene {other:?}"),
    }
    keys
}

#[test]
fn every_scene_satisfies_strict_layout_policy_at_three_viewports() {
    let scratch = TempDir::new("layout-guard-scenes");
    let store = Path::new(STORE);
    let mut problems = Vec::new();
    for scene in SCENES {
        for size in SIZES {
            let tree = gui_tree(
                &scratch,
                &format!("scene-{scene}-{size}.json"),
                store,
                size,
                &["--scene", scene],
            );
            let snapshot = TreeSnapshot::parse(&tree);
            let required = scene_required_keys(scene);
            let nonzero = [
                "search",
                "history-button",
                "diff-button",
                "actions-button",
                "filters-button",
                "settings-button",
                "reload-button",
                "drawer-toggle",
                "drawer-tab-Outputs",
            ];
            let policy = strict_policy(&required, &nonzero);
            for violation in snapshot.violations(&policy) {
                problems.push(format!("scene {scene} {size}: {violation}"));
            }
            problems.extend(assert_no_pills(
                &snapshot,
                &format!("scene {scene} {size}"),
            ));
        }
    }
    assert!(
        problems.is_empty(),
        "{} strict scene layout/pill failure(s):\n  - {}",
        problems.len(),
        problems.join("\n  - ")
    );
}

#[test]
fn scroll_and_inspector_regions_keep_nonzero_min_height_at_three_viewports() {
    let scratch = TempDir::new("layout-guard-regions");
    let store = Path::new(STORE);
    for size in SIZES {
        let baseline = TreeSnapshot::parse(&gui_tree(
            &scratch,
            &format!("regions-base-{size}.json"),
            store,
            size,
            &[],
        ));
        for key in ["graph-canvas", "search", "drawer-toggle"] {
            let element = baseline
                .element_by_key(key)
                .unwrap_or_else(|| panic!("{size}: missing key {key:?}"));
            assert!(
                element.rect.w > 0.5 && element.rect.h > 0.5,
                "{size}: {key:?} must not collapse to zero: {:?}",
                element.rect
            );
        }

        let selection = TreeSnapshot::parse(&gui_tree(
            &scratch,
            &format!("regions-selection-{size}.json"),
            store,
            size,
            &["--scene", "selection"],
        ));
        let details = selection
            .element_by_key("inspector-details")
            .expect("selection scene exposes inspector-details scroll region");
        assert!(
            details.rect.w > 100.0 && details.rect.h > 80.0,
            "{size}: inspector-details scroll region must keep a usable nonzero height: {:?}",
            details.rect
        );
        assert!(
            details.rect.bottom() <= selection.viewport.1 - 20.0,
            "{size}: inspector-details {:?} must stay above the 26px status bar in viewport {:?}",
            details.rect,
            selection.viewport
        );

        let history = TreeSnapshot::parse(&gui_tree(
            &scratch,
            &format!("regions-history-{size}.json"),
            store,
            size,
            &["--scene", "history"],
        ));
        let vcs_scroll = history
            .element_by_key("vcs-scroll")
            .expect("history scene exposes vcs-scroll");
        assert!(
            vcs_scroll.rect.w > 50.0 && vcs_scroll.rect.h > 50.0,
            "{size}: vcs-scroll must keep nonzero min-height behavior: {:?}",
            vcs_scroll.rect
        );

        let compare = TreeSnapshot::parse(&gui_tree(
            &scratch,
            &format!("regions-compare-{size}.json"),
            store,
            size,
            &["--scene", "compare"],
        ));
        let changelist = compare
            .element_by_key("diff-changelist")
            .expect("compare scene exposes diff-changelist scroll");
        assert!(
            changelist.rect.w > 50.0 && changelist.rect.h > 30.0,
            "{size}: diff-changelist must keep nonzero min-height behavior: {:?}",
            changelist.rect
        );
    }
}

/// Long-content fixture: a long store directory name, long node id (rationale
/// path), long decision title and deeply nested long claim path.
fn make_long_content_store(label: &str) -> (TempDir, String, String, String) {
    let label = format!(
        "stage3b-{label}-store-directory-with-a-very-long-name-for-toolbar-truncation-discipline"
    );
    let temp = TempDir::new(&label);
    let root = temp.path().to_path_buf();
    let id = "z".repeat(32);
    let title = format!(
        "storage: {} {}",
        "a very long decision title that must never push toolbar or inspector siblings",
        "segment ".repeat(8)
    );
    let claim_path = format!(
        "artifacts/claims/{}/{}/{}/implementation-with-a-long-file-name.rs",
        "very-long-claim-directory-segment".repeat(2),
        "nested-claim-segment".repeat(2),
        "leaf-claim-segment"
    );
    let rationale_content = format!(
        "# {title}\n\n{}\n",
        "This long rationale paragraph exercises wrapping and scroll containment. ".repeat(24)
    );
    write_deccy_store(
        &root,
        &[DecisionSpec {
            id: id.clone(),
            kind_type: "storage".to_string(),
            title,
            rationale: rationale_content,
            claim_path: claim_path.clone(),
            claim_content: "// long-claim wrapper\npub fn long_claim() -> &'static str { \"ok\" }\n"
                .to_string(),
        }],
        &[],
    );

    // Replace the short rationale pointer with a deeply nested long pointer.
    let old_pointer = format!("rationale/{id}.md");
    let new_pointer = format!(
        "rationale/{}/{}/rationale-prose-with-a-very-long-file-name.md",
        "very-long-rationale-segment".repeat(2),
        "nested-rationale-segment".repeat(2)
    );
    let deccy = root.join(".deccy");
    let old_rationale = deccy.join(&old_pointer);
    let bytes = fs::read(&old_rationale).expect("read generated rationale");
    let new_rationale = deccy.join(&new_pointer);
    if let Some(parent) = new_rationale.parent() {
        fs::create_dir_all(parent).expect("create long rationale directories");
    }
    fs::write(&new_rationale, bytes).expect("write long rationale path");
    fs::remove_file(&old_rationale).expect("remove old rationale file");
    let node_path = deccy.join("nodes").join(format!("{id}.json"));
    let node_json = fs::read_to_string(&node_path).expect("read node record");
    assert!(
        node_json.contains(&old_pointer),
        "generated node record should contain the old rationale pointer"
    );
    fs::write(
        &node_path,
        node_json.replace(&old_pointer, &new_pointer),
    )
    .expect("rewrite node record with long rationale pointer");
    (temp, id, claim_path, new_pointer)
}

fn text_element_equal<'a>(snap: &'a TreeSnapshot, text: &str) -> Option<&'a TreeElement> {
    snap.elements
        .iter()
        .find(|element| element.role == "text" && element.text.as_deref() == Some(text))
}

#[test]
fn long_content_fixture_stays_contained_and_keeps_text_visible_at_three_viewports() {
    let (store, _id, claim_path, rationale_pointer) = make_long_content_store("long-content");
    let scratch = TempDir::new("layout-guard-long");
    let store_root: PathBuf = store.path().to_path_buf();
    let store_name = store_root
        .file_name()
        .expect("store temp dir has a file name")
        .to_string_lossy()
        .to_string();

    let mut all_problems = Vec::new();
    for size in SIZES {
        // Details tab: long title, long id, long claim path.
        let details_tree = gui_tree(
            &scratch,
            &format!("long-details-{size}.json"),
            &store_root,
            size,
            &["--scene", "selection"],
        );
        let snap = TreeSnapshot::parse(&details_tree);
        let mut problems = Vec::new();
        let required = [
            "search",
            "history-button",
            "diff-button",
            "actions-button",
            "filters-button",
            "settings-button",
            "reload-button",
            "drawer-toggle",
            "graph-canvas",
            "inspector-details",
        ];
        let nonzero = [
            "search",
            "history-button",
            "diff-button",
            "actions-button",
            "filters-button",
            "settings-button",
            "reload-button",
            "drawer-toggle",
            "graph-canvas",
            "inspector-details",
        ];
        let policy = strict_policy(&required, &nonzero);
        for violation in snap.violations(&policy) {
            problems.push(format!("{size} long details: {violation}"));
        }
        problems.extend(toolbar_control_problems(
            &snap,
            &format!("{size} long details"),
        ));
        problems.extend(assert_visible_text_has_extent(
            &snap,
            &format!("{size} long details"),
        ));
        problems.extend(card_text_containment_problems(
            &snap,
            &format!("{size} long details"),
        ));

        // The long store name must be present, stay in the window and not
        // overlap the search control (truncation must keep siblings intact).
        match text_element_equal(&snap, &store_name) {
            None => problems.push(format!(
                "{size} long details: toolbar store-name text {store_name:?} not found"
            )),
            Some(store_text) => {
                if let Some(search) = snap.element_by_key("search") {
                    let x_overlap = store_text.rect.x < search.rect.right() - 0.5
                        && search.rect.x < store_text.rect.right() - 0.5;
                    let y_overlap = store_text.rect.y < search.rect.bottom() - 0.5
                        && search.rect.y < store_text.rect.bottom() - 0.5;
                    if x_overlap && y_overlap {
                        problems.push(format!(
                            "{size} long details: store-name text {:?} overlaps search {:?}",
                            store_text.rect, search.rect
                        ));
                    }
                }
                if store_text.rect.right() > snap.viewport.0 + 0.5 {
                    problems.push(format!(
                        "{size} long details: store-name text {:?} spills past viewport width {}",
                        store_text.rect, snap.viewport.0
                    ));
                }
            }
        }

        if let Some(details) = snap.element_by_key("inspector-details") {
            let prefix = format!("{}/", details.path);
            for element in &snap.elements {
                if !element.path.starts_with(&prefix) {
                    continue;
                }
                if element.rect.x < details.rect.x - 1.0
                    || element.rect.right() > details.rect.right() + 1.0
                {
                    problems.push(format!(
                        "{size} long details: descendant {} key={:?} rect {:?} overflows \
                         inspector-details horizontally {:?}",
                        element.path, element.key, element.rect, details.rect
                    ));
                }
                if element.role == "text" && element.text.as_deref().is_some_and(|t| !t.trim().is_empty()) {
                    if element.rect.w <= 0.5 || element.rect.h <= 0.5 {
                        problems.push(format!(
                            "{size} long details: inspector text {} key={:?} collapsed to {:?}",
                            element.path, element.key, element.rect
                        ));
                    }
                }
            }
        } else {
            problems.push(format!("{size} long details: missing inspector-details"));
        }

        match text_element_equal(&snap, &claim_path) {
            None => problems.push(format!(
                "{size} long details: long claim path text {claim_path:?} not found"
            )),
            Some(claim_text) => {
                if claim_text.rect.w <= 0.5 || claim_text.rect.h <= 0.5 {
                    problems.push(format!(
                        "{size} long details: long claim path text collapsed to {:?}",
                        claim_text.rect
                    ));
                }
            }
        }

        // Rationale tab: long rationale pointer row must truncate in-bounds.
        let script = write_script(
            &scratch,
            &format!("long-rationale-{size}.script.json"),
            &json!([
                {"t": 0.1, "type": "tap", "key": "inspector-tab-rationale"},
                {"t": 0.25, "type": "mark", "name": "end"}
            ])
            .to_string(),
        );
        let rationale_tree = gui_tree(
            &scratch,
            &format!("long-rationale-{size}.json"),
            &store_root,
            size,
            &[
                "--scene",
                "selection",
                "--script",
                script.to_str().expect("utf-8 script path"),
            ],
        );
        let rationale_snap = TreeSnapshot::parse(&rationale_tree);
        let rationale_required = [
            "search",
            "history-button",
            "diff-button",
            "actions-button",
            "filters-button",
            "settings-button",
            "reload-button",
            "drawer-toggle",
            "graph-canvas",
            "inspector-rationale",
        ];
        let rationale_policy = strict_policy(&rationale_required, &rationale_required);
        for violation in rationale_snap.violations(&rationale_policy) {
            problems.push(format!("{size} long rationale: {violation}"));
        }
        problems.extend(toolbar_control_problems(
            &rationale_snap,
            &format!("{size} long rationale"),
        ));
        problems.extend(assert_visible_text_has_extent(
            &rationale_snap,
            &format!("{size} long rationale"),
        ));
        problems.extend(card_text_containment_problems(
            &rationale_snap,
            &format!("{size} long rationale"),
        ));
        match rationale_snap.element_by_key("inspector-rationale") {
            None => problems.push(format!(
                "{size} long rationale: inspector-rationale tab did not open"
            )),
            Some(panel) => match text_element_equal(&rationale_snap, &rationale_pointer) {
                None => problems.push(format!(
                    "{size} long rationale: pointer text {rationale_pointer:?} not found"
                )),
                Some(pointer) => {
                    if pointer.rect.w <= 0.5 || pointer.rect.h <= 0.5 {
                        problems.push(format!(
                            "{size} long rationale: pointer text collapsed to {:?}",
                            pointer.rect
                        ));
                    }
                    if pointer.rect.x < panel.rect.x - 1.0
                        || pointer.rect.right() > panel.rect.right() + 1.0
                    {
                        problems.push(format!(
                            "{size} long rationale: pointer text {:?} overflows \
                             inspector-rationale {:?}",
                            pointer.rect, panel.rect
                        ));
                    }
                }
            },
        }

        all_problems.extend(problems);
    }
    let preview = all_problems
        .iter()
        .take(80)
        .cloned()
        .collect::<Vec<_>>()
        .join("\n  - ");
    let more = all_problems.len().saturating_sub(80);
    assert!(
        all_problems.is_empty(),
        "{} long-content layout problem(s):\n  - {}{}",
        all_problems.len(),
        preview,
        if more > 0 {
            format!("\n  ... and {more} more")
        } else {
            String::new()
        }
    );
}

/// Stage 2: reset is a conditional toolbar control shown only after manual
/// card positions exist. Dragging a card in the flow layout creates one.
#[test]
fn reset_button_appears_after_a_flow_mode_card_drag() {
    let scratch = TempDir::new("layout-guard-reset");
    let store = Path::new(STORE);
    let base_tree = gui_tree(&scratch, "base.json", store, "1440x900", &[]);
    let base = TreeSnapshot::parse(&base_tree);
    assert!(
        base.element_by_key("reset-button").is_none(),
        "reset-button must be absent before any manual card positions exist"
    );

    let card = base
        .elements
        .iter()
        .filter_map(|element| {
            let key = element.key.as_deref()?;
            if !key.starts_with("card-") || key.contains(':') {
                return None;
            }
            Some(key.to_string())
        })
        .next()
        .expect("the fixture must render a card");

    let events = json!([
        {"t": 0.05, "type": "key", "name": "h"},
        {"t": 0.10, "type": "drag", "key": card, "dx": 40, "dy": 30, "dur": 0.1}
    ]);
    let script = write_script(&scratch, "drag.json", &events.to_string());
    let dragged_tree = gui_tree(
        &scratch,
        "dragged.json",
        store,
        "1440x900",
        &["--script", script.to_str().expect("utf-8 script path")],
    );
    let dragged = TreeSnapshot::parse(&dragged_tree);
    assert!(
        dragged.element_by_key("reset-button").is_some(),
        "reset-button must appear once a card has a manual drag position"
    );
    dragged.assert_key_in_window("reset-button", 0.5);
    dragged.assert_key_inside_parent("reset-button", 0.5);
}

/// Judge gap: opening the built-in editor while the shared left overlay slot
/// is open must not leave the overlay covering the editor header/controls or
/// the code surface. The editor owns the centre pane; the overlay either goes
/// away or the editor is laid out clear of it (like the conflict workspace).
#[test]
fn editor_open_is_not_occluded_by_the_left_overlay_at_three_viewports() {
    let scratch = TempDir::new("layout-guard-editor-overlay");
    let store = Path::new(STORE);
    let script = write_script(
        &scratch,
        "open-editor.json",
        &json!([{
            "t": 0.1,
            "type": "tap",
            "key": "card-menu-open-claims"
        }])
        .to_string(),
    );
    let script_path = script.to_str().expect("utf-8 script path");
    let mut problems = Vec::new();
    for size in SIZES {
        let tree = gui_tree(
            &scratch,
            &format!("editor-overlay-{size}.json"),
            store,
            size,
            &[
                "--scene",
                "context",
                "--script",
                script_path,
            ],
        );
        let snap = TreeSnapshot::parse(&tree);
        let Some(header) = snap.element_by_key("editor-header") else {
            problems.push(format!("{size}: editor did not open from the context menu"));
            continue;
        };
        for key in ["editor-path", "editor-save", "editor-close", "code-editor"] {
            if snap.element_by_key(key).is_none() {
                problems.push(format!("{size}: open editor is missing {key:?}"));
            }
        }
        let overlay = snap
            .element_by_key("overlay-slot")
            .or_else(|| snap.element_by_key("history-overlay"));
        let Some(overlay) = overlay else {
            continue;
        };
        let overlaps = |a: &common::Rect, b: &common::Rect| {
            a.x < b.right() - 0.5
                && b.x < a.right() - 0.5
                && a.y < b.bottom() - 0.5
                && b.y < a.bottom() - 0.5
        };
        let mut covered = Vec::new();
        if overlaps(&header.rect, &overlay.rect) {
            covered.push(("editor-header", header.rect));
        }
        for key in ["editor-path", "editor-save", "editor-close", "code-editor"] {
            if let Some(element) = snap.element_by_key(key) {
                if overlaps(&element.rect, &overlay.rect) {
                    covered.push((key, element.rect));
                }
            }
        }
        if !covered.is_empty() {
            problems.push(format!(
                "{size}: overlay {:?} (key {:?}) covers open editor controls: {:?}",
                overlay.rect, overlay.key, covered
            ));
        }
    }
    assert!(
        problems.is_empty(),
        "editor covered by left overlay on {} viewport(s):\n  - {}",
        problems.len(),
        problems.join("\n  - ")
    );
}

/// Judge gap: dragging the right rail to its maximum width at 900x600 leaves
/// a 275px centre pane, but the overlay slot is still 300px wide. The centre
/// pane clips it, cutting the history close button and right-side branch
/// labels off. The overlay/close control must stay inside the canvas.
#[test]
fn right_rail_max_width_at_900_keeps_overlay_controls_inside_the_canvas() {
    let scratch = TempDir::new("layout-guard-rail-max");
    let store = Path::new(STORE);
    let script = write_script(
        &scratch,
        "rail-max.json",
        &json!([{
            "t": 0.1,
            "type": "drag",
            "key": "right-grip",
            "dx": -400.0,
            "dy": 0.0
        }])
        .to_string(),
    );
    let script_path = script.to_str().expect("utf-8 script path");
    let mut problems = Vec::new();
    for size in SIZES {
        let tree = gui_tree(
            &scratch,
            &format!("rail-max-{size}.json"),
            store,
            size,
            &[
                "--scene",
                "history",
                "--script",
                script_path,
            ],
        );
        let snap = TreeSnapshot::parse(&tree);
        let Some(canvas) = snap.element_by_key("graph-canvas") else {
            problems.push(format!("{size}: missing graph-canvas"));
            continue;
        };
        for key in ["overlay-slot", "history-overlay", "history-close"] {
            let Some(element) = snap.element_by_key(key) else {
                problems.push(format!("{size}: missing {key:?}"));
                continue;
            };
            if element.rect.right() > canvas.rect.right() + 0.5 {
                problems.push(format!(
                    "{size}: {key:?} {:?} extends past graph-canvas {:?} at max rail width \
                     (clipped by the centre pane)",
                    element.rect, canvas.rect
                ));
            }
        }
        if let (Some(close), Some(grip)) = (
            snap.element_by_key("history-close"),
            snap.element_by_key("right-grip"),
        ) {
            if close.rect.right() > grip.rect.x + 0.5 {
                problems.push(format!(
                    "{size}: history-close {:?} is clipped by the right rail/grip at x={}",
                    close.rect, grip.rect.x
                ));
            }
        }
    }
    assert!(
        problems.is_empty(),
        "{} right-rail max-width overlay clipping problem(s):\n  - {}",
        problems.len(),
        problems.join("\n  - ")
    );
}
