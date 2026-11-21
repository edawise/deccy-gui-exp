//! The window skeleton: chrome, rails, the graph pane and a refusal empty state.
//! Detail panels and actions arrive in later steps.

use std::path::{Path, PathBuf};

use gpui::prelude::*;
use gpui::*;

use crate::actions::{self, Run};
use crate::graph_pane::{self, Viewport};
use crate::layout::{self, Layout};
use crate::model::{Level, Model};
use crate::panels::{self, DetailTab, Filters, SearchState};
use crate::theme;

pub struct AppView {
    pub(crate) root: PathBuf,
    pub(crate) deccy_bin: Option<PathBuf>,
    pub(crate) action_task: Option<Task<()>>,
    pub(crate) running: Option<String>,
    pub(crate) runs: Vec<Run>,
    pub(crate) drawer_open: bool,
    pub(crate) toast: Option<String>,
    pub(crate) toast_task: Option<Task<()>>,
    pub(crate) model: Option<Model>,
    error: Option<String>,
    focus: FocusHandle,
    pub(crate) layout: Option<Layout>,
    pub(crate) viewport: Viewport,
    pub(crate) selected: Option<String>,
    pub(crate) drag: Option<(Point<Pixels>, (f32, f32))>,
    pub(crate) fit_pending: bool,
    pub(crate) filters: Filters,
    pub(crate) search: SearchState,
    pub(crate) detail_tab: DetailTab,
    pub(crate) prose: Option<String>,
    pub(crate) prose_error: Option<String>,
    pub(crate) record_text: Option<String>,
    pub(crate) record_error: Option<String>,
    pub(crate) notice: Option<String>,
}

impl AppView {
    pub fn new(
        root: PathBuf,
        deccy_bin_flag: Option<PathBuf>,
        window: &mut Window,
        cx: &mut App,
    ) -> Self {
        let name = root
            .file_name()
            .map(|value| value.to_string_lossy().into_owned())
            .unwrap_or_else(|| root.display().to_string());
        window.set_window_title(&format!("deccy-vis — {name}"));

        let (model, error) = match Model::load(&root) {
            Ok(model) => (Some(model), None),
            Err(failure) => (None, Some(failure.to_string())),
        };
        let path_dirs = std::env::var_os("PATH")
            .map(|value| std::env::split_paths(&value).collect::<Vec<_>>())
            .unwrap_or_default();
        let env_value = std::env::var_os("DECCY_BIN").map(PathBuf::from);
        let deccy_bin = actions::discover_binary(
            deccy_bin_flag,
            env_value,
            path_dirs.into_iter(),
            Path::new(env!("CARGO_MANIFEST_DIR")),
        );
        let layout = model.as_ref().map(layout::layout);
        Self {
            root,
            deccy_bin,
            action_task: None,
            running: None,
            runs: Vec::new(),
            drawer_open: false,
            toast: None,
            toast_task: None,
            model,
            error,
            focus: cx.focus_handle(),
            fit_pending: layout.is_some(),
            layout,
            viewport: Viewport::new(),
            selected: None,
            drag: None,
            filters: Filters::default(),
            search: SearchState::default(),
            detail_tab: DetailTab::default(),
            prose: None,
            prose_error: None,
            record_text: None,
            record_error: None,
            notice: None,
        }
    }

    /// Show the store's own name with just enough parent to disambiguate it.
    pub(crate) fn store_label(&self) -> String {
        let name = self
            .root
            .file_name()
            .map(|value| value.to_string_lossy().into_owned())
            .unwrap_or_else(|| self.root.display().to_string());
        match self
            .root
            .parent()
            .and_then(|parent| parent.file_name())
            .map(|value| value.to_string_lossy().into_owned())
        {
            Some(parent) if parent != name => format!("{parent}/{name}"),
            _ => name,
        }
    }

