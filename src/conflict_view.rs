//! Stage 3 conflict UI state and rendering: left list + centre workspace.
//!
//! Read-only viewing of conflicted paths: the model carries the classified
//! rows (`ConflictState`), this module owns the pane state on top of them
//! and paints them. Selecting a row loads a `ConflictDocument` through
//! `AppView::select_conflict`; resolution itself lives in `conflicts`.

use gpui::component::button::{Button, ButtonVariants as _};
use gpui::component::Disableable as _;
use gpui::component::label::Label;
use gpui::component::scroll::ScrollableElement as _;
use gpui::component::Sizable as _;
use gpui::prelude::*;
use gpui::*;

use crate::conflicts::{
    ConflictContentKind, ConflictDocument, ConflictRole, ConflictRow, ConflictSide,
    ConflictState, SideState,
};
use crate::history_view::{VersionStackEntry, VersionStackModel};
use crate::theme;

/// Where one conflict version comes from: the shared base or one VCS side.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ConflictVersionRole {
    Base,
    Side(usize),
}

/// One version in a conflict stack: the VCS' own label, its role, its state and
/// a stable identity (the VCS blob id when known, else the content identity).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ConflictVersion {
    pub label: String,
    pub role: ConflictVersionRole,
    pub state: SideState,
    pub identity: String,
}

impl ConflictVersion {
    /// Whether the VCS reports this version as deleted/absent.
    pub fn is_absent(&self) -> bool {
        matches!(self.state, SideState::Absent)
    }
}

/// A conflict's versions as one stack: base first (when present), then every
/// side in document order, absent sides included.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ConflictStack {
    pub path: String,
    /// Some(id) only when the conflict row is a record conflict; rationale and
    /// claim conflicts stay file/path scoped.
    pub node: Option<String>,
    pub versions: Vec<ConflictVersion>,
    pub current: usize,
}

impl ConflictStack {
    /// The stack of a loaded document, path scoped and fronted by the version
    /// matching the raw working text (a side wins over the base).
    pub fn from_document(document: &ConflictDocument) -> Self {
        let mut versions = Vec::new();
        if let Some(base) = &document.base {
            versions.push(conflict_version(base, ConflictVersionRole::Base));
        }
        for (index, side) in document.sides.iter().enumerate() {
            versions.push(conflict_version(side, ConflictVersionRole::Side(index)));
        }
        let base_offset = usize::from(document.base.is_some());
        let current = match document.raw.as_deref() {
            Some(raw) => {
                let bytes = raw.as_bytes();
                if let Some(index) = document
                    .sides
                    .iter()
                    .position(|side| side_matches(side, bytes))
                {
                    base_offset + index
                } else if document
                    .base
                    .as_ref()
                    .is_some_and(|base| side_matches(base, bytes))
                {
                    0
                } else {
                    0
                }
            }
            None => 0,
        };
        ConflictStack {
            path: document.path.clone(),
            node: None,
            versions,
            current,
        }
    }

    /// The stack of one listed conflict row. Only a record conflict names a
    /// deccy node; every other role remains path scoped.
    pub fn for_row(row: &ConflictRow, document: &ConflictDocument) -> Self {
        let mut stack = ConflictStack::from_document(document);
        stack.path = row.path.clone();
        stack.node = match &row.role {
            ConflictRole::Record { id } => Some(id.clone()),
            _ => None,
        };
        stack
    }

    /// The version on the front card.
    pub fn front(&self) -> Option<&ConflictVersion> {
        self.versions.get(self.current)
    }

    /// Every version label, base first.
    pub fn labels(&self) -> Vec<&str> {
        self.versions
            .iter()
            .map(|version| version.label.as_str())
            .collect()
    }

    /// The version indices a user may take. The base is never a resolution; an
    /// absent side is (taking it deletes the file).
    pub fn takeable(&self) -> Vec<usize> {
        self.versions
            .iter()
            .enumerate()
            .filter(|(_, version)| matches!(version.role, ConflictVersionRole::Side(_)))
            .map(|(index, _)| index)
            .collect()
    }

