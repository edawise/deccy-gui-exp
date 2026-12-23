//! Toolbar, rails and status bar.

use rune::tok::type_;
use rune::{col, el, row, text, text_input, El, ScrollSpec};

use crate::app_state::{AppState, DrawerTab};

use super::theme::{Theme, STATUS_H};
use super::widgets::{badge, heading, icon_button, toolbar_button};

/// The store's display name (the last path component).
pub fn store_name(state: &AppState) -> String {
    state
        .root
        .file_name()
        .and_then(|name| name.to_str())
        .map(str::to_string)
        .unwrap_or_else(|| state.root.display().to_string())
}

/// Top toolbar: title/store, search, actions, filters, settings, reload, reset.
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
        .child(
            toolbar_button("reset", t)
                .key("reset-button")
                .on_press(|s: &mut AppState| super::keys::reset_view(s)),
        )
}

/// Left rail: the visible node list in store order.
pub fn left_rail(state: &AppState, t: &Theme) -> El {
    if state.diff.open {
        return super::diff_pane::diff_pane(state, t);
    }
    if state.panels.conflict_mode {
        return super::conflict_pane::conflict_pane(state, t);
    }
    let ids = super::visible_ids(state);
    let shown: std::collections::BTreeSet<String> = ids.iter().cloned().collect();
    let query = state.panels.search.trim().to_lowercase();
    // Nodes present in the store but hidden by collapsed decisions: listed
    // quietly below the rail so a collapsed graph still says what it holds.
    let hidden: Vec<String> = super::store_order(state)
        .iter()
        .cloned()
        .filter(|id| !shown.contains(id))
        .filter(|id| {
            state
                .model
                .as_ref()
                .is_none_or(|model| state.panels.filters.matches(model, id))
        })
        .filter(|id| {
            query.is_empty()
                || state
                    .model
                    .as_ref()
                    .is_some_and(|model| super::node_matches(model, id, &query))
        })
        .collect();
    let selected = state.selection.primary().map(str::to_string);
    let mut list = col()
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .gap(1.0)
        .scroll(ScrollSpec::default());
    if ids.is_empty() {
        list = list.child(
            text(if state.model.is_some() {
                "no matching nodes"
            } else {
                "no nodes loaded"
            })
            .font(type_::BODY)
            .color(t.base.text_secondary)
            .padding(10.0),
        );
    }
    for id in ids.iter() {
        let Some(model) = &state.model else { continue };
        let Some(node) = model.nodes.get(id) else {
            continue;
        };
        let is_selected = selected.as_deref() == Some(id.as_str());
        let kind = match node.kind {
            deccy::record::Kind::Decision => "decision",
            deccy::record::Kind::Connector => "connector",
        };
        // Memoize each rail row so unrelated shell rebuilds (search typing,
        // canvas hover) do not recreate every row's text tree. Handlers only
        // capture the node id and read selection order from state.
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        use std::hash::{Hash, Hasher};
        is_selected.hash(&mut hasher);
        kind.hash(&mut hasher);
        node.short.hash(&mut hasher);
        node.title.hash(&mut hasher);
        node.bad.stale.hash(&mut hasher);
        node.bad.drift.hash(&mut hasher);
        let version = hasher.finish();
        list = list.child(rune::memo(format!("rail-{}", id), version, || {
            let press_id = id.clone();
            let mut flags = Vec::new();
            if node.bad.stale > 0 {
                flags.push(format!("stale {}", node.bad.stale));
            }
            if node.bad.drift > 0 {
                flags.push(format!("drift {}", node.bad.drift));
            }
            row()
                .w_full()
                .min_h(38.0)
                .px(8.0)
                .py(5.0)
                .gap(8.0)
                .items_center()
                .radius(5.0)
                .fill(if is_selected { t.selection } else { t.base.bg })
                .on_press(move |s: &mut AppState| {
                    let order = super::selectable_order(s);
                    s.selection.select_only(&press_id, &order);
                    s.graph.focused = Some(press_id.clone());
                    s.refresh_rationale_cache();
                })
                .child(
                    col()
                        .gap(1.0)
                        .grow(1.0)
                        .min_w(0.0)
                        .child(
                            row()
                                .gap(6.0)
                                .items_center()
                                .child(
                                    text(node.short.clone())
                                        .font(type_::MONO_CAPTION)
                                        .color(t.accent),
                                )
                                .child(
                                    text(kind)
                                        .font(type_::MONO_CAPTION)
                                        .color(t.base.text_secondary),
                                ),
                        )
                        .child(
                            text(if node.title.is_empty() {
                                "(untitled)".to_string()
                            } else {
                                node.title.clone()
                            })
                            .font(type_::BODY)
                            .color(t.base.text)
                            .truncate(),
                        ),
                )
                .child(if flags.is_empty() {
                    el().w(0.0)
                } else {
                    badge(&flags.join(" · "), t.warn, t)
                })
        }));
    }
    if !hidden.is_empty() {
        list = list.child(
            row()
                .w_full()
                .pt(6.0)
                .items_center()
                .gap(6.0)
                .child(heading("collapsed", t))
                .child(
                    text(format!("{}", hidden.len()))
                        .font(type_::MONO_CAPTION)
                        .color(t.base.text_secondary),
                ),
        );
        let expandable = state
            .model
            .as_ref()
            .map(crate::expansion::expandable_decisions)
            .unwrap_or_default();
        for id in hidden {
            let Some(model) = &state.model else {
                break;
            };
            let Some(node) = model.nodes.get(&id) else {
                continue;
            };
            let can_expand = expandable.contains(&id);
            let mut hasher = std::collections::hash_map::DefaultHasher::new();
            use std::hash::{Hash, Hasher};
            can_expand.hash(&mut hasher);
            node.short.hash(&mut hasher);
            node.title.hash(&mut hasher);
            let version = hasher.finish();
            list = list.child(rune::memo(format!("hidden-{id}"), version, || {
                let reveal_id = id.clone();
                let mut row = row()
                    .w_full()
                    .min_h(26.0)
                    .px(8.0)
                    .gap(6.0)
                    .items_center()
                    .radius(5.0)
                    .opacity(0.65)
                    .child(
                        text(node.short.clone())
                            .font(type_::MONO_CAPTION)
                            .color(t.base.text_secondary),
                    )
                    .child(
                        text(if node.title.is_empty() {
                            "(untitled)".to_string()
                        } else {
                            node.title.clone()
                        })
                        .font(type_::BODY)
                        .color(t.base.text_secondary)
                        .truncate(),
                    );
                if can_expand {
                    row = row.child(
                        el().key(format!("expand-{id}"))
                            .size(18.0, 18.0)
                            .radius(9.0)
                            .center()
                            .fill(t.raised)
                            .on_press(move |s: &mut AppState, _tx: &mut rune::Tx| {
                                let next = s.model.as_ref().map(|model| {
                                    let mut targets = std::collections::BTreeSet::new();
                                    targets.insert(reveal_id.clone());
                                    crate::expansion::reveal_for_search(model, &s.expansion, &targets)
                                });
                                if let Some(next) = next {
                                    s.expansion = next;
                                    s.rebuild_layout();
                                }
                            })
                            .child(text("+").font(type_::MONO_CAPTION).color(t.base.text)),
                    );
                }
                row
            }));
        }
    }

    col()
        .w_full()
        .h_full()
        .min_h(0.0)
        .fill(t.base.card)
        .child(super::history_pane::history_panel(state, t))
        .child(el().w_full().h(1.0).fill(t.border))
        .child(
            col()
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .gap(6.0)
                .padding(8.0)
                .child(
                    row()
                        .w_full()
                        .items_center()
                        .gap(8.0)
                        .child(heading("nodes", t))
                        .child(
                            text(format!(
                                "{}",
                                state.model.as_ref().map_or(0, |m| m.order.len())
                            ))
                            .font(type_::MONO_CAPTION)
                            .color(t.base.text_secondary),
                        ),
                )
                .child(list),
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
        let mark = state
            .active_result()
            .and_then(|result| result.marks.get(&node.id))
            .copied();
        rail = rail.child(warning_strip(node, mark, t));
    }
    rail.child(el().w_full().h(1.0).fill(t.border)).child(body)
}