    pub(crate) fn focus_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus);
        self.search.active = true;
        cx.notify();
    }

    /// Synchronous reload for the toolbar button: keep the viewport, do not refit, and keep the
    /// selection only when the node still exists. A refusal leaves the old model in place.
    pub(crate) fn reload(&mut self, cx: &mut Context<Self>) {
        match Model::load(&self.root) {
            Ok(model) => {
                let keep = self
                    .selected
                    .as_ref()
                    .is_some_and(|id| model.nodes.contains_key(id));
                if !keep {
                    self.selected = None;
                    self.clear_extras();
                }
                self.layout = Some(layout::layout(&model));
                self.model = Some(model);
                self.fit_pending = false;
                self.notice = None;
                if keep {
                    self.refresh_extras();
                }
            }
            Err(refusal) => self.notice = Some(refusal.to_string()),
        }
        cx.notify();
    }

    pub(crate) fn clear_extras(&mut self) {
        self.prose = None;
        self.prose_error = None;
        self.record_text = None;
        self.record_error = None;
    }

    /// Read the selected node's per-node extras; never read during reload.
    pub(crate) fn refresh_extras(&mut self) {
        self.clear_extras();
        let Some(model) = self.model.as_ref() else {
            return;
        };
        let Some(id) = self.selected.as_deref() else {
            return;
        };
        let Some(node) = model.nodes.get(id) else {
            return;
        };
        match panels::read_rationale(&model.root, node.rationale.as_deref()) {
            Ok(text) => self.prose = text,
            Err(error) => self.prose_error = Some(error),
        }
        match panels::read_record_text(&model.root, id) {
            Ok(text) => self.record_text = Some(text),
            Err(error) => self.record_error = Some(error),
        }
    }

    /// Step-4 keys: only the search field consumes input; global shortcuts arrive in step 6.
    fn on_key(&mut self, event: &KeyDownEvent, _window: &mut Window, cx: &mut Context<Self>) {
        if !self.search.active {
            return;
        }
        let key = event.keystroke.key.as_str();
        let modifiers = event.keystroke.modifiers;
        match key {
            "backspace" => {
                self.search.backspace();
                cx.notify();
                cx.stop_propagation();
            }
            "escape" => {
                self.search.clear();
                cx.notify();
                cx.stop_propagation();
            }
            "enter" => {
                let matches: Vec<String> = self.model.as_ref().map_or_else(Vec::new, |model| {
                    panels::search_matches(model, &self.search.query)
                        .into_iter()
                        .collect()
                });
                if let Some(id) =
                    panels::cycle_match(self.selected.as_deref(), &matches, !modifiers.shift)
                {
                    self.select(id, cx);
                } else {
                    cx.notify();
                }
                cx.stop_propagation();
            }
            _ if !modifiers.platform && !modifiers.control => {
                let mut typed = false;
                if let Some(chars) = event.keystroke.key_char.as_ref() {
                    for ch in chars.chars() {
                        self.search.push(ch);
                        typed = true;
                    }
                }
                if typed {
                    cx.notify();
                    cx.stop_propagation();
                }
            }
            _ => {}
        }
    }
}

/// Only `validate` problems, not stale/drift/orphan/no-rationale work items.
fn problem_count(model: &Model) -> usize {
    model
        .findings
        .iter()
        .filter(|finding| finding.level == Level::Problem)
        .count()
}

/// The keys and order `deccy status` prints, mirrored for the debug pane.
fn count_lines(model: &Model) -> Vec<(String, usize)> {
    let c = model.counts;
    vec![
        ("nodes".into(), c.nodes),
        ("decisions".into(), c.decisions),
        ("connectors".into(), c.connectors),
        ("stale".into(), c.stale),
        ("drift".into(), c.drift),
        ("collisions".into(), c.collisions),
        ("orphans".into(), c.orphans),
        ("no-rationale".into(), c.no_rationale),
        ("missing-claims".into(), c.missing_claims),
        ("missing-rationales".into(), c.missing_rationales),
        ("unpinned".into(), c.unpinned),
        ("dangling".into(), c.dangling),
        ("cycles".into(), c.cycles),
        ("broken".into(), c.broken),
        ("conflicted".into(), c.conflicted),
        ("problems".into(), problem_count(model)),
    ]
}

