//! Step-4 panels: pure search/filter/finding helpers plus toolbar and rail rendering.
//!
//! The helpers at the top are headless (no gpui types) and gated by the tests below; the
//! rendering section at the bottom consumes them to draw the chrome.

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;
use std::time::Duration;

use gpui::base::TestSupportExt as _;
use gpui::component::button::{Button, ButtonVariants as _}; use gpui::component::IconName;
use gpui::component::checkbox::Checkbox;
use gpui::component::dialog::Dialog;
// gpui-component 0.11 calls its single-line component `Input`; the app's name for
// the same control stays `TextInput`.
use gpui::component::menu::{ContextMenuExt, PopupMenuItem};
use gpui::component::popover::Popover;
use gpui::component::scroll::ScrollableElement as _;
use gpui::component::switch::Switch;
use gpui::component::tab::{Tab, TabBar};
use gpui::component::tag::{Tag, TagVariant};
use gpui::component::text::{TextView, TextViewStyle};
use gpui::component::{input::{Input as TextInput, Textarea}, label::Label};
use gpui::component::{
    Disableable as _, ElementExt as _, Selectable as _, Sizable as _, WindowExt as _,
};
use gpui::prelude::*;
use gpui::{
    div, font, px, rgb, relative, Anchor, AnyElement, App, Context, CursorStyle, Entity, Hsla,
    KeyDownEvent, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Rgba, ScrollDelta,
    ScrollEvent, StyledText, TextRun, Window,
};

use crate::graph_pane::neighbours;
use crate::model::{Level, Model};
use crate::settings;
use crate::terminal::{self, Session};
use crate::view::{CloseEditor, SaveEditor};

#[cfg(test)]
use crate::model::Finding;
use crate::theme;
use crate::view::AppView;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum DrawerTab {
    #[default]
    Terminal,
    Outputs,
    Agent,
}

const DRAWER_TABS: [DrawerTab; 3] = [
    DrawerTab::Terminal,
    DrawerTab::Outputs,
    DrawerTab::Agent,
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Filters {
    pub stale: bool,
    pub drift: bool,
    pub problems: bool,
}

impl Filters {
    pub fn any_active(&self) -> bool {
        self.stale || self.drift || self.problems
    }

    /// Number of active axes, for the toolbar's filters-menu badge.
    pub fn active_count(&self) -> usize {
        usize::from(self.stale) + usize::from(self.drift) + usize::from(self.problems)
    }

    /// Spotlight union: when no filter is active everything matches; otherwise a node matches if
    /// ANY active filter matches it. A node matches `problems` when any finding whose `node` is
    /// this id has `Level::Problem`; `stale`/`drift` use `VisNode.bad`.
    pub fn matches(&self, model: &Model, id: &str) -> bool {
        if !self.any_active() {
            return true;
        }
        let Some(node) = model.nodes.get(id) else {
            return false;
        };
        (self.stale && node.bad.stale > 0)
            || (self.drift && node.bad.drift > 0)
            || (self.problems
                && model.findings.iter().any(|finding| {
                    finding.level == Level::Problem && finding.node.as_deref() == Some(id)
                }))
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SearchState {
    pub query: String,
    pub active: bool,
}

impl SearchState {
    /// Empty the query and leave search mode.
    pub fn clear(&mut self) {
        self.query.clear();
        self.active = false;
    }

    pub fn is_empty(&self) -> bool {
        self.query.is_empty()
    }
}

/// Case-insensitive substring over: full id, title, kind_type, and every claim path.
/// An empty query matches every real node (not ghosts).
pub fn search_matches(model: &Model, query: &str) -> BTreeSet<String> {
    let needle = query.to_lowercase();
    model
        .order
        .iter()
        .filter(|id| {
            let Some(node) = model.nodes.get(*id) else {
                return false;
            };
            needle.is_empty()
                || node.id.to_lowercase().contains(&needle)
                || node.title.to_lowercase().contains(&needle)
                || node.kind_type.to_lowercase().contains(&needle)
                || node
                    .claims
                    .iter()
                    .any(|claim| claim.path.to_lowercase().contains(&needle))
        })
        .cloned()
        .collect()
}

/// `.deccy/<pointer>` as lossy UTF-8; `None` pointer -> Ok(None); read error -> Err with the path.
pub fn read_rationale(root: &Path, pointer: Option<&str>) -> Result<Option<String>, String> {
    let Some(pointer) = pointer else {
        return Ok(None);
    };
    let path = root.join(".deccy").join(pointer);
    let bytes = fs::read(&path)
        .map_err(|error| format!("{}: {error}", path.display()))?;
    Ok(Some(String::from_utf8_lossy(&bytes).into_owned()))
}

/// Next/previous id in a match list, wrapping; `None` current starts at the first (forward) or
/// last (backward). Empty list -> None. `matches` must be sorted (search_matches returns a set).
pub fn cycle_match(current: Option<&str>, matches: &[String], forward: bool) -> Option<String> {
    if matches.is_empty() {
        return None;
    }
    let next = match current.and_then(|id| matches.iter().position(|item| item == id)) {
        Some(index) if forward => (index + 1) % matches.len(),
        Some(index) => index.checked_sub(1).unwrap_or(matches.len() - 1),
        None if forward => 0,
        None => matches.len() - 1,
    };
    matches.get(next).cloned()
}

// ---------------------------------------------------------------------------------------------
// Rendering (gpui) — the chrome consumes the helpers above; no model or layout code lives here.

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum DetailTab {
    #[default]
    Details,
    Prose,
}

/// How strongly a node is dimmed: the strongest cause wins. Under the diff overlay an
/// unmarked node is `DiffDim` (0.25), a merely generic cause (search/filter/neighbourhood)
/// is `Dim` (0.55), and anything else is `Bright`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DimLevel {
    Bright,
    Dim,
    DiffDim,
}

/// Ids that stay bright when a node is selected. With connectors hidden they are gone from
/// the layout, so each one joins its two-hop neighbours (its premises and conclusions).
pub(crate) fn visible_neighbours(
    model: &Model,
    id: &str,
    hide_connectors: bool,
) -> BTreeSet<String> {
    let mut result = neighbours(model, id);
    if !hide_connectors {
        return result;
    }
    let is_connector = |neighbour: &str| {
        model
            .nodes
            .get(neighbour)
            .is_some_and(|node| node.kind == deccy::record::Kind::Connector)
    };
    let connectors = result
        .iter()
        .filter(|neighbour| is_connector(neighbour))
        .cloned()
        .collect::<Vec<_>>();
    for connector in connectors {
        result.remove(&connector);
        result.extend(neighbours(model, &connector));
    }
    result.retain(|neighbour| neighbour == id || !is_connector(neighbour));
    result.insert(id.to_string());
    result
}

/// The strongest dimming level for one real node. An answered overlay dims every unmarked
/// id outside the selected neighbourhood to `DiffDim`, and so does falling outside the
/// selected neighbourhood on its own; a marked id under the overlay stays bright even
/// outside that neighbourhood, and generic causes (search/filter miss inside the
/// neighbourhood, or with no selection) fall back to `Dim`.
pub(crate) fn dim_level(view: &AppView, model: &Model, id: &str) -> DimLevel {
    let search_miss = !view.search.is_empty()
        && !search_matches(model, &view.search.query).contains(id);
    let filter_miss = view.filters.any_active() && !view.filters.matches(model, id);
    let selected_ids = view.selected_ids();
    let neighbourhood = if selected_ids.is_empty() {
        None
    } else {
        let mut union = BTreeSet::new();
        for selected in &selected_ids {
            union.extend(visible_neighbours(model, selected, view.hide_connectors));
        }
        Some(union)
    };
    let outside = neighbourhood.as_ref().is_some_and(|set| !set.contains(id));
    let inside = neighbourhood.as_ref().is_some_and(|set| set.contains(id));
    let overlay_on = view
        .lens_diff()
        .is_some_and(|diff| diff.overlay && diff.result.is_some());
    let marked = diff_mark(view, id).is_some();
    if (overlay_on && !marked && !inside) || (outside && !(overlay_on && marked)) {
        return DimLevel::DiffDim;
    }
    let neighbour_miss = outside && !(overlay_on && marked);
    if search_miss || filter_miss || neighbour_miss {
        DimLevel::Dim
    } else {
        DimLevel::Bright
    }
}

/// True when a real node should drop in opacity: any level other than `Bright`. The mark is
/// read through `diff_mark` here too because `dim_level` keys the overlay cause on it.
pub(crate) fn node_dimmed(view: &AppView, model: &Model, id: &str) -> bool {
    let marked = diff_mark(view, id).is_some();
    debug_assert!(marked == diff_mark(view, id).is_some());
    dim_level(view, model, id) != DimLevel::Bright
}

/// How much an edge's colour alpha scales under the diff overlay: full when the overlay is
/// off, no comparison has answered, either endpoint is removed, or both endpoints are
/// marked; [`theme::DIFF_EDGE_ONE_MARKED_ALPHA`] when exactly one endpoint is marked; and
/// [`theme::DIFF_EDGE_DIM_ALPHA`] when neither is.
pub(crate) fn diff_edge_alpha(view: &AppView, from: &str, to: &str) -> f32 {
    let overlay_on = view
        .lens_diff()
        .is_some_and(|diff| diff.overlay && diff.result.is_some());
    if !overlay_on {
        return 1.0;
    }
    let removed = |id: &str| diff_mark(view, id) == Some(crate::diff_engine::Mark::Removed);
    if removed(from) || removed(to) {
        return 1.0;
    }
    match (diff_mark(view, from).is_some(), diff_mark(view, to).is_some()) {
        (true, true) => 1.0,
        (true, false) | (false, true) => theme::DIFF_EDGE_ONE_MARKED_ALPHA,
        (false, false) => theme::DIFF_EDGE_DIM_ALPHA,
    }
}

/// Real (non-ghost) search hits get the accent ring; selection rings are applied by the pane.
pub(crate) fn search_ring(view: &AppView, model: &Model, id: &str) -> bool {
    !view.search.is_empty() && search_matches(model, &view.search.query).contains(id)
}

/// Ghosts have no searchable or filterable fields, so any active query/filter dims them;
/// the overlay dims them too, since a ghost is never a node the comparison could mark.
pub(crate) fn ghost_dimmed(view: &AppView) -> bool {
    let lens = view.diff.as_ref().or(view.history_lens.as_ref());
    !view.search.is_empty() || view.filters.any_active() || lens.is_some_and(|diff| diff.overlay)
}

/// The diff mark of one id, or `None` when diff mode is off, its overlay is off, no result has
/// arrived, or the id carries no mark.
pub(crate) fn diff_mark(view: &AppView, id: &str) -> Option<crate::diff_engine::Mark> {
    view.lens_diff()
        .filter(|diff| diff.overlay)
        .and_then(|diff| diff.result.as_ref())
        .and_then(|result| result.marks.get(id).copied())
}

/// The diff mark of one drawn edge, with priority Removed > Added > Changed.
///
/// Removed: a removed pin matches this edge, or either endpoint is Removed.
/// Added: an added pin matches, or either endpoint is Added.
/// Changed: only a repinned pin matching this edge (an endpoint merely marked
/// Changed does not mark the edge). A self-pair is never marked. When there is
/// no direct mark and connectors are hidden, the walk through connector-only
/// hops to `to` lets a condensed edge inherit a Removed/Added intermediate
/// connector's mark (or a pin change on it) at the same priority.
pub(crate) fn diff_edge_mark(
    view: &AppView,
    from: &str,
    to: &str,
) -> Option<crate::diff_engine::Mark> {
    use crate::diff_engine::Mark;
    if from == to {
        return None;
    }
    // Answered overlay only: `diff_mark` already returns None otherwise, and the
    // pin scan below likewise needs the answered result.
    let result = view
        .lens_diff()
        .filter(|diff| diff.overlay)
        .and_then(|diff| diff.result.as_ref());
    let Some(result) = result else {
        return None;
    };
    let mut removed = false;
    let mut added = false;
    let mut changed = false;
    // Endpoint marks: Removed/Added count; a merely Changed endpoint does not.
    for endpoint in [from, to] {
        match diff_mark(view, endpoint) {
            Some(Mark::Removed) => removed = true,
            Some(Mark::Added) => added = true,
            _ => {}
        }
    }
    // Pin marks: the NodeChange's id is the connector; a Head pin is the edge
    // connector -> target, a Tail pin is target -> connector.
    let pin_mark_on = |edge_from: &str, edge_to: &str,
                       removed: &mut bool,
                       added: &mut bool,
                       changed: &mut bool| {
        for change in &result.graph.changed {
            let connector = change.id.as_str();
            for pin in &change.pins {
                let target = pin.id();
                let (pin_from, pin_to) = match pin.end() {
                    deccy::diff::End::Head => (connector, target),
                    deccy::diff::End::Tail => (target, connector),
                };
                if pin_from == edge_from && pin_to == edge_to {
                    match pin {
                        deccy::diff::PinChange::Removed { .. } => *removed = true,
                        deccy::diff::PinChange::Added { .. } => *added = true,
                        deccy::diff::PinChange::Repinned { .. } => *changed = true,
                    }
                }
            }
        }
    };
    pin_mark_on(from, to, &mut removed, &mut added, &mut changed);
    if !removed && view.hide_connectors {
        if let Some(model) = view.model.as_ref() {
            // Walk model edges from `from` through connector-only intermediates
            // to `to`; collect Removed/Added node marks (or pin changes) of
            // intermediates on any successful path, plus pin marks of each hop.
            let is_connector = |id: &str| {
                model
                    .nodes
                    .get(id)
                    .is_some_and(|node| node.kind == deccy::record::Kind::Connector)
            };
            let mut stack: Vec<(String, Vec<String>)> = vec![(from.to_string(), vec![from.to_string()])];
            while let Some((current, path)) = stack.pop() {
                for edge in &model.edges {
                    if edge.from != current {
                        continue;
                    }
                    let next = edge.to.as_str();
                    if next == to {
                        // A successful condensed path: every intermediate (all nodes
                        // between the endpoints) contributes its Removed/Added
                        // mark (a merely Changed one contributes nothing, exactly
                        // like a Changed endpoint), and every hop contributes any
                        // pin change recorded on it.
                        for intermediate in &path[1..] {
                            match diff_mark(view, intermediate) {
                                Some(Mark::Removed) => removed = true,
                                Some(Mark::Added) => added = true,
                                _ => {}
                            }
                        }
                        for hop in path.windows(2) {
                            pin_mark_on(&hop[0], &hop[1], &mut removed, &mut added, &mut changed);
                        }
                        pin_mark_on(&current, to, &mut removed, &mut added, &mut changed);
                    } else if is_connector(next) && !path.iter().any(|seen| seen == next) {
                        let mut next_path = path.clone();
                        next_path.push(next.to_string());
                        stack.push((next.to_string(), next_path));
                    }
                }
            }
        }
    }
    if removed {
        Some(Mark::Removed)
    } else if added {
        Some(Mark::Added)
    } else if changed {
        Some(Mark::Changed)
    } else {
        None
    }
}

#[derive(Debug, Clone, Copy)]
enum FilterKey {
    Stale,
    Drift,
    Problems,
}

impl FilterKey {
    fn get(self, filters: &Filters) -> bool {
        match self {
            FilterKey::Stale => filters.stale,
            FilterKey::Drift => filters.drift,
            FilterKey::Problems => filters.problems,
        }
    }

    fn toggle(self, filters: &mut Filters) {
        match self {
            FilterKey::Stale => filters.stale = !filters.stale,
            FilterKey::Drift => filters.drift = !filters.drift,
            FilterKey::Problems => filters.problems = !filters.problems,
        }
    }
}


fn badge(text: impl Into<gpui::SharedString>, color: gpui::Rgba) -> AnyElement {
    let mut background = color;
    background.a = 0.18;
    let mut border = color;
    border.a = 0.;
    Tag::new()
        .small()
        .with_variant(TagVariant::Custom {
            color: background.into(),
            foreground: color.into(),
            border: border.into(),
        })
        .child(text.into())
        .into_any_element()
}

fn section(text: &str) -> AnyElement {
    div()
        .pt_2()
        .pb_1()
        .text_size(px(theme::TEXT_SMALL))
        .text_color(*theme::MUTED)
        .child(text.to_string())
        .into_any_element()
}

pub(crate) fn render_toolbar(view: &mut AppView, cx: &mut Context<AppView>) -> AnyElement {
    // The component owns text editing (including word deletion); the Change subscriber
    // mirrors its value into `view.search`. The handlers here only own focus and chrome.
    // `Input` renders text and handles editing but is not itself interactive, so the
    // surrounding frame carries the compact 180×28 look and the focus/key routing.
    let field = div()
        .id("search-field")
        .w(px(180.))
        .h(px(28.))
        .flex()
        .items_center()
        .px_2()
        .rounded(px(4.))
        .bg(*theme::BACKGROUND)
        .border_1()
        .border_color(if view.search.active {
            *theme::ACCENT
        } else {
            *theme::BORDER
        })
        .on_mouse_down(MouseButton::Left, cx.listener(|view, _, window, cx| {
            // This handler stops propagation, so clear state the root handler cannot see.
            view.card_drag = None;
            view.filters_open = false;
            view.terminal_focused = false;
            view.focus_search(window, cx);
            cx.stop_propagation();
            cx.notify();
        }))
        .on_key_down(cx.listener(|view, event: &KeyDownEvent, window, cx| {
            if view.editor.is_some() || view.terminal_focused {
                return;
            }
            match event.keystroke.key.as_str() {
                "escape" => {
                    view.close_search(window, cx);
                    cx.stop_propagation();
                }
                // `InputEvent::PressEnter` cycles the matches; stop the root from doing it twice.
                "enter" => cx.stop_propagation(),
                _ => {}
            }
        }))
        .child(
            TextInput::new(&view.search_input)
                .appearance(false)
                .with_size(px(28.))
                .w_full()
                .text_size(px(theme::TEXT_SMALL)),
        );

    let view_entity = cx.entity();
    let settings_view = view_entity.clone();
    let settings_button = Button::new("settings-button")
        .icon(IconName::Settings)
        .tooltip("Open settings (⌘, — graph view)")
        .ghost()
        .outline()
        .small()
        .selected(view.settings_open)
        .toggled(view.settings_open)
        .text_color(*theme::TEXT)
        // The press stops at the button; the click opens the component dialog.
        .on_mouse_down(MouseButton::Left, cx.listener(|_, _, _, cx| cx.stop_propagation()))
        .on_click(move |_, window, cx| {
            settings_view
                .update(cx, |view, cx| view.toggle_settings(window, cx));
        });
    let reload_view = view_entity.clone();
    let reset_view = view_entity.clone();
    let conflicts_view = view_entity.clone();
    let conflict_count = view
        .model
        .as_ref()
        .map(crate::conflict_view::count)
        .unwrap_or(0);
    let conflicts_open = view.conflict_view.open;
    let conflicts_button = Button::new("conflicts-toggle")
        .label(format!("conflicts {conflict_count}"))
        .tooltip("Toggle conflicts (c)")
        .ghost()
        .outline()
        .small()
        .selected(conflicts_open)
        .toggled(conflicts_open)
        .text_color(if conflict_count > 0 {
            *theme::DANGER
        } else {
            *theme::MUTED
        })
        .on_click(move |_, _, cx| {
            conflicts_view.update(cx, |view, cx| view.toggle_conflicts(cx));
        });

    let mut actions = div()
        .flex()
        .items_center()
        .gap_3()
        .child(field)
        .child(render_actions_menu(view, cx))
        .child(render_filters_menu(view, cx))
        .child(settings_button)
        .child(
            Button::new("reload")
                .icon(IconName::RotateCw)
                .tooltip("Reload the store (r) — graph view")
                .ghost()
                .outline()
                .small()
                .on_click(move |_, _, cx| {
                    reload_view.update(cx, |view, cx| view.reload(cx));
                }),
        );
    if conflict_count > 0 || conflicts_open {
        actions = actions.child(conflicts_button);
    }
    if !view.positions.is_empty() {
        actions = actions.child(
            Button::new("reset-layout")
                .label("reset")
                .tooltip("Reset the moved card positions")
                .ghost()
                .outline()
                .small()
                .text_color(*theme::MUTED)
                .on_click(move |_, _, cx| {
                    reset_view.update(cx, |view, cx| view.reset_positions(cx));
                }),
        );
    }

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
                        .child(view.store_label()),
                ),
        )
        .child(actions)
        .into_any_element()
}

/// Controlled component popover holding the independent filter toggles. The
/// button is its trigger, so the popover owns opening, outside dismissal and
/// propagation; `view.filters_open` remains the state the rest of the app reads.
pub(crate) fn render_filters_menu(
    view: &mut AppView,
    cx: &mut Context<AppView>,
) -> AnyElement {
    let active = view.filters.active_count();
    let label = if active > 0 {
        format!("filters {active}")
    } else {
        "filters".to_string()
    };
    let rows = [
        ("filter-stale", "stale", FilterKey::Stale, view.filters.stale),
        ("filter-drift", "drift", FilterKey::Drift, view.filters.drift),
        ("filter-problems", "problems", FilterKey::Problems, view.filters.problems),
    ];
    let view_entity = cx.entity();
    let filters_button = Button::new("filters-menu")
        .label(label)
        .tooltip("Filter the graph by stale, drift and problems")
        .ghost()
        .outline()
        .small()
        .dropdown_caret(true)
        .selected(active > 0 || view.filters_open)
        .open(view.filters_open)
        .toggled(view.filters_open)
        .aria_expanded(view.filters_open)
        .text_color(if active > 0 { *theme::ACCENT } else { *theme::TEXT })
        .border_color(if active > 0 { *theme::ACCENT } else { *theme::BORDER });

    let popover_view = view_entity.clone();
    Popover::new("filters-popover")
        .anchor(Anchor::TopRight)
        .offset(px(4.))
        .open(view.filters_open)
        .trigger(filters_button)
        .on_open_change(move |open, _, cx| {
            let open = *open;
            popover_view
                .update(cx, move |view, cx| {
                    view.filters_open = open;
                    view.actions_open = false;
                    view.search.active = false;
                    view.terminal_focused = false;
                    cx.notify();
                });
        })
        .content(move |_, _, _| {
            let mut menu = div()
                .w(px(180.))
                .flex()
                .flex_col()
                .gap(px(4.));
            for (id, label, key, checked) in rows {
                let row_view = view_entity.clone();
                menu = menu.child(
                    Checkbox::new(id)
                        .label(label)
                        .checked(checked)
                        .small()
                        .on_click(move |requested, _, cx| {
                            let requested = *requested;
                            cx.stop_propagation();
                            row_view
                                .update(cx, move |view, cx| {
                                    // The checkbox reports the requested value; apply it
                                    // through the same filter axis the pure helpers use.
                                    if requested != key.get(&view.filters) {
                                        FilterKey::toggle(key, &mut view.filters);
                                    }
                                    view.search.active = false;
                                    view.terminal_focused = false;
                                    cx.notify();
                                });
                        }),
                );
            }
            menu
        })
        .into_any_element()
}

/// Controlled component popover holding the node actions and the diff toggle. The
/// button is its trigger, so the popover owns opening and outside dismissal;
/// `view.actions_open` remains the state the rest of the app reads.
pub(crate) fn render_actions_menu(
    view: &mut AppView,
    cx: &mut Context<AppView>,
) -> AnyElement {
    let view_entity = cx.entity();
    let actions_button = Button::new("actions-menu")
        .label("actions")
        .tooltip("Actions for the selected node")
        .ghost()
        .outline()
        .small()
        .dropdown_caret(true)
        .selected(view.actions_open)
        .open(view.actions_open)
        .toggled(view.actions_open)
        .aria_expanded(view.actions_open)
        .text_color(*theme::TEXT);
    let popover_view = view_entity.clone();
    Popover::new("actions-popover")
        .anchor(Anchor::TopRight)
        .offset(px(4.))
        .open(view.actions_open)
        .trigger(actions_button)
        .on_open_change(move |open, _, cx| {
            let open = *open;
            popover_view.update(cx, move |view, cx| {
                view.actions_open = open;
                view.filters_open = false;
                view.search.active = false;
                view.terminal_focused = false;
                cx.notify();
            });
        })
        .content(move |_, _, cx| {
            let (
                model,
                selected,
                deccy_bin,
                action_task,
                agent_running,
                diff,
                working_tree,
                mutable,
                conflict_count,
                conflicts_open,
            ) = view_entity.read_with(cx, |view, _| {
                let deccy_bin = view.deccy_bin.clone();
                let action_task = view.action_task.as_ref().map(|_| ());
                let agent_running = view.agent_is_running();
                let diff = view.diff.as_ref().map(|_| ());
                let conflict_count = view
                    .model
                    .as_ref()
                    .map(crate::conflict_view::count)
                    .unwrap_or(0);
                (
                    view.model.clone(),
                    view.selected.clone(),
                    deccy_bin,
                    action_task,
                    agent_running,
                    diff,
                    view.shows_working_tree(),
                    view.can_mutate(),
                    conflict_count,
                    view.conflict_view.open,
                )
            });
            let mut menu = div().w(px(200.)).flex().flex_col().gap(px(4.));
            if model.is_none() {
                menu = menu.child(
                    div()
                        .text_size(px(theme::TEXT_SMALL))
                        .text_color(*theme::MUTED)
                        .child("no store loaded"),
                );
            } else if !working_tree {
                menu = menu.child(
                    div()
                        .text_size(px(theme::TEXT_SMALL))
                        .text_color(*theme::MUTED)
                        .child("this diff shows a revision — actions need the working tree"),
                );
            } else if let Some(model) = &model {
                let actions = crate::actions::available_actions(model, selected.as_deref());
                for (index, action) in actions.iter().enumerate() {
                    let chosen = action.clone();
                    let row_view = view_entity.clone();
                    menu = menu.child(
                        Button::new(("action", index))
                            .label(action.label())
                            .tooltip(action.label())
                            .ghost().outline().small()
                            .disabled(deccy_bin.is_none() || action_task.is_some() || agent_running || !mutable)
                            .on_click(move |_, _, cx| {
                                let chosen = chosen.clone();
                                row_view.update(cx, move |view, cx| {
                                    view.start_actions(vec![chosen.clone()], cx);
                                    view.actions_open = false;
                                    cx.notify();
                                });
                            }),
                    );
                }
                if deccy_bin.is_none() {
                    menu = menu.child(
                        div()
                            .text_size(px(theme::TEXT_SMALL))
                            .text_color(*theme::MUTED)
                            .child("deccy binary not found; set DECCY_BIN"),
                    );
                }
            }
            let diff_view = view_entity.clone();
            let diff_button = Button::new("diff-toggle")
                .label("diff")
                .tooltip("Toggle diff mode (d — graph view)")
                .ghost()
                .outline()
                .small()
                .selected(diff.is_some())
                .on_click(move |_, _, cx| {
                    diff_view.update(cx, |view, cx| {
                        view.toggle_diff(cx);
                        view.actions_open = false;
                        cx.notify();
                    });
                });
            let conflicts_view = view_entity.clone();
            let conflicts_button = Button::new("conflicts-menu-toggle")
                .label(format!("conflicts ({conflict_count})"))
                .tooltip("Toggle conflicts (c)")
                .ghost()
                .outline()
                .small()
                .selected(conflicts_open)
                .on_click(move |_, _, cx| {
                    conflicts_view.update(cx, |view, cx| {
                        view.toggle_conflicts(cx);
                        view.actions_open = false;
                        cx.notify();
                    });
                });
            let menu = menu.child(conflicts_button).child(diff_button);
            let expand_view = view_entity.clone();
            let menu = menu.child(
                Button::new("expand-all")
                    .label("expand all")
                    .tooltip("Expand all decisions")
                    .ghost().outline().small()
                    .disabled(diff.is_some() || model.is_none())
                    .on_click(move |_, _, cx| {
                        expand_view.update(cx, |view, cx| {
                            view.expand_all(cx);
                            view.actions_open = false;
                            cx.notify();
                        });
                    }),
            );
            let collapse_view = view_entity.clone();
            menu.child(
                Button::new("collapse-all")
                    .label("collapse all")
                    .tooltip("Collapse all decisions")
                    .ghost().outline().small()
                    .disabled(diff.is_some() || model.is_none())
                    .on_click(move |_, _, cx| {
                        collapse_view.update(cx, |view, cx| {
                            view.collapse_all(cx);
                            view.actions_open = false;
                            cx.notify();
                        });
                    }),
            )
        })
        .into_any_element()
}

/// Agent composer dialog: selected nodes, multiline note, command preview and inline errors.
pub(crate) fn render_agent_composer(view: Entity<AppView>, cx: &mut App) -> Dialog {
    let (note, rows, template, stored_error, blocker) = view.read_with(cx, |view, cx| {
        let note = view.agent_composer_note();
        let rows = view.agent_composer_rows();
        let template = view.agent_composer_command_template();
        let stored_error = view.agent_composer_error();
        let note_text = note
            .as_ref()
            .map(|note| note.read(cx).value().to_string())
            .unwrap_or_default();
        let selected = view.selected_ids().len();
        let blocker = crate::agent_ui::run_blocker(
            selected,
            &note_text,
            view.settings.agent.as_ref(),
            view.settings.agent_error.as_deref(),
            view.agent_is_running(),
            view.action_task.is_some(),
        );
        (note, rows, template, stored_error, blocker)
    });
    let error = blocker.clone().or(stored_error);
    let close_view = view.clone();
    let mut dialog = Dialog::new(cx)
        .title("ask agent")
        .w(px(480.))
        .centered()
        .overlay(true)
        .overlay_closable(true)
        .keyboard(true)
        .close_button(true)
        .on_close(move |_, _, cx| {
            let view = close_view.clone();
            cx.defer(move |cx| {
                view.update(cx, |view, cx| {
                    view.agent_composer = None;
                    view.terminal_focused = false;
                    cx.notify();
                });
            });
        });
    if rows.is_empty() {
        dialog = dialog.child(
            div()
                .text_size(px(theme::TEXT_SMALL))
                .text_color(*theme::MUTED)
                .child("no nodes selected"),
        );
    }
    for (index, row) in rows.iter().enumerate() {
        let id = row.id.clone();
        let remove_view = view.clone();
        dialog = dialog.child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap_2()
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .child(
                            Label::new(row.short.clone())
                                .font_family("Menlo")
                                .text_size(px(theme::TEXT_MONO))
                                .text_color(*theme::MUTED),
                        )
                        .child(
                            Label::new(row.title.clone())
                                .text_size(px(theme::TEXT_SMALL))
                                .text_color(*theme::TEXT),
                        ),
                )
                .child(
                    Button::new(("agent-remove", index))
                        .label("×")
                        .tooltip("Remove this node from the agent prompt")
                        .ghost()
                        .small()
                        .on_click(move |_, _, cx| {
                            let id = id.clone();
                            remove_view.update(cx, |view, cx| {
                                view.select_toggle(id, cx);
                                cx.notify();
                            });
                        }),
                ),
        );
    }
    if let Some(note) = &note {
        dialog = dialog.child(Textarea::new(note).h(px(120.)).w_full());
    }
    if let Some(template) = &template {
        dialog = dialog.child(
            div()
                .font_family("Menlo")
                .text_size(px(theme::TEXT_MONO))
                .text_color(*theme::MUTED)
                .child(format!("command: {template}")),
        );
    }
    if let Some(error) = &error {
        dialog = dialog.child(
            div()
                .text_size(px(theme::TEXT_SMALL))
                .text_color(*theme::DANGER)
                .child(error.clone()),
        );
    }
    let can_run = blocker.is_none() && note.is_some();
    let cancel_view = view.clone();
    let run_view = view;
    dialog = dialog.child(
        div()
            .flex()
            .justify_end()
            .gap_2()
            .child(
                Button::new("agent-cancel")
                    .label("cancel")
                    .tooltip("Close the agent composer without running")
                    .ghost()
                    .small()
                    .on_click(move |_, window, cx| {
                        let view = cancel_view.clone();
                        view.update(cx, |view, cx| view.close_agent_composer(window, cx));
                    }),
            )
            .child(
                Button::new("agent-run")
                    .label("run agent")
                    .tooltip("Run the configured agent on the selected nodes")
                    .primary()
                    .small()
                    .disabled(!can_run || blocker.is_some())
                    .on_click(move |_, window, cx| {
                        let view = run_view.clone();
                        view.update(cx, |view, cx| {
                            let _ = view.submit_agent(window, cx);
                        });
                    }),
            ),
    );
    dialog
}

/// Session-only settings dialog. The dialog shell owns the dimmed backdrop, Escape and
/// backdrop dismissal; every close path writes `settings_open = false` through `on_close`.
pub(crate) fn render_settings(view: Entity<AppView>, cx: &mut App) -> Dialog {
    let hide_connectors = view.read(cx).hide_connectors;
    let group_by_type = view.read(cx).group_by_type;
    let group_layout = view.read(cx).group_layout;
    let settings_command_input = view.read(cx).settings_command_input();
    let settings_command_error = view.read(cx).settings_command_error();
    let close_view = view.clone();
    let switch_view = view.clone();
    let group_switch_view = view.clone();
    let lanes_view = view.clone();
    let clusters_view = view.clone();
    let file_view = view.clone();
    let footer_view = view.clone();
    let command_save_view = view.clone();
    let command_focus_view = view.clone();
    let mut command_field = div()
        .id("setting-agent-command")
        .w_full()
        .h(px(28.))
        .flex()
        .items_center()
        .px_2()
        .rounded(px(4.))
        .bg(*theme::BACKGROUND)
        .border_1()
        .border_color(*theme::BORDER)
        .on_click(move |_, window, cx| {
            let view = command_focus_view.clone();
            cx.stop_propagation();
            view.update(cx, |view, cx| view.focus_settings_command(window, cx));
        });
    if let Some(input) = settings_command_input.as_ref() {
        command_field = command_field.child(
            TextInput::new(input)
                .appearance(false)
                .with_size(px(28.))
                .w_full()
                .text_size(px(theme::TEXT_SMALL)),
        );
    }
    let mut command_section = div()
        .flex()
        .flex_col()
        .gap_1()
        .child(
            div()
                .text_size(px(theme::TEXT_SMALL))
                .text_color(*theme::TEXT)
                .child("agent command"),
        )
        .child(command_field)
        .child(
            div()
                .text_size(px(theme::TEXT_SMALL))
                .text_color(*theme::MUTED)
                .child("Shell-like quoting only; leave empty to disable the agent, or use {prompt} for the prompt argument."),
        );
    if let Some(error) = settings_command_error {
        command_section = command_section.child(
            div()
                .text_size(px(theme::TEXT_SMALL))
                .text_color(*theme::DANGER)
                .child(error),
        );
    }
    command_section = command_section.child(
        div().flex().justify_end().child(
            Button::new("setting-agent-command-save")
                .label("save command")
                .tooltip("Save the agent command to .deccy/settings.json")
                .ghost()
                .small()
                .on_click(move |_, _, cx| {
                    let view = command_save_view.clone();
                    cx.stop_propagation();
                    view.update(cx, |view, cx| {
                        let _ = view.save_settings_command(cx);
                    });
                }),
        ),
    );
    Dialog::new(cx)
        .title("settings")
        .w(px(480.))
        .centered()
        .overlay(true)
        .overlay_closable(true)
        .keyboard(true)
        .close_button(true)
        // Settings saves explicitly; Enter in the command field must not confirm-close
        // the dialog (and hide inline errors) through the dialog's default Confirm.
        .on_ok(|_, _, _| false)
        .on_close(move |_, _, cx| {
            let view = close_view.clone();
            // Defer so closing the dialog never re-enters its own render/update.
            cx.defer(move |cx| {
                view.update(cx, |view, cx| {
                    view.settings_open = false;
                    view.clear_settings_command_state();
                    view.terminal_focused = false;
                    cx.notify();
                });
            });
        })
        .child(
            Switch::new("setting-hide-connectors")
                .label("hide connectors")
                .checked(hide_connectors)
                .small()
                .on_click(move |_, _, cx| {
                    let view = switch_view.clone();
                    cx.stop_propagation();
                    view.update(cx, |view, cx| {
                        view.terminal_focused = false;
                        view.toggle_hide_connectors(cx);
                    });
                }),
        )
        .child(
            Switch::new("setting-group-by-type")
                .label("group nodes by type")
                .checked(group_by_type)
                .small()
                .on_click(move |_, _, cx| {
                    let view = group_switch_view.clone();
                    cx.stop_propagation();
                    view.update(cx, |view, cx| {
                        view.terminal_focused = false;
                        view.toggle_group_by_type(cx);
                    });
                }),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap_3()
                .child(
                    Button::new("group-layout-lanes")
                        .label("lanes")
                        .tooltip("Arrange grouped nodes in aligned type lanes")
                        .ghost()
                        .small()
                        .selected(group_layout == settings::GroupLayout::Lanes)
                        .on_click(move |_, _, cx| {
                            let view = lanes_view.clone();
                            cx.stop_propagation();
                            view.update(cx, |view, cx| {
                                view.terminal_focused = false;
                                view.set_group_layout(settings::GroupLayout::Lanes, cx);
                            });
                        }),
                )
                .child(
                    Button::new("group-layout-clusters")
                        .label("clusters")
                        .tooltip("Arrange grouped nodes in compact type clusters")
                        .ghost()
                        .small()
                        .selected(group_layout == settings::GroupLayout::Clusters)
                        .on_click(move |_, _, cx| {
                            let view = clusters_view.clone();
                            cx.stop_propagation();
                            view.update(cx, |view, cx| {
                                view.terminal_focused = false;
                                view.set_group_layout(settings::GroupLayout::Clusters, cx);
                            });
                        }),
                ),
        )
        .child(command_section)
        .child(
            div()
                .flex()
                .items_center()
                .gap_3()
                .child(
                    Button::new("open-settings-file")
                        .label("open settings.json")
                        .tooltip("Open settings.json in the editor")
                        .ghost()
                        .small()
                        .on_click(move |_, window, cx| {
                            let view = file_view.clone();
                            cx.stop_propagation();
                            window.close_dialog(cx);
                            view.update(cx, move |view, cx| {
                                let path = settings::path(&view.root);
                                if !path.exists() {
                                    if let Some(parent) = path.parent() {
                                        let _ = fs::create_dir_all(parent);
                                    }
                                    if let Err(error) =
                                        fs::write(&path, settings::render(&view.settings))
                                    {
                                        view.notice = Some(format!(
                                            "could not create {}: {error}",
                                            path.display()
                                        ));
                                    }
                                }
                                view.settings_open = false;
                                view.clear_settings_command_state();
                                view.terminal_focused = false;
                                view.open_editor(path, window, cx);
                                cx.notify();
                            });
                        }),
                )
                .child(
                    Button::new("settings-close")
                        .label("close")
                        .tooltip("Close the settings dialog")
                        .ghost()
                        .small()
                        .on_click(move |_, window, cx| {
                            let view = footer_view.clone();
                            cx.stop_propagation();
                            window.close_dialog(cx);
                            view.update(cx, |view, cx| {
                                view.settings_open = false;
                                view.clear_settings_command_state();
                                view.terminal_focused = false;
                                cx.notify();
                            });
                        }),
                ),
        )
}

fn kind_label(kind: deccy::record::Kind) -> String {
    format!("{kind:?}").to_lowercase()
}

fn pin_lines(model: &Model, pins: &[crate::model::PinRow]) -> Vec<AnyElement> {
    pins.iter()
        .map(|pin| {
            let short = model.nodes.get(&pin.target).map_or_else(
                || pin.target.chars().take(8).collect::<String>(),
                |node| node.short.clone(),
            );
            let mut row = div()
                .flex()
                .items_center()
                .gap_2()
                .font_family("Menlo")
                .text_size(px(theme::TEXT_MONO))
                .text_color(*theme::TEXT)
                .child(short);
            if pin.stale.is_some() {
                row = row.child(badge("stale", *theme::WARN));
            }
            if pin.unpinned {
                row = row.child(badge("unpinned", *theme::WARN));
            }
            if pin.dangling {
                row = row.child(badge("dangling", *theme::DANGER));
            }
            row.into_any_element()
        })
        .collect()
}

/// Counted warnings a graph card can carry without stealing the title line.
pub(crate) fn card_badges(node: &crate::model::VisNode) -> Vec<(String, Rgba)> {
    let mut badges = Vec::new();
    if node.bad.stale > 0 {
        badges.push((format!("stale {}", node.bad.stale), *theme::WARN));
    }
    if node.bad.drift > 0 {
        badges.push((format!("drift {}", node.bad.drift), *theme::WARN));
    }
    badges
}

/// Full warning list for the rail strip: card badges plus pin and rationale flags.
pub(crate) fn status_badges(node: &crate::model::VisNode) -> Vec<(String, Rgba)> {
    let mut badges = card_badges(node);
    if node.bad.unpinned > 0 {
        badges.push((format!("unpinned {}", node.bad.unpinned), *theme::WARN));
    }
    if node.bad.dangling > 0 {
        badges.push((format!("dangling {}", node.bad.dangling), *theme::DANGER));
    }
    if node.bad.missing_claim > 0 {
        badges.push((format!("missing {}", node.bad.missing_claim), *theme::DANGER));
    }
    if node.bad.missing_rationale {
        badges.push(("missing rationale".to_string(), *theme::DANGER));
    }
    if node.bad.no_rationale {
        badges.push(("no rationale".to_string(), *theme::MUTED));
    }
    badges
}

/// The one chip a mark contributes, in the colour that mark reads in everywhere else.
fn diff_chip(mark: crate::diff_engine::Mark) -> (String, Rgba) {
    match mark {
        crate::diff_engine::Mark::Added => ("+ added".to_string(), *theme::OK),
        crate::diff_engine::Mark::Changed => ("~ changed".to_string(), *theme::ACCENT),
        crate::diff_engine::Mark::Removed => ("\u{2212} removed".to_string(), *theme::DANGER),
    }
}

/// The diff chip (when there is a mark) followed by `card_badges(node)`.
/// Card faces no longer paint chips; kept as the chip-list contract under test
/// (the details strip paints the fuller `status_chips` list).
#[allow(dead_code)]
pub(crate) fn card_chips(
    node: &crate::model::VisNode,
    mark: Option<crate::diff_engine::Mark>,
) -> Vec<(String, Rgba)> {
    let mut chips = Vec::new();
    if let Some(mark) = mark {
        chips.push(diff_chip(mark));
    }
    chips.extend(card_badges(node));
    chips
}

/// The diff chip (when there is a mark) followed by `status_badges(node)`.
pub(crate) fn status_chips(
    node: &crate::model::VisNode,
    mark: Option<crate::diff_engine::Mark>,
) -> Vec<(String, Rgba)> {
    let mut chips = Vec::new();
    if let Some(mark) = mark {
        chips.push(diff_chip(mark));
    }
    chips.extend(status_badges(node));
    chips
}

fn render_details(view: &AppView, cx: &Context<AppView>) -> AnyElement {
    let mut body = div()
        .id("details-scroll")
        .flex_1()
        .min_h(px(0.))
        .overflow_y_scrollbar()
        // The widget renames the source id to (caller location, "content"); keep the
        // public id on its wrapper and key scroll state to it explicitly.
        .id("details-scroll")
        .flex()
        .flex_col()
        .gap_2()
        .pt_2();
    let empty = || {
        div()
            .id("details-scroll")
            .flex_1()
            .pt_2()
            .text_size(px(theme::TEXT_SMALL))
            .text_color(*theme::MUTED)
            .child("select a node")
            .into_any_element()
    };
    let Some(model) = view.model.as_ref() else {
        return empty();
    };

    let Some(id) = view.selected.as_deref() else {
        return body
            .child(
                div()
                    .text_size(px(theme::TEXT_SMALL))
                    .text_color(*theme::MUTED)
                    .child("select a node"),
            )
            .into_any_element();
    };
    let Some(node) = model.nodes.get(id) else {
        return empty();
    };

    let copy_target = id.to_string();
    body = body
        .child(
            div()
                .text_size(px(theme::TEXT_LARGE))
                .child(node.title.clone()),
        )
        .child(
            div()
                .text_size(px(theme::TEXT_SMALL))
                .text_color(*theme::MUTED)
                .child(format!("{} · {}", kind_label(node.kind), node.kind_type)),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .pb_1()
                .child(
                    div()
                        .flex_1()
                        .font_family("Menlo")
                        .text_size(px(theme::TEXT_MONO))
                        .text_color(*theme::MUTED)
                        .line_clamp(1)
                        .child(node.id.clone()),
                )
                .child(
                    Button::new("copy-id")
                        .label("copy")
                        .tooltip("Copy the selected id (⌘c — graph view)")
                        .ghost()
                        .small()
                        .on_click(cx.listener(move |view, _, _, cx| {
                            view.copy_id(&copy_target, cx);
                        })),
                ),
        );

    body = body.child(section(&format!("Claims {}", node.claims.len())));
    for claim in &node.claims {
        let claim_path = view.root.join(&claim.path);
        let click_claim_path = claim_path.clone();
        let click_claim_node = id.to_string();
        let click_claim_key_path = claim.path.clone();
        let mut row = div().flex().flex_col().gap_1().pb_1();
        row = row.child(
            div()
                .font_family("Menlo")
                .text_size(px(theme::TEXT_MONO))
                .text_color(*theme::TEXT)
                .whitespace_normal()
                .cursor(CursorStyle::PointingHand)
                .hover(|s| s.text_color(*theme::ACCENT).underline())
                .on_mouse_down(MouseButton::Left, cx.listener(move |view, _, window, cx| {
                    // In diff mode the claim path opens that claim's content diff in the
                    // centre viewer; outside diff mode it keeps opening the editor.
                    if view.diff.is_some() {
                        view.open_text_diff(
                            crate::diff_view::claim_key(
                                &click_claim_node,
                                &click_claim_key_path,
                            ),
                            cx,
                        );
                    } else {
                        view.open_editor(click_claim_path.clone(), window, cx);
                    }
                }))
                .child(claim.path.clone()),
        );
        // Each row owns a per-path menu id; its commands reuse the resolved path and
        // the same AppView editor/clipboard helpers as the details buttons.
        let menu_owner = cx.entity();
        let open_claim_path = claim_path.clone();
        let copy_claim_path = claim_path.clone();
        let row_element = row
            .id(format!("claim-menu:{}", claim.path))
            .context_menu(move |menu, _window, _cx| {
                let owner = menu_owner.clone();
                let claim_path = open_claim_path.clone();
                let menu = menu.item(
                    PopupMenuItem::new("open in editor").on_click(move |_, window, cx| {
                        owner.update(cx, |view, cx| {
                            view.open_editor(claim_path.clone(), window, cx)
                        });
                    }),
                );
                let owner = menu_owner.clone();
                let claim_path = copy_claim_path.clone();
                menu.item(
                    PopupMenuItem::new("copy claim path").on_click(move |_, _, cx| {
                        let text = claim_path.display().to_string();
                        owner.update(cx, |view, cx| view.copy_id(&text, cx));
                    }),
                )
            });
        if claim.drift.is_some() || claim.missing.is_some() {
            let mut meta = div()
                .flex()
                .items_center()
                .gap_2()
                .font_family("Menlo")
                .text_size(px(theme::TEXT_MONO))
                .text_color(*theme::MUTED);
            if claim.drift.is_some() {
                meta = meta.child(div().text_color(*theme::WARN).child("drift"));
            }
            if claim.missing.is_some() {
                meta = meta.child(div().text_color(*theme::DANGER).child("missing"));
            }
            body = body.child(row_element.child(meta));
        } else {
            body = body.child(row_element);
        }
    }

    let is_connector = node.kind == deccy::record::Kind::Connector;
    if is_connector {
        for (label, pins) in [
            ("Head", node.head.as_slice()),
            ("Tail", node.tail.as_slice()),
        ] {
            body = body.child(section(&format!("{label} {}", pins.len())));
            for line in pin_lines(model, pins) {
                body = body.child(line);
            }
        }
    }
    body.into_any_element()
}

fn render_prose(view: &AppView, cx: &Context<AppView>) -> AnyElement {
    let markdown = view.prose_view.as_ref();
    // Build the children first: a scrollable TextView owns its own vertical scroll
    // area, so only the plain-text branch may wrap them in another scroller.
    let mut body = div().flex().flex_col().gap_2().pt_2();
    if view.selected.is_none() {
        body = body.child(
            div()
                .text_size(px(theme::TEXT_SMALL))
                .text_color(*theme::MUTED)
                .child("select a node"),
        );
    } else {
        let rationale_path = view.model.as_ref().and_then(|model| {
            view.selected
                .as_deref()
                .and_then(|id| model.nodes.get(id))
                .and_then(|node| node.rationale.as_deref())
                .map(|pointer| model.root.join(".deccy").join(pointer))
        });
        if let Some(path) = rationale_path {
            let edit_path = path.clone();
            body = body.child(
                div()
                    .w_full()
                    .flex()
                    .justify_end()
                    .child(
                        Button::new("edit-rationale")
                            .label("edit")
                            .tooltip("Edit the rationale in the editor")
                            .secondary()
                            .outline()
                            .small()
                            .on_click(cx.listener(move |view, _, window, cx| {
                                view.open_editor(edit_path.clone(), window, cx);
                            })),
                    ),
            );
        }
        let text = view.prose.as_ref().or(view.prose_error.as_ref());
        if let Some(text) = text.filter(|_| markdown.is_none()) {
            body = body.child(
                div()
                    .font_family("Menlo")
                    .text_size(px(theme::TEXT_BASE))
                    .text_color(if view.prose_error.is_some() {
                        *theme::DANGER
                    } else {
                        *theme::TEXT
                    })
                    .whitespace_normal()
                    .child(text.clone()),
            );
        } else if let Some(error) = &view.prose_error {
            body = body.child(
                div()
                    .font_family("Menlo")
                    .text_size(px(theme::TEXT_BASE))
                    .text_color(*theme::DANGER)
                    .whitespace_normal()
                    .child(error.clone()),
            );
        } else if let Some(prose) = markdown.filter(|_| view.prose_error.is_none()) {
            body = body.child(
                TextView::new(&prose.state)
                    .selectable(true)
                    .scrollable(true)
                    .style(TextViewStyle {
                        highlight_theme: theme::highlight_theme(cx),
                        is_dark: true,
                        ..Default::default()
                    })
                    .on_link_click(|href, _, _, cx| cx.open_url(&href.to_string()))
                    .flex_1()
                    .min_h(px(0.)),
            );
        } else {
            body = body.child(
                div()
                    .text_size(px(theme::TEXT_SMALL))
                    .text_color(*theme::MUTED)
                    .child("no rationale"),
            );
        }
    }
    // Re-apply the id after the wrapper is created: the widget uses its own id
    // for scroll state and renames the source id to (id, "content").
    if markdown.is_none() {
        return body
            .id("prose-scroll")
            .flex_1()
            .min_h(px(0.))
            .overflow_y_scrollbar()
            .id("prose-scroll")
            .into_any_element();
    }
    body.id("prose-scroll")
        .flex_1()
        .min_h(px(0.))
        .into_any_element()
}

/// Keep the terminal's explicit cursor colours in the same byte form as ANSI runs.
fn rgba_bytes(color: Rgba) -> [u8; 3] {
    [(color.r * 255.) as u8, (color.g * 255.) as u8, (color.b * 255.) as u8]
}

/// Append one styled piece to a terminal row; `invert` swaps fg/bg for reverse-video cells.
fn push_terminal_run(
    runs: &mut Vec<TextRun>,
    line: &mut String,
    text: String,
    fg: Option<[u8; 3]>,
    bg: Option<[u8; 3]>,
    bold: bool,
    invert: bool,
) {
    let (fg, bg) = if invert {
        (
            Some(bg.unwrap_or([0xe4, 0xe4, 0xe7])),
            Some(fg.unwrap_or([0x09, 0x09, 0x0b])),
        )
    } else {
        (fg, bg)
    };
    let hex = |[red, green, blue]: [u8; 3]| {
        rgb((u32::from(red) << 16) | (u32::from(green) << 8) | u32::from(blue))
    };
    let color = fg
        .map(|value| Hsla::from(hex(value)))
        .unwrap_or_else(|| Hsla::from(*theme::TEXT));
    let background_color = bg.map(|value| Hsla::from(hex(value)));
    let run_font = if bold { font("Menlo").bold() } else { font("Menlo") };
    runs.push(TextRun {
        len: text.len(),
        font: run_font,
        color,
        background_color,
        underline: None,
        strikethrough: None,
    });
    line.push_str(&text);
}

/// Resizable drawer above the status bar: a live PTY on `Terminal`, the action log on `Outputs`.
pub(crate) fn render_drawer(
    view: &mut AppView,
    _window: &mut Window,
    cx: &mut Context<AppView>,
) -> AnyElement {
    // The group owns the drawer height; the PTY grid follows the measured pane bounds
    // in the terminal body's prepaint instead of estimates from the window size.
    let selected = DRAWER_TABS
        .iter()
        .position(|tab| *tab == view.drawer_tab)
        .unwrap_or(0);
    let mut tabs = TabBar::new("drawer-tabs")
        .underline()
        .small()
        .flex_none()
        .px_3()
        .pb_1()
        .children([
            Tab::new()
                .label("Terminal")
                .child(div().id("drawer-tab-terminal").w_0().h_0())
                .small(),
            Tab::new()
                .label("Outputs")
                .child(div().id("drawer-tab-outputs").w_0().h_0())
                .small(),
            Tab::new()
                .label("Agent")
                .child(div().id("drawer-tab-agent").w_0().h_0())
                .small(),
        ])
        .selected_index(selected)
        .on_click(cx.listener(|view, index: &usize, window, cx| {
            let tab = DRAWER_TABS[*index];
            view.drawer_tab = tab;
            view.terminal_focused = false;
            if tab != DrawerTab::Terminal {
                view.focus_keys(window, cx);
            }
            cx.notify();
        }));
    if view.terminal_scroll > 0 {
        let count = view.terminal_scroll;
        tabs = tabs.suffix(
            Button::new("terminal-scroll-bottom")
                .label(format!("↓ bottom ({count})"))
                .tooltip("Scroll the terminal to the bottom")
                .ghost()
                .small()
                .on_click(cx.listener(|view, _, _, cx| {
                    view.terminal_scroll = 0;
                    view.terminal_scroll_rem = 0.;
                    if let Some(session) = view.terminal.as_mut() {
                        session.scroll_to(0);
                    }
                    cx.notify();
                    cx.stop_propagation();
                })),
        );
    }

    let this = cx.entity();
    let body = match view.drawer_tab {
        DrawerTab::Terminal => {
            if view.terminal.is_none() && view.terminal_error.is_none() {
                let shell_value = std::env::var("SHELL").ok();
                let shell = terminal::shell_for(shell_value.as_deref());
                let initial = terminal::Size::new(24, 80);
                match Session::spawn(&shell, &view.root, initial) {
                    Ok(session) => {
                        view.terminal = Some(session);
                        view.terminal_size = Some(initial);
                        view.terminal_exited = false;
                        view.terminal_task = Some(cx.spawn(async move |this, cx| {
                            loop {
                                cx.background_executor().timer(Duration::from_millis(30)).await;
                                let alive = this.update(cx, |view, cx| {
                                    let visible = view.drawer_open && view.drawer_tab == DrawerTab::Terminal;
                                    let Some(session) = view.terminal.as_mut() else { return false };
                                    // Mirror vt100's scrollback offset as new lines land.
                                    let changed = session.drain();
                                    view.terminal_scroll = session.scrollback();
                                    let exited = session.exited();
                                    let changed = if exited {
                                        let exit_changed = session.drain();
                                        view.terminal_scroll = session.scrollback();
                                        let first_exit = !view.terminal_exited;
                                        view.terminal_exited = true;
                                        changed || exit_changed || first_exit
                                    } else { changed };
                                    if visible && changed { cx.notify(); }
                                    !exited
                                });
                                if !matches!(alive, Ok(true)) {
                                    break;
                                }
                            }
                        }));
                    }
                    Err(error) => {
                        view.terminal_error = Some(error);
                        cx.notify();
                    }
                }
            }
            let (_, cell_height) = terminal::cell_metrics(theme::TEXT_MONO);
            let mut pane = div()
                .id("terminal-pane")
                .flex_1()
                .min_h(px(0.))
                .overflow_hidden()
                .font_family("Menlo")
                .text_size(px(theme::TEXT_MONO))
                .line_height(px(cell_height))
                .whitespace_nowrap()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|view, event: &MouseDownEvent, window, cx| {
                        window.focus(&view.focus, cx);
                        view.terminal_focused = true;
                        view.search.active = false;
                        view.filters_open = false;
                        let (cell_w, cell_h) = terminal::cell_metrics(theme::TEXT_MONO);
                        let (cols, rows) = view
                            .terminal_size
                            .map(|size| (size.cols, size.rows))
                            .unwrap_or((80u16, 24u16));
                        let cell = terminal::cell_at(
                            f32::from(event.position.x) - view.terminal_pane_origin.0,
                            f32::from(event.position.y) - view.terminal_pane_origin.1,
                            cell_w,
                            cell_h,
                            cols,
                            rows,
                        );
                        view.terminal_selection = Some(terminal::TermSelection {
                            anchor: cell,
                            head: cell,
                        });
                        cx.stop_propagation();
                        cx.notify();
                    }),
                )
                .on_mouse_move(cx.listener(|view, event: &MouseMoveEvent, _, cx| {
                    if event.pressed_button == Some(MouseButton::Left)
                        && view.terminal_selection.is_some()
                    {
                        let (cell_w, cell_h) = terminal::cell_metrics(theme::TEXT_MONO);
                        let (cols, rows) = view
                            .terminal_size
                            .map(|size| (size.cols, size.rows))
                            .unwrap_or((80u16, 24u16));
                        let head = terminal::cell_at(
                            f32::from(event.position.x) - view.terminal_pane_origin.0,
                            f32::from(event.position.y) - view.terminal_pane_origin.1,
                            cell_w,
                            cell_h,
                            cols,
                            rows,
                        );
                        let changed = view
                            .terminal_selection
                            .is_some_and(|sel| sel.head != head);
                        if let Some(sel) = view.terminal_selection.as_mut() {
                            sel.head = head;
                        }
                        if changed {
                            cx.notify();
                        }
                    }
                }))
                .on_mouse_up(
                    MouseButton::Left,
                    cx.listener(|view, _event: &MouseUpEvent, _, cx| {
                        if let Some(terminal::TermSelection { anchor, head }) =
                            view.terminal_selection
                        {
                            if anchor == head {
                                view.terminal_selection = None;
                                cx.notify();
                            }
                        }
                    }),
                )
                .on_scroll(cx.listener(move |view, event: &ScrollEvent, _, cx| {
                    let dy = match event.delta {
                        ScrollDelta::Pixels(delta) => f32::from(delta.y),
                        ScrollDelta::Lines(delta) => delta.y * cell_height,
                    };
                    let (steps, next) =
                        terminal::scroll_delta(view.terminal_scroll_rem, dy, cell_height);
                    view.terminal_scroll_rem = next;
                    let target = (view.terminal_scroll as i32 + steps).max(0) as usize;
                    view.terminal_scroll = view
                        .terminal
                        .as_mut()
                        .map(|session| session.scroll_to(target))
                        .unwrap_or(0);
                    cx.notify();
                    cx.stop_propagation();
                }))
                // Measure the pane itself: the group, not window-height arithmetic, owns
                // the drawer size. Schedule the PTY resize outside prepaint.
                .on_prepaint({
                    let this = this.clone();
                    move |bounds, window, cx| {
                        let size = terminal::grid_size(
                            f32::from(bounds.size.width),
                            f32::from(bounds.size.height),
                            theme::TEXT_MONO,
                        );
                        let pane_origin = (
                            f32::from(bounds.origin.x),
                            f32::from(bounds.origin.y),
                        );
                        let (size_changed, origin_changed) = this.read_with(cx, |view: &AppView, _| {
                            (
                                view.terminal_size != Some(size),
                                view.terminal_pane_origin != pane_origin,
                            )
                        });
                        if !size_changed && !origin_changed {
                            return;
                        }
                        // The origin store alone must not notify (no repaint loop);
                        // only a grid resize notifies, as before.
                        let this = this.clone();
                        window.defer(cx, move |_, cx| {
                            this.update(cx, |view, cx| {
                                if view.terminal_pane_origin != pane_origin {
                                    view.terminal_pane_origin = pane_origin;
                                }
                                if view.terminal_size != Some(size) {
                                    if let Some(session) = view.terminal.as_mut() {
                                        if let Err(error) = session.resize(size) {
                                            view.terminal_error = Some(error);
                                        }
                                    }
                                    view.terminal_size = Some(size);
                                    cx.notify();
                                }
                            });
                        });
                    }
                });
            if let Some(error) = &view.terminal_error {
                pane = pane.child(
                    div()
                        .text_color(*theme::DANGER)
                        .whitespace_normal()
                        .child(error.clone()),
                );
            }
            if let Some(session) = view.terminal.as_ref() {
                let screen = session.screen();
                let (rows, _) = screen.size();
                let (cursor_row, cursor_col) = screen.cursor_position();
                let displayed_cursor_row =
                    terminal::cursor_display_row(cursor_row, screen.scrollback(), rows);
                let show_cursor = !screen.hide_cursor();
                let selection = view.terminal_selection;
                for row in 0..rows {
                    let specs = terminal::row_runs(screen, row);
                    let mut runs = Vec::new();
                    let mut line = String::new();
                    let mut column = 0usize;
                    for spec in specs {
                        // Group consecutive cells sharing one resolved style:
                        // the cursor wins over the selection, which wins over
                        // the cell's own colours.
                        let mut segment = String::new();
                        let mut segment_style: Option<(
                            Option<[u8; 3]>,
                            Option<[u8; 3]>,
                            bool,
                            bool,
                        )> = None;
                        for ch in spec.text.chars() {
                            let cursor_under = show_cursor
                                && displayed_cursor_row == Some(usize::from(row))
                                && column == usize::from(cursor_col);
                            let selected = selection.is_some_and(|sel| {
                                terminal::selection_contains(&sel, column, row as usize)
                            });
                            let style = if cursor_under {
                                (
                                    Some(rgba_bytes(*theme::BACKGROUND)),
                                    Some(rgba_bytes(*theme::ACCENT)),
                                    false,
                                    false,
                                )
                            } else if selected {
                                (
                                    Some(rgba_bytes(*theme::TEXT)),
                                    Some(rgba_bytes(*theme::SELECTION)),
                                    spec.bold,
                                    false,
                                )
                            } else {
                                (spec.fg, spec.bg, spec.bold, spec.inverse)
                            };
                            if segment_style == Some(style) {
                                segment.push(ch);
                            } else {
                                if let Some((fg, bg, bold, inverse)) = segment_style {
                                    push_terminal_run(
                                        &mut runs,
                                        &mut line,
                                        std::mem::take(&mut segment),
                                        fg,
                                        bg,
                                        bold,
                                        inverse,
                                    );
                                }
                                segment_style = Some(style);
                                segment.push(ch);
                            }
                            column += 1;
                        }
                        if let Some((fg, bg, bold, inverse)) = segment_style {
                            push_terminal_run(
                                &mut runs, &mut line, segment, fg, bg, bold, inverse,
                            );
                        }
                    }
                    let cursor_visible = show_cursor && !screen.hide_cursor();
                    if cursor_visible
                        && displayed_cursor_row == Some(usize::from(row))
                        && usize::from(cursor_col) >= column
                    {
                        let cursor_fg = rgba_bytes(*theme::BACKGROUND);
                        let cursor_bg = rgba_bytes(*theme::ACCENT);
                        push_terminal_run(
                            &mut runs, &mut line, " ".to_string(),
                            Some(cursor_fg), Some(cursor_bg),
                            false, false,
                        );
                    }
                    if !line.is_empty() {
                        pane = pane.child(div().child(StyledText::new(line).with_runs(runs)));
                    }
                }
            }
            if view.terminal_exited {
                pane = pane.child(
                    div().text_color(*theme::WARN).child("[process exited]"),
                );
            }
            pane.into_any_element()
        }
        DrawerTab::Outputs => {
            let mut outputs = div()
                .id("drawer-outputs")
                .flex_1()
                .min_h(px(0.))
                .overflow_y_scrollbar()
                .id("drawer-outputs")
                .flex()
                .flex_col()
                .gap_1()
                .px_3();
            if view.runs.is_empty() {
                outputs = outputs.child(
                    div()
                        .text_size(px(theme::TEXT_SMALL))
                        .text_color(*theme::MUTED)
                        .child("no actions yet"),
                );
            }
            for run in &view.runs {
                let header_color = if run.failed() {
                    *theme::DANGER
                } else {
                    *theme::OK
                };
                let mut entry = div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .pb_2()
                    .mb_1()
                    .border_b_1()
                    .border_color(*theme::BORDER)
                    .child(
                        div()
                            .text_size(px(theme::TEXT_MONO))
                            .text_color(header_color)
                            .child(run.header()),
                    );
                let mut body = div()
                    .font_family("Menlo")
                    .text_size(px(theme::TEXT_MONO))
                    .text_color(*theme::TEXT)
                    .whitespace_normal();
                for line in run.body().lines() {
                    body = body.child(div().child(line.to_string()));
                }
                entry = entry.child(body);
                outputs = outputs.child(entry);
            }
            outputs.into_any_element()
        }
        DrawerTab::Agent => {
            let template = view.agent_command_template();
            let status = view.agent_status();
            let mut pane = div()
                .id("drawer-agent")
                .flex_1()
                .min_h(px(0.))
                .flex()
                .flex_col()
                .gap_1()
                .px_3()
                .pb_1();
            if let Some(template) = template {
                pane = pane.child(
                    div()
                        .font_family("Menlo")
                        .text_size(px(theme::TEXT_MONO))
                        .text_color(*theme::MUTED)
                        .child(format!("$ {template}")),
                );
            }
            if let Some(status) = status {
                let (status_label, status_color) = match status {
                    crate::agent_ui::AgentStatus::Running => (status.label(), *theme::WARN),
                    crate::agent_ui::AgentStatus::Exited {
                        code: Some(0),
                        cancelled: false,
                    } => (status.label(), *theme::OK),
                    crate::agent_ui::AgentStatus::Exited { .. } => {
                        (status.label(), *theme::DANGER)
                    }
                };
                let mut header = div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .font_family("Menlo")
                            .text_size(px(theme::TEXT_SMALL))
                            .text_color(status_color)
                            .child(status_label),
                    );
                if view.agent_is_running() {
                    header = header.child(
                        Button::new("agent-cancel-run")
                            .label("Cancel")
                            .tooltip("Cancel the running agent")
                            .ghost()
                            .small()
                            .on_click(cx.listener(|view, _, _, cx| {
                                view.cancel_agent(cx);
                            })),
                    );
                }
                pane = pane.child(header);
                if view.agent_log_truncated() {
                    pane = pane.child(
                        div()
                            .text_size(px(theme::TEXT_SMALL))
                            .text_color(*theme::MUTED)
                            .child("output truncated (oldest lines dropped)"),
                    );
                }
                pane = pane.child(render_agent_overflow_y_scroll_body(view.agent_log_text()));
            } else {
                pane = pane.child(
                    div()
                        .text_size(px(theme::TEXT_SMALL))
                        .text_color(*theme::MUTED)
                        .child("no agent run yet"),
                );
            }
            pane.into_any_element()
        }
    };

    div()
        .id("drawer")
        .flex_1()
        .min_h(px(0.))
        .flex()
        .flex_col()
        .border_t_1()
        .border_color(*theme::BORDER)
        .bg(*theme::BACKGROUND)
        .font_family("Menlo")
        .text_size(px(theme::TEXT_MONO))
        .child(tabs)
        .child(body)
        .into_any_element()
}

/// Scrollable monospace body for the Agent drawer tab.
fn render_agent_overflow_y_scroll_body(text: String) -> AnyElement {
    div()
        .flex_1()
        .min_h(px(0.))
        .overflow_y_scrollbar()
        .id("drawer-agent-log")
        .font_family("Menlo")
        .text_size(px(theme::TEXT_MONO))
        .text_color(*theme::TEXT)
        .child(text)
        .into_any_element()
}

/// Header and embedded gpui code editor; the session owns the text state.
pub(crate) fn render_editor(
    view: &AppView,
    _window: &mut Window,
    cx: &mut Context<AppView>,
) -> AnyElement {
    let Some(session) = view.editor.as_ref() else {
        return div().into_any_element();
    };
    let dirty = session.is_dirty();
    let warn = session.warn();
    let path = session.path().display().to_string();
    let mut header = div()
        .id("editor-header")
        .h(px(theme::EDITOR_HEADER_H))
        .flex_none()
        .flex()
        .items_center()
        .gap_2()
        .px_3()
        .border_b_1()
        .border_color(*theme::BORDER)
        .font_family("Menlo")
        .text_size(px(theme::TEXT_MONO));
    header = header.child(
        div()
            .text_color(if dirty { *theme::ACCENT } else { *theme::MUTED })
            .child(if dirty { "dirty" } else { "saved" }),
    );
    header = header.child(
        div()
            .flex_1()
            .text_color(*theme::MUTED)
            .line_clamp(1)
            .child(path),
    );
    if warn {
        let mut background = *theme::WARN;
        background.a = 0.18;
        let mut border = *theme::WARN;
        border.a = 0.;
        header = header.child(
            div().id("editor-warn").child(
                Tag::new()
                    .small()
                    .with_variant(TagVariant::Custom {
                        color: background.into(),
                        foreground: (*theme::WARN).into(),
                        border: border.into(),
                    })
                    .child(crate::editor::UNSAVED_NOTICE),
            ),
        );
    }
    header = header
        .child(
            Button::new("editor-save")
                .label("save")
                .tooltip_with_action("Save the editor file", &SaveEditor, Some("Input"))
                .with_variant(if dirty {
                    gpui::component::button::ButtonVariant::Primary
                } else {
                    gpui::component::button::ButtonVariant::Secondary
                })
                .small()
                .on_click(cx.listener(|view, _, _, cx| {
                    view.save_editor(cx);
                })),
        )
        .child(
            Button::new("editor-close")
                .label("close")
                .tooltip_with_action("Close the editor", &CloseEditor, Some("Input"))
                .ghost()
                .small()
                .on_click(cx.listener(|view, _, _, cx| {
                    view.request_close_editor(cx);
                })),
        );
    div()
        .flex_1()
        .min_h(px(0.))
        .flex()
        .flex_col()
        // Opaque root: the editor now floats over the graph underlay, so the
        // header band (and any gap around the body) must not show it through.
        .bg(*theme::BACKGROUND)
        .child(header)
        .child(
            div()
                .id("editor-body")
                .flex_1()
                .min_h(px(0.))
                .cursor(CursorStyle::IBeam)
                .bg(*theme::BACKGROUND)
                .child(
                    session.element().bordered(false).p_0().h(relative(1.)).font_family("Menlo").text_size(px(theme::TEXT_MONO)).into_any_element(),
                ),
        )
        .into_any_element()
}

/// The centre text-diff viewer: the header names the key's path (or `rationale` for a prose
/// diff) and the two sides it compares, and the body paints the cached diff state. Closing
/// returns the centre to the graph.
pub(crate) fn render_text_diff_pane(view: &mut AppView, cx: &mut Context<AppView>) -> AnyElement {
    let key = view.diff_text_viewer.clone().unwrap_or_default();
    let label = match key.strip_prefix("prose:") {
        Some(id) => format!("rationale \u{b7} {}", crate::diff_view::short(id, 8)),
        None => key
            .strip_prefix("claim:")
            .and_then(|rest| rest.split_once(':').map(|(_, path)| path.to_string()))
            .unwrap_or_else(|| key.clone()),
    };
    let (from, to) = crate::diff_view::side_labels(view.lens_diff());
    let title = format!("{label} \u{b7} {from} \u{2192} {to}");
    // Compare owns the viewer while it is open; otherwise the history lens' map is
    // the one the path click filled.
    let state = view
        .lens_diff()
        .and_then(|diff| diff.text.get(&key).cloned());
    let wrap = view.diff_text_wrap;
    div()
        .id("diff-text-pane")
        .test_support()
        .flex_1()
        .min_h(px(0.))
        .flex()
        .flex_col()
        // The viewer is confined to the centre pane; long lines must never paint over the
        // right rail even when wrapping is off and the horizontal scrollbar is in use.
        .overflow_hidden()
        // Opaque root, like the editor's: floats over the graph underlay.
        .bg(*theme::BACKGROUND)
        .gap_2()
        .p_2()
        .child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(
                    Label::new(title)
                        .id("diff-text-title")
                        .text_size(px(theme::TEXT_SMALL))
                        .text_color(*theme::TEXT),
                )
                .child(
                    Button::new("diff-text-wrap")
                        .label(if wrap { "wrap on" } else { "wrap off" })
                        .tooltip("Toggle soft line wrapping of the diff")
                        .ghost()
                        .small()
                        .on_click(cx.listener(|view, _, _, cx| view.toggle_diff_text_wrap(cx))),
                )
                .child(
                    Button::new("diff-text-close")
                        .label("\u{2715}")
                        .tooltip("Close the text diff")
                        .ghost()
                        .small()
                        .on_click(cx.listener(|view, _, _, cx| view.close_text_diff(cx))),
                ),
        )
        .child(
            div()
                .id(format!("diff-text-scroll:{key}"))
                .test_support()
                .flex_1()
                .min_h(px(0.))
                .min_w(px(0.))
                .flex()
                .flex_col()
                .child(crate::diff_view::text_diff_element(&key, state.as_ref(), wrap)),
        )
        .into_any_element()
}

pub(crate) fn render_right_rail(
    view: &mut AppView,
    width: f32,
    _window: &mut Window,
    cx: &mut Context<AppView>,
) -> AnyElement {
    let bar = div().w_full().flex().items_center().gap_3().pb_1().child(
        TabBar::new("rail-tabs")
            .underline()
            .small()
            .w_full()
            .children([
                Tab::new()
                    .flex_1()
                    .label("Details")
                    .child(div().id("tab-details").w_0().h_0())
                    .small(),
                Tab::new()
                    .flex_1()
                    .label("Rationale")
                    .child(div().id("tab-prose").w_0().h_0())
                    .small(),
            ])
            .selected_index(match view.detail_tab {
                DetailTab::Details => 0,
                DetailTab::Prose => 1,
            })
            .on_click(cx.listener(|view, index: &usize, _, cx| {
                view.detail_tab = if *index == 0 {
                    DetailTab::Details
                } else {
                    DetailTab::Prose
                };
                cx.notify();
            })),
    );
    // The status strip lives above the tab body so drift and staleness stay visible on the
    // Rationale ("draft") tab too.
    let strip_badges = view
        .selected
        .as_deref()
        .and_then(|id| {
            let node = view.model.as_ref()?.nodes.get(id)?;
            // A live comparison leads the strip with its own chip; an unmarked node keeps the
            // plain status badge list.
            Some(match diff_mark(view, id) {
                Some(mark) => status_chips(node, Some(mark)),
                None => status_badges(node),
            })
        })
        .unwrap_or_default();
    let mut strip = div().flex().flex_wrap().items_center().gap_1().pb_1();
    for (ix, (label, color)) in strip_badges.iter().enumerate() {
        if ix > 0 {
            strip = strip.child(
                div()
                    .text_size(px(theme::TEXT_SMALL))
                    .text_color(*theme::MUTED)
                    .child("·"),
            );
        }
        strip = strip.child(
            div()
                .text_size(px(theme::TEXT_SMALL))
                .text_color(*color)
                .child(label.clone()),
        );
    }
    let body = match view.detail_tab {
        DetailTab::Details => render_details(view, cx),
        DetailTab::Prose => render_prose(view, cx),
    };
    div()
        .w(px(width))
        .flex_none()
        .flex()
        .flex_col()
        .min_h(px(0.))
        .border_l_1()
        .border_color(*theme::BORDER)
        .bg(*theme::PANEL)
        .p_4()
        .child(bar)
        .child(strip)
        .child(body)
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::fs;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use crate::model::{Badness, ClaimRow, Counts, Ghost, VisNode};

    use super::*;

    /// deccy ids are 32 reverse-hex characters (`k..z`), not 0-9a-f.
    fn id(letter: char) -> String {
        letter.to_string().repeat(32)
    }

    /// Judge-added Stage A gap: reverse-video cells with no explicit fg/bg
    /// fall back to neutral zinc TEXT (#e4e4e7) on BACKGROUND (#09090b),
    /// not the old blue-tinted pair they replaced.
    #[test]
    fn push_terminal_run_reverse_video_fallbacks_are_neutral_zinc() {
        let mut runs = Vec::new();
        let mut line = String::new();
        push_terminal_run(&mut runs, &mut line, "x".to_string(), None, None, false, true);
        assert_eq!(line, "x");
        assert_eq!(runs.len(), 1);
        assert_eq!(
            runs[0].color,
            Hsla::from(rgb(0xe4e4e7)),
            "reverse-video fallback fg is zinc-200"
        );
        assert_eq!(
            runs[0].background_color,
            Some(Hsla::from(rgb(0x09090b))),
            "reverse-video fallback bg is zinc-950"
        );

        // Explicit colours still swap: the fallbacks are only the unwrap_or defaults.
        let mut runs = Vec::new();
        let mut line = String::new();
        push_terminal_run(
            &mut runs,
            &mut line,
            "y".to_string(),
            Some([0x01, 0x02, 0x03]),
            Some([0x04, 0x05, 0x06]),
            false,
            true,
        );
        assert_eq!(runs[0].color, Hsla::from(rgb(0x040506)));
        assert_eq!(runs[0].background_color, Some(Hsla::from(rgb(0x010203))));
    }

    fn node(id: &str) -> VisNode {
        VisNode {
            id: id.to_string(),
            short: id[..8].to_string(),
            kind: deccy::record::Kind::Decision,
            kind_type: "text".to_string(),
            title: String::new(),
            digest: "0".repeat(64),
            rationale: None,
            claims: Vec::new(),
            head: Vec::new(),
            tail: Vec::new(),
            bad: Badness::default(),
            findings: Vec::new(),
        }
    }

    fn ghost(id: &str) -> Ghost {
        Ghost {
            id: id.to_string(),
            short: id[..8].to_string(),
            pinned_by: Vec::new(),
        }
    }

    fn finding(code: &str, level: Level, node: Option<&str>) -> Finding {
        Finding {
            code: code.to_string(),
            line: format!("{code} report line"),
            level,
            node: node.map(str::to_string),
        }
    }

    fn model(nodes: Vec<VisNode>, ghosts: Vec<Ghost>, findings: Vec<Finding>) -> Model {
        let order = nodes.iter().map(|node| node.id.clone()).collect();
        Model {
            root: PathBuf::from("/unused"),
            vcs: deccy::vcs::Backend::None,
            nodes: nodes
                .into_iter()
                .map(|node| (node.id.clone(), node))
                .collect(),
            order,
            edges: Vec::new(),
            ghosts: ghosts
                .into_iter()
                .map(|ghost| (ghost.id.clone(), ghost))
                .collect(),
            findings,
            counts: Counts::default(),
            conflicts: crate::conflicts::ConflictState::NoVcs,
        }
    }

    static NEXT_TEMP: AtomicUsize = AtomicUsize::new(0);

    /// A fresh store under the process temp dir, unique per test, removed on drop.
    struct TempStore {
        root: PathBuf,
    }

    impl TempStore {
        fn new(name: &str) -> TempStore {
            let unique = format!(
                "deccy-gui-panels-{name}-{}-{}",
                std::process::id(),
                NEXT_TEMP.fetch_add(1, Ordering::Relaxed)
            );
            let root = std::env::temp_dir().join(unique);
            if root.exists() {
                fs::remove_dir_all(&root).expect("remove stale temp store");
            }
            fs::create_dir_all(root.join(".deccy/nodes")).expect("create nodes dir");
            fs::create_dir_all(root.join(".deccy/rationale")).expect("create rationale dir");
            TempStore { root }
        }

        fn rationale_path(&self, name: &str) -> PathBuf {
            self.root.join(".deccy/rationale").join(name)
        }

        fn write_node(&self, id: &str, json: &str) {
            fs::write(
                self.root.join(".deccy/nodes").join(format!("{id}.json")),
                json,
            )
            .expect("write node record");
        }
    }

    impl Drop for TempStore {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    #[test]
    fn search_is_case_insensitive_over_id_title_type_and_claim_paths() {
        let decision_id = id('z');
        let connector_id = id('y');
        let other_id = id('x');
        let ghost_id = id('w');

        let mut decision = node(&decision_id);
        decision.title = "Beta Decision".to_string();
        decision.kind_type = "text".to_string();
        decision.claims = vec![ClaimRow {
            path: "src/Shared.rs".to_string(),
            at: "0".repeat(64),
            drift: None,
            missing: None,
        }];
        let mut connector = node(&connector_id);
        connector.kind = deccy::record::Kind::Connector;
        connector.kind_type = "non-contradiction".to_string();
        let input = model(
            vec![decision, connector, node(&other_id)],
            vec![ghost(&ghost_id)],
            Vec::new(),
        );

        for query in ["beta", "BETA", "zzzzzzzz", "shared", "non-contra"] {
            let found = search_matches(&input, query);
            assert!(!found.is_empty(), "query {query:?} should match a field");
            assert!(
                !found.contains(&ghost_id),
                "ghosts are never searchable, got {found:?} for {query:?}"
            );
        }
        assert_eq!(
            search_matches(&input, "beta"),
            BTreeSet::from([decision_id.clone()])
        );
        assert_eq!(
            search_matches(&input, "BETA"),
            BTreeSet::from([decision_id.clone()])
        );
        assert_eq!(
            search_matches(&input, "zzzzzzzz"),
            BTreeSet::from([decision_id.clone()]),
            "a full-id substring must match"
        );
        assert_eq!(
            search_matches(&input, "SHARED.rs"),
            BTreeSet::from([decision_id.clone()]),
            "claim paths are searched case-insensitively"
        );
        assert_eq!(
            search_matches(&input, "non-contra"),
            BTreeSet::from([connector_id.clone()]),
            "kind_type is searched"
        );
        assert!(
            search_matches(&input, "no-such-substring-in-this-store").is_empty(),
            "an unmatched query yields the empty set"
        );

        let all = search_matches(&input, "");
        assert_eq!(
            all,
            BTreeSet::from([decision_id.clone(), connector_id.clone(), other_id.clone()]),
            "an empty query returns every real node id"
        );
        assert!(
            !all.contains(&ghost_id),
            "empty query must not return ghosts"
        );
    }

    #[test]
    fn search_does_not_match_prose_or_digest() {
        let decision_id = id('z');
        let mut decision = node(&decision_id);
        decision.title = "Plain".to_string();
        decision.digest = "deadbeef".repeat(8);
        decision.rationale = Some("rationale/onlyprosehere.md".to_string());
        let input = model(vec![decision], Vec::new(), Vec::new());

        assert!(
            search_matches(&input, "deadbeef").is_empty(),
            "the digest is not a searchable field"
        );
        assert!(
            search_matches(&input, "onlyprosehere").is_empty(),
            "rationale pointer (and therefore prose) is not searchable"
        );
        assert_eq!(
            search_matches(&input, "plain"),
            BTreeSet::from([decision_id]),
            "sanity: title search still works"
        );
    }

    #[test]
    fn filters_spotlight_union_and_no_filter_matches_everything() {
        let a = id('z');
        let b = id('y');
        let c = id('x');
        let d = id('w');
        let work = id('v');
        let ghost_id = id('u');

        let mut node_a = node(&a);
        node_a.bad.stale = 1;
        let mut node_b = node(&b);
        node_b.bad.drift = 1;
        let input = model(
            vec![node_a, node_b, node(&c), node(&d), node(&work)],
            vec![ghost(&ghost_id)],
            vec![
                finding("collision", Level::Problem, Some(&c)),
                finding("stale", Level::WorkItem, Some(&work)),
            ],
        );

        let none = Filters::default();
        assert!(!none.any_active());
        for candidate in [&a, &b, &c, &d, &work, &ghost_id] {
            assert!(
                none.matches(&input, candidate),
                "default matches {candidate}"
            );
        }

        let stale = Filters {
            stale: true,
            ..Default::default()
        };
        assert!(stale.any_active());
        assert!(stale.matches(&input, &a));
        for candidate in [&b, &c, &d, &work, &ghost_id] {
            assert!(
                !stale.matches(&input, candidate),
                "stale must not match {candidate}"
            );
        }

        let stale_drift = Filters {
            stale: true,
            drift: true,
            ..Default::default()
        };
        assert!(stale_drift.matches(&input, &a));
        assert!(stale_drift.matches(&input, &b));
        for candidate in [&c, &d, &work, &ghost_id] {
            assert!(
                !stale_drift.matches(&input, candidate),
                "stale|drift must not match {candidate}"
            );
        }

        let problems = Filters {
            problems: true,
            ..Default::default()
        };
        assert!(problems.matches(&input, &c), "Problem finding on {c}");
        for candidate in [&a, &b, &d, &work, &ghost_id] {
            assert!(
                !problems.matches(&input, candidate),
                "problems must not match {candidate} (WorkItem findings included)"
            );
        }

        let all = Filters {
            stale: true,
            drift: true,
            problems: true,
        };
        assert!(all.any_active());
        for candidate in [&a, &b, &c] {
            assert!(
                all.matches(&input, candidate),
                "union must match {candidate}"
            );
        }
        // `work` has no bad.stale/bad.drift and only a WorkItem finding: no single filter
        // matches it, so the union of those filters cannot match it either.
        assert!(!all.matches(&input, &work));
        assert!(!all.matches(&input, &d), "clean node stays out");
        assert!(!all.matches(&input, &ghost_id), "ghost stays out");
    }

    #[test]
    fn search_state_owns_activation_and_clearing_only() {
        // Text editing belongs to the component Input now; the state keeps the query,
        // the active flag and the clear/close semantics the viewer routes on.
        let mut search = SearchState::default();
        assert!(search.is_empty());
        assert!(!search.active);

        search.query = "aé".to_string();
        search.active = true;
        assert!(!search.is_empty());

        search.clear();
        assert_eq!(search.query, "");
        assert!(!search.active);
        assert!(search.is_empty());
    }

    #[test]
    fn read_rationale_reads_lossy_and_reports_missing() {
        let store = TempStore::new("rationale");
        fs::write(store.rationale_path("a.md"), [0x66u8, 0x6f, 0xff])
            .expect("write invalid UTF-8 rationale bytes");

        let text = read_rationale(store.root.as_path(), Some("rationale/a.md"))
            .expect("read existing rationale")
            .expect("a pointer should yield prose");
        assert!(
            text.contains('f') && text.contains('o'),
            "lossy text: {text:?}"
        );
        assert!(
            text.contains('\u{fffd}'),
            "invalid byte should become U+FFFD: {text:?}"
        );

        assert_eq!(
            read_rationale(store.root.as_path(), None).expect("None pointer"),
            None
        );

        let error = read_rationale(store.root.as_path(), Some("rationale/b.md"))
            .expect_err("missing rationale must be an error");
        let expected = store.rationale_path("b.md").display().to_string();
        assert!(
            error.contains(&expected),
            "error {error:?} should name {expected:?}"
        );
    }

    #[test]
    fn cycle_match_wraps_both_directions() {
        let matches = vec!["a".to_string(), "b".to_string(), "c".to_string()];
        assert_eq!(cycle_match(None, &matches, true).as_deref(), Some("a"));
        assert_eq!(cycle_match(None, &matches, false).as_deref(), Some("c"));
        assert_eq!(cycle_match(Some("a"), &matches, true).as_deref(), Some("b"));
        assert_eq!(cycle_match(Some("c"), &matches, true).as_deref(), Some("a"));
        assert_eq!(
            cycle_match(Some("a"), &matches, false).as_deref(),
            Some("c")
        );
        assert_eq!(
            cycle_match(Some("c"), &matches, false).as_deref(),
            Some("b")
        );
        assert_eq!(
            cycle_match(Some("unknown"), &matches, true).as_deref(),
            Some("a"),
            "unknown current starts at the first match"
        );
        assert_eq!(
            cycle_match(Some("unknown"), &matches, false).as_deref(),
            Some("c"),
            "unknown current starts at the last match"
        );
        assert_eq!(cycle_match(None, &[], true), None);
        assert_eq!(cycle_match(Some("a"), &[], false), None);
        let single = vec!["s".to_string()];
        assert_eq!(cycle_match(Some("s"), &single, true).as_deref(), Some("s"));
        assert_eq!(cycle_match(Some("s"), &single, false).as_deref(), Some("s"));
    }

    #[test]
    fn filters_and_search_are_independent_of_selection() {
        let a = id('z');
        let b = id('y');
        let ghost_id = id('x');
        let mut node_a = node(&a);
        node_a.title = "Alpha".to_string();
        node_a.bad.stale = 1;
        let input = model(
            vec![node_a, node(&b)],
            vec![ghost(&ghost_id)],
            vec![finding("cycle", Level::Problem, None)],
        );
        let before = input.clone();

        let filters = Filters {
            stale: true,
            problems: true,
            ..Default::default()
        };
        let matched = filters.matches(&input, &a);
        let ids = search_matches(&input, "");

        assert_eq!(filters.matches(&input, &a), matched);
        assert_eq!(search_matches(&input, ""), ids);
        assert_eq!(search_matches(&input, "alpha"), BTreeSet::from([a.clone()]));
        assert_eq!(
            input, before,
            "pure helpers must not mutate the model, findings or ghosts"
        );
    }

    /// The plan specifies a plain substring, not a tokenised/trimmed query: whitespace is a
    /// literal character, so a whitespace-only query can leave every node dimmed.
    #[test]
    fn search_matches_treats_whitespace_as_a_literal_substring() {
        let spaced_id = id('z');
        let plain_id = id('y');
        let mut spaced = node(&spaced_id);
        spaced.title = "Two Words".to_string();
        let mut plain = node(&plain_id);
        plain.title = "Plain".to_string();
        let input = model(vec![spaced, plain], Vec::new(), Vec::new());

        assert_eq!(
            search_matches(&input, " "),
            BTreeSet::from([spaced_id.clone()]),
            "a single space matches only fields that literally contain one"
        );
        assert_eq!(
            search_matches(&input, "two words"),
            BTreeSet::from([spaced_id]),
            "case-insensitive substring search includes spaces"
        );
        assert!(
            search_matches(&input, "   ").is_empty(),
            "whitespace is not trimmed: no field contains three spaces"
        );
        assert!(
            search_matches(&model(Vec::new(), Vec::new(), Vec::new()), "anything").is_empty(),
            "an empty model has no searchable nodes"
        );
    }

    /// A Problem finding with no real owner (a cycle, or a collision naming an unloaded id)
    /// must not spotlight arbitrary nodes.
    #[test]
    fn problems_filter_ignores_findings_without_a_real_owner() {
        let stale_id = id('z');
        let clean_id = id('y');
        let ghost_id = id('x');
        let mut stale_node = node(&stale_id);
        stale_node.bad.stale = 2;
        let input = model(
            vec![stale_node, node(&clean_id)],
            vec![ghost(&ghost_id)],
            vec![
                finding("cycle", Level::Problem, None),
                finding("collision", Level::Problem, Some(&ghost_id)),
                finding("stale", Level::WorkItem, Some(&stale_id)),
            ],
        );

        let problems = Filters {
            problems: true,
            ..Default::default()
        };
        for candidate in [&stale_id, &clean_id, &ghost_id] {
            assert!(
                !problems.matches(&input, candidate),
                "unowned Problem findings must not spotlight {candidate}"
            );
        }

        let stale = Filters {
            stale: true,
            ..Default::default()
        };
        let union = Filters {
            problems: true,
            ..stale
        };
        assert!(stale.matches(&input, &stale_id));
        assert!(union.matches(&input, &stale_id));
        assert!(!union.matches(&input, &clean_id));
        assert!(!union.matches(&input, &ghost_id));
    }

    /// Enter can be pressed while a non-matching node is selected; cycling must still work.
    #[test]
    fn single_match_cycles_from_an_unselected_node() {
        let matches = vec![id('z')];
        assert_eq!(
            cycle_match(None, &matches, true).as_deref(),
            Some(matches[0].as_str())
        );
        assert_eq!(
            cycle_match(None, &matches, false).as_deref(),
            Some(matches[0].as_str())
        );
        assert_eq!(
            cycle_match(Some(&id('y')), &matches, true).as_deref(),
            Some(matches[0].as_str()),
            "selection outside the match set must not swallow Enter"
        );
        assert_eq!(
            cycle_match(Some(&id('y')), &matches, false).as_deref(),
            Some(matches[0].as_str())
        );
    }

    /// Stage C: the right-pane Actions section is gone entirely; actions live in
    /// the top-bar actions popover (see `stage_c_actions_menu_*` below).
    #[test]
    fn details_pane_has_no_actions_section() {
        let details = render_details_source();
        for forbidden in [
            "section(\"Actions\")",
            "available_actions",
            "action_buttons",
            "start_actions",
        ] {
            assert!(
                !details.contains(forbidden),
                "render_details must not contain {forbidden:?} after Stage C removed the right-pane Actions section: {details:?}"
            );
        }
    }

    fn render_details_source() -> String {
        let source = fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/src/panels.rs"))
            .expect("read panels source");
        source
            .split("fn render_details(")
            .nth(1)
            .expect("render_details function")
            .split("\nfn ")
            .next()
            .expect("end of render_details")
            .to_string()
    }

    /// The id is one monospace line; digests, open-record and per-node findings are gone.
    #[test]
    fn details_show_the_id_on_one_line_without_digest_or_open_record() {
        let details = render_details_source();
        for (forbidden, why) in [
            ("chunks(16)", "node id must not be split into 16-character chunks"),
            ("\"digest \"", "details must not show a digest row"),
            ("\"open record\"", "details must not offer an open record button"),
            ("open-record", "details must not render the open-record element"),
            ("format!(\"Findings", "details must not render a per-node Findings section"),
        ] {
            assert!(
                !details.contains(forbidden),
                "render_details must not contain {forbidden:?}: {why}"
            );
        }
        let id_children = [
            ".child(node.id.clone())",
            ".child(node.id.to_string())",
            ".child(id.to_string())",
            ".child(id)",
        ]
        .iter()
        .map(|needle| details.matches(needle).count())
        .sum::<usize>();
        assert_eq!(
            id_children, 1,
            "render_details must show the full node id on one line via a single child \
             (e.g. .child(node.id.clone()))"
        );
        assert!(
            details.contains("\"copy-id\"") && details.contains(".label(\"copy\")"),
            "render_details must keep the copy-id button, now labelled \"copy\""
        );
    }

    /// Head/Tail pins describe connectors, so decisions must not get those sections.
    #[test]
    fn head_and_tail_sections_are_connector_only() {
        let details = render_details_source();
        let head = details
            .find("(\"Head\"")
            .expect("Head section in render_details");
        let guard = details
            .find("Kind::Connector")
            .expect("Kind::Connector guard for Head/Tail sections");
        assert!(
            guard < head,
            "Kind::Connector guard must come before the (\"Head\" section; guard at {guard}, Head at {head}"
        );
        assert!(
            !details[..guard].contains("(\"Head\""),
            "no (\"Head\" section may render before the Kind::Connector guard"
        );
        let between = &details[guard..head];
        assert!(
            between.contains("if ") || between.contains("continue"),
            "the Kind::Connector guard must gate the Head/Tail loop with an if/continue"
        );
        assert!(
            details[head..].contains("(\"Tail\""),
            "the Tail section must stay alongside the connector-only Head section"
        );
    }

    /// The second detail tab is Rationale; the old Prose label is gone.
    #[test]
    fn rationale_tab_replaces_prose_label() {
        let source = fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/src/panels.rs"))
            .expect("read panels source");
        let rail = source
            .split("fn render_right_rail(")
            .nth(1)
            .expect("render_right_rail function")
            .split("\nfn ")
            .next()
            .expect("end of render_right_rail");
        assert!(
            rail.contains("\"Rationale\""),
            "right rail tab label must be `Rationale`"
        );
        assert!(
            !rail.contains("\"Prose\""),
            "right rail must not keep the old `Prose` tab label"
        );
    }

    /// Claim metadata shows drift/missing as plain coloured text (no Tag pills), Stage C.
    #[test]
    fn claim_rows_show_plain_drift_and_missing_text_but_drop_recorded_hashes() {
        let details = render_details_source();
        let start = details
            .find("for claim in &node.claims")
            .expect("claim-row renderer in render_details");
        let end = [
            "for (label, pins)",
            "Kind::Connector",
            "node.head",
            "section(\"Head\"",
        ]
        .iter()
        .filter_map(|marker| details[start..].find(marker))
        .min()
        .expect("end of claim-row renderer in render_details");
        let claims = &details[start..start + end];
        assert!(
            !claims.contains("badge(\"drift\"") && !claims.contains("badge(\"missing\""),
            "claim rows must not render drift/missing as badge() pills: {claims:?}"
        );
        assert!(
            claims.contains("\"drift\"") && claims.contains("\"missing\""),
            "claim rows must keep plain drift/missing text: {claims:?}"
        );
        assert!(
            claims.contains("theme::WARN") && claims.contains("theme::DANGER"),
            "plain drift/missing text must keep its WARN/DANGER colours: {claims:?}"
        );
        assert!(
            !claims.contains("\"recorded \""),
            "claim rows must not show the recorded <hash> prefix"
        );
    }

    /// If `badge()` survives Stage C it must still be a tinted Tag; if Stage C
    /// removes it, no production code may call it. Pinning its existence would
    /// over-constrain which of those the implementation chooses.
    #[test]
    fn badges_render_as_tinted_tags_if_the_helper_remains() {
        let source = fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/src/panels.rs"))
            .expect("read panels source");
        let production = source
            .split("\n#[cfg(test)]\nmod tests {")
            .next()
            .expect("start of the panels test module");
        if let Some(rest) = production.split("fn badge(").nth(1) {
            let badge = rest.split("\n}").next().expect("end of badge helper");
            for needle in [
                "Tag::new()",
                "TagVariant::Custom",
                "background.a = 0.18",
                "foreground: color.into()",
                ".child(text.into())",
            ] {
                assert!(
                    badge.contains(needle),
                    "badge() must render a tinted Tag ({needle:?}): {badge:?}"
                );
            }
            assert!(
                !badge.contains("div()"),
                "badge() must not hand-draw its chip: {badge:?}"
            );
        } else {
            assert!(
                !production.contains("badge("),
                "badge() was removed, so no production code may still call it"
            );
        }
    }

    /// The drawer now lives in the footer; the toolbar only keeps search, filters and reload.
    #[test]
    fn toolbar_drops_the_drawer_button_but_keeps_reload() {
        let source = fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/src/panels.rs"))
            .expect("read panels source");
        let toolbar = source
            .split("fn render_toolbar(")
            .nth(1)
            .expect("render_toolbar function")
            .split("\nfn ")
            .next()
            .expect("end of render_toolbar");
        for (forbidden, why) in [
            ("toolbar-drawer", "toolbar must not render a separate drawer button"),
            ("drawer_ready", "toolbar must not gate a drawer button on runs"),
        ] {
            assert!(
                !toolbar.contains(forbidden),
                "render_toolbar must not contain {forbidden:?}: {why}"
            );
        }
        assert!(
            toolbar.contains("\"reload\""),
            "render_toolbar must keep the reload button"
        );
    }

    /// The raw record tab and its file reader are gone from both panels and view state.
    #[test]
    fn record_tab_and_reader_are_gone() {
        let panels = fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/src/panels.rs"))
            .expect("read panels source");
        let production = panels
            .split("\n#[cfg(test)]\nmod tests {")
            .next()
            .expect("start of the panels test module");
        let detail_tab = production
            .split("enum DetailTab {")
            .nth(1)
            .expect("DetailTab enum")
            .split('}')
            .next()
            .expect("end of DetailTab");
        assert!(
            !detail_tab.contains("Record"),
            "DetailTab must not have a Record variant: {detail_tab:?}"
        );
        for (forbidden, why) in [
            ("tab-record", "right rail must not render a Record tab"),
            ("render_record", "raw record renderer must be removed"),
            ("read_record_text", "record file reader must be removed"),
        ] {
            assert!(
                !production.contains(forbidden),
                "src/panels.rs must not contain {forbidden:?}: {why}"
            );
        }

        let view = fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/src/view.rs"))
            .expect("read view source");
        let view_production = view
            .split("\n#[cfg(test)]\nmod tests {")
            .next()
            .expect("start of the view test module");
        for forbidden in ["record_text", "record_error"] {
            assert!(
                !view_production.contains(forbidden),
                "src/view.rs must not keep {forbidden:?} state after the Record tab was removed"
            );
        }
    }

    /// The full id and its copy button form one flex row directly under the title.
    #[test]
    fn details_id_and_copy_button_share_one_row() {
        let details = render_details_source();
        assert!(
            !details.contains("header_buttons"),
            "render_details must not build a separate `header_buttons` row below the id"
        );
        let id = details.find("node.id.clone()").expect("id child in render_details");
        let copy = details.find("\"copy-id\"").expect("copy-id button");
        let claims = details[copy..].find("Claims").expect("Claims section after the copy button") + copy;
        assert!(
            id < copy && copy < claims,
            "`copy-id` at {copy} must follow the id at {id} and precede Claims at {claims}"
        );
        let title = details[..id].find("node.title.clone()").expect("title in render_details");
        let row = &details[title..copy];
        assert!(row.contains(".flex()"), "the id/copy row must be a `.flex()` row: {row:?}");
        assert!(
            row.contains(".items_center()"),
            "the id/copy row must use `.items_center()`: {row:?}"
        );
        let button = &details[copy..claims];
        assert!(
            button.contains(".label(\"copy\")") && !button.contains(".label(\"copy id\")"),
            "the copy button label must be exactly \"copy\": {button:?}"
        );
        assert!(
            button.contains(".ghost()") && button.contains(".small()"),
            "the copy button must be ghost + small: {button:?}"
        );
        assert!(
            button.contains("Copy") && button.contains("⌘c"),
            "the copy button tooltip must be retained naming copy id / ⌘c: {button:?}"
        );
    }

    /// Stage C: kind·type is a muted line under the title (the bottom-right
    /// footer duplicate is gone), and the title itself is plain (no accent).
    #[test]
    fn kind_line_is_a_muted_line_under_the_title() {
        let details = render_details_source();
        let occurrences = details.matches("kind_label(node.kind)").count();
        assert_eq!(
            occurrences, 1,
            "render_details must render the kind line exactly once: {details:?}"
        );
        let kind = details.find("kind_label(node.kind)").expect("kind line in render_details");
        let title = details.find("node.title.clone()").expect("title in render_details");
        let claims = details.find("Claims").expect("Claims section");
        assert!(
            title < kind && kind < claims,
            "the kind line at {kind} must sit under the title at {title} and before Claims at {claims}"
        );
        let title_chain = &details[title.saturating_sub(300)..title];
        assert!(
            !title_chain.contains("ACCENT"),
            "the title must be plain, not accent-coloured: {title_chain:?}"
        );
        let kind_window = &details[kind.saturating_sub(400)..(kind + 120).min(details.len())];
        assert!(
            kind_window.contains("MUTED"),
            "the kind line under the title must be muted: {kind_window:?}"
        );
        assert!(
            kind_window.contains("·"),
            "the kind line must read kind · type: {kind_window:?}"
        );
    }

    /// The full id must own the remaining row width so `copy id` stays pinned to the right.
    #[test]
    fn details_id_element_fills_the_row_and_clamps_to_one_line() {
        let details = render_details_source();
        let id = details
            .find(".child(node.id.clone())")
            .expect("full id child in render_details");
        let start = details[..id]
            .rfind("div()")
            .expect("id element in render_details");
        let style = &details[start..id];
        assert!(
            style.contains(".flex_1()"),
            "the full id element must flex_1() to fill the id/copy row; got {style:?}"
        );
        assert!(
            style.contains(".line_clamp(1)"),
            "the full id element must line_clamp(1); got {style:?}"
        );
    }

    /// The component input renders the query; its surrounding frame keeps the compact
    /// 180×28 look and stops the press from reaching the window-level deactivation.
    #[test]
    fn search_field_click_stops_propagation() {
        let source = fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/src/panels.rs"))
            .expect("read panels source");
        let toolbar = source
            .split("fn render_toolbar(")
            .nth(1)
            .expect("render_toolbar function")
            .split("\nfn ")
            .next()
            .expect("end of render_toolbar");
        let input = toolbar
            .find("TextInput::new(&view.search_input)")
            .expect("toolbar must render the component TextInput bound to search_input");
        let field = toolbar.find("\"search-field\"").expect("search field id");
        assert!(field < input, "the input must sit inside the search field frame");
        assert!(
            toolbar[input..].contains(".appearance(false)"),
            "the component must not draw a second border over the field frame"
        );
        let mouse_down = toolbar[field..]
            .find(".on_mouse_down(")
            .map(|index| field + index)
            .expect("search field on_mouse_down");
        let end = toolbar[mouse_down..]
            .find(".child(")
            .map(|index| mouse_down + index)
            .unwrap_or(toolbar.len());
        let handler = &toolbar[mouse_down..end];
        assert!(
            handler.contains("focus_search"),
            "search field click must refocus the field: {handler:?}"
        );
        assert!(
            handler.contains("stop_propagation"),
            "search field click must stop propagation: {handler:?}"
        );
    }

    #[test]
    fn reset_layout_button_clears_manual_positions() {
        let source = fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/src/panels.rs"))
            .expect("read panels source");
        let production = source
            .split("\n#[cfg(test)]\nmod tests {")
            .next()
            .expect("start of the panels test module");
        let toolbar = production
            .split("fn render_toolbar(")
            .nth(1)
            .expect("render_toolbar function")
            .split("\nfn ")
            .next()
            .expect("end of render_toolbar");
        for needle in ["\"reset-layout\"", "view.positions.is_empty()", "view.reset_positions(", ".label(\"reset\")"] {
            assert!(
                toolbar.contains(needle),
                "render_toolbar must contain {needle:?} for the reset-layout control: {toolbar:?}"
            );
        }
        assert!(
            !toolbar.contains(".label(\"reset layout\")"),
            "the reset button label must be exactly \"reset\", not \"reset layout\": {toolbar:?}"
        );
    }

    // (label pin for reset lives in reset_layout_button_clears_manual_positions above)

    /// The filter controls live inside a controlled component Popover, not inline chips.
    #[test]
    fn filter_dropdown_replaces_inline_chips() {
        fn production_source(name: &str) -> String {
            let source = fs::read_to_string(format!(
                "{}/src/{name}",
                env!("CARGO_MANIFEST_DIR")
            ))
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

        fn function_source<'a>(source: &'a str, name: &str) -> &'a str {
            let start = source
                .find(name)
                .unwrap_or_else(|| panic!("missing function {name}"));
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

        let panels_src = production_source("panels.rs");
        let toolbar = function_source(&panels_src, "fn render_toolbar(");
        for (needle, why) in [
            ("render_filters_menu(view, cx)", "the toolbar must mount the filters popover"),
            ("TextInput::new(&view.search_input)", "the query must use the component input"),
            ("Button::new(\"settings-button\")", "settings must be a component button"),
            ("Button::new(\"reload\")", "reload must be a component button"),
            ("Button::new(\"reset-layout\")", "reset layout must be a component button"),
            ("render_actions_menu(view, cx)", "the toolbar must mount the actions popover (Stage C)"),
        ] {
            assert!(
                toolbar.contains(needle),
                "render_toolbar must contain {needle:?}: {why}; got {toolbar:?}"
            );
        }
        for (needle, why) in [
            ("\"filter-stale\"", "inline filter chips must be removed from the toolbar"),
            ("FilterKey::toggle", "toggling now happens inside the dropdown"),
            ("\"diff-toggle\"", "the diff toggle must live in the actions popover, not the toolbar (Stage C)"),
        ] {
            assert!(
                !toolbar.contains(needle),
                "render_toolbar must not contain {needle:?}: {why}; got {toolbar:?}"
            );
        }

        let menu = function_source(&panels_src, "fn render_filters_menu(");
        for (needle, why) in [
            ("fn render_filters_menu(", "the dropdown renderer must exist"),
            ("view: &mut AppView", "the renderer must receive the mutable view"),
            ("cx: &mut Context<AppView>", "the renderer must receive the context"),
            ("AnyElement", "the renderer must return an element"),
            ("Popover::new(\"filters-popover\")", "the dropdown must be a component Popover"),
            (".open(view.filters_open)", "the popover must follow the view state"),
            (".trigger(filters_button)", "the filters button must anchor the popover"),
            (".on_open_change(", "open/close and outside presses must update the view"),
            (".content(", "the filter controls must live in the popover content"),
            ("Button::new(\"filters-menu\")", "the trigger must be a component Button"),
            ("\"filter-stale\"", "the stale row must live in the menu"),
            ("\"filter-drift\"", "the drift row must live in the menu"),
            ("\"filter-problems\"", "the problems row must live in the menu"),
            ("Checkbox::new(id)", "rows must be component Checkboxes"),
            ("FilterKey::toggle", "each row must toggle its filter axis"),
            ("stop_propagation", "a row press must not close the menu"),
            ("actions_open = false", "opening filters must close the actions menu (Stage C mutual exclusion)"),
        ] {
            assert!(
                menu.contains(needle),
                "render_filters_menu must contain {needle:?}: {why}; got {menu:?}"
            );
        }
        assert!(
            !menu.contains(".absolute()") && !menu.contains("TOOLBAR_H+4"),
            "the hand-drawn absolute overlay must be replaced by Popover anchoring: {menu:?}"
        );

        let view = production_source("view.rs");
        let render = function_source(&view, "fn render(");
        assert!(
            render.contains(".child(panels::render_toolbar"),
            "the toolbar (and its popover) must remain the first root child: {render:?}"
        );
        assert!(
            !render.contains("render_filters_menu(") && !render.contains("render_settings("),
            "the popover and dialog mount from the toolbar/dialog layer, not as root children: {render:?}"
        );
        // Outside presses still close the menu: the root mouse-down clears the same state,
        // and the popover's own outside dismissal reports back through on_open_change.
        assert!(
            render.contains("filters_open = false"),
            "the root mouse-down must still close the filter menu: {render:?}"
        );
        assert!(
            render.contains("actions_open = false"),
            "the root mouse-down must also close the actions menu (Stage C): {render:?}"
        );
    }

    /// The menu button counts active axes, and the pure count helper is exact.
    #[test]
    fn filter_menu_button_shows_active_count() {
        let mut filters = Filters::default();
        assert_eq!(filters.active_count(), 0, "no axes active");
        filters.stale = true;
        assert_eq!(filters.active_count(), 1, "stale only");
        filters.problems = true;
        assert_eq!(filters.active_count(), 2, "stale and problems");
        filters.drift = true;
        assert_eq!(filters.active_count(), 3, "all three axes");

        fn function_source<'a>(source: &'a str, name: &str) -> &'a str {
            let start = source
                .find(name)
                .unwrap_or_else(|| panic!("missing function {name}"));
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

        let source = fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/src/panels.rs"))
            .expect("read panels source");
        let cut = source
            .find("\n#[cfg(test)]\nmod tests {")
            .expect("start of the panels test module");
        let production = &source[..cut];
        let menu = function_source(production, "fn render_filters_menu(");
        assert!(
            menu.contains("active_count("),
            "the filters-menu button label must use active_count(): {menu:?}"
        );
        assert!(
            menu.contains("Button::new(\"filters-menu\")")
                && menu.contains("format!(\"filters {active}\")"),
            "the counted button must be the filters-menu control: {menu:?}"
        );
    }

    /// Opening the popover or toggling a filter row leaves search mode; the popover's
    /// trigger stops the press before the root handler can see it.
    #[test]
    fn filter_menu_controls_leave_search_mode() {
        let source = fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/src/panels.rs"))
            .expect("read panels source");
        let production = source
            .split("\n#[cfg(test)]\nmod tests {")
            .next()
            .expect("start of the panels test module");

        fn scoped<'a>(source: &'a str, signature: &str) -> &'a str {
            let start = source
                .find(signature)
                .unwrap_or_else(|| panic!("missing {signature}"));
            let end = source[start..]
                .find("\nfn ")
                .map(|index| start + index)
                .unwrap_or(source.len());
            &source[start..end]
        }

        let menu = scoped(production, "fn render_filters_menu(");
        let change = menu
            .find(".on_open_change(")
            .expect("popover open-change handler");
        let content = menu[change..]
            .find(".content(")
            .map(|index| change + index)
            .expect("popover content follows its open-change handler");
        let open_handler = &menu[change..content];
        for needle in [
            "view.filters_open = open",
            "actions_open = false",
            "view.search.active = false",
            "view.terminal_focused = false",
            "cx.notify()",
        ] {
            assert!(
                open_handler.contains(needle),
                "opening/closing the popover must do {needle:?}: {open_handler:?}"
            );
        }

        let toggle = menu
            .find("FilterKey::toggle(")
            .expect("filter row toggle");
        let onclick = menu[..toggle]
            .rfind(".on_click(")
            .expect("filter row handler");
        let row_handler = &menu[onclick..];
        for needle in ["search.active = false", "stop_propagation"] {
            assert!(
                row_handler.contains(needle),
                "render_filters_menu row handler must contain {needle:?}: {row_handler:?}"
            );
        }
    }

    #[test]
    fn card_badges_show_only_stale_and_drift_with_counts() {
        let fresh = node(&id('k'));
        assert!(
            card_badges(&fresh).is_empty(),
            "a fresh node must have no card badges"
        );

        let mut mixed = node(&id('k'));
        mixed.bad.stale = 2;
        mixed.bad.drift = 1;
        let badges = card_badges(&mixed);
        let labels = badges
            .iter()
            .map(|(label, _)| label.as_str())
            .collect::<Vec<_>>();
        assert_eq!(
            labels,
            ["stale 2", "drift 1"],
            "card badges must show only stale and drift, in that order, with counts: {labels:?}"
        );
        assert_eq!(
            badges[0].1, *theme::WARN,
            "stale card badge must use WARN: {:?}", badges[0].1
        );
        assert_eq!(
            badges[1].1, *theme::WARN,
            "drift card badge must use WARN: {:?}", badges[1].1
        );

        let mut stale_only = node(&id('k'));
        stale_only.bad.stale = 1;
        let badges = card_badges(&stale_only);
        let labels = badges
            .iter()
            .map(|(label, _)| label.as_str())
            .collect::<Vec<_>>();
        assert_eq!(
            labels,
            ["stale 1"],
            "stale alone must produce exactly one counted badge: {labels:?}"
        );
    }

    #[test]
    fn status_badges_add_pin_and_rationale_flags() {
        let mut all = node(&id('k'));
        all.bad.stale = 1;
        all.bad.drift = 2;
        all.bad.unpinned = 1;
        all.bad.dangling = 2;
        all.bad.missing_claim = 1;
        all.bad.missing_rationale = true;
        all.bad.no_rationale = true;

        let expected = [
            ("stale 1", *theme::WARN),
            ("drift 2", *theme::WARN),
            ("unpinned 1", *theme::WARN),
            ("dangling 2", *theme::DANGER),
            ("missing 1", *theme::DANGER),
            ("missing rationale", *theme::DANGER),
            ("no rationale", *theme::MUTED),
        ];
        let badges = status_badges(&all);
        assert_eq!(
            badges.len(),
            expected.len(),
            "status badges must add pin and rationale flags in order: {badges:?}"
        );
        for ((label, color), (want_label, want_color)) in badges.iter().zip(expected.iter()) {
            assert_eq!(
                label, want_label,
                "status badge label mismatch: got {label:?}, expected {want_label:?}"
            );
            assert_eq!(
                *color, *want_color,
                "status badge {label:?} must use the expected colour: got {color:?}"
            );
        }
        assert!(
            !badges.iter().any(|(label, _)| label == "rationale 1"),
            "rationale flags must be wording, not counts: {badges:?}"
        );
    }

    #[test]
    fn rail_shows_the_status_strip_above_both_tabs() {
        let source = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/src/panels.rs"
        ))
        .expect("read panels source");
        let production = source
            .split("\n#[cfg(test)]\nmod tests {")
            .next()
            .expect("start of the panels test module");
        let rail = production
            .split("fn render_right_rail(")
            .nth(1)
            .expect("render_right_rail function");
        assert!(
            rail.contains("status_badges("),
            "render_right_rail must call status_badges("
        );
        let status = rail.find("status_badges(").expect("status_badges call in rail");
        let strip = rail.find("let strip").expect("strip built in rail");
        let body = rail
            .find("let body = match view.detail_tab")
            .expect("tab body match in rail");
        let child = rail.find(".child(strip)").expect("strip child in rail");
        let rail_body = rail.find(".child(body)").expect("body child in rail");
        let container = rail.find(".w(px(width))").expect("rail container chain");
        let end = rail.rfind(".into_any_element()").expect("rail chain end");
        assert!(
            status < body && strip < body,
            "the status strip must be built before the tab body match: status at {status}, strip at {strip}, body at {body}"
        );
        assert!(
            container < child && child < rail_body && rail_body < end,
            ".child(strip) at {child} must sit in the rail container chain before .child(body) at {rail_body}"
        );
        let strip_code = &rail[strip..body];
        assert!(
            !strip_code.contains("badge("),
            "the status strip must render plain coloured text, not badge() Tag pills (Stage C): {strip_code:?}"
        );
        assert!(
            strip_code.contains("·"),
            "the status strip must separate its plain labels with muted · separators: {strip_code:?}"
        );
        assert!(
            strip_code.contains("text_color") && strip_code.contains("color"),
            "the status strip labels must be coloured text runs: {strip_code:?}"
        );
    }

    /// A component Dialog owns the dimmed backdrop, Escape and backdrop dismissal; its
    /// content is component controls and every close path clears `settings_open`.
    #[test]
    fn settings_modal_closes_on_backdrop_but_not_panel() {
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

        let source = fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/src/panels.rs"))
            .expect("read panels source");
        let production = source
            .split("\n#[cfg(test)]\nmod tests {")
            .next()
            .expect("start of the panels test module")
            .lines()
            .map(|line| line.split("//").next().unwrap_or(""))
            .collect::<Vec<_>>()
            .join("\n");
        let modal = function_source(&production, "fn render_settings(");
        assert!(
            modal.contains("view: Entity<AppView>"),
            "the dialog builder needs the AppView entity: {modal:?}"
        );
        assert!(modal.contains("cx: &mut App"), "Dialog::new needs App: {modal:?}");
        assert!(modal.contains("-> Dialog"), "render_settings must return a component Dialog");
        assert!(modal.contains(".title(\"settings\")"), "the dialog needs a settings title: {modal:?}");
        for needle in [
            "Dialog::new(cx)",
            ".w(px(480.))",
            ".centered()",
            ".overlay(true)",
            ".overlay_closable(true)",
            ".keyboard(true)",
        ] {
            assert!(
                modal.contains(needle),
                "the Dialog shell must supply {needle:?} (dimmed backdrop, Escape and\n                 backdrop dismissal): {modal:?}"
            );
        }
        for hand_drawn in ["settings-backdrop", "settings-panel", ".on_mouse_down("] {
            assert!(
                !modal.contains(hand_drawn),
                "the hand-drawn modal must be replaced by Dialog: {hand_drawn:?}"
            );
        }

        let close = modal.find(".on_close(").expect("dialog on_close handler");
        let close_src = &modal[close..];
        assert!(
            close_src.contains("settings_open = false"),
            "every close path must clear settings_open: {close_src:?}"
        );

        let toggle = modal.find("Switch::new(\"setting-hide-connectors\")").expect("component switch");
        let toggle_src = &modal[toggle..];
        for needle in [".label(\"hide connectors\")", ".checked(", "toggle_hide_connectors(", "stop_propagation"] {
            assert!(
                toggle_src.contains(needle),
                "the hide-connectors switch must do {needle:?}: {toggle_src:?}"
            );
        }

        let close_button = modal.find("Button::new(\"settings-close\")").expect("close button id");
        let close_button_src = &modal[close_button..];
        assert!(
            close_button_src.contains("window.close_dialog(cx)")
                && close_button_src.contains("settings_open = false"),
            "the close button must dismiss the dialog and clear state: {close_button_src:?}"
        );

        let file = modal.find("Button::new(\"open-settings-file\")").expect("settings file button");
        let file_src = &modal[file..];
        for needle in [
            "settings::path(",
            "exists(",
            "fs::create_dir_all(",
            "fs::write(",
            "settings::render(",
            "view.open_editor(path, window, cx)",
            "settings_open = false",
        ] {
            assert!(
                file_src.contains(needle),
                "open settings.json must still do {needle:?}: {file_src:?}"
            );
        }
        assert!(
            !file_src.contains(".unwrap(") && !file_src.contains(".expect("),
            "settings file I/O must stay best effort: {file_src:?}"
        );
    }

    /// The settings dialog gains a single-line agent command field with a visible
    /// label/hint, a save button and an inline danger-coloured error, while keeping
    /// every existing control and close path.
    #[test]
    fn settings_dialog_has_agent_command_input_save_button_and_inline_error() {
        let panels = stage_c_production("panels.rs");
        let modal = stage_c_fn(&panels, "fn render_settings(");
        assert!(
            modal.contains("TextInput::new(") || modal.contains("Input::new("),
            "render_settings must render the single-line component input for the agent command: {modal:?}"
        );
        assert!(
            !modal.contains("Textarea::new(") && !modal.contains("Textarea"),
            "the agent command field must be a single-line input, not a Textarea: {modal:?}"
        );
        assert!(
            modal.contains("setting-agent-command"),
            "the agent command field wrapper must carry the stable id setting-agent-command: {modal:?}"
        );
        assert!(
            modal.contains("settings_command_input"),
            "render_settings must bind the input to AppView.settings_command_input: {modal:?}"
        );
        let save_at = modal
            .find("Button::new(\"setting-agent-command-save\")")
            .unwrap_or_else(|| {
                panic!("missing setting-agent-command-save button in render_settings: {modal:?}")
            });
        let save_rest = &modal[save_at..];
        let save_end = save_rest[1..]
            .find("Button::new(")
            .map(|offset| offset + 1)
            .unwrap_or(save_rest.len());
        let save = &save_rest[..save_end];
        for needle in [
            ".label(\"save command\")",
            ".tooltip(",
            "save_settings_command(",
        ] {
            assert!(
                save.contains(needle),
                "the save command button must contain {needle:?}: {save:?}"
            );
        }
        for needle in ["agent command", "empty", "{prompt}"] {
            assert!(
                modal.contains(needle),
                "the agent command field needs a visible label/hint mentioning {needle:?}: {modal:?}"
            );
        }
        assert!(
            modal.contains("settings_command_error"),
            "render_settings must read the inline command error state: {modal:?}"
        );
        let error_at = modal
            .find("settings_command_error")
            .expect("inline error read in render_settings");
        let error_scope = &modal[error_at..];
        assert!(
            error_scope.contains("DANGER"),
            "the inline command error must be coloured danger/red: {error_scope:?}"
        );
        for needle in [
            "Switch::new(\"setting-hide-connectors\")",
            "Switch::new(\"setting-group-by-type\")",
            "Button::new(\"group-layout-lanes\")",
            "Button::new(\"group-layout-clusters\")",
            "Button::new(\"open-settings-file\")",
            "Button::new(\"settings-close\")",
            "Dialog::new(cx)",
            ".overlay_closable(true)",
            ".on_close(",
        ] {
            assert!(
                modal.contains(needle),
                "render_settings must preserve {needle:?}: {modal:?}"
            );
        }
    }

    /// The settings Button hands off to the view helper, which closes competing state
    /// before opening the dialog so only one surface is up at a time.
    #[test]
    fn opening_settings_from_the_toolbar_closes_the_filters_menu() {
        let source = fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/src/panels.rs"))
            .expect("read panels source");
        let production = source
            .split("\n#[cfg(test)]\nmod tests {")
            .next()
            .expect("start of the panels test module")
            .lines()
            .map(|line| line.split("//").next().unwrap_or(""))
            .collect::<Vec<_>>()
            .join("\n");
        let start = production
            .find("Button::new(\"settings-button\")")
            .expect("settings Button in the toolbar");
        let end = production[start..]
            .find("Button::new(\"reload\")")
            .map(|offset| start + offset)
            .expect("next toolbar button after settings");
        let button = &production[start..end];
        assert!(
            button.contains("view.toggle_settings(window, cx)"),
            "this must open/close settings through the view helper: {button:?}"
        );
        // The button's stop_propagation keeps the root mouse-down handler from closing the
        // filters menu, so the helper must close it explicitly: only one modal at a time.
        assert!(
            button.contains("stop_propagation"),
            "the settings button press must not reach the root handler: {button:?}"
        );
        assert!(
            button.contains(".icon("),
            "the settings button must be an icon button (Stage C): {button:?}"
        );
        assert!(
            !button.contains(".label(\"settings\")"),
            "the settings button must not carry a \"settings\" text label (Stage C): {button:?}"
        );
        assert!(
            button.contains("Open settings"),
            "the settings button tooltip must be retained: {button:?}"
        );

        let view = fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/src/view.rs"))
            .expect("read view source");
        let production_view = view
            .split("\n#[cfg(test)]\nmod tests {")
            .next()
            .expect("start of the view test module");
        let helper_at = production_view
            .find("fn toggle_settings(")
            .expect("settings toggle helper in view.rs");
        let helper = &production_view[helper_at..];
        let helper_end = helper[1..]
            .find("\n    fn ")
            .map(|offset| offset + 1)
            .unwrap_or(helper.len());
        let helper = &helper[..helper_end];
        for needle in [
            "settings_open = true",
            "filters_open = false",
            "actions_open = false",
            "search.active = false",
            "terminal_focused = false",
            "window.open_dialog(cx,",
            "settings_open = false",
            "window.close_dialog(cx)",
        ] {
            assert!(
                helper.contains(needle),
                "toggle_settings must do {needle:?}: {helper:?}"
            );
        }
    }

    #[test]
    fn hidden_connectors_join_two_hop_neighbours() {
        let a = id('a');
        let c = id('c');
        let b = id('b');
        let unrelated = id('z');
        let mut connector = node(&c);
        connector.kind = deccy::record::Kind::Connector;
        let mut input = model(
            vec![node(&a), connector, node(&b), node(&unrelated)],
            Vec::new(),
            Vec::new(),
        );
        let edge = |from: &str, to: &str| crate::model::VisEdge {
            from: from.to_string(),
            to: to.to_string(),
            ends: Vec::new(),
            stale: false,
            unpinned: false,
            cycle: false,
            dangling: false,
        };
        input.edges = vec![edge(&a, &c), edge(&c, &b)];

        assert_eq!(
            visible_neighbours(&input, &a, false),
            BTreeSet::from([a.clone(), c.clone()]),
            "without hiding, neighbours stay direct"
        );
        assert_eq!(
            visible_neighbours(&input, &a, true),
            BTreeSet::from([a.clone(), b.clone()]),
            "a hidden connector joins its premise and conclusion"
        );
        assert_eq!(
            visible_neighbours(&input, &b, false),
            BTreeSet::from([b.clone(), c.clone()]),
        );
        assert_eq!(
            visible_neighbours(&input, &b, true),
            BTreeSet::from([b.clone(), a.clone()]),
            "the two-hop join works in reverse"
        );
        assert_eq!(
            visible_neighbours(&input, &unrelated, true),
            BTreeSet::from([unrelated.clone()]),
            "an unrelated decision stays alone"
        );
    }

    #[test]
    fn drawer_tabs_switch_content() {
        fn production_source() -> String {
            let source = fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/src/panels.rs"))
                .expect("read panels source");
            let cut = source
                .find("\n#[cfg(test)]\nmod tests {")
                .expect("test-module marker in panels.rs");
            source[..cut]
                .lines()
                .map(|line| line.split("//").next().unwrap_or(""))
                .collect::<Vec<_>>()
                .join("\n")
        }

        fn function_source<'a>(source: &'a str, signature: &str) -> &'a str {
            let start = source.find(signature).unwrap_or_else(|| panic!("missing {signature}"));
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

        let production = production_source();
        let drawer = function_source(&production, "fn render_drawer(");
        assert!(
            drawer.contains("view: &mut AppView")
                && drawer.contains("window: &mut Window")
                && drawer.contains("cx: &mut Context<AppView>"),
            "render_drawer must take the view, window and context: {drawer:?}"
        );
        assert!(drawer.contains("match view.drawer_tab"), "drawer must switch on its tab");
        for needle in [
            "TabBar::new(\"drawer-tabs\")",
            "Tab::new()",
            "\"drawer-tab-terminal\"",
            "\"drawer-tab-outputs\"",
            "\"drawer-tab-agent\"",
            "view.drawer_tab = tab",
            "view.terminal_focused = false",
            "if tab != DrawerTab::Terminal",
            "view.focus_keys(window, cx)",
        ] {
            assert!(
                drawer.contains(needle),
                "render_drawer must use a TabBar with the tab ids and focus handback ({needle:?})"
            );
        }
        let terminal_at = drawer.find("DrawerTab::Terminal").expect("terminal tab arm");
        let outputs_at = drawer.find("DrawerTab::Outputs").expect("outputs tab arm");
        let agent_at = drawer.find("DrawerTab::Agent =>").expect("agent tab arm");
        assert!(
            terminal_at < outputs_at && outputs_at < agent_at,
            "terminal, outputs and agent arms must stay in order"
        );
        let outputs = &drawer[outputs_at..agent_at];
        assert!(
            outputs.contains("for run in &view.runs") || outputs.contains("render_outputs("),
            "the outputs arm must keep the run log: {outputs:?}"
        );
        let agent_arm = &drawer[agent_at..];
        assert!(
            agent_arm.contains("no agent run yet")
                && agent_arm.contains("cancel_agent(")
                && agent_arm.contains("agent_log_text("),
            "the agent tab arm must render empty state, cancel and agent log: {agent_arm:?}"
        );
        assert!(
            production.contains("for run in &view.runs") || production.contains("view.runs.iter()"),
            "the current run log iteration must remain unchanged"
        );
        assert!(
            production.contains("run.header()") && production.contains("run.body()"),
            "the outputs body must still render existing run entries"
        );
    }

    /// The PTY grid must follow the drawer's measured bounds, not window-height estimates.
    #[test]
    fn terminal_grid_follows_the_measured_drawer() {
        fn production_source() -> String {
            let source = fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/src/panels.rs"))
                .expect("read panels source");
            let cut = source
                .find("\n#[cfg(test)]\nmod tests {")
                .expect("test-module marker in panels.rs");
            source[..cut]
                .lines()
                .map(|line| line.split("//").next().unwrap_or(""))
                .collect::<Vec<_>>()
                .join("\n")
        }

        fn brace_block<'a>(source: &'a str, signature: &str) -> &'a str {
            let start = source
                .find(signature)
                .unwrap_or_else(|| panic!("missing {signature}"));
            let open = start
                + source[start..]
                    .find('{')
                    .unwrap_or_else(|| panic!("no block for {signature}"));
            let mut depth = 0i32;
            for (offset, ch) in source[open..].char_indices() {
                match ch {
                    '{' => depth += 1,
                    '}' => {
                        depth -= 1;
                        if depth == 0 {
                            return &source[open..open + offset + 1];
                        }
                    }
                    _ => {}
                }
            }
            panic!("unbalanced block for {signature}");
        }

        let production = production_source();
        let drawer = brace_block(&production, "fn render_drawer(");
        assert!(
            !drawer.contains("view.drawer_h") && !drawer.contains("\"drawer-resize\""),
            "the drawer must not size itself from hand-rolled state: {drawer:?}"
        );
        let terminal_at = drawer.find("DrawerTab::Terminal").expect("terminal arm");
        let outputs_at = drawer.find("DrawerTab::Outputs").expect("outputs arm");
        assert!(terminal_at < outputs_at, "terminal arm must precede outputs arm");
        let terminal_arm = &drawer[terminal_at..outputs_at];
        assert!(
            !terminal_arm.contains("- 34.") && !terminal_arm.contains("- 32."),
            "grid math must not use window-height constants: {terminal_arm:?}"
        );

        let prepaint_at = terminal_arm
            .find(".on_prepaint(")
            .expect("the terminal body must measure its own bounds");
        let prepaint = brace_block(&terminal_arm[prepaint_at..], ".on_prepaint(");
        for needle in [
            "bounds", "grid_size(", "terminal_size", "window.defer(", "resize(", "cx.notify()",
        ] {
            assert!(
                prepaint.contains(needle),
                "the prepaint handler must contain {needle:?}: {prepaint:?}"
            );
        }
        assert!(
            !prepaint.contains("view.drawer_h")
                && !prepaint.contains("- 34.")
                && !prepaint.contains("- 32."),
            "the measured grid must not fall back to window math: {prepaint:?}"
        );
        let defer_at = prepaint
            .find("window.defer(")
            .expect("the prepaint handler must defer the PTY resize");
        let during_prepaint = &prepaint[..defer_at];
        assert!(
            during_prepaint.contains("read_with(") && !during_prepaint.contains("resize("),
            "prepaint may read the cached grid but must not resize the PTY: {during_prepaint:?}"
        );
        let deferred = brace_block(&prepaint[defer_at..], "window.defer(");
        for needle in ["if view.terminal_size != Some(size)", "session.resize(", "cx.notify()"] {
            assert!(
                deferred.contains(needle),
                "the deferred resize must re-check the cache and only then resize: {needle:?} in {deferred:?}"
            );
        }
    }

    #[test]
    fn render_editor_has_save_close_warn_and_dirty() {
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
            let start = source.find(signature).unwrap_or_else(|| panic!("missing {signature}"));
            let rest = &source[start..];
            let end = [
                "\nfn ", "\npub fn ", "\npub(crate) fn ",
                "\n    fn ", "\n    pub fn ", "\n    pub(crate) fn ",
            ]
            .iter()
            .filter_map(|marker| rest.find(marker))
            .min()
            .unwrap_or(rest.len());
            &rest[..end]
        }

        let production = production_source("panels.rs");
        let editor = function_source(&production, "fn render_editor(");
        assert!(
            editor.contains("window: &mut Window")
                && editor.contains("cx: &mut Context<AppView>")
                && editor.contains("-> AnyElement"),
            "render_editor must take the view/window/context and return AnyElement: {editor:?}"
        );
        for needle in [
            "\"editor-header\"", "Button::new(\"editor-save\")",
            "Button::new(\"editor-close\")", "\"editor-warn\"", "Tag::new()",
            "warn()", "is_dirty()", "\"dirty\"",
            "\"saved\"", "save_editor(",
            "request_close_editor(", ".flex_1()", "min_h(px(0.))",
        ] {
            assert!(
                editor.contains(needle),
                "render_editor must contain {needle:?} for the header/body: {editor:?}"
            );
        }
        assert!(
            editor.contains("UNSAVED_NOTICE")
                || editor.contains("unsaved — esc again to discard"),
            "the warning row must show the shared unsaved notice: {editor:?}"
        );
        for banned in [".queue(", "Command::", "native_editor"] {
            assert!(
                !editor.contains(banned),
                "render_editor must call the view directly, not {banned:?}: {editor:?}"
            );
        }
    }

    /// Regression: since the graph-underlay layout (Stage C) the editor and
    /// text-diff viewer float OVER the graph instead of replacing it, so
    /// their roots must paint an opaque background — previously only
    /// #editor-body did, and the graph showed through the header band.
    #[test]
    fn editor_and_text_diff_roots_paint_an_opaque_background_over_the_graph() {
        let production = hover_production_source("panels.rs");
        let editor = hover_function_source(&production, "fn render_editor(");
        let root_at = editor.find(".bg(*theme::BACKGROUND)").expect("editor root bg");
        let body_at = editor.find(".id(\"editor-body\")").expect("editor body");
        assert!(
            root_at < body_at,
            "the opaque bg must be on the editor root above #editor-body: {editor:?}"
        );
        let viewer = hover_function_source(&production, "fn render_text_diff_pane(");
        assert!(
            viewer.contains(".bg(*theme::BACKGROUND)"),
            "the text-diff pane root must paint an opaque background over the graph: {viewer:?}"
        );
    }

    #[test]
    fn text_diff_pane_offers_a_wrap_toggle_and_clips_to_the_centre() {
        let production = hover_production_source("panels.rs");
        let viewer = hover_function_source(&production, "fn render_text_diff_pane(");
        for needle in [
            "Button::new(\"diff-text-wrap\")",
            "if wrap { \"wrap on\" } else { \"wrap off\" }",
            ".tooltip(\"Toggle soft line wrapping of the diff\")",
            "toggle_diff_text_wrap(",
            "let wrap = view.diff_text_wrap;",
            ".overflow_hidden()",
            "text_diff_element(&key, state.as_ref(), wrap)",
        ] {
            assert!(
                viewer.contains(needle),
                "render_text_diff_pane must contain {needle:?}: {viewer:?}"
            );
        }
    }

    #[test]
    fn editor_body_uses_the_ibeam_cursor() {
        let production = hover_production_source("panels.rs");
        let imports = production.lines().take(30).collect::<Vec<_>>().join("\n");
        assert!(
            imports.contains("CursorStyle"),
            "panels.rs must import CursorStyle: {imports:?}"
        );

        let editor = hover_function_source(&production, "fn render_editor(");
        let body_at = editor
            .find(".id(\"editor-body\")")
            .unwrap_or_else(|| panic!("render_editor must render an editor-body: {editor:?}"));
        let body_chain = &editor[body_at..];
        let cursor = hover_call_source(body_chain, ".cursor(")
            .unwrap_or_else(|| panic!("editor-body must set a cursor: {body_chain:?}"));
        assert!(
            cursor.contains("CursorStyle::IBeam"),
            "editor-body must use the I-beam cursor so gpui sets it over the editor: {cursor:?}"
        );
        assert!(
            body_chain.contains(".child(")
                && (body_chain.contains("session.element()") || body_chain.contains("Editor::new(")),
            "editor-body must render the gpui component editor element, not an empty div: {body_chain:?}"
        );
        assert!(
            !body_chain.contains("mouseDown") && !body_chain.contains("on_mouse_down"),
            "editor-body must not intercept mouse down; the gpui editor owns its own hit testing: {body_chain:?}"
        );
        assert!(
            !production.contains("mouseDown:") && !production.contains("AppKit"),
            "do not add a custom mouseDown override or AppKit view to the gpui element tree"
        );
    }

    #[test]
    fn rail_has_no_edit_record_and_claims_use_the_builtin_editor() {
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
            let start = source.find(signature).unwrap_or_else(|| panic!("missing {signature}"));
            let rest = &source[start..];
            let end = [
                "\nfn ", "\npub fn ", "\npub(crate) fn ",
                "\n    fn ", "\n    pub fn ", "\n    pub(crate) fn ",
            ]
            .iter()
            .filter_map(|marker| rest.find(marker))
            .min()
            .unwrap_or(rest.len());
            &rest[..end]
        }

        let production = production_source("panels.rs");
        let details = function_source(&production, "fn render_details(");
        for forbidden in ["\"edit-record\"", "\"edit record\""] {
            assert!(
                !details.contains(forbidden),
                "Details tab must not contain an edit record button: {forbidden:?}"
            );
        }

        let claim_start = details
            .find("for claim in &node.claims")
            .expect("claim-row renderer in render_details");
        let claim_end = details[claim_start..]
            .find("for (label, pins)")
            .expect("end of claim-row renderer in render_details");
        let claims = &details[claim_start..claim_start + claim_end];
        for needle in ["on_mouse_down(", "open_editor("] {
            assert!(
                claims.contains(needle),
                "claim rows must open the built-in editor via {needle:?}: {claims:?}"
            );
        }
        assert!(
            !claims.contains("open_in_editor("),
            "claim rows must not use the external $EDITOR handler: {claims:?}"
        );

        let rationale = function_source(&production, "fn render_prose(");
        for needle in [
            "Button::new(\"edit-rationale\")", ".label(\"edit\")", "on_click(",
            "open_editor(", "if let Some(", "rationale", "\".deccy\"",
        ] {
            assert!(
                rationale.contains(needle),
                "Rationale tab must edit the pointer path via {needle:?}: {rationale:?}"
            );
        }
        for forbidden in [
            "\"open rationale\"", "\"open-rationale\"", "open_in_editor(",
        ] {
            assert!(
                !rationale.contains(forbidden),
                "Rationale tab must not contain the external editor button: {forbidden:?}"
            );
        }
        let button_at = rationale.find("Button::new(\"edit-rationale\")").expect("edit button");
        let pointer_at = rationale.find("if let Some(").expect("pointer guard");
        let wrapper = &rationale[pointer_at..button_at];
        assert!(
            wrapper.contains("justify_end()"),
            "rationale edit button must be right-flushed with justify_end() in its own block: {wrapper:?}"
        );
        assert!(
            pointer_at < button_at,
            "edit-rationale must render only when the node has a rationale pointer"
        );
    }

    /// Production source only: the test module must never satisfy one of its own guards.
    fn hover_production_source(file: &str) -> String {
        let source = fs::read_to_string(format!("{}/src/{file}", env!("CARGO_MANIFEST_DIR")))
            .unwrap_or_else(|error| panic!("read src/{file}: {error}"));
        let cut = source
            .find("\n#[cfg(test)]\nmod tests {")
            .unwrap_or_else(|| panic!("test-module marker in src/{file}"));
        source[..cut]
            .lines()
            .map(|line| line.split("//").next().unwrap_or(""))
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn hover_function_source<'a>(production: &'a str, signature: &str) -> &'a str {
        let start = production
            .find(signature)
            .unwrap_or_else(|| panic!("missing {signature}"));
        let rest = &production[start..];
        let end = ["\nfn ", "\npub fn ", "\npub(crate) fn "]
            .iter()
            .filter_map(|marker| rest.find(marker))
            .min()
            .unwrap_or(rest.len());
        &rest[..end]
    }

    fn hover_chain<'a>(scope: &'a str, id_needle: &str, label: &str) -> &'a str {
        let at = scope
            .find(id_needle)
            .unwrap_or_else(|| panic!("missing {id_needle} for {label}"));
        let rest = &scope[at..];
        let click = rest
            .find(".on_mouse_down(")
            .unwrap_or_else(|| panic!("missing on_mouse_down after {id_needle} for {label}"));
        &rest[..click + ".on_mouse_down(".len()]
    }

    fn hover_call_source<'a>(source: &'a str, marker: &str) -> Option<&'a str> {
        let at = source.find(marker)?;
        let open = at + marker.len() - 1;
        let mut depth = 0i32;
        for (offset, ch) in source[open..].char_indices() {
            match ch {
                '(' => depth += 1,
                ')' => {
                    depth -= 1;
                    if depth == 0 {
                        return Some(&source[at..open + offset + 1]);
                    }
                }
                _ => {}
            }
        }
        None
    }

    #[test]
    fn component_controls_own_their_affordances() {
        let panels = hover_production_source("panels.rs");
        let view = hover_production_source("view.rs");
        let toolbar = hover_function_source(&panels, "fn render_toolbar(");
        let filters = hover_function_source(&panels, "fn render_filters_menu(");
        let settings = hover_function_source(&panels, "fn render_settings(");
        let details = hover_function_source(&panels, "fn render_details(");
        let prose = hover_function_source(&panels, "fn render_prose(");
        let drawer = hover_function_source(&panels, "fn render_drawer(");
        let editor = hover_function_source(&panels, "fn render_editor(");
        let rail = hover_function_source(&panels, "fn render_right_rail(");
        let actions_menu = hover_function_source(&panels, "fn render_actions_menu(");

        // Toolbar and dialog controls are library components now: they get their pointer
        // cursor and hover fill from gpui-component instead of HoverChrome.
        for (needle, why) in [
            ("Button::new(\"settings-button\")", "settings trigger"),
            ("Button::new(\"reload\")", "reload button"),
            ("Button::new(\"reset-layout\")", "reset button"),
        ] {
            assert!(
                toolbar.contains(needle),
                "render_toolbar must render the component {why}: {toolbar:?}"
            );
        }
        assert!(
            filters.contains("Button::new(\"filters-menu\")"),
            "the filters popover must anchor to a component Button: {filters:?}"
        );
        for (needle, why) in [
            ("Button::new(\"actions-menu\")", "actions trigger"),
            ("Button::new(\"diff-toggle\")", "diff row inside the actions popover"),
        ] {
            assert!(
                actions_menu.contains(needle),
                "render_actions_menu must render the component {why}: {actions_menu:?}"
            );
        }
        assert!(
            !actions_menu.contains(".hover_chrome()"),
            "component actions-menu controls must not use HoverChrome: {actions_menu:?}"
        );
        assert!(
            !toolbar.contains(".hover_chrome()") && !filters.contains(".hover_chrome()"),
            "component toolbar/filter controls must not use HoverChrome: {toolbar:?}"
        );
        for (needle, why) in [
            ("Switch::new(\"setting-hide-connectors\")", "hide connectors switch"),
            ("Switch::new(\"setting-group-by-type\")", "group by type switch"),
            ("Button::new(\"settings-close\")", "close button"),
            ("Button::new(\"open-settings-file\")", "open settings button"),
        ] {
            assert!(
                settings.contains(needle),
                "render_settings must render the component {why}: {settings:?}"
            );
        }
        assert!(
            !settings.contains(".hover_chrome()"),
            "component dialog controls must not use HoverChrome: {settings:?}"
        );

        // These controls use the component library's own hover/press states.
        for (needle, scope, label) in [
            ("Button::new(\"copy-id\")", details, "copy id"),
            ("Button::new(\"edit-rationale\")", prose, "edit rationale"),
            ("TabBar::new(\"drawer-tabs\")", drawer, "drawer tabs"),
            ("Tab::new()", drawer, "drawer tabs"),
            ("Button::new(\"terminal-scroll-bottom\")", drawer, "scroll bottom"),
            ("Button::new(\"editor-save\")", editor, "save"),
            ("Button::new(\"editor-close\")", editor, "close"),
            ("Tag::new()", editor, "warning chip"),
        ] {
            assert!(
                scope.contains(needle),
                "{label} must use {needle}: {scope:?}"
            );
            assert!(
                !scope.contains(".hover_chrome()"),
                "{label} must let the component supply its hover affordance: {scope:?}"
            );
        }

        for id in ["filter-stale", "filter-drift", "filter-problems"] {
            assert!(
                filters.contains(&format!("\"{id}\"")),
                "render_filters_menu must still declare the {id} component row"
            );
        }
        assert!(
            filters.contains("Checkbox::new(id)"),
            "filter rows must be component Checkboxes: {filters:?}"
        );

        for id in ["tab-details", "tab-prose"] {
            assert!(
                rail.contains(&format!("\"{id}\"")),
                "render_right_rail must still declare the {id} tab"
            );
        }
        assert!(
            rail.contains("TabBar::new(\"rail-tabs\")")
                && rail.contains("view.detail_tab = if *index == 0"),
            "the rail tabs must be a component TabBar that switches detail_tab: {rail:?}"
        );
        assert!(
            !rail.contains(".hover_chrome()"),
            "the rail tabs must not add a hand-drawn hover affordance: {rail:?}"
        );

        let toggle = hover_function_source(&view, "fn render(");
        assert!(
            toggle.contains("Button::new(\"drawer-toggle\")"),
            "the drawer-toggle must be a component Button: {toggle:?}"
        );
        assert!(
            !toggle.contains(".hover_chrome()"),
            "the drawer-toggle must not add a hand-drawn hover affordance: {toggle:?}"
        );
    }

    #[test]
    fn claim_paths_point_and_underline_on_hover() {
        let production = hover_production_source("panels.rs");
        let details = hover_function_source(&production, "fn render_details(");
        let start = details
            .find("for claim in &node.claims")
            .expect("claim-row renderer in render_details");
        let end = details[start..]
            .find("for (label, pins)")
            .expect("end of claim-row renderer in render_details");
        let claims = &details[start..start + end];

        let cursor = hover_call_source(claims, ".cursor(")
            .expect("claim path must set a cursor: {claims:?}");
        assert!(
            cursor.contains("CursorStyle::PointingHand"),
            "claim paths must use a pointing hand cursor: {cursor:?}"
        );
        let hover = hover_call_source(claims, ".hover(")
            .expect("claim path must have a hover style: {claims:?}");
        assert!(
            hover.contains(".underline()"),
            "claim paths must underline on hover: {hover:?}"
        );
        assert!(
            hover.contains("theme::ACCENT"),
            "claim paths must keep the accent text hover: {hover:?}"
        );
        assert!(
            claims.contains("open_editor("),
            "claim paths must still open the built-in editor: {claims:?}"
        );
    }

    // Stage-1 gates read production text only: comments are dropped so a prose comment
    // cannot satisfy a rendering assertion.
    fn prose_production(file: &str) -> String {
        let path = format!("{}/src/{file}", env!("CARGO_MANIFEST_DIR"));
        let source =
            fs::read_to_string(&path).unwrap_or_else(|error| panic!("read {path}: {error}"));
        let cut = source
            .find("\n#[cfg(test)]\nmod tests {")
            .unwrap_or(source.len());
        source[..cut]
            .lines()
            .map(|line| line.split("//").next().unwrap_or(""))
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn prose_fn<'a>(production: &'a str, signature: &str) -> &'a str {
        let start = production
            .find(signature)
            .unwrap_or_else(|| panic!("missing {signature}"));
        let rest = &production[start..];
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

    /// Extract `fn prose_is_markdown` from one production file, brace-matching from the
    /// function's own opening brace. The offset is relative to the match, not the file.
    fn prose_helper_source_from(raw: &str) -> Option<String> {
        let cut = raw
            .find("\n#[cfg(test)]\nmod tests {")
            .unwrap_or(raw.len());
        let production = raw[..cut]
            .lines()
            .map(|line| line.split("//").next().unwrap_or(""))
            .collect::<Vec<_>>()
            .join("\n");
        let at = production.find("fn prose_is_markdown(")?;
        let open = at
            + production[at..]
                .find('{')
                .unwrap_or_else(|| panic!("prose_is_markdown must be a function"));
        let mut depth = 0i32;
        for (offset, ch) in production[open..].char_indices() {
            match ch {
                '{' => depth += 1,
                '}' => {
                    depth -= 1;
                    if depth == 0 {
                        return Some(production[at..open + offset + 1].to_string());
                    }
                }
                _ => {}
            }
        }
        panic!("unbalanced prose_is_markdown");
    }

    fn prose_helper_source() -> String {
        for file in ["editor.rs", "prose.rs", "panels.rs", "view.rs"] {
            // The helper may live in a new module; a missing file is not a failure here.
            let path = format!("{}/src/{file}", env!("CARGO_MANIFEST_DIR"));
            let raw = match fs::read_to_string(&path) {
                Ok(source) => source,
                Err(_) => continue,
            };
            if let Some(helper) = prose_helper_source_from(&raw) {
                return helper;
            }
        }
        panic!(
            "prose_is_markdown helper is missing (expected next to language_for_path \
             or in src/prose.rs)"
        );
    }

    /// The closing brace matching the opening brace at `open`.
    fn prose_closing_brace(source: &str, open: usize) -> usize {
        assert_eq!(source.as_bytes()[open], b'{', "expected an opening brace");
        let mut depth = 0i32;
        for (offset, ch) in source[open..].char_indices() {
            match ch {
                '{' => depth += 1,
                '}' => {
                    depth -= 1;
                    if depth == 0 {
                        return open + offset;
                    }
                }
                _ => {}
            }
        }
        panic!("unbalanced braces in render_prose");
    }

    /// Top-level `if` / `else if` guards and bodies of a function, in source order.
    fn prose_if_branches(function: &str) -> Vec<(String, String)> {
        let mut branches = Vec::new();
        let mut search = 0;
        while let Some(relative) = function[search..].find("if ") {
            let start = search + relative;
            search = start + 3;
            if branches
                .iter()
                .any(|(_, _, body_start, body_end)| start > *body_start && start < *body_end)
            {
                continue; // nested inside a branch we already captured
            }
            let open = start
                + function[start..]
                    .find('{')
                    .unwrap_or_else(|| panic!("if at {start} has no body: {function:?}"));
            let close = prose_closing_brace(function, open);
            branches.push((
                function[start..open].trim().to_string(),
                function[open + 1..close].to_string(),
                open,
                close,
            ));
            search = close + 1;
        }
        branches
            .into_iter()
            .map(|(guard, body, _, _)| (guard, body))
            .collect()
    }

    /// The expression passed to the first `.child(..)` in a branch body.
    fn prose_child_expr(body: &str) -> String {
        let at = body
            .find(".child(")
            .unwrap_or_else(|| panic!("branch has no child: {body:?}"))
            + ".child(".len();
        let mut depth = 1i32;
        for (offset, ch) in body[at..].char_indices() {
            match ch {
                '(' => depth += 1,
                ')' => {
                    depth -= 1;
                    if depth == 0 {
                        return body[at..at + offset].trim().to_string();
                    }
                }
                _ => {}
            }
        }
        panic!("unbalanced .child() in branch: {body:?}");
    }

    #[test]
    fn prose_helper_source_extracts_its_own_function_after_earlier_braces() {
        let raw = r#"//! Module docs with a brace { that is not code.
use std::path::Path;
fn unrelated() { let value = 1; let _ = value; }
pub fn prose_is_markdown(path: &Path) -> bool {
    let extension = path.extension().and_then(|v| v.to_str()).unwrap_or_default();
    matches!(extension, "md" | "mdx" | "markdown")
}
fn later() {}
"#;
        let helper = prose_helper_source_from(raw).expect("helper should be found");
        assert!(
            helper.starts_with("fn prose_is_markdown("),
            "must start at the helper, not an earlier brace: {helper:?}"
        );
        assert!(helper.contains("matches!"), "must include the real body: {helper:?}");
        assert!(!helper.contains("unrelated"), "must stop at the helper's brace: {helper:?}");
        assert!(!helper.contains("fn later"), "must not absorb later functions: {helper:?}");
    }

    #[test]
    fn prose_is_markdown_accepts_only_markdown_extensions() {
        use std::process::Command;
        static NEXT: AtomicUsize = AtomicUsize::new(0);

        let cases = [
            ("rationale/a.md", true),
            ("rationale/a.MD", true),
            ("rationale/a.Md", true),
            ("rationale/a.mdx", true),
            ("rationale/a.MDX", true),
            ("rationale/a.mDx", true),
            ("rationale/a.markdown", true),
            ("rationale/a.MARKDOWN", true),
            ("rationale/a.Markdown", true),
            ("rationale/a.txt", false),
            ("rationale/a.yaml", false),
            ("rationale/a.yml", false),
            ("rationale/a.json", false),
            ("rationale/a.md.bak", false),
            ("rationale/README", false),
        ];
        let mut program = String::from("use std::path::Path;\n");
        program.push_str(&prose_helper_source());
        program.push_str("\nfn main() {\n");
        for (path, expected) in cases {
            program.push_str(&format!(
                "assert_eq!(prose_is_markdown(Path::new({path:?})), {expected}, {path:?});\n"
            ));
        }
        program.push_str("}\n");

        let dir = std::env::temp_dir().join(format!(
            "deccy-prose-is-markdown-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&dir).expect("make helper check dir");
        let source = dir.join("check.rs");
        let binary = dir.join("check");
        fs::write(&source, program).expect("write helper check");
        let rustc = std::env::var("RUSTC").unwrap_or_else(|_| "rustc".to_string());
        let built = Command::new(rustc)
            .arg("--edition=2021")
            .arg("--crate-name")
            .arg("prose_check")
            .arg(&source)
            .arg("-o")
            .arg(&binary)
            .output()
            .expect("run rustc on the production helper");
        assert!(
            built.status.success(),
            "prose_is_markdown must compile as a standalone pure helper: {}",
            String::from_utf8_lossy(&built.stderr)
        );
        let ran = Command::new(&binary).output().expect("run helper check");
        let _ = fs::remove_dir_all(&dir);
        assert!(
            ran.status.success(),
            "prose_is_markdown must accept only .md/.mdx/.markdown, any case: {}",
            String::from_utf8_lossy(&ran.stderr)
        );
    }

    #[test]
    fn prose_renders_markdown_for_markdown_paths() {
        let panels = prose_production("panels.rs");
        let prose = prose_fn(&panels, "fn render_prose(");
        let view = prose_production("view.rs");
        let refresh = prose_fn(&view, "pub(crate) fn refresh_extras(");
        let theme = prose_production("theme.rs");

        assert!(
            refresh.contains("prose_is_markdown("),
            "rationale format must be chosen from the path: {refresh:?}"
        );
        assert!(
            refresh.contains("TextViewState::markdown("),
            "markdown rationale must get a markdown-parsed state: {refresh:?}"
        );
        assert!(
            refresh.contains("cx.new(") && refresh.contains("prose_view"),
            "the parsed state must be stored on AppView as a ProseView: {refresh:?}"
        );

        assert!(
            prose.contains("prose_view"),
            "the Rationale tab must render the cached ProseView for markdown: {prose:?}"
        );
        assert!(
            prose.contains("TextView::new("),
            "markdown rationale must render through component TextView, not a monospace div: {prose:?}"
        );
        assert!(
            prose.contains(".selectable(true)") && prose.contains(".scrollable(true)"),
            "rendered markdown must be selectable and scrollable: {prose:?}"
        );
        assert!(
            prose.contains("TextViewStyle") && prose.contains("highlight_theme"),
            "markdown code blocks must receive the app's dark highlight theme: {prose:?}"
        );
        assert!(
            theme.contains("fn highlight_theme(")
                && theme.contains("Theme::global(cx)")
                && theme.contains("highlight_theme.clone()"),
            "theme must expose the dark HighlightTheme installed by theme::install: {theme:?}"
        );
        assert!(
            prose.contains("highlight_theme("),
            "render_prose must ask theme.rs for the dark highlight theme: {prose:?}"
        );
        let link_at = prose
            .find(".on_link_click(")
            .expect("markdown links must have an explicit click handler");
        assert!(
            prose[link_at..].contains("cx.open_url("),
            "markdown links must open in the browser through cx.open_url: {prose:?}"
        );
        assert!(
            !prose.contains("FrontmatterPlugin") && !prose.contains("markdown_extensions("),
            "stage 1 must not enable frontmatter plugins: {prose:?}"
        );
    }

    #[test]
    fn prose_keeps_plain_text_faithful() {
        let panels = prose_production("panels.rs");
        let prose = prose_fn(&panels, "fn render_prose(");
        let view = prose_production("view.rs");
        let refresh = prose_fn(&view, "pub(crate) fn refresh_extras(");

        assert!(
            refresh.contains("prose_is_markdown("),
            "non-markdown rationale must skip the markdown parser: {refresh:?}"
        );
        assert!(
            refresh.contains("self.prose ="),
            "non-markdown text must still take the plain-text path: {refresh:?}"
        );
        assert!(
            prose.contains("prose_view"),
            "the markdown branch must be conditional on a cached ProseView: {prose:?}"
        );
        for needle in [
            "\"prose-scroll\"",
            "Button::new(\"edit-rationale\")",
            "\"select a node\"",
            "view.prose_error",
        ] {
            assert!(
                prose.contains(needle),
                "render_prose must keep {needle}: {prose:?}"
            );
        }
        // Inspect the real branch bodies, not a byte window around `Menlo`: a renamed
        // local must not be enough to move markdown tokens out of a gate.
        let branches = prose_if_branches(prose);
        let plain = branches
            .iter()
            .find(|(_, body)| {
                body.contains(".font_family(\"Menlo\")")
                    && body.contains(".text_size(px(theme::TEXT_BASE))")
                    && !body.contains("TextView::new(")
            })
            .unwrap_or_else(|| panic!("plain monospace branch missing from {branches:?}"));
        for needle in [".font_family(\"Menlo\")", ".whitespace_normal()"] {
            assert!(
                plain.1.contains(needle),
                "plain rationale must stay whitespace-faithful via {needle}: {:?}",
                plain.1
            );
        }
        let child = prose_child_expr(&plain.1);
        let source_is_prose = child.contains("view.prose")
            || prose.lines().any(|line| {
                let line = line.trim();
                let alias = child.strip_suffix(".clone()").unwrap_or(&child);
                line.strip_prefix(&format!("let {alias} =")).is_some_and(|rhs| {
                    rhs.contains("view.prose")
                        && (!rhs.contains("prose_error") || rhs.contains("view.prose"))
                })
            });
        assert!(
            source_is_prose,
            "the monospace branch must render the read prose, not an unrelated value: {child:?}"
        );
        for forbidden in ["TextView::new(", "TextViewState::markdown(", "prose_view"] {
            assert!(
                !plain.0.contains(forbidden) && !plain.1.contains(forbidden),
                "the monospace branch must not parse or render markdown ({forbidden}): {plain:?}"
            );
        }
    }

    /// The unreadable-file message keeps the old whitespace-faithful monospace styling, and a
    /// cached markdown view must never shadow a fresh read error.
    #[test]
    fn prose_error_keeps_the_original_monospace_styling() {
        let panels = prose_production("panels.rs");
        let prose = prose_fn(&panels, "fn render_prose(");
        let branches = prose_if_branches(prose);
        let error = branches
            .iter()
            .find(|(guard, _)| guard.contains("prose_error"))
            .unwrap_or_else(|| panic!("error branch missing from {branches:?}"));
        for needle in [
            ".font_family(\"Menlo\")",
            ".text_size(px(theme::TEXT_BASE))",
            ".whitespace_normal()",
        ] {
            assert!(
                error.1.contains(needle),
                "unreadable-file error must keep its original styling ({needle}): {:?}",
                error.1
            );
        }
        assert!(
            error.1.contains("error.clone()")
                || error.1.contains(".child("),
            "error branch must show the error text: {:?}",
            error.1
        );
        let markdown = branches
            .iter()
            .find(|(_, body)| body.contains("TextView::new("))
            .unwrap_or_else(|| panic!("markdown branch missing from {branches:?}"));
        assert!(
            !error.1.contains("TextView::new("),
            "an error must not fall through to the cached markdown view: {:?}",
            error.1
        );
        assert!(
            markdown.0.contains("markdown") || markdown.0.contains("prose_view"),
            "only a cached markdown view may render TextView: {:?}",
            markdown.0
        );
    }

    /// A Button's tooltip builder can sit anywhere in its chain, so take the source from
    /// its id up to the next Button in the same renderer rather than a fixed byte window.
    fn stage3_button_source<'a>(scope: &'a str, id: &str) -> &'a str {
        let needle = format!("Button::new({id})");
        let start = scope
            .find(&needle)
            .unwrap_or_else(|| panic!("missing control {id} in renderer: {scope:?}"));
        let after = start + needle.len();
        let end = scope[after..]
            .find("Button::new(")
            .map(|offset| after + offset)
            .unwrap_or(scope.len());
        &scope[start..end]
    }

    /// Every tooltip builder in the chain, in source order. A later `.tooltip("")`
    /// overrides an earlier good one, so finding only the first call is not enough.
    fn stage3_tooltip_calls(button: &str) -> Vec<&str> {
        let mut found = Vec::new();
        for marker in [".tooltip_with_action(", ".tooltip("] {
            let mut rest = button;
            while let Some(at) = rest.find(marker) {
                let call = hover_call_source(rest, marker)
                    .unwrap_or_else(|| panic!("unclosed {marker} in {button:?}"));
                found.push((at, call));
                rest = &rest[at + call.len()..];
            }
        }
        found.sort_by_key(|(at, _)| *at);
        found.into_iter().map(|(_, call)| call).collect()
    }

    fn stage3_first_arg(call: &str) -> &str {
        let open = call.find('(').unwrap_or_else(|| panic!("no argument list in {call:?}"));
        call[open + 1..call.len() - 1].trim()
    }

    /// The decoded contents of a plain string-literal first argument.
    fn stage3_literal_arg(call: &str) -> Option<String> {
        let rest = stage3_first_arg(call).strip_prefix('"')?;
        let mut text = String::new();
        let mut chars = rest.chars();
        while let Some(ch) = chars.next() {
            match ch {
                '"' => return Some(text),
                '\\' => {
                    if let Some(escaped) = chars.next() {
                        text.push(escaped);
                    }
                }
                _ => text.push(ch),
            }
        }
        None
    }

    fn stage3_single_tooltip<'a>(button: &'a str, label: &str) -> &'a str {
        let calls = stage3_tooltip_calls(button);
        assert_eq!(
            calls.len(),
            1,
            "{label} must have exactly one tooltip builder, not an overridden/duplicated one: {button:?}"
        );
        let call = calls[0];
        let arg = stage3_first_arg(call);
        assert!(
            !arg.is_empty() && arg != "\"\"",
            "{label} tooltip text must not be empty: {call:?}"
        );
        if !arg.contains("label()") {
            let text = stage3_literal_arg(call)
                .unwrap_or_else(|| panic!("{label} tooltip must be a non-empty string: {call:?}"));
            assert!(
                !text.trim().is_empty(),
                "{label} tooltip text must not be empty: {call:?}"
            );
        }
        call
    }

    /// Every listed control must expose an action-naming tooltip; source-level so the
    /// gate survives unrelated visual refactors of the surrounding render tree.
    #[test]
    fn stage3_buttons_explain_their_actions_with_tooltips() {
        let panels = hover_production_source("panels.rs");
        let toolbar = hover_function_source(&panels, "fn render_toolbar(");
        let filters = hover_function_source(&panels, "fn render_filters_menu(");
        let settings = hover_function_source(&panels, "fn render_settings(");
        let details = hover_function_source(&panels, "fn render_details(");
        let prose = hover_function_source(&panels, "fn render_prose(");
        let drawer = hover_function_source(&panels, "fn render_drawer(");
        let editor = hover_function_source(&panels, "fn render_editor(");
        let actions_menu = hover_function_source(&panels, "fn render_actions_menu(");

        for (id, scope, label, expected) in [
            ("\"settings-button\"", toolbar, "settings button", "settings"),
            ("\"reload\"", toolbar, "reload button", "reload"),
            ("\"reset-layout\"", toolbar, "reset layout button", "reset"),
            ("\"filters-menu\"", filters, "filters trigger", "filter"),
            ("\"open-settings-file\"", settings, "open settings file", "settings.json"),
            ("\"settings-close\"", settings, "settings close", "close"),
            ("\"copy-id\"", details, "copy id", "copy"),
            ("\"actions-menu\"", actions_menu, "actions trigger", "action"),
            ("\"diff-toggle\"", actions_menu, "diff row", "diff"),
            ("\"edit-rationale\"", prose, "edit rationale", "rationale"),
            ("\"terminal-scroll-bottom\"", drawer, "scroll to bottom", "bottom"),
            ("\"editor-save\"", editor, "editor save", "save"),
            ("\"editor-close\"", editor, "editor close", "close"),
        ] {
            let button = stage3_button_source(scope, id);
            let tooltip = stage3_single_tooltip(button, label);
            assert!(
                tooltip.to_lowercase().contains(expected),
                "{label} tooltip must name the action with {expected:?}: {tooltip:?}"
            );
        }
    }

    /// The explicit list above can go stale: sweep every production `Button::new` too,
    /// so a newly added button (for example an editor wrap control) cannot ship silent.
    #[test]
    fn stage3_every_production_button_carries_a_tooltip() {
        for file in ["panels.rs", "view.rs"] {
            let source = hover_production_source(file);
            let mut rest = source.as_str();
            while let Some(at) = rest.find("Button::new(") {
                let after = at + "Button::new(".len();
                let end = rest[after..]
                    .find("Button::new(")
                    .into_iter()
                    .chain(rest[after..].find(".child("))
                    .map(|offset| after + offset)
                    .min()
                    .unwrap_or(rest.len());
                let button = &rest[at..end];
                stage3_single_tooltip(button, &format!("{file} button at byte {at}"));
                rest = &rest[end..];
            }
        }
    }

    /// Shortcut chips come from `tooltip_with_action`; a plain tooltip may spell the key,
    /// but the visible label must never duplicate it as prose.
    #[test]
    fn stage3_shortcuts_are_not_repeated_in_button_labels() {
        let panels = hover_production_source("panels.rs");
        let scopes = [
            hover_function_source(&panels, "fn render_toolbar("),
            hover_function_source(&panels, "fn render_filters_menu("),
            hover_function_source(&panels, "fn render_settings("),
            hover_function_source(&panels, "fn render_details("),
            hover_function_source(&panels, "fn render_prose("),
            hover_function_source(&panels, "fn render_drawer("),
            hover_function_source(&panels, "fn render_editor("),
            hover_function_source(&panels, "fn render_actions_menu("),
        ];
        // Stage C: settings/reload are icon buttons with no visible label, and
        // the details action buttons moved to the actions popover; those are
        // pinned by stage_c_toolbar_icon_buttons below instead of here.
        let ids = [
            "\"reset-layout\"",
            "\"filters-menu\"",
            "\"open-settings-file\"",
            "\"settings-close\"",
            "\"copy-id\"",
            "\"edit-rationale\"",
            "\"terminal-scroll-bottom\"",
            "\"editor-save\"",
            "\"editor-close\"",
            "\"actions-menu\"",
            "\"diff-toggle\"",
        ];
        for id in ids {
            let button = scopes
                .iter()
                .find_map(|scope| scope.find(&format!("Button::new({id})")).map(|_| stage3_button_source(scope, id)))
                .unwrap_or_else(|| panic!("missing control {id}"));
            let label = hover_call_source(button, ".label(")
                .unwrap_or_else(|| panic!("{id} must keep its visible label: {button:?}"));
            let label_arg = stage3_first_arg(label);
            assert!(
                !label_arg.is_empty() && label_arg != "\"\"",
                "{id} must keep a non-empty visible label: {label:?}"
            );
            let lower = label.to_lowercase();
            for shortcut in ["⌘", "⌥", "cmd-", "cmd+", "esc", "(r)", "(c)", "(,)"] {
                assert!(
                    !lower.contains(shortcut),
                    "{id} label must not spell out the shortcut {shortcut:?}: {label:?}"
                );
            }
        }
    }

    /// The two registered key actions must use the chip-rendering tooltip variant with
    /// their Input context. Keys handled as intents (settings, reload, copy id) either get
    /// an action-backed tooltip or spell the key in the tooltip text, not in the label.
    #[test]
    fn stage3_keybound_buttons_show_their_shortcuts() {
        let panels = hover_production_source("panels.rs");
        let toolbar = hover_function_source(&panels, "fn render_toolbar(");
        let details = hover_function_source(&panels, "fn render_details(");
        let editor = hover_function_source(&panels, "fn render_editor(");

        for (id, scope, action, label) in [
            ("\"editor-save\"", editor, "SaveEditor", "save"),
            ("\"editor-close\"", editor, "CloseEditor", "close"),
        ] {
            let button = stage3_button_source(scope, id);
            let tooltip = stage3_single_tooltip(button, label);
            assert!(
                tooltip.starts_with(".tooltip_with_action("),
                "{label} must use .tooltip_with_action so the Kbd chip is rendered: {tooltip:?}"
            );
            assert!(
                tooltip.contains(action) && tooltip.contains("\"Input\""),
                "{label} tooltip must bind {action} in the Input context: {tooltip:?}"
            );
            let lower = tooltip.to_lowercase();
            for prose in ["⌘", "cmd-", "esc"] {
                assert!(
                    !lower.contains(prose),
                    "{label} tooltip_with_action must not repeat {prose:?} as prose: {tooltip:?}"
                );
            }
        }

        for (id, scope, keys, label) in [
            ("\"settings-button\"", toolbar, &["⌘,", "cmd-,", "cmd+,"][..], "settings"),
            ("\"reload\"", toolbar, &["(r)", "`r`", "press r"][..], "reload"),
            ("\"copy-id\"", details, &["⌘c", "cmd-c", "cmd+c"][..], "copy"),
        ] {
            let button = stage3_button_source(scope, id);
            let tooltip = stage3_single_tooltip(button, label);
            let compact = tooltip.to_lowercase().replace(' ', "");
            let has_key = keys.iter().any(|key| compact.contains(&key.replace(' ', "")));
            let has_action = tooltip.contains("tooltip_with_action");
            assert!(
                has_key || has_action,
                "{label} tooltip must show its shortcut ({keys:?}) or use an action chip: {tooltip:?}"
            );
        }
    }

    // Stage 4 gates read the production renderer with delimiter-matched calls and
    // blocks; they do not depend on line numbers or fixed byte windows.
    fn stage4_call_source<'a>(source: &'a str, marker: &str) -> &'a str {
        let at = source
            .find(marker)
            .unwrap_or_else(|| panic!("missing call {marker:?}"));
        assert!(marker.ends_with('('), "call marker must end in '(': {marker:?}");
        let open = at + marker.len() - 1;
        let mut depth = 0i32;
        let mut in_string = false;
        let mut escaped = false;
        for (offset, ch) in source[open..].char_indices() {
            if in_string {
                if escaped {
                    escaped = false;
                } else if ch == '\\' {
                    escaped = true;
                } else if ch == '"' {
                    in_string = false;
                }
                continue;
            }
            match ch {
                '"' => in_string = true,
                '(' => depth += 1,
                ')' => {
                    depth -= 1;
                    if depth == 0 {
                        return &source[at..open + offset + 1];
                    }
                }
                _ => {}
            }
        }
        panic!("unbalanced call {marker:?}");
    }

    fn stage4_brace_block<'a>(source: &'a str, marker: &str) -> &'a str {
        let start = source
            .find(marker)
            .unwrap_or_else(|| panic!("missing block {marker:?}"));
        let open = start
            + source[start..]
                .find('{')
                .unwrap_or_else(|| panic!("no block for {marker:?}"));
        let mut depth = 0i32;
        let mut in_string = false;
        let mut escaped = false;
        for (offset, ch) in source[open..].char_indices() {
            if in_string {
                if escaped {
                    escaped = false;
                } else if ch == '\\' {
                    escaped = true;
                } else if ch == '"' {
                    in_string = false;
                }
                continue;
            }
            match ch {
                '"' => in_string = true,
                '{' => depth += 1,
                '}' => {
                    depth -= 1;
                    if depth == 0 {
                        return &source[open..open + offset + 1];
                    }
                }
                _ => {}
            }
        }
        panic!("unbalanced block for {marker:?}");
    }

    fn stage4_claim_block<'a>(details: &'a str) -> &'a str {
        stage4_brace_block(
            &details[details
                .find("for claim in &node.claims")
                .expect("claim-row loop in render_details")..],
            "for claim in &node.claims",
        )
    }

    fn stage4_claim_menu<'a>(claims: &'a str) -> &'a str {
        let at = claims.find(".context_menu(").unwrap_or_else(|| {
            panic!("details claim rows must attach a context menu: {claims:?}")
        });
        stage4_call_source(&claims[at..], ".context_menu(")
    }

    fn stage4_items<'a>(menu: &'a str) -> Vec<&'a str> {
        let mut items = Vec::new();
        let mut rest = menu;
        while let Some(at) = rest.find(".item(") {
            let call = stage4_call_source(&rest[at..], ".item(");
            items.push(call);
            rest = &rest[at + call.len()..];
        }
        items
    }

    fn stage4_label(item: &str) -> String {
        let at = item.find("PopupMenuItem::new(").unwrap_or_else(|| {
            panic!("claim menu items must be built with PopupMenuItem::new: {item:?}")
        });
        let call = stage4_call_source(&item[at..], "PopupMenuItem::new(");
        let first = call.find('"').unwrap_or_else(|| panic!("no label: {call:?}"));
        let rest = &call[first + 1..];
        let last = rest.find('"').unwrap_or_else(|| panic!("unterminated label: {call:?}"));
        rest[..last].to_string()
    }

    fn stage4_on_click<'a>(item: &'a str) -> &'a str {
        let at = item.find(".on_click(").unwrap_or_else(|| {
            panic!("every claim menu item needs an on_click handler: {item:?}")
        });
        stage4_call_source(&item[at..], ".on_click(")
    }

    /// Each details claim row needs its own menu, with just the two commands,
    /// attached inside the row loop rather than to the whole details pane.
    #[test]
    fn stage4_claim_rows_get_an_open_and_copy_menu() {
        let details = render_details_source();
        let claims = stage4_claim_block(&details);
        let menu_at = claims
            .find(".context_menu(")
            .unwrap_or_else(|| panic!("claim rows must attach a context menu: {claims:?}"));
        let menu = stage4_claim_menu(claims);
        let items = stage4_items(menu);
        assert_eq!(
            items.len(),
            2,
            "the claim menu must have exactly open-in-editor and copy-path: {menu:?}"
        );
        let labels: Vec<String> = items.iter().map(|item| stage4_label(item)).collect();
        let lower: Vec<String> = labels.iter().map(|label| label.to_lowercase()).collect();
        assert!(
            lower[0].contains("open") && lower[0].contains("editor"),
            "the first claim item must open the row in the editor: {:?}",
            labels
        );
        assert!(
            lower[1].contains("copy") && lower[1].contains("claim"),
            "the second claim item must copy the claim path: {:?}",
            labels
        );
        let body_child_at = claims
            .find("body = body.child(")
            .expect("claim rows must still be added to the details body");
        assert!(
            menu_at < body_child_at,
            "the menu must be attached to the claim row, not the whole details body: {claims:?}"
        );
    }

    /// The menu commands must reuse the resolved `claim_path` and the real
    /// editor/clipboard actions from `AppView`, not a separate ad-hoc path.
    #[test]
    fn stage4_claim_menu_handlers_use_the_resolved_claim_path() {
        let details = render_details_source();
        let claims = stage4_claim_block(&details);
        let menu = stage4_claim_menu(claims);
        let items = stage4_items(menu);
        assert_eq!(items.len(), 2, "both claim items need handlers: {menu:?}");
        assert!(
            claims.contains("let claim_path = view.root.join(&claim.path)"),
            "the row menu must reuse the same resolved claim path as the row: {claims:?}"
        );
        assert!(
            !claims.contains("view.selected"),
            "claim row handlers must use this row's claim, not the selection: {claims:?}"
        );

        let open = stage4_on_click(items[0]);
        assert!(
            open.contains("open_editor(")
                && (open.contains("claim_path") || open.contains("claim.path")),
            "open in editor must call AppView::open_editor with this claim's path: {open:?}"
        );

        let copy = stage4_on_click(items[1]);
        let lower = copy.to_lowercase();
        assert!(
            (lower.contains("copy") || lower.contains("clipboard"))
                && (copy.contains("claim_path") || copy.contains("claim.path")),
            "copy claim path must copy this claim's resolved path: {copy:?}"
        );
    }

    // Stage-5 gates read production text only, with comment lines removed so a note
    // cannot stand in for a builder call. Windows are anchored on the container id,
    // never on a line number or a fixed byte range.
    fn stage5_source(file: &str) -> String {
        let path = format!("{}/src/{file}", env!("CARGO_MANIFEST_DIR"));
        let raw = fs::read_to_string(&path)
            .unwrap_or_else(|error| panic!("read {path}: {error}"));
        let cut = raw
            .find("\n#[cfg(test)]\nmod tests {")
            .unwrap_or_else(|| panic!("test-module marker in {path}"));
        raw[..cut]
            .lines()
            .map(|line| line.split("//").next().unwrap_or(""))
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn stage5_fn<'a>(production: &'a str, signature: &str) -> &'a str {
        let start = production
            .find(signature)
            .unwrap_or_else(|| panic!("missing {signature:?}"));
        let rest = &production[start..];
        let end = ["\nfn ", "\npub fn ", "\npub(crate) fn "]
            .iter()
            .filter_map(|marker| rest.find(marker))
            .min()
            .unwrap_or(rest.len());
        &rest[..end]
    }

    fn stage5_compact(source: &str) -> String {
        source.chars().filter(|ch| !ch.is_whitespace()).collect()
    }

    /// The id-bearing builder statement: from the previous statement boundary to the
    /// next semicolon. The body/empty variants of `render_details` share an id, so the
    /// one that carries the flex sizing is the real scroll container.
    fn stage5_builder<'a>(scope: &'a str, id: &str, label: &str) -> (&'a str, String) {
        let needle = format!(".id(\"{id}\")");
        let mut search = 0;
        while let Some(relative) = scope[search..].find(&needle) {
            let at = search + relative;
            let before = &scope[..at];
            let start = [";", "{", "}", "let ", "return "]
                .iter()
                .filter_map(|marker| before.rfind(marker).map(|offset| offset + marker.len()))
                .max()
                .unwrap_or(0);
            let end = scope[at..]
                .find(';')
                .map(|offset| at + offset)
                .unwrap_or(scope.len());
            let window = &scope[start..end];
            let compact = stage5_compact(window);
            if compact.contains(".flex_1()")
                && (compact.contains(".min_h(px(0.))") || compact.contains(".min_h_0()"))
            {
                return (window, compact);
            }
            search = at + needle.len();
        }
        panic!("{label} must keep .id(\"{id}\") with flex_1 and min_h on its builder: {scope:?}");
    }

    /// The variable bound by an id-bearing builder, so a scroll call assigned in a
    /// later branch (`body = body.overflow_y_scrollbar()`) still counts as its owner.
    fn stage5_binding(window: &str, label: &str) -> String {
        let words: Vec<&str> = window
            .split(|ch: char| !ch.is_alphanumeric() && ch != '_')
            .filter(|word| !word.is_empty())
            .collect();
        // The window starts after the `let` boundary, so the remaining prefix is
        // `mut <name>`; tolerate a retained `let` too.
        let mut at = if words.first() == Some(&"let") { 1 } else { 0 };
        if words.get(at) == Some(&"mut") {
            at += 1;
        }
        let name = words.get(at).copied().unwrap_or_default();
        assert!(
            !name.is_empty(),
            "{label} builder must bind a local: {window:?}"
        );
        name.to_string()
    }

    fn stage5_owns_scroll(scope: &str, window_compact: &str, binding: &str, label: &str) {
        let scope_compact = stage5_compact(scope);
        let reassignment = format!("{binding}={binding}.overflow_y_scrollbar(");
        assert!(
            window_compact.contains(".overflow_y_scrollbar(")
                || scope_compact.contains(&reassignment),
            "{label} must use the component's .overflow_y_scrollbar() on its own builder: \
             {window_compact:?} / {scope_compact:?}"
        );
        assert!(
            !scope_compact.contains(".overflow_y_scroll()"),
            "{label} must drop the bare gpui .overflow_y_scroll(): {scope_compact:?}"
        );
    }

    /// `Scrollable` renames its source element to `(id, "content")` and keys scroll
    /// state on its own id, whose default is a single call site inside the widget.
    /// The public id must therefore be set *after* the wrapper is created.
    fn stage5_id_is_reapplied(window_compact: &str, id: &str, label: &str) {
        let scroll_at = window_compact
            .find(".overflow_y_scrollbar(")
            .unwrap_or_else(|| panic!("{label} has no component scroll container: {window_compact:?}"));
        let id_at = window_compact
            .rfind(&format!(".id(\"{id}\")"))
            .unwrap_or_else(|| panic!("{label} lost .id({id:?}): {window_compact:?}"));
        assert!(
            scroll_at < id_at,
            "{label} must re-apply .id({id:?}) after .overflow_y_scrollbar() so the wrapper, \
             not only its renamed content, owns the keyed scroll state: {window_compact:?}"
        );
    }

    #[test]
    fn stage5_details_and_drawer_outputs_use_themed_scroll_containers() {
        let panels = stage5_source("panels.rs");
        let details = stage5_fn(&panels, "fn render_details(");
        let drawer = stage5_fn(&panels, "fn render_drawer(");
        for (scope, id, label) in [
            (details, "details-scroll", "details pane"),
            (drawer, "drawer-outputs", "drawer outputs"),
        ] {
            let (window, compact) = stage5_builder(scope, id, label);
            let binding = stage5_binding(window, label);
            assert!(
                compact.contains(&format!(".id(\"{id}\")")),
                "{label} must keep its id: {window:?}"
            );
            stage5_owns_scroll(scope, &compact, &binding, label);
            stage5_id_is_reapplied(&compact, id, label);
        }
        assert_eq!(
            stage5_compact(drawer).matches(".overflow_y_scrollbar(").count(),
            1,
            "render_drawer must have exactly one component scroll container (outputs)"
        );
    }

    #[test]
    fn stage5_plain_prose_scrolls_but_the_markdown_text_view_does_not() {
        let panels = stage5_source("panels.rs");
        let prose = stage5_fn(&panels, "fn render_prose(");
        let (window, compact) = stage5_builder(prose, "prose-scroll", "prose pane");
        stage5_owns_scroll(prose, &compact, &stage5_binding(window, "prose pane"), "prose pane");
        stage5_id_is_reapplied(&compact, "prose-scroll", "prose pane");

        let branches = prose_if_branches(prose);
        let guarded: Vec<&(String, String)> = branches
            .iter()
            .filter(|(_, body)| body.contains(".overflow_y_scrollbar("))
            .collect();
        assert_eq!(
            guarded.len(),
            1,
            "only the plain/error branch may claim the prose scroll container: {branches:?}"
        );
        let guard = &guarded[0].0;
        assert!(
            guard.contains("markdown") && (guard.contains("is_none") || guard.contains('!')),
            "the component scroll container must be gated on a non-markdown rationale: {guard:?}"
        );

        let markdown = branches
            .iter()
            .find(|(_, body)| body.contains("TextView::new("))
            .unwrap_or_else(|| panic!("markdown branch missing from {branches:?}"));
        assert!(
            markdown.1.contains(".scrollable(true)"),
            "TextView keeps its own scroll area: {:?}",
            markdown.1
        );
        assert!(
            prose_child_expr(&markdown.1).starts_with("TextView::new("),
            "the markdown branch must child the TextView itself, not a scroll wrapper: {:?}",
            markdown.1
        );
        let markdown_compact = stage5_compact(&markdown.1);
        for forbidden in [
            ".overflow_y_scrollbar(",
            ".overflow_y_scroll()",
            ".overflow_scrollbar(",
            ".vertical_scrollbar(",
        ] {
            assert!(
                !markdown_compact.contains(forbidden),
                "the markdown branch must not add a second scroll owner via {forbidden:?}: {markdown_compact:?}"
            );
        }
    }

    #[test]
    fn stage5_terminal_body_keeps_its_own_wheel_handler() {
        let panels = stage5_source("panels.rs");
        let drawer = stage5_fn(&panels, "fn render_drawer(");
        let at = drawer
            .find("DrawerTab::Terminal =>")
            .unwrap_or_else(|| panic!("terminal branch missing from render_drawer: {drawer:?}"));
        let terminal = stage4_brace_block(&drawer[at..], "DrawerTab::Terminal =>");
        assert!(
            terminal.contains(".on_scroll("),
            "the terminal still scrolls the PTY screen itself: {terminal:?}"
        );
        assert!(
            terminal.contains(".id(\"terminal-pane\")"),
            "the terminal pane identity must stay on its own element: {terminal:?}"
        );
        let compact = stage5_compact(terminal);
        for forbidden in [
            ".overflow_y_scrollbar(",
            ".overflow_y_scroll()",
            ".overflow_scrollbar(",
            ".vertical_scrollbar(",
        ] {
            assert!(
                !compact.contains(forbidden),
                "the terminal body must not be wrapped by the component scroll container via {forbidden:?}: {compact:?}"
            );
        }
    }

    /// Headless check: the plain rationale pane must keep its painted id when the
    /// component wrapper is applied, expose the themed scrollbar overlay and actually
    /// scroll its content on a wheel event. A bare gpui overflow can scroll, but has no
    /// overlay, so this gate is red until the component container is installed.
    #[gpui::test]
    fn stage5_plain_pane_scrolls_with_the_component_scrollbar(cx: &mut gpui::TestAppContext) {
        use gpui::test::TestQueryExt;
        use gpui::AppContext as _;
        use std::cell::RefCell;
        use std::rc::Rc;

        cx.update(|cx| {
            gpui::init(cx);
            crate::theme::install(cx);
        });
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |duration| duration.as_nanos() as usize);
        let root = std::env::temp_dir()
            .join(format!("deccy-stage5-scroll-{}-{unique}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join(".deccy/nodes")).expect("nodes dir");
        fs::create_dir_all(root.join(".deccy/rationale")).expect("rationale dir");
        let node_id = "z".repeat(32);
        fs::write(
            root.join(".deccy/nodes").join(format!("{node_id}.json")),
            format!(
                "{{\"claims\":{{}},\"id\":\"{node_id}\",\"kind\":\"decision\",\
                 \"rationale\":\"rationale/long.txt\",\"title\":\"long\",\"type\":\"text\"}}\n"
            ),
        )
        .expect("write node");
        let source = (0..300)
            .map(|line| format!("line {line}\n"))
            .collect::<String>();
        fs::write(root.join(".deccy/rationale/long.txt"), source).expect("write rationale");

        let captured = Rc::new(RefCell::new(None));
        let capture = captured.clone();
        let store_root = root.clone();
        let (_, mut cx) = cx.add_window_view(move |window, app| {
            let view = app.new(|cx| AppView::new(store_root.clone(), None, window, cx));
            *capture.borrow_mut() = Some(view.clone());
            gpui::component::Root::new(view, window, app)
        });
        let view = captured.borrow().clone().expect("capture AppView");
        let select = node_id.clone();
        view.update(cx, |view, cx| {
            view.select(select, cx);
            view.detail_tab = DetailTab::Prose;
        });
        fn paint(cx: &mut gpui::VisualTestContext) {
            for _ in 0..3 {
                cx.update(|window, cx| {
                    window.draw(cx).clear(cx);
                });
            }
        }
        fn bounds(cx: &mut gpui::VisualTestContext, needle: &str) -> gpui::Bounds<gpui::Pixels> {
            cx.update(|window, _| {
                window
                    .elements()
                    .iter()
                    .find(|element| format!("{:?}", element.path()).contains(needle))
                    .map(|element| element.bounds())
            })
            .unwrap_or_else(|| panic!("no rendered element containing {needle:?}"))
        }
        paint(&mut cx);
        let pane = bounds(&mut cx, "prose-scroll");
        assert!(
            pane.size.height.as_f32() > 0.,
            "the rationale tab must mount a sized prose-scroll pane: {pane:?}"
        );
        assert!(
            cx.debug_bounds("scrollbar-overlay").is_some(),
            "the plain prose pane must paint the component's themed scrollbar overlay"
        );

        let before = bounds(&mut cx, "edit-rationale");
        cx.simulate_event(gpui::ScrollEvent {
            position: pane.center(),
            delta: gpui::ScrollDelta::Pixels(gpui::point(gpui::px(0.), gpui::px(-80.))),
            ..Default::default()
        });
        paint(&mut cx);
        let after = bounds(&mut cx, "edit-rationale");
        assert!(
            after.top() < before.top() - gpui::px(20.),
            "a wheel over the prose pane must scroll its content: {before:?} -> {after:?}"
        );
        let _ = fs::remove_dir_all(&root);
    }

    fn stage5_init(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            gpui::init(cx);
            crate::theme::install(cx);
        });
    }

    /// A plain-text rationale long enough to overflow, and enough claim rows to
    /// overflow the details pane. Both panes are mounted in the same test window.
    fn stage5_fixture(
        name: &str,
        claims: usize,
        lines: usize,
        rationale: &str,
    ) -> (PathBuf, String) {
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |duration| duration.as_nanos() as usize);
        let root = std::env::temp_dir()
            .join(format!("deccy-stage5-{name}-{}-{unique}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join(".deccy/nodes")).expect("nodes dir");
        fs::create_dir_all(root.join(".deccy/rationale")).expect("rationale dir");
        let node_id = "z".repeat(32);
        let claim_json = (0..claims)
            .map(|index| {
                let text = format!("claim {index}\n");
                let digest = deccy::canonical::blob_digest(text.as_bytes());
                format!("\"claim-{index:03}.md\": \"{digest}\"")
            })
            .collect::<Vec<_>>()
            .join(",");
        fs::write(
            root.join(".deccy/nodes").join(format!("{node_id}.json")),
            format!(
                "{{\"claims\":{{{claim_json}}},\"id\":\"{node_id}\",\"kind\":\"decision\",\
                 \"rationale\":\"rationale/{rationale}\",\"title\":\"long\",\"type\":\"text\"}}\n"
            ),
        )
        .expect("write node");
        let source = (0..lines)
            .map(|line| format!("line {line}\n"))
            .collect::<String>();
        fs::write(root.join(".deccy/rationale").join(rationale), source)
            .expect("write rationale");
        (root, node_id)
    }

    /// `add_window_view` borrows the test context, so mount inline in each test and
    /// shadow the existing `cx` binding with the returned visual context.
    macro_rules! stage5_mount {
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

    fn stage5_paint(cx: &mut gpui::VisualTestContext) {
        for _ in 0..3 {
            cx.update(|window, cx| {
                window.draw(cx).clear(cx);
            });
        }
    }

    fn stage5_bounds(cx: &mut gpui::VisualTestContext, needle: &str) -> gpui::Bounds<gpui::Pixels> {
        use gpui::test::TestQueryExt as _;
        cx.update(|window, _| {
            window
                .elements()
                .iter()
                .find(|element| format!("{:?}", element.path()).contains(needle))
                .map(|element| element.bounds())
        })
        .unwrap_or_else(|| panic!("no rendered element containing {needle:?}"))
    }

    fn stage5_paths(cx: &mut gpui::VisualTestContext) -> Vec<String> {
        use gpui::test::TestQueryExt as _;
        cx.update(|window, _| {
            window
                .elements()
                .iter()
                .map(|element| format!("{:?}", element.path()))
                .collect()
        })
    }

    fn stage5_scroll(cx: &mut gpui::VisualTestContext, pane: gpui::Bounds<gpui::Pixels>, dy: f32) {
        cx.simulate_event(gpui::ScrollEvent {
            position: pane.center(),
            delta: gpui::ScrollDelta::Pixels(gpui::point(gpui::px(0.), gpui::px(dy))),
            ..Default::default()
        });
        stage5_paint(cx);
    }

    fn stage5_same_y(before: gpui::Pixels, after: gpui::Pixels, label: &str) {
        assert!(
            (before.as_f32() - after.as_f32()).abs() <= 1.,
            "{label} must keep its scrolled offset across renders: {before:?} -> {after:?}"
        );
    }

    /// The wrapper must not rename the public ids out of the painted tree.
    #[gpui::test]
    fn stage5_scroll_container_ids_survive_in_the_painted_tree(cx: &mut gpui::TestAppContext) {
        stage5_init(cx);
        let (root, node) = stage5_fixture("ids", 2, 4, "long.txt");
        let (view, mut cx) = stage5_mount!(cx, root);
        view.update(cx, |view, cx| {
            view.select(node, cx);
            view.detail_tab = DetailTab::Details;
            cx.notify();
        });
        stage5_paint(&mut cx);
        let paths = stage5_paths(&mut cx);
        assert!(
            paths.iter().any(|path| path.contains("Name(\"details-scroll\")")),
            "details must still paint its details-scroll id: {paths:?}"
        );
        assert!(
            paths.iter().any(|path| path.contains("Name(\"copy-id\")")),
            "the details content and copy button must be unchanged: {paths:?}"
        );
        assert!(
            cx.debug_bounds("scrollbar-overlay").is_some(),
            "the details pane must paint the component's themed scrollbar overlay"
        );

        view.update(cx, |view, cx| {
            view.detail_tab = DetailTab::Prose;
            cx.notify();
        });
        stage5_paint(&mut cx);
        let paths = stage5_paths(&mut cx);
        assert!(
            paths.iter().any(|path| path.contains("Name(\"prose-scroll\")"))
                && paths.iter().any(|path| path.contains("Name(\"edit-rationale\")")),
            "the rationale tab must keep both prose-scroll and edit-rationale: {paths:?}"
        );
        assert!(
            cx.debug_bounds("scrollbar-overlay").is_some(),
            "the plain prose pane must paint the component's themed scrollbar overlay"
        );

        view.update(cx, |view, cx| {
            view.runs.push(crate::actions::Run {
                label: "stage5".into(),
                argv: vec!["echo".into()],
                exit: Some(0),
                stdout: "output\n".into(),
                stderr: String::new(),
            });
            view.drawer_open = true;
            view.drawer_tab = DrawerTab::Outputs;
            cx.notify();
        });
        stage5_paint(&mut cx);
        // The outputs body has no interactive descendant to carry an element path,
        // but its wrapper paints the themed overlay inside the drawer's own bounds.
        let outputs_overlay = cx.debug_bounds("scrollbar-overlay").expect("outputs overlay");
        assert!(
            outputs_overlay.origin.y.as_f32() > 600.,
            "the outputs tab must mount a themed scroll container in the drawer: {outputs_overlay:?}"
        );
    }

    /// Scroll state is keyed by the explicit wrapper id, not by a shared call site:
    /// scrolling one pane must neither jump nor reset the other, and re-renders must
    /// keep the offset. Both panes must fill their flex height while doing so.
    #[gpui::test]
    fn stage5_panes_keep_independent_scroll_offsets_across_rerenders(
        cx: &mut gpui::TestAppContext,
    ) {
        stage5_init(cx);
        let (root, node) = stage5_fixture("offsets", 60, 300, "long.txt");
        let (view, mut cx) = stage5_mount!(cx, root);
        view.update(cx, |view, cx| {
            view.select(node, cx);
            view.detail_tab = DetailTab::Details;
            cx.notify();
        });
        stage5_paint(&mut cx);
        let details_initial = stage5_bounds(&mut cx, "copy-id").top();
        let details_pane = stage5_bounds(&mut cx, "details-scroll");
        let details_overlay = cx.debug_bounds("scrollbar-overlay").expect("details overlay");
        assert!(
            details_overlay.size.height.as_f32() > 300.,
            "details-scroll must keep the rail's flex height, not collapse to content: {details_overlay:?}"
        );

        view.update(cx, |view, cx| {
            view.detail_tab = DetailTab::Prose;
            cx.notify();
        });
        stage5_paint(&mut cx);
        let prose_initial = stage5_bounds(&mut cx, "edit-rationale").top();
        let prose_pane = stage5_bounds(&mut cx, "prose-scroll");
        let overlay = cx.debug_bounds("scrollbar-overlay").expect("prose scrollbar overlay");
        assert!(
            overlay.size.height.as_f32() > 300.,
            "prose-scroll must keep the rail's flex height, not collapse to content: {overlay:?}"
        );

        stage5_scroll(&mut cx, prose_pane, -80.);
        let prose_scrolled = stage5_bounds(&mut cx, "edit-rationale").top();
        assert!(
            prose_scrolled < prose_initial - gpui::px(20.),
            "a wheel over prose must scroll its content: {prose_initial:?} -> {prose_scrolled:?}"
        );
        assert!(
            ((prose_initial.as_f32() - prose_scrolled.as_f32()) - 80.).abs() <= 2.,
            "one wheel must scroll prose once, not twice via an inner overflow: \
             {prose_initial:?} -> {prose_scrolled:?}"
        );
        view.update(cx, |_, cx| cx.notify());
        stage5_paint(&mut cx);
        stage5_same_y(
            prose_scrolled,
            stage5_bounds(&mut cx, "edit-rationale").top(),
            "prose re-render",
        );

        // A second mounted scroller must not steal the prose offset. The drawer's
        // outputs overlay is the last one painted, so its centre is inside the drawer.
        view.update(cx, |view, cx| {
            for index in 0..60 {
                view.runs.push(crate::actions::Run {
                    label: format!("run {index}"),
                    argv: vec!["echo".into()],
                    exit: Some(0),
                    stdout: "output\n".into(),
                    stderr: String::new(),
                });
            }
            view.drawer_open = true;
            view.drawer_tab = DrawerTab::Outputs;
            cx.notify();
        });
        stage5_paint(&mut cx);
        let outputs_overlay = cx.debug_bounds("scrollbar-overlay").expect("outputs overlay");
        stage5_scroll(&mut cx, outputs_overlay, -80.);
        stage5_same_y(
            prose_scrolled,
            stage5_bounds(&mut cx, "edit-rationale").top(),
            "outputs wheel must not move the prose pane (distinct keyed scroll state)",
        );
        view.update(cx, |view, cx| {
            view.drawer_open = false;
            view.detail_tab = DetailTab::Details;
            cx.notify();
        });
        stage5_paint(&mut cx);
        stage5_same_y(
            details_initial,
            stage5_bounds(&mut cx, "copy-id").top(),
            "details must not inherit the prose offset",
        );
        stage5_scroll(&mut cx, details_pane, -80.);
        let details_scrolled = stage5_bounds(&mut cx, "copy-id").top();
        assert!(
            details_scrolled < details_initial - gpui::px(20.),
            "a wheel over details must scroll its own content: {details_initial:?} -> {details_scrolled:?}"
        );
        assert!(
            ((details_initial.as_f32() - details_scrolled.as_f32()) - 80.).abs() <= 2.,
            "one wheel must scroll details once, not twice: {details_initial:?} -> {details_scrolled:?}"
        );
        view.update(cx, |_, cx| cx.notify());
        stage5_paint(&mut cx);
        stage5_same_y(
            details_scrolled,
            stage5_bounds(&mut cx, "copy-id").top(),
            "details re-render",
        );
    }

    /// The full-size themed overlay must be click-through: `edit-rationale` sits at
    /// the right edge of the prose pane, exactly where a scrollbar track would be.
    #[gpui::test]
    fn stage5_scrollbar_overlay_does_not_eat_the_edit_button(cx: &mut gpui::TestAppContext) {
        stage5_init(cx);
        let (root, node) = stage5_fixture("overlay", 0, 4, "long.txt");
        let (view, mut cx) = stage5_mount!(cx, root);
        view.update(cx, |view, cx| {
            view.select(node, cx);
            view.detail_tab = DetailTab::Prose;
            cx.notify();
        });
        stage5_paint(&mut cx);
        let button = stage5_bounds(&mut cx, "edit-rationale");
        let overlay = cx.debug_bounds("scrollbar-overlay").expect("scrollbar overlay");
        assert!(
            overlay.origin.x.as_f32() <= button.origin.x.as_f32()
                && overlay.origin.y.as_f32() <= button.origin.y.as_f32()
                && overlay.right().as_f32() >= button.right().as_f32()
                && overlay.bottom().as_f32() >= button.bottom().as_f32(),
            "the overlay must actually cover the button's corner: {overlay:?} / {button:?}"
        );
        cx.simulate_event(gpui::MouseDownEvent {
            position: button.center(),
            button: gpui::MouseButton::Left,
            click_count: 1,
            ..Default::default()
        });
        cx.simulate_event(gpui::MouseUpEvent {
            position: button.center(),
            button: gpui::MouseButton::Left,
            click_count: 1,
            ..Default::default()
        });
        stage5_paint(&mut cx);
        let editor_open = cx.update(|_, app| {
            view.read_with(app, |view: &AppView, _| view.editor.is_some())
        });
        assert!(
            editor_open,
            "the themed scrollbar overlay must not swallow clicks on edit-rationale"
        );
    }

    /// Markdown keeps the TextView as the only scroll owner: no component wrapper,
    /// no themed overlay beside its internal scroll area.
    #[gpui::test]
    fn stage5_markdown_prose_has_a_single_scroll_owner(cx: &mut gpui::TestAppContext) {
        stage5_init(cx);
        let (root, node) = stage5_fixture("markdown", 0, 40, "long.md");
        let (view, mut cx) = stage5_mount!(cx, root);
        view.update(cx, |view, cx| {
            view.select(node, cx);
            view.detail_tab = DetailTab::Prose;
            cx.notify();
        });
        stage5_paint(&mut cx);
        let markdown = cx.update(|_, app| {
            view.read_with(app, |view: &AppView, _| view.prose_view.is_some())
        });
        assert!(markdown, ".md rationale must use the cached TextView state");
        let paths = stage5_paths(&mut cx);
        let prose_path = paths
            .iter()
            .find(|path| path.contains("Name(\"prose-scroll\")"))
            .unwrap_or_else(|| panic!("markdown prose must keep its id: {paths:?}"));
        assert!(
            !prose_path.contains("gpui_component::scroll::scrollable::Scrollable<"),
            "the markdown branch must not wrap the TextView in a component scroller: {prose_path:?}"
        );
        assert!(
            cx.debug_bounds("scrollbar-overlay").is_none(),
            "the markdown branch must not paint a second, themed scrollbar"
        );
    }

    // ---------------------------------------------------------------------------------------
    // The diff overlay's pure helpers, read through a mounted view.

    /// A decision record with no claims and no prose.
    fn overlay_decision(id: &str, title: &str) -> String {
        format!(
            "{{\"claims\":{{}},\"id\":\"{id}\",\"kind\":\"decision\",\"rationale\":null,\"title\":\"{title}\",\"type\":\"text\"}}\n"
        )
    }

    /// A connector record whose ends pin `head` and `tail` at the zero digest.
    fn overlay_connector(id: &str, title: &str, head: &[&str], tail: &[&str]) -> String {
        let pins = |ids: &[&str]| {
            ids.iter()
                .map(|target| format!("{{\"at\":\"{}\",\"id\":\"{target}\"}}", "0".repeat(64)))
                .collect::<Vec<_>>()
                .join(",")
        };
        format!(
            "{{\"claims\":{{}},\"id\":\"{id}\",\"kind\":\"connector\",\"rationale\":null,\"title\":\"{title}\",\"type\":\"review-criteria\",\"head\":[{}],\"tail\":[{}]}}\n",
            pins(head),
            pins(tail)
        )
    }

    /// `(a, b, c, d, e)`: `c` is a connector joining the decisions `a` and `b`; `d` and `e`
    /// are decisions nothing connects.
    fn overlay_fixture(store: &TempStore) -> (String, String, String, String, String) {
        let a = id('k');
        let b = id('l');
        let c = id('m');
        let d = id('n');
        let e = id('p');
        store.write_node(&a, &overlay_decision(&a, "Premise"));
        store.write_node(&b, &overlay_decision(&b, "Conclusion"));
        store.write_node(&c, &overlay_connector(&c, "Check", &[&b], &[&a]));
        store.write_node(&d, &overlay_decision(&d, "Loose one"));
        store.write_node(&e, &overlay_decision(&e, "Loose two"));
        (a, b, c, d, e)
    }

    /// An answered comparison carrying exactly `marks`, with empty snapshots.
    fn overlay_result(
        marks: &[(&str, crate::diff_engine::Mark)],
    ) -> crate::diff_engine::DiffResult {
        let mut map = std::collections::BTreeMap::new();
        for (id, mark) in marks {
            map.insert((*id).to_string(), *mark);
        }
        crate::diff_engine::DiffResult {
            from: crate::diff_engine::DiffSide::WorkingTree,
            to: crate::diff_engine::DiffSide::WorkingTree,
            graph: deccy::diff::diff(&deccy::diff::Snapshot::new(), &deccy::diff::Snapshot::new()),
            from_snapshot: deccy::diff::Snapshot::new(),
            to_snapshot: deccy::diff::Snapshot::new(),
            marks: map,
        }
    }

    /// A finished comparison holding `result`, or a still-running one when it is `None`.
    fn overlay_state(
        result: Option<crate::diff_engine::DiffResult>,
        overlay: bool,
    ) -> crate::diff_view::DiffState {
        crate::diff_view::DiffState {
            request: crate::diff_engine::DiffRequest {
                from: crate::diff_engine::DiffSide::WorkingTree,
                to: crate::diff_engine::DiffSide::WorkingTree,
            },
            running: result.is_none(),
            result: result.map(std::rc::Rc::new),
            error: None,
            generation: 0,
            overlay,
            history_target: None,
            revisions: None,
            resolve_default: false,
            text: Default::default(),
        }
    }

    #[gpui::test]
    fn diff_mark_reads_the_results_marks_and_the_overlay_switch(cx: &mut gpui::TestAppContext) {
        stage5_init(cx);
        let store = TempStore::new("diff-mark");
        let (a, b, c, d, _e) = overlay_fixture(&store);
        let (view, mut cx) = stage5_mount!(cx, store.root.clone());

        let result = overlay_result(&[
            (&a, crate::diff_engine::Mark::Added),
            (&b, crate::diff_engine::Mark::Changed),
            (&c, crate::diff_engine::Mark::Removed),
        ]);
        let mark_of = |cx: &mut gpui::VisualTestContext, id: &str| {
            cx.update(|_, app| view.read_with(app, |view: &AppView, _| diff_mark(view, id)))
        };

        view.update(cx, |view, cx| {
            view.diff = Some(overlay_state(Some(result.clone()), true));
            cx.notify();
        });
        assert_eq!(
            mark_of(&mut cx, &a),
            Some(crate::diff_engine::Mark::Added),
            "an added id carries Mark::Added"
        );
        assert_eq!(
            mark_of(&mut cx, &b),
            Some(crate::diff_engine::Mark::Changed),
            "a changed id carries Mark::Changed"
        );
        assert_eq!(
            mark_of(&mut cx, &c),
            Some(crate::diff_engine::Mark::Removed),
            "a removed id carries Mark::Removed"
        );
        assert_eq!(
            mark_of(&mut cx, &d),
            None,
            "an id with no difference carries no mark"
        );

        view.update(cx, |view, cx| {
            view.diff = Some(overlay_state(Some(result.clone()), false));
            cx.notify();
        });
        for id in [&a, &b, &c] {
            assert_eq!(
                mark_of(&mut cx, id),
                None,
                "the overlay switch is the single on/off for marks ({id})"
            );
        }

        view.update(cx, |view, cx| {
            view.diff = Some(overlay_state(None, true));
            cx.notify();
        });
        for id in [&a, &b, &c] {
            assert_eq!(
                mark_of(&mut cx, id),
                None,
                "no result has arrived yet, so nothing is marked ({id})"
            );
        }

        view.update(cx, |view, cx| {
            view.diff = None;
            cx.notify();
        });
        for id in [&a, &b, &c] {
            assert_eq!(
                mark_of(&mut cx, id),
                None,
                "diff mode is off, so nothing is marked ({id})"
            );
        }
    }

    #[test]
    fn card_chips_puts_the_diff_chip_first_then_exactly_card_badges() {
        let mut card = node(&id('k'));
        card.bad.stale = 2;
        card.bad.drift = 1;
        let badges = card_badges(&card);
        assert_eq!(
            badges
                .iter()
                .map(|(label, _)| label.as_str())
                .collect::<Vec<_>>(),
            ["stale 2", "drift 1"],
            "fixture: the card badge list"
        );

        for (mark, label, color) in [
            (crate::diff_engine::Mark::Added, "+ added", *theme::OK),
            (
                crate::diff_engine::Mark::Changed,
                "~ changed",
                *theme::ACCENT,
            ),
            (
                crate::diff_engine::Mark::Removed,
                "\u{2212} removed",
                *theme::DANGER,
            ),
        ] {
            let chips = card_chips(&card, Some(mark));
            assert_eq!(
                chips.len(),
                badges.len() + 1,
                "one diff chip plus the card badges: {chips:?}"
            );
            assert_eq!(
                chips[0],
                (label.to_string(), color),
                "the diff chip comes first, with its own label and colour: {chips:?}"
            );
            assert_eq!(
                &chips[1..],
                &badges[..],
                "the card badges follow, unchanged: {chips:?}"
            );
        }

        assert_eq!(
            card_chips(&card, None),
            badges,
            "with no mark the chip list is exactly card_badges"
        );

        let fresh = node(&id('k'));
        assert!(
            card_badges(&fresh).is_empty(),
            "fixture: a fresh node has no card badges"
        );
        assert_eq!(
            card_chips(&fresh, Some(crate::diff_engine::Mark::Removed)),
            vec![("\u{2212} removed".to_string(), *theme::DANGER)],
            "a fresh node's only chip is the diff chip"
        );
    }

    #[test]
    fn status_chips_puts_the_diff_chip_first_then_exactly_status_badges() {
        let mut card = node(&id('k'));
        card.bad.stale = 1;
        card.bad.drift = 2;
        card.bad.unpinned = 1;
        card.bad.dangling = 2;
        card.bad.missing_claim = 1;
        card.bad.missing_rationale = true;
        card.bad.no_rationale = true;
        let badges = status_badges(&card);
        assert_eq!(
            badges.len(),
            7,
            "fixture: the status badge list: {badges:?}"
        );

        for (mark, label, color) in [
            (crate::diff_engine::Mark::Added, "+ added", *theme::OK),
            (
                crate::diff_engine::Mark::Changed,
                "~ changed",
                *theme::ACCENT,
            ),
            (
                crate::diff_engine::Mark::Removed,
                "\u{2212} removed",
                *theme::DANGER,
            ),
        ] {
            let chips = status_chips(&card, Some(mark));
            assert_eq!(
                chips.len(),
                badges.len() + 1,
                "one diff chip plus the status badges: {chips:?}"
            );
            assert_eq!(
                chips[0],
                (label.to_string(), color),
                "the diff chip comes before every status badge: {chips:?}"
            );
            assert_eq!(
                &chips[1..],
                &badges[..],
                "the status badges follow, unchanged: {chips:?}"
            );
        }

        assert_eq!(
            status_chips(&card, None),
            badges,
            "with no mark the chip list is exactly status_badges"
        );
    }

    #[gpui::test]
    fn the_overlay_dims_unmarked_ids_and_keeps_the_selected_neighbourhood_bright(
        cx: &mut gpui::TestAppContext,
    ) {
        stage5_init(cx);
        let store = TempStore::new("diff-dim");
        let (a, b, c, d, e) = overlay_fixture(&store);
        let (view, mut cx) = stage5_mount!(cx, store.root.clone());
        let model = cx.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                view.model.clone().expect("the fixture must load")
            })
        });

        let dimmed = |cx: &mut gpui::VisualTestContext, id: &str| {
            cx.update(|_, app| {
                view.read_with(app, |view: &AppView, _| node_dimmed(view, &model, id))
            })
        };
        let ghost_dim = |cx: &mut gpui::VisualTestContext| {
            cx.update(|_, app| view.read_with(app, |view: &AppView, _| ghost_dimmed(view)))
        };

        // Nothing selected, overlay on with a result: unmarked ids are DiffDim (0.25).
        let result = overlay_result(&[
            (&a, crate::diff_engine::Mark::Added),
            (&b, crate::diff_engine::Mark::Changed),
            (&c, crate::diff_engine::Mark::Removed),
        ]);
        view.update(cx, |view, cx| {
            view.selected = None;
            view.diff = Some(overlay_state(Some(result.clone()), true));
            cx.notify();
        });
        for id in [&a, &b, &c] {
            assert!(!dimmed(&mut cx, id), "a marked id stays bright ({id})");
        }
        assert!(dimmed(&mut cx, &d), "an unmarked id is dimmed (d)");
        assert!(dimmed(&mut cx, &e), "an unmarked id is dimmed (e)");
        assert!(
            ghost_dim(&mut cx),
            "ghosts are dimmed while the overlay is on"
        );

        // The same result with the overlay switched off changes nothing.
        view.update(cx, |view, cx| {
            view.diff = Some(overlay_state(Some(result.clone()), false));
            cx.notify();
        });
        for id in [&a, &b, &c, &d, &e] {
            assert!(
                !dimmed(&mut cx, id),
                "with the overlay off nothing is dimmed ({id})"
            );
        }
        assert!(
            !ghost_dim(&mut cx),
            "with the overlay off ghosts are not dimmed"
        );

        // Diff mode off: nothing changes either.
        view.update(cx, |view, cx| {
            view.diff = None;
            cx.notify();
        });
        for id in [&a, &b, &c, &d, &e] {
            assert!(
                !dimmed(&mut cx, id),
                "with diff mode off nothing is dimmed ({id})"
            );
        }
        assert!(
            !ghost_dim(&mut cx),
            "with diff mode off ghosts are not dimmed"
        );

        // Overlay on, one id marked and the connector selected: its unmarked neighbours stay
        // bright exactly as filters and search already exempt them.
        let sparse = overlay_result(&[(&d, crate::diff_engine::Mark::Removed)]);
        view.update(cx, |view, cx| {
            view.selected = Some(c.clone());
            view.diff = Some(overlay_state(Some(sparse), true));
            cx.notify();
        });
        for id in [&a, &b, &c] {
            assert!(
                !dimmed(&mut cx, id),
                "an unmarked neighbour of the selected node stays bright ({id})"
            );
        }
        assert!(!dimmed(&mut cx, &d), "the marked id stays bright (d)");
        assert!(
            dimmed(&mut cx, &e),
            "an unmarked id outside the neighbourhood is dimmed (e)"
        );
    }

    #[gpui::test]
    fn diff_edge_mark_is_removed_when_either_endpoint_is(cx: &mut gpui::TestAppContext) {
        stage5_init(cx);
        let store = TempStore::new("diff-edge-mark");
        let (a, b, c, d, e) = overlay_fixture(&store);
        let (view, mut cx) = stage5_mount!(cx, store.root.clone());

        let result = overlay_result(&[(&c, crate::diff_engine::Mark::Removed)]);
        let edge_mark = |cx: &mut gpui::VisualTestContext, from: &str, to: &str| {
            cx.update(|_, app| {
                view.read_with(app, |view: &AppView, _| diff_edge_mark(view, from, to))
            })
        };

        view.update(cx, |view, cx| {
            view.diff = Some(overlay_state(Some(result.clone()), true));
            cx.notify();
        });
        assert_eq!(
            edge_mark(&mut cx, &c, &a),
            Some(crate::diff_engine::Mark::Removed),
            "a removed `from` endpoint marks the edge"
        );
        assert_eq!(
            edge_mark(&mut cx, &a, &c),
            Some(crate::diff_engine::Mark::Removed),
            "a removed `to` endpoint marks the edge"
        );
        for (from, to) in [(&a, &b), (&d, &e), (&c, &c)] {
            assert_eq!(
                edge_mark(&mut cx, from, to),
                None,
                "an edge with no removed endpoint carries no mark ({from} -> {to})"
            );
        }

        view.update(cx, |view, cx| {
            view.diff = Some(overlay_state(Some(result.clone()), false));
            cx.notify();
        });
        assert_eq!(
            edge_mark(&mut cx, &c, &a),
            None,
            "with the overlay off no edge is marked"
        );

        view.update(cx, |view, cx| {
            view.diff = None;
            cx.notify();
        });
        assert_eq!(
            edge_mark(&mut cx, &c, &a),
            None,
            "with diff mode off no edge is marked"
        );
    }

    // ---------------------------------------------------------------------------------------
    // Judge additions: overlay dimming precedence and the condensed-connector overlay.

    #[gpui::test]
    fn a_marked_id_is_still_dimmed_by_a_search_miss_and_by_a_filter_miss(
        cx: &mut gpui::TestAppContext,
    ) {
        stage5_init(cx);
        let store = TempStore::new("judge-marked-dim");
        let (a, b, c, d, _e) = overlay_fixture(&store);
        let (view, mut cx) = stage5_mount!(cx, store.root.clone());
        let model = cx.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                view.model.clone().expect("the fixture must load")
            })
        });
        let dimmed = |cx: &mut gpui::VisualTestContext, id: &str| {
            cx.update(|_, app| {
                view.read_with(app, |view: &AppView, _| node_dimmed(view, &model, id))
            })
        };

        let result = overlay_result(&[
            (&a, crate::diff_engine::Mark::Added),
            (&b, crate::diff_engine::Mark::Changed),
            (&c, crate::diff_engine::Mark::Removed),
            (&d, crate::diff_engine::Mark::Removed),
        ]);

        // Search: `a` is the only hit, and it is marked.
        view.update(cx, |view, cx| {
            view.selected = None;
            view.search.query = "Premise".to_string();
            view.diff = Some(overlay_state(Some(result.clone()), true));
            cx.notify();
        });
        assert!(!dimmed(&mut cx, &a), "a marked search hit stays bright");
        assert!(
            dimmed(&mut cx, &b),
            "a marked id that misses the query is still dimmed by search"
        );
        assert!(
            dimmed(&mut cx, &c),
            "a marked id that misses the query is still dimmed by search"
        );
        assert!(
            dimmed(&mut cx, &d),
            "a marked id that misses the query is still dimmed by search"
        );

        // Filters: `c` is the connector the fixture wires, and its pins are stale, so the
        // `stale` axis keeps exactly `c`.
        view.update(cx, |view, cx| {
            view.search.query = String::new();
            view.filters = Filters {
                stale: true,
                drift: false,
                problems: false,
            };
            cx.notify();
        });
        assert!(
            !dimmed(&mut cx, &c),
            "a marked id the filter keeps stays bright"
        );
        for id in [&a, &b, &d] {
            assert!(
                dimmed(&mut cx, id),
                "a marked id the filter drops is still dimmed ({id})"
            );
        }

        // With no query and no filter the marked ids are bright and the unmarked one is not.
        view.update(cx, |view, cx| {
            view.filters = Filters::default();
            cx.notify();
        });
        for id in [&a, &b, &c, &d] {
            assert!(!dimmed(&mut cx, id), "a marked id stays bright ({id})");
        }
        assert!(dimmed(&mut cx, &_e), "an unmarked id is dimmed");
    }

    #[gpui::test]
    fn a_removed_connector_under_hide_connectors_leaves_no_marked_card_and_select_refuses_it(
        cx: &mut gpui::TestAppContext,
    ) {
        stage5_init(cx);
        let store = TempStore::new("judge-condense");
        let (a, b, c, _d, _e) = overlay_fixture(&store);
        let (view, mut cx) = stage5_mount!(cx, store.root.clone());

        // `c` joins `a` and `b`; the overlay marks it removed. Diff mode now
        // respects expansion, so premise `a` must be expanded for `c`/`b` to
        // be drawn at all (an unreachable removed card no longer appears).
        let result = overlay_result(&[(&c, crate::diff_engine::Mark::Removed)]);
        let premise = a.clone();
        view.update(cx, |view, cx| {
            if let Some(model) = view.model.clone() {
                assert!(
                    view.expansion.expand(&model, &premise),
                    "premise {premise} must be expandable so the removed connector is drawn"
                );
            }
            view.hide_connectors = false;
            view.diff = Some(overlay_state(Some(result.clone()), true));
            view.rebuild_layout();
            cx.notify();
        });
        let shown = cx.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                let layout = view.layout.clone().expect("a layout");
                (
                    layout.cards.iter().any(|card| card.id == c),
                    layout
                        .edges
                        .iter()
                        .any(|edge| edge.from == c || edge.to == c),
                )
            })
        });
        assert!(shown.0, "with connectors shown the removed connector is a card");
        assert!(shown.1, "and its own edges are drawn");

        view.update(cx, |view, cx| {
            view.hide_connectors = true;
            view.rebuild_layout();
            cx.notify();
        });
        let (card, condensed, edge_mark) = cx.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                let layout = view.layout.clone().expect("a layout");
                (
                    layout.cards.iter().any(|card| card.id == c),
                    layout
                        .edges
                        .iter()
                        .map(|edge| (edge.from.clone(), edge.to.clone()))
                        .collect::<Vec<_>>(),
                    diff_edge_mark(view, &a, &b),
                )
            })
        });
        assert!(
            !card,
            "hide connectors condenses the removed connector away, exactly like a live one"
        );
        assert_eq!(
            condensed,
            vec![(a.clone(), b.clone())],
            "its two hops collapse into one premise -> conclusion arrow"
        );
        assert_eq!(
            edge_mark,
            Some(crate::diff_engine::Mark::Removed),
            "the condensed arrow inherits the hidden removed connector's mark"
        );

        // `select` must still refuse a hidden connector, removed or not.
        view.update(cx, |view, cx| view.select(c.clone(), cx));
        let selected = cx.update(|_, app| view.read_with(app, |view: &AppView, _| view.selected.clone()));
        assert_eq!(
            selected, None,
            "select must refuse a hidden connector even when the overlay marks it removed"
        );
    }

    #[gpui::test]
    fn an_overlay_mark_for_an_id_no_snapshot_holds_is_inert(cx: &mut gpui::TestAppContext) {
        stage5_init(cx);
        let store = TempStore::new("judge-phantom-mark");
        let (a, _b, _c, _d, _e) = overlay_fixture(&store);
        let phantom = id('q');
        let (view, mut cx) = stage5_mount!(cx, store.root.clone());
        let model = cx.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                view.model.clone().expect("the fixture must load")
            })
        });

        let result = overlay_result(&[
            (&phantom, crate::diff_engine::Mark::Removed),
            (&a, crate::diff_engine::Mark::Added),
        ]);
        view.update(cx, |view, cx| {
            view.diff = Some(overlay_state(Some(result.clone()), true));
            cx.notify();
        });

        assert_eq!(
            diff_mark_of(&mut cx, &view, &phantom),
            Some(crate::diff_engine::Mark::Removed),
            "the mark is read straight out of the result"
        );
        assert!(
            !model.nodes.contains_key(&phantom),
            "the id is in no snapshot, so no card carries it"
        );
        assert_eq!(
            diff_edge_mark_of(&mut cx, &view, &phantom, &a),
            Some(crate::diff_engine::Mark::Removed),
            "an edge rule over a phantom endpoint still answers"
        );
        // Nothing panics and the live marked id is unaffected.
        assert!(!node_dimmed_of(&mut cx, &view, &model, &a));
    }

    fn diff_mark_of(
        cx: &mut gpui::VisualTestContext,
        view: &gpui::Entity<AppView>,
        id: &str,
    ) -> Option<crate::diff_engine::Mark> {
        cx.update(|_, app| view.read_with(app, |view: &AppView, _| diff_mark(view, id)))
    }

    fn diff_edge_mark_of(
        cx: &mut gpui::VisualTestContext,
        view: &gpui::Entity<AppView>,
        from: &str,
        to: &str,
    ) -> Option<crate::diff_engine::Mark> {
        cx.update(|_, app| {
            view.read_with(app, |view: &AppView, _| diff_edge_mark(view, from, to))
        })
    }

    fn node_dimmed_of(
        cx: &mut gpui::VisualTestContext,
        view: &gpui::Entity<AppView>,
        model: &crate::model::Model,
        id: &str,
    ) -> bool {
        cx.update(|_, app| {
            view.read_with(app, |view: &AppView, _| node_dimmed(view, model, id))
        })
    }

    #[test]
    fn the_rail_status_strip_leads_with_the_diff_chip_for_a_marked_selection() {
        let source = fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/src/panels.rs"))
            .expect("read panels source");
        let production = source
            .split("\n#[cfg(test)]\nmod tests {")
            .next()
            .expect("start of the panels test module");
        let rail = production
            .split("fn render_right_rail(")
            .nth(1)
            .expect("render_right_rail function");
        let strip = rail.find("let strip_badges").expect("strip built in rail");
        let body = rail
            .find("let body = match view.detail_tab")
            .expect("tab body match in rail");
        let strip_code = &rail[strip..body];

        // The strip must ask the overlay for this id's mark and lead with the diff chip.
        assert!(
            strip_code.contains("diff_mark(view, id)"),
            "the strip must read the mark of the selected id: {strip_code:?}"
        );
        assert!(
            strip_code.contains("status_chips(node, Some(mark))"),
            "a marked selection's strip must be status_chips(node, Some(mark)): {strip_code:?}"
        );
        assert!(
            strip_code.contains("status_badges(node)"),
            "an unmarked selection keeps the plain status_badges list: {strip_code:?}"
        );
        let chips_at = strip_code
            .find("status_chips(")
            .expect("status_chips call in the strip");
        let plain_at = strip_code
            .find("status_badges(node)")
            .expect("status_badges call in the strip");
        assert!(
            chips_at < plain_at,
            "the marked arm must come first: {strip_code:?}"
        );

        // And the composition it names really does lead with the chip.
        let mut card = node(&id('k'));
        card.bad.stale = 1;
        let badges = status_badges(&card);
        let chips = status_chips(&card, Some(crate::diff_engine::Mark::Removed));
        assert_eq!(chips[0], ("\u{2212} removed".to_string(), *theme::DANGER));
        assert_eq!(&chips[1..], &badges[..]);
    }

    #[test]
    fn revision_basis_guards_only_the_actions_editor_entrypoints_stay_open() {
        let source = fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/src/panels.rs"))
            .expect("read panels source");
        let cut = source
            .find("\n#[cfg(test)]\nmod tests {")
            .expect("test module marker");
        let production = &source[..cut];
        let details = production[production
            .find("fn render_details(")
            .expect("render_details")..]
            .split("\nfn render_prose(")
            .next()
            .expect("render_details source");
        let prose = production[production.find("fn render_prose(").expect("render_prose")..]
            .split("\nfn rgba_bytes(")
            .next()
            .expect("render_prose source");
        // Stage C: actions (and their revision note) left render_details for
        // the top-bar actions popover. RED (user report): the claim-row editor
        // affordances are NOT basis-guarded -- a claim click and the row menu's
        // open-in-editor open the working-tree file even under a revision basis.
        assert!(
            !details.contains("shows_working_tree("),
            "render_details must not guard its claim-row editor affordances on the basis: {details:?}"
        );
        assert!(
            details.contains("open_editor(")
                && details.contains("PopupMenuItem::new(\"open in editor\")"),
            "render_details must keep the claim click and menu item that open the editor: {details:?}"
        );
        assert!(
            !details.contains("available_actions") && !details.contains("actions need the working tree"),
            "render_details must no longer carry actions or their revision note: {details:?}"
        );
        let actions_menu = &production[production
            .find("fn render_actions_menu(")
            .expect("render_actions_menu")..];
        let actions_menu = actions_menu
            .split("\npub(crate) fn ")
            .next()
            .unwrap_or(actions_menu);
        assert!(
            actions_menu.contains("shows_working_tree(")
                && actions_menu.contains("actions need the working tree"),
            "the actions menu must carry the revision note: {actions_menu:?}"
        );
        assert!(
            details.contains("PopupMenuItem::new(\"copy claim path\")"),
            "the claim row may still copy its path: {details:?}"
        );
        assert!(
            !prose.contains("shows_working_tree(")
                && prose.contains("Button::new(\"edit-rationale\")"),
            "render_prose must not hide the edit button under a revision: {prose:?}"
        );
        assert!(
            production.contains("fn read_rationale("),
            "the working-tree basis keeps using panels::read_rationale"
        );
    }

    // ---------------------------------------------------------------------------------------
    // DimLevel: the strongest dimming cause wins (diff-overlay 0.25 over generic 0.55).

    #[gpui::test]
    fn dim_level_picks_the_strongest_cause_and_node_dimmed_mirrors_it(
        cx: &mut gpui::TestAppContext,
    ) {
        stage5_init(cx);
        let store = TempStore::new("dim-level");
        let (a, b, c, d, e) = overlay_fixture(&store);
        let (view, mut cx) = stage5_mount!(cx, store.root.clone());
        let model = cx.update(|_, app| {
            view.read_with(app, |view: &AppView, _| view.model.clone().expect("fixture loads"))
        });
        let level = |cx: &mut gpui::VisualTestContext, id: &str| {
            cx.update(|_, app| {
                view.read_with(app, |view: &AppView, _| dim_level(view, &model, id))
            })
        };
        let dimmed = |cx: &mut gpui::VisualTestContext, id: &str| {
            cx.update(|_, app| {
                view.read_with(app, |view: &AppView, _| node_dimmed(view, &model, id))
            })
        };

        let result = overlay_result(&[
            (&a, crate::diff_engine::Mark::Added),
            (&b, crate::diff_engine::Mark::Changed),
        ]);
        // Overlay on: marked Bright, unmarked DiffDim (even though no generic cause applies).
        view.update(cx, |view, cx| {
            view.selected = None;
            view.diff = Some(overlay_state(Some(result.clone()), true));
            cx.notify();
        });
        for id in [&a, &b] {
            assert_eq!(level(&mut cx, id), DimLevel::Bright, "marked under overlay ({id})");
            assert!(!dimmed(&mut cx, id));
        }
        for id in [&c, &d, &e] {
            assert_eq!(level(&mut cx, id), DimLevel::DiffDim, "unmarked under overlay ({id})");
            assert!(dimmed(&mut cx, id), "node_dimmed means level != Bright ({id})");
        }

        // Selected neighbourhood exemption: c is selected, so its unmarked neighbours
        // a/b (already marked) and c itself are not DiffDim; e outside stays DiffDim.
        view.update(cx, |view, cx| {
            view.selected = Some(c.clone());
            cx.notify();
        });
        assert_ne!(level(&mut cx, &a), DimLevel::DiffDim, "neighbourhood of selected c");
        assert_ne!(level(&mut cx, &b), DimLevel::DiffDim, "neighbourhood of selected c");
        assert_ne!(level(&mut cx, &c), DimLevel::DiffDim, "the selected node itself");
        // Stage B: with a selection, e (outside the neighbourhood, under the overlay) is
        // at the strongest dim strength — DiffDim, or a dedicated SelectedDim if GREEN
        // adds one; never merely generic Dim and never Bright.
        assert_ne!(level(&mut cx, &e), DimLevel::Bright, "still outside the neighbourhood");
        assert_ne!(level(&mut cx, &e), DimLevel::Dim, "selected-outside must be strongest, not generic Dim");

        // Strongest wins: a search miss on an unmarked id under the overlay is DiffDim,
        // not merely Dim. A marked search miss is Dim (generic cause only).
        view.update(cx, |view, cx| {
            view.selected = None;
            view.search.query = "Premise".to_string();
            cx.notify();
        });
        assert_eq!(level(&mut cx, &d), DimLevel::DiffDim, "search miss + overlay unmarked = strongest");
        assert_eq!(level(&mut cx, &b), DimLevel::Dim, "marked but search miss = generic Dim");
        assert_eq!(level(&mut cx, &a), DimLevel::Bright, "marked search hit stays Bright");

        // No overlay: a search miss is plain Dim, and a hit is Bright.
        view.update(cx, |view, cx| {
            view.diff = Some(overlay_state(Some(result.clone()), false));
            cx.notify();
        });
        assert_eq!(level(&mut cx, &d), DimLevel::Dim, "no overlay, search miss");
        assert_eq!(level(&mut cx, &a), DimLevel::Bright, "no overlay, search hit");

        // Ghosts unchanged: ghost_dimmed still reports overlay/search/filter dimming.
        view.update(cx, |view, cx| {
            view.search.query = String::new();
            view.diff = Some(overlay_state(Some(result.clone()), true));
            cx.notify();
        });
        let ghosts = cx.update(|_, app| view.read_with(app, |view: &AppView, _| ghost_dimmed(view)));
        assert!(ghosts, "ghost_dimmed stays true under the overlay");
    }

    #[gpui::test]
    fn diff_edge_alpha_scales_by_how_many_endpoints_are_marked(cx: &mut gpui::TestAppContext) {
        stage5_init(cx);
        let store = TempStore::new("diff-edge-alpha");
        let (a, b, c, d, e) = overlay_fixture(&store);
        let (view, mut cx) = stage5_mount!(cx, store.root.clone());
        let alpha = |cx: &mut gpui::VisualTestContext, from: &str, to: &str| {
            cx.update(|_, app| {
                view.read_with(app, |view: &AppView, _| diff_edge_alpha(view, from, to))
            })
        };

        // c is a removed connector; a/b marked, d unmarked, e unmarked.
        let result = overlay_result(&[
            (&a, crate::diff_engine::Mark::Added),
            (&b, crate::diff_engine::Mark::Changed),
            (&c, crate::diff_engine::Mark::Removed),
        ]);
        view.update(cx, |view, cx| {
            view.diff = Some(overlay_state(Some(result.clone()), true));
            cx.notify();
        });
        assert_eq!(alpha(&mut cx, &d, &e), theme::DIFF_EDGE_DIM_ALPHA, "neither endpoint marked");
        assert_eq!(alpha(&mut cx, &a, &d), theme::DIFF_EDGE_ONE_MARKED_ALPHA, "exactly one marked");
        assert_eq!(alpha(&mut cx, &d, &b), theme::DIFF_EDGE_ONE_MARKED_ALPHA, "exactly one marked (either end)");
        assert_eq!(alpha(&mut cx, &a, &b), 1.0, "both marked stays full");
        assert_eq!(alpha(&mut cx, &c, &d), 1.0, "a removed endpoint stays full (dashed red elsewhere)");
        assert_eq!(alpha(&mut cx, &a, &c), 1.0, "a removed endpoint stays full (either end)");

        // Overlay off / diff off: no edge dimming at all.
        view.update(cx, |view, cx| {
            view.diff = Some(overlay_state(Some(result.clone()), false));
            cx.notify();
        });
        assert_eq!(alpha(&mut cx, &d, &e), 1.0, "overlay off");
        view.update(cx, |view, cx| {
            view.diff = None;
            cx.notify();
        });
        assert_eq!(alpha(&mut cx, &d, &e), 1.0, "diff mode off");
    }

    /// The right rail now has exactly two tabs: Details and Rationale. There is no Diff tab.
    #[test]
    fn the_right_rail_has_only_details_and_rationale_tabs() {
        let source = fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/src/panels.rs"))
            .expect("read panels source");
        let production = source
            .split("\n#[cfg(test)]\nmod tests {")
            .next()
            .expect("panels production");
        let rail = production
            .split("fn render_right_rail(")
            .nth(1)
            .expect("render_right_rail")
            .split("\nfn ")
            .next()
            .expect("end of render_right_rail");
        for needle in ["\"Details\"", "\"Rationale\"", "DetailTab::Details => 0", "DetailTab::Prose => 1"] {
            assert!(rail.contains(needle), "rail must declare {needle:?}: {rail:?}");
        }
        for banned in ["DetailTab::Diff", "tab-diff", "\"Diff\"", "render_diff_tab", "selected_index(2"] {
            assert!(
                !rail.contains(banned),
                "the rail must not keep a Diff tab ({banned:?} found)"
            );
        }
        let enum_src = production
            .split("enum DetailTab {")
            .nth(1)
            .expect("DetailTab enum")
            .split("}")
            .next()
            .expect("end of DetailTab");
        assert!(enum_src.contains("Details") && enum_src.contains("Prose"), "DetailTab keeps Details+Prose: {enum_src:?}");
        assert!(!enum_src.contains("Diff"), "DetailTab::Diff is gone: {enum_src:?}");
    }

    // Stage B: with a selection, nodes dimmed because they are OUTSIDE the selected
    // neighbourhood go to the strongest (diff) strength — cards/ghosts at
    // theme::DIFF_DIM_OPACITY (0.25), edges at theme::DIFF_EDGE_DIM_ALPHA (0.15) —
    // instead of generic Dim. Search/filter dimming with NO selection, and generic
    // causes inside the neighbourhood, stay Dim (0.55 / edge 0.5). The strongest
    // level may be DiffDim reused or a new SelectedDim variant; these tests pin
    // the strength (neither Bright nor Dim), not the variant name.
    #[gpui::test]
    fn stage_b_selected_outside_dims_at_diff_strength_without_selection_generic_stays_dim(
        cx: &mut gpui::TestAppContext,
    ) {
        stage5_init(cx);
        let store = TempStore::new("stage-b-selected-dim");
        let (a, b, c, d, e) = overlay_fixture(&store);
        let (view, mut cx) = stage5_mount!(cx, store.root.clone());
        let model = cx.update(|_, app| {
            view.read_with(app, |view: &AppView, _| view.model.clone().expect("fixture loads"))
        });
        let level = |cx: &mut gpui::VisualTestContext, id: &str| {
            cx.update(|_, app| {
                view.read_with(app, |view: &AppView, _| dim_level(view, &model, id))
            })
        };
        let dimmed = |cx: &mut gpui::VisualTestContext, id: &str| {
            cx.update(|_, app| {
                view.read_with(app, |view: &AppView, _| node_dimmed(view, &model, id))
            })
        };
        // "Strongest" = neither Bright nor generic Dim (DiffDim or SelectedDim).
        let strong = |cx: &mut gpui::VisualTestContext, id: &str| {
            let level = level(cx, id);
            level != DimLevel::Bright && level != DimLevel::Dim
        };

        let result = overlay_result(&[
            (&a, crate::diff_engine::Mark::Added),
            (&b, crate::diff_engine::Mark::Changed),
        ]);

        // No overlay, no search/filter, c selected: its neighbourhood {a, b, c} stays
        // Bright; d and e are dimmed ONLY because they are outside it, so they must
        // be at diff strength (0.25/0.15), not generic Dim (0.55/0.5).
        view.update(cx, |view, cx| {
            view.selected = Some(c.clone());
            view.search.query = String::new();
            view.diff = Some(overlay_state(Some(result.clone()), false));
            cx.notify();
        });
        for id in [&a, &b, &c] {
            assert_eq!(level(&mut cx, id), DimLevel::Bright, "inside selected neighbourhood ({id})");
            assert!(!dimmed(&mut cx, id));
        }
        for id in [&d, &e] {
            assert!(strong(&mut cx, id), "selected-outside, no overlay ({id}) must be strongest, got {:?}", level(&mut cx, id));
            assert!(dimmed(&mut cx, id), "node_dimmed mirrors strongest != Bright ({id})");
        }

        // A generic cause INSIDE the neighbourhood stays generic Dim: searching
        // "Premise" hits only a; b and the selected c itself miss but are inside,
        // so they are Dim — while d (outside AND a miss) takes the strongest cause.
        view.update(cx, |view, cx| {
            view.search.query = "Premise".to_string();
            cx.notify();
        });
        assert_eq!(level(&mut cx, &a), DimLevel::Bright, "inside + search hit");
        assert_eq!(level(&mut cx, &b), DimLevel::Dim, "inside + search miss = generic Dim");
        assert_eq!(level(&mut cx, &c), DimLevel::Dim, "selected itself + search miss = generic Dim");
        assert!(strong(&mut cx, &d), "outside + search miss = strongest wins over Dim");

        // No selection at all: the same search miss is plain generic Dim (the
        // preserved no-selection path, 0.55 / edge 0.5).
        view.update(cx, |view, cx| {
            view.selected = None;
            cx.notify();
        });
        assert_eq!(level(&mut cx, &d), DimLevel::Dim, "no selection, search miss = generic Dim");
        assert_eq!(level(&mut cx, &a), DimLevel::Bright, "no selection, search hit stays Bright");

        // Overlay on: a MARKED id outside the selected neighbourhood stays Bright
        // (the existing marked exemption — it is not dimmed at all, so the
        // selected-outside strengthening must not reach it); an unmarked outside
        // id is strongest.
        let marked_outside = overlay_result(&[
            (&a, crate::diff_engine::Mark::Added),
            (&d, crate::diff_engine::Mark::Added),
        ]);
        view.update(cx, |view, cx| {
            view.search.query = String::new();
            view.selected = Some(c.clone());
            view.diff = Some(overlay_state(Some(marked_outside.clone()), true));
            cx.notify();
        });
        assert_eq!(level(&mut cx, &d), DimLevel::Bright, "marked under overlay stays Bright even outside the neighbourhood");
        assert!(strong(&mut cx, &e), "unmarked outside under overlay = strongest");
        assert_eq!(level(&mut cx, &c), DimLevel::Bright, "selected itself stays Bright");
    }

    /// Source pin for the same contract at the `dim_level` level: the strongest
    /// return must be reachable from the selected-outside cause (`outside` /
    /// `selected`), not only from the diff overlay. Accepts DiffDim reused for
    /// that cause or a dedicated SelectedDim variant.
    #[test]
    fn stage_b_dim_level_strongest_branch_is_driven_by_selected_outside() {
        let source = fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/src/panels.rs"))
            .expect("read panels source");
        let production = source
            .split("\n#[cfg(test)]\nmod tests {")
            .next()
            .expect("panels production");
        let start = production.find("fn dim_level(").expect("dim_level");
        let end = production[start..]
            .find("fn node_dimmed(")
            .map(|offset| start + offset)
            .unwrap_or(production.len());
        let body = &production[start..end];
        assert!(
            body.contains("DimLevel::DiffDim") || body.contains("SelectedDim"),
            "dim_level must have a strongest level: {body:?}"
        );
        // The condition guarding the first strongest return must name the
        // selected-outside cause; today it is only `overlay_on && !marked && !inside`.
        let strong_at = [body.find("DimLevel::DiffDim"), body.find("SelectedDim")]
            .into_iter()
            .flatten()
            .min()
            .expect("strongest return in dim_level");
        let guard_start = body[..strong_at].rfind("if ").expect("if guarding the strongest return");
        let guard = &body[guard_start..strong_at];
        assert!(
            guard.contains("outside") || guard.contains("selected") || guard.contains("SelectedDim"),
            "the strongest branch must be driven by selected-outside, guard: {guard:?} in {body:?}"
        );
    }


    // ---------------------------------------------------------------------------------------
    // Stage C: hidden right rail, full-width tabs, cleaner details, top-bar
    // actions popover, icon toolbar buttons and the shortened title.

    fn stage_c_production(file: &str) -> String {
        let source = fs::read_to_string(format!("{}/src/{file}", env!("CARGO_MANIFEST_DIR")))
            .unwrap_or_else(|error| panic!("read src/{file}: {error}"));
        let cut = source
            .find("\n#[cfg(test)]\nmod tests {")
            .unwrap_or_else(|| panic!("src/{file} must have a test-module marker"));
        source[..cut].to_string()
    }

    fn stage_c_fn<'a>(production: &'a str, signature: &str) -> &'a str {
        let start = production
            .find(signature)
            .unwrap_or_else(|| panic!("missing function {signature}"));
        let rest = &production[start..];
        let end = [
            "\nfn ",
            "\npub fn ",
            "\npub(crate) fn ",
            "\n    fn ",
            "\n    pub fn ",
            "\n    pub(crate) fn ",
        ]
        .iter()
        .filter_map(|marker| rest[1..].find(marker).map(|offset| offset + 1))
        .min()
        .unwrap_or(rest.len());
        &rest[..end]
    }

    #[test]
    fn stage_c_rail_tab_bar_stretches_full_width() {
        // RED (user fix): container + TabBar stretching with .w_full() only
        // stretches the bar/underline; the tabs still hug their labels.
        // gpui-component's TabBar sizes each tab wrapper from the tab's own
        // flex_grow/flex_basis (vendored tab_bar.rs ~L561: "a tab's own
        // flex_grow / flex_basis (e.g. flex_1()) must size it"), so each
        // rail Tab must carry .flex_1() to take an equal share of the full
        // width. No painted-bounds pin: the tab-details/tab-prose markers
        // are zero-size child divs that never surface as elements (see
        // stage_c_right_rail_hidden_without_selection_and_shown_with_selection)
        // and the TabBar tab wrappers are anonymous, so per-tab widths
        // cannot be measured via stage5_bounds without production ids;
        // this source pin asserts the contract the vendored TabBar honours.
        let panels = stage_c_production("panels.rs");
        let rail = stage_c_fn(&panels, "fn render_right_rail(");
        let bar_at = rail.find("let bar").expect("tab bar container in render_right_rail");
        let tab_at = rail.find("TabBar::new(\"rail-tabs\")").expect("rail TabBar");
        let bar = &rail[bar_at..tab_at];
        assert!(
            bar.contains(".w_full()"),
            "the rail tab bar container must be w_full: {bar:?}"
        );
        let sel_at = rail[tab_at..].find(".selected_index(").map(|o| tab_at + o).expect("TabBar selected_index");
        let tabbar = &rail[tab_at..sel_at];
        assert!(
            tabbar.contains(".w_full()"),
            "the rail TabBar must stretch with .w_full(): {tabbar:?}"
        );
        assert!(
            !tabbar.contains(".flex_none()"),
            "the rail TabBar must not keep .flex_none() (width must come from the tabs growing, not the bar hugging/shrinking): {tabbar:?}"
        );
        // Both tabs (Details, then Rationale, in declaration order) must
        // individually carry .flex_1() so each takes an equal share.
        let tab_starts: Vec<usize> = tabbar.match_indices("Tab::new()").map(|(at, _)| at).collect();
        assert_eq!(
            tab_starts.len(),
            2,
            "render_right_rail must declare exactly two tabs (Details/Rationale): {tabbar:?}"
        );
        for (ix, (start, label)) in tab_starts.iter().zip(["Details", "Rationale"]).enumerate() {
            let end = tab_starts.get(ix + 1).copied().unwrap_or(tabbar.len());
            let tab = &tabbar[*start..end];
            assert!(
                tab.contains(&format!(".label(\"{label}\")")),
                "rail tab #{ix} must be the {label:?} tab: {tab:?}"
            );
            assert!(
                tab.contains(".flex_1()"),
                "rail {label} tab must carry .flex_1() so it takes an equal share of the full rail width (TabBar sizes the wrapper from the tab's own flex_grow/flex_basis; .w_full() on the bar alone leaves tabs hugging content): {tab:?}"
            );
            assert!(
                !tab.contains(".flex_none()"),
                "rail {label} tab must not carry .flex_none(): {tab:?}"
            );
        }
    }

    // JUDGE (test-only): behavioural checks for the hover-tooltip and rail-tab
    // fixes on the REAL mounted AppView (not a replicated harness).
    //
    // Tabs: gpui-component Tab elements DO register in `window.elements()`
    // with their labels and laid-out bounds, so equal full width is measured
    // directly from the painted Tab bounds (centres at ~1/4 and ~3/4 of the
    // span, equal widths), plus click switching both ways.
    //
    // Hover tooltip: the popover body is plain divs, which register neither
    // in `window.elements()` nor in the text-component probe
    // (`test_support::texts` only records gpui-base text components; verified
    // empirically — after a hover dwell both probes are byte-identical to
    // idle, and graph_pane's own real-card probe documents the same). Painted
    // popover text order therefore cannot be read without production debug
    // ids. What is asserted here behaviourally: the card is found at its
    // laid-out geometry, a press there hits/starts its drag (premise), the
    // model attaches findings to the node (premise for the WARN lines), and
    // behaviourally: after a hover dwell the open popover intercepts a press
    // on the card point, and once it closes the same press starts the card
    // drag — the branch that drops the HoverCard (drag suppression). The
    // builder order/content
    // itself (title TEXT_LARGE first, kind·type muted second, no count
    // header, findings WARN, more-line muted/gated) is pinned by
    // `stage_b_hover_title_first_warn_findings_no_count_header` in
    // graph_pane.rs, run in the same suite.
    fn judge_tab_bounds(
        cx: &mut gpui::VisualTestContext,
    ) -> Vec<(String, gpui::Bounds<gpui::Pixels>)> {
        use gpui::test::TestQueryExt as _;
        cx.update(|window, _| {
            window
                .elements()
                .iter()
                .filter(|e| format!("{:?}", e.path()).contains("gpui_component::tab::tab::Tab"))
                .filter_map(|e| e.label().map(|l| (l.to_string(), e.bounds())))
                .collect()
        })
    }

    #[gpui::test]
    fn judge_hover_card_press_and_drag_after_hover_dwell(cx: &mut gpui::TestAppContext) {
        stage5_init(cx);
        // One decision node, title HoverJudgeTitle, rationale:null so the model
        // attaches findings (no-rationale, plus orphan) to it.
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos() as usize);
        let root = std::env::temp_dir()
            .join(format!("deccy-judge-hover-{}-{unique}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join(".deccy/nodes")).expect("nodes dir");
        fs::create_dir_all(root.join(".deccy/rationale")).expect("rationale dir");
        let node_id = "z".repeat(32);
        fs::write(
            root.join(".deccy/nodes").join(format!("{node_id}.json")),
            format!(
                "{{\"claims\":{{}},\"id\":\"{node_id}\",\"kind\":\"decision\",\
                 \"rationale\":null,\"title\":\"HoverJudgeTitle\",\"type\":\"text\"}}\n"
            ),
        )
        .expect("write node");
        // Stage B: free card dragging is flow-mode only, and this probe's
        // premise is that a press starts a card drag — pin flow on disk.
        fs::write(
            root.join(".deccy/settings.json"),
            "{\"groupByType\":false}\n",
        )
        .expect("write flow settings fixture");
        let (view, mut cx) = stage5_mount!(cx, root);
        view.update(cx, |view, cx| {
            view.viewport.zoom = 1.;
            view.viewport.pan = (40., 10.);
            view.fit_pending = false;
            cx.notify();
        });
        for _ in 0..3 {
            cx.run_until_parked();
            stage5_paint(&mut cx);
        }
        // Premise: the model attached findings to the hovered node, so the
        // popover has WARN lines to render (count > 0; construction dedupes
        // and takes the first three — pinned by the stage_b source test).
        let n_findings = view.read_with(cx, |view, _| {
            view.model
                .as_ref()
                .and_then(|m| m.nodes.get(&node_id))
                .map_or(0, |n| n.findings.len())
        });
        assert!(
            n_findings >= 1,
            "premise: hovered node must carry findings, got {n_findings}"
        );
        // Card geometry from the laid-out layout + measured pane bounds
        // (same probe as graph_pane's real-card test): centre-x, near-top y.
        let card_pt: gpui::Point<gpui::Pixels> = view.read_with(cx, |view, _| {
            let pane = view.graph_pane_bounds.expect("pane bounds measured");
            let card = view
                .layout
                .as_ref()
                .and_then(|l| l.cards.iter().find(|c| c.id == node_id))
                .expect("card laid out");
            let (sx, sy) = view.viewport.screen((card.rect.x, card.rect.y));
            gpui::point(
                gpui::px(f32::from(pane.origin.x) + sx + card.rect.w * view.viewport.zoom * 0.5),
                gpui::px(f32::from(pane.origin.y) + sy + 10.),
            )
        });
        // Premise: a press near the card top hits the card (starts its drag).
        cx.simulate_mouse_down(card_pt, MouseButton::Left, Default::default());
        let hit = view.read_with(cx, |view, _| {
            view.card_drag.as_ref().is_some_and(|d| d.id == node_id)
        });
        cx.simulate_mouse_up(card_pt, MouseButton::Left, Default::default());
        stage5_paint(&mut cx);
        assert!(hit, "premise: pressing the card must start its drag");
        // Hover dwell past the 0.6s HoverCard open delay. The popover is the
        // only new layer over the card, and it intercepts the press at the
        // card point (no card drag starts) — the observable that it opened,
        // since its plain-div text registers in neither probe (see above).
        cx.simulate_mouse_move(card_pt, None, Default::default());
        cx.executor().advance_clock(Duration::from_secs(2));
        cx.run_until_parked();
        stage5_paint(&mut cx);
        cx.simulate_mouse_down(card_pt, MouseButton::Left, Default::default());
        let blocked = view.read_with(cx, |view, _| {
            view.card_drag.as_ref().is_some_and(|d| d.id == node_id)
        });
        cx.simulate_mouse_up(card_pt, MouseButton::Left, Default::default());
        stage5_paint(&mut cx);
        assert!(
            !blocked,
            "with the hover popover open, a press on the card point must be intercepted by the popover layer (no card drag)"
        );
        // Move away past the hover-close delay: the popover closes, and the
        // same press engages the card drag again — the branch that drops
        // the HoverCard entirely while dragging (drag suppression).
        cx.simulate_mouse_move(
            gpui::point(gpui::px(10.), gpui::px(10.)),
            None,
            Default::default(),
        );
        cx.executor().advance_clock(Duration::from_secs(2));
        cx.run_until_parked();
        stage5_paint(&mut cx);
        cx.simulate_mouse_down(card_pt, MouseButton::Left, Default::default());
        let dragging = view.read_with(cx, |view, _| {
            view.card_drag.as_ref().is_some_and(|d| d.id == node_id)
        });
        assert!(
            dragging,
            "once the hover popover has closed, pressing the card must start its drag"
        );
        cx.simulate_mouse_up(card_pt, MouseButton::Left, Default::default());
        stage5_paint(&mut cx);
        let released = view.read_with(cx, |view, _| view.card_drag.is_none());
        assert!(released, "card drag must release cleanly after mouse-up");
        let _ = fs::remove_dir_all(&view.read_with(cx, |v, _| v.root.clone()));
    }

    #[gpui::test]
    fn judge_rail_tabs_painted_equal_full_width_and_switching(
        cx: &mut gpui::TestAppContext,
    ) {
        stage5_init(cx);
        let (root, node) = stage5_fixture("judge-tabs", 2, 4, "long.txt");
        let (view, mut cx) = stage5_mount!(cx, root.clone());
        view.update(cx, |view, cx| {
            view.select(node, cx);
            view.detail_tab = DetailTab::Details;
            cx.notify();
        });
        stage5_paint(&mut cx);
        let tabs = judge_tab_bounds(&mut cx);
        let tab = |label: &str| {
            tabs.iter()
                .find(|(l, _)| l == label)
                .map(|(_, b)| *b)
                .unwrap_or_else(|| panic!("{label:?} Tab element must paint: {tabs:?}"))
        };
        let details = tab("Details");
        let rationale = tab("Rationale");
        let dw = f32::from(details.size.width);
        let rw = f32::from(rationale.size.width);
        let d_left = f32::from(details.origin.x);
        let span_left = d_left;
        let span_right = f32::from(rationale.origin.x) + rw;
        let span_w = span_right - span_left;
        let d_cx = d_left + dw * 0.5;
        let r_cx = f32::from(rationale.origin.x) + rw * 0.5;
        assert!(
            span_w > 200.,
            "premise: the two painted tabs must span a wide rail to discriminate flexing from hugging: span {span_w}"
        );
        assert!(
            (dw - rw).abs() <= 1.,
            "flex_1 tabs must paint equal widths: Details {dw}, Rationale {rw}"
        );
        assert!(
            dw > 120.,
            "each flex_1 tab must take ~half the rail, not hug its label: width {dw}"
        );
        assert!(
            (d_cx - (span_left + span_w * 0.25)).abs() <= 8.,
            "Details centre {d_cx} must sit at ~1/4 of the tab span ({span_left}..{span_right})"
        );
        assert!(
            (r_cx - (span_left + span_w * 0.75)).abs() <= 8.,
            "Rationale centre {r_cx} must sit at ~3/4 of the tab span ({span_left}..{span_right})"
        );
        assert!(
            ((d_cx + r_cx) * 0.5 - (span_left + span_w * 0.5)).abs() <= 8.,
            "tab centres must be symmetric about the span centre: details {d_cx}, rationale {r_cx}, span {span_left}..{span_right}"
        );
        // Switching by clicking the (flexed) Rationale tab still works.
        cx.simulate_mouse_down(rationale.center(), MouseButton::Left, Default::default());
        cx.simulate_mouse_up(rationale.center(), MouseButton::Left, Default::default());
        cx.run_until_parked();
        stage5_paint(&mut cx);
        assert_eq!(
            view.read_with(cx, |v, _| v.detail_tab),
            DetailTab::Prose,
            "clicking the Rationale tab must switch detail_tab to Prose"
        );
        let paths = stage5_paths(&mut cx);
        assert!(
            paths.iter().any(|p| p.contains("prose-scroll")),
            "prose pane must paint after switching: {paths:?}"
        );
        // Tab geometry is stable across the switch (the underline indicator
        // slides to measured wrapper bounds; it does not move the tabs).
        let tabs2 = judge_tab_bounds(&mut cx);
        let details2 = tabs2
            .iter()
            .find(|(l, _)| l == "Details")
            .map(|(_, b)| *b)
            .expect("Details tab must still paint after switching");
        let d_cx2 = f32::from(details2.origin.x) + f32::from(details2.size.width) * 0.5;
        assert!(
            (d_cx2 - d_cx).abs() <= 2.,
            "Details centre must not move on switch: {d_cx} -> {d_cx2}"
        );
        cx.simulate_mouse_down(details2.center(), MouseButton::Left, Default::default());
        cx.simulate_mouse_up(details2.center(), MouseButton::Left, Default::default());
        cx.run_until_parked();
        stage5_paint(&mut cx);
        assert_eq!(
            view.read_with(cx, |v, _| v.detail_tab),
            DetailTab::Details,
            "clicking back to Details must switch detail_tab to Details"
        );
        let paths = stage5_paths(&mut cx);
        assert!(
            paths.iter().any(|p| p.contains("details-scroll")),
            "details pane must paint after switching back: {paths:?}"
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn stage_c_actions_menu_structure() {
        let panels = stage_c_production("panels.rs");
        let menu = stage_c_fn(&panels, "fn render_actions_menu(");
        for (needle, why) in [
            ("view: &mut AppView", "the renderer must receive the mutable view"),
            ("cx: &mut Context<AppView>", "the renderer must receive the context"),
            ("Popover::new(\"actions-popover\")", "the popover id must be actions-popover"),
            ("Button::new(\"actions-menu\")", "the trigger id must be actions-menu"),
            (".label(\"actions\")", "the trigger label must be actions"),
            (".dropdown_caret(true)", "the trigger must show a dropdown caret"),
            (".open(view.actions_open)", "the popover/trigger must follow actions_open"),
            (".toggled(view.actions_open)", "the trigger toggled state must follow actions_open"),
            (".aria_expanded(view.actions_open)", "the trigger aria-expanded must follow actions_open"),
        ] {
            assert!(menu.contains(needle), "render_actions_menu must contain {needle:?}: {why}; got {menu:?}");
        }
        let sel_at = menu.find(".selected(").expect("trigger selected in render_actions_menu");
        assert!(
            menu[sel_at..(sel_at + 80).min(menu.len())].contains("actions_open"),
            "the trigger selected state must be bound to actions_open: {:?}",
            &menu[sel_at..(sel_at + 80).min(menu.len())]
        );
        let trigger_at = menu.find("Button::new(\"actions-menu\")").expect("actions trigger");
        let popover_at = menu[trigger_at..].find("Popover::new(").map(|o| trigger_at + o).unwrap_or(menu.len());
        let trigger = &menu[trigger_at..popover_at];
        assert!(
            trigger.contains(".tooltip(") && trigger.to_lowercase().contains("action"),
            "the actions trigger tooltip must mention actions: {trigger:?}"
        );
        let open_at = menu.find(".on_open_change(").expect("actions on_open_change");
        let content_at = menu[open_at..].find(".content(").map(|o| open_at + o).expect("actions popover content after on_open_change");
        let handler = &menu[open_at..content_at];
        assert!(
            handler.contains("actions_open = open") || handler.contains("actions_open = *open"),
            "the actions on_open_change must write actions_open: {handler:?}"
        );
        assert!(
            handler.contains("filters_open = false"),
            "opening actions must close filters (mutual exclusion): {handler:?}"
        );
    }

    #[test]
    fn stage_c_actions_menu_content_rows_and_notes() {
        let panels = stage_c_production("panels.rs");
        let menu = stage_c_fn(&panels, "fn render_actions_menu(");
        let content_at = menu.find(".content(").expect("actions popover content");
        let content = &menu[content_at..];
        assert!(
            content.contains("available_actions(model,") ,
            "action rows must come from available_actions(model, selected): {content:?}"
        );
        let avail_at = content.find("available_actions(model,").expect("available_actions call");
        assert!(
            content[avail_at..(avail_at + 80).min(content.len())].contains("selected"),
            "available_actions must be called with the selection: {:?}",
            &content[avail_at..(avail_at + 80).min(content.len())]
        );
        assert!(
            content.contains("shows_working_tree()"),
            "action rows must only appear on the working tree: {content:?}"
        );
        assert!(
            content.contains("no store loaded"),
            "with no model the menu must say \"no store loaded\": {content:?}"
        );
        assert!(
            content.contains("actions need the working tree"),
            "on a revision basis the menu must note that actions need the working tree: {content:?}"
        );
        assert!(
            content.contains("deccy binary not found; set DECCY_BIN"),
            "with no binary the menu must say deccy binary not found; set DECCY_BIN: {content:?}"
        );
        assert!(
            content.contains(".label(action.label())"),
            "each action row label must be action.label(): {content:?}"
        );
        let row_at = content.find(".label(action.label())").expect("action row");
        let disabled_at = content[row_at..]
            .find(".disabled(")
            .map(|offset| row_at + offset)
            .expect("action row disabled state");
        let disabled = &content[disabled_at..(disabled_at + 160).min(content.len())];
        assert!(
            disabled.contains("deccy_bin.is_none()") && disabled.contains("action_task.is_some()"),
            "action rows must be disabled when deccy_bin.is_none() || action_task.is_some(): {disabled:?}"
        );
        let row = &content[row_at..(row_at + 700).min(content.len())];
        assert!(
            row.contains("start_actions(vec!["),
            "an action row click must start_actions(vec![action]): {row:?}"
        );
        assert!(
            row.contains("actions_open = false"),
            "an action row click must close the menu: {row:?}"
        );
        let diff_at = content.find("Button::new(\"diff-toggle\")").expect("diff row in actions popover");
        let diff = &content[diff_at..(diff_at + 700).min(content.len())];
        assert!(diff.contains(".label(\"diff\")"), "the diff row label must be diff: {diff:?}");
        let diff_sel = diff.find(".selected(").expect("diff row selected");
        assert!(
            diff[diff_sel..(diff_sel + 80).min(diff.len())].contains("diff.is_some()"),
            "the diff row selected state must follow diff.is_some(): {diff:?}"
        );
        assert!(
            diff.contains("Toggle diff"),
            "the diff row tooltip must say Toggle diff: {diff:?}"
        );
        assert!(
            diff.contains("toggle_diff") && diff.contains("actions_open = false"),
            "the diff row click must toggle_diff and close the menu: {diff:?}"
        );
    }

    #[test]
    fn stage_c_toolbar_mounts_actions_menu_instead_of_diff_button() {
        let panels = stage_c_production("panels.rs");
        let toolbar = stage_c_fn(&panels, "fn render_toolbar(");
        assert!(
            toolbar.contains("render_actions_menu(view, cx)"),
            "render_toolbar must mount render_actions_menu(view, cx): {toolbar:?}"
        );
        assert!(
            !toolbar.contains("diff-toggle"),
            "render_toolbar must no longer contain the diff-toggle button (it lives in the actions popover): {toolbar:?}"
        );
    }

    #[test]
    fn stage_c_toolbar_icon_buttons_and_short_title() {
        let panels = stage_c_production("panels.rs");
        let toolbar = stage_c_fn(&panels, "fn render_toolbar(");

        let settings = stage3_button_source(toolbar, "\"settings-button\"");
        assert!(settings.contains(".icon("), "settings must be an icon button: {settings:?}");
        assert!(
            !settings.contains(".label(\"settings\")"),
            "settings must not carry a \"settings\" label: {settings:?}"
        );
        assert!(
            settings.contains("Open settings"),
            "the settings tooltip must be retained: {settings:?}"
        );

        let reload = stage3_button_source(toolbar, "\"reload\"");
        assert!(reload.contains(".icon("), "reload must be an icon button: {reload:?}");
        assert!(
            !reload.contains(".label(\"reload\")"),
            "reload must not carry a \"reload\" label: {reload:?}"
        );
        assert!(
            reload.contains("Reload"),
            "the reload tooltip must be retained: {reload:?}"
        );

        let reset = stage3_button_source(toolbar, "\"reset-layout\"");
        assert!(
            reset.contains(".label(\"reset\")") && !reset.contains(".label(\"reset layout\")"),
            "the reset label must be exactly \"reset\": {reset:?}"
        );

        assert!(
            !toolbar.contains("\"deccy-gui\""),
            "the toolbar must not show a deccy-gui title div: {toolbar:?}"
        );
        assert!(
            !toolbar.contains(".child(\"deccy-gui\")"),
            "render_toolbar must not contain a deccy-gui child: {toolbar:?}"
        );
        let label_at = toolbar.find("view.store_label()").expect("toolbar title must show store_label()");
        let before = &toolbar[label_at.saturating_sub(350)..label_at];
        assert!(
            before.contains("TEXT_LARGE"),
            "the toolbar title (store_label only) must use TEXT_LARGE: {before:?}"
        );
    }

    #[gpui::test]
    fn stage_c_right_rail_hidden_without_selection_and_shown_with_selection(
        cx: &mut gpui::TestAppContext,
    ) {
        stage5_init(cx);
        let (root, node) = stage5_fixture("rail-hidden", 2, 4, "long.txt");
        let (view, mut cx) = stage5_mount!(cx, root);
        // No selection (AppView::new starts unselected): the rail tabs must not paint.
        // (The TabBar's own "rail-tabs" id is the painted marker; the zero-size
        // tab-details/tab-prose child divs never surface as elements.)
        stage5_paint(&mut cx);
        let paths = stage5_paths(&mut cx);
        assert!(
            !paths.iter().any(|path| path.contains("rail-tabs")),
            "with no selection the rail tabs must not paint: {paths:?}"
        );
        view.update(cx, |view, cx| {
            view.select(node, cx);
            cx.notify();
        });
        stage5_paint(&mut cx);
        let paths = stage5_paths(&mut cx);
        assert!(
            paths.iter().any(|path| path.contains("rail-tabs")),
            "with a selection the rail tabs must paint: {paths:?}"
        );
    }

    // ---------------------------------------------------------------------------------------
    // Stage D: terminal text selection -- pane origin, drag selection, selection paint.

    fn stage_d_production(file: &str) -> String {
        let source = fs::read_to_string(format!("{}/src/{file}", env!("CARGO_MANIFEST_DIR")))
            .unwrap_or_else(|error| panic!("read src/{file}: {error}"));
        let cut = source
            .find("\n#[cfg(test)]\nmod tests {")
            .unwrap_or_else(|| panic!("src/{file} must have a test-module marker"));
        // Drop `//` comments so pins assert code tokens, not prose.
        source[..cut]
            .lines()
            .map(|line| line.split("//").next().unwrap_or(""))
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn stage_d_fn<'a>(production: &'a str, signature: &str) -> &'a str {
        let start = production
            .find(signature)
            .unwrap_or_else(|| panic!("missing function {signature}"));
        let rest = &production[start..];
        let end = [
            "\nfn ",
            "\npub fn ",
            "\npub(crate) fn ",
            "\n    fn ",
            "\n    pub fn ",
            "\n    pub(crate) fn ",
        ]
        .iter()
        .filter_map(|marker| rest[1..].find(marker).map(|offset| offset + 1))
        .min()
        .unwrap_or(rest.len());
        &rest[..end]
    }

    fn stage_d_terminal_arm<'a>(drawer: &'a str) -> &'a str {
        let terminal_at = drawer
            .find("DrawerTab::Terminal =>")
            .unwrap_or_else(|| panic!("terminal match arm in render_drawer: {drawer:?}"));
        let outputs_at = drawer[terminal_at..]
            .find("DrawerTab::Outputs =>")
            .map(|offset| terminal_at + offset)
            .unwrap_or_else(|| panic!("outputs match arm in render_drawer: {drawer:?}"));
        &drawer[terminal_at..outputs_at]
    }

    /// The balanced `(...)` call starting at `marker` (first occurrence in `source`).
    fn stage_d_call<'a>(source: &'a str, marker: &str) -> &'a str {
        let start = source
            .find(marker)
            .unwrap_or_else(|| panic!("missing call {marker}"));
        let open = start
            + source[start..]
                .find('(')
                .unwrap_or_else(|| panic!("no call parens for {marker}"));
        let mut depth = 0i32;
        for (offset, ch) in source[open..].char_indices() {
            match ch {
                '(' => depth += 1,
                ')' => {
                    depth -= 1;
                    if depth == 0 {
                        return &source[start..open + offset + 1];
                    }
                }
                _ => {}
            }
        }
        panic!("unbalanced call for {marker}");
    }

    fn stage_d_compact(source: &str) -> String {
        source.chars().filter(|ch| !ch.is_whitespace()).collect()
    }

    #[test]
    fn stage_d_terminal_pane_prepaint_stores_bounds_origin() {
        let panels = stage_d_production("panels.rs");
        let drawer = stage_d_fn(&panels, "fn render_drawer(");
        let arm = stage_d_terminal_arm(drawer);
        let prepaint = stage_d_call(arm, ".on_prepaint(");
        let compact = stage_d_compact(prepaint);
        // The origin store must ride the pane's own prepaint (the same hook that
        // measures the grid), and the measured grid sizing must stay there.
        assert!(
            compact.contains("grid_size("),
            "the sliced prepaint must be the terminal pane's own prepaint: {prepaint:?}"
        );
        assert!(
            compact.contains("bounds.origin"),
            "prepaint must read bounds.origin into the pane origin: {prepaint:?}"
        );
        assert!(
            compact.contains("terminal_pane_origin"),
            "prepaint must store into terminal_pane_origin: {prepaint:?}"
        );
        assert!(
            compact.contains("terminal_pane_origin=") || compact.contains("terminal_pane_origin.0="),
            "prepaint must assign terminal_pane_origin from bounds.origin: {prepaint:?}"
        );
    }

    #[test]
    fn stage_d_terminal_pane_mouse_down_move_and_up_drive_selection() {
        let panels = stage_d_production("panels.rs");
        let drawer = stage_d_fn(&panels, "fn render_drawer(");
        let arm = stage_d_terminal_arm(drawer);
        let pane_at = arm
            .find(".id(\"terminal-pane\")")
            .unwrap_or_else(|| panic!("terminal pane element in drawer terminal arm: {arm:?}"));

        // Mouse-down: focus (existing behavior) plus begin a selection at the
        // pressed cell -- anchor == head == cell_at(relative to the pane origin).
        let down_at = arm
            .find(".on_mouse_down(")
            .unwrap_or_else(|| panic!("terminal pane on_mouse_down: {arm:?}"));
        assert!(down_at > pane_at, "on_mouse_down must hang on the terminal pane element");
        let down = stage_d_call(arm, ".on_mouse_down(");
        let down_compact = stage_d_compact(down);
        for needle in [
            "MouseButton::Left",
            "terminal_focused=true",
            "terminal::cell_at(",
            "terminal_pane_origin",
            "terminal_selection=Some(",
        ] {
            assert!(
                down_compact.contains(needle),
                "terminal on_mouse_down must contain {needle:?}: {down:?}"
            );
        }
        assert!(
            down_compact.contains("anchor") && down_compact.contains("head"),
            "mouse-down must seed both anchor and head of the selection: {down:?}"
        );
        let cell_at_at = down_compact.find("cell_at(").expect("cell_at in on_mouse_down");
        let assign_at = down_compact
            .find("terminal_selection=Some(")
            .expect("selection assignment in on_mouse_down");
        assert!(
            cell_at_at < assign_at,
            "the pressed cell must be computed before the selection is seeded: {down:?}"
        );

        // Mouse-move: while the left button is pressed, update the head cell.
        let move_at = arm
            .find(".on_mouse_move(")
            .unwrap_or_else(|| panic!("terminal pane on_mouse_move must update the selection head: {arm:?}"));
        assert!(move_at > pane_at, "on_mouse_move must hang on the terminal pane element");
        let mouse_move = stage_d_call(arm, ".on_mouse_move(");
        let move_compact = stage_d_compact(mouse_move);
        for needle in [
            "pressed_button",
            "MouseButton::Left",
            "terminal_selection",
            "cell_at(",
            "terminal_pane_origin",
        ] {
            assert!(
                move_compact.contains(needle),
                "terminal on_mouse_move must contain {needle:?}: {mouse_move:?}"
            );
        }
        assert!(
            move_compact.contains(".head=") || move_compact.contains("head:"),
            "on_mouse_move must update the selection head: {mouse_move:?}"
        );

        // Mouse-up: finalize -- a zero-width selection (anchor == head) collapses
        // to None instead of persisting as an invisible selection.
        let up_at = arm
            .find(".on_mouse_up(")
            .unwrap_or_else(|| panic!("terminal pane on_mouse_up must finalize the selection: {arm:?}"));
        assert!(up_at > pane_at, "on_mouse_up must hang on the terminal pane element");
        let mouse_up = stage_d_call(arm, ".on_mouse_up(");
        let up_compact = stage_d_compact(mouse_up);
        for needle in ["MouseButton::Left", "terminal_selection"] {
            assert!(
                up_compact.contains(needle),
                "terminal on_mouse_up must contain {needle:?}: {mouse_up:?}"
            );
        }
        let collapse_at = up_compact
            .find("anchor==head")
            .unwrap_or_else(|| panic!("mouse-up must collapse when anchor==head: {mouse_up:?}"));
        let clear_at = up_compact
            .find("terminal_selection=None")
            .unwrap_or_else(|| panic!("mouse-up must clear terminal_selection to None: {mouse_up:?}"));
        assert!(
            collapse_at < clear_at,
            "the anchor==head check must gate the None collapse: {mouse_up:?}"
        );
    }

    #[test]
    fn stage_d_terminal_selected_cells_paint_with_selection_bg() {
        let panels = stage_d_production("panels.rs");
        let drawer = stage_d_fn(&panels, "fn render_drawer(");
        let arm = stage_d_terminal_arm(drawer);
        let compact = stage_d_compact(arm);

        let contains_at = compact
            .find("selection_contains(")
            .unwrap_or_else(|| panic!("terminal arm must test cells with selection_contains(: {arm:?}"));
        let selection_at = compact
            .find("rgba_bytes(*theme::SELECTION)")
            .unwrap_or_else(|| panic!("selected cells must override bg with the bytes of theme::SELECTION: {arm:?}"));
        assert!(
            compact.contains("theme::SELECTION"),
            "terminal arm must reference theme::SELECTION: {arm:?}"
        );
        assert!(
            contains_at < selection_at,
            "the selection_contains test must gate the SELECTION background: {arm:?}"
        );
        let view_sel_at = compact
            .find("view.terminal_selection")
            .unwrap_or_else(|| panic!("terminal arm must read view.terminal_selection: {arm:?}"));
        assert!(
            view_sel_at < contains_at,
            "the row rendering must read the selection before testing cells against it: {arm:?}"
        );
    }

    #[test]
    fn stage_d_terminal_wheel_feeds_unnegated_dy_to_flipped_scroll_delta() {
        // End-to-end sign pin (judge addition): panels must pass delta.y through
        // unnegated into the flipped scroll_delta(remainder + delta_y) and add
        // the steps to terminal_scroll. A negation in either place would
        // silently re-invert the direction the unit test in terminal.rs pins.
        let panels = stage_d_production("panels.rs");
        let drawer = stage_d_fn(&panels, "fn render_drawer(");
        let arm = stage_d_terminal_arm(drawer);
        let wheel = stage_d_call(arm, ".on_scroll(");
        let compact = stage_d_compact(wheel);
        for needle in [
            "f32::from(delta.y)",
            "delta.y*cell_height",
            "scroll_delta(view.terminal_scroll_rem,dy,cell_height)",
            "terminal_scrollasi32+steps",
            "scroll_to(target)",
        ] {
            assert!(
                compact.contains(needle),
                "terminal wheel handler must contain {needle:?}: {wheel:?}"
            );
        }
        assert!(
            !compact.contains("-delta.y"),
            "terminal wheel handler must not negate delta.y (the flip lives in scroll_delta): {wheel:?}"
        );
    }

    #[test]
    fn stage_d_terminal_cursor_paint_wins_over_selection() {
        // Judge addition: the cursor cell keeps its BACKGROUND-on-ACCENT style
        // even when it is inside the selection; the SELECTION bg applies only
        // to selected non-cursor cells.
        let panels = stage_d_production("panels.rs");
        let drawer = stage_d_fn(&panels, "fn render_drawer(");
        let arm = stage_d_terminal_arm(drawer);
        let compact = stage_d_compact(arm);
        let cursor_at = compact
            .find("ifcursor_under{")
            .unwrap_or_else(|| panic!("cursor-under branch must come first: {arm:?}"));
        let selected_at = compact[cursor_at..]
            .find("}elseifselected{")
            .map(|offset| cursor_at + offset)
            .unwrap_or_else(|| panic!("selected branch must follow the cursor branch: {arm:?}"));
        let cursor_branch = &compact[cursor_at..selected_at];
        for needle in ["rgba_bytes(*theme::BACKGROUND)", "rgba_bytes(*theme::ACCENT)"] {
            assert!(
                cursor_branch.contains(needle),
                "cursor branch must use {needle:?}: {cursor_branch:?}"
            );
        }
        let selected_branch = &compact[selected_at..selected_at + 300];
        assert!(
            selected_branch.contains("rgba_bytes(*theme::SELECTION)"),
            "selected branch must use the SELECTION bg: {selected_branch:?}"
        );
    }

    #[test]
    fn terminal_cursor_paint_follows_the_scrolled_display_row() {
        // Bug: "when scrolling terminal, cursor is not scrolling with rest of
        // text". vt100's cursor_position() is in live-grid coordinates and
        // does not move with set_scrollback (pinned in terminal.rs:
        // vt100_cursor_position_is_in_live_grid_not_displayed_rows), while
        // row_runs/screen.cell index the displayed (scrolled) rows. The
        // drawer must therefore map the cursor through
        // terminal::cursor_display_row(cursor_row, scrollback_offset, rows)
        // and paint only when that displayed row is Some(...): at offset 0
        // the mapping is the identity (cursor stays on its prompt row), at
        // offset k > 0 the highlight moves down k rows with its line, and
        // when k + cursor_row >= rows no ACCENT cursor is painted at all.
        let panels = stage_d_production("panels.rs");
        let drawer = stage_d_fn(&panels, "fn render_drawer(");
        let arm = stage_d_terminal_arm(drawer);
        let compact = stage_d_compact(arm);

        assert!(
            compact.contains("terminal::cursor_display_row("),
            "the terminal arm must map the cursor through terminal::cursor_display_row: {arm:?}"
        );
        let call = stage_d_call(arm, "cursor_display_row(");
        let call_compact = stage_d_compact(call);
        assert!(
            call_compact.contains("cursor_display_row(cursor_row,"),
            "the displayed cursor row must be computed from the raw cursor_row: {call:?}"
        );
        assert!(
            call_compact.contains("scrollback()"),
            "the displayed cursor row must be computed from the applied scrollback offset (screen.scrollback()): {call:?}"
        );
        assert!(
            !compact.contains("row==cursor_row"),
            "rendering must not compare the displayed row index directly to the raw live-grid cursor_row (that pins the highlight to a fixed row over unrelated text while scrolled back): {arm:?}"
        );
        // Judge addition: BOTH cursor paint sites (the in-cell highlight and
        // the trailing past-EOL cell) must gate on the mapped displayed row.
        // Dropping the gate at either site would not reintroduce
        // `row==cursor_row`, so the raw-comparison check above cannot catch it.
        assert_eq!(
            compact
                .matches("displayed_cursor_row==Some(usize::from(row))")
                .count(),
            2,
            "both cursor paint sites must gate on displayed_cursor_row: {arm:?}"
        );
    }

    #[test]
    fn stage_d_terminal_prepaint_origin_store_alone_does_not_notify() {
        // Judge addition (notify-loop safety): storing a changed pane origin
        // in the deferred prepaint update must not cx.notify(); only an actual
        // grid resize notifies, exactly as before Stage D.
        let panels = stage_d_production("panels.rs");
        let drawer = stage_d_fn(&panels, "fn render_drawer(");
        let arm = stage_d_terminal_arm(drawer);
        let prepaint = stage_d_call(arm, ".on_prepaint(");
        let compact = stage_d_compact(prepaint);
        assert!(
            compact.contains("if!size_changed&&!origin_changed{return;}"),
            "prepaint must early-return when neither size nor origin changed: {prepaint:?}"
        );
        let defer_at = compact
            .find("window.defer(")
            .unwrap_or_else(|| panic!("prepaint must defer the view update: {prepaint:?}"));
        let deferred = &compact[defer_at..];
        let origin_at = deferred
            .find("view.terminal_pane_origin=pane_origin")
            .unwrap_or_else(|| panic!("deferred update must store the origin: {prepaint:?}"));
        let size_if_at = deferred[origin_at..]
            .find("ifview.terminal_size!=Some(size){")
            .map(|offset| origin_at + offset)
            .unwrap_or_else(|| panic!("deferred update must gate resize on size change: {prepaint:?}"));
        let origin_store = &deferred[origin_at..size_if_at];
        assert!(
            !origin_store.contains("cx.notify()"),
            "the origin store alone must not notify (repaint loop): {origin_store:?}"
        );
        assert!(
            deferred[size_if_at..].contains("cx.notify()"),
            "a grid resize must still notify: {prepaint:?}"
        );
    }

    // -----------------------------------------------------------------------------------
    // Stage B (group-by-type wiring): settings dialog switch.

    /// The component settings dialog gains a `setting-group-by-type` switch
    /// labelled "group nodes by type", checked from the view's grouping
    /// state, dispatching `toggle_group_by_type` and stopping propagation;
    /// the hide-connectors switch is retained alongside it.
    #[test]
    fn stage_b_settings_dialog_has_group_by_type_switch() {
        let panels = stage_c_production("panels.rs");
        let modal = stage_c_fn(&panels, "fn render_settings(");
        let at = modal
            .find("Switch::new(\"setting-group-by-type\")")
            .unwrap_or_else(|| panic!("group-by-type component switch in render_settings: {modal:?}"));
        let segment_end = [
            modal[at..].find("Switch::new("),
            modal[at..].find("Button::new("),
        ]
        .into_iter()
        .flatten()
        .map(|offset| at + offset)
        .filter(|&end| end > at)
        .min()
        .unwrap_or(modal.len());
        let segment = &modal[at..segment_end.max(at + 700).min(modal.len())];
        for needle in [
            ".label(\"group nodes by type\")",
            "toggle_group_by_type(",
            "stop_propagation",
        ] {
            assert!(
                segment.contains(needle),
                "the group-by-type switch must do {needle:?}: {segment:?}"
            );
        }
        assert!(
            segment.contains(".checked(") && segment.contains("group_by_type"),
            "the switch must be checked from the grouping state: {segment:?}"
        );
        assert!(
            modal.contains("Switch::new(\"setting-hide-connectors\")"),
            "the existing hide-connectors switch must be retained: {modal:?}"
        );
        assert!(
            modal.contains(".label(\"hide connectors\")"),
            "the hide-connectors label must be retained: {modal:?}"
        );
    }

    /// The dialog reads its checked state from the same view field the toggle
    /// flips (not a stale local): `render_settings` must read
    /// `view.group_by_type` when building the switch.
    #[test]
    fn stage_b_settings_dialog_reads_group_by_type_from_the_view() {
        let panels = stage_c_production("panels.rs");
        let modal = stage_c_fn(&panels, "fn render_settings(");
        assert!(
            modal.contains("group_by_type"),
            "render_settings must read the view's group_by_type state: {modal:?}"
        );
        let read_at = modal
            .find("group_by_type")
            .expect("group_by_type read in render_settings");
        let switch_at = modal
            .find("setting-group-by-type")
            .expect("group-by-type switch in render_settings");
        assert!(
            read_at < switch_at || modal[switch_at..].contains("group_by_type"),
            "the grouping state must feed the switch (read before it or checked from it): {modal:?}"
        );
    }

    /// The settings dialog exposes the group layout mode as two buttons (lanes / clusters),
    /// each selected from the view's current mode and dispatching `set_group_layout` while
    /// stopping propagation. The existing switches stay.
    #[test]
    fn settings_dialog_has_lanes_and_clusters_group_layout_buttons() {
        let panels = stage_c_production("panels.rs");
        let modal = stage_c_fn(&panels, "fn render_settings(");
        assert!(
            modal.contains("group_layout"),
            "render_settings must read the view's group_layout state: {modal:?}"
        );
        for (button_id, label) in [("group-layout-lanes", "lanes"), ("group-layout-clusters", "clusters")] {
            let needle = format!("Button::new(\"{button_id}\")");
            let at = modal
                .find(&needle)
                .unwrap_or_else(|| panic!("missing {needle} in render_settings: {modal:?}"));
            let rest = &modal[at..];
            let end = [rest.find("Button::new("), rest.find("Switch::new(")]
                .into_iter()
                .flatten()
                .map(|offset| at + offset)
                .filter(|&end| end > at)
                .min()
                .unwrap_or(modal.len());
            let segment = &modal[at..end.max(at + 500).min(modal.len())];
            for one in [
                format!(".label(\"{label}\")"),
                ".selected(".to_string(),
                "stop_propagation".to_string(),
                "set_group_layout(".to_string(),
            ] {
                assert!(
                    segment.contains(&one),
                    "the {button_id} button must contain {one:?}: {segment:?}"
                );
            }
        }
        assert!(
            modal.contains("Switch::new(\"setting-hide-connectors\")")
                && modal.contains(".label(\"hide connectors\")"),
            "the hide-connectors switch must keep working: {modal:?}"
        );
        assert!(
            modal.contains("Switch::new(\"setting-group-by-type\")")
                && modal.contains(".label(\"group nodes by type\")"),
            "the group-by-type switch must keep working: {modal:?}"
        );
    }


    // -----------------------------------------------------------------------------------
    // RED (diff rings/edges stage): extended `diff_edge_mark` semantics. These tests pin the
    // planned behaviour — Added/Changed edge marks (endpoint- and pin-driven), Removed
    // priority, and mark inheritance through a condensed (hidden) connector — against the
    // current implementation, which only ever answers `Some(Removed)` for a removed endpoint.

    /// One `NodeChange` for the connector `id` carrying exactly `pins`.
    fn red_node_change(
        id: &str,
        pins: Vec<deccy::diff::PinChange>,
    ) -> deccy::diff::NodeChange {
        deccy::diff::NodeChange {
            id: id.to_string(),
            from: "1a2b3c4d".repeat(8),
            to: "5e6f7a8b".repeat(8),
            fields: Vec::new(),
            prose: None,
            claims: Vec::new(),
            pins,
        }
    }

    /// An answered comparison with `marks` and `graph.changed` carrying `changed`
    /// (the pin facts `diff_edge_mark` must read), unlike `overlay_result` whose
    /// graph is always the empty diff.
    fn red_overlay_result(
        marks: &[(&str, crate::diff_engine::Mark)],
        changed: Vec<deccy::diff::NodeChange>,
    ) -> crate::diff_engine::DiffResult {
        let mut result = overlay_result(marks);
        result.graph.changed = changed;
        result
    }

    fn red_pin_added(end: deccy::diff::End, id: &str) -> deccy::diff::PinChange {
        deccy::diff::PinChange::Added {
            end,
            id: id.to_string(),
            at: "1a2b3c4d".repeat(8),
        }
    }

    fn red_pin_removed(end: deccy::diff::End, id: &str) -> deccy::diff::PinChange {
        deccy::diff::PinChange::Removed {
            end,
            id: id.to_string(),
            at: "1a2b3c4d".repeat(8),
        }
    }

    fn red_pin_repinned(end: deccy::diff::End, id: &str) -> deccy::diff::PinChange {
        deccy::diff::PinChange::Repinned {
            end,
            id: id.to_string(),
            from: "1a2b3c4d".repeat(8),
            to: "5e6f7a8b".repeat(8),
        }
    }

    #[gpui::test]
    fn red_diff_edge_mark_is_added_via_added_endpoint(cx: &mut gpui::TestAppContext) {
        stage5_init(cx);
        let store = TempStore::new("red-added-endpoint");
        let (a, b, c, d, e) = overlay_fixture(&store);
        let (view, mut cx) = stage5_mount!(cx, store.root.clone());

        // `a` (the premise) is Added; nothing else is marked.
        let result = overlay_result(&[(&a, crate::diff_engine::Mark::Added)]);
        view.update(cx, |view, cx| {
            view.diff = Some(overlay_state(Some(result.clone()), true));
            cx.notify();
        });
        assert_eq!(
            diff_edge_mark_of(&mut cx, &view, &a, &c),
            Some(crate::diff_engine::Mark::Added),
            "an edge whose `from` endpoint is Added must be marked Added"
        );
        assert_eq!(
            diff_edge_mark_of(&mut cx, &view, &c, &a),
            Some(crate::diff_engine::Mark::Added),
            "an edge whose `to` endpoint is Added must be marked Added"
        );
        for (from, to) in [(&c, &b), (&d, &e), (&a, &a)] {
            assert_eq!(
                diff_edge_mark_of(&mut cx, &view, from, to),
                None,
                "an edge with no Added endpoint and no added pin stays unmarked ({from} -> {to})"
            );
        }

        view.update(cx, |view, cx| {
            view.diff = Some(overlay_state(Some(result), false));
            cx.notify();
        });
        assert_eq!(
            diff_edge_mark_of(&mut cx, &view, &a, &c),
            None,
            "with the overlay off an Added endpoint marks nothing"
        );
    }

    #[gpui::test]
    fn red_diff_edge_mark_is_added_via_added_pin(cx: &mut gpui::TestAppContext) {
        stage5_init(cx);
        let store = TempStore::new("red-added-pin");
        let (a, b, c, _d, _e) = overlay_fixture(&store);
        let (view, mut cx) = stage5_mount!(cx, store.root.clone());
        // Fixture wiring: `a` is the tail pin and `b` the head pin of connector `c`,
        // so the drawn edges are a -> c (tail) and c -> b (head).

        // Head pin added: connector `c` is the changed node carrying the pin fact;
        // neither endpoint `c` nor `b` is itself Added.
        let head = red_overlay_result(
            &[(&c, crate::diff_engine::Mark::Changed)],
            vec![red_node_change(
                &c,
                vec![red_pin_added(deccy::diff::End::Head, &b)],
            )],
        );
        view.update(cx, |view, cx| {
            view.diff = Some(overlay_state(Some(head), true));
            cx.notify();
        });
        assert_eq!(
            diff_edge_mark_of(&mut cx, &view, &c, &b),
            Some(crate::diff_engine::Mark::Added),
            "a head pin added on the connector marks the connector -> target edge Added"
        );
        assert_eq!(
            diff_edge_mark_of(&mut cx, &view, &a, &c),
            None,
            "the untouched tail edge stays unmarked (a Changed connector endpoint alone marks nothing)"
        );

        // Tail pin added: the marked edge is target -> connector.
        let tail = red_overlay_result(
            &[(&c, crate::diff_engine::Mark::Changed)],
            vec![red_node_change(
                &c,
                vec![red_pin_added(deccy::diff::End::Tail, &a)],
            )],
        );
        view.update(cx, |view, cx| {
            view.diff = Some(overlay_state(Some(tail), true));
            cx.notify();
        });
        assert_eq!(
            diff_edge_mark_of(&mut cx, &view, &a, &c),
            Some(crate::diff_engine::Mark::Added),
            "a tail pin added on the connector marks the target -> connector edge Added"
        );
        assert_eq!(
            diff_edge_mark_of(&mut cx, &view, &c, &b),
            None,
            "the untouched head edge stays unmarked"
        );
    }

    #[gpui::test]
    fn red_diff_edge_mark_is_changed_via_repinned_pin_not_changed_endpoint(cx: &mut gpui::TestAppContext) {
        stage5_init(cx);
        let store = TempStore::new("red-repinned-pin");
        let (a, b, c, _d, _e) = overlay_fixture(&store);
        let (view, mut cx) = stage5_mount!(cx, store.root.clone());

        // The endpoint itself changed (title-only, say) but its pin on `c` did not:
        // the edge must stay unmarked.
        let endpoint = overlay_result(&[(&b, crate::diff_engine::Mark::Changed)]);
        view.update(cx, |view, cx| {
            view.diff = Some(overlay_state(Some(endpoint), true));
            cx.notify();
        });
        assert_eq!(
            diff_edge_mark_of(&mut cx, &view, &c, &b),
            None,
            "a Changed endpoint with an unchanged pin must NOT mark the edge Changed"
        );

        // Head pin repinned on the connector: c -> b is Changed, a -> c is not.
        let head = red_overlay_result(
            &[(&c, crate::diff_engine::Mark::Changed)],
            vec![red_node_change(
                &c,
                vec![red_pin_repinned(deccy::diff::End::Head, &b)],
            )],
        );
        view.update(cx, |view, cx| {
            view.diff = Some(overlay_state(Some(head), true));
            cx.notify();
        });
        assert_eq!(
            diff_edge_mark_of(&mut cx, &view, &c, &b),
            Some(crate::diff_engine::Mark::Changed),
            "a repinned head pin marks the connector -> target edge Changed"
        );
        assert_eq!(
            diff_edge_mark_of(&mut cx, &view, &a, &c),
            None,
            "the untouched tail edge through the same Changed connector stays unmarked"
        );

        // Tail pin repinned: a -> c is Changed, c -> b is not.
        let tail = red_overlay_result(
            &[(&c, crate::diff_engine::Mark::Changed)],
            vec![red_node_change(
                &c,
                vec![red_pin_repinned(deccy::diff::End::Tail, &a)],
            )],
        );
        view.update(cx, |view, cx| {
            view.diff = Some(overlay_state(Some(tail), true));
            cx.notify();
        });
        assert_eq!(
            diff_edge_mark_of(&mut cx, &view, &a, &c),
            Some(crate::diff_engine::Mark::Changed),
            "a repinned tail pin marks the target -> connector edge Changed"
        );
        assert_eq!(
            diff_edge_mark_of(&mut cx, &view, &c, &b),
            None,
            "the untouched head edge stays unmarked"
        );
    }

    #[gpui::test]
    fn red_diff_edge_mark_removed_outranks_added_and_changed(cx: &mut gpui::TestAppContext) {
        stage5_init(cx);
        let store = TempStore::new("red-removed-priority");
        let (a, b, c, _d, _e) = overlay_fixture(&store);
        let (view, mut cx) = stage5_mount!(cx, store.root.clone());
        let set = |cx: &mut gpui::VisualTestContext, result: crate::diff_engine::DiffResult| {
            view.update(cx, |view, cx| {
                view.diff = Some(overlay_state(Some(result), true));
                cx.notify();
            });
        };

        // Added endpoint (b) + repinned head pin on the same edge: Added wins.
        set(
            &mut cx,
            red_overlay_result(
                &[
                    (&b, crate::diff_engine::Mark::Added),
                    (&c, crate::diff_engine::Mark::Changed),
                ],
                vec![red_node_change(
                    &c,
                    vec![red_pin_repinned(deccy::diff::End::Head, &b)],
                )],
            ),
        );
        assert_eq!(
            diff_edge_mark_of(&mut cx, &view, &c, &b),
            Some(crate::diff_engine::Mark::Added),
            "Added outranks Changed when an Added endpoint meets a repinned pin"
        );

        // Removed endpoint (b) + repinned head pin: Removed wins.
        set(
            &mut cx,
            red_overlay_result(
                &[
                    (&b, crate::diff_engine::Mark::Removed),
                    (&c, crate::diff_engine::Mark::Changed),
                ],
                vec![red_node_change(
                    &c,
                    vec![red_pin_repinned(deccy::diff::End::Head, &b)],
                )],
            ),
        );
        assert_eq!(
            diff_edge_mark_of(&mut cx, &view, &c, &b),
            Some(crate::diff_engine::Mark::Removed),
            "Removed outranks Changed when a Removed endpoint meets a repinned pin"
        );

        // Removed endpoint (a) + Added endpoint (b) on one pair: Removed wins.
        set(
            &mut cx,
            overlay_result(&[
                (&a, crate::diff_engine::Mark::Removed),
                (&b, crate::diff_engine::Mark::Added),
            ]),
        );
        assert_eq!(
            diff_edge_mark_of(&mut cx, &view, &a, &b),
            Some(crate::diff_engine::Mark::Removed),
            "Removed outranks Added when the two endpoints carry those marks"
        );

        // Pin removed on the connector (no endpoint mark at all): Removed.
        set(
            &mut cx,
            red_overlay_result(
                &[(&c, crate::diff_engine::Mark::Changed)],
                vec![red_node_change(
                    &c,
                    vec![red_pin_removed(deccy::diff::End::Head, &b)],
                )],
            ),
        );
        assert_eq!(
            diff_edge_mark_of(&mut cx, &view, &c, &b),
            Some(crate::diff_engine::Mark::Removed),
            "a pin removed on the connector marks the connector -> target edge Removed"
        );
        assert_eq!(
            diff_edge_mark_of(&mut cx, &view, &a, &c),
            None,
            "the untouched tail edge stays unmarked"
        );
    }

    /// Hide connectors, mark connector `c` (or leave it unmarked when `mark` is
    /// `None`), and read back (card present?, drawn edge pairs, edge mark of the
    /// condensed premise -> conclusion arrow a -> b).
    fn red_condensed_state(
        cx: &mut gpui::VisualTestContext,
        view: &gpui::Entity<AppView>,
        a: &str,
        b: &str,
        c: &str,
        mark: Option<crate::diff_engine::Mark>,
    ) -> (bool, Vec<(String, String)>, Option<crate::diff_engine::Mark>) {
        let owned = mark.map(|mark| (c.to_string(), mark));
        let refs: Vec<(&str, crate::diff_engine::Mark)> = owned
            .iter()
            .map(|(id, mark)| (id.as_str(), *mark))
            .collect();
        let result = overlay_result(&refs);
        // Diff mode respects expansion: expand premise `a` so conclusion `b`
        // is drawn and the connector can condense instead of vanishing.
        let premise = a.to_string();
        view.update(cx, |view, cx| {
            if let Some(model) = view.model.clone() {
                assert!(
                    view.expansion.expand(&model, &premise),
                    "premise {premise} must be expandable so the condensed arrow is drawn"
                );
            }
            view.hide_connectors = true;
            view.diff = Some(overlay_state(Some(result), true));
            view.rebuild_layout();
            cx.notify();
        });
        cx.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                let layout = view.layout.clone().expect("a layout");
                (
                    layout.cards.iter().any(|card| card.id == c),
                    layout
                        .edges
                        .iter()
                        .map(|edge| (edge.from.clone(), edge.to.clone()))
                        .collect::<Vec<_>>(),
                    diff_edge_mark(view, a, b),
                )
            })
        })
    }

    #[gpui::test]
    fn red_diff_condensed_edge_inherits_removed_connector_mark(cx: &mut gpui::TestAppContext) {
        stage5_init(cx);
        let store = TempStore::new("red-condensed-removed");
        let (a, b, c, _d, _e) = overlay_fixture(&store);
        let (view, mut cx) = stage5_mount!(cx, store.root.clone());

        // Control: an unmarked hidden connector condenses to an unmarked arrow.
        let (card, condensed, mark) = red_condensed_state(&mut cx, &view, &a, &b, &c, None);
        assert!(!card, "hide connectors condenses the connector away");
        assert_eq!(condensed, vec![(a.clone(), b.clone())]);
        assert_eq!(mark, None, "an unmarked hidden connector marks nothing");

        // New behaviour: the condensed edge inherits the hidden connector's mark.
        // (Supersedes the `edge_mark == None` assertion in
        // `a_removed_connector_under_hide_connectors_...`: that test's card-absence
        // and select-refusal assertions stand, its None assertion must change.)
        let (card, condensed, mark) = red_condensed_state(
            &mut cx,
            &view,
            &a,
            &b,
            &c,
            Some(crate::diff_engine::Mark::Removed),
        );
        assert!(!card, "a removed connector is still condensed away");
        assert_eq!(
            condensed,
            vec![(a.clone(), b.clone())],
            "the two hops collapse into one premise -> conclusion arrow"
        );
        assert_eq!(
            mark,
            Some(crate::diff_engine::Mark::Removed),
            "the condensed edge must inherit the hidden Removed connector's mark"
        );
    }

    #[gpui::test]
    fn red_diff_condensed_edge_inherits_added_connector_mark(cx: &mut gpui::TestAppContext) {
        stage5_init(cx);
        let store = TempStore::new("red-condensed-added");
        let (a, b, c, _d, _e) = overlay_fixture(&store);
        let (view, mut cx) = stage5_mount!(cx, store.root.clone());

        let (card, condensed, mark) = red_condensed_state(
            &mut cx,
            &view,
            &a,
            &b,
            &c,
            Some(crate::diff_engine::Mark::Added),
        );
        assert!(!card, "an added connector is condensed away under hide connectors");
        assert_eq!(condensed, vec![(a.clone(), b.clone())]);
        assert_eq!(
            mark,
            Some(crate::diff_engine::Mark::Added),
            "the condensed edge must inherit the hidden Added connector's mark"
        );
    }

    #[gpui::test]
    fn judge_diff_condensed_removed_hidden_outranks_added_endpoint(cx: &mut gpui::TestAppContext) {
        stage5_init(cx);
        let store = TempStore::new("judge-condensed-priority");
        let (a, b, c, _d, _e) = overlay_fixture(&store);
        let (view, mut cx) = stage5_mount!(cx, store.root.clone());

        // Premise `a` is Added (a direct Added endpoint mark on the condensed
        // a -> b arrow) while the hidden connector `c` on its path is Removed.
        // Plan priority Removed > Added must still win through condensation.
        let result = overlay_result(&[
            (&a, crate::diff_engine::Mark::Added),
            (&c, crate::diff_engine::Mark::Removed),
        ]);
        view.update(cx, |view, cx| {
            view.hide_connectors = true;
            view.diff = Some(overlay_state(Some(result), true));
            view.rebuild_layout();
            cx.notify();
        });
        assert_eq!(
            diff_edge_mark_of(&mut cx, &view, &a, &b),
            Some(crate::diff_engine::Mark::Removed),
            "a hidden Removed connector on the condensed path outranks an Added endpoint"
        );
    }

    /// JUDGE2 (second iteration): the condensed walk must match layout's own
    /// condensation (`condensed_plans`): a shared multi-hop connector chain
    /// fans in and out to every premise x conclusion pair, hidden marks
    /// inherit at the usual priority on each such pair, and no mark leaks
    /// to a pair that is not actually joined through the hidden connectors
    /// (reverse direction, premise-to-premise, or a leaf-to-leaf pair).
    #[gpui::test]
    fn judge2_condensed_multi_hop_fan_in_out_inherits_and_does_not_leak(
        cx: &mut gpui::TestAppContext,
    ) {
        stage5_init(cx);
        let store = TempStore::new("judge2-condensed-fan");
        let (a, b, d, e) = (id('k'), id('l'), id('n'), id('p'));
        let (c1, c2) = (id('m'), id('q'));
        store.write_node(&a, &overlay_decision(&a, "Premise one"));
        store.write_node(&b, &overlay_decision(&b, "Conclusion one"));
        store.write_node(&d, &overlay_decision(&d, "Premise two"));
        store.write_node(&e, &overlay_decision(&e, "Conclusion two"));
        store.write_node(&c1, &overlay_connector(&c1, "Chain one", &[&c2], &[&a, &d]));
        store.write_node(&c2, &overlay_connector(&c2, "Chain two", &[&b, &e], &[&c1]));
        let (view, mut cx) = stage5_mount!(cx, store.root.clone());

        // c1 Added, c2 Removed: every condensed pair through both hidden
        // connectors must inherit Removed (Removed > Added, multi-hop).
        let result = overlay_result(&[
            (&c1, crate::diff_engine::Mark::Added),
            (&c2, crate::diff_engine::Mark::Removed),
        ]);
        // Diff mode respects expansion: expand both premises so every
        // conclusion is drawn and the chain condenses by fan-in x fan-out.
        let premises = (a.clone(), d.clone());
        view.update(cx, |view, cx| {
            if let Some(model) = view.model.clone() {
                for premise in [&premises.0, &premises.1] {
                    assert!(
                        view.expansion.expand(&model, premise),
                        "premise {premise} must be expandable so its conclusions are drawn"
                    );
                }
            }
            view.hide_connectors = true;
            view.diff = Some(overlay_state(Some(result), true));
            view.rebuild_layout();
            cx.notify();
        });
        let mut pairs = cx.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                let layout = view.layout.clone().expect("a layout");
                assert!(
                    layout.cards.iter().all(|card| card.id != c1 && card.id != c2),
                    "both chain connectors are condensed away"
                );
                layout
                    .edges
                    .iter()
                    .map(|edge| (edge.from.clone(), edge.to.clone()))
                    .collect::<Vec<_>>()
            })
        });
        pairs.sort();
        let mut expected = vec![
            (a.clone(), b.clone()),
            (a.clone(), e.clone()),
            (d.clone(), b.clone()),
            (d.clone(), e.clone()),
        ];
        expected.sort();
        assert_eq!(
            pairs, expected,
            "layout condenses the chain by fan-in x fan-out (premises x conclusions)"
        );
        for (from, to) in &expected {
            assert_eq!(
                diff_edge_mark_of(&mut cx, &view, from, to),
                Some(crate::diff_engine::Mark::Removed),
                "condensed {from} -> {to} inherits the hidden Removed connector over the hidden Added one"
            );
        }
        // No leak to pairs the hidden chain does not actually join.
        for (from, to) in [(&a, &d), (&b, &a), (&e, &b), (&b, &e)] {
            assert_eq!(
                diff_edge_mark_of(&mut cx, &view, from, to),
                None,
                "no path {from} -> {to} through the hidden connectors, so no inherited mark"
            );
        }
    }

    /// JUDGE2 (second iteration): the plan's Changed rule is repinned-pin
    /// ONLY — a merely Changed endpoint marks no edge. The same must hold
    /// for a merely Changed *hidden* connector: inheritance through
    /// condensation may carry Removed/Added connector marks and repinned
    /// pins on the hops, but a Changed connector mark with no repinned pin
    /// on the path must not amber the condensed edge.
    #[gpui::test]
    fn judge2_condensed_changed_connector_without_repinned_pin_marks_nothing(
        cx: &mut gpui::TestAppContext,
    ) {
        stage5_init(cx);
        let store = TempStore::new("judge2-condensed-changed");
        let (a, b, c, _d, _e) = overlay_fixture(&store);
        let (view, mut cx) = stage5_mount!(cx, store.root.clone());

        // Control: a repinned head pin on the hidden connector's hop to `b`
        // DOES mark the condensed a -> b edge Changed.
        let repinned = red_overlay_result(
            &[(&c, crate::diff_engine::Mark::Changed)],
            vec![red_node_change(&c, vec![red_pin_repinned(deccy::diff::End::Head, &b)])],
        );
        view.update(cx, |view, cx| {
            view.hide_connectors = true;
            view.diff = Some(overlay_state(Some(repinned), true));
            view.rebuild_layout();
            cx.notify();
        });
        assert_eq!(
            diff_edge_mark_of(&mut cx, &view, &a, &b),
            Some(crate::diff_engine::Mark::Changed),
            "control: a repinned pin on a hop of the condensed path marks it Changed"
        );

        // The connector is still merely Changed, but no pin was repinned:
        // exactly like a Changed visible endpoint, it must mark nothing.
        let changed_only = red_overlay_result(
            &[(&c, crate::diff_engine::Mark::Changed)],
            Vec::new(),
        );
        view.update(cx, |view, cx| {
            view.diff = Some(overlay_state(Some(changed_only), true));
            cx.notify();
        });
        assert_eq!(
            diff_edge_mark_of(&mut cx, &view, &a, &b),
            None,
            "a merely Changed hidden connector (no repinned pin) must not mark the condensed edge"
        );
    }

    /// JUDGE3 probe: removing the Changed-intermediate leak must not lose a
    /// tail repin on the first hop of a condensed path. The repinned pin
    /// lives on the hidden connector `c` (Tail -> `a`), so the hop is
    /// `a -> c`; only the per-hop pin scan can carry Changed to `a -> b`.
    #[gpui::test]
    fn judge_condensed_tail_repinned_hop_marks_changed(cx: &mut gpui::TestAppContext) {
        stage5_init(cx);
        let store = TempStore::new("judge3-condensed-tail-repin");
        let (a, b, c, _d, _e) = overlay_fixture(&store);
        let (view, mut cx) = stage5_mount!(cx, store.root.clone());

        let repinned = red_overlay_result(
            &[(&c, crate::diff_engine::Mark::Changed)],
            vec![red_node_change(
                &c,
                vec![red_pin_repinned(deccy::diff::End::Tail, &a)],
            )],
        );
        view.update(cx, |view, cx| {
            view.hide_connectors = true;
            view.diff = Some(overlay_state(Some(repinned), true));
            view.rebuild_layout();
            cx.notify();
        });
        assert_eq!(
            diff_edge_mark_of(&mut cx, &view, &a, &b),
            Some(crate::diff_engine::Mark::Changed),
            "a repinned tail pin on the a -> c hop marks the condensed edge Changed"
        );
        assert_eq!(
            diff_edge_mark_of(&mut cx, &view, &b, &a),
            None,
            "the tail repin must not leak to the reverse pair"
        );
    }

    /// JUDGE3 probe (fan): a merely Changed hidden chain marks nothing, an
    /// Added premise endpoint marks its own condensed pairs Added, and a
    /// repinned tail pin on the shared first connector marks the other
    /// premise's condensed pairs Changed (Added still outranks Changed).
    #[gpui::test]
    fn judge_condensed_fan_changed_intermediate_added_endpoint_and_tail_repin(
        cx: &mut gpui::TestAppContext,
    ) {
        stage5_init(cx);
        let store = TempStore::new("judge3-condensed-fan-changed");
        let (a, b, d, e) = (id('k'), id('l'), id('n'), id('p'));
        let (c1, c2) = (id('m'), id('q'));
        store.write_node(&a, &overlay_decision(&a, "Premise one"));
        store.write_node(&b, &overlay_decision(&b, "Conclusion one"));
        store.write_node(&d, &overlay_decision(&d, "Premise two"));
        store.write_node(&e, &overlay_decision(&e, "Conclusion two"));
        store.write_node(&c1, &overlay_connector(&c1, "Chain one", &[&c2], &[&a, &d]));
        store.write_node(&c2, &overlay_connector(&c2, "Chain two", &[&b, &e], &[&c1]));
        let (view, mut cx) = stage5_mount!(cx, store.root.clone());

        // Phase 1: both hidden connectors merely Changed, premise `a` Added.
        let changed_only = red_overlay_result(
            &[
                (&a, crate::diff_engine::Mark::Added),
                (&c1, crate::diff_engine::Mark::Changed),
                (&c2, crate::diff_engine::Mark::Changed),
            ],
            Vec::new(),
        );
        view.update(cx, |view, cx| {
            view.hide_connectors = true;
            view.diff = Some(overlay_state(Some(changed_only), true));
            view.rebuild_layout();
            cx.notify();
        });
        for to in [&b, &e] {
            assert_eq!(
                diff_edge_mark_of(&mut cx, &view, &a, to),
                Some(crate::diff_engine::Mark::Added),
                "Added endpoint outranks merely Changed intermediates: a -> {to} is Added, not Changed"
            );
            assert_eq!(
                diff_edge_mark_of(&mut cx, &view, &d, to),
                None,
                "merely Changed intermediates mark nothing for the unmarked premise: d -> {to}"
            );
        }
        // Direction note: an Added endpoint marks an edge in either direction
        // (direct endpoint logic, pinned by red_diff_edge_mark_is_added_via_added_endpoint),
        // so b -> a is legitimately Added via endpoint `a`. The walk itself
        // must not leak: b -> d joins two unmarked endpoints with no path.
        assert_eq!(
            diff_edge_mark_of(&mut cx, &view, &b, &a),
            Some(crate::diff_engine::Mark::Added),
            "an Added endpoint marks the pair in either direction"
        );
        assert_eq!(
            diff_edge_mark_of(&mut cx, &view, &b, &d),
            None,
            "no path b -> d through the hidden connectors, so no inherited mark"
        );

        // Phase 2: repin the tail pin of `d` on the shared connector `c1`.
        // The d -> c1 hop now carries Changed through every condensed pair
        // out of `d`; pairs out of Added `a` stay Added.
        let repinned = red_overlay_result(
            &[
                (&a, crate::diff_engine::Mark::Added),
                (&c1, crate::diff_engine::Mark::Changed),
                (&c2, crate::diff_engine::Mark::Changed),
            ],
            vec![red_node_change(
                &c1,
                vec![red_pin_repinned(deccy::diff::End::Tail, &d)],
            )],
        );
        view.update(cx, |view, cx| {
            view.diff = Some(overlay_state(Some(repinned), true));
            cx.notify();
        });
        for to in [&b, &e] {
            assert_eq!(
                diff_edge_mark_of(&mut cx, &view, &d, to),
                Some(crate::diff_engine::Mark::Changed),
                "repinned tail hop d -> c1 marks the condensed d -> {to} Changed"
            );
            assert_eq!(
                diff_edge_mark_of(&mut cx, &view, &a, to),
                Some(crate::diff_engine::Mark::Added),
                "Added endpoint still outranks the repinned hop: a -> {to} stays Added"
            );
        }
    }

    /// Stage B1: each selected node contributes its visible neighbourhood to the
    /// bright set, so an extra selected node's neighbours stay bright while a lone
    /// primary keeps the existing single-selection dimming exactly.
    #[gpui::test]
    fn stage_b1_dimming_uses_the_union_of_all_selected_neighbourhoods(
        cx: &mut gpui::TestAppContext,
    ) {
        stage5_init(cx);
        let store = TempStore::new("stage-b1-selected-dim-union");
        let (a, b, c, d, e) = overlay_fixture(&store);
        let (view, mut cx) = stage5_mount!(cx, store.root.clone());
        // Collapsed by default b (a's conclusion) is hidden; dimming needs the full graph.
        view.update(cx, |view, cx| view.expand_all(cx));
        let model = cx.update(|_, app| {
            view.read_with(app, |view: &AppView, _| {
                view.model.clone().expect("fixture loads")
            })
        });
        let level = |cx: &mut gpui::VisualTestContext, id: &str| {
            cx.update(|_, app| {
                view.read_with(app, |view: &AppView, _| dim_level(view, &model, id))
            })
        };
        let dimmed = |cx: &mut gpui::VisualTestContext, id: &str| {
            cx.update(|_, app| {
                view.read_with(app, |view: &AppView, _| node_dimmed(view, &model, id))
            })
        };
        let strong = |cx: &mut gpui::VisualTestContext, id: &str| {
            let value = level(cx, id);
            value != DimLevel::Bright && value != DimLevel::Dim
        };

        // A single primary (a) keeps today's behavior: a and its direct connector
        // neighbour c stay Bright; b, d and e are outside its neighbourhood.
        view.update(cx, |view, cx| view.select(a.clone(), cx));
        assert_eq!(level(&mut cx, &a), DimLevel::Bright, "primary a is bright");
        assert_eq!(level(&mut cx, &c), DimLevel::Bright, "neighbour connector c is bright");
        for id in [&b, &d, &e] {
            assert!(strong(&mut cx, id), "outside a's lone neighbourhood ({id})");
            assert!(dimmed(&mut cx, id), "node_dimmed mirrors the strong level ({id})");
        }

        // Platform-modifier click adds b: primary b with extra a. The union of both
        // visible neighbourhoods is {a, b, c}; b is no longer dimmed even though it
        // is outside primary a's own neighbourhood.
        view.update(cx, |view, cx| view.select_toggle(b.clone(), cx));
        view.read_with(cx, |view: &AppView, _| {
            assert_eq!(view.selected.as_deref(), Some(b.as_str()));
            assert_eq!(view.selected_ids(), vec![a.clone(), b.clone()]);
        });
        for id in [&a, &b, &c] {
            assert_eq!(
                level(&mut cx, id),
                DimLevel::Bright,
                "union of selected neighbourhoods keeps {id} bright"
            );
            assert!(!dimmed(&mut cx, id), "{id} must not be dimmed in the union");
        }
        for id in [&d, &e] {
            assert!(strong(&mut cx, id), "outside the union ({id})");
            assert!(dimmed(&mut cx, id), "node_dimmed mirrors the strong level ({id})");
        }

        // Dropping the extra shrinks the union back to the primary's own
        // neighbourhood: a is outside b's neighbourhood again.
        view.update(cx, |view, cx| view.select_toggle(a.clone(), cx));
        view.read_with(cx, |view: &AppView, _| {
            assert_eq!(view.selected.as_deref(), Some(b.as_str()));
            assert_eq!(view.selected_ids(), vec![b.clone()]);
        });
        assert_eq!(level(&mut cx, &b), DimLevel::Bright, "primary b stays bright");
        assert_eq!(level(&mut cx, &c), DimLevel::Bright, "b's neighbour c stays bright");
        assert!(strong(&mut cx, &a), "a is outside lone primary b's neighbourhood");
        assert!(strong(&mut cx, &d) && strong(&mut cx, &e));

        // Overlay priority stays intact over the union: marked d stays Bright even
        // outside, unmarked e outside stays strongest, and union members stay Bright.
        view.update(cx, |view, cx| view.select_toggle(a.clone(), cx));
        let result = overlay_result(&[(&d, crate::diff_engine::Mark::Added)]);
        view.update(cx, |view, cx| {
            view.diff = Some(overlay_state(Some(result), true));
            cx.notify();
        });
        assert_eq!(level(&mut cx, &a), DimLevel::Bright, "union member a");
        assert_eq!(level(&mut cx, &b), DimLevel::Bright, "primary b");
        assert_eq!(level(&mut cx, &c), DimLevel::Bright, "union member c");
        assert_eq!(level(&mut cx, &d), DimLevel::Bright, "marked outside stays bright");
        assert!(strong(&mut cx, &e), "unmarked outside stays strongest under overlay");
        assert_ne!(level(&mut cx, &e), DimLevel::Bright);
    }
}
