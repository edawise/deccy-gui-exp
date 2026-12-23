//! Toolbar, rails and status bar.

use rune::tok::type_;
use rune::{col, el, row, text, text_input, El, ScrollSpec};

use crate::app_state::{AppState, DrawerTab};

use super::theme::{Theme, STATUS_H};

/// Width of the shared left overlay slot over the graph pane.
pub(crate) const OVERLAY_W: f32 = 300.0;
use super::widgets::{heading, icon_button, toolbar_button};

/// The store's display name (the last path component).
pub fn store_name(state: &AppState) -> String {
    state
        .root
        .file_name()
        .and_then(|name| name.to_str())
        .map(str::to_string)
        .unwrap_or_else(|| state.root.display().to_string())
}

/// Top toolbar: title/store, search, history/diff toggles, actions, filters,
/// settings, reload, and (only with manual card positions) reset.
pub fn toolbar(state: &AppState, t: &Theme) -> El {
    let mut search = text_input(&state.panels.search_edit.edit, type_::BODY)
        .key("search")
        .label("search nodes")
        .single_line()
        .h(28.0)
        .grow(1.0)
        .max_w(440.0)
        .px(10.0)
        .radius(6.0)
        .fill(t.base.card)
        .placeholder("search nodes…", t.base.text_secondary)
        .color(t.base.text)
        .on_edit(|s: &mut AppState| &mut s.panels.search_edit.edit)
        .on_input_change(|s: &mut AppState, _| {
            s.panels.search = s.panels.search_edit.text().to_string();
        })
        .on_submit(|s: &mut AppState, _| super::keys::select_next_match(s, 1));
    // Rune's TextEdit consumes Escape to blur itself. While the field is
    // focused with a live query, install an escape surface on it so one press
    // both empties the query and restores the rail (PLAN §1). Otherwise the
    // handler is absent and Escape keeps its normal overlay/selection priority
    // (the app-level escape still clears a search that is not focused).
    if !state.panels.search.is_empty() && state.panels.search_edit.edit.focused {
        search = search.on_escape(|s: &mut AppState, tx: &mut rune::Tx| {
            s.panels.search.clear();
            s.panels.search_edit.clear();
            tx.blur();
        });
    }

    let filters_label = match state.panels.filters.active_count() {
        0 => "filters ▾".to_string(),
        n => format!("filters ({n}) ▾"),
    };

    row()
        .w_full()
        .h(super::theme::TOOLBAR_H)
        .px(12.0)
        .items_center()
        .gap(10.0)
        .fill(t.base.bg)
        .child(
            row()
                .items_center()
                .gap(8.0)
                .child(text("deccy-gui").font(type_::TITLE).color(t.base.text))
                .child(el().w(1.0).h(16.0).fill(t.border))
                .child(
                    text(store_name(state))
                        .font(type_::LABEL)
                        .color(t.base.text_secondary),
                ),
        )
        .child(
            row()
                .grow(1.0)
                .items_center()
                .gap(8.0)
                .child(
                    text("search")
                        .font(type_::MONO_CAPTION)
                        .color(t.base.text_secondary),
                )
                .child(search),
        )
        .child({
            let conflicts = state.conflict_count();
            if conflicts > 0 || state.panels.conflict_mode {
                el().key("conflicts-button")
                    .h(28.0)
                    .px(10.0)
                    .radius(6.0)
                    .center()
                    .fill(t.raised)
                    .on_press(|s: &mut AppState| s.toggle_conflict_mode())
                    .child(
                        text(format!("conflicts {conflicts}"))
                            .font(type_::LABEL)
                            .color(if conflicts > 0 { t.danger } else { t.base.text }),
                    )
            } else {
                el().w(0.0)
            }
        })
        .child(
            toolbar_button("history", t)
                .key("history-button")
                .on_press(|s: &mut AppState| {
                    s.panels.history_overlay_open = !s.panels.history_overlay_open;
                }),
        )
        .child(
            toolbar_button("diff", t)
                .key("diff-button")
                .on_press(|s: &mut AppState| s.toggle_diff()),
        )
        .child(
            toolbar_button("actions ▾", t)
                .key("actions-button")
                .on_press(|s: &mut AppState| {
                    s.panels.actions_open = !s.panels.actions_open;
                    s.panels.filters_open = false;
                }),
        )
        .child(
            toolbar_button(&filters_label, t)
                .key("filters-button")
                .on_press(|s: &mut AppState| {
                    s.panels.filters_open = !s.panels.filters_open;
                    s.panels.actions_open = false;
                }),
        )
        .child(
            icon_button("⚙", t)
                .key("settings-button")
                .on_press(|s: &mut AppState| {
                    s.panels.settings_open = !s.panels.settings_open;
                    s.panels.actions_open = false;
                    s.panels.filters_open = false;
                }),
        )
        .child(
            icon_button("↻", t)
                .key("reload-button")
                .on_press(|s: &mut AppState, _tx: &mut rune::Tx| s.request_reload()),
        )
        .child(if state.graph.positions.is_empty() {
            el().w(0.0)
        } else {
            toolbar_button("reset", t)
                .key("reset-button")
                .on_press(|s: &mut AppState| super::keys::reset_view(s))
        })
}

