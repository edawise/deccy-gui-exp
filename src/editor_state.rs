//! Plain editor state for the built-in code editor.
//!
//! The buffer is a [`Field`] (Rune's `TextEdit` in app state); everything else
//! is bookkeeping the viewer renders: the path, the last saved text, whether
//! the buffer is dirty, whether the discard warning is armed, soft wrap and the
//! last save error. Nothing here builds an element, so it stays testable and
//! `AppState` stays plain data.

use std::path::{Component, Path, PathBuf};

use crate::field::Field;

/// Header/feedback notice after the first close attempt on a dirty buffer.
pub(crate) const UNSAVED_NOTICE: &str = "unsaved — esc again to discard";
/// Header/feedback notice after the first quit request on a dirty buffer.
pub(crate) const UNSAVED_QUIT_NOTICE: &str = "unsaved — ⌘q again to quit (esc again to discard)";

/// The syntax language for a path; `"text"` is the plain-text language.
pub(crate) fn language_for_path(path: &Path) -> &'static str {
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

/// What a close request should do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CloseRequest {
    /// A dirty, unwarned buffer: keep the editor open and show the warning.
    Warn,
    /// Clean (or already warned): close, discarding any edits.
    Close,
}

/// One open editor buffer plus its saved/dirty bookkeeping.
#[derive(Default)]
pub(crate) struct EditorState {
    pub(crate) open: bool,
    pub(crate) path: PathBuf,
    pub(crate) field: Field,
    /// The buffer text as last read from (or written to) disk.
    pub(crate) saved: String,
    pub(crate) dirty: bool,
    /// The discard warning has been shown once; the next close discards.
    pub(crate) warn: bool,
    pub(crate) wrap: bool,
    pub(crate) error: Option<String>,
    pub(crate) notice: Option<String>,
}

/// Read a text file for the editor/prose panes, with the error already
/// formatted for display. File I/O lives here, never in the view modules.
pub(crate) fn read_text(path: &Path) -> Result<String, String> {
    std::fs::read_to_string(path)
        .map_err(|error| format!("could not read {}: {error}", path.display()))
}

/// Resolve `.` and `..` lexically, without touching the filesystem.
///
/// A `..` after a normal component removes it; a leading `..` (or one after a
/// root/prefix) is kept so an escaping relative path still compares as outside
/// any base it is joined to.
pub(crate) fn normalize_lexically(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Prefix(prefix) => out.push(prefix.as_os_str()),
            Component::RootDir => out.push(component.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => match out.components().next_back() {
                Some(Component::Normal(_)) => {
                    out.pop();
                }
                Some(Component::ParentDir) | None => out.push(".."),
                // At a root or prefix there is nothing above it to escape to.
                Some(Component::RootDir | Component::Prefix(_)) => {}
                Some(Component::CurDir) => {}
            },
            Component::Normal(name) => out.push(name),
        }
    }
    out
}

/// Resolve `path` against `base` and require the result to stay inside it.
///
/// This is a lexical containment check (no symlink following): the returned
/// path is normalized, so `../outside`, absolute escapes and similar inputs are
/// rejected before any file is opened or written.
pub(crate) fn resolve_under(base: &Path, path: &str, what: &str) -> Result<PathBuf, String> {
    if path.trim().is_empty() {
        return Err(format!("{what} path is empty"));
    }
    let base = normalize_lexically(base);
    let candidate = Path::new(path);
    let resolved = if candidate.is_absolute() {
        normalize_lexically(candidate)
    } else {
        normalize_lexically(&base.join(candidate))
    };
    if resolved.starts_with(&base) {
        Ok(resolved)
    } else {
        Err(format!(
            "{what} path {path:?} escapes {}; refusing to open it",
            base.display()
        ))
    }
}

/// A claimed file path, resolved against the store root and contained by it.
pub(crate) fn resolve_claim(root: &Path, claim: &str) -> Result<PathBuf, String> {
    resolve_under(root, claim, "claim")
}

/// A rationale pointer (or any store file pointer), resolved under `.deccy/`.
pub(crate) fn resolve_rationale(root: &Path, pointer: &str) -> Result<PathBuf, String> {
    resolve_under(&root.join(".deccy"), pointer, "rationale")
}

/// The contained `.deccy/settings.json` path, creating it from `settings` when
/// it does not exist yet. File writes live here, never in a view module.
pub(crate) fn ensure_settings_file(
    root: &Path,
    settings: &crate::settings::Settings,
) -> Result<PathBuf, String> {
    let path = resolve_under(&root.join(".deccy"), "settings.json", "settings")?;
    if path.exists() {
        return Ok(path);
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|error| format!("could not create {}: {error}", parent.display()))?;
    }
    std::fs::write(&path, crate::settings::render(settings))
        .map_err(|error| format!("could not create {}: {error}", path.display()))?;
    Ok(path)
}

