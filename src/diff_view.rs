//! Diff mode: the state one comparison's compute writes into, the one-line summary the tab
//! renders from `deccy`'s own graph diff, and the tab itself.
//!
//! The state machine is deliberately small: [`DiffState::new`] starts a comparison that is
//! already running, [`DiffState::accept`] applies a finished compute only for the newest
//! generation and [`render_diff_tab`] paints whatever the state currently holds. Nothing here
//! recomputes a fact `deccy::diff::diff` already reported; the summary reads its four counts.

use gpui::component::button::{Button, ButtonVariants as _};
use gpui::component::label::Label;
use gpui::component::scroll::ScrollableElement as _;
use gpui::component::Sizable as _;
use gpui::prelude::*;
use gpui::{div, px, Rgba};

use crate::diff_engine;
use crate::theme;
use crate::view::AppView;

/// One comparison's bookkeeping: what was asked, what came back and which generation owns it.
pub(crate) struct DiffState {
    pub request: diff_engine::DiffRequest,
    pub result: Option<std::rc::Rc<diff_engine::DiffResult>>,
    pub error: Option<String>,
    pub running: bool,
    pub generation: u64,
    pub overlay: bool,
}

impl DiffState {
    /// A comparison that has been asked for and is already computing: no answer, no refusal.
    pub(crate) fn new(request: diff_engine::DiffRequest) -> Self {
        Self {
            request,
            result: None,
            error: None,
            running: true,
            generation: 0,
            overlay: true,
        }
    }

    /// Apply a finished compute only when `generation` is the newest one; true when applied.
    pub(crate) fn accept(
        &mut self,
        generation: u64,
        outcome: Result<diff_engine::DiffResult, diff_engine::DiffError>,
    ) -> bool {
        if generation != self.generation {
            return false;
        }
        match outcome {
            Ok(result) => {
                self.result = Some(std::rc::Rc::new(result));
                self.error = None;
            }
            Err(error) => {
                self.error = Some(error.to_string());
                self.result = None;
            }
        }
        self.running = false;
        true
    }
}

/// `+2 added · −1 removed · ~3 changed · 9 unchanged` from deccy's own GraphDiff counts.
pub(crate) fn counts_line(graph: &deccy::diff::GraphDiff) -> String {
    format!(
        "+{} added · −{} removed · ~{} changed · {} unchanged",
        graph.added.len(),
        graph.removed.len(),
        graph.changed.len(),
        graph.unchanged
    )
}

/// The tab's one status line: a refusal wins, then a pending compute, then deccy's counts.
fn status_line(diff: Option<&DiffState>) -> (String, Rgba) {
    let Some(diff) = diff else {
        return ("diff mode is off".to_string(), *theme::MUTED);
    };
    if let Some(error) = diff.error.as_ref() {
        return (error.clone(), *theme::DANGER);
    }
    if diff.running {
        return ("computing diff…".to_string(), *theme::MUTED);
    }
    match diff.result.as_ref() {
        Some(result) => (counts_line(&result.graph), *theme::TEXT),
        None => ("no comparison yet".to_string(), *theme::MUTED),
    }
}

/// `from <side>` / `to <side>` for the two sides the live request names.
fn side_labels(diff: Option<&DiffState>) -> (String, String) {
    let Some(diff) = diff else {
        return ("from".to_string(), "to".to_string());
    };
    (
        format!("from {}", diff.request.from.label()),
        format!("to {}", diff.request.to.label()),
    )
}