impl Render for AppView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let vcs = self
            .model
            .as_ref()
            .map_or("none", |model| model.vcs.as_str());
        let counts = self.model.as_ref().map(count_lines).unwrap_or_default();
        let status_color = match &self.model {
            Some(model)
                if model.findings.iter().any(|item| item.level == Level::Problem) =>
            {
                *theme::DANGER
            }
            Some(model) if model.counts.stale > 0 || model.counts.drift > 0 => *theme::WARN,
            Some(_) => *theme::OK,
            None => *theme::MUTED,
        };
        let problems = counts
            .iter()
            .find(|(key, _)| key == "problems")
            .map_or(0, |(_, value)| *value);
        let line = self.model.as_ref().map_or_else(
            || "0 nodes · 0 dec · 0 con · stale 0 · drift 0 · problems 0".to_string(),
            |model| {
                format!(
                    "{} nodes · {} dec · {} con · stale {} · drift {} · problems {}",
                    model.counts.nodes,
                    model.counts.decisions,
                    model.counts.connectors,
                    model.counts.stale,
                    model.counts.drift,
                    problems
                )
            },
        );
        // End of the `let line = self.model.as_ref().map_or_else(` builder: it uses the
        // precomputed problems count, never a raw findings length.

        let (right_text, right_color) = if let Some(toast) = &self.toast {
            (format!("{toast}  ·  vcs {vcs}"), *theme::ACCENT)
        } else if let Some(label) = &self.running {
            (format!("running {label}  ·  vcs {vcs}"), *theme::WARN)
        } else if self.deccy_bin.is_none() {
            (
                format!("deccy binary not found; set DECCY_BIN  ·  vcs {vcs}"),
                *theme::DANGER,
            )
        } else {
            (format!("vcs {vcs}"), *theme::MUTED)
        };

        let center = if self.model.is_some() {
            graph_pane::render_pane(self, window, cx).into_any_element()
        } else {
            let mut pane = div()
                .flex_1()
                .id("empty-pane")
                .overflow_y_scroll()
                .flex()
                .flex_col()
                .gap_1()
                .p_4();
            if let Some(error) = &self.error {
                pane = pane.child(
                    div()
                        .font_family("Menlo")
                        .text_size(px(theme::TEXT_BASE))
                        .text_color(*theme::DANGER)
                        .whitespace_normal()
                        .child(error.clone()),
                );
            }
            pane.into_any_element()
        };

        div()
            .flex()
            .flex_col()
            .size_full()
            .bg(*theme::BACKGROUND)
            .text_color(*theme::TEXT)
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::on_key))
            .child(panels::render_toolbar(self, cx))
            .child(
                div()
                    .flex_1()
                    .flex()
                    .min_h(px(0.))
                    .child(panels::render_left_rail(self, window, cx))
                    .child(center)
                    .child(panels::render_right_rail(self, window, cx)),
            )
            .child(if self.drawer_open {
                panels::render_drawer(self)
            } else {
                div().into_any_element()
            })
            .child(
                div()
                    .h(px(theme::STATUS_H))
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_between()
                    .border_t_1()
                    .border_color(*theme::BORDER)
                    .px_3()
                    .child(
                        div()
                            .font_family("Menlo")
                            .text_size(px(theme::TEXT_MONO))
                            .text_color(status_color)
                            .child(line),
                    )
                    .child(
                        div()
                            .flex_1()
                            .px_3()
                            .font_family("Menlo")
                            .text_size(px(theme::TEXT_MONO))
                            .text_color(*theme::DANGER)
                            .child(self.notice.clone().unwrap_or_default()),
                    )
                    .child(
                        div()
                            .font_family("Menlo")
                            .text_size(px(theme::TEXT_MONO))
                            .text_color(right_color)
                            .child(right_text),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicUsize, Ordering};

    // A targeted import: `use super::*` would also import gpui's `test` attribute macro,
    // shadowing the built-in `#[test]` in this binary crate.
    use super::{count_lines, Level, Model};

    static NEXT_STORE: AtomicUsize = AtomicUsize::new(0);

    struct Store {
        root: PathBuf,
    }

    impl Store {
        fn new() -> Store {
            let root = std::env::temp_dir().join(format!(
                "deccy-vis-view-{}-{}",
                std::process::id(),
                NEXT_STORE.fetch_add(1, Ordering::Relaxed)
            ));
            let _ = fs::remove_dir_all(&root);
            fs::create_dir_all(root.join(".deccy/nodes")).expect("create nodes dir");
            Store { root }
        }
    }

    impl Drop for Store {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    #[test]
    fn debug_problems_count_excludes_work_items() {
        let store = Store::new();
        let decision = "z".repeat(32);
        let connector = "y".repeat(32);
        let recorded = deccy::canonical::blob_digest(b"alpha\n");
        fs::write(store.root.join("alpha.md"), b"alpha\n").expect("write claim");
        fs::write(
            store.root.join(".deccy/nodes").join(format!("{decision}.json")),
            format!(
                "{{\"claims\":{{\"alpha.md\":\"{recorded}\"}},\"id\":\"{decision}\",\"kind\":\"decision\",\"rationale\":null,\"title\":\"A\",\"type\":\"text\"}}\n"
            ),
        )
        .expect("write decision");
        fs::write(
            store.root.join(".deccy/nodes").join(format!("{connector}.json")),
            format!(
                "{{\"claims\":{{}},\"id\":\"{connector}\",\"kind\":\"connector\",\"rationale\":null,\"title\":\"C\",\"type\":\"non-contradiction\",\"head\":[{{\"at\":\"current\",\"id\":\"{decision}\"}}],\"tail\":[]}}\n"
            ),
        )
        .expect("write connector");
        fs::write(store.root.join("alpha.md"), b"alpha\nedited\n").expect("drift claim");

        let model = Model::load(&store.root).expect("load fixture");
        let problems = model
            .findings
            .iter()
            .filter(|finding| finding.level == Level::Problem)
            .count();
        assert_eq!(problems, 1, "fixture should have one validate problem: {:#?}", model.findings);
        assert!(model.findings.len() > problems, "fixture should include work items");
        let shown = count_lines(&model)
            .into_iter()
            .find(|(key, _)| key == "problems")
            .map(|(_, value)| value)
            .expect("debug pane problems row");
        assert_eq!(
            shown, problems,
            "debug pane must show validate problems only, not all {} findings",
            model.findings.len()
        );
    }

    #[test]
    fn status_bar_problems_count_is_not_all_findings() {
        let source = fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/src/view.rs"))
            .expect("read view source");
        let status_line = source
            .split("let line = self.model.as_ref().map_or_else(")
            .nth(1)
            .expect("status bar line builder");
        assert!(
            !status_line.contains("model.findings.len()"),
            "status bar problems must count Level::Problem findings, not every finding"
        );
    }
}