/// The shared left overlay slot: exactly one of the history overlay shell,
/// Compare, or the conflict list. It floats over the graph without shifting it.
pub fn overlay_slot(state: &AppState, t: &Theme) -> Option<El> {
    let content = if state.diff.open {
        super::diff_pane::diff_pane(state, t)
    } else if state.panels.conflict_mode {
        super::conflict_pane::conflict_pane(state, t)
    } else if state.panels.history_overlay_open {
        super::history_overlay::history_overlay(state, t)
    } else {
        return None;
    };
    Some(
        el().key("overlay-slot")
            .absolute(0.0, 0.0)
            .w(OVERLAY_W)
            .h_full()
            .min_h(0.0)
            .child(content),
    )
}

/// Right rail: Details/Rationale inspector for the selected node.
pub fn right_rail(state: &AppState, t: &Theme) -> El {
    let tab = state.panels.inspector.as_deref().unwrap_or("details");
    let tabs = row()
        .w_full()
        .gap(4.0)
        .child(
            tab_button("Details", tab == "details", t)
                .key("inspector-tab-details")
                .on_press(|s: &mut AppState| {
                    s.panels.inspector = Some("details".to_string());
                    s.refresh_rationale_cache();
                }),
        )
        .child(
            tab_button("Rationale", tab == "rationale", t)
                .key("inspector-tab-rationale")
                .on_press(|s: &mut AppState| {
                    s.panels.inspector = Some("rationale".to_string());
                    s.refresh_rationale_cache();
                }),
        );

    // Diff mode inspects the shown `to` graph (removed cards included), not
    // the working-tree model behind it.
    let active = state.active_model();
    let selected = state
        .selection
        .primary()
        .and_then(|id| active.and_then(|model| model.nodes.get(id).map(|node| (node, model))));
    let body = match selected {
        Some((node, _)) if tab == "rationale" => rationale_body(state, node, t),
        Some((node, model)) => details_body(state, node, model, t),
        None => empty_inspector(t),
    };

    let mut rail = col()
        .w_full()
        .h_full()
        .gap(8.0)
        .padding(10.0)
        .fill(t.base.card)
        .child(tabs);
    if let Some((node, _)) = selected {
        let mark = state.active_mark(&node.id);
        if let Some(strip) = warning_strip(node, mark, t) {
            rail = rail.child(strip);
        }
    }
    rail.child(el().w_full().h(1.0).fill(t.border)).child(body)
}

/// The rationale prose for `node` from the answered diff's snapshots.
fn snapshot_rationale(
    result: &crate::diff_engine::DiffResult,
    id: &str,
) -> Option<Result<String, String>> {
    let entry = result
        .to_snapshot
        .node(id)
        .or_else(|| result.from_snapshot.node(id))?;
    match entry.node.record.rationale {
        Some(_) => Some(Ok(String::from_utf8_lossy(
            entry.node.rationale.as_deref().unwrap_or(&[]),
        )
        .into_owned())),
        None => None,
    }
}

fn diff_rationale(
    state: &AppState,
    node: &crate::model::VisNode,
) -> Option<Result<String, String>> {
    if let Some(result) = state.active_result() {
        return snapshot_rationale(result, &node.id);
    }
    let view = state.accumulated.as_ref()?;
    let prov = view.provenance.get(&node.id)?;
    let result = state
        .replay_results
        .get(&prov.branch)?
        .get(&(prov.from.clone(), prov.to.clone()))?;
    snapshot_rationale(result, &node.id)
}

