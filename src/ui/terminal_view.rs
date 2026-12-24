//! Terminal drawer tab: PTY lifecycle, screen rendering and keyboard routing.
//!
//! The shell runs in a real PTY (`crate::terminal::Session`); its reader thread
//! feeds a channel that `background::poll` drains into the vt100 screen. This
//! module only builds elements and translates input: no read blocks here.

use rune::tok::{type_, TextStyle};
use rune::{col, el, row, text, Color, El, Key, KeyEvent, Tx, WheelEvent};

use crate::app_state::AppState;
use crate::terminal::{self, Size};

use super::theme::Theme;

/// Point size of the terminal font; cell metrics derive from it.
pub(crate) const TERM_FONT: f32 = 13.0;

/// Spawn the shell the first time the Terminal tab is shown.
///
/// A missing or unexecutable shell is kept as an inline error, never a panic.
pub(crate) fn ensure_session(state: &mut AppState) {
    state.terminal.open = true;
    if state.terminal.session.is_some() {
        return;
    }
    let shell = terminal::shell_for(None);
    let size = state.terminal.size.unwrap_or_else(|| Size::new(24, 80));
    match terminal::Session::spawn(&shell, &state.root, size) {
        Ok(session) => {
            state.terminal.session = Some(session);
            state.terminal.size = Some(size);
            state.terminal.error = None;
            state.terminal.exited = false;
        }
        Err(error) => {
            state.terminal.session = None;
            state.terminal.error = Some(format!("failed to spawn {shell}: {error}"));
        }
    }
}

/// Open the drawer on the Terminal tab (or close it when it is already there).
pub(crate) fn toggle(state: &mut AppState, tx: &mut Tx) {
    if state.panels.drawer_open && state.panels.drawer_tab == crate::app_state::DrawerTab::Terminal
    {
        state.panels.drawer_open = false;
        tx.blur();
        return;
    }
    state.panels.drawer_open = true;
    state.panels.drawer_tab = crate::app_state::DrawerTab::Terminal;
    ensure_session(state);
    tx.focus("terminal-pane", false);
}

/// Show the Terminal tab and focus its pane.
pub(crate) fn open(state: &mut AppState, tx: &mut Tx) {
    state.panels.drawer_open = true;
    state.panels.drawer_tab = crate::app_state::DrawerTab::Terminal;
    ensure_session(state);
    tx.focus("terminal-pane", false);
}

/// Write clipboard text into the focused PTY and return to the live screen.
pub(crate) fn paste(state: &mut AppState, content: &str) {
    let Some(session) = state.terminal.session.as_mut() else {
        return;
    };
    let _ = session.write(content.as_bytes());
    session.scroll_to(0);
    // Pasting jumps back to the prompt, so a selection of the old screen goes.
    state.terminal.selection = None;
}

