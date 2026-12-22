//! A `TextEdit` kept in app state.
//!
//! Rune's [`TextEdit`] owns the text, caret and selection of an editable field,
//! but has no `Default`. This tiny wrapper gives every field a default empty
//! model so state structs can keep deriving `Default`, and gives the rest of the
//! app one place to reset a field.

use rune::TextEdit;

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Field {
    pub(crate) edit: TextEdit,
}

impl Default for Field {
    fn default() -> Self {
        Self {
            edit: TextEdit::new(""),
        }
    }
}

impl Field {
    pub(crate) fn new(text: impl Into<String>) -> Self {
        Self {
            edit: TextEdit::new(text),
        }
    }

    pub(crate) fn text(&self) -> &str {
        &self.edit.text
    }

    /// Replace the text and put the caret at the end.
    pub(crate) fn set_text(&mut self, text: impl Into<String>) {
        self.edit.text = text.into();
        self.edit.anchor = self.edit.text.len();
        self.edit.focus = self.edit.text.len();
    }

    /// Clear the text and selection.
    pub(crate) fn clear(&mut self) {
        self.edit.clear();
    }
}