/// The status strip under the inspector tabs: the selected node's warnings as
/// plain coloured text joined by `·` (amber for work items, red for problems,
/// muted for an absent rationale).
fn warning_strip(
    node: &crate::model::VisNode,
    mark: Option<crate::diff_engine::Mark>,
    t: &Theme,
) -> Option<El> {
    let mut parts: Vec<(String, rune::Color)> = Vec::new();
    if let Some(mark) = mark {
        use crate::diff_engine::Mark;
        let (label, color) = match mark {
            Mark::Added => ("+ added", t.ok),
            Mark::Changed => ("~ changed", t.warn),
            Mark::Removed => ("− removed", t.danger),
        };
        parts.push((label.to_string(), color));
    }
    if node.bad.stale > 0 {
        parts.push((format!("stale {}", node.bad.stale), t.warn));
    }
    if node.bad.drift > 0 {
        parts.push((format!("drift {}", node.bad.drift), t.warn));
    }
    if node.bad.unpinned > 0 {
        parts.push((format!("unpinned {}", node.bad.unpinned), t.warn));
    }
    if node.bad.dangling > 0 {
        parts.push((format!("dangling {}", node.bad.dangling), t.danger));
    }
    if node.bad.missing_claim > 0 {
        parts.push((format!("missing {}", node.bad.missing_claim), t.danger));
    }
    if node.bad.missing_rationale {
        parts.push(("missing rationale".to_string(), t.danger));
    } else if node.bad.no_rationale {
        parts.push(("no rationale".to_string(), t.base.text_secondary));
    }

    if parts.is_empty() {
        return None;
    }
    let mut strip = row()
        .key("inspector-status")
        .w_full()
        .items_center()
        .gap(4.0);
    let last = parts.len() - 1;
    for (index, (label, color)) in parts.into_iter().enumerate() {
        strip = strip.child(text(label).font(type_::MONO_CAPTION).color(color));
        if index != last {
            strip = strip.child(
                text(" · ")
                    .font(type_::MONO_CAPTION)
                    .color(t.base.text_secondary),
            );
        }
    }
    Some(strip)
}

fn tab_button(label: &str, active: bool, t: &Theme) -> El {
    el().h(26.0)
        .px(8.0)
        .radius(5.0)
        .center()
        .fill(if active { t.raised } else { t.base.card })
        .child(text(label).font(type_::LABEL).color(if active {
            t.base.text
        } else {
            t.base.text_secondary
        }))
}

fn empty_inspector(t: &Theme) -> El {
    col().grow(1.0).gap(4.0).padding(4.0).child(
        text("no node selected")
            .font(type_::BODY)
            .color(t.base.text_secondary),
    )
}

