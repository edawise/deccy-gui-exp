//! The window skeleton: chrome, rails, the graph pane and a refusal empty state.
//! Detail panels and actions arrive in later steps.

use std::path::PathBuf;

use gpui::prelude::*;
use gpui::*;

use crate::graph_pane::{self, Viewport};
use crate::layout::{self, Layout};
use crate::model::{Level, Model};
use crate::theme;

pub struct AppView {
    root: PathBuf,
    pub(crate) model: Option<Model>,
    error: Option<String>,
    focus: FocusHandle,
    pub(crate) layout: Option<Layout>,
    pub(crate) viewport: Viewport,
    pub(crate) selected: Option<String>,
    pub(crate) drag: Option<(Point<Pixels>, (f32, f32))>,
    pub(crate) fit_pending: bool,
}

impl AppView {
    pub fn new(root: PathBuf, window: &mut Window, cx: &mut App) -> Self {
        let name = root
            .file_name()
            .map(|value| value.to_string_lossy().into_owned())
            .unwrap_or_else(|| root.display().to_string());
        window.set_window_title(&format!("deccy-vis — {name}"));

        let (model, error) = match Model::load(&root) {
            Ok(model) => (Some(model), None),
            Err(failure) => (None, Some(failure.to_string())),
        };
        let layout = model.as_ref().map(layout::layout);
        Self {
            root,
            model,
            error,
            focus: cx.focus_handle(),
            fit_pending: layout.is_some(),
            layout,
            viewport: Viewport::new(),
            selected: None,
            drag: None,
        }
    }

    /// Show the store's own name with just enough parent to disambiguate it.
    fn store_label(&self) -> String {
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
        let label = self.store_label();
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
        let problems = self.model.as_ref().map_or(0, problem_count);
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

        let mut rail = div()
            .w(px(theme::LEFT_W))
            .flex_none()
            .border_r_1()
            .border_color(*theme::BORDER)
            .bg(*theme::PANEL)
            .px_2()
            .py_2();
        rail = rail.child(
            div()
                .text_size(px(theme::TEXT_SMALL))
                .text_color(*theme::MUTED)
                .pb_2()
                .child(format!(
                    "NODES {}",
                    self.model.as_ref().map_or(0, |model| model.order.len())
                )),
        );
        if let Some(model) = &self.model {
            for id in &model.order {
                let Some(node) = model.nodes.get(id) else {
                    continue;
                };
                let decision = node.kind == deccy::record::Kind::Decision;
                let glyph = if decision { "●" } else { "◇" };
                let color = if decision {
                    *theme::ACCENT
                } else {
                    *theme::MUTED
                };
                rail = rail.child(
                    div()
                        .h(px(theme::ROW_H))
                        .flex()
                        .items_center()
                        .gap_2()
                        .border_b_1()
                        .border_color(*theme::BORDER)
                        .child(
                            div()
                                .w(px(16.))
                                .text_color(color)
                                .child(glyph.to_string()),
                        )
                        .child(
                            div()
                                .w(px(76.))
                                .font_family("Menlo")
                                .text_size(px(theme::TEXT_MONO))
                                .text_color(*theme::MUTED)
                                .child(node.short.clone()),
                        )
                        .child(
                            div()
                                .flex_1()
                                .text_size(px(theme::TEXT_SMALL))
                                .line_clamp(1)
                                .child(node.title.clone()),
                        ),
                );
            }
        }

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

        let mut right = div()
            .id("right-rail")
            .w(px(theme::RIGHT_W))
            .flex_none()
            .border_l_1()
            .border_color(*theme::BORDER)
            .bg(*theme::PANEL)
            .p_4()
            .overflow_y_scroll();
        for (key, value) in &counts {
            right = right.child(
                div()
                    .font_family("Menlo")
                    .text_size(px(theme::TEXT_MONO))
                    .text_color(*theme::MUTED)
                    .child(format!("{key} {value}")),
            );
        }
        right = right.child(
            div()
                .mt_4()
                .text_size(px(theme::TEXT_SMALL))
                .text_color(*theme::MUTED)
                .child("select a node"),
        );

        div()
            .flex()
            .flex_col()
            .size_full()
            .bg(*theme::BACKGROUND)
            .text_color(*theme::TEXT)
            .track_focus(&self.focus)
            .child(
                div()
                    .h(px(theme::TOOLBAR_H))
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_between()
                    .border_b_1()
                    .border_color(*theme::BORDER)
                    .px_4()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_3()
                            .child(
                                div()
                                    .text_size(px(theme::TEXT_LARGE))
                                    .child("deccy-vis"),
                            )
                            .child(
                                div()
                                    .font_family("Menlo")
                                    .text_size(px(theme::TEXT_SMALL))
                                    .text_color(*theme::MUTED)
                                    .child(label),
                            ),
                    )
                    .child(
                        div()
                            .text_size(px(theme::TEXT_SMALL))
                            .text_color(*theme::MUTED)
                            .child(format!("vcs: {vcs}")),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .flex()
                    .min_h(px(0.))
                    .child(rail.id("left-rail").overflow_y_scroll())
                    .child(center)
                    .child(right),
            )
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
                            .font_family("Menlo")
                            .text_size(px(theme::TEXT_MONO))
                            .text_color(*theme::MUTED)
                            .child(format!("vcs {vcs}")),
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