    /// The document side index behind one stack version, if it is a side.
    pub fn side_index(&self, version: usize) -> Option<usize> {
        match self.versions.get(version)?.role {
            ConflictVersionRole::Base => None,
            ConflictVersionRole::Side(index) => Some(index),
        }
    }

    /// The shared model both the history cards and this stack render.
    pub fn model(&self) -> VersionStackModel {
        VersionStackModel {
            subject: self.path.clone(),
            entries: self
                .versions
                .iter()
                .map(|version| {
                    let role = match version.role {
                        ConflictVersionRole::Base => "base".to_string(),
                        ConflictVersionRole::Side(index) => format!("side {}", index + 1),
                    };
                    VersionStackEntry {
                        label: version.label.clone(),
                        detail: format!(
                            "{role} · {}",
                            if version.is_absent() { "absent" } else { "present" }
                        ),
                        digest: version.identity.clone(),
                        absent: version.is_absent(),
                    }
                })
                .collect(),
            current: self.current,
        }
    }
}

fn conflict_version(side: &ConflictSide, role: ConflictVersionRole) -> ConflictVersion {
    ConflictVersion {
        label: side.label.clone(),
        role,
        state: side.state.clone(),
        identity: version_identity(side),
    }
}

fn side_matches(side: &ConflictSide, bytes: &[u8]) -> bool {
    matches!(&side.state, SideState::Present(content) if content == bytes)
}

/// A stable identity: the VCS blob id when known, otherwise a content identity
/// that distinguishes absent from an empty file.
fn version_identity(side: &ConflictSide) -> String {
    if let Some(id) = &side.id {
        return format!("vcs:{id}");
    }
    match &side.state {
        SideState::Absent => "absent".to_string(),
        SideState::Present(bytes) => {
            format!("content:{}:{:016x}", bytes.len(), content_hash(bytes))
        }
    }
}

/// Deterministic FNV-1a over the content bytes.
fn content_hash(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

pub struct ConflictView {
    pub open: bool,
    pub selected: Option<String>,
    pub document: Option<crate::conflicts::ConflictDocument>,
    pub error: Option<String>,
    pub notice: Option<String>,
    pub region_choices: Vec<Option<crate::conflicts::RegionChoice>>,
}

impl Default for ConflictView {
    fn default() -> Self {
        Self {
            open: false,
            selected: None,
            document: None,
            error: None,
            notice: None,
            region_choices: Vec::new(),
        }
    }
}

/// Ready-row count of `model`; every non-Ready state counts 0.
pub fn count(model: &crate::model::Model) -> usize {
    rows(model).len()
}

/// Ready rows of `model`, or an empty slice for every other state.
pub fn rows(model: &crate::model::Model) -> &[crate::conflicts::ConflictRow] {
    match &model.conflicts {
        ConflictState::Ready(rows) => rows,
        _ => &[],
    }
}

/// One-word role label for a conflicted path's relation to the store.
pub fn role_label(role: &ConflictRole) -> &'static str {
    match role {
        ConflictRole::Record { .. } => "record",
        ConflictRole::Rationale { .. } => "rationale",
        ConflictRole::Claim { .. } => "claim",
        ConflictRole::Other => "other",
    }
}

/// Group heading for a role, in the rows' existing role order.
fn group_label(role: &ConflictRole) -> &'static str {
    match role {
        ConflictRole::Record { .. } => "records",
        ConflictRole::Rationale { .. } => "rationales",
        ConflictRole::Claim { .. } => "claims",
        ConflictRole::Other => "other",
    }
}

fn backend_name(view: &crate::view::AppView) -> &'static str {
    view.model.as_ref().map(|model| model.vcs.as_str()).unwrap_or("none")
}

fn side_text(side: &crate::conflicts::ConflictSide) -> String {
    match &side.state {
        SideState::Present(bytes) => format!(
            "{}: present ({} bytes)",
            side.label,
            bytes.len()
        ),
        SideState::Absent => format!("{}: absent", side.label),
    }
}