fn details_body(
    _state: &AppState,
    node: &crate::model::VisNode,
    model: &crate::model::Model,
    t: &Theme,
) -> El {
    let kind = match node.kind {
        deccy::record::Kind::Decision => "decision",
        deccy::record::Kind::Connector => "connector",
    };
    let mut inspector = col()
        .key("inspector-details")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .gap(6.0)
        .scroll(ScrollSpec::default())
        .child(
            text(if node.title.is_empty() {
                "(untitled)".to_string()
            } else {
                node.title.clone()
            })
            .font(type_::TITLE)
            .color(t.base.text)
            .w_full(),
        )
        .child(
            row()
                .w_full()
                .items_center()
                .gap(8.0)
                .child(
                    text(format!("{kind} · {}", node.kind_type))
                        .font(type_::LABEL)
                        .color(t.base.text_secondary),
                )
                .child(
                    text(node.short.clone())
                        .font(type_::MONO_CAPTION)
                        .color(t.accent),
                ),
        )
        .child(
            row()
                .w_full()
                .gap(8.0)
                .items_center()
                .child(
                    text(node.id.clone())
                        .font(type_::MONO_CAPTION)
                        .color(t.base.text_secondary)
                        .truncate()
                        .grow(1.0),
                )
                .child(
                    toolbar_button("copy", t)
                        .key("copy-id")
                        .on_press(super::keys::copy_selected),
                ),
        )
        .child(
            row()
                .w_full()
                .items_center()
                .gap(8.0)
                .child(
                    text("digest")
                        .font(type_::LABEL)
                        .color(t.base.text_secondary),
                )
                .child(
                    text(node.digest.clone())
                        .key("inspector-digest")
                        .font(type_::MONO_CAPTION)
                        .color(t.base.text)
                        .truncate()
                        .grow(1.0),
                ),
        )
        .child(el().w_full().h(1.0).fill(t.border));

    // Claims: the count, then every claimed path (click to open in the editor).
    let mut claims = col()
        .key("inspector-claims")
        .w_full()
        .gap(3.0)
        .child(meta_row("Claims", node.claims.len(), t));
    let claim_node = node.id.clone();
    for claim in &node.claims {
        let path = claim.path.clone();
        let menu_path = claim.path.clone();
        let editor_node = claim_node.clone();
        let mut flags = Vec::new();
        if claim.drift.is_some() {
            flags.push("drift".to_string());
        }
        if claim.missing.is_some() {
            flags.push("missing".to_string());
        }
        claims = claims.child(
            row()
                .key(format!("claim-{}", claim.path))
                .w_full()
                .h(22.0)
                .px(4.0)
                .radius(4.0)
                .gap(6.0)
                .items_center()
                .on_press(move |s: &mut AppState, tx: &mut rune::Tx| {
                    // In Compare, on a historical revision, or on a node with
                    // accumulated provenance a claim path opens its content diff
                    // in the centre viewer; an unchanged working-tree claim
                    // still opens the file in the editor.
                    if s.should_open_fact_diff(&editor_node) {
                        crate::background::start_diff_text(s, &editor_node, &path, &path);
                    } else {
                        super::editor_pane::open_claim(s, &path, tx);
                    }
                })
                .on_secondary_press(move |s: &mut AppState, _press, _tx| {
                    s.panels.context_menu = None;
                    s.panels.claim_menu = Some(menu_path.clone());
                })
                .child(
                    text(claim.path.clone())
                        .font(type_::MONO_CAPTION)
                        .color(t.base.text)
                        .truncate()
                        .grow(1.0),
                )
                .child(if flags.is_empty() {
                    el().w(0.0)
                } else {
                    text(flags.join(" · "))
                        .font(type_::MONO_CAPTION)
                        .color(t.danger)
                }),
        );
    }
    inspector = inspector.child(claims);

    // Connectors list their pins; decisions have no Head/Tail sections at all.
    if node.kind == deccy::record::Kind::Connector {
        inspector = inspector
            .child(pin_section("inspector-head", "Head", &node.head, model, t))
            .child(pin_section("inspector-tail", "Tail", &node.tail, model, t));
    }

    if !node.findings.is_empty() {
        inspector = inspector.child(heading("findings", t));
        for index in &node.findings {
            if let Some(finding) = model.findings.get(*index) {
                inspector =
                    inspector.child(text(finding.line.clone()).font(type_::MONO_CAPTION).color(
                        if finding.level == crate::model::Level::Problem {
                            t.danger
                        } else {
                            t.warn
                        },
                    ));
            }
        }
    }
    inspector
}

fn pin_section(
    key: &str,
    label: &str,
    pins: &[crate::model::PinRow],
    model: &crate::model::Model,
    t: &Theme,
) -> El {
    let mut section = col()
        .key(key)
        .w_full()
        .gap(2.0)
        .child(meta_row(label, pins.len(), t));
    for pin in pins {
        let short = model
            .nodes
            .get(&pin.target)
            .map(|node| node.short.clone())
            .or_else(|| {
                model
                    .ghosts
                    .get(&pin.target)
                    .map(|ghost| ghost.short.clone())
            })
            .unwrap_or_else(|| pin.target.chars().take(8).collect());
        let mut flags: Vec<(&str, rune::Color)> = Vec::new();
        if pin.stale.is_some() {
            flags.push(("stale", t.warn));
        }
        if pin.unpinned {
            flags.push(("unpinned", t.warn));
        }
        if pin.dangling {
            flags.push(("dangling", t.danger));
        }
        let mut pin_row = row()
            .w_full()
            .gap(6.0)
            .items_center()
            .child(text(short).font(type_::MONO_CAPTION).color(t.accent));
        for (label, color) in flags {
            pin_row = pin_row.child(text(label).font(type_::MONO_CAPTION).color(color));
        }
        section = section.child(pin_row);
    }
    section
}

