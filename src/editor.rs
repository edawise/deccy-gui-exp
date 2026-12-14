//! Shared editor state machine and the gpui-kit code editor session.

use std::path::{Path, PathBuf};

use gpui::AppContext as _;
use gpui::component::input::{Editor, EditorState, TabSize};
use gpui::{App, Entity, Focusable as _, Window};

pub const UNSAVED_NOTICE: &str = "unsaved — esc again to discard";
pub const UNSAVED_QUIT_NOTICE: &str = "unsaved — ⌘q again to quit (esc again to discard)";

/// The highlighter language for a path; `"text"` is the toolkit's plain-text language.
/// Only languages compiled into this build's highlighter are claimed here.
pub fn language_for_path(path: &Path) -> &'static str {
    let extension = path
        .extension()
        .and_then(|value| value.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    match extension.as_str() {
        "md" | "mdx" | "markdown" => "markdown",
        "json" | "jsonc" => "json",
        _ => "text",
    }
}

/// A gpui editor state plus the viewer's dirty/warning bookkeeping.
pub struct Session {
    path: PathBuf,
    state: Entity<EditorState>,
    saved: String,
    dirty: bool,
    warn: bool,
    wrap: bool,
}

impl Session {
    pub fn open(path: PathBuf, text: String, window: &mut Window, cx: &mut App) -> Self {
        let saved = text.clone();
        let state = cx.new(|cx| {
            let text = saved.clone();
            EditorState::new(window, cx)
                .language(language_for_path(&path))
                .line_number(true)
                .indent_guides(true)
                .tab_size(TabSize::default())
                .soft_wrap(false)
                .default_value(text)
        });
        Self {
            path,
            state,
            saved,
            dirty: false,
            warn: false,
            wrap: false,
        }
    }

    pub fn state(&self) -> &Entity<EditorState> {
        &self.state
    }

    pub fn element(&self) -> Editor {
        Editor::new(&self.state)
    }

    pub fn focus(&self, window: &mut Window, cx: &mut App) {
        let handle = self.state.read(cx).focus_handle(cx).clone();
        window.focus(&handle, cx);
    }

    pub fn current_text(&self, cx: &App) -> String {
        self.state.read(cx).value().to_string()
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn is_dirty(&self) -> bool {
        self.dirty
    }

    pub fn warn(&self) -> bool {
        self.warn
    }

    pub fn arm_warning(&mut self) {
        self.warn = true;
    }

    pub fn wrap_enabled(&self) -> bool {
        self.wrap
    }

    pub fn toggle_wrap(&mut self, window: &mut Window, cx: &mut App) {
        self.wrap = !self.wrap;
        let wrap = self.wrap;
        self.state.update(cx, |state, cx| state.set_soft_wrap(wrap, window, cx));
    }

    /// Compare the buffer with the last saved text; report only marker changes.
    pub fn refresh_dirty(&mut self, cx: &App) -> bool {
        let dirty = self.current_text(cx) != self.saved;
        let changed = dirty != self.dirty;
        self.dirty = dirty;
        if !dirty {
            self.warn = false;
        }
        changed
    }

    pub fn save(&mut self, cx: &App) -> Result<(), String> {
        let text = self.current_text(cx);
        std::fs::write(&self.path, &text)
            .map_err(|error| format!("save {} failed: {error}", self.path.display()))?;
        self.saved = text;
        self.dirty = false;
        self.warn = false;
        Ok(())
    }
}

/// What `Esc` does: the first press on a dirty buffer arms the warning, the second discards.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Esc {
    Warn,
    Close,
}

/// Whether a second file may replace the current editor session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReplaceDecision {
    Replace,
    Refuse,
}

/// A dirty buffer needs two Escape presses; a clean one closes immediately.
pub fn esc_action(dirty: bool, warned: bool) -> Esc {
    if dirty && !warned {
        Esc::Warn
    } else {
        Esc::Close
    }
}

/// `⌘q` follows the same confirm-then-proceed rule as `Esc`.
pub fn quit_action(dirty: bool, warned: bool) -> Esc {
    esc_action(dirty, warned)
}