pub(crate) fn render_conflict_list(
    view: &mut crate::view::AppView,
    cx: &mut Context<crate::view::AppView>,
) -> AnyElement {
    let backend = backend_name(view);
    let n = view.model.as_ref().map(count).unwrap_or(0);
    let header = div()
        .flex()
        .items_center()
        .gap_2()
        .px_3()
        .py_2()
        .child(
            Label::new(format!("conflicts {n} · {backend}"))
                .id("conflict-list-title")
                .text_size(px(theme::TEXT_BASE))
                .text_color(*theme::TEXT),
        )
        .child(div().flex_1())
        .child(
            Button::new("conflict-refresh")
                .label("↻")
                .tooltip("Reload the store")
                .ghost()
                .outline()
                .small()
                .on_click(cx.listener(|view, _, _, cx| view.reload(cx))),
        )
        .child(
            Button::new("conflict-close")
                .label("✕")
                .tooltip("Leave conflict mode (c)")
                .ghost()
                .outline()
                .small()
                .on_click(cx.listener(|view, _, _, cx| view.toggle_conflicts(cx))),
        );

    let mut body = div()
        .id("conflict-list-scroll")
        .flex_1()
        .min_h(px(0.))
        .overflow_y_scrollbar()
        .id("conflict-list-scroll")
        .flex()
        .flex_col()
        .gap_1()
        .px_2()
        .pb_2();

    if let Some(notice) = view.conflict_view.notice.clone() {
        body = body.child(
            Label::new(notice)
                .id("conflict-list-notice")
                .text_size(px(theme::TEXT_SMALL))
                .text_color(*theme::WARN),
        );
    }

    match view.model.as_ref().map(|model| &model.conflicts) {
        None | Some(ConflictState::NoVcs) => {
            body = body.child(
                Label::new("no repository — conflicts need jj or git")
                    .id("conflict-no-repository")
                    .text_size(px(theme::TEXT_SMALL))
                    .text_color(*theme::MUTED),
            );
        }
        Some(ConflictState::Clean) => {
            body = body.child(
                Label::new("no unresolved conflicts")
                    .id("conflict-clean")
                    .text_size(px(theme::TEXT_SMALL))
                    .text_color(*theme::MUTED),
            );
        }
        Some(ConflictState::Refused(refusal)) => {
            body = body.child(
                Label::new(refusal.to_string())
                    .id("conflict-refused")
                    .text_size(px(theme::TEXT_SMALL))
                    .text_color(*theme::DANGER),
            );
        }
        Some(ConflictState::Ready(rows)) => {
            if rows.is_empty() {
                body = body.child(
                    Label::new("no unresolved conflicts")
                        .id("conflict-clean")
                        .text_size(px(theme::TEXT_SMALL))
                        .text_color(*theme::MUTED),
                );
            }
            // Rows arrive sorted by role rank then path; group them under
            // their role headings, keeping that order within each group.
            let mut current_group: Option<&'static str> = None;
            for (index, row) in rows.iter().enumerate() {
                let group = group_label(&row.role);
                if current_group != Some(group) {
                    current_group = Some(group);
                    body = body.child(
                        div().pt_2().pb_1().child(
                            Label::new(group.to_string())
                                .id("conflict-group-heading")
                                .text_size(px(theme::TEXT_SMALL))
                                .text_color(*theme::MUTED),
                        ),
                    );
                }
                let path = row.path.clone();
                let is_selected = view.conflict_view.selected.as_deref() == Some(path.as_str());
                let text = if let Some(side_count) = row.side_count {
                    format!("{} · {} · {side_count}-sided", row.path, role_label(&row.role))
                } else {
                    format!("{} · {}", row.path, role_label(&row.role))
                };
                let row_view = div()
                    .id(("conflict-row", index))
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_2()
                    .py_1()
                    .rounded(px(4.))
                    .cursor_pointer()
                    .when(is_selected, |row| {
                        row.bg(*theme::SELECTION)
                            .border_1()
                            .border_color(*theme::ACCENT)
                    })
                    .on_click(cx.listener(move |view, _, _, cx| {
                        view.select_conflict(&path, cx);
                    }))
                    .child(
                        Label::new(text)
                            .font_family("Menlo")
                            .text_size(px(theme::TEXT_MONO))
                            .text_color(if is_selected {
                                *theme::ACCENT
                            } else {
                                *theme::TEXT
                            }),
                    );
                body = body.child(row_view);
            }
        }
    }

    div()
        .occlude()
        .id("conflict-list")
        .flex()
        .flex_col()
        .w_full()
        .h_full()
        .bg(*theme::PANEL)
        .child(header)
        .child(body)
        .into_any_element()
}

