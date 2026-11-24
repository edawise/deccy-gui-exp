//! Step-4 panels: pure search/filter/finding helpers plus toolbar and rail rendering.
//!
//! The helpers at the top are headless (no gpui types) and gated by the tests below; the
//! rendering section at the bottom consumes them to draw the chrome.

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;
use std::time::Duration;

use gpui::prelude::*;
use gpui::{
    div, font, px, rgb, relative, AnyElement, Context, CursorStyle, Hsla, MouseButton,
    MouseDownEvent, Rgba, ScrollDelta, ScrollWheelEvent, StyledText, TextRun, Window,
};

use crate::graph_pane::neighbours;
use crate::model::{Level, Model};
use crate::settings;
use crate::terminal::{self, Session};

#[cfg(test)]
use crate::model::Finding;
use crate::theme;
use crate::view::AppView;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum DrawerTab {
    #[default]
    Terminal,
    Outputs,
}

const DRAWER_TABS: [DrawerTab; 2] = [DrawerTab::Terminal, DrawerTab::Outputs];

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
    /// Append; no-op when not active.
    pub fn push(&mut self, ch: char) {
        if self.active {
            self.query.push(ch);
        }
    }

    /// Remove the last char; no-op on empty.
    pub fn backspace(&mut self) {
        if self.active {
            self.query.pop();
        }
    }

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

/// True when a real node should drop to 0.55: search miss, filter miss, or outside the
/// selected node's visible neighbourhood.
pub(crate) fn node_dimmed(view: &AppView, model: &Model, id: &str) -> bool {
    let search_miss = !view.search.is_empty()
        && !search_matches(model, &view.search.query).contains(id);
    let filter_miss = view.filters.any_active() && !view.filters.matches(model, id);
    let neighbour_miss = match view.selected.as_deref() {
        Some(selected) => !visible_neighbours(model, selected, view.hide_connectors).contains(id),
        None => false,
    };
    search_miss || filter_miss || neighbour_miss
}

/// Real (non-ghost) search hits get the accent ring; selection rings are applied by the pane.
pub(crate) fn search_ring(view: &AppView, model: &Model, id: &str) -> bool {
    !view.search.is_empty() && search_matches(model, &view.search.query).contains(id)
}