/// The rationale prose for `node` from the answered diff's snapshots.
fn diff_rationale(
    state: &AppState,
    node: &crate::model::VisNode,
) -> Option<Result<String, String>> {
    let result = state.active_result()?;
    let entry = result
        .to_snapshot
        .node(&node.id)
        .or_else(|| result.from_snapshot.node(&node.id))?;
    match entry.node.record.rationale {
        Some(_) => Some(Ok(String::from_utf8_lossy(
            entry.node.rationale.as_deref().unwrap_or(&[]),
        )
        .into_owned())),
        None => None,
    }
}

/// The status strip under the inspector tabs: the selected node's warnings as
/// plain coloured text joined by `·` (amber for work items, red for problems,
/// muted for an absent rationale).
fn warning_strip(node: &crate::model::VisNode, mark: Option<crate::diff_engine::Mark>, t: &Theme) -> El {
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

    let mut strip = row()
        .key("inspector-status")
        .w_full()
        .items_center()
        .gap(4.0);
    if parts.is_empty() {
        return strip.child(
            text("no warnings")
                .font(type_::MONO_CAPTION)
                .color(t.base.text_secondary),
        );
    }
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
    strip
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
    col()
        .grow(1.0)
        .gap(4.0)
        .padding(4.0)
        .child(
            text("no node selected")
                .font(type_::BODY)
                .color(t.base.text_secondary),
        )
        .child(
            text("j / k to walk the store")
                .font(type_::MONO_CAPTION)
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
                    // In Compare or a history lens a claim path opens its
                    // content diff in the centre viewer; outside it opens the
                    // working-tree file.
                    if s.diff.open || s.active_result().is_some() {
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
                    badge(&flags.join(" · "), t.danger, t)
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
            pin_row = pin_row.child(badge(label, color, t));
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
                    super::editor_pane::open_rationale(s, &pointer_for_edit, tx);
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

/// Bottom status bar with the loaded counts, the toast slot and drawer toggle.
pub fn status_bar(state: &AppState, t: &Theme) -> El {
    let mut status = String::new();
    if let Some(model) = &state.model {
        let counts = &model.counts;
        status.push_str(&format!(
            "{} nodes · {} decisions · {} connectors",
            counts.nodes, counts.decisions, counts.connectors
        ));
        if counts.stale > 0 {
            status.push_str(&format!(" · {} stale", counts.stale));
        }
        if counts.drift > 0 {
            status.push_str(&format!(" · {} drift", counts.drift));
        }
        let problems = model
            .findings
            .iter()
            .filter(|finding| finding.level == crate::model::Level::Problem)
            .count();
        if problems > 0 {
            status.push_str(&format!(" · {problems} problems"));
        }
    } else if let Some(error) = &state.load_error {
        status.push_str(error);
    } else {
        status.push_str("no store loaded");
    }

    row()
        .w_full()
        .h(STATUS_H)
        .px(12.0)
        .items_center()
        .gap(12.0)
        .fill(t.base.bg)
        .child(super::history_pane::history_strip(state, t))
        .child(
            text(status)
                .font(type_::MONO_CAPTION)
                .color(t.base.text_secondary)
                .truncate()
                .grow(1.0),
        )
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