/// The terminal body: styled screen rows, cursor, scrollback control and any
/// spawn/exit notice.
pub(crate) fn terminal_tab(state: &AppState, t: &Theme) -> El {
    let mono = type_::BODY.mono();
    let (cell_w, cell_h) = terminal::cell_metrics(TERM_FONT);

    let mut pane = col()
        .key("terminal-pane")
        .w_full()
        .h_full()
        .min_h(0.0)
        .clip_rounded(0.0)
        .focusable(true)
        .fill(t.canvas)
        .on_press(|s: &mut AppState, tx: &mut Tx| {
            tx.focus("terminal-pane", false);
            s.terminal.open = true;
        })
        .on_layout(|s: &mut AppState, rect: [f32; 4]| {
            if rect[2] > 0.0 && rect[3] > 0.0 {
                s.terminal.pane_size = Some((rect[2], rect[3]));
            }
        })
        .on_key(on_key)
        .on_wheel(wheel)
        .on_drag(on_drag);

    if let Some(error) = &state.terminal.error {
        // Spawn errors carry a long shell path/OS message: wrap them instead
        // of clipping mid-word at narrow 900px panes.
        pane = pane.child(
            text(error.clone())
                .key("terminal-error")
                .font(mono)
                .color(t.danger)
                .wrap()
                .min_w(0.0)
                .w_full()
                .px(6.0)
                .py(4.0),
        );
    }

    let Some(session) = &state.terminal.session else {
        pane = pane.child(
            text("terminal · no shell attached")
                .font(mono)
                .color(t.base.text_secondary),
        );
        return pane;
    };

    let screen = session.screen();
    let (rows, _) = screen.size();
    let scrollback = screen.scrollback();

    if scrollback > 0 {
        pane = pane.child(
            row().w_full().justify_end().child(
                super::widgets::button(
                    &format!("↓ bottom ({scrollback})"),
                    super::widgets::ButtonVariant::Secondary,
                    t,
                )
                    .key("terminal-scroll-bottom")
                    .label("scroll terminal to bottom")
                    .on_press(|s: &mut AppState, _tx: &mut Tx| {
                        if let Some(session) = s.terminal.session.as_mut() {
                            session.scroll_to(0);
                        }
                    }),
            ),
        );
    }

    let mut grid = col().w_full().grow(1.0).min_h(0.0);
    // Selection highlight first, so the background wash sits under the glyphs.
    // Each contiguous selected span in a row becomes one absolute rectangle;
    // `selection_contains` decides membership cell by cell and wide
    // continuation cells simply fall inside the same span.
    if let Some(selection) = &state.terminal.selection {
        for row_index in 0..rows {
            let mut span_start: Option<usize> = None;
            for col_index in 0..=usize::from(screen.size().1) {
                let inside = col_index < usize::from(screen.size().1)
                    && terminal::selection_contains(selection, col_index, usize::from(row_index));
                match (span_start, inside) {
                    (None, true) => span_start = Some(col_index),
                    (Some(start), false) => {
                        grid = grid.child(
                            el().absolute(start as f32 * cell_w, f32::from(row_index) * cell_h)
                                .size((col_index - start) as f32 * cell_w, cell_h)
                                .fill(t.selection),
                        );
                        span_start = None;
                    }
                    _ => {}
                }
            }
        }
    }
    for row_index in 0..rows {
        let mut line = row().w_full().h(cell_h).items_center();
        for run in terminal::row_runs(screen, row_index) {
            let mut fg = run.fg.map(|[r, g, b]| Color::srgb_u8(r, g, b));
            let mut bg = run.bg.map(|[r, g, b]| Color::srgb_u8(r, g, b));
            if run.inverse {
                let old_fg = fg;
                fg = bg.or(Some(t.canvas));
                bg = old_fg.or(Some(t.base.text));
            }
            let style = if run.bold {
                TextStyle::new(TERM_FONT, 700.0).mono()
            } else {
                mono
            };
            let mut piece = text(run.text).font(style).color(fg.unwrap_or(t.base.text));
            if let Some(bg) = bg {
                piece = piece.fill(bg);
            }
            line = line.child(piece);
        }
        grid = grid.child(line);
    }

    // The block cursor overlays the cell it sits on (hidden while scrolled
    // back past the live screen).
    let (cursor_row, cursor_col) = screen.cursor_position();
    if let Some(display_row) = terminal::cursor_display_row(cursor_row, scrollback, rows) {
        grid = grid.child(
            el().absolute(f32::from(cursor_col) * cell_w, display_row as f32 * cell_h)
                .size(cell_w, cell_h)
                .fill(t.accent.alpha(0.45)),
        );
    }

    pane = pane.child(grid);

    if state.terminal.exited {
        pane = pane.child(text("[process exited]").font(mono).color(t.warn));
    }

    pane
}

/// Key routing while the terminal pane holds focus: printable text, control
/// chords, navigation and word motions go to the PTY. `Ctrl+`` and quit stay
/// global; Escape releases focus.
fn on_key(state: &mut AppState, event: &KeyEvent, tx: &mut Tx) -> bool {
    // The drawer shortcut must keep working from inside the terminal.
    if event.mods.ctrl {
        if let Key::Text(value) = &event.key {
            if value == "`" {
                return false;
            }
        }
    }
    if matches!(event.key, Key::Escape) {
        tx.blur();
        state.terminal.open = true;
        return true;
    }
    let Some(session) = state.terminal.session.as_mut() else {
        return false;
    };

    // The copy chord is ⌘C on macOS and Ctrl+C elsewhere (`is_command`). It
    // copies only when a selection exists: off macOS Ctrl+C must still reach
    // the shell as 0x03 otherwise, and macOS Control+C keeps interrupting.
    let ctrl_c = event.mods.ctrl
        && match &event.key {
            Key::Command(value) => value.eq_ignore_ascii_case(&'c'),
            Key::Text(value) => value.eq_ignore_ascii_case("c"),
            _ => false,
        };
    if event.is_command('c') {
        if let Some(selection) = &state.terminal.selection {
            let copied = terminal::selected_text(session.screen(), &selection);
            if !copied.is_empty() {
                tx.copy(copied);
                return true;
            }
        }
        // macOS ⌘C without a selection is a no-op; off macOS Ctrl+C falls
        // through to the shell below.
        if !ctrl_c {
            return false;
        }
    }
    if ctrl_c {
        if session.write(&[0x03]).is_err() {
            return false;
        }
        state.terminal.selection = None;
        session.scroll_to(0);
        return true;
    }

    let key = key_name(&event.key);
    let key_char = match &event.key {
        Key::Text(value) => Some(value.as_str()),
        _ => None,
    };
    let Some(bytes) = terminal::encode_key(
        &key,
        key_char,
        event.mods.ctrl,
        event.mods.alt,
        event.mods.cmd,
    ) else {
        return false;
    };
    if session.write(&bytes).is_err() {
        return false;
    }
    // Typing returns to the live prompt.
    session.scroll_to(0);
    state.terminal.selection = None;
    true
}