/// Ghosts have no searchable or filterable fields, so any active query/filter dims them.
pub(crate) fn ghost_dimmed(view: &AppView) -> bool {
    !view.search.is_empty() || view.filters.any_active()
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

/// Shared affordance for clickable chrome: a pointing cursor and a panel hover fill.
pub(crate)
trait HoverChrome: Styled + InteractiveElement {
    fn hover_chrome(self) -> Self {
        self.cursor(CursorStyle::PointingHand)
            .hover(|style| style.bg(*theme::EDGE))
    }
}

impl<T: Styled + InteractiveElement> HoverChrome for T {}

fn badge(text: impl Into<gpui::SharedString>, color: gpui::Rgba) -> AnyElement {
    let mut background = color;
    background.a = 0.18;
    div()
        .px_1()
        .rounded(px(3.))
        .bg(background)
        .text_color(color)
        .text_size(px(theme::TEXT_MONO))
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
    let search_text = if view.search.active {
        div()
            .text_size(px(theme::TEXT_SMALL))
            .text_color(*theme::TEXT)
            .child(format!("{}▏", view.search.query))
    } else if view.search.is_empty() {
        div()
            .text_size(px(theme::TEXT_SMALL))
            .text_color(*theme::MUTED)
            .child("search…")
    } else {
        div()
            .text_size(px(theme::TEXT_SMALL))
            .text_color(*theme::TEXT)
            .child(view.search.query.clone())
    };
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
        .child(search_text);

    let active = view.filters.active_count();
    let filters_button = div()
        .id("filters-menu")
        .hover_chrome()
        .flex()
        .items_center()
        .gap_1()
        .px_2()
        .py_1()
        .rounded(px(4.))
        .border_1()
        .border_color(if active > 0 {
            *theme::ACCENT
        } else {
            *theme::BORDER
        })
        .bg(if view.filters_open {
            *theme::PANEL
        } else {
            *theme::BACKGROUND
        })
        .text_size(px(theme::TEXT_SMALL))
        .text_color(if active > 0 {
            *theme::ACCENT
        } else {
            *theme::TEXT
        })
        .child(if active > 0 {
            format!("filters {active}")
        } else {
            "filters".to_string()
        })
        .child("▾")
        .on_mouse_down(MouseButton::Left, cx.listener(|view, _, _, cx| {
            view.filters_open = !view.filters_open;
            view.search.active = false;
            view.terminal_focused = false;
            cx.stop_propagation();
            cx.notify();
        }));

    let mut actions = div()
        .flex()
        .items_center()
        .gap_3()
        .child(field)
        .child(filters_button)
        .child(
            div()
                .id("settings-button")
                .hover_chrome()
                .flex()
                .items_center()
                .px_2()
                .py_1()
                .rounded(px(4.))
                .border_1()
                .border_color(*theme::BORDER)
                .bg(if view.settings_open {
                    *theme::PANEL
                } else {
                    *theme::BACKGROUND
                })
                .text_size(px(theme::TEXT_SMALL))
                .text_color(*theme::TEXT)
                .child("settings")
                .on_mouse_down(MouseButton::Left, cx.listener(|view, _, _, cx| {
                    view.filters_open = false;
                    view.search.active = false;
                    view.terminal_focused = false;
                    view.settings_open = !view.settings_open;
                    cx.stop_propagation();
                    cx.notify();
                })),
        )
        .child(
            div()
                .id("reload")
                .hover_chrome()
                .px_2()
                .py_1()
                .rounded(px(4.))
                .border_1()
                .border_color(*theme::BORDER)
                .text_size(px(theme::TEXT_SMALL))
                .text_color(*theme::TEXT)
                .child("reload")
                .on_mouse_down(MouseButton::Left, cx.listener(|view, _, _, cx| {
                    view.reload(cx);
                })),
        );
    if !view.positions.is_empty() {
        actions = actions.child(
            div()
                .id("reset-layout")
                .hover_chrome()
                .px_2()
                .py_1()
                .rounded(px(4.))
                .border_1()
                .border_color(*theme::BORDER)
                .text_size(px(theme::TEXT_SMALL))
                .text_color(*theme::MUTED)
                .child("reset layout")
                .on_mouse_down(MouseButton::Left, cx.listener(|view, _, _, cx| {
                    view.reset_positions(cx);
                })),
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
                        .child("deccy-gui"),
                )
                .child(
                    div()
                        .font_family("Menlo")
                        .text_size(px(theme::TEXT_SMALL))
                        .text_color(*theme::MUTED)
                        .child(view.store_label()),
                ),
        )
        .child(actions)
        .into_any_element()
}

/// Root-level popover holding the independent filter toggles.
pub(crate) fn render_filters_menu(
    view: &mut AppView,
    cx: &mut Context<AppView>,
) -> AnyElement {
    let mut menu = div()
        .id("filters-popover")
        .absolute()
        .top(px(theme::TOOLBAR_H + 4.))
        .right(px(16.))
        .w(px(180.))
        .bg(*theme::PANEL)
        .border_1()
        .border_color(*theme::BORDER)
        .rounded(px(6.))
        .p(px(8.))
        .flex()
        .flex_col()
        .gap(px(4.))
        .on_mouse_down(MouseButton::Left, cx.listener(|view, _, _, cx| {
            view.terminal_focused = false;
            cx.stop_propagation();
        }));
    for (id, label, key) in [
        ("filter-stale", "stale", FilterKey::Stale),
        ("filter-drift", "drift", FilterKey::Drift),
        ("filter-problems", "problems", FilterKey::Problems),
    ] {
        let active = key.get(&view.filters);
        menu = menu.child(
            div()
                .id(id)
                .flex()
                .items_center()
                .gap(px(6.))
                .px_2()
                .py_1()
                .rounded(px(4.))
                .text_size(px(theme::TEXT_SMALL))
                .text_color(if active { *theme::ACCENT } else { *theme::TEXT })
                .hover_chrome()
                .child(
                    div()
                        .w(px(10.))
                        .flex_none()
                        .child(if active { "✓" } else { "" }),
                )
                .child(label)
                .on_mouse_down(MouseButton::Left, cx.listener(move |view, _, _, cx| {
                    FilterKey::toggle(key, &mut view.filters);
                    view.search.active = false;
                    view.terminal_focused = false;
                    cx.stop_propagation();
                    cx.notify();
                })),
        );
    }
    menu.into_any_element()
}

/// Session-only settings overlay. The backdrop owns dismissal; the panel and its rows stop
/// their presses so interacting with them never closes the modal.
pub(crate) fn render_settings(
    view: &mut AppView,
    cx: &mut Context<AppView>,
) -> AnyElement {
    div()
        .id("settings-backdrop")
        .absolute()
        .inset_0()
        .flex()
        .items_center()
        .justify_center()
        .bg(Rgba { a: 0.6, ..*theme::BACKGROUND })
        .on_mouse_down(MouseButton::Left, cx.listener(|view, _, _, cx| {
            view.settings_open = false;
            view.terminal_focused = false;
            cx.stop_propagation();
            cx.notify();
        }))
        .child(
            div()
                .id("settings-panel")
                .w(px(320.))
                .bg(*theme::PANEL)
                .border_1()
                .border_color(*theme::BORDER)
                .rounded(px(6.))
                .p_4()
                .flex()
                .flex_col()
                .gap_3()
                .on_mouse_down(MouseButton::Left, cx.listener(|view, _, _, cx| {
                    view.terminal_focused = false;
                    cx.stop_propagation();
                }))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .text_size(px(theme::TEXT_LARGE))
                        .text_color(*theme::TEXT)
                        .child("settings")
                        .child(
                            div()
                                .id("settings-close")
                                .hover_chrome()
                                .text_size(px(theme::TEXT_LARGE))
                                .text_color(*theme::MUTED)
                                .child("×")
                                .on_mouse_down(MouseButton::Left, cx.listener(|view, _, _, cx| {
                                    view.settings_open = false;
                                    view.terminal_focused = false;
                                    cx.stop_propagation();
                                    cx.notify();
                                })),
                        ),
                )
                .child(
                    div()
                        .id("setting-hide-connectors")
                        .flex()
                        .items_center()
                        .gap_2()
                        .px_2()
                        .py_1()
                        .rounded(px(4.))
                        .text_size(px(theme::TEXT_SMALL))
                        .text_color(*theme::TEXT)
                        .hover_chrome()
                        .child(if view.hide_connectors { "☑" } else { "☐" })
                        .child("hide connectors")
                        .on_mouse_down(MouseButton::Left, cx.listener(|view, _, _, cx| {
                            view.terminal_focused = false;
                            view.toggle_hide_connectors(cx);
                            cx.stop_propagation();
                        })),
                )
                .child(
                    div()
                        .id("open-settings-file")
                        .hover_chrome()
                        .text_size(px(theme::TEXT_SMALL))
                        .text_color(*theme::MUTED)
                        .child("open settings.json")
                        .on_mouse_down(MouseButton::Left, cx.listener(|view, _, window, cx| {
                            let path = settings::path(&view.root);
                            if !path.exists() {
                                if let Some(parent) = path.parent() {
                                    let _ = fs::create_dir_all(parent);
                                }
                                if let Err(error) = fs::write(&path, settings::render(&view.settings)) {
                                    view.notice = Some(format!(
                                        "could not create {}: {error}",
                                        path.display()
                                    ));
                                }
                            }
                            view.settings_open = false;
                            view.terminal_focused = false;
                            view.open_editor(path, window, cx);
                            cx.stop_propagation();
                        })),
                ),
        )
        .into_any_element()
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

fn render_details(view: &AppView, cx: &Context<AppView>) -> AnyElement {
    let mut body = div()
        .id("details-scroll")
        .flex_1()
        .min_h(px(0.))
        .overflow_y_scroll()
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

    // Build the action row before the no-selection return: `available_actions(model, None)`
    // supplies the global validate buttons and `repin all (n)` when connectors are stale.
    let actions = crate::actions::available_actions(model, view.selected.as_deref());
    let actions_enabled = view.deccy_bin.is_some() && view.action_task.is_none();
    let mut action_buttons = div().flex().flex_col().gap_2().pb_1();
    for (index, action) in actions.iter().enumerate() {
        let mut button = div()
            .id(("action", index))
            .hover_chrome()
            .px_2()
            .py_1()
            .rounded(px(4.))
            .border_1()
            .border_color(*theme::BORDER)
            .text_size(px(theme::TEXT_SMALL))
            .text_color(if actions_enabled {
                *theme::ACCENT
            } else {
                *theme::MUTED
            })
            .child(action.label());
        if actions_enabled {
            let click_action = action.clone();
            button = button.on_mouse_down(
                MouseButton::Left,
                cx.listener(move |view, _, _, cx| {
                    view.start_actions(vec![click_action.clone()], cx);
                }),
            );
        }
        action_buttons = action_buttons.child(button);
    }
    if view.deccy_bin.is_none() {
        action_buttons = action_buttons.child(
            div()
                .text_size(px(theme::TEXT_SMALL))
                .text_color(*theme::MUTED)
                .child("deccy binary not found; set DECCY_BIN"),
        );
    }
    let action_buttons = action_buttons.into_any_element();

    let Some(id) = view.selected.as_deref() else {
        return body
            .child(section("Actions"))
            .child(action_buttons)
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
                .text_color(*theme::ACCENT)
                .child(node.title.clone()),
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
                    div()
                        .id("copy-id")
                        .hover_chrome()
                        .px_2()
                        .py_1()
                        .rounded(px(4.))
                        .border_1()
                        .border_color(*theme::BORDER)
                        .text_size(px(theme::TEXT_SMALL))
                        .text_color(*theme::TEXT)
                        .child("copy id")
                        .on_mouse_down(MouseButton::Left, cx.listener(move |view, _, _, cx| {
                            view.copy_id(&copy_target, cx);
                        })),
                ),
        );

    // With a selection, reuse the same row so actions are rendered exactly once.
    body = body.child(section("Actions")).child(action_buttons);

    body = body.child(section(&format!("Claims {}", node.claims.len())));
    for claim in &node.claims {
        let claim_path = view.root.join(&claim.path);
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
                    view.open_editor(claim_path.clone(), window, cx);
                }))
                .child(claim.path.clone()),
        );
        if claim.drift.is_some() || claim.missing.is_some() {
            let mut meta = div()
                .flex()
                .items_center()
                .gap_2()
                .font_family("Menlo")
                .text_size(px(theme::TEXT_MONO))
                .text_color(*theme::MUTED);
            if claim.drift.is_some() {
                meta = meta.child(badge("drift", *theme::WARN));
            }
            if claim.missing.is_some() {
                meta = meta.child(badge("missing", *theme::DANGER));
            }
            body = body.child(row.child(meta));
        } else {
            body = body.child(row);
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
    body = body.child(
        div()
            .w_full()
            .flex()
            .justify_end()
            .pt_2()
            .child(
                div()
                    .text_size(px(theme::TEXT_SMALL))
                    .text_color(*theme::MUTED)
                    .child(format!("{} · {}", kind_label(node.kind), node.kind_type)),
            ),
    );
    body.into_any_element()
}

