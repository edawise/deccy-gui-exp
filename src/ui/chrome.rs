//! Toolbar, rails and status bar.

use rune::tok::type_;
use rune::{col, el, row, text, text_input, Align, El, ScrollSpec};

use crate::app_state::{AppState, DrawerTab};

use super::theme::{Theme, STATUS_H};

/// Maximum width of the shared left overlay slot over the graph pane.
pub(crate) const OVERLAY_W: f32 = 300.0;
/// Minimum width the overlay may shrink to when the centre workspace is open.
const MIN_OVERLAY_W: f32 = 120.0;
/// Minimum centre workspace width reserved beside a shrunk overlay.
const MIN_WORKSPACE_W: f32 = 160.0;

/// Computed overlay width shared by the overlay slot and the centre gutters.
///
/// Plain history/Compare overlays clamp to the available canvas. When the
/// centre must also host a workspace (conflict mode or the text-diff viewer),
/// the overlay shrinks so the workspace keeps a usable minimum width.
pub(crate) fn overlay_width(state: &AppState, window_w: f32) -> f32 {
    let canvas_w = (window_w - state.panels.right_width - 5.0).max(1.0);
    let workspace_open = state.panels.conflict_mode || state.active_text().is_some();
    if workspace_open {
        OVERLAY_W.min((canvas_w - MIN_WORKSPACE_W).max(MIN_OVERLAY_W))
    } else {
        OVERLAY_W.min(canvas_w)
    }
}
use super::widgets::{
    button, compact_button, section_heading, status_text, tab_button, tooltip,
    tooltip_with_shortcut, ButtonVariant,
};

/// The store's display name (the last path component).
pub fn store_name(state: &AppState) -> String {
    state
        .root
        .file_name()
        .and_then(|name| name.to_str())
        .map(str::to_string)
        .unwrap_or_else(|| state.root.display().to_string())
}

/// Top toolbar: store folder, search, history/diff toggles, actions, filters,
/// settings, reload, and (only with manual card positions) reset.
pub fn toolbar(state: &AppState, t: &Theme, titlebar_inset: f32) -> El {
    let mut search = text_input(&state.panels.search_edit.edit, type_::BODY)
        .key("search")
        .label("search nodes")
        .single_line()
        .h(28.0)
        .grow(1.0)
        .min_w(0.0)
        .px(10.0)
        .radius(t.radius_md)
        .fill(t.surface)
        .placeholder("search nodes…", t.text_secondary)
        .color(t.text)
        .align_y(Align::Center)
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
    let history_active = state.panels.history_overlay_open
        && !state.diff.open
        && !state.panels.conflict_mode;
    let diff_active = state.diff.open;
    let actions_active = state.panels.actions_open;
    let filters_active = state.panels.filters_open;
    let toggle_variant = |active: bool| {
        if active {
            ButtonVariant::Primary
        } else {
            ButtonVariant::Ghost
        }
    };

    row()
        .w_full()
        .h(super::theme::TOOLBAR_H)
        .pl(12.0 + titlebar_inset.max(0.0))
        .pr(12.0)
        .items_center()
        .gap(8.0)
        .fill(t.base.bg)
        .child(
            row()
                .min_w(0.0)
                .grow(1.0)
                .items_center()
                .gap(8.0)
                .child(
                    text(store_name(state))
                        .key("store-name")
                        .font(t.text_body())
                        .color(t.text)
                        .truncate()
                        .min_w(0.0)
                        .grow(1.0),
                ),
        )
        .child(
            row()
                .min_w(0.0)
                .grow(1.0)
                .max_w(460.0)
                .items_center()
                .gap(8.0)
                .child(search),
        )
        .child({
            let conflicts = state.conflict_count();
            if conflicts > 0 || state.panels.conflict_mode {
                button(
                    &format!("conflicts {conflicts}"),
                    if state.panels.conflict_mode {
                        ButtonVariant::Primary
                    } else {
                        ButtonVariant::Danger
                    },
                    t,
                )
                .key("conflicts-button")
                .on_press(|s: &mut AppState| s.toggle_conflict_mode())
            } else {
                el().w(0.0)
            }
        })
        .child(tooltip_with_shortcut(
            button("history", toggle_variant(history_active), t)
                .key("history-button")
                .label("toggle history overlay")
                .on_press(|s: &mut AppState| {
                    s.panels.history_overlay_open = !s.panels.history_overlay_open;
                }),
            "toggle history overlay",
            "h",
            t,
        ))
        .child(tooltip_with_shortcut(
            button("diff", toggle_variant(diff_active), t)
                .key("diff-button")
                .label("toggle compare")
                .on_press(|s: &mut AppState| s.toggle_diff()),
            "toggle compare",
            "d",
            t,
        ))
        .child(
            button("actions ▾", toggle_variant(actions_active), t)
                .key("actions-button")
                .label("actions menu")
                .on_press(|s: &mut AppState| {
                    s.panels.actions_open = !s.panels.actions_open;
                    s.panels.filters_open = false;
                }),
        )
        .child(
            button(&filters_label, toggle_variant(filters_active), t)
                .key("filters-button")
                .label("filters menu")
                .on_press(|s: &mut AppState| {
                    s.panels.filters_open = !s.panels.filters_open;
                    s.panels.actions_open = false;
                }),
        )
        .child(tooltip(
            button("⚙", ButtonVariant::Icon, t)
                .key("settings-button")
                .label("settings")
                .on_press(|s: &mut AppState| {
                    s.panels.settings_open = !s.panels.settings_open;
                    s.panels.actions_open = false;
                    s.panels.filters_open = false;
                }),
            "settings",
            t,
        ))
        .child(tooltip(
            button("↻", ButtonVariant::Icon, t)
                .key("reload-button")
                .label("reload store")
                .on_press(|s: &mut AppState, _tx: &mut rune::Tx| s.request_reload()),
            "reload store",
            t,
        ))
        .child(if state.graph.positions.is_empty() {
            el().w(0.0)
        } else {
            button("reset", ButtonVariant::Secondary, t)
                .key("reset-button")
                .on_press(|s: &mut AppState| super::keys::reset_view(s))
        })
}

