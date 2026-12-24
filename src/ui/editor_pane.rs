//! The built-in code editor pane and its shared key actions.
//!
//! The buffer lives in [`crate::editor_state::EditorState`] (plain data);
//! this module renders it with `rune_kit::CodeEditor` and owns the few
//! state transitions the global shortcuts and the editor's own key handler
//! share (Escape/discard, save, wrap).

use std::path::PathBuf;

use rune::tok::type_;
use rune::{col, row, text, Cx, El, Key, KeyEvent, Tx};
use rune_kit::CodeEditor;

use crate::app_state::AppState;
use crate::editor_state::{language_for_path, UNSAVED_NOTICE};

use super::theme::{Theme, STATUS_H, TOOLBAR_H};
use super::widgets::{button, divider, ButtonVariant};

/// Open `path` in the built-in editor, reading it synchronously.
///
/// The read is one small file on an explicit user gesture; keeping it
/// synchronous makes the open deterministic for a headless tree snapshot.
pub(crate) fn open(state: &mut AppState, path: PathBuf, tx: &mut Tx) {
    if state.editor.open && state.editor.dirty {
        state.panels.toast = Some("unsaved changes: save or close the editor first".to_string());
        return;
    }
    match state.editor.open_path(path) {
        Ok(()) => {
            // A real editor replaces the centre text-diff viewer.
            state.close_active_text();
            state.panels.toast = Some(format!("editing {}", state.editor.path.display()));
            tx.focus_when_shown("code-editor", false);
        }
        Err(error) => {
            state.panels.toast = Some(error);
        }
    }
}

/// Resolve a claimed path against the store root, refusing anything that
/// lexically escapes it (absolute claims inside the root are accepted).
pub(crate) fn claim_path(state: &AppState, claim: &str) -> Result<PathBuf, String> {
    crate::editor_state::resolve_claim(&state.root, claim)
}

/// Resolve a rationale pointer under `.deccy/`, refusing escapes.
pub(crate) fn rationale_path(state: &AppState, pointer: &str) -> Result<PathBuf, String> {
    crate::editor_state::resolve_rationale(&state.root, pointer)
}

/// Open a claimed file, reporting a containment refusal as a toast.
pub(crate) fn open_claim(state: &mut AppState, claim: &str, tx: &mut Tx) {
    match claim_path(state, claim) {
        Ok(path) => open(state, path, tx),
        Err(error) => state.panels.toast = Some(error),
    }
}

/// Open a rationale file, reporting a containment refusal as a toast.
pub(crate) fn open_rationale(state: &mut AppState, pointer: &str, tx: &mut Tx) {
    match rationale_path(state, pointer) {
        Ok(path) => open(state, path, tx),
        Err(error) => state.panels.toast = Some(error),
    }
}

/// Open `.deccy/settings.json`, creating it from the current settings first
/// when it does not exist. The path is contained under `.deccy`.
pub(crate) fn open_settings(state: &mut AppState, tx: &mut Tx) {
    match crate::editor_state::ensure_settings_file(&state.root, &state.settings) {
        Ok(path) => open(state, path, tx),
        Err(error) => state.panels.toast = Some(error),
    }
}

/// Escape / `close`: a clean buffer closes at once, a dirty one warns first.
pub(crate) fn escape(state: &mut AppState, tx: &mut Tx) {
    if !state.editor.open {
        return;
    }
    match state.editor.request_close() {
        crate::editor_state::CloseRequest::Warn => {
            state.panels.toast = Some(UNSAVED_NOTICE.to_string());
        }
        crate::editor_state::CloseRequest::Close => {
            state.editor.close();
            tx.blur();
        }
    }
}

/// `⌘s` / `save`: write the buffer, reporting success or the filesystem error.
pub(crate) fn save(state: &mut AppState, _tx: &mut Tx) {
    if !state.editor.open {
        return;
    }
    // A historical history-lens focus is read-only: saving would write the
    // working tree behind the revision the canvas is showing.
    if !state.diff.open && !state.can_mutate() {
        state.panels.toast = Some(
            "the history overlay is showing a revision — return to the working tree first".to_string(),
        );
        return;
    }
    match state.editor.save() {
        Ok(()) => {
            state.panels.toast = state.editor.notice.clone();
            // A saved file may be a claim or rationale: reload so drift/stale
            // badges and the inspector reflect the new bytes immediately.
            state.request_reload();
        }
        Err(error) => {
            state.panels.toast = Some(error);
        }
    }
}