/// Wheel over the terminal walks its scrollback (wheel down goes back in
/// history, deliberately flipped from the graph's zoom direction).
fn wheel(state: &mut AppState, event: WheelEvent, _tx: &mut Tx) -> bool {
    let (_, cell_h) = terminal::cell_metrics(TERM_FONT);
    let (steps, remainder) =
        terminal::scroll_delta(state.terminal.scroll_remainder, event.dy, cell_h);
    state.terminal.scroll_remainder = remainder;
    if steps == 0 {
        return true;
    }
    let Some(session) = state.terminal.session.as_mut() else {
        return false;
    };
    let current = session.scrollback();
    let next = if steps > 0 {
        current.saturating_add(steps as usize)
    } else {
        current.saturating_sub((-steps) as usize)
    };
    session.scroll_to(next);
    // The selection names visible cells, which the scroll just replaced.
    state.terminal.selection = None;
    true
}

/// Drag inside the pane selects visible cells: press anchors, move extends,
/// release finalizes (a press without a move is just a click and clears).
fn on_drag(state: &mut AppState, drag: &mut rune::Drag, tx: &mut Tx) {
    tx.focus("terminal-pane", false);
    state.terminal.open = true;
    let Some(session) = state.terminal.session.as_ref() else {
        return;
    };
    let (cell_w, cell_h) = terminal::cell_metrics(TERM_FONT);
    let screen = session.screen();
    let (rows, cols) = screen.size();
    // The scrollback control is the only flow child above the grid.
    let grid_top = if screen.scrollback() > 0 { 28.0 } else { 0.0 };
    let cell = terminal::cell_at(drag.x, drag.y - grid_top, cell_w, cell_h, cols, rows);
    match drag.phase {
        rune::Phase::Down => {
            // A press starts a fresh gesture: the old selection goes now, and
            // only a move turns the anchor into a selection (a click does not).
            state.terminal.selection = None;
            state.terminal.drag_anchor = Some(cell);
        }
        rune::Phase::Move => {
            if let Some(anchor) = state.terminal.drag_anchor {
                match &mut state.terminal.selection {
                    Some(selection) => selection.head = cell,
                    None => {
                        state.terminal.selection =
                            Some(terminal::TermSelection { anchor, head: cell });
                    }
                }
            }
        }
        rune::Phase::Up => {
            state.terminal.drag_anchor = None;
            if let Some(selection) = state.terminal.selection {
                if selection.anchor == selection.head {
                    state.terminal.selection = None;
                }
            }
        }
    }
}

fn key_name(key: &Key) -> String {
    match key {
        Key::Text(value) => value.clone(),
        Key::Enter => "enter".to_string(),
        Key::Backspace => "backspace".to_string(),
        Key::Delete => "delete".to_string(),
        Key::Left => "left".to_string(),
        Key::Right => "right".to_string(),
        Key::Up => "up".to_string(),
        Key::Down => "down".to_string(),
        Key::Home => "home".to_string(),
        Key::End => "end".to_string(),
        Key::PageUp => "pageup".to_string(),
        Key::PageDown => "pagedown".to_string(),
        Key::Tab => "tab".to_string(),
        Key::Escape => "escape".to_string(),
        Key::Command(value) => value.to_string(),
        other => format!("{other:?}").to_lowercase(),
    }
}