pub(crate) fn render_diff_tab(
    view: &mut AppView,
    cx: &mut gpui::Context<AppView>,
) -> gpui::AnyElement {
    let overlay = view.diff.as_ref().is_some_and(|diff| diff.overlay);
    let background = if overlay {
        *theme::RAISED
    } else {
        *theme::PANEL
    };
    let (from, to) = side_labels(view.diff.as_ref());
    let (status, status_color) = status_line(view.diff.as_ref());

    let header = div()
        .flex()
        .items_center()
        .gap_2()
        .child(
            Button::new("diff-refresh")
                .label("refresh")
                .tooltip("Recompute the comparison")
                .ghost()
                .outline()
                .small()
                .on_click(cx.listener(|view, _, _, cx| view.refresh_diff(cx))),
        )
        .child(
            Button::new("diff-close")
                .label("close")
                .tooltip("Leave diff mode")
                .ghost()
                .outline()
                .small()
                .on_click(cx.listener(|view, _, _, cx| view.close_diff(cx))),
        );

    let sides = div()
        .flex()
        .items_center()
        .gap_2()
        .child(
            Label::new(from)
                .id("diff-side-from")
                .text_size(px(theme::TEXT_SMALL))
                .text_color(*theme::MUTED),
        )
        .child(
            Label::new(to)
                .id("diff-side-to")
                .text_size(px(theme::TEXT_SMALL))
                .text_color(*theme::MUTED),
        );

    // The widget renames the source id to (id, "content") and keys its scroll state on its
    // own id, so the public id has to be re-applied after the wrapper exists.
    let body = div()
        .id("diff-scroll")
        .flex_1()
        .min_h(px(0.))
        .overflow_y_scrollbar()
        .id("diff-scroll")
        .flex()
        .flex_col()
        .gap_2()
        .child(
            Label::new(status)
                .id("diff-status")
                .text_size(px(theme::TEXT_SMALL))
                .text_color(status_color),
        );

    div()
        .flex_1()
        .min_h(px(0.))
        .flex()
        .flex_col()
        .gap_2()
        .pt_2()
        .bg(background)
        .child(header)
        .child(sides)
        .child(body)
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::ffi::OsString;
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    use deccy::record::{Kind, Record};
    use deccy::store::{self, Node};
    use deccy::verbs::diff::{load_root, Side};

    // Targeted imports: `use super::*` would also import gpui's `test` attribute macro,
    // shadowing the built-in `#[test]` in this binary crate.
    use super::{counts_line, DiffState};
    use crate::diff_engine::{self, from_snapshots, DiffError, DiffRequest, DiffResult, DiffSide};
    use crate::panels::DetailTab;
    use crate::view::AppView;

    static NEXT_STORE: AtomicUsize = AtomicUsize::new(0);

    /// deccy ids are 32 reverse-hex characters (`k..z`), never 0-9a-f.
    fn id(letter: char) -> String {
        letter.to_string().repeat(32)
    }

    /// The `PATH` every oracle question is asked with; an unset one is an empty search path.
    fn path_var() -> OsString {
        std::env::var_os("PATH").unwrap_or_default()
    }

    /// A fresh store root under the process temp dir, removed on drop.
    struct Store {
        root: PathBuf,
    }

    impl Store {
        fn new(name: &str) -> Store {
            let unique = format!(
                "deccy-gui-diff-view-{name}-{}-{}-{}",
                std::process::id(),
                NEXT_STORE.fetch_add(1, Ordering::Relaxed),
                SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map_or(0, |elapsed| elapsed.as_nanos())
            );
            let root = std::env::temp_dir().join(unique);
            if root.exists() {
                fs::remove_dir_all(&root).expect("remove stale temp store");
            }
            fs::create_dir_all(&root).expect("create temp root");
            store::init(&root).expect("init the deccy store layout");
            Store { root }
        }

        fn path(&self) -> &Path {
            &self.root
        }

        fn write(&self, node: &Node) {
            store::write_node(&self.root, node).expect("write node");
        }
    }

    impl Drop for Store {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    /// A minimal decision record: no claims, no prose, so only the title can differ.
    fn decision(id: &str, title: &str) -> Node {
        let record = Record::new(
            BTreeMap::new(),
            id,
            Kind::Decision,
            "text",
            None,
            title,
            Vec::new(),
            Vec::new(),
        )
        .expect("valid decision record");
        Node {
            record,
            rationale: None,
        }
    }

    /// Load one side of a fixture store through `deccy`'s own loader.
    fn snapshot(root: &Path, side: Side) -> deccy::diff::Snapshot {
        load_root(side, root)
            .unwrap_or_else(|error| panic!("load {} as a snapshot: {error}", root.display()))
    }

    /// Two stores whose `deccy` graph diff holds 2 added, 1 removed, 3 changed and 9 unchanged
    /// ids — the four counts the summary line reads.
    fn counts_fixture(name: &str) -> (Store, Store, DiffResult) {
        let before = Store::new(&format!("{name}-from"));
        let after = Store::new(&format!("{name}-to"));
        for letter in "klmnopqrs".chars() {
            before.write(&decision(&id(letter), "Stays put"));
            after.write(&decision(&id(letter), "Stays put"));
        }
        for letter in "tuv".chars() {
            before.write(&decision(&id(letter), "Before"));
            after.write(&decision(&id(letter), "After"));
        }
        before.write(&decision(&id('w'), "Goes away"));
        for letter in "xy".chars() {
            after.write(&decision(&id(letter), "Brand new"));
        }
        let from = snapshot(before.path(), Side::From);
        let to = snapshot(after.path(), Side::To);
        let result = from_snapshots(DiffSide::WorkingTree, DiffSide::WorkingTree, &from, &to);
        (before, after, result)
    }

    /// The self-comparison request diff mode opens with.
    fn self_request() -> DiffRequest {
        DiffRequest {
            from: DiffSide::WorkingTree,
            to: DiffSide::WorkingTree,
        }
    }

    // -----------------------------------------------------------------------------------------
    // Pure state and summary.

    #[test]
    fn diff_state_new_starts_running_with_no_result_and_an_overlay() {
        let state = DiffState::new(self_request());
        assert_eq!(
            state.request,
            self_request(),
            "the request is kept verbatim"
        );
        assert!(state.result.is_none(), "a new state holds no result");
        assert!(state.error.is_none(), "a new state holds no error");
        assert!(state.running, "a new state is computing");
        assert_eq!(state.generation, 0, "the first generation is 0");
        assert!(state.overlay, "a new state starts with the overlay on");
    }

    #[test]
    fn accept_applies_an_ok_outcome_for_the_newest_generation() {
        let (_before, _after, result) = counts_fixture("accept-ok");
        let mut state = DiffState::new(self_request());

        assert!(
            state.accept(0, Ok(result.clone())),
            "the newest generation must be applied"
        );
        assert_eq!(
            state.result.as_deref(),
            Some(&result),
            "an applied Ok must store the result"
        );
        assert_eq!(state.error, None, "an applied Ok must clear the error");
        assert!(!state.running, "an applied Ok must finish the compute");
        assert_eq!(state.generation, 0, "the generation is the caller's");
    }

    #[test]
    fn accept_applies_an_err_outcome_for_the_newest_generation() {
        let mut state = DiffState::new(self_request());
        let text = DiffError::NoRepository.to_string();

        assert!(
            state.accept(0, Err(DiffError::NoRepository)),
            "the newest generation must be applied"
        );
        assert_eq!(state.result, None, "an applied Err must drop the result");
        assert_eq!(
            state.error.as_deref(),
            Some(text.as_str()),
            "an applied Err must keep the error's own rendering"
        );
        assert!(!state.running, "an applied Err must finish the compute");
    }

    #[test]
    fn accept_ignores_a_stale_generation_and_leaves_every_field_untouched() {
        let (_before, _after, result) = counts_fixture("accept-stale");
        let mut state = DiffState::new(self_request());
        // A newer compute is already in flight.
        state.generation = 7;

        assert!(
            !state.accept(6, Ok(result.clone())),
            "a stale generation must not be applied"
        );
        assert_eq!(state.result, None, "a stale Ok must not store a result");
        assert_eq!(state.error, None, "a stale Ok must not touch the error");
        assert!(state.running, "a stale Ok must leave the compute running");

        assert!(
            !state.accept(6, Err(DiffError::NoRepository)),
            "a stale generation must not be applied"
        );
        assert_eq!(state.result, None, "a stale Err must not touch the result");
        assert_eq!(state.error, None, "a stale Err must not set an error");
        assert!(state.running, "a stale Err must leave the compute running");
        assert_eq!(state.generation, 7, "the newest generation is unchanged");
    }

    #[test]
    fn counts_line_reads_deccys_own_graph_diff_counts() {
        let (_before, _after, result) = counts_fixture("counts");

        assert_eq!(result.graph.added.len(), 2, "fixture: two added ids");
        assert_eq!(result.graph.removed.len(), 1, "fixture: one removed id");
        assert_eq!(result.graph.changed.len(), 3, "fixture: three changed ids");
        assert_eq!(result.graph.unchanged, 9, "fixture: nine unchanged ids");

        assert_eq!(
            counts_line(&result.graph),
            "+2 added · −1 removed · ~3 changed · 9 unchanged"
        );
    }

    // -----------------------------------------------------------------------------------------
    // Headless mount helpers (the `stage5_mount!` / `stage2_window!` idiom).

    fn diff_init(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            gpui::init(cx);
            gpui::component::init(cx);
            crate::theme::install(cx);
        });
    }

    /// `add_window_view` borrows the test context, so mount inline in each test and
    /// shadow the existing `cx` binding with the returned visual context.
    macro_rules! diff_mount {
        ($cx:expr, $root:expr) => {{
            use gpui::AppContext as _;
            use std::cell::RefCell;
            use std::rc::Rc;
            let root = $root;
            let captured = Rc::new(RefCell::new(None));
            let capture = captured.clone();
            let (_, cx) = $cx.add_window_view(move |window, app| {
                let view = app.new(|cx| AppView::new(root.clone(), None, window, cx));
                *capture.borrow_mut() = Some(view.clone());
                gpui::component::Root::new(view, window, app)
            });
            let view = captured.borrow().clone().expect("capture AppView");
            (view, cx)
        }};
    }

    fn diff_paint(cx: &mut gpui::VisualTestContext) {
        for _ in 0..3 {
            cx.update(|window, cx| {
                window.draw(cx).clear(cx);
            });
        }
    }

    fn diff_paths(cx: &mut gpui::VisualTestContext) -> Vec<String> {
        use gpui::test::TestQueryExt as _;
        cx.update(|window, _| {
            window
                .elements()
                .iter()
                .map(|element| format!("{:?}", element.path()))
                .collect()
        })
    }

    /// Every string the last frame painted or exposed: the text text components record, plus
    /// the accessible label/value/description of every observed element.
    fn diff_painted_texts(cx: &mut gpui::VisualTestContext) -> Vec<String> {
        use gpui::test::TestQueryExt as _;
        cx.update(|window, _| {
            let mut strings: Vec<String> = gpui::base::test_support::texts(window)
                .into_iter()
                .map(|text| text.text().to_string())
                .collect();
            for element in window.elements() {
                strings.extend(element.label().map(str::to_string));
                strings.extend(element.value().map(str::to_string));
                strings.extend(element.description().map(str::to_string));
            }
            strings
        })
    }

    /// A one-node store with no repository: a working tree compares with itself.
    fn self_store(name: &str) -> Store {
        let store = Store::new(name);
        store.write(&decision(&id('k'), "Only node"));
        store
    }

    // -----------------------------------------------------------------------------------------
    // Headless behaviour.

    #[gpui::test]
    fn pressing_d_enters_diff_mode_and_pressing_it_again_leaves(cx: &mut gpui::TestAppContext) {
        use gpui::test::TestWindowExt as _;
        diff_init(cx);
        let store = self_store("toggle-key");
        let (view, mut cx) = diff_mount!(cx, store.path().to_path_buf());
        diff_paint(&mut cx);

        cx.update(|window, cx| window.press("d", cx));
        let on = cx.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                (view.diff.is_some(), view.detail_tab)
            })
        });
        assert!(on.0, "d must enter diff mode");
        assert_eq!(on.1, DetailTab::Diff, "d must select the Diff tab");

        cx.run_until_parked();
        let computed = cx.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                let diff = view.diff.as_ref().expect("diff mode stays on");
                (
                    diff.result.is_some(),
                    diff.running,
                    diff.error.clone(),
                    diff.result.as_ref().map(|result| result.graph.unchanged),
                )
            })
        });
        assert!(computed.0, "the self diff must be present once parked");
        assert!(!computed.1, "the compute must have finished");
        assert_eq!(computed.2, None, "a working tree must not refuse itself");
        assert_eq!(computed.3, Some(1), "the one fixture node is unchanged");

        cx.update(|window, cx| window.press("d", cx));
        let off = cx.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                (view.diff.is_some(), view.detail_tab)
            })
        });
        assert!(!off.0, "d again must leave diff mode");
        assert_eq!(
            off.1,
            DetailTab::Details,
            "leaving diff mode returns to Details"
        );
    }

    #[gpui::test]
    fn toggle_diff_starts_a_compute_and_close_diff_drops_the_state(cx: &mut gpui::TestAppContext) {
        diff_init(cx);
        let store = self_store("toggle-fn");
        let (view, mut cx) = diff_mount!(cx, store.path().to_path_buf());
        diff_paint(&mut cx);

        view.update(cx, |view, cx| view.toggle_diff(cx));
        let started = cx.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                let diff = view
                    .diff
                    .as_ref()
                    .expect("toggle_diff must enter diff mode");
                (
                    diff.running,
                    diff.request.clone(),
                    view.detail_tab,
                    view.diff_task.is_some(),
                )
            })
        });
        assert!(started.0, "toggle_diff must start a compute");
        assert_eq!(
            started.1,
            self_request(),
            "diff mode opens on a working-tree self comparison"
        );
        assert_eq!(
            started.2,
            DetailTab::Diff,
            "toggle_diff must select the Diff tab"
        );
        assert!(started.3, "toggle_diff must hold the compute task");

        cx.run_until_parked();
        let settled = cx.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                let diff = view.diff.as_ref().expect("diff mode stays on");
                (diff.result.is_some(), diff.running, diff.error.clone())
            })
        });
        assert!(settled.0, "the self diff must be present once parked");
        assert!(!settled.1, "the compute must have finished");
        assert_eq!(settled.2, None, "a working tree must not refuse itself");

        view.update(cx, |view, cx| view.close_diff(cx));
        let closed = cx.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                (
                    view.diff.is_some(),
                    view.diff_task.is_some(),
                    view.detail_tab,
                )
            })
        });
        assert!(!closed.0, "close_diff must drop the diff state");
        assert!(!closed.1, "close_diff must drop the compute task");
        assert_eq!(
            closed.2,
            DetailTab::Details,
            "close_diff must return to Details"
        );
    }

    #[gpui::test]
    fn refresh_diff_bumps_the_generation_and_restarts_the_compute(cx: &mut gpui::TestAppContext) {
        diff_init(cx);
        let store = self_store("refresh");
        let (view, mut cx) = diff_mount!(cx, store.path().to_path_buf());
        diff_paint(&mut cx);

        view.update(cx, |view, cx| view.toggle_diff(cx));
        cx.run_until_parked();
        let before = cx.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                view.diff.as_ref().map(|diff| diff.generation)
            })
        });
        let before = before.expect("diff mode stays on");

        // A refusal from an earlier run must be cleared by a refresh.
        view.update(cx, |view, cx| {
            if let Some(diff) = view.diff.as_mut() {
                diff.error = Some("stale refusal".to_string());
            }
            view.refresh_diff(cx);
        });
        let restarted = cx.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                let diff = view.diff.as_ref().expect("diff mode stays on");
                (diff.generation, diff.running, diff.error.clone())
            })
        });
        assert_eq!(
            restarted.0,
            before + 1,
            "refresh_diff must bump the generation"
        );
        assert!(restarted.1, "refresh_diff must mark the compute running");
        assert_eq!(restarted.2, None, "refresh_diff must clear the error");

        cx.run_until_parked();
        let settled = cx.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                let diff = view.diff.as_ref().expect("diff mode stays on");
                (diff.result.is_some(), diff.running)
            })
        });
        assert!(settled.0, "the refreshed compute must answer");
        assert!(!settled.1, "the refreshed compute must have finished");
    }

    #[gpui::test]
    fn diff_mode_paints_a_third_rail_tab(cx: &mut gpui::TestAppContext) {
        diff_init(cx);
        let store = self_store("rail-tab");
        let (view, mut cx) = diff_mount!(cx, store.path().to_path_buf());

        view.update(cx, |view, cx| {
            view.diff = Some(DiffState {
                request: self_request(),
                result: None,
                error: None,
                running: true,
                generation: 0,
                overlay: true,
            });
            cx.notify();
        });
        diff_paint(&mut cx);

        let paths = diff_paths(&mut cx);
        assert!(
            paths.iter().any(|path| path.contains("Name(\"tab-diff\")")),
            "diff mode must paint the rail's third tab; the marker div must carry its id and be \
             registered with `.test_support()` (a no-op outside test builds) so the painted tree \
             can see it: {paths:?}"
        );
    }

    #[gpui::test]
    fn the_diff_tab_paints_its_scroll_owner_with_counts_and_refusals(
        cx: &mut gpui::TestAppContext,
    ) {
        diff_init(cx);
        let (_before, _after, result) = counts_fixture("tab-body");
        let store = self_store("tab-body-store");
        let (view, mut cx) = diff_mount!(cx, store.path().to_path_buf());

        view.update(cx, |view, cx| {
            view.diff = Some(DiffState {
                request: self_request(),
                result: Some(std::rc::Rc::new(result.clone())),
                error: None,
                running: false,
                generation: 0,
                overlay: true,
            });
            view.detail_tab = DetailTab::Diff;
            cx.notify();
        });
        diff_paint(&mut cx);

        let paths = diff_paths(&mut cx);
        assert!(
            paths
                .iter()
                .any(|path| path.contains("Name(\"diff-scroll\")")),
            "the Diff tab must paint its diff-scroll id: {paths:?}"
        );
        assert!(
            cx.debug_bounds("scrollbar-overlay").is_some(),
            "the Diff tab must own the component's themed scroll container"
        );

        let texts = diff_painted_texts(&mut cx);
        for needle in [
            "+2 added · −1 removed · ~3 changed · 9 unchanged",
            "from working tree",
            "to working tree",
        ] {
            assert!(
                texts.iter().any(|text| text.contains(needle)),
                "the Diff tab must paint {needle:?}: {texts:?}"
            );
        }

        // A refusal replaces the summary with deccy's own text.
        let stray = Store::new("tab-body-stray");
        stray.write(&decision(&id('k'), "Only node"));
        fs::write(
            stray.path().join(".deccy/nodes/stray.txt"),
            b"not a node record\n",
        )
        .expect("write the stray file");
        let refusal = match diff_engine::compute(stray.path(), &path_var(), &self_request()) {
            Ok(_) => panic!("a stray file in .deccy/nodes must not compute"),
            Err(error) => error.to_string(),
        };
        assert!(
            refusal.contains("stray.txt"),
            "the refusal fixture must name the stray file: {refusal:?}"
        );

        view.update(cx, |view, cx| {
            if let Some(diff) = view.diff.as_mut() {
                diff.result = None;
                diff.error = Some(refusal.clone());
            }
            cx.notify();
        });
        diff_paint(&mut cx);

        let texts = diff_painted_texts(&mut cx);
        assert!(
            texts.iter().any(|text| text.contains("stray.txt")),
            "an error must paint the refusal's own text: {texts:?}"
        );
        assert!(
            !texts
                .iter()
                .any(|text| text.contains("+2 added · −1 removed")),
            "an error must replace the counts line: {texts:?}"
        );
    }

    #[gpui::test]
    fn an_applied_diff_error_opens_the_drawer_and_logs_a_diff_run(cx: &mut gpui::TestAppContext) {
        diff_init(cx);
        let store = self_store("apply-error");
        let (view, mut cx) = diff_mount!(cx, store.path().to_path_buf());
        diff_paint(&mut cx);

        let text = DiffError::NoRepository.to_string();
        view.update(cx, |view, cx| {
            view.diff = Some(DiffState {
                request: self_request(),
                result: None,
                error: None,
                running: true,
                generation: 3,
                overlay: true,
            });
            view.notice = None;
            view.runs.clear();
            view.drawer_open = false;
            view.apply_diff(3, Err(DiffError::NoRepository), cx);
        });

        let applied = cx.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                (
                    view.notice.clone(),
                    view.runs.last().map(|run| {
                        (
                            run.label.clone(),
                            run.argv.clone(),
                            run.exit,
                            run.stdout.clone(),
                            run.stderr.clone(),
                        )
                    }),
                    view.runs.len(),
                    view.drawer_open,
                    view.diff
                        .as_ref()
                        .map(|diff| (diff.error.clone(), diff.running)),
                )
            })
        });
        assert_eq!(
            applied.0.as_deref(),
            Some(text.as_str()),
            "the notice names the refusal"
        );
        assert_eq!(applied.2, 1, "exactly one run is logged");
        let run = applied.1.expect("an applied error must log a run");
        assert_eq!(run.0, "diff", "the run is labelled diff");
        assert!(run.1.is_empty(), "the run carries no argv");
        assert_eq!(run.2, None, "the run has no exit code");
        assert_eq!(run.3, "", "the run carries no stdout");
        assert_eq!(run.4, text, "the run's stderr is the refusal");
        assert!(applied.3, "an applied error must open the drawer");
        let state = applied.4.expect("diff mode stays on");
        assert_eq!(state.0.as_deref(), Some(text.as_str()), "the error is kept");
        assert!(!state.1, "the compute has finished");
    }

    #[gpui::test]
    fn a_stale_diff_error_writes_nothing_at_all(cx: &mut gpui::TestAppContext) {
        diff_init(cx);
        let store = self_store("apply-stale");
        let (view, mut cx) = diff_mount!(cx, store.path().to_path_buf());
        diff_paint(&mut cx);

        view.update(cx, |view, cx| {
            view.diff = Some(DiffState {
                request: self_request(),
                result: None,
                error: None,
                running: true,
                generation: 7,
                overlay: true,
            });
            view.notice = None;
            view.runs.clear();
            view.drawer_open = false;
            view.apply_diff(6, Err(DiffError::NoRepository), cx);
        });

        let stale = cx.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                (
                    view.notice.clone(),
                    view.runs.len(),
                    view.drawer_open,
                    view.diff
                        .as_ref()
                        .map(|diff| (diff.error.clone(), diff.running, diff.generation)),
                )
            })
        });
        assert_eq!(stale.0, None, "a stale error must not set a notice");
        assert_eq!(stale.1, 0, "a stale error must not log a run");
        assert!(!stale.2, "a stale error must not open the drawer");
        let state = stale.3.expect("diff mode stays on");
        assert_eq!(state.0, None, "a stale error must not reach the state");
        assert!(state.1, "a stale error must leave the compute running");
        assert_eq!(state.2, 7, "the newest generation is unchanged");
    }

    #[gpui::test]
    fn the_toolbar_diff_toggle_press_toggles_diff_mode(cx: &mut gpui::TestAppContext) {
        use gpui::test::TestWindowExt as _;
        diff_init(cx);
        let store = self_store("toolbar");
        let (view, mut cx) = diff_mount!(cx, store.path().to_path_buf());
        diff_paint(&mut cx);

        cx.update(|window, cx| window.click("diff-toggle", cx));
        let on = cx.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                (view.diff.is_some(), view.detail_tab)
            })
        });
        assert!(on.0, "pressing diff-toggle must enter diff mode");
        assert_eq!(
            on.1,
            DetailTab::Diff,
            "pressing diff-toggle must select the Diff tab"
        );

        cx.run_until_parked();
        cx.update(|window, cx| window.click("diff-toggle", cx));
        let off = cx.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                (view.diff.is_some(), view.detail_tab)
            })
        });
        assert!(!off.0, "pressing diff-toggle again must leave diff mode");
        assert_eq!(
            off.1,
            DetailTab::Details,
            "leaving diff mode returns to Details"
        );
    }

    #[gpui::test]
    fn a_store_reload_while_diff_mode_is_on_recomputes(cx: &mut gpui::TestAppContext) {
        diff_init(cx);
        let store = self_store("reload");
        let (view, mut cx) = diff_mount!(cx, store.path().to_path_buf());
        diff_paint(&mut cx);

        view.update(cx, |view, cx| view.toggle_diff(cx));
        cx.run_until_parked();
        let unchanged = |cx: &mut gpui::VisualTestContext| {
            cx.update(|_, app| {
                view.read_with(app, |view: &AppView, _| {
                    view.diff
                        .as_ref()
                        .and_then(|diff| diff.result.as_ref())
                        .map(|result| result.graph.unchanged)
                })
            })
        };
        let before = unchanged(&mut cx).expect("the first self diff must be present");
        assert_eq!(before, 1, "the fixture starts with one node on both sides");

        store.write(&decision(&id('m'), "Second"));
        view.update(cx, |view, cx| view.reload(cx));
        cx.run_until_parked();

        let after = unchanged(&mut cx).expect("the recomputed diff must be present");
        assert!(
            after > before,
            "a store reload must recompute a live diff: {before} -> {after}"
        );
    }

    // -----------------------------------------------------------------------------------------
    // Source gates (house style): production source only, `//` comments stripped.

    /// Production source only: cut at the test module and drop `//` comments so guards
    /// assert code tokens rather than prose.
    fn production_source(name: &str) -> String {
        let source = fs::read_to_string(format!("{}/src/{name}", env!("CARGO_MANIFEST_DIR")))
            .unwrap_or_else(|error| panic!("read src/{name}: {error}"));
        let cut = source
            .find("\n#[cfg(test)]\nmod tests {")
            .unwrap_or_else(|| panic!("src/{name} must have a test-module marker"));
        source[..cut]
            .lines()
            .map(|line| line.split("//").next().unwrap_or(""))
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn function_source<'a>(source: &'a str, signature: &str) -> &'a str {
        let start = source
            .find(signature)
            .unwrap_or_else(|| panic!("missing {signature}"));
        let rest = &source[start..];
        let end = [
            "\nfn ",
            "\npub fn ",
            "\npub(crate) fn ",
            "\n    fn ",
            "\n    pub fn ",
            "\n    pub(crate) fn ",
        ]
        .iter()
        .filter_map(|marker| rest.find(marker))
        .min()
        .unwrap_or(rest.len());
        &rest[..end]
    }

    /// The balanced `..)` call starting at `start`.
    fn call_source<'a>(source: &'a str, start: usize) -> &'a str {
        let mut depth = 0i32;
        for (offset, ch) in source[start..].char_indices() {
            match ch {
                '(' => depth += 1,
                ')' => {
                    depth -= 1;
                    if depth == 0 {
                        return &source[start..start + offset + 1];
                    }
                }
                _ => {}
            }
        }
        &source[start..]
    }

    /// Every builder chain that starts at a `Button::new(` and ends at the next button or child.
    fn button_segments(production: &str) -> Vec<&str> {
        let mut segments = Vec::new();
        let mut rest = production;
        while let Some(at) = rest.find("Button::new(") {
            let after = at + "Button::new(".len();
            let end = rest[after..]
                .find("Button::new(")
                .into_iter()
                .chain(rest[after..].find(".child("))
                .map(|offset| after + offset)
                .min()
                .unwrap_or(rest.len());
            segments.push(&rest[at..end]);
            rest = &rest[end..];
        }
        segments
    }

    /// Every tooltip builder in a chain, in source order.
    fn tooltip_calls(button: &str) -> Vec<&str> {
        let mut found = Vec::new();
        for marker in [".tooltip_with_action(", ".tooltip("] {
            let mut rest = button;
            while let Some(at) = rest.find(marker) {
                let call = call_source(rest, at);
                found.push((at, call));
                rest = &rest[at + call.len()..];
            }
        }
        found.sort_by_key(|(at, _)| *at);
        found.into_iter().map(|(_, call)| call).collect()
    }

    #[test]
    fn the_right_rail_declares_a_third_diff_tab_and_maps_three_indices() {
        let panels = production_source("panels.rs");
        let rail = function_source(&panels, "fn render_right_rail(");

        assert!(
            rail.contains("\"tab-diff\""),
            "the right rail must declare a tab-diff marker: {rail:?}"
        );
        assert!(
            rail.contains(".label(\"Diff\")"),
            "the third rail tab must be labelled Diff: {rail:?}"
        );
        assert_eq!(
            rail.matches("Tab::new()").count(),
            3,
            "the right rail must declare exactly three tabs: {rail:?}"
        );
        assert!(
            rail.contains("view.detail_tab = if *index == 0"),
            "the rail must keep its index mapping: {rail:?}"
        );
        assert!(
            rail.contains("DetailTab::Diff"),
            "the rail's mapping and body must reach DetailTab::Diff: {rail:?}"
        );
        assert!(
            rail.contains("diff_view::render_diff_tab"),
            "the Diff body must render the diff tab: {rail:?}"
        );
    }

    #[test]
    fn the_toolbar_mounts_the_diff_toggle_before_the_filters_menu() {
        let panels = production_source("panels.rs");
        let toolbar = function_source(&panels, "fn render_toolbar(");

        let toggle_at = toolbar
            .find("Button::new(\"diff-toggle\")")
            .unwrap_or_else(|| panic!("render_toolbar must render the diff toggle: {toolbar:?}"));
        let filters_at = toolbar
            .find("render_filters_menu(view, cx)")
            .unwrap_or_else(|| panic!("render_toolbar must mount the filters menu: {toolbar:?}"));
        assert!(
            toggle_at < filters_at,
            "the diff toggle must sit before the filters menu in the actions row: \
             toggle at {toggle_at}, filters at {filters_at}"
        );

        let rest = &toolbar[toggle_at..];
        let end = rest["Button::new(".len()..]
            .find("Button::new(")
            .into_iter()
            .chain(rest["Button::new(".len()..].find(".child("))
            .map(|offset| "Button::new(".len() + offset)
            .min()
            .unwrap_or(rest.len());
        let button = &rest[..end];
        let compact: String = button.chars().filter(|ch| !ch.is_whitespace()).collect();
        for needle in [
            ".label(\"diff\")",
            ".ghost()",
            ".outline()",
            ".small()",
            ".selected(view.diff.is_some())",
        ] {
            assert!(
                compact.contains(needle),
                "the diff toggle must keep {needle:?}: {button:?}"
            );
        }
        let tooltips = tooltip_calls(button);
        assert_eq!(
            tooltips.len(),
            1,
            "the diff toggle must carry exactly one tooltip: {button:?}"
        );
        let words: Vec<&str> = tooltips[0]
            .split(|ch: char| !ch.is_ascii_alphanumeric())
            .collect();
        assert!(
            words.contains(&"d"),
            "the diff toggle tooltip must name the d key: {:?}",
            tooltips[0]
        );
    }

    #[test]
    fn on_key_routes_the_toggle_diff_intent_to_toggle_diff() {
        let view = production_source("view.rs");
        let on_key = function_source(&view, "fn on_key(");
        assert!(
            on_key.contains("Intent::ToggleDiff => self.toggle_diff(cx)"),
            "on_key must have a ToggleDiff arm that delegates to toggle_diff: {on_key:?}"
        );
    }

    #[test]
    fn apply_load_recomputes_a_live_diff() {
        let view = production_source("view.rs");
        let apply = function_source(&view, "fn apply_load(");
        assert!(
            apply.contains("refresh_diff"),
            "a successful reload must recompute a live diff: {apply:?}"
        );
    }

    #[test]
    fn the_feedback_bar_reports_a_running_diff_between_running_and_the_missing_binary() {
        let view = production_source("view.rs");
        let render = function_source(&view, "fn render(");

        let running_at = render
            .find("&self.running")
            .unwrap_or_else(|| panic!("the feedback bar must keep its running branch: {render:?}"));
        let binary_at = render
            .find("self.deccy_bin.is_none()")
            .unwrap_or_else(|| panic!("the feedback bar must keep its binary note: {render:?}"));
        let diff_at = render
            .find("\"computing diff\"")
            .unwrap_or_else(|| panic!("the feedback bar must report a running diff: {render:?}"));
        assert!(
            running_at < diff_at && diff_at < binary_at,
            "a running diff must rank below running and above the missing-binary note: \
             running at {running_at}, diff at {diff_at}, binary at {binary_at}"
        );

        // The guard, not the message, must read the diff state's own `running` flag: the
        // branch's condition is the source between its `if` and the body brace that opens
        // before the message. A branch that only mentions `diff`/`running` in a binding or a
        // string is not a gate on the state at all.
        let body_at = render[..diff_at]
            .rfind('{')
            .unwrap_or_else(|| panic!("the message must sit inside a branch body: {render:?}"));
        let head = &render[..body_at];
        let if_at = head
            .rfind("if ")
            .unwrap_or_else(|| panic!("the message must sit in a guarded branch: {head:?}"));
        let condition: String = head[if_at + "if ".len()..]
            .chars()
            .filter(|ch| !ch.is_whitespace())
            .collect();
        assert!(
            condition.contains("self.diff") && condition.contains(".running"),
            "the branch's condition must read the diff state's running flag, not merely name it: \
             condition {condition:?} in {head:?}"
        );

        let branch = &render[if_at..binary_at];
        assert!(
            branch.contains("theme::WARN"),
            "a running diff must be reported in theme::WARN: {branch:?}"
        );
        assert!(
            branch.contains("\"computing diff\""),
            "the branch's message must be exactly `computing diff`: {branch:?}"
        );
        assert_eq!(
            branch.matches('"').count(),
            2,
            "the branch must carry no other string literal, so the message stays exactly \
             `computing diff`: {branch:?}"
        );
    }

    #[test]
    fn every_diff_view_button_carries_exactly_one_tooltip() {
        let production = production_source("diff_view.rs");
        for id in ["diff-refresh", "diff-close"] {
            assert!(
                production.contains(&format!("Button::new(\"{id}\")")),
                "the diff tab header must render Button::new({id:?}): {production:?}"
            );
        }

        let buttons = button_segments(&production);
        assert!(
            !buttons.is_empty(),
            "the sweep must see the diff tab's buttons: {production:?}"
        );
        for button in buttons {
            let tooltips = tooltip_calls(button);
            assert_eq!(
                tooltips.len(),
                1,
                "every diff button must carry exactly one tooltip builder: {button:?}"
            );
            let call = tooltips[0];
            let open = call.find('(').expect("tooltip argument list");
            let argument = call[open + 1..call.len() - 1].trim();
            assert!(
                argument.starts_with('"') && argument.len() > 2,
                "the tooltip must be a non-empty string: {call:?}"
            );
        }
    }

    #[test]
    fn diff_view_button_labels_never_spell_a_shortcut() {
        let production = production_source("diff_view.rs");
        for (id, label) in [("diff-refresh", "refresh"), ("diff-close", "close")] {
            let needle = format!("Button::new(\"{id}\")");
            let at = production.find(&needle).unwrap_or_else(|| {
                panic!("the diff tab header must render {needle}: {production:?}")
            });
            let rest = &production[at..];
            let end = rest[needle.len()..]
                .find("Button::new(")
                .into_iter()
                .chain(rest[needle.len()..].find(".child("))
                .map(|offset| needle.len() + offset)
                .min()
                .unwrap_or(rest.len());
            let button = &rest[..end];
            assert!(
                button.contains(&format!(".label(\"{label}\")")),
                "{id} must keep its visible label {label:?}: {button:?}"
            );
        }

        for button in button_segments(&production) {
            let at = button
                .find(".label(")
                .unwrap_or_else(|| panic!("every diff button needs a visible label: {button:?}"));
            let label = call_source(button, at).to_lowercase();
            for shortcut in ["⌘", "⌥", "cmd-", "esc", "(r)", "(c)", "(,)"] {
                assert!(
                    !label.contains(shortcut),
                    "a diff button label must not spell the shortcut {shortcut:?}: {label:?}"
                );
            }
        }
    }

    #[test]
    fn the_diff_scroll_owner_uses_the_component_scrollbar_and_reapplies_its_id() {
        let production = production_source("diff_view.rs");
        assert!(
            production.contains(".id(\"diff-scroll\")"),
            "the diff tab must own a diff-scroll id: {production:?}"
        );
        assert_eq!(
            production.matches(".overflow_y_scrollbar(").count(),
            1,
            "the diff tab must own exactly one component scroll container: {production:?}"
        );
        assert!(
            !production.contains(".overflow_y_scroll("),
            "the diff tab must not use the bare gpui overflow: {production:?}"
        );

        let compact: String = production
            .chars()
            .filter(|ch| !ch.is_whitespace())
            .collect();
        let scroll_at = compact
            .find(".overflow_y_scrollbar(")
            .expect("the diff tab must use the component scroll container");
        let id_at = compact
            .rfind(".id(\"diff-scroll\")")
            .expect("the diff tab must keep its diff-scroll id");
        assert!(
            scroll_at < id_at,
            "the id must be re-applied after .overflow_y_scrollbar(), which renames the caller's \
             element: scroll at {scroll_at}, id at {id_at}"
        );
    }

    // -----------------------------------------------------------------------------------------
    // Judge pass: counterexamples the red suite left unpinned.

    /// The whole view state one probe reads back.
    #[allow(clippy::type_complexity)]
    fn diff_snapshot(
        view: &gpui::Entity<AppView>,
        cx: &mut gpui::VisualTestContext,
    ) -> (
        bool,
        bool,
        bool,
        Option<String>,
        Option<String>,
        Option<String>,
        usize,
        Option<String>,
        bool,
        DetailTab,
    ) {
        cx.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                let diff = view.diff.as_ref();
                (
                    view.diff.is_some(),
                    view.diff_task.is_some(),
                    diff.is_some_and(|state| state.running),
                    diff.and_then(|state| state.error.clone()),
                    diff.and_then(|state| state.result.as_ref())
                        .map(|result| counts_line(&result.graph)),
                    view.notice.clone(),
                    view.runs.len(),
                    view.runs.last().map(|run| run.label.clone()),
                    view.drawer_open,
                    view.detail_tab,
                )
            })
        })
    }

    #[gpui::test]
    fn a_running_diff_paints_computing_diff_below_a_running_action(cx: &mut gpui::TestAppContext) {
        diff_init(cx);
        let store = self_store("feedback-bar");
        let (view, cx) = diff_mount!(cx, store.path().to_path_buf());
        diff_paint(cx);

        view.update(cx, |view, cx| {
            view.toast = None;
            view.notice = None;
            view.running = None;
            // Force the note this probe ranks against, whatever PATH happens to hold.
            view.deccy_bin = None;
            view.diff = Some(DiffState {
                request: self_request(),
                result: None,
                error: None,
                running: true,
                generation: 1,
                overlay: true,
            });
            cx.notify();
        });
        diff_paint(cx);
        let texts = diff_painted_texts(cx);
        assert!(
            texts.iter().any(|text| text == "computing diff"),
            "a running diff must paint exactly `computing diff`: {texts:?}"
        );
        assert!(
            !texts
                .iter()
                .any(|text| text == "deccy binary not found; set DECCY_BIN"),
            "a running diff must outrank the missing-binary note: {texts:?}"
        );

        // A CLI action in flight still owns the bar.
        view.update(cx, |view, cx| {
            view.running = Some("validate".to_string());
            cx.notify();
        });
        diff_paint(cx);
        let texts = diff_painted_texts(cx);
        assert!(
            texts.iter().any(|text| text == "running validate"),
            "a running action must outrank a running diff: {texts:?}"
        );
        assert!(
            !texts.iter().any(|text| text == "computing diff"),
            "the running-diff branch must not fire while an action runs: {texts:?}"
        );

        // With nothing running the binary note comes back.
        view.update(cx, |view, cx| {
            view.running = None;
            view.deccy_bin = None;
            if let Some(diff) = view.diff.as_mut() {
                diff.running = false;
            }
            cx.notify();
        });
        diff_paint(cx);
        let texts = diff_painted_texts(cx);
        assert!(
            texts
                .iter()
                .any(|text| text == "deccy binary not found; set DECCY_BIN"),
            "a finished diff must hand the bar back to the missing-binary note: {texts:?}"
        );
    }

    #[gpui::test]
    fn toggling_diff_while_an_action_is_running_still_computes(cx: &mut gpui::TestAppContext) {
        diff_init(cx);
        let store = self_store("action-running");
        let (view, cx) = diff_mount!(cx, store.path().to_path_buf());
        diff_paint(cx);

        view.update(cx, |view, cx| {
            view.running = Some("validate".to_string());
            view.toggle_diff(cx);
        });
        cx.run_until_parked();

        let state = diff_snapshot(&view, cx);
        assert!(state.0, "diff mode must open while an action runs");
        assert!(!state.2, "the compute must have finished");
        assert_eq!(state.3, None, "a clean store must not refuse");
        assert_eq!(
            state.4.as_deref(),
            Some("+0 added · −0 removed · ~0 changed · 1 unchanged"),
            "a running action must not stop the diff from answering"
        );
        assert_eq!(state.5, None, "a successful diff must not raise a notice");
        assert_eq!(state.6, 0, "a successful diff must not log a run");
        assert!(!state.8, "a successful diff must not open the drawer");

        diff_paint(cx);
        let texts = diff_painted_texts(cx);
        assert!(
            texts.iter().any(|text| text == "running validate"),
            "the action keeps the feedback bar: {texts:?}"
        );
    }

    #[gpui::test]
    fn closing_diff_while_a_compute_is_in_flight_writes_nothing(cx: &mut gpui::TestAppContext) {
        diff_init(cx);
        let store = self_store("close-in-flight");
        let (view, cx) = diff_mount!(cx, store.path().to_path_buf());
        diff_paint(cx);

        view.update(cx, |view, cx| {
            view.notice = None;
            view.runs.clear();
            view.drawer_open = false;
            view.toggle_diff(cx);
            view.close_diff(cx);
        });
        cx.run_until_parked();

        let state = diff_snapshot(&view, cx);
        assert!(!state.0, "close_diff must drop the state");
        assert!(!state.1, "close_diff must drop the compute task");
        assert_eq!(state.5, None, "a late completion must not set a notice");
        assert_eq!(state.6, 0, "a late completion must not log a run");
        assert!(!state.8, "a late completion must not open the drawer");
        assert_eq!(state.9, DetailTab::Details, "the rail returns to Details");
    }

    #[gpui::test]
    fn a_reopened_diff_session_never_inherits_a_closed_sessions_outcome(
        cx: &mut gpui::TestAppContext,
    ) {
        diff_init(cx);
        let store = self_store("reopen");
        fs::write(
            store.path().join(".deccy/nodes/stray.txt"),
            b"not a node record\n",
        )
        .expect("write the stray file");
        let (view, cx) = diff_mount!(cx, store.path().to_path_buf());
        diff_paint(cx);

        // Session A starts a compute that can only refuse; it is closed before it reports.
        view.update(cx, |view, cx| {
            view.notice = None;
            view.runs.clear();
            view.drawer_open = false;
            view.toggle_diff(cx);
            view.close_diff(cx);
            view.toggle_diff(cx);
        });
        cx.run_until_parked();

        let state = diff_snapshot(&view, cx);
        assert!(state.0, "the reopened session stays on");
        assert!(!state.2, "the reopened session must have finished");
        let error = state
            .3
            .expect("a stray file must refuse the reopened session too");
        assert!(
            error.contains("stray.txt"),
            "the refusal must be deccy's own: {error:?}"
        );
        assert_eq!(
            state.6, 1,
            "only the reopened session may log a diff run; a closed session's late completion \
             must write nothing"
        );
        assert_eq!(state.7.as_deref(), Some("diff"));
    }

    #[gpui::test]
    fn a_refresh_during_a_compute_coalesces_to_one_follow_up_with_the_newest_request(
        cx: &mut gpui::TestAppContext,
    ) {
        diff_init(cx);
        let store = self_store("coalesce");
        let (view, cx) = diff_mount!(cx, store.path().to_path_buf());
        diff_paint(cx);

        view.update(cx, |view, cx| {
            view.notice = None;
            view.runs.clear();
            view.drawer_open = false;
            view.toggle_diff(cx);
            if let Some(diff) = view.diff.as_mut() {
                diff.request = DiffRequest {
                    from: DiffSide::WorkingTree,
                    to: DiffSide::Revision("deadbeef".to_string()),
                };
            }
            view.refresh_diff(cx);
        });

        let pending = cx.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                let diff = view.diff.as_ref().expect("diff mode stays on");
                (
                    diff.generation,
                    diff.running,
                    view.diff_reload.reloading,
                    view.diff_reload.again,
                )
            })
        });
        assert_eq!(
            pending.0, 1,
            "a refresh during a compute must coalesce instead of starting a second compute"
        );
        assert!(pending.1, "the in-flight compute keeps running");
        assert!(
            pending.2 && pending.3,
            "the queued follow-up must be remembered: {pending:?}"
        );

        cx.run_until_parked();
        let settled = cx.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                let diff = view.diff.as_ref().expect("diff mode stays on");
                (
                    diff.generation,
                    diff.running,
                    diff.error.clone(),
                    diff.result.is_some(),
                    view.diff_reload.reloading,
                    view.diff_reload.again,
                    view.runs.len(),
                )
            })
        });
        assert_eq!(settled.0, 2, "exactly one follow-up compute must run");
        assert!(!settled.1, "the follow-up must have finished");
        assert!(
            !settled.4 && !settled.5,
            "the coalescing slot must be released so a later refresh still starts: {settled:?}"
        );
        assert_eq!(settled.6, 1, "exactly one refusal may be logged");
        let error = settled
            .2
            .expect("the follow-up must answer the newest request");
        assert!(
            error.contains("no .jj or .git") || error.contains("deadbeef"),
            "the follow-up must use the newest request, not the in-flight one: {error:?}"
        );
        assert!(!settled.3, "a refused follow-up must not leave a result");
    }

    #[gpui::test]
    fn d_never_toggles_diff_while_the_editor_search_or_terminal_owns_the_keyboard(
        cx: &mut gpui::TestAppContext,
    ) {
        use gpui::test::TestWindowExt as _;
        diff_init(cx);
        let store = self_store("key-owners");
        let (view, cx) = diff_mount!(cx, store.path().to_path_buf());
        diff_paint(cx);

        view.update(cx, |view, cx| {
            view.search.active = true;
            cx.notify();
        });
        cx.update(|window, cx| window.press("d", cx));
        assert!(!diff_snapshot(&view, cx).0, "the search field must keep d");
        view.update(cx, |view, cx| {
            view.search.active = false;
            cx.notify();
        });

        view.update(cx, |view, cx| {
            view.terminal_focused = true;
            cx.notify();
        });
        cx.update(|window, cx| window.press("d", cx));
        assert!(
            !diff_snapshot(&view, cx).0,
            "a focused terminal must keep d"
        );
        view.update(cx, |view, cx| {
            view.terminal_focused = false;
            cx.notify();
        });

        for key in ["ctrl-d", "alt-d", "cmd-d"] {
            cx.update(|window, cx| window.press(key, cx));
            assert!(
                !diff_snapshot(&view, cx).0,
                "{key} must not toggle diff mode"
            );
        }

        let note = store.path().join("note.md");
        fs::write(&note, "hello\n").expect("write an editable file");
        cx.update(|window, cx| {
            view.update(cx, |view, cx| view.open_editor(note.clone(), window, cx));
        });
        let editor_open =
            cx.update(|_, app| view.read_with(app, |view: &AppView, _| view.editor.is_some()));
        assert!(
            editor_open,
            "the editor must actually be open for this probe"
        );
        cx.update(|window, cx| window.press("d", cx));
        assert!(!diff_snapshot(&view, cx).0, "an open editor must keep d");
    }

    #[gpui::test]
    fn toggling_diff_while_the_editor_is_open_keeps_the_editor(cx: &mut gpui::TestAppContext) {
        use gpui::test::TestWindowExt as _;
        diff_init(cx);
        let store = self_store("editor-toggle");
        let (view, cx) = diff_mount!(cx, store.path().to_path_buf());
        diff_paint(cx);

        let note = store.path().join("note.md");
        fs::write(&note, "hello\n").expect("write an editable file");
        cx.update(|window, cx| {
            view.update(cx, |view, cx| view.open_editor(note.clone(), window, cx));
        });
        diff_paint(cx);

        cx.update(|window, cx| window.click("diff-toggle", cx));
        cx.run_until_parked();
        let state = diff_snapshot(&view, cx);
        assert!(
            state.0,
            "the toolbar toggle must work while the editor is open"
        );
        assert_eq!(state.9, DetailTab::Diff, "the Diff tab is selected");
        assert_eq!(state.3, None, "a clean store must not refuse");
        assert!(state.4.is_some(), "the diff must answer");
        let editor_open =
            cx.update(|_, app| view.read_with(app, |view: &AppView, _| view.editor.is_some()));
        assert!(editor_open, "entering diff mode must not close the editor");

        // The tab must paint next to the editor without panicking.
        diff_paint(cx);
        let paths = diff_paths(cx);
        assert!(
            paths
                .iter()
                .any(|path| path.contains("Name(\"diff-scroll\")")),
            "the Diff tab must paint while the editor is open: {paths:?}"
        );
    }

    #[gpui::test]
    fn the_diff_tab_renders_without_a_diff_state(cx: &mut gpui::TestAppContext) {
        diff_init(cx);
        let store = self_store("no-state");
        let (view, cx) = diff_mount!(cx, store.path().to_path_buf());

        view.update(cx, |view, cx| {
            view.diff = None;
            view.detail_tab = DetailTab::Diff;
            cx.notify();
        });
        diff_paint(cx);

        let texts = diff_painted_texts(cx);
        assert!(
            texts.iter().any(|text| text == "diff mode is off"),
            "a Diff tab with no state must say so instead of panicking: {texts:?}"
        );
        assert!(
            texts.iter().any(|text| text == "from") && texts.iter().any(|text| text == "to"),
            "the side labels must still render with no request: {texts:?}"
        );
        let paths = diff_paths(cx);
        assert!(
            paths
                .iter()
                .any(|path| path.contains("Name(\"diff-scroll\")")),
            "the scroll owner must still be painted: {paths:?}"
        );
        assert!(
            cx.debug_bounds("scrollbar-overlay").is_some(),
            "the component scroll container must still be owned"
        );
    }

    #[gpui::test]
    fn a_failed_store_reload_leaves_the_live_diff_alone(cx: &mut gpui::TestAppContext) {
        diff_init(cx);
        let store = self_store("failed-reload");
        let (view, cx) = diff_mount!(cx, store.path().to_path_buf());
        diff_paint(cx);

        view.update(cx, |view, cx| view.toggle_diff(cx));
        cx.run_until_parked();
        let before = diff_snapshot(&view, cx);
        assert!(before.4.is_some(), "the first self diff must be present");

        // Make the next load refuse: `deccy::graph::Graph::load` cannot list the nodes.
        fs::remove_dir_all(store.path().join(".deccy/nodes")).expect("remove the nodes directory");
        view.update(cx, |view, cx| view.reload(cx));
        cx.run_until_parked();

        let after = diff_snapshot(&view, cx);
        assert!(after.0, "a failed reload must not close diff mode");
        assert_eq!(
            after.4, before.4,
            "a failed reload must leave the answered diff exactly as it was"
        );
        assert_eq!(
            after.3, None,
            "a failed reload must not write a diff refusal"
        );
        assert!(!after.2, "a failed reload must not restart the compute");
        assert_eq!(
            after.7.as_deref(),
            Some("reload"),
            "the failed reload logs its own run, never a diff run"
        );
        assert!(after.8, "the failed reload opens the drawer");
        assert!(after.5.is_some(), "the failed reload reports a notice");
    }

    #[gpui::test]
    fn a_compute_refusal_end_to_end_logs_one_run_and_a_later_recompute_clears_it(
        cx: &mut gpui::TestAppContext,
    ) {
        diff_init(cx);
        let store = self_store("refusal-e2e");
        let stray = store.path().join(".deccy/nodes/stray.txt");
        fs::write(&stray, b"not a node record\n").expect("write the stray file");
        let (view, cx) = diff_mount!(cx, store.path().to_path_buf());
        diff_paint(cx);

        view.update(cx, |view, cx| {
            view.notice = None;
            view.runs.clear();
            view.drawer_open = false;
            view.toggle_diff(cx);
        });
        cx.run_until_parked();

        let refused = diff_snapshot(&view, cx);
        let error = refused.3.expect("a stray file must refuse the compute");
        assert!(
            error.contains("stray.txt"),
            "the refusal must be deccy's own text: {error:?}"
        );
        assert_eq!(refused.4, None, "a refusal must leave no counts line");
        assert!(!refused.2, "the compute must have finished");
        assert_eq!(
            refused.5.as_deref(),
            Some(error.as_str()),
            "the notice is the refusal"
        );
        assert_eq!(refused.6, 1, "exactly one run is logged");
        assert_eq!(refused.7.as_deref(), Some("diff"));
        assert!(refused.8, "the drawer opens");
        let run = cx.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                view.runs.last().map(|run| {
                    (
                        run.argv.clone(),
                        run.exit,
                        run.stdout.clone(),
                        run.stderr.clone(),
                    )
                })
            })
        });
        let run = run.expect("the refusal must log a run");
        assert!(run.0.is_empty(), "the diff run carries no argv");
        assert_eq!(run.1, None, "the diff run has no exit code");
        assert_eq!(run.2, "", "the diff run carries no stdout");
        assert_eq!(run.3, error, "the diff run's stderr is the refusal");

        diff_paint(cx);
        let texts = diff_painted_texts(cx);
        assert!(
            texts.iter().any(|text| text.contains("stray.txt")),
            "the tab must paint the refusal: {texts:?}"
        );
        assert!(
            !texts.iter().any(|text| text.contains(" added · ")),
            "a refusal must replace the counts line: {texts:?}"
        );

        // A later successful recompute clears the error.
        fs::remove_file(&stray).expect("remove the stray file");
        view.update(cx, |view, cx| view.refresh_diff(cx));
        cx.run_until_parked();

        let healed = diff_snapshot(&view, cx);
        assert_eq!(
            healed.3, None,
            "a successful recompute must clear the refusal"
        );
        assert!(!healed.2, "the recompute must have finished");
        assert_eq!(
            healed.4.as_deref(),
            Some("+0 added · −0 removed · ~0 changed · 1 unchanged"),
            "the recomputed counts must come back"
        );
        assert_eq!(
            healed.6, 1,
            "a successful recompute must not log a second run"
        );
    }

    #[gpui::test]
    fn rapid_d_presses_leave_diff_mode_in_a_consistent_state(cx: &mut gpui::TestAppContext) {
        use gpui::test::TestWindowExt as _;
        diff_init(cx);
        let store = self_store("rapid");
        let (view, cx) = diff_mount!(cx, store.path().to_path_buf());
        diff_paint(cx);

        // Five presses with no compute ever finishing: on, off, on, off, on.
        for _ in 0..5 {
            cx.update(|window, cx| window.press("d", cx));
        }
        cx.run_until_parked();
        let odd = diff_snapshot(&view, cx);
        assert!(odd.0, "an odd number of presses must leave diff mode on");
        assert_eq!(odd.9, DetailTab::Diff, "the Diff tab is selected");
        assert!(!odd.1, "no compute may be left in flight");
        assert!(!odd.2, "the surviving session must have finished");
        assert_eq!(odd.3, None, "the surviving session must not refuse");
        assert!(odd.4.is_some(), "the surviving session must answer");
        assert_eq!(odd.5, None, "rapid presses must not raise a notice");
        assert_eq!(odd.6, 0, "rapid presses must not log a run");
        assert!(!odd.8, "rapid presses must not open the drawer");

        cx.update(|window, cx| window.press("d", cx));
        let even = diff_snapshot(&view, cx);
        assert!(!even.0, "one more press must leave diff mode");
        assert!(!even.1, "leaving must drop the compute task");
        assert_eq!(even.9, DetailTab::Details, "leaving returns to Details");
        assert_eq!(even.6, 0, "leaving must not log a run");
    }

    #[test]
    fn counts_line_handles_zero_and_very_large_counts() {
        let empty_from = Store::new("zero-from");
        let empty_to = Store::new("zero-to");
        let zero = from_snapshots(
            DiffSide::WorkingTree,
            DiffSide::WorkingTree,
            &snapshot(empty_from.path(), Side::From),
            &snapshot(empty_to.path(), Side::To),
        );
        assert_eq!(
            counts_line(&zero.graph),
            "+0 added · −0 removed · ~0 changed · 0 unchanged",
            "an empty comparison must still render all four counts"
        );

        // A `GraphDiff` holding the widest count the type can carry: the summary must render
        // it in full rather than clamp, round or fall back.
        let widest = deccy::diff::GraphDiff {
            added: Vec::new(),
            removed: Vec::new(),
            changed: Vec::new(),
            unchanged: usize::MAX,
            impact: deccy::diff::Impact {
                stale: Vec::new(),
                dangling: Vec::new(),
                collisions: Vec::new(),
                cycles: Vec::new(),
                orphans: Vec::new(),
            },
        };
        assert_eq!(
            counts_line(&widest),
            format!(
                "+0 added · −0 removed · ~0 changed · {} unchanged",
                usize::MAX
            ),
            "a very large unchanged count must render in full"
        );
    }

    #[test]
    fn counts_line_never_reads_titles_only_deccys_four_counts() {
        let before = Store::new("titles-from");
        let after = Store::new("titles-to");
        before.write(&decision(&id('k'), "決定 — ünïcödé ✓"));
        after.write(&decision(&id('k'), "決定 — ünïcödé ✓"));
        after.write(&decision(&id('m'), "naïve ✨"));
        let result = from_snapshots(
            DiffSide::WorkingTree,
            DiffSide::WorkingTree,
            &snapshot(before.path(), Side::From),
            &snapshot(after.path(), Side::To),
        );
        assert_eq!(result.graph.added.len(), 1, "fixture: one added id");
        assert_eq!(result.graph.unchanged, 1, "fixture: one unchanged id");
        assert_eq!(
            counts_line(&result.graph),
            "+1 added · −0 removed · ~0 changed · 1 unchanged",
            "a non-ASCII title must never reach the summary line"
        );
    }
}