/// A dirty buffer must never be silently discarded by switching files.
pub fn replace_decision(dirty: bool) -> ReplaceDecision {
    if dirty {
        ReplaceDecision::Refuse
    } else {
        ReplaceDecision::Replace
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::Path;

    // A targeted import: `use super::*` is fine here, but keep the source gates explicit
    // so they cannot be satisfied by a test-only helper.
    use super::{
        esc_action, language_for_path, quit_action, replace_decision, Esc, ReplaceDecision,
    };

    /// Production half only; `//` comments must never satisfy a source gate.
    fn production_source(name: &str) -> String {
        let path = format!("{}/src/{name}", env!("CARGO_MANIFEST_DIR"));
        let source = fs::read_to_string(&path)
            .unwrap_or_else(|error| panic!("read {path}: {error}"));
        let cut = source
            .find("\n#[cfg(test)]\nmod tests {")
            .unwrap_or(source.len());
        source[..cut]
            .lines()
            .map(|line| line.split("//").next().unwrap_or(""))
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn root_file(name: &str) -> String {
        let path = format!("{}/{name}", env!("CARGO_MANIFEST_DIR"));
        fs::read_to_string(&path).unwrap_or_else(|error| panic!("read {path}: {error}"))
    }

    fn function_source<'a>(source: &'a str, signature: &str) -> &'a str {
        let start = source
            .find(signature)
            .unwrap_or_else(|| panic!("missing {signature:?} in production source"));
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

    #[test]
    fn esc_needs_two_presses_only_for_dirty_buffers() {
        assert_eq!(esc_action(true, false), Esc::Warn);
        assert_eq!(esc_action(true, true), Esc::Close);
        assert_eq!(esc_action(false, false), Esc::Close);
        assert_eq!(esc_action(false, true), Esc::Close);
    }

    #[test]
    fn quit_action_uses_the_same_confirmation_rule_as_esc() {
        for (dirty, warn) in [(true, false), (true, true), (false, false), (false, true)] {
            assert_eq!(quit_action(dirty, warn), esc_action(dirty, warn));
        }
        assert_eq!(quit_action(true, false), Esc::Warn);
        assert_eq!(quit_action(true, true), Esc::Close);
        assert_eq!(quit_action(false, false), Esc::Close);
    }

    #[test]
    fn replace_decision_refuses_to_discard_a_dirty_buffer() {
        assert_eq!(replace_decision(false), ReplaceDecision::Replace);
        assert_eq!(replace_decision(true), ReplaceDecision::Refuse);
    }

    #[test]
    fn gpui_kit_replaces_the_appkit_and_fallback_editors() {
        let manifest = root_file("Cargo.toml");
        for token in [
            "gpui = { package = \"gpui-kit\"",
            "version = \"1.0\"",
            // The 1.0 facade's default engine is official GPUI 0.3.0 from
            // the zed-industries/gpui repo, not the gpui-pre-* snapshots.
            "https://github.com/zed-industries/gpui",
            "tree-sitter-markdown",
        ] {
            assert!(manifest.contains(token), "Cargo.toml must contain {token:?}");
        }
        for banned in [
            "gpui = \"=0.2.2\"",
            "[target.'cfg(target_os = \"macos\")'.dependencies]",
            "objc2",
            "objc2-app-kit",
            "objc2-foundation",
            "block2",
        ] {
            assert!(
                !manifest.contains(banned),
                "Cargo.toml must drop the AppKit toolchain: {banned:?}"
            );
        }

        let main = production_source("main.rs");
        for token in [
            "gpui::application()",
            "gpui::assets::Assets",
            "gpui::init(cx)",
            "gpui::open_window(",
            "WindowOptions",
            "mod actions;",
            "mod editor;",
        ] {
            assert!(main.contains(token), "src/main.rs must use {token:?}: {main:?}");
        }
        for banned in [
            "mod editor_native;",
            "mod editor_fallback;",
            "mod portability_gate;",
            "Application::new()",
            "cx.open_window(",
        ] {
            assert!(
                !main.contains(banned),
                "src/main.rs must not contain {banned:?}: {main:?}"
            );
        }

        let editor = production_source("editor.rs");
        for banned in [
            "#[cfg(target_os",
            "objc2",
            "AppKit",
            "NSTextView",
            "std::process::Command",
            "$VISUAL",
            "$EDITOR",
            "crate::editor_native",
            "crate::editor_fallback",
            "pub enum Command",
        ] {
            assert!(
                !editor.contains(banned),
                "src/editor.rs must not contain {banned:?}"
            );
        }
        for file in ["view.rs", "panels.rs", "main.rs"] {
            let source = production_source(file);
            assert!(
                !source.contains("editor_native") && !source.contains("editor_fallback"),
                "src/{file} must not refer to the retired platform editors"
            );
        }
    }

    #[test]
    fn editor_session_is_built_from_gpui_component_input() {
        let editor = production_source("editor.rs");
        for token in [
            "component::input",
            "EditorState",
            "TabSize",
            "pub struct Session",
            "EditorState::new(window, cx)",
            ".language(language_for_path(&path))",
            ".line_number(true)",
            ".indent_guides(true)",
            ".soft_wrap(false)",
            ".default_value(text)",
        ] {
            assert!(
                editor.contains(token),
                "src/editor.rs must build the gpui editor with {token:?}"
            );
        }
        let open = function_source(&editor, "pub fn open(");
        for token in ["path: PathBuf", "text: String", "window: &mut Window", "cx: &mut App"] {
            assert!(open.contains(token), "Session::open must take {token:?}: {open:?}");
        }
        for signature in [
            "fn state(&self) -> &Entity<EditorState>",
            "fn element(&self) -> Editor",
            "fn focus(",
            "fn current_text(",
            "fn path(&self) -> &Path",
            "fn is_dirty(&self) -> bool",
            "fn warn(&self) -> bool",
            "fn arm_warning(&mut self)",
            "fn wrap_enabled(&self) -> bool",
            "fn toggle_wrap(&mut self, window: &mut Window, cx: &mut App)",
            "fn refresh_dirty(&mut self, cx: &App) -> bool",
            "fn save(&mut self, cx: &App) -> Result<(), String>",
        ] {
            assert!(
                editor.contains(signature),
                "Session must expose {signature:?} for the viewer"
            );
        }
        let toggle = function_source(&editor, "fn toggle_wrap(");
        assert!(
            toggle.contains("set_soft_wrap"),
            "toggle_wrap must push the new setting into the editor entity: {toggle:?}"
        );
    }

    #[test]
    fn language_for_path_maps_only_the_languages_this_build_highlights() {
        // Only `markdown`, `json` and `text` are compiled into the highlighter with this
        // crate's features; claiming any other name would silently render plain text.
        for (path, language) in [
            ("alpha.md", "markdown"),
            ("ALPHA.MD", "markdown"),
            ("note.mdx", "markdown"),
            ("note.markdown", "markdown"),
            ("settings.json", "json"),
            ("settings.jsonc", "json"),
        ] {
            assert_eq!(language_for_path(Path::new(path)), language, "{path}");
        }
        for path in ["README", "Cargo.toml", "main.rs", "hook.sh", "data.bin", "no-ext"] {
            assert_eq!(
                language_for_path(Path::new(path)),
                "text",
                "{path} must fall back to the plain-text language"
            );
        }
    }

    #[test]
    fn unsaved_notices_and_save_flags_are_shared_with_the_view() {
        let editor = production_source("editor.rs");
        for token in [
            "pub const UNSAVED_NOTICE: &str = \"unsaved — esc again to discard\";",
            "pub const UNSAVED_QUIT_NOTICE: &str = \"unsaved — ⌘q again to quit (esc again to discard)\";",
        ] {
            assert!(editor.contains(token), "src/editor.rs must define {token:?}");
        }
        let save = function_source(&editor, "fn save(");
        let write_at = save
            .find("std::fs::write")
            .unwrap_or_else(|| panic!("Session::save must write the buffer: {save:?}"));
        for flag in ["saved", "dirty", "warn"] {
            let flag_at = save[write_at..]
                .find(flag)
                .map(|offset| write_at + offset)
                .unwrap_or_else(|| panic!("Session::save must clear/update {flag:?}: {save:?}"));
            assert!(write_at < flag_at, "the file write must precede the {flag:?} update: {save:?}");
        }
        assert!(save.contains("false"), "a successful save must clear dirty/warn: {save:?}");
    }

    #[test]
    fn theme_docs_no_longer_pin_gpui_0_2_2() {
        let theme = production_source("theme.rs");
        assert!(
            !theme.contains("0.2.2"),
            "the theme docs must not claim the app targets gpui 0.2.2: {theme:?}"
        );
    }
}
