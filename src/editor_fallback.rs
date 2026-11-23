//! Non-macOS editor session backed by an external `$VISUAL`/`$EDITOR` process.

use std::cell::RefCell;
use std::path::{Path, PathBuf};

use crate::editor::Command;

/// Pick the preferred external editor, ignoring blank values.
pub fn editor_command(visual: Option<&str>, editor: Option<&str>) -> String {
    visual
        .map(|value| value.trim())
        .filter(|value| !value.is_empty())
        .or_else(|| {
            editor
                .map(|value| value.trim())
                .filter(|value| !value.is_empty())
        })
        .unwrap_or("vi")
        .to_string()
}

/// A session that lets an external process edit the file while the viewer stays open.
pub struct Session {
    pub path: PathBuf,
    saved: String,
    child: RefCell<Option<std::process::Child>>,
    warn: bool,
    pending: RefCell<Option<Command>>,
}

impl Session {
    /// Launch the external editor on `path`; the initial text is remembered as saved.
    pub fn open(path: PathBuf, text: String) -> Result<Self, String> {
        let visual = std::env::var("VISUAL").ok();
        let editor = std::env::var("EDITOR").ok();
        let child = {
            let path = path.clone();
            match std::process::Command::new(editor_command(visual.as_deref(), editor.as_deref()))
                .arg(path)
                .spawn()
            {
                Ok(child) => child,
                Err(error) => return Err(format!("could not start editor: {error}")),
            }
        };
        Ok(Self {
            path,
            saved: text,
            child: RefCell::new(Some(child)),
            warn: false,
            pending: RefCell::new(None),
        })
    }

    pub fn layout(&self, _x: f32, _top: f32, _width: f32, _height: f32) {}

    pub fn sync_focus(&self, _terminal: bool) {}

    pub fn refresh_ruler(&self, _layout_changed: bool) {}

    pub fn toggle_wrap(&mut self) {}

    pub fn wrap_enabled(&self) -> bool {
        false
    }

    pub fn current_text(&self) -> String {
        self.saved.clone()
    }

    pub fn is_dirty(&self) -> bool {
        false
    }

    pub fn save(&mut self) -> Result<(), String> {
        Ok(())
    }

    pub fn warn(&self) -> bool {
        self.warn
    }

    pub fn arm_warning(&mut self) {
        self.warn = true;
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn queue(&self, command: Command) {
        *self.pending.borrow_mut() = Some(command);
    }

    /// Deliver a queued command, or close once when the external editor has exited.
    pub fn take_command(&self) -> Option<Command> {
        let mut child = self.child.borrow_mut();
        if let Some(process) = child.as_mut() {
            if let Ok(Some(_status)) = process.try_wait() {
                *child = None;
                *self.pending.borrow_mut() = Some(Command::Close);
            }
        }
        drop(child);
        self.pending.borrow_mut().take()
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take() {
            std::thread::spawn(move || {
                let _ = child.wait();
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn production() -> String {
        include_str!("editor_fallback.rs")
            .split("\n#[cfg(test)]\nmod tests {")
            .next()
            .unwrap_or("")
            .to_string()
    }

    #[test]
    fn editor_command_prefers_visual_then_editor_then_vi() {
        assert_eq!(editor_command(Some("  nvim  "), Some(" nano ")), "nvim");
        assert_eq!(editor_command(Some("   "), Some(" nano ")), "nano");
        assert_eq!(editor_command(None, Some("emacs")), "emacs");
        assert_eq!(editor_command(Some("vim"), None), "vim");
        assert_eq!(editor_command(None, None), "vi");
        assert_eq!(editor_command(Some("  "), Some("  ")), "vi");
    }

    #[test]
    fn fallback_spawns_the_editor_with_the_path() {
        let prod = production();
        for needed in ["std::process::Command", ".arg(path)", "Err("] {
            assert!(prod.contains(needed), "fallback must use {needed:?}: {prod:?}");
        }
        for banned in ["AppKit", "objc2", "unwrap()"] {
            assert!(!prod.contains(banned), "fallback must not use {banned:?}: {prod:?}");
        }
    }

    fn drop_body(source: &str) -> Option<&str> {
        let start = source.find("impl Drop for Session")?;
        let open = start + source[start..].find('{')?;
        let mut depth = 0usize;
        for (offset, byte) in source[open..].char_indices() {
            match byte {
                '{' => depth += 1,
                '}' if depth == 1 => return Some(&source[open..=open + offset]),
                '}' => depth -= 1,
                _ => {}
            }
        }
        None
    }

    #[test]
    fn fallback_drop_reaps_the_child_off_the_ui_thread() {
        let prod = production();
        let body = drop_body(&prod).expect("fallback must impl Drop for Session");
        assert!(
            body.contains("child") && body.contains(".take()"),
            "Drop must take the child: {body:?}"
        );
        assert!(body.contains("thread::spawn"), "Drop must spawn a reaper thread: {body:?}");
        let spawn = body.find("thread::spawn").unwrap();
        let waits: Vec<_> = body.match_indices("wait(").map(|(index, _)| index).collect();
        assert!(!waits.is_empty(), "Drop must wait() on the child: {body:?}");
        assert!(
            waits.iter().all(|wait| *wait > spawn),
            "Drop must not wait() outside the spawned thread: {body:?}"
        );
        assert!(!body.contains("kill("), "Drop must not kill the editor: {body:?}");
    }

    #[test]
    fn fallback_session_exposes_the_view_api() {
        let prod = production();
        assert!(prod.contains("pub struct Session"), "fallback must define Session");
        for method in [
            "fn open(", "fn layout(", "fn save(", "fn path(", "fn is_dirty(", "fn warn(",
            "fn arm_warning(", "fn current_text(", "fn toggle_wrap(", "fn wrap_enabled(",
            "fn take_command(", "fn sync_focus(", "fn refresh_ruler(",
        ] {
            assert!(prod.contains(method), "fallback Session must expose {method:?}");
        }
    }
}
