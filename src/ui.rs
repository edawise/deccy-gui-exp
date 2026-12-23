//! The Rune shell view for [`AppState`].
//!
//! Layout: toolbar, a three-pane body (left rail · centre graph · right rail)
//! with draggable dividers, an always-present drawer strip, and a status bar.
//! Overlays (menus, modals, context/hover cards) are appended after the shell
//! as anchored or full-window layers.
//!
//! Phase 3 extends the centre canvas, Phase 4 the inspector/editor, Phase 5
//! diff/conflicts, and Phase 6 the terminal and agent tabs; the shell and the
//! state fields for each already exist here.

pub(crate) mod agent_view;
mod centre;
mod chrome;
mod conflict_pane;
mod diff_pane;
mod drawer;
mod editor_pane;
mod history_pane;
mod keys;
mod overlays;
pub(crate) mod terminal_view;
pub(crate) mod theme;
mod widgets;

use rune::{col, el, row, Cx, El, KeyEvent, QuitResponse, Tx};

use crate::app_state::AppState;
use crate::model::Model;

use theme::{Theme, MIN_RAIL_W};

/// `AppSpec::view`: assemble the whole shell.
pub fn view(state: &AppState, cx: &mut Cx<AppState>) -> El {
    let t = Theme::dark();

    let left_grip = el()
        .key("left-grip")
        .w(5.0)
        .h_full()
        .cursor(rune::Cursor::ResizeEw)
        .fill(t.border)
        .on_drag(|s: &mut AppState, drag, _| match drag.phase {
            rune::Phase::Down => s.panels.drag_start = Some(s.panels.left_width),
            rune::Phase::Move => {
                if let Some(start) = s.panels.drag_start {
                    s.panels.left_width = (start + drag.dx).clamp(MIN_RAIL_W, 560.0);
                }
            }
            rune::Phase::Up => s.panels.drag_start = None,
        });

    let right_grip = el()
        .key("right-grip")
        .w(5.0)
        .h_full()
        .cursor(rune::Cursor::ResizeEw)
        .fill(t.border)
        .on_drag(|s: &mut AppState, drag, _| match drag.phase {
            rune::Phase::Down => s.panels.drag_start = Some(s.panels.right_width),
            rune::Phase::Move => {
                if let Some(start) = s.panels.drag_start {
                    s.panels.right_width = (start - drag.dx).clamp(MIN_RAIL_W, 620.0);
                }
            }
            rune::Phase::Up => s.panels.drag_start = None,
        });

    let three_pane = row()
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .child(
            col()
                .w(state.panels.left_width)
                .h_full()
                .child(chrome::left_rail(state, &t)),
        )
        .child(left_grip)
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .h_full()
                .child(centre::centre(state, cx, &t)),
        )
        .child(right_grip)
        .child(
            col()
                .w(state.panels.right_width)
                .h_full()
                .child(chrome::right_rail(state, &t)),
        );

    let mut shell = col()
        .w_full()
        .h_full()
        .fill(t.base.bg)
        .on_paste(|s: &mut AppState, content: &str, tx: &mut Tx| {
            // A focused text field takes paste first; this root handler is the
            // terminal's path (and only while it owns focus).
            if tx.focused() == Some("terminal-pane") {
                terminal_view::paste(s, content);
            }
        })
        .child(chrome::toolbar(state, &t))
        .child(el().w_full().h(1.0).fill(t.border))
        .child(
            col()
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .child(three_pane)
                .child(drawer::drawer(state, &t)),
        )
        .child(el().w_full().h(1.0).fill(t.border))
        .child(chrome::status_bar(state, &t));

    for layer in overlays::overlays(state, &t) {
        shell = shell.child(layer);
    }
    shell
}

/// Real store nodes in left-rail order that the graph currently draws, with
/// connectors dropped while they are hidden. This is the order selection
/// operations and `j`/`k` walk.
pub(crate) fn selectable_order(state: &AppState) -> Vec<String> {
    let visible = state.graph_visible_nodes();
    store_order(state)
        .into_iter()
        .filter(|id| visible.contains(id))
        .collect()
}

/// Every real store node the rail would list if expansion did not hide any:
/// store order, connectors dropped while evaluation is hidden.
pub(crate) fn store_order(state: &AppState) -> Vec<String> {
    let Some(model) = state.active_model() else {
        return Vec::new();
    };
    model
        .order
        .iter()
        .filter(|id| model.nodes.contains_key(*id))
        .filter(|id| {
            !state.settings.hide_evaluation
                || model.nodes[*id].kind != deccy::record::Kind::Connector
        })
        .cloned()
        .collect()
}

/// `selectable_order` narrowed by the search query and spotlight filters.
pub(crate) fn visible_ids(state: &AppState) -> Vec<String> {
    let query = state.panels.search.trim().to_lowercase();
    let Some(model) = state.active_model() else {
        return Vec::new();
    };
    selectable_order(state)
        .into_iter()
        .filter(|id| state.panels.filters.matches(model, id))
        .filter(|id| {
            if query.is_empty() {
                return true;
            }
            node_matches(model, id, &query)
        })
        .collect()
}

pub(crate) fn node_matches(model: &Model, id: &str, query: &str) -> bool {
    let Some(node) = model.nodes.get(id) else {
        return false;
    };
    node.id.to_lowercase().contains(query)
        || node.short.to_lowercase().contains(query)
        || node.title.to_lowercase().contains(query)
        || node.kind_type.to_lowercase().contains(query)
        || node
            .claims
            .iter()
            .any(|claim| claim.path.to_lowercase().contains(query))
}

/// `AppSpec::on_key` entry point used by `main`.
pub(crate) fn on_key(state: &mut AppState, event: &KeyEvent, tx: &mut Tx) -> bool {
    keys::on_key(state, event, tx)
}

/// `App::on_quit_request` entry point used by `main`.
pub(crate) fn on_quit_request(state: &mut AppState, tx: &mut Tx) -> QuitResponse {
    keys::on_quit_request(state, tx)
}