/// The shared left overlay slot: exactly one of the history overlay shell,
/// Compare, or the conflict list. It floats over the graph without shifting it.
pub fn overlay_slot(state: &AppState, t: &Theme, window_w: f32) -> Option<El> {
    let content = if state.diff.open {
        super::diff_pane::diff_pane(state, t)
    } else if state.panels.conflict_mode {
        super::conflict_pane::conflict_pane(state, t)
    } else if state.panels.history_overlay_open {
        super::history_overlay::history_overlay(state, t)
    } else {
        return None;
    };
    let slot = el().key("overlay-slot").absolute(0.0, 0.0);
    // The built-in editor owns the whole centre pane. Keep the overlay key
    // mounted for state continuity but collapse/clip it so it cannot cover the
    // editor header, path or code surface.
    if state.editor.open {
        return Some(
            slot.size(0.0, 0.0)
                .opacity(0.0)
                .clip_rounded(0.0)
                .child(content),
        );
    }
    let width = overlay_width(state, window_w);
    Some(
        slot.w(width)
            .max_w(width)
            .min_w(0.0)
            .h_full()
            .min_h(0.0)
            .hit()
            .on_press(|_: &mut AppState, _: &mut rune::Tx| {})
            .child(content),
    )
}

/// Right rail: Details/Rationale inspector for the selected node.
pub fn right_rail(state: &AppState, t: &Theme) -> El {
    let tab = state.panels.inspector.as_deref().unwrap_or("details");
    let tabs = row()
        .w_full()
        .items_center()
        .gap(4.0)
        .role("tablist")
        .label("inspector tabs")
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
        Some((node, model)) => {
            let mark = state.active_mark(&node.id);
            details_body(state, node, model, mark, t)
        }
        None => empty_inspector(t),
    };

    let rail = col()
        .w_full()
        .h_full()
        .gap(8.0)
        .padding(10.0)
        .fill(t.base.card)
        .child(tabs);
    // The status strip lives under the Details title only; the Rationale tab
    // already states missing/unset rationale in its own body.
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
    if node.bad.orphan {
        parts.push(("orphan".to_string(), t.warn));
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
        .min_w(0.0)
        .items_center()
        .flex_wrap()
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
    mark: Option<crate::diff_engine::Mark>,
    t: &Theme,
) -> El {
    let kind = match node.kind {
        deccy::record::Kind::Decision => "decision",
        deccy::record::Kind::Connector => "connector",
    };
    // Title first, then the status/warning strip, then the facts.
    let mut inspector = col()
        .key("inspector-details")
        .w_full()
        .min_w(0.0)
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
            .font(t.text_title())
            .color(t.text)
            .w_full()
            .min_w(0.0),
        );
    if let Some(strip) = warning_strip(node, mark, t) {
        inspector = inspector.child(strip);
    }
    inspector = inspector
        .child(
            row()
                .w_full()
                .items_center()
                .gap(8.0)
                .child(
                    text(format!("{kind} · {}", node.kind_type))
                        .font(type_::LABEL)
                        .color(t.base.text_secondary),
                ),
        )
        .child(
            row()
                .w_full()
                .min_w(0.0)
                .gap(8.0)
                .items_center()
                .child(
                    super::widgets::truncating(&node.id, t.text_caption(), t.text_secondary)
                        .key("inspector-id")
                        .grow(1.0),
                )
                .child(
                    compact_button("copy", ButtonVariant::Ghost, t)
                        .key("copy-id")
                        .label("copy node id")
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
                    super::widgets::truncating(&node.digest, t.text_caption(), t.text)
                        .key("inspector-digest")
                        .grow(1.0),
                ),
        )
        .child(el().w_full().h(1.0).fill(t.border));

    // Claims: the count, then every claimed path (click to open in the editor).
    let mut claims = col()
        .key("inspector-claims")
        .w_full()
        .min_w(0.0)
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
        let claim_label = claim.path.clone();
        claims = claims.child(
            row()
                .key(format!("claim-{}", claim.path))
                .w_full()
                .min_w(0.0)
                .h(22.0)
                .px(4.0)
                .radius(4.0)
                .gap(6.0)
                .items_center()
                .fill(rune::Color::TRANSPARENT)
                .hover_fill(t.hover)
                .press_fill(t.pressed)
                .focusable(true)
                .focus_ring(2.0, -2.0, t.accent)
                .cursor(rune::Cursor::Pointer)
                .role("button")
                .label(claim_label)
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
                        .font(t.text_caption())
                        .color(t.text)
                        .truncate()
                        .min_w(0.0)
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

    let findings = concise_findings(node, model);
    if !findings.is_empty() {
        inspector = inspector.child(section_heading("findings", t));
        for (line, is_problem) in findings {
            inspector = inspector.child(
                text(line)
                    .font(type_::MONO_CAPTION)
                    .color(if is_problem { t.danger } else { t.warn })
                    .w_full()
                    .min_w(0.0)
                    .wrap_anywhere(),
            );
        }
    }
    inspector
}

