//! Bottom drawer: always-visible tab header plus Terminal/Outputs/Agent bodies.

use rune::tok::type_;
use rune::{col, el, row, text, El, Phase, ScrollSpec};

use crate::app_state::{AppState, DrawerTab};

use super::theme::{Theme, DRAWER_HEADER_H, MAX_DRAWER_H, MIN_DRAWER_H};
use super::widgets::toolbar_button;

/// The whole drawer strip: a resize grip, the tab header, and (when open) the
/// active tab's body.
pub fn drawer(state: &AppState, t: &Theme) -> El {
    let header = row()
        .w_full()
        .h(DRAWER_HEADER_H)
        .px(8.0)
        .items_center()
        .gap(4.0)
        .fill(t.base.card)
        .children(DrawerTab::ALL.into_iter().map(|tab| {
            let active = state.panels.drawer_tab == tab;
            el().key(format!("drawer-tab-{}", tab.label()))
                .h(24.0)
                .px(10.0)
                .radius(5.0)
                .center()
                .fill(if active { t.raised } else { t.base.card })
                .on_press(move |s: &mut AppState, tx: &mut rune::Tx| {
                    s.panels.drawer_tab = tab;
                    s.panels.drawer_open = true;
                    if tab == DrawerTab::Terminal {
                        super::terminal_view::open(s, tx);
                    }
                })
                .child(text(tab.label()).font(type_::LABEL).color(if active {
                    t.base.text
                } else {
                    t.base.text_secondary
                }))
        }))
        .child(el().grow(1.0))
        .child(if let Some(running) = &state.running {
            text(format!("running {running}"))
                .font(type_::MONO_CAPTION)
                .color(t.warn)
        } else {
            el().w(0.0)
        })
        .child(
            toolbar_button(
                if state.panels.drawer_open {
                    "▾ close"
                } else {
                    "▴ open"
                },
                t,
            )
            .key("drawer-open-toggle")
            .on_press(|s: &mut AppState| s.panels.drawer_open = !s.panels.drawer_open),
        );

    // A 5 pt grip on the drawer's top edge; `drag_start` remembers the height
    // at press so `d.dy` (total travel) is applied exactly once.
    let grip = el()
        .key("drawer-grip")
        .w_full()
        .h(5.0)
        .cursor(rune::Cursor::ResizeNs)
        .fill(t.border)
        .on_drag(|s: &mut AppState, d, _| match d.phase {
            Phase::Down => s.panels.drag_start = Some(s.panels.drawer_height),
            Phase::Move => {
                if let Some(start) = s.panels.drag_start {
                    s.panels.drawer_height = (start - d.dy).clamp(MIN_DRAWER_H, MAX_DRAWER_H);
                }
            }
            Phase::Up => s.panels.drag_start = None,
        });

    let mut strip = col().w_full().fill(t.base.card).child(grip).child(header);
    if state.panels.drawer_open {
        strip = strip.child(
            col()
                .w_full()
                .h(state.panels.drawer_height)
                .min_h(0.0)
                .padding(8.0)
                .fill(t.base.card)
                .child(match state.panels.drawer_tab {
                    DrawerTab::Terminal => terminal_tab(state, t),
                    DrawerTab::Outputs => outputs_tab(state, t),
                    DrawerTab::Agent => agent_tab(state, t),
                }),
        );
    }
    strip
}

fn terminal_tab(state: &AppState, t: &Theme) -> El {
    super::terminal_view::terminal_tab(state, t)
}

fn outputs_tab(state: &AppState, t: &Theme) -> El {
    if state.runs.is_empty() {
        return col()
            .w_full()
            .h_full()
            .gap(4.0)
            .padding(6.0)
            .radius(5.0)
            .fill(t.canvas)
            .child(
                text("no output yet")
                    .font(type_::BODY)
                    .color(t.base.text_secondary),
            )
            .child(
                text("run an action from the actions menu or press v")
                    .font(type_::MONO_CAPTION)
                    .color(t.base.text_secondary),
            );
    }
    let mut log = col()
        .w_full()
        .h_full()
        .gap(8.0)
        .scroll(ScrollSpec { stick_bottom: true });
    for run in &state.runs {
        log = log.child(
            col()
                .w_full()
                .gap(2.0)
                .padding(6.0)
                .radius(5.0)
                .fill(t.canvas)
                .child(
                    text(run.header())
                        .font(type_::LABEL)
                        .color(if run.failed() { t.danger } else { t.ok }),
                )
                .child(
                    text(run.body())
                        .font(type_::BODY.mono())
                        .color(t.base.text)
                        .w_full(),
                ),
        );
    }
    log
}

fn agent_tab(state: &AppState, t: &Theme) -> El {
    super::agent_view::agent_tab(state, t)
}