pub(crate) fn render_conflict_workspace(
    view: &mut crate::view::AppView,
    cx: &mut Context<crate::view::AppView>,
) -> AnyElement {
    let selected = view.conflict_view.selected.clone();
    let backend = backend_name(view);
    let title = selected.clone().unwrap_or_else(|| "conflicts".to_string());
    let role_text = selected.as_ref().and_then(|path| {
        view.model
            .as_ref()
            .and_then(|model| rows(model).iter().find(|row| &row.path == path))
            .map(|row| role_label(&row.role).to_string())
    });

    let busy = view.action_task.is_some() || view.agent_is_running();
    let mut header = div()
        .flex()
        .items_center()
        .gap_2()
        .px_3()
        .py_2()
        .border_b_1()
        .border_color(*theme::BORDER)
        .child(
            Label::new(title.clone())
                .id("conflict-workspace-title")
                .font_family("Menlo")
                .text_size(px(theme::TEXT_BASE))
                .text_color(*theme::TEXT),
        );
    if let Some(role) = &role_text {
        header = header.child(
            Label::new(role.clone())
                .id("conflict-workspace-role")
                .text_size(px(theme::TEXT_SMALL))
                .text_color(*theme::MUTED),
        );
    }
    header = header.child(
        Label::new(backend.to_string())
            .id("conflict-workspace-backend")
            .text_size(px(theme::TEXT_SMALL))
            .text_color(*theme::MUTED),
    );
    if selected.is_some() {
        header = header.child(
            Button::new("conflict-open-editor")
                .label("open in editor")
                .tooltip("Open the working file in the editor")
                .ghost()
                .outline()
                .small()
                .on_click(cx.listener(|view, _, window, cx| {
                    view.open_conflict_editor(window, cx);
                })),
        );
        header = header.child(
            Button::new("conflict-mark-resolved")
                .label("mark resolved")
                .tooltip("Stage/snapshot the working file as resolved")
                .ghost()
                .outline()
                .small()
                .disabled(busy)
                .on_click(cx.listener(|view, _, _, cx| {
                    view.mark_conflict_resolved(cx);
                })),
        );
    }
    header = header.child(div().flex_1()).child(
        Button::new("conflict-workspace-close")
            .label("✕")
            .tooltip("Close the conflict workspace")
            .ghost()
            .outline()
            .small()
            .on_click(cx.listener(|view, _, _, cx| view.close_conflict_workspace(cx))),
    );

    let mut body = div()
        .id("conflict-workspace-scroll")
        .flex_1()
        .min_h(px(0.))
        .overflow_y_scrollbar()
        .id("conflict-workspace-scroll")
        .flex()
        .flex_col()
        .gap_2()
        .p_3();

    if let Some(notice) = view.conflict_view.notice.clone() {
        body = body.child(
            Label::new(notice)
                .id("conflict-workspace-notice")
                .text_size(px(theme::TEXT_SMALL))
                .text_color(*theme::WARN),
        );
    }

    if let Some(error) = view.conflict_view.error.clone() {
        body = body.child(
            Label::new(error)
                .id("conflict-workspace-error")
                .text_size(px(theme::TEXT_SMALL))
                .text_color(*theme::DANGER),
        );
    }

    match view.conflict_view.document.as_ref() {
        Some(doc) => {
            body = body.child(
                Label::new(format!(
                    "{} · {}",
                    doc.path,
                    doc.backend.as_str()
                ))
                .id("conflict-document-path")
                .font_family("Menlo")
                .text_size(px(theme::TEXT_BASE))
                .text_color(*theme::TEXT),
            );
            if let Some(stack) = view.conflict_stack() {
                body = body.child(
                    Label::new("versions")
                        .id("conflict-stack-title")
                        .text_size(px(theme::TEXT_SMALL))
                        .text_color(*theme::MUTED),
                );
                for (index, version) in stack.versions.iter().enumerate() {
                    body = body.child(
                        Label::new(format!(
                            "{} · {}",
                            version.label,
                            if version.is_absent() { "absent" } else { "present" }
                        ))
                        .id(("conflict-version", index))
                        .font_family("Menlo")
                        .text_size(px(theme::TEXT_SMALL))
                        .text_color(*theme::MUTED),
                    );
                    if view.can_take_conflict_version(index) {
                        body = body.child(
                            Button::new(("conflict-take-version", index))
                                .label("take this version")
                                .tooltip("Resolve by taking this version")
                                .ghost()
                                .outline()
                                .small()
                                .disabled(busy)
                                .on_click(cx.listener(move |view, _, _, cx| {
                                    view.take_conflict_version(index, cx);
                                })),
                        );
                    }
                }
            }
            if let Some(base) = &doc.base {
                body = body.child(
                    Label::new(side_text(base))
                        .id("conflict-base-side")
                        .font_family("Menlo")
                        .text_size(px(theme::TEXT_SMALL))
                        .text_color(*theme::MUTED),
                );
            } else {
                body = body.child(
                    Label::new("base: absent")
                        .id("conflict-base-side")
                        .font_family("Menlo")
                        .text_size(px(theme::TEXT_SMALL))
                        .text_color(*theme::MUTED),
                );
            }
            for (index, side) in doc.sides.iter().enumerate() {
                body = body.child(
                    Label::new(side_text(side))
                        .id(("conflict-side", index))
                        .font_family("Menlo")
                        .text_size(px(theme::TEXT_SMALL))
                        .text_color(*theme::MUTED),
                );
                body = body.child(
                    Button::new(("conflict-take-side", index))
                        .label("take side")
                        .tooltip("Resolve by taking this side")
                        .ghost()
                        .outline()
                        .small()
                        .disabled(busy)
                        .on_click(cx.listener(move |vv, _, _, cx| {
                            vv.take_conflict_side(index, cx);
                        })),
                );
            }
            if crate::conflicts::region_choices_needed(doc) {
                let all_chosen = view.conflict_view.region_choices.len() == doc.regions.len()
                    && view
                        .conflict_view
                        .region_choices
                        .iter()
                        .all(|choice| choice.is_some());
                let preview_text: Option<String> = if all_chosen {
                    crate::conflicts::resolve_regions(
                        doc,
                        &view.conflict_view.region_choices,
                    )
                    .ok()
                    .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
                } else {
                    None
                };
                let mut section = div()
                    .id("conflict-region-section")
                    .flex()
                    .flex_col()
                    .gap_2();
                for (region_index, region) in doc.regions.iter().enumerate() {
                    section = section.child(
                        Label::new(format!("region {}", region_index + 1))
                            .id(("conflict-region-heading", region_index))
                            .text_size(px(theme::TEXT_SMALL))
                            .text_color(*theme::TEXT),
                    );
                    let mut row = div().flex().items_center().gap_2();
                    let chosen = view
                        .conflict_view
                        .region_choices
                        .get(region_index)
                        .copied()
                        .unwrap_or(None);
                    for side_index in 0..region.sides.len() {
                        let side_label = doc
                            .sides
                            .get(side_index)
                            .map(|side| side.label.clone())
                            .filter(|label| !label.is_empty())
                            .map(|label| format!("side {} \u{00b7} {}", side_index + 1, label))
                            .unwrap_or_else(|| format!("side {}", side_index + 1));
                        let is_chosen =
                            chosen == Some(crate::conflicts::RegionChoice::Side(side_index));
                        let mut button = Button::new((
                            "conflict-region-side",
                            region_index * 100 + side_index,
                        ))
                        .label(side_label)
                        .tooltip(format!(
                            "Choose side {} for region {}",
                            side_index + 1,
                            region_index + 1
                        ))
                        .small()
                        .on_click(cx.listener(move |view, _, _, cx| {
                            view.set_conflict_region_choice(
                                region_index,
                                Some(crate::conflicts::RegionChoice::Side(side_index)),
                                cx,
                            );
                        }));
                        if is_chosen {
                            button = button.primary();
                        } else {
                            button = button.ghost().outline();
                        }
                        row = row.child(button);
                    }
                    if region.sides.len() >= 2 {
                        let is_both = chosen == Some(crate::conflicts::RegionChoice::Both);
                        let mut button = Button::new(("conflict-region-both", region_index))
                            .label("both")
                            .tooltip(format!(
                                "Take both sides for region {}",
                                region_index + 1
                            ))
                            .small()
                            .on_click(cx.listener(move |view, _, _, cx| {
                                view.set_conflict_region_choice(
                                    region_index,
                                    Some(crate::conflicts::RegionChoice::Both),
                                    cx,
                                );
                            }));
                        if is_both {
                            button = button.primary();
                        } else {
                            button = button.ghost().outline();
                        }
                        row = row.child(button);
                    }
                    if region.base.is_some() {
                        let is_base = chosen == Some(crate::conflicts::RegionChoice::Base);
                        let mut button = Button::new(("conflict-region-base", region_index))
                            .label("base")
                            .tooltip(format!(
                                "Take the base text for region {}",
                                region_index + 1
                            ))
                            .small()
                            .on_click(cx.listener(move |view, _, _, cx| {
                                view.set_conflict_region_choice(
                                    region_index,
                                    Some(crate::conflicts::RegionChoice::Base),
                                    cx,
                                );
                            }));
                        if is_base {
                            button = button.primary();
                        } else {
                            button = button.ghost().outline();
                        }
                        row = row.child(button);
                    }
                    section = section.child(row);
                }
                if let Some(preview) = preview_text {
                    section = section.child(
                        Label::new(preview)
                            .id("conflict-region-preview")
                            .font_family("Menlo")
                            .text_size(px(theme::TEXT_MONO))
                            .text_color(*theme::TEXT),
                    );
                } else {
                    section = section.child(
                        Label::new("choose a side for every region")
                            .id("conflict-region-choose")
                            .text_size(px(theme::TEXT_SMALL))
                            .text_color(*theme::MUTED),
                    );
                }
                section = section.child(
                    Button::new("conflict-apply-regions")
                        .label("apply regions")
                        .tooltip("Resolve using the chosen regions")
                        .small()
                        .disabled(busy || !all_chosen)
                        .on_click(cx.listener(|view, _, _, cx| {
                            view.apply_conflict_regions(cx);
                        })),
                );
                body = body.child(section);
            }
            match doc.kind {
                ConflictContentKind::Text => {
                    body = body.child(
                        Label::new(format!(
                            "{} conflict region(s)",
                            doc.regions.len()
                        ))
                        .id("conflict-region-count")
                        .text_size(px(theme::TEXT_SMALL))
                        .text_color(*theme::MUTED),
                    );
                    if let Some(raw) = &doc.raw {
                        body = body.child(
                            Label::new(raw.clone())
                                .id("conflict-document-text")
                                .font_family("Menlo")
                                .text_size(px(theme::TEXT_MONO))
                                .text_color(*theme::TEXT),
                        );
                    } else {
                        body = body.child(
                            Label::new("preview unavailable")
                                .id("conflict-document-text")
                                .text_size(px(theme::TEXT_SMALL))
                                .text_color(*theme::MUTED),
                        );
                    }
                }
                ConflictContentKind::Binary => {
                    body = body.child(
                        Label::new("binary conflict — no text preview")
                            .id("conflict-document-binary")
                            .text_size(px(theme::TEXT_SMALL))
                            .text_color(*theme::WARN),
                    );
                }
                ConflictContentKind::TooLarge => {
                    body = body.child(
                        Label::new("too large to preview")
                            .id("conflict-document-too-large")
                            .text_size(px(theme::TEXT_SMALL))
                            .text_color(*theme::WARN),
                    );
                }
            }
        }
        None => {
            if selected.is_none() && view.conflict_view.error.is_none() {
                body = body.child(
                    Label::new("select a conflict")
                        .id("conflict-workspace-placeholder")
                        .text_size(px(theme::TEXT_BASE))
                        .text_color(*theme::MUTED),
                );
            }
        }
    }

    div()
        .occlude()
        .id("conflict-workspace")
        .flex()
        .flex_col()
        .w_full()
        .h_full()
        .bg(*theme::PANEL)
        .child(header)
        .child(body)
        .into_any_element()
}