/// Findings that add detail beyond the status strip and claim/pin rows:
/// aggregate flags already shown there are dropped, the selected node's own
/// full id is removed, other node ids are abbreviated, and duplicates collapse.
fn concise_findings(
    node: &crate::model::VisNode,
    model: &crate::model::Model,
) -> Vec<(String, bool)> {
    let mut seen = std::collections::BTreeSet::new();
    let mut out = Vec::new();
    for index in &node.findings {
        let Some(finding) = model.findings.get(*index) else {
            continue;
        };
        if matches!(
            finding.code.as_str(),
            "no-rationale"
                | "orphan"
                | "missing_rationale"
                | "missing-rationale"
                | "missing_claim"
                | "missing-claim"
        ) {
            continue;
        }
        let mut line = finding.line.clone();
        let colon_prefix = format!("{}: ", finding.code);
        if let Some(rest) = line.strip_prefix(&colon_prefix) {
            line = rest.to_string();
        }
        if !node.id.is_empty() {
            line = line.replace(&node.id, "");
        }
        for (id, other) in model.nodes.iter() {
            if id != &node.id && line.contains(id.as_str()) {
                line = line.replace(id.as_str(), &other.short);
            }
        }
        for (id, ghost) in model.ghosts.iter() {
            if id != &node.id && line.contains(id.as_str()) {
                line = line.replace(id.as_str(), &ghost.short);
            }
        }
        let cleaned = line
            .lines()
            .map(|part| {
                let words: Vec<String> = part
                    .split_whitespace()
                    .map(|word| {
                        if word.len() == 32 && word.chars().all(|c| c.is_ascii_alphanumeric()) {
                            word.chars().take(8).collect()
                        } else {
                            word.to_string()
                        }
                    })
                    .collect();
                words.join(" ")
            })
            .filter(|part| !part.is_empty())
            .collect::<Vec<_>>()
            .join("\n");
        if cleaned.is_empty() {
            continue;
        }
        if seen.insert(cleaned.clone()) {
            out.push((cleaned, finding.level == crate::model::Level::Problem));
        }
    }
    out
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
        .min_w(0.0)
        .grow(1.0)
        .min_h(0.0)
        .gap(6.0)
        .scroll(ScrollSpec::default())
        .child(section_heading("rationale", t));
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
            .min_w(0.0)
            .items_center()
            .gap(8.0)
            .child(
                text(pointer.clone())
                    .font(t.text_caption())
                    .color(t.text_secondary)
                    .truncate()
                    .min_w(0.0)
                    .grow(1.0),
            )
            .child(compact_button("edit", ButtonVariant::Ghost, t).key("edit-rationale").label("edit rationale").on_press(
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
                .w_full()
                .min_w(0.0)
                .wrap_anywhere(),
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
        .min_w(0.0)
        .items_center()
        .gap(8.0)
        .child(
            text(label)
                .font(t.text_section())
                .color(t.text_secondary)
                .role("heading")
                .grow(1.0),
        )
        .child(super::widgets::count_label(value, t.text, t))
}

/// Bottom status bar: load error (when no store is loaded), read-only scope
/// warning, transient notices and the single drawer arrow toggle.
pub fn status_bar(state: &AppState, t: &Theme) -> El {
    let load_state = if state.model.is_some() {
        None
    } else if let Some(error) = &state.load_error {
        Some(error.clone())
    } else {
        Some("no store loaded".to_string())
    };

    row()
        .w_full()
        .h(STATUS_H)
        .px(12.0)
        .items_center()
        .gap(12.0)
        .fill(t.base.bg)
        .child(match load_state {
            Some(label) => text(label)
                .font(type_::MONO_CAPTION)
                .color(t.base.text_secondary)
                .truncate()
                .min_w(0.0)
                .grow(1.0),
            None => el().grow(1.0),
        })
        .child(if state.on_revision_basis() {
            status_text("revision · read-only", t.warn, t)
        } else {
            el().w(0.0)
        })
        .child(if state.agent.running || state.agent.starting {
            status_text("running agent", t.warn, t)
        } else {
            el().w(0.0)
        })
        .child(if let Some(running) = &state.running {
            status_text(&format!("running {running}…"), t.warn, t)
        } else {
            el().w(0.0)
        })
        .child(if state.diff.open && state.diff.loading {
            status_text("computing diff", t.base.text_secondary, t)
        } else {
            el().w(0.0)
        })
        .child(if let Some(toast) = &state.panels.toast {
            status_text(toast, t.accent, t)
        } else {
            el().w(0.0)
        })
        .child(tooltip(
            compact_button(
                if state.panels.drawer_open { "▾" } else { "▴" },
                ButtonVariant::Ghost,
                t,
            )
            .key("drawer-toggle")
            .label(if state.panels.drawer_open {
                "close drawer"
            } else {
                "open drawer"
            })
            .on_press(|s: &mut AppState| {
                s.panels.drawer_open = !s.panels.drawer_open;
                if s.panels.drawer_open {
                    s.panels.drawer_tab = DrawerTab::Terminal;
                }
            }),
            if state.panels.drawer_open {
                "close drawer"
            } else {
                "open drawer"
            },
            t,
        ))
}