fn rationale_body(state: &AppState, node: &crate::model::VisNode, t: &Theme) -> El {
    let mut body = col()
        .key("inspector-rationale")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .gap(6.0)
        .scroll(ScrollSpec::default())
        .child(heading("rationale", t));
    let Some(pointer) = &node.rationale else {
        return body.child(
            text("no rationale")
                .font(type_::BODY)
                .color(t.base.text_secondary),
        );
    };
    let pointer_for_edit = pointer.clone();
    let node_for_edit = node.id.clone();
    body = body.child(
        row()
            .w_full()
            .items_center()
            .gap(8.0)
            .child(
                text(pointer.clone())
                    .font(type_::MONO_CAPTION)
                    .color(t.base.text_secondary)
                    .truncate()
                    .grow(1.0),
            )
            .child(toolbar_button("edit", t).key("edit-rationale").on_press(
                move |s: &mut AppState, tx: &mut rune::Tx| {
                    if s.should_open_fact_diff(&node_for_edit) {
                        crate::background::start_diff_text(
                            s,
                            &node_for_edit,
                            &pointer_for_edit,
                            "rationale",
                        );
                    } else {
                        super::editor_pane::open_rationale(s, &pointer_for_edit, tx);
                    }
                },
            )),
    );
    let prose = if state.diff.open || state.on_revision_basis() {
        // A revision basis (and any diff overlay) reads prose from the
        // answered comparison's snapshots: the `to` side, or the `from` side
        // for a card only that side has.
        diff_rationale(state, node)
    } else {
        state.rationale_prose(node).cloned()
    };
    match &prose {
        Some(Ok(prose)) => body.child(
            text(prose.clone())
                .font(type_::BODY.mono())
                .color(t.base.text)
                .selectable(true)
                .w_full(),
        ),
        Some(Err(error)) => body.child(
            text(error.clone())
                .font(type_::MONO_CAPTION)
                .color(t.danger),
        ),
        None => body.child(
            text("rationale not loaded")
                .font(type_::MONO_CAPTION)
                .color(t.base.text_secondary),
        ),
    }
}

fn meta_row(label: &str, value: usize, t: &Theme) -> El {
    row()
        .w_full()
        .items_center()
        .gap(8.0)
        .child(text(label).font(type_::LABEL).color(t.base.text_secondary))
        .child(
            text(value.to_string())
                .font(type_::MONO_CAPTION)
                .color(t.base.text),
        )
}

/// Bottom status bar: store identity (or load error), read-only scope warning,
/// transient notices and the drawer toggle.
pub fn status_bar(state: &AppState, t: &Theme) -> El {
    let identity = if state.model.is_some() {
        store_name(state)
    } else if let Some(error) = &state.load_error {
        error.clone()
    } else {
        "no store loaded".to_string()
    };

    row()
        .w_full()
        .h(STATUS_H)
        .px(12.0)
        .items_center()
        .gap(12.0)
        .fill(t.base.bg)
        .child(
            text(identity)
                .font(type_::MONO_CAPTION)
                .color(t.base.text_secondary)
                .truncate()
                .grow(1.0),
        )
        .child(if state.on_revision_basis() {
            text("read-only").font(type_::MONO_CAPTION).color(t.warn)
        } else {
            el().w(0.0)
        })
        .child(if state.agent.running || state.agent.starting {
            text("running agent")
                .font(type_::MONO_CAPTION)
                .color(t.warn)
        } else {
            el().w(0.0)
        })
        .child(if let Some(running) = &state.running {
            text(format!("running {running}…"))
                .font(type_::MONO_CAPTION)
                .color(t.warn)
        } else {
            el().w(0.0)
        })
        .child(if state.diff.open && state.diff.loading {
            text("computing diff")
                .font(type_::MONO_CAPTION)
                .color(t.base.text_secondary)
        } else {
            el().w(0.0)
        })
        .child(if let Some(toast) = &state.panels.toast {
            text(toast.clone())
                .font(type_::MONO_CAPTION)
                .color(t.accent)
        } else {
            el().w(0.0)
        })
        .child(
            toolbar_button(
                if state.panels.drawer_open {
                    "▾ drawer"
                } else {
                    "▴ drawer"
                },
                t,
            )
            .key("drawer-toggle")
            .on_press(|s: &mut AppState| {
                s.panels.drawer_open = !s.panels.drawer_open;
                if s.panels.drawer_open {
                    s.panels.drawer_tab = DrawerTab::Terminal;
                }
            }),
        )
}
