//! Shared editor state machine and per-platform session selection.

/// Commands the viewer owns while an editor session has the keyboard.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Command {
    Save,
    Close,
    Quit,
    ToggleWrap,
    FocusEditor,
    ToggleTerminal,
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

#[cfg(target_os = "macos")]
pub use crate::editor_native::Session;
#[cfg(not(target_os = "macos"))]
pub use crate::editor_fallback::Session;

#[cfg(test)]
mod tests {
    use super::*;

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
        // Renamed from `Replace` by the portability design; the rule is unchanged.
        assert_eq!(replace_decision(false), ReplaceDecision::Replace);
        assert_eq!(replace_decision(true), ReplaceDecision::Refuse);
    }

    #[test]
    fn command_is_shared_across_platforms() {
        let commands = [
            Command::Save,
            Command::Close,
            Command::Quit,
            Command::ToggleWrap,
            Command::FocusEditor,
            Command::ToggleTerminal,
        ];
        assert_eq!(commands.len(), 6);
        let escapes = [Esc::Warn, Esc::Close];
        assert_eq!(escapes.len(), 2);
        let decisions = [ReplaceDecision::Replace, ReplaceDecision::Refuse];
        assert_eq!(decisions.len(), 2);
        assert_eq!(esc_action(true, false), Esc::Warn);
        assert_eq!(esc_action(true, true), Esc::Close);
        assert_eq!(quit_action(true, false), Esc::Warn);
        assert_eq!(quit_action(false, true), Esc::Close);
        assert_eq!(replace_decision(false), ReplaceDecision::Replace);
        assert_eq!(replace_decision(true), ReplaceDecision::Refuse);
    }

    #[test]
    fn command_has_focus_editor_and_toggle_terminal() {
        assert_ne!(Command::FocusEditor, Command::Save);
        assert_ne!(Command::FocusEditor, Command::Close);
        assert_ne!(Command::ToggleTerminal, Command::Save);
        assert_ne!(Command::ToggleTerminal, Command::ToggleWrap);
        assert_ne!(Command::FocusEditor, Command::ToggleTerminal);
    }

    #[test]
    fn editor_selects_the_platform_session() {
        let lines: Vec<&str> = include_str!("editor.rs").lines().collect();
        for (cfg, use_line) in [
            ("#[cfg(target_os = \"macos\")]", "pub use crate::editor_native::Session;"),
            ("#[cfg(not(target_os = \"macos\"))]", "pub use crate::editor_fallback::Session;"),
        ] {
            let use_at = lines
                .iter()
                .position(|line| line.trim() == use_line)
                .unwrap_or_else(|| panic!("editor.rs must contain {use_line:?}"));
            let cfg_at = lines[..use_at]
                .iter()
                .rposition(|line| line.trim() == cfg)
                .unwrap_or_else(|| panic!("{use_line:?} must be behind {cfg:?}"));
            assert_eq!(use_at - cfg_at, 1, "{use_line:?} must directly follow {cfg:?}");
        }
    }
}
