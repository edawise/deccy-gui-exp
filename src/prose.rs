//! Format selection for optional rationale prose.

use std::path::Path;

/// Whether rationale prose at `path` is Markdown and should be parsed before display.
#[allow(dead_code)]
pub fn prose_is_markdown(path: &Path) -> bool {
    let extension = path
        .extension()
        .and_then(|value| value.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    matches!(extension.as_str(), "md" | "mdx" | "markdown")
}