fn render_prose(view: &AppView, cx: &Context<AppView>) -> AnyElement {
    let mut body = div()
        .id("prose-scroll")
        .flex_1()
        .min_h(px(0.))
        .overflow_y_scroll()
        .flex()
        .flex_col()
        .gap_2()
        .pt_2();
    if view.selected.is_none() {
        return body
            .child(
                div()
                    .text_size(px(theme::TEXT_SMALL))
                    .text_color(*theme::MUTED)
                    .child("select a node"),
            )
            .into_any_element();
    }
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
                .id("edit-rationale")
                .child(
                    div()
                        .hover_chrome()
                        .px_2()
                        .py_1()
                        .rounded(px(4.))
                        .border_1()
                        .border_color(*theme::BORDER)
                        .text_size(px(theme::TEXT_SMALL))
                        .text_color(*theme::TEXT)
                        .child("edit")
                        .on_mouse_down(MouseButton::Left, cx.listener(move |view, _, window, cx| {
                            view.open_editor(edit_path.clone(), window, cx);
                        })),
                ),
        );
    }
    if let Some(error) = &view.prose_error {
        body = body.child(
            div()
                .font_family("Menlo")
                .text_size(px(theme::TEXT_BASE))
                .text_color(*theme::DANGER)
                .whitespace_normal()
                .child(error.clone()),
        );
    } else if let Some(text) = &view.prose {
        body = body.child(
            div()
                .font_family("Menlo")
                .text_size(px(theme::TEXT_BASE))
                .text_color(*theme::TEXT)
                .whitespace_normal()
                .child(text.clone()),
        );
    } else {
        body = body.child(
            div()
                .text_size(px(theme::TEXT_SMALL))
                .text_color(*theme::MUTED)
                .child("no rationale"),
        );
    }
    body.into_any_element()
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
            Some(bg.unwrap_or([0xdc, 0xe4, 0xee])),
            Some(fg.unwrap_or([0x11, 0x15, 0x1b])),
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
    window: &mut Window,
    cx: &mut Context<AppView>,
) -> AnyElement {
    let resize = div()
        .id("drawer-resize")
        .h(px(4.))
        .w_full()
        .flex_none()
        .cursor(CursorStyle::ResizeRow)
        .hover(|style| style.bg(*theme::ACCENT))
        .on_mouse_down(MouseButton::Left, cx.listener(|view, event: &MouseDownEvent, _, cx| {
            view.terminal_focused = false;
            view.card_drag = None;
            view.rail_drag = None;
            view.drawer_drag = Some((f32::from(event.position.y), view.drawer_h));
            cx.stop_propagation();
            cx.notify();
        }));

    let mut tabs = div().flex().flex_none().items_center().gap_3().px_3().pb_1();
    for (id, label, tab) in [
        ("drawer-tab-terminal", "Terminal", DRAWER_TABS[0]),
        ("drawer-tab-outputs", "Outputs", DRAWER_TABS[1]),
    ] {
        let active = view.drawer_tab == tab;
        tabs = tabs.child(
            div()
                .id(id)
                .hover_chrome()
                .px_2()
                .py_1()
                .border_b_2()
                .border_color(if active { *theme::ACCENT } else { *theme::BORDER })
                .text_size(px(theme::TEXT_SMALL))
                .text_color(if active { *theme::ACCENT } else { *theme::MUTED })
                .child(label)
                .on_mouse_down(MouseButton::Left, cx.listener(move |view, _, window, cx| {
                    view.drawer_tab = tab;
                    view.terminal_focused = false;
                    if tab != DrawerTab::Terminal {
                        view.focus_keys(window, cx);
                    }
                    cx.notify();
                })),
        );
    }
    tabs = tabs.child(div().flex_1());
    if view.terminal_scroll > 0 {
        let count = view.terminal_scroll;
        tabs = tabs.child(
            div()
                .id("terminal-scroll-bottom")
                .hover_chrome()
                .px_2()
                .py_1()
                .text_size(px(theme::TEXT_SMALL))
                .text_color(*theme::ACCENT)
                .child(format!("↓ bottom ({count})"))
                .on_mouse_down(MouseButton::Left, cx.listener(|view, _, _, cx| {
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

    let body = match view.drawer_tab {
        DrawerTab::Terminal => {
            let viewport = window.viewport_size();
            let pane_width = (f32::from(viewport.width) - 32.).max(1.);
            let pane_height = (view.drawer_h - 34.)
                .min(f32::from(viewport.height) - theme::TOOLBAR_H - theme::STATUS_H - 34.)
                .max(1.);
            let size = terminal::grid_size(pane_width, pane_height, theme::TEXT_MONO);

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
                                cx.background_executor()
                                    .timer(Duration::from_millis(30))
                                    .await;
                                let alive = this.update(cx, |view, cx| {
                                    let visible = view.drawer_open
                                        && view.drawer_tab == DrawerTab::Terminal;
                                    let Some(session) = view.terminal.as_mut() else {
                                        return false;
                                    };
                                    session.drain();
                                    // vt100 advances its scrollback offset as new lines land;
                                    // mirror it so the indicator and the next wheel step agree.
                                    view.terminal_scroll = session.scrollback();
                                    if session.exited() {
                                        session.drain();
                                        view.terminal_exited = true;
                                        if visible {
                                            cx.notify();
                                        }
                                        return false;
                                    }
                                    if visible {
                                        cx.notify();
                                    }
                                    true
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
            if view.terminal_size != Some(size) {
                match view.terminal.as_mut().map(|session| session.resize(size)) {
                    Some(Ok(())) => view.terminal_size = Some(size),
                    Some(Err(error)) => {
                        view.terminal_error = Some(error);
                        cx.notify();
                    }
                    None => {}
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
                .on_mouse_down(MouseButton::Left, cx.listener(|view, _, window, cx| {
                    window.focus(&view.focus, cx);
                    view.terminal_focused = true;
                    view.search.active = false;
                    view.filters_open = false;
                    cx.stop_propagation();
                    cx.notify();
                }))
                .on_scroll_wheel(cx.listener(move |view, event: &ScrollWheelEvent, _, cx| {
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
                }));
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
                let show_cursor = !screen.hide_cursor();
                for row in 0..rows {
                    let specs = terminal::row_runs(screen, row);
                    let mut runs = Vec::new();
                    let mut line = String::new();
                    let mut column = 0usize;
                    for spec in specs {
                        let cells = spec.text.chars().collect::<Vec<_>>();
                        let cursor_here = show_cursor
                            && row == cursor_row
                            && usize::from(cursor_col) >= column
                            && usize::from(cursor_col) < column + cells.len();
                        let cursor_fg = rgba_bytes(*theme::BACKGROUND);
                        let cursor_bg = rgba_bytes(*theme::ACCENT);
                        if cursor_here {
                            let at = usize::from(cursor_col) - column;
                            push_terminal_run(
                                &mut runs, &mut line,
                                cells[..at].iter().collect(),
                                spec.fg, spec.bg, spec.bold, spec.inverse,
                            );
                            push_terminal_run(
                                &mut runs, &mut line, cells[at].to_string(),
                                Some(cursor_fg), Some(cursor_bg),
                                false, false,
                            );
                            push_terminal_run(
                                &mut runs, &mut line,
                                cells[at + 1..].iter().collect(),
                                spec.fg, spec.bg, spec.bold, spec.inverse,
                            );
                        } else {
                            push_terminal_run(
                                &mut runs, &mut line, spec.text,
                                spec.fg, spec.bg, spec.bold, spec.inverse,
                            );
                        }
                        column += cells.len();
                    }
                    let cursor_visible = show_cursor && !screen.hide_cursor();
                    if cursor_visible && row == cursor_row && usize::from(cursor_col) >= column {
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
                .overflow_y_scroll()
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
    };

    div()
        .id("drawer")
        .h(px(view.drawer_h))
        .flex_none()
        .flex()
        .flex_col()
        .border_t_1()
        .border_color(*theme::BORDER)
        .bg(*theme::BACKGROUND)
        .font_family("Menlo")
        .text_size(px(theme::TEXT_MONO))
        .child(resize)
        .child(tabs)
        .child(body)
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
        header = header.child(
            div()
                .id("editor-warn")
                .text_color(*theme::WARN)
                .child(crate::editor::UNSAVED_NOTICE),
        );
    }
    header = header
        .child(
            div()
                .id("editor-save")
                .hover_chrome()
                .px_2()
                .py_1()
                .rounded(px(4.))
                .border_1()
                .border_color(if dirty { *theme::ACCENT } else { *theme::BORDER })
                .text_color(*theme::TEXT)
                .child("save")
                .on_mouse_down(MouseButton::Left, cx.listener(|view, _, _, cx| {
                    view.save_editor(cx);
                })),
        )
        .child(
            div()
                .id("editor-close")
                .hover_chrome()
                .px_2()
                .py_1()
                .rounded(px(4.))
                .border_1()
                .border_color(*theme::BORDER)
                .text_color(*theme::TEXT)
                .child("close")
                .on_mouse_down(MouseButton::Left, cx.listener(|view, _, _, cx| {
                    view.request_close_editor(cx);
                })),
        );
    div()
        .flex_1()
        .min_h(px(0.))
        .flex()
        .flex_col()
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

pub(crate) fn render_right_rail(
    view: &mut AppView,
    width: f32,
    _window: &mut Window,
    cx: &mut Context<AppView>,
) -> AnyElement {
    let mut bar = div().flex().items_center().gap_3().pb_1();
    for (id, label, tab) in [
        ("tab-details", "Details", DetailTab::Details),
        ("tab-prose", "Rationale", DetailTab::Prose),
    ] {
        let active = view.detail_tab == tab;
        bar = bar.child(
            div()
                .id(id)
                .hover_chrome()
                .px_1()
                .pb_1()
                .border_b_2()
                .border_color(if active { *theme::ACCENT } else { *theme::BORDER })
                .text_size(px(theme::TEXT_SMALL))
                .text_color(if active { *theme::ACCENT } else { *theme::MUTED })
                .child(label)
                .on_mouse_down(MouseButton::Left, cx.listener(move |view, _, _, cx| {
                    view.detail_tab = tab;
                    cx.notify();
                })),
        );
    }
    // The status strip lives above the tab body so drift and staleness stay visible on the
    // Rationale ("draft") tab too.
    let strip_badges = view
        .selected
        .as_deref()
        .and_then(|id| view.model.as_ref()?.nodes.get(id))
        .map(|node| status_badges(node))
        .unwrap_or_default();
    let strip = strip_badges.into_iter().fold(
        div().flex().flex_wrap().items_center().gap_1().pb_1(),
        |strip, (label, color)| strip.child(badge(label, color)),
    );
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
    fn search_state_editing() {
        let mut search = SearchState::default();
        assert!(search.is_empty());
        assert!(!search.active);

        search.push('a');
        search.push('é');
        assert_eq!(search.query, "", "push before activation is a no-op");
        assert!(search.is_empty());

        search.active = true;
        search.push('a');
        search.push('é');
        assert_eq!(search.query, "aé");
        assert!(!search.is_empty());

        search.backspace();
        assert_eq!(search.query, "a");
        search.backspace();
        assert_eq!(search.query, "");
        assert!(search.is_empty());
        search.backspace();
        assert_eq!(search.query, "", "backspace on empty is a no-op");

        search.push('é');
        assert_eq!(search.query, "é", "unicode char round-trips");
        search.clear();
        assert_eq!(search.query, "");
        assert!(!search.active);
        assert!(search.is_empty());
        search.push('x');
        assert_eq!(search.query, "", "clear also leaves the field inactive");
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

    /// PLAN §7 lists five buttons, including `repin all (n)` from `available_actions(model,
    /// None)`. The details pane must render actions before its no-selection early return.
    #[test]
    fn details_pane_reaches_repin_all_actions_without_a_selection() {
        let source = fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/src/panels.rs"))
            .expect("read panels source");
        let details = source
            .split("fn render_details(")
            .nth(1)
            .expect("render_details function")
            .split("\nfn ")
            .next()
            .expect("end of render_details");
        let no_selection = details
            .find("let Some(id) = view.selected.as_deref() else")
            .expect("no-selection early return");
        let before = &details[..no_selection];
        assert!(
            before.contains("available_actions")
                || before.contains("RepinAll")
                || before.contains("repin all"),
            "details pane returns \"select a node\" before rendering any actions: \
             available_actions(model, None)'s RepinAll (src/actions.rs:100-114) is unreachable"
        );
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
            details.contains("copy id"),
            "render_details must keep the copy id button"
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

    /// Claim metadata keeps drift/missing badges but drops the recorded hash prefix.
    #[test]
    fn claim_rows_keep_badges_but_drop_recorded_hashes() {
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
            claims.contains("badge(\"drift\""),
            "claim rows must keep the drift badge"
        );
        assert!(
            claims.contains("badge(\"missing\""),
            "claim rows must keep the missing badge"
        );
        assert!(
            !claims.contains("\"recorded \""),
            "claim rows must not show the recorded <hash> prefix"
        );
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
        let id = details
            .find("node.id.clone()")
            .expect("id child in render_details");
        let copy = details.find("\"copy id\"").expect("copy id button");
        let actions = copy
            + details[copy..]
                .find("section(\"Actions\")")
                .expect("Actions section after the copy button");
        assert!(
            id < copy && copy < actions,
            "`copy id` at {copy} must follow the id at {id} and precede Actions at {actions}"
        );
        let row_start = details[..id]
            .rfind("section(\"Actions\")")
            .map(|pos| pos + "section(\"Actions\")".len())
            .unwrap_or(0);
        let row = &details[row_start..copy];
        assert!(
            row.contains(".flex()"),
            "the id/copy row must be a `.flex()` row: {row:?}"
        );
        assert!(
            row.contains(".items_center()"),
            "the id/copy row must use `.items_center()`: {row:?}"
        );
    }

    /// The kind/type line is the last element, right-aligned instead of under the title.
    #[test]
    fn kind_line_is_flushed_bottom_right() {
        let details = render_details_source();
        let occurrences = details.matches("kind_label(node.kind)").count();
        assert_eq!(
            occurrences, 1,
            "render_details must render the kind line exactly once, at the bottom"
        );
        let kind = details
            .find("kind_label(node.kind)")
            .expect("kind line in render_details");
        let claims = details.find("Claims").expect("Claims section");
        assert!(
            claims < kind,
            "the kind line at {kind} must come after the Claims section at {claims}"
        );
        let justify = details[..kind]
            .rfind("justify_end")
            .expect("justify_end wrapper for the bottom kind line");
        assert!(
            claims < justify,
            "the kind line's justify_end at {justify} must come after Claims at {claims}"
        );
        assert!(
            !details[justify..kind].contains("section("),
            "the kind line's justify_end block must be its own bottom row"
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

    /// Clicking the search field refocuses it and stops propagation, so the window-level
    /// mouse-down cannot immediately deactivate search.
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
        let field = toolbar.find("\"search-field\"").expect("search field id");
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
        for needle in ["\"reset-layout\"", "view.positions.is_empty()", "view.reset_positions("] {
            assert!(
                toolbar.contains(needle),
                "render_toolbar must contain {needle:?} for the reset-layout control: {toolbar:?}"
            );
        }
    }

    /// The filter controls must move into a root-level popover, not merely gain an alias.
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

        let panels = production_source("panels.rs");
        let toolbar = function_source(&panels, "fn render_toolbar(");
        for (needle, why) in [
            ("\"filters-menu\"", "toolbar must expose one filters-menu button"),
            ("filters_open", "the button must flip the dropdown state"),
            ("active_count(", "the button must show the active-filter count"),
        ] {
            assert!(
                toolbar.contains(needle),
                "render_toolbar must contain {needle:?}: {why}; got {toolbar:?}"
            );
        }
        for (needle, why) in [
            ("\"filter-stale\"", "inline filter chips must be removed from the toolbar"),
            ("FilterKey::toggle", "toggling now happens inside the dropdown"),
        ] {
            assert!(
                !toolbar.contains(needle),
                "render_toolbar must not contain {needle:?}: {why}; got {toolbar:?}"
            );
        }

        let menu = function_source(&panels, "fn render_filters_menu(");
        for (needle, why) in [
            ("fn render_filters_menu(", "the dropdown renderer must exist"),
            ("view: &mut AppView", "the renderer must receive the mutable view"),
            ("cx: &mut Context<AppView>", "the renderer must receive the context"),
            ("AnyElement", "the renderer must return an element"),
            ("\"filter-stale\"", "the stale row must live in the menu"),
            ("\"filter-drift\"", "the drift row must live in the menu"),
            ("\"filter-problems\"", "the problems row must live in the menu"),
            ("FilterKey::toggle", "each row must toggle its filter axis"),
            ("stop_propagation", "a row press must not close the menu"),
        ] {
            assert!(
                menu.contains(needle),
                "render_filters_menu must contain {needle:?}: {why}; got {menu:?}"
            );
        }
        let compact: String = menu.chars().filter(|ch| !ch.is_whitespace()).collect();
        assert!(
            menu.contains(".absolute()") && menu.contains(".top(") && menu.contains(".right("),
            "the filter menu must be an absolute popover with top/right offsets: {menu:?}"
        );
        assert!(
            compact.contains("TOOLBAR_H+4"),
            "the popover's top offset must be TOOLBAR_H + 4: {menu:?}"
        );
        assert!(
            compact.contains(".right(px(16"),
            "the popover's right offset must be 16px: {menu:?}"
        );

        let view = production_source("view.rs");
        let render = function_source(&view, "fn render(");
        for (needle, why) in [
            ("if self.filters_open", "mount the popover only while it is open"),
            ("render_filters_menu(", "render must draw the dropdown"),
            (".relative()", "the root must anchor the absolute popover"),
        ] {
            assert!(
                render.contains(needle),
                "view::render must contain {needle:?}: {why}; got {render:?}"
            );
        }
        let footer = render
            .find(".child(feedback)")
            .expect("footer feedback line in view::render");
        let popover = render
            .find("if self.filters_open")
            .expect("conditional filter popover in view::render");
        assert!(
            footer < popover,
            "the filter popover at {popover} must render after the footer at {footer}"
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
        let toolbar = function_source(production, "fn render_toolbar(");
        assert!(
            toolbar.contains("active_count("),
            "the filters-menu button label must use active_count(): {toolbar:?}"
        );
        assert!(
            toolbar.contains("\"filters-menu\""),
            "the counted button must be the filters-menu control: {toolbar:?}"
        );
    }

    /// The filters button and dropdown rows must leave search mode themselves: their
    /// stop_propagation keeps the root handler from seeing those clicks.
    #[test]
    fn filter_menu_controls_leave_search_mode() {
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
        let button = toolbar
            .find(".id(\"filters-menu\")")
            .expect("filters-menu button");
        let mouse_down = toolbar[button..]
            .find(".on_mouse_down(")
            .map(|index| button + index)
            .expect("filters-menu button handler");
        let end = toolbar[mouse_down..]
            .find("}));")
            .map(|index| mouse_down + index + 4)
            .unwrap_or(toolbar.len());
        let handler = &toolbar[mouse_down..end];
        for needle in ["search.active = false", "stop_propagation"] {
            assert!(
                handler.contains(needle),
                "filters-menu handler must contain {needle:?}: {handler:?}"
            );
        }

        let menu = production
            .split("fn render_filters_menu(")
            .nth(1)
            .expect("render_filters_menu function")
            .split("\nfn ")
            .next()
            .expect("end of render_filters_menu");
        let toggle = menu
            .find("FilterKey::toggle(")
            .expect("filter row toggle");
        let mouse_down = menu[..toggle]
            .rfind(".on_mouse_down(")
            .expect("filter row handler");
        let end = menu[mouse_down..]
            .find("}));")
            .map(|index| mouse_down + index + 4)
            .unwrap_or(menu.len());
        let handler = &menu[mouse_down..end];
        for needle in ["search.active = false", "stop_propagation"] {
            assert!(
                handler.contains(needle),
                "render_filters_menu row handler must contain {needle:?}: {handler:?}"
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
            strip_code.contains("badge("),
            "the status strip must render its labels with badge(: {strip_code:?}"
        );
    }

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
        assert!(modal.contains("view: &mut AppView"), "render_settings needs the mutable view");
        assert!(modal.contains("AnyElement"), "render_settings returns AnyElement");
        assert!(modal.contains("\"settings\""), "the panel needs a settings title: {modal:?}");
        assert!(
            modal.contains(".items_center()") && modal.contains(".justify_center()"),
            "the modal must be centred: {modal:?}"
        );

        let backdrop = modal.find("\"settings-backdrop\"").expect("backdrop id");
        let panel_child = modal[backdrop..]
            .find(".child(")
            .map(|offset| backdrop + offset)
            .expect("panel child of the backdrop");
        let overlay = &modal[backdrop..panel_child];
        for needle in [".absolute()", ".inset_0()", ".bg(", "on_mouse_down", "settings_open = false"] {
            assert!(overlay.contains(needle), "backdrop needs {needle:?}: {overlay:?}");
        }
        assert!(
            overlay.contains("0.") || overlay.contains("alpha"),
            "backdrop background must be dimmed: {overlay:?}"
        );

        let panel = &modal[panel_child..];
        let down = panel.find(".on_mouse_down(").expect("panel press handler");
        let handler = &panel[down..];
        let next = handler[".on_mouse_down(".len()..]
            .find(".on_mouse_down(")
            .map(|offset| ".on_mouse_down(".len() + offset)
            .unwrap_or(handler.len());
        assert!(
            handler[..next].contains("stop_propagation"),
            "pressing the panel must not reach the backdrop: {:?}",
            &handler[..next]
        );

        let close = modal.find("\"settings-close\"").expect("close button id");
        let close_src = &modal[close..];
        assert!(close_src.contains("×"), "close button must show ×: {close_src:?}");
        assert!(
            close_src.contains("settings_open = false"),
            "× must close settings: {close_src:?}"
        );

        let row = modal.find("\"setting-hide-connectors\"").expect("toggle row id");
        let row_src = &modal[row..];
        for needle in ["☑", "☐", "\"hide connectors\"", "hide_connectors"] {
            assert!(row_src.contains(needle), "toggle row needs {needle:?}: {row_src:?}");
        }
        let row_down = row_src.find(".on_mouse_down(").expect("toggle row handler");
        let row_handler = &row_src[row_down..];
        assert!(
            row_handler.contains("toggle_hide_connectors(") && row_handler.contains("stop_propagation"),
            "the row must flip the toggle without closing the modal: {row_handler:?}"
        );
    }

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
            .find("\"settings-button\"")
            .expect("settings-button id in the toolbar");
        let end = production[start..]
            .find("\"reload\"")
            .map(|offset| start + offset)
            .expect("next toolbar button after settings");
        let button = &production[start..end];
        assert!(button.contains("settings_open = !"), "this must be the settings toggle: {button:?}");
        // The button's stop_propagation keeps the root mouse-down handler from closing the
        // filters menu, so opening settings must close it explicitly: only one modal at a time.
        assert!(
            button.contains("stop_propagation") && button.contains("filters_open = false"),
            "pressing settings while the filters menu is open must not leave both modals up: {button:?}"
        );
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
        for needle in ["\"drawer-tab-terminal\"", "\"drawer-tab-outputs\""] {
            assert!(drawer.contains(needle), "render_drawer must render tab id {needle:?}");
        }
        let terminal_at = drawer.find("DrawerTab::Terminal").expect("terminal tab arm");
        let outputs_at = drawer.find("DrawerTab::Outputs").expect("outputs tab arm");
        assert!(terminal_at < outputs_at, "terminal arm must precede outputs arm");
        let outputs = &drawer[outputs_at..];
        assert!(
            outputs.contains("for run in &view.runs") || outputs.contains("render_outputs("),
            "the outputs arm must keep the run log: {outputs:?}"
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
            "\"editor-header\"", "\"editor-save\"", "\"editor-close\"",
            "\"editor-warn\"", "warn()", "is_dirty()", "\"dirty\"",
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
            "\"edit-rationale\"", ".child(\"edit\")", "on_mouse_down(",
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
        let button_at = rationale.find("\"edit-rationale\"").expect("edit-rationale id");
        let block_start = rationale[..button_at]
            .rfind(".child(")
            .expect("edit button container in render_prose");
        let edit_block = &rationale[block_start..];
        let edit_block = &edit_block[..edit_block.find(");").unwrap_or(edit_block.len())];
        assert!(
            edit_block.contains("justify_end()"),
            "rationale edit button must be right-flushed with justify_end() in its own block: {edit_block:?}"
        );
        let pointer_at = rationale.find("if let Some(").expect("pointer guard");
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

    fn hover_trait_body<'a>(source: &'a str, trait_start: usize) -> &'a str {
        let open = source[trait_start..]
            .find('{')
            .expect("HoverChrome trait body");
        let open = trait_start + open;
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
        panic!("unterminated HoverChrome trait body");
    }

    #[test]
    fn hover_chrome_gives_buttons_a_pointer_and_a_fill() {
        // Compile-time tether: this is one shared trait, callable from view.rs as well.
        #[allow(dead_code)]
        fn hover_chrome_is_shared<T: super::HoverChrome>() {}

        let source = hover_production_source("panels.rs");
        let at = source
            .find("trait HoverChrome")
            .expect("HoverChrome trait in src/panels.rs");
        assert!(
            source[..at]
                .lines()
                .rev()
                .take(2)
                .any(|line| line.trim().starts_with("pub(crate)")),
            "HoverChrome must be pub(crate) so view.rs can use the shared helper"
        );
        assert!(
            source.contains("HoverChrome for"),
            "HoverChrome must be shared via a blanket impl instead of per-button copies"
        );
        let body = hover_trait_body(&source, at);
        for needle in ["CursorStyle::PointingHand", "theme::EDGE", ".hover("] {
            assert!(
                body.contains(needle),
                "HoverChrome must apply a pointing hand and a hover EDGE fill; missing {needle:?}: {body:?}"
            );
        }
        assert!(
            !body.contains("theme::PANEL"),
            "HoverChrome must not use an invisible PANEL hover fill: {body:?}"
        );
        assert_eq!(
            body.matches(".hover(").count(),
            1,
            "HoverChrome must apply exactly one hover style: {body:?}"
        );
    }

    #[test]
    fn every_button_uses_hover_chrome() {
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

        for (id, scope) in [
            ("filters-menu", toolbar),
            ("settings-button", toolbar),
            ("reload", toolbar),
            ("reset-layout", toolbar),
            ("settings-close", settings),
            ("setting-hide-connectors", settings),
            ("copy-id", details),
            ("edit-rationale", prose),
            ("terminal-scroll-bottom", drawer),
            ("editor-save", editor),
            ("editor-close", editor),
        ] {
            let needle = format!(".id(\"{id}\")");
            let chain = hover_chain(scope, &needle, id);
            assert!(
                chain.contains(".hover_chrome()"),
                "{id} must call .hover_chrome(): {chain:?}"
            );
            assert_eq!(
                chain.matches(".hover(").count(),
                0,
                "{id} must not add a second hover style: {chain:?}"
            );
        }

        for id in ["filter-stale", "filter-drift", "filter-problems"] {
            assert!(
                filters.contains(&format!("\"{id}\"")),
                "render_filters_menu must still declare the {id} row"
            );
        }
        let filter_row = hover_chain(filters, ".id(id)", "filter-popover rows");
        assert!(
            filter_row.contains(".hover_chrome()"),
            "every filter-popover row must call .hover_chrome(): {filter_row:?}"
        );
        assert_eq!(
            filter_row.matches(".hover(").count(),
            0,
            "filter-popover rows must not add a second hover style: {filter_row:?}"
        );

        let action_button = hover_chain(details, ".id((\"action\", index))", "action buttons");
        assert!(
            action_button.contains(".hover_chrome()"),
            "every action button must call .hover_chrome(): {action_button:?}"
        );
        assert_eq!(
            action_button.matches(".hover(").count(),
            0,
            "action buttons must not add a second hover style: {action_button:?}"
        );

        for id in ["drawer-tab-terminal", "drawer-tab-outputs"] {
            assert!(
                drawer.contains(&format!("\"{id}\"")),
                "render_drawer must still declare the {id} tab"
            );
        }
        let drawer_tab = hover_chain(drawer, ".id(id)", "drawer tab buttons");
        assert!(
            drawer_tab.contains(".hover_chrome()"),
            "both drawer tab buttons must call .hover_chrome(): {drawer_tab:?}"
        );
        assert_eq!(
            drawer_tab.matches(".hover(").count(),
            0,
            "drawer tab buttons must not add a second hover style: {drawer_tab:?}"
        );

        for id in ["tab-details", "tab-prose"] {
            assert!(
                rail.contains(&format!("\"{id}\"")),
                "render_right_rail must still declare the {id} tab"
            );
        }
        let rail_tab = hover_chain(rail, ".id(id)", "right rail tab buttons");
        assert!(
            rail_tab.contains(".hover_chrome()"),
            "both right rail tab buttons must call .hover_chrome(): {rail_tab:?}"
        );
        assert_eq!(
            rail_tab.matches(".hover(").count(),
            0,
            "right rail tab buttons must not add a second hover style: {rail_tab:?}"
        );

        let toggle = hover_chain(&view, ".id(\"drawer-toggle\")", "drawer-toggle");
        assert!(
            toggle.contains(".hover_chrome()"),
            "drawer-toggle in src/view.rs must call .hover_chrome(): {toggle:?}"
        );
        assert_eq!(
            toggle.matches(".hover(").count(),
            0,
            "drawer-toggle must not add a second hover style: {toggle:?}"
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
}