impl EditorState {
    /// Open `path`, reading it from disk first.
    pub(crate) fn open_path(&mut self, path: PathBuf) -> Result<(), String> {
        let text = read_text(&path)?;
        self.open_file(path, text);
        Ok(())
    }

    /// Start editing `path` with `text` loaded from disk.
    pub(crate) fn open_file(&mut self, path: PathBuf, text: String) {
        self.open = true;
        self.path = path;
        self.saved = text.clone();
        self.field.set_text(text);
        self.field.edit.focused = true;
        self.dirty = false;
        self.warn = false;
        self.wrap = false;
        self.error = None;
        self.notice = Some(format!("editing {}", self.path.display()));
    }

    pub(crate) fn text(&self) -> &str {
        self.field.text()
    }

    /// Recompute dirty from the buffer and the saved baseline.
    pub(crate) fn refresh_dirty(&mut self) {
        self.dirty = self.text() != self.saved;
        if !self.dirty {
            self.warn = false;
        }
    }

    pub(crate) fn request_close(&mut self) -> CloseRequest {
        self.refresh_dirty();
        if self.dirty && !self.warn {
            self.warn = true;
            CloseRequest::Warn
        } else {
            CloseRequest::Close
        }
    }

    /// Close the editor, discarding any unsaved buffer.
    pub(crate) fn close(&mut self) {
        self.open = false;
        self.warn = false;
        self.dirty = false;
        self.error = None;
        self.notice = None;
        self.field.edit.focused = false;
    }

    /// Write the buffer to disk. On success the saved baseline moves to the
    /// buffer and dirty/warn clear; on failure the buffer stays dirty.
    pub(crate) fn save(&mut self) -> Result<(), String> {
        let text = self.text().to_string();
        match std::fs::write(&self.path, &text) {
            Ok(()) => {
                self.saved = text;
                self.dirty = false;
                self.warn = false;
                self.error = None;
                self.notice = Some(format!("saved {}", self.path.display()));
                Ok(())
            }
            Err(error) => {
                let message = format!("save {} failed: {error}", self.path.display());
                self.error = Some(message.clone());
                self.notice = Some(message.clone());
                Err(message)
            }
        }
    }

    pub(crate) fn toggle_wrap(&mut self) {
        self.wrap = !self.wrap;
        self.notice = Some(if self.wrap { "wrap on" } else { "wrap off" }.to_string());
    }

    /// The header's saved/dirty marker.
    pub(crate) fn state_label(&self) -> &'static str {
        if self.dirty {
            "dirty"
        } else {
            "saved"
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use super::{normalize_lexically, resolve_claim, resolve_rationale};

    #[test]
    fn lexical_normalization_collapses_dot_and_dotdot() {
        assert_eq!(
            normalize_lexically(Path::new("/store/docs/../a/./b.md")),
            PathBuf::from("/store/a/b.md")
        );
        assert_eq!(
            normalize_lexically(Path::new("../../outside")),
            PathBuf::from("../../outside"),
            "leading parents are kept so they still compare outside a base"
        );
        assert_eq!(
            normalize_lexically(Path::new("/../x")),
            PathBuf::from("/x"),
            "a parent at the filesystem root cannot escape it"
        );
    }

    #[test]
    fn claim_paths_must_stay_under_the_store_root() {
        assert_eq!(
            resolve_claim(Path::new("/store"), "docs/schema/a.json").unwrap(),
            PathBuf::from("/store/docs/schema/a.json")
        );
        assert_eq!(
            resolve_claim(Path::new("/store"), "/store/docs/a.json").unwrap(),
            PathBuf::from("/store/docs/a.json"),
            "an absolute claim inside the store is allowed"
        );
        for escape in [
            "../outside",
            "docs/../../outside",
            "/etc/passwd",
            "docs/../../../etc/passwd",
        ] {
            let error = resolve_claim(Path::new("/store"), escape)
                .expect_err("an escaping claim must be refused");
            assert!(
                error.contains("escapes") && error.contains("claim"),
                "refusal for {escape:?} should name the escape: {error:?}"
            );
        }
        assert!(resolve_claim(Path::new("/store"), "  ").is_err());
    }

    #[test]
    fn rationale_pointers_must_stay_under_deccy() {
        assert_eq!(
            resolve_rationale(Path::new("/store"), "rationale/a.md").unwrap(),
            PathBuf::from("/store/.deccy/rationale/a.md")
        );
        assert_eq!(
            resolve_rationale(Path::new("/store"), "settings.json").unwrap(),
            PathBuf::from("/store/.deccy/settings.json")
        );
        for escape in [
            "../outside.md",
            "rationale/../../outside.md",
            "/tmp/outside.md",
            "/store/docs/a.md",
        ] {
            let error = resolve_rationale(Path::new("/store"), escape)
                .expect_err("an escaping rationale pointer must be refused");
            assert!(
                error.contains("escapes") && error.contains("rationale"),
                "refusal for {escape:?} should name the escape: {error:?}"
            );
        }
    }
}