/// Toggle soft wrap (`⌥z` or the header control).
pub(crate) fn toggle_wrap(state: &mut AppState) {
    if !state.editor.open {
        return;
    }
    state.editor.toggle_wrap();
    state.panels.toast = state.editor.notice.clone();
}

/// The centre pane while a buffer is open: header, notices, then the editor.
pub(crate) fn editor(state: &AppState, cx: &mut Cx<AppState>, t: &Theme) -> El {
    let e = &state.editor;
    let kit = rune_kit::Kit::neutral(true);
    let (_, window_h) = cx.window_size();
    let editor_h = (window_h - TOOLBAR_H - STATUS_H - 96.0).max(120.0);

    let mut header = row()
        .key("editor-header")
        .w_full()
        .h(30.0)
        .px(10.0)
        .items_center()
        .gap(10.0)
        .fill(t.base.bg)
        .child(
            text(e.state_label())
                .key("editor-state")
                .font(type_::MONO_CAPTION)
                .color(if e.dirty {
                    t.accent
                } else {
                    t.base.text_secondary
                }),
        )
        .child(
            text(e.path.display().to_string())
                .key("editor-path")
                .font(type_::MONO_CAPTION)
                .color(t.base.text)
                .truncate()
                .grow(1.0),
        );
    if e.warn {
        header = header.child(text(UNSAVED_NOTICE).font(type_::MONO_CAPTION).color(t.warn));
    }
    header = header
        .child(
            button("save", ButtonVariant::Primary, t)
                .key("editor-save")
                .on_press(|s: &mut AppState, tx: &mut Tx| save(s, tx)),
        )
        .child(
            button(
                if e.wrap { "wrap on" } else { "wrap off" },
                ButtonVariant::Ghost,
                t,
            )
                .key("editor-wrap")
                .on_press(|s: &mut AppState| toggle_wrap(s)),
        )
        .child(
            button("close", ButtonVariant::Ghost, t)
                .key("editor-close")
                .on_press(|s: &mut AppState, tx: &mut Tx| escape(s, tx)),
        );

    let mut pane = col()
        .w_full()
        .h_full()
        .min_h(0.0)
        .fill(t.base.bg)
        .child(header)
        .child(divider(t));

    if let Some(error) = &e.error {
        pane = pane.child(
            text(error.clone())
                .font(type_::MONO_CAPTION)
                .color(t.danger)
                .padding(8.0),
        );
    } else if e.warn {
        pane = pane.child(
            text(UNSAVED_NOTICE)
                .font(type_::MONO_CAPTION)
                .color(t.warn)
                .padding(8.0),
        );
    }

    let code = CodeEditor::new(&e.field.edit)
        .key("code-editor")
        .language(language_for_path(&e.path))
        .line_numbers(true)
        .wrap(e.wrap)
        .height(editor_h)
        .on_edit(|s: &mut AppState| &mut s.editor.field.edit)
        .on_change(|s: &mut AppState, _| s.editor.refresh_dirty())
        .on_key(|s: &mut AppState, event: &KeyEvent, tx: &mut Tx| {
            if !s.editor.open {
                return false;
            }
            match &event.key {
                Key::Escape => {
                    escape(s, tx);
                    true
                }
                Key::Command('s') => {
                    save(s, tx);
                    true
                }
                Key::Text(value) if event.mods.alt && value.eq_ignore_ascii_case("z") => {
                    toggle_wrap(s);
                    true
                }
                _ => false,
            }
        })
        .build(&kit);

    // Keep the buffer's plain text in the element tree alongside the input
    // widget: the input exposes it as an editable value, and this read-only
    // mirror is what assistive tooling and tree inspection can read.
    let buffer_text = e.text().to_string();
    pane.child(code).child(
        text(buffer_text)
            .font(type_::MONO_CAPTION)
            .color(t.base.text)
            .h(0.0)
            .clip_rounded(0.0)
            .a11y_hidden(),
    )
}
