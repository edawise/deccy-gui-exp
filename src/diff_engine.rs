//! The diff engine: one pure question — what changed between two sides of a store — answered
//! from `deccy`'s own graph diff, with no UI type, no rendering and no state of its own.
//!
//! Three layers, each smaller than the one above it:
//!
//! 1. [`from_snapshots`] turns two already-loaded [`deccy::diff::Snapshot`]s into a
//!    [`DiffResult`]. It never recomputes a fact `deccy::diff::diff` already reports: the
//!    `GraphDiff` it stores is exactly that call's answer, and `marks` is only a per-id index
//!    derived from its `added` / `removed` / `changed` lists. Ids that are present on both sides
//!    with no difference carry no mark at all.
//! 2. [`compute`] loads the two sides a [`DiffRequest`] names — a working tree through
//!    `deccy::verbs::diff::load_root`, a revision through `deccy::verbs::diff::load_revision` on
//!    the oracle `deccy::vcs::open` hands back — and then answers with `from_snapshots`. A
//!    revision side with no repository is [`DiffError::NoRepository`]; every refusal comes back
//!    verbatim inside [`DiffError::Refusal`]; nothing here panics.
//! 3. [`side_bytes`] and [`text_diff`] are the file-level pair: the first reads one path on one
//!    side (disk for the working tree, `Oracle::file_at` for a revision), the second turns two
//!    byte strings into a unified line diff, a [`TextDiff::Binary`] verdict or a
//!    [`TextDiff::TooLarge`] verdict. Both refuse rather than guess.
//!
//! Everything in this module is read-only: no process is spawned here, no file is written, and
//! no VCS working copy is ever snapshotted by this crate.

use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::fs;
use std::io::Read;
use std::ops::Range;
use std::path::{Component, Path, PathBuf};

/// How many context lines a unified hunk carries on each side of a change.
const CONTEXT_LINES: usize = 3;

/// What happened to one node id between the `from` side and the `to` side.
#[allow(dead_code)] // pure diff contract; the diff pane lands later, tests cover it now
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mark {
    /// The id exists only on the `to` side.
    Added,
    /// The id exists only on the `from` side.
    Removed,
    /// The id exists on both sides with a semantic difference.
    Changed,
}

/// Where one side of a comparison comes from.
#[allow(dead_code)] // pure diff contract; the diff pane lands later, tests cover it now
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum DiffSide {
    /// The store exactly as it is on disk right now.
    WorkingTree,
    /// One revision, read through the read-only VCS oracle.
    Revision(String),
}

impl DiffSide {
    /// The label a header shows for this side: `working tree`, or the revision string verbatim.
    #[allow(dead_code)] // header label contract; the diff pane lands later, tests cover it now
    pub fn label(&self) -> String {
        match self {
            DiffSide::WorkingTree => "working tree".to_string(),
            DiffSide::Revision(revision) => revision.clone(),
        }
    }
}

/// The two sides to compare, in the order the caller named them.
#[allow(dead_code)] // pure diff contract; the diff pane lands later, tests cover it now
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffRequest {
    /// The base of the comparison.
    pub from: DiffSide,
    /// The candidate of the comparison.
    pub to: DiffSide,
}

/// One answered comparison: the sides as asked, the two loaded snapshots, `deccy`'s own graph
/// facts and the per-id index derived from them.
#[allow(dead_code)] // pure diff contract; the diff pane lands later, tests cover it now
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffResult {
    /// The side the base was loaded from, exactly as requested.
    pub from: DiffSide,
    /// The side the candidate was loaded from, exactly as requested.
    pub to: DiffSide,
    /// `deccy::diff::diff`'s own answer for the two snapshots, never recomputed.
    pub graph: deccy::diff::GraphDiff,
    /// The snapshot the base side loaded into.
    pub from_snapshot: deccy::diff::Snapshot,
    /// The snapshot the candidate side loaded into.
    pub to_snapshot: deccy::diff::Snapshot,
    /// One mark per id that differs; ids with no difference are absent.
    pub marks: std::collections::BTreeMap<String, Mark>,
}

/// Why a comparison could not be answered.
#[allow(dead_code)] // pure diff contract; the diff pane lands later, tests cover it now
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DiffError {
    /// A revision side was asked for where no `.jj` / `.git` can be read.
    NoRepository,
    /// `deccy` refused one side; the refusal travels verbatim.
    Refusal(deccy::refusal::Refusal),
    /// The environment itself could not be inspected.
    Io(String),
}

impl std::fmt::Display for DiffError {
    /// Renders the cause; a [`DiffError::Refusal`] renders the refusal's own `Display` in full.
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            DiffError::NoRepository => write!(
                formatter,
                "no .jj or .git with jj or git on PATH: a revision side cannot be read"
            ),
            DiffError::Refusal(refusal) => write!(formatter, "{refusal}"),
            DiffError::Io(cause) => {
                write!(formatter, "the environment could not be inspected: {cause}")
            }
        }
    }
}

/// Answer a comparison over two already-loaded snapshots.
///
/// `graph` is exactly `deccy::diff::diff(from_snapshot, to_snapshot)`; `marks` maps every id in
/// `graph.added` to [`Mark::Added`], every id in `graph.removed` to [`Mark::Removed`] and every
/// id in `graph.changed` to [`Mark::Changed`]. Ids counted in `graph.unchanged` get no entry.
#[allow(dead_code)] // pure diff contract; the diff pane lands later, tests cover it now
pub fn from_snapshots(
    from: DiffSide,
    to: DiffSide,
    from_snapshot: &deccy::diff::Snapshot,
    to_snapshot: &deccy::diff::Snapshot,
) -> DiffResult {
    let graph = deccy::diff::diff(from_snapshot, to_snapshot);
    let mut marks = BTreeMap::new();
    for summary in &graph.added {
        marks.insert(summary.id.clone(), Mark::Added);
    }
    for summary in &graph.removed {
        marks.insert(summary.id.clone(), Mark::Removed);
    }
    for change in &graph.changed {
        marks.insert(change.id.clone(), Mark::Changed);
    }
    DiffResult {
        from,
        to,
        graph,
        from_snapshot: from_snapshot.clone(),
        to_snapshot: to_snapshot.clone(),
        marks,
    }
}

/// Load one side's snapshot at `root`, reusing the same loaders as [`compute`].
/// The side marker passed to `deccy` is `from`; snapshot content is side-independent.
pub(crate) fn load_snapshot(
    root: &Path,
    path: &OsStr,
    side: &DiffSide,
) -> Result<deccy::diff::Snapshot, DiffError> {
    match side {
        DiffSide::WorkingTree => deccy::verbs::diff::load_root(
            deccy::verbs::diff::Side::From,
            root,
        )
        .map_err(DiffError::Refusal),
        DiffSide::Revision(revision) => {
            let oracle = deccy::vcs::open(root, path)
                .map_err(DiffError::Refusal)?
                .ok_or(DiffError::NoRepository)?;
            deccy::verbs::diff::load_revision(
                &oracle,
                deccy::verbs::diff::Side::From,
                revision,
            )
            .map_err(DiffError::Refusal)
        }
    }
}

/// Load both sides of `request` at `root` and answer with [`from_snapshots`].
///
/// The oracle is opened once with `deccy::vcs::open(root, path)`; a
/// [`DiffSide::WorkingTree`] side is loaded with `deccy::verbs::diff::load_root`, a
/// [`DiffSide::Revision`] side with `deccy::verbs::diff::load_revision`. A revision side with no
/// oracle is [`DiffError::NoRepository`]; a refusal from either loader is carried verbatim as
/// [`DiffError::Refusal`]. This function never panics.
#[allow(dead_code)] // pure diff contract; the diff pane lands later, tests cover it now
pub fn compute(root: &Path, path: &OsStr, request: &DiffRequest) -> Result<DiffResult, DiffError> {
    let oracle = deccy::vcs::open(root, path).map_err(DiffError::Refusal)?;
    let from_snapshot = load_side(
        root,
        oracle.as_ref(),
        deccy::verbs::diff::Side::From,
        &request.from,
    )?;
    let to_snapshot = load_side(
        root,
        oracle.as_ref(),
        deccy::verbs::diff::Side::To,
        &request.to,
    )?;
    Ok(from_snapshots(
        request.from.clone(),
        request.to.clone(),
        &from_snapshot,
        &to_snapshot,
    ))
}

/// Load one side of a request through the loader that side names.
///
/// A working tree is read from disk by `deccy`'s own root loader; a revision needs the oracle and
/// is read by `deccy`'s own revision loader. A refusal from either travels verbatim; a revision
/// side with no oracle at all is [`DiffError::NoRepository`].
fn load_side(
    root: &Path,
    oracle: Option<&deccy::vcs::Oracle>,
    side: deccy::verbs::diff::Side,
    source: &DiffSide,
) -> Result<deccy::diff::Snapshot, DiffError> {
    match source {
        DiffSide::WorkingTree => {
            deccy::verbs::diff::load_root(side, root).map_err(DiffError::Refusal)
        }
        DiffSide::Revision(revision) => {
            let oracle = oracle.ok_or(DiffError::NoRepository)?;
            deccy::verbs::diff::load_revision(oracle, side, revision).map_err(DiffError::Refusal)
        }
    }
}

/// The exact bytes of one repository-relative `path` on one side.
///
/// A [`DiffSide::WorkingTree`] side reads `root.join(path)` from disk, but only through the
/// confined walk [`working_tree_bytes`] performs: a path that is not made of ordinary components,
/// one whose walk leaves `root`, one with a symlinked component and one that does not end in a
/// regular file are all refused before any byte is read. A [`DiffSide::Revision`] side reads
/// `oracle.file_at(revision, path)`, which is already confined to the repository tree. A missing
/// file, a refusal from the oracle and an absent oracle are all `Err(String)` carrying the cause —
/// never a panic.
#[allow(dead_code)] // pure diff contract; the diff pane lands later, tests cover it now
pub fn side_bytes(
    root: &Path,
    oracle: Option<&deccy::vcs::Oracle>,
    side: &DiffSide,
    path: &str,
) -> Result<Vec<u8>, String> {
    match side {
        DiffSide::WorkingTree => working_tree_bytes(root, path),
        DiffSide::Revision(revision) => {
            let oracle = oracle.ok_or_else(|| {
                format!("no repository to read {path} at {revision}: no .jj or .git with jj or git on PATH")
            })?;
            oracle
                .file_at(revision, path)
                .map_err(|refusal| refusal.to_string())
        }
    }
}

/// `side_bytes` with a size ceiling. The working-tree side checks the file's size from the same
/// `symlink_metadata` walk before reading anything; a revision side can only be checked after the
/// oracle returned the bytes. An over-cap side is `Err(String)` naming the path, the size and the
/// cap. Every confinement rule of `side_bytes` still applies, and the error text for an ordinary
/// missing file, a directory, a symlink, `..`, an absolute path and the empty path is unchanged.
pub fn side_bytes_capped(
    root: &Path,
    oracle: Option<&deccy::vcs::Oracle>,
    side: &DiffSide,
    path: &str,
    max_bytes: u64,
) -> Result<Vec<u8>, String> {
    // A working tree can be measured without opening anything, so an over-cap side is refused
    // before `side_bytes` reads a byte; a revision side only exists once the oracle answered, so
    // its ceiling is applied to the bytes the oracle handed back.
    if matches!(side, DiffSide::WorkingTree) {
        if let Some(size) = working_tree_size(root, path) {
            if size > max_bytes {
                return Err(over_cap(path, size, max_bytes));
            }
        }
    }
    let bytes = side_bytes(root, oracle, side, path)?;
    let size = bytes.len() as u64;
    if size > max_bytes {
        return Err(over_cap(path, size, max_bytes));
    }
    Ok(bytes)
}

/// Like [`side_bytes_capped`], but a path that simply does not exist on this side is `Ok(None)`
/// instead of an error. That lets an added or removed claim diff the file against an empty side,
/// while every confinement, regular-file and size-cap rule still refuses as before.
pub fn side_bytes_capped_or_absent(
    root: &Path,
    oracle: Option<&deccy::vcs::Oracle>,
    side: &DiffSide,
    path: &str,
    max_bytes: u64,
) -> Result<Option<Vec<u8>>, String> {
    match side {
        DiffSide::WorkingTree => {
            if working_tree_path_absent(root, path) {
                return Ok(None);
            }
            side_bytes_capped(root, oracle, side, path, max_bytes).map(Some)
        }
        DiffSide::Revision(revision) => {
            let oracle = oracle.ok_or_else(|| {
                format!(
                    "no repository to read {path} at {revision}: no .jj or .git with jj or git on PATH"
                )
            })?;
            match oracle.file_at(revision, path) {
                Ok(bytes) => {
                    let size = bytes.len() as u64;
                    if size > max_bytes {
                        Err(over_cap(path, size, max_bytes))
                    } else {
                        Ok(Some(bytes))
                    }
                }
                Err(refusal) if revision_path_absent(&refusal) => Ok(None),
                Err(refusal) => Err(refusal.to_string()),
            }
        }
    }
}

/// Whether a confined working-tree path is absent: every ordinary component before the end
/// exists, and the first missing one is a genuine `NotFound`. Invalid shapes, symlinks, a
/// non-directory parent and other I/O errors answer `false` so `side_bytes_capped` keeps
/// producing its own refusal for them.
fn working_tree_path_absent(root: &Path, path: &str) -> bool {
    let relative = Path::new(path);
    if relative.as_os_str().is_empty() || !relative.components().all(is_normal) {
        return false;
    }
    let mut resolved = root.to_path_buf();
    for component in relative.components() {
        let Component::Normal(name) = component else {
            return false;
        };
        resolved.push(name);
        if !resolved.starts_with(root) {
            return false;
        }
        match fs::symlink_metadata(&resolved) {
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return true,
            Err(_) => return false,
        }
    }
    false
}

/// Whether the VCS refusal for `file_at` says the path is simply absent at that revision.
/// Both backends report a missing path as a failed command with their own wording; anything
/// else (a conflict, a broken tool, a non-revision) must keep travelling as a refusal.
fn revision_path_absent(refusal: &deccy::refusal::Refusal) -> bool {
    let mut text = refusal.reason.to_lowercase();
    for line in &refusal.evidence {
        text.push('\n');
        text.push_str(&line.to_lowercase());
    }
    [
        "no such path",
        "does not exist",
        "doesn't exist",
        "no such file",
        "exists on disk, but not in",
        "not found in revision",
    ]
    .iter()
    .any(|needle| text.contains(needle))
}

/// The refusal one over-cap side answers with: the path, the size found and the ceiling asked for.
fn over_cap(path: &str, size: u64, max_bytes: u64) -> String {
    format!(
        "could not read {path}: cause: {size} bytes is over the {max_bytes}-byte ceiling of a text diff"
    )
}

/// The size of one working-tree `path`, or `None` when `side_bytes` would refuse it anyway.
///
/// This measures a side without reading it, so the capped read never opens a file it is going to
/// refuse. It answers only for a path made of ordinary components that stays inside `root`, walks
/// through directories alone and ends in a regular file — every other shape is left to
/// `side_bytes`, so the capped read inherits that refusal's own text rather than inventing one.
fn working_tree_size(root: &Path, path: &str) -> Option<u64> {
    let relative = Path::new(path);
    if relative.as_os_str().is_empty() || !relative.components().all(is_normal) {
        return None;
    }

    let last = relative.components().count();
    let mut resolved: PathBuf = root.to_path_buf();
    for (index, component) in relative.components().enumerate() {
        let Component::Normal(name) = component else {
            return None;
        };
        resolved.push(name);
        if !resolved.starts_with(root) {
            return None;
        }
        let metadata = fs::symlink_metadata(&resolved).ok()?;
        if metadata.file_type().is_symlink() {
            return None;
        }
        if index + 1 == last {
            return metadata.is_file().then_some(metadata.len());
        }
        if !metadata.is_dir() {
            return None;
        }
    }
    None
}

/// The exact bytes of one repository-relative `path` in the working tree at `root`.
///
/// A path handed here is store-controlled data, so it is refused unless it is a relative path
/// made only of ordinary components. Precisely, these shapes are refused, every one of them
/// before any byte is read:
///
/// - an empty path, an absolute path, any `..` component, and a leading `.` — the last because
///   `Path::components` reports it as `Component::CurDir` (an *interior* `.` and a doubled
///   separator are normalised away and name the very same file, so they are accepted);
/// - any component that is a symlink, the final one included;
/// - any component before the last that is not a directory;
/// - a final component that is not a regular file — a directory, a FIFO, a socket or a device
///   node included, so a store-controlled path can never block the reader in `open` or hand back
///   an unbounded stream.
///
/// Each component is inspected once, with `fs::symlink_metadata`, as the walk goes outward from
/// `root`; that inspects the entry itself rather than its target, so nothing is followed, and the
/// containment check at every step keeps the walk inside `root`. The per-component walk mirrors
/// `deccy`'s `graph::claim_hash`, and the regular-file rule — together with the re-check of the
/// handle that was actually opened — mirrors `deccy`'s `store::snapshot_claim`; neither of those
/// functions is called here, and no VCS or store machinery is involved in this read.
///
/// A component that cannot be inspected at all, and the final read, keep the `could not read
/// <path>: cause: <error>` shape a plain read would have produced, so an ordinary missing file
/// still reads exactly as it did before.
fn working_tree_bytes(root: &Path, path: &str) -> Result<Vec<u8>, String> {
    let relative = Path::new(path);
    if relative.as_os_str().is_empty() || !relative.components().all(is_normal) {
        return Err(format!(
            "could not read {path}: cause: not a relative path of ordinary components inside the store root"
        ));
    }

    let file = root.join(path);
    let last = relative.components().count();
    let mut resolved: PathBuf = root.to_path_buf();
    for (index, component) in relative.components().enumerate() {
        let Component::Normal(name) = component else {
            return Err(format!(
                "could not read {path}: cause: not a relative path of ordinary components inside the store root"
            ));
        };
        resolved.push(name);
        if !resolved.starts_with(root) {
            return Err(format!(
                "could not read {path}: cause: {} leaves the store root {}",
                resolved.display(),
                root.display()
            ));
        }
        // One stat per component, and the same result answers every question about it.
        let metadata = fs::symlink_metadata(&resolved)
            .map_err(|error| format!("could not read {}: cause: {error}", file.display()))?;
        if metadata.file_type().is_symlink() {
            return Err(format!(
                "could not read {}: cause: {} is a symlink, and a working-tree path may not follow one",
                file.display(),
                resolved.display()
            ));
        }
        if index + 1 == last {
            if !metadata.is_file() {
                return Err(format!(
                    "could not read {}: cause: {} is not a regular file, and only a regular file may be read",
                    file.display(),
                    resolved.display()
                ));
            }
        } else if !metadata.is_dir() {
            return Err(format!(
                "could not read {}: cause: {} is not a directory, and a working-tree path may only walk through directories",
                file.display(),
                resolved.display()
            ));
        }
    }

    // The walk has already proved the final component is a regular file, so nothing that could
    // block is opened here. The handle that was actually opened is re-checked anyway, the way
    // `store::snapshot_claim` does, to narrow the window between the walk and the open.
    let mut handle = fs::File::open(&file)
        .map_err(|error| format!("could not read {}: cause: {error}", file.display()))?;
    let opened = handle
        .metadata()
        .map_err(|error| format!("could not read {}: cause: {error}", file.display()))?;
    if !opened.file_type().is_file() {
        return Err(format!(
            "could not read {}: cause: {} is not a regular file, and only a regular file may be read",
            file.display(),
            file.display()
        ));
    }
    let mut bytes = Vec::new();
    handle
        .read_to_end(&mut bytes)
        .map_err(|error| format!("could not read {}: cause: {error}", file.display()))?;
    Ok(bytes)
}

/// Whether one path component is an ordinary name: not a root, a prefix, a `.` or a `..`.
fn is_normal(component: Component<'_>) -> bool {
    matches!(component, Component::Normal(_))
}

/// The largest side, in bytes, that [`text_diff`] will diff as text.
#[allow(dead_code)] // pure diff contract; the diff pane lands later, tests cover it now
pub const MAX_TEXT_BYTES: usize = 1024 * 1024;
/// The largest side, in lines, that [`text_diff`] will diff as text.
#[allow(dead_code)] // pure diff contract; the diff pane lands later, tests cover it now
pub const MAX_TEXT_LINES: usize = 5_000;

/// What one line of a unified diff is.
#[allow(dead_code)] // pure diff contract; the diff pane lands later, tests cover it now
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineKind {
    /// A line present on both sides.
    Context,
    /// A line present only on the `to` side.
    Added,
    /// A line present only on the `from` side.
    Removed,
    /// A `@@ -a,b +c,d @@` header line; it belongs to neither side.
    Hunk,
}

/// One line of a unified diff: its kind, its 1-based number on each side where it exists, and
/// its text.
#[allow(dead_code)] // pure diff contract; the diff pane lands later, tests cover it now
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffLine {
    /// Context, added, removed, or a hunk header.
    pub kind: LineKind,
    /// The 1-based line number on the `from` side, or `None` where the line does not exist there.
    pub old_no: Option<usize>,
    /// The 1-based line number on the `to` side, or `None` where the line does not exist there.
    pub new_no: Option<usize>,
    /// The line's text; a [`LineKind::Hunk`] line carries `@@ -a,b +c,d @@`.
    pub text: String,
}

/// The answer [`text_diff`] gives for two byte strings.
#[allow(dead_code)] // pure diff contract; the diff pane lands later, tests cover it now
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TextDiff {
    /// A unified line diff with three lines of context.
    Lines(Vec<DiffLine>),
    /// One side is not valid UTF-8, so there is nothing to line up.
    Binary { from_bytes: usize, to_bytes: usize },
    /// One side is over [`MAX_TEXT_BYTES`] or [`MAX_TEXT_LINES`].
    TooLarge { from_bytes: usize, to_bytes: usize },
}

/// Diff two byte strings as text.
///
/// Lines are unified with three lines of context. [`LineKind::Context`], [`LineKind::Added`] and
/// [`LineKind::Removed`] lines carry 1-based `old_no` / `new_no`, `None` on the side where the
/// line does not exist; [`LineKind::Hunk`] lines carry `None` / `None` and text shaped like
/// `@@ -a,b +c,d @@`. Either side being invalid UTF-8 is [`TextDiff::Binary`]; either side being
/// over [`MAX_TEXT_BYTES`] or [`MAX_TEXT_LINES`] is [`TextDiff::TooLarge`]. Identical inputs
/// produce no [`LineKind::Added`] or [`LineKind::Removed`] line.
#[allow(dead_code)] // pure diff contract; the diff pane lands later, tests cover it now
pub fn text_diff(from: &[u8], to: &[u8]) -> TextDiff {
    // A side that is not text has nothing to line up, so it is classified before any size is
    // looked at; the caps then keep the line differ away from a side it should not walk.
    let (Ok(from_text), Ok(to_text)) = (std::str::from_utf8(from), std::str::from_utf8(to)) else {
        return TextDiff::Binary {
            from_bytes: from.len(),
            to_bytes: to.len(),
        };
    };
    if over_text_cap(from_text) || over_text_cap(to_text) {
        return TextDiff::TooLarge {
            from_bytes: from.len(),
            to_bytes: to.len(),
        };
    }
    TextDiff::Lines(unified_lines(from_text, to_text))
}

/// Diff two byte strings as text, keeping every line of both sides.
///
/// Unlike [`text_diff`], this is the whole file rather than hunks: every unchanged line is a
/// [`LineKind::Context`] line carrying both 1-based numbers, and there is no
/// [`LineKind::Hunk`] header and no three-line truncation around a change. Added and removed
/// lines are numbered exactly as in [`text_diff`]. Either side being invalid UTF-8 is
/// [`TextDiff::Binary`]; either side being over [`MAX_TEXT_BYTES`] or [`MAX_TEXT_LINES`] is
/// [`TextDiff::TooLarge`].
#[allow(dead_code)] // pure diff contract; the diff pane lands later, tests cover it now
pub fn text_diff_full(from: &[u8], to: &[u8]) -> TextDiff {
    // The classification is identical to `text_diff`: binary before size, then the caps.
    let (Ok(from_text), Ok(to_text)) = (std::str::from_utf8(from), std::str::from_utf8(to)) else {
        return TextDiff::Binary {
            from_bytes: from.len(),
            to_bytes: to.len(),
        };
    };
    if over_text_cap(from_text) || over_text_cap(to_text) {
        return TextDiff::TooLarge {
            from_bytes: from.len(),
            to_bytes: to.len(),
        };
    }
    let diff = similar::TextDiff::from_lines(from_text, to_text);
    let mut lines = Vec::new();
    for change in diff.iter_all_changes() {
        let kind = match change.tag() {
            similar::ChangeTag::Equal => LineKind::Context,
            similar::ChangeTag::Insert => LineKind::Added,
            similar::ChangeTag::Delete => LineKind::Removed,
        };
        lines.push(DiffLine {
            kind,
            old_no: change.old_index().map(|index| index + 1),
            new_no: change.new_index().map(|index| index + 1),
            text: line_text(change.value()),
        });
    }
    TextDiff::Lines(lines)
}

/// Whether one side is over either text cap; a side exactly at a cap is still diffed as text.
fn over_text_cap(text: &str) -> bool {
    text.len() > MAX_TEXT_BYTES || line_count(text) > MAX_TEXT_LINES
}

/// How many lines `similar`'s own line tokenizer finds in `text`.
///
/// `similar::TextDiff::from_lines` tokenises with `DiffableStr::tokenize_lines`, which ends a
/// line at a `\n`, at a `\r\n` pair as one terminator, and at a lone `\r`; `str::lines()` knows
/// nothing of the lone `\r`, so measuring the cap with it would let a carriage-return side walk
/// past a cap the differ still sees. Counting with the differ's own ruler keeps the two in step.
///
/// A remainder after the last terminator is one more line, and the empty text holds none, so
/// `"first\nsecond\rthird\r\nfourth\nlast"` is five lines.
fn line_count(text: &str) -> usize {
    let bytes = text.as_bytes();
    let mut lines = 0;
    let mut index = 0;
    let mut last_terminator_end = 0;
    while let Some(&byte) = bytes.get(index) {
        match byte {
            b'\r' => {
                // A `\r\n` pair is one terminator, so its `\n` must not end a second line.
                index += if bytes.get(index + 1) == Some(&b'\n') {
                    2
                } else {
                    1
                };
                lines += 1;
                last_terminator_end = index;
            }
            b'\n' => {
                index += 1;
                lines += 1;
                last_terminator_end = index;
            }
            _ => index += 1,
        }
    }
    if last_terminator_end < bytes.len() {
        lines += 1;
    }
    lines
}

/// The unified diff of two text sides: one hunk header per group of changes, exactly
/// [`CONTEXT_LINES`] context lines around every change, and the removed lines of a change before
/// its added ones. Identical sides have no group at all, so they carry no header and no line.
fn unified_lines(from_text: &str, to_text: &str) -> Vec<DiffLine> {
    let diff = similar::TextDiff::from_lines(from_text, to_text);
    let mut lines = Vec::new();
    for group in diff.grouped_ops(CONTEXT_LINES) {
        if group.is_empty() {
            continue;
        }
        lines.push(DiffLine {
            kind: LineKind::Hunk,
            old_no: None,
            new_no: None,
            text: hunk_header(&group),
        });
        for op in &group {
            let old = op.old_range();
            let new = op.new_range();
            if op.tag() == similar::DiffTag::Equal {
                for offset in 0..old.len() {
                    lines.push(DiffLine {
                        kind: LineKind::Context,
                        old_no: Some(old.start + offset + 1),
                        new_no: Some(new.start + offset + 1),
                        text: line_text(diff.old_slices()[old.start + offset]),
                    });
                }
                continue;
            }
            // Delete, insert and replace all reduce to the same pair of walks; an empty range
            // contributes nothing, and a replace keeps its removed lines before its added ones.
            for index in old.clone() {
                lines.push(DiffLine {
                    kind: LineKind::Removed,
                    old_no: Some(index + 1),
                    new_no: None,
                    text: line_text(diff.old_slices()[index]),
                });
            }
            for index in new.clone() {
                lines.push(DiffLine {
                    kind: LineKind::Added,
                    old_no: None,
                    new_no: Some(index + 1),
                    text: line_text(diff.new_slices()[index]),
                });
            }
        }
    }
    lines
}

/// One hunk header, shaped `@@ -a,b +c,d @@` with both counts always written.
fn hunk_header(group: &[similar::DiffOp]) -> String {
    format!(
        "@@ -{} +{} @@",
        hunk_range(group.iter().map(similar::DiffOp::old_range)),
        hunk_range(group.iter().map(similar::DiffOp::new_range))
    )
}

/// One side of a hunk header as `start,count`.
///
/// The count is always written, even when it is one; a start is 1-based, and an empty range
/// begins at the line just before it, exactly as `similar`'s own unified writer spells it.
fn hunk_range(ranges: impl Iterator<Item = Range<usize>>) -> String {
    let mut start = None;
    let mut count = 0;
    for range in ranges {
        start.get_or_insert(range.start);
        count += range.len();
    }
    let start = start.unwrap_or(0);
    let beginning = if count == 0 { start } else { start + 1 };
    format!("{beginning},{count}")
}

/// One line's text: a trailing line terminator is not part of the text, and no
/// `\ No newline at end of file` marker is ever emitted here.
fn line_text(line: &str) -> String {
    line.strip_suffix('\n').unwrap_or(line).to_string()
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::env;
    use std::ffi::OsString;
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::process::Command;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    use deccy::record::{Kind, Record};
    use deccy::store::{self, Node};
    use deccy::verbs::diff::{load_root, Side};

    // Targeted imports: `use super::*` would also drag in the production doc aliases.
    use super::{
        compute, from_snapshots, side_bytes, side_bytes_capped, side_bytes_capped_or_absent,
        text_diff, text_diff_full, DiffError, DiffRequest, DiffSide, LineKind, Mark, TextDiff,
        MAX_TEXT_BYTES, MAX_TEXT_LINES,
    };

    static NEXT_STORE: AtomicUsize = AtomicUsize::new(0);

    /// deccy ids are 32 reverse-hex characters (`k..z`), never 0-9a-f.
    fn id(letter: char) -> String {
        letter.to_string().repeat(32)
    }

    /// The `PATH` every oracle question is asked with; an unset one is an empty search path.
    fn path_var() -> OsString {
        env::var_os("PATH").unwrap_or_default()
    }

    /// A fresh store root under the process temp dir, removed on drop.
    struct Store {
        root: PathBuf,
    }

    impl Store {
        fn new(name: &str) -> Store {
            let unique = format!(
                "deccy-gui-diff-engine-{name}-{}-{}-{}",
                std::process::id(),
                NEXT_STORE.fetch_add(1, Ordering::Relaxed),
                SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map_or(0, |elapsed| elapsed.as_nanos())
            );
            let root = env::temp_dir().join(unique);
            if root.exists() {
                fs::remove_dir_all(&root).expect("remove stale temp store");
            }
            fs::create_dir_all(&root).expect("create temp root");
            store::init(&root).expect("init the deccy store layout");
            Store { root }
        }

        fn path(&self) -> &Path {
            &self.root
        }

        fn write(&self, node: &Node) {
            store::write_node(&self.root, node).expect("write node");
        }

        fn record_path(&self, id: &str) -> PathBuf {
            store::node_path(&self.root, id)
        }
    }

    impl Drop for Store {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    /// A minimal decision record: no claims, no prose, so only the title can differ.
    fn decision(id: &str, title: &str) -> Node {
        let record = Record::new(
            BTreeMap::new(),
            id,
            Kind::Decision,
            "text",
            None,
            title,
            Vec::new(),
            Vec::new(),
        )
        .expect("valid decision record");
        Node {
            record,
            rationale: None,
        }
    }

    /// Load one side of a fixture store through `deccy`'s own loader.
    fn snapshot(root: &Path, side: Side) -> deccy::diff::Snapshot {
        load_root(side, root)
            .unwrap_or_else(|error| panic!("load {} as a snapshot: {error}", root.display()))
    }

    /// Whether this machine can run `git` at all; a fixture that needs it skips without one.
    fn git_available() -> bool {
        Command::new("git")
            .arg("--version")
            .output()
            .map(|output| output.status.success())
            .unwrap_or(false)
    }

    /// One git command inside a fixture repository, with an identity and no user configuration.
    fn git(root: &Path, args: &[&str]) -> String {
        let output = Command::new("git")
            .current_dir(root)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_SYSTEM", "/dev/null")
            .args([
                "-c",
                "user.email=tests@deccy.invalid",
                "-c",
                "user.name=deccy gui tests",
                "-c",
                "commit.gpgsign=false",
            ])
            .args(args)
            .output()
            .unwrap_or_else(|error| panic!("run git {args:?}: {error}"));
        assert!(
            output.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8_lossy(&output.stdout).to_string()
    }

    /// Turn a fixture store into a git repository whose single commit holds the store as it is.
    fn commit_store(root: &Path, message: &str) {
        git(root, &["init", "--initial-branch=main", "."]);
        git(root, &["add", "-A"]);
        git(root, &["commit", "-m", message]);
    }

    fn ids(summaries: &[deccy::diff::NodeSummary]) -> Vec<String> {
        summaries.iter().map(|summary| summary.id.clone()).collect()
    }

    fn changed_ids(changes: &[deccy::diff::NodeChange]) -> Vec<String> {
        changes.iter().map(|change| change.id.clone()).collect()
    }

    /// Every non-header line as `(kind, old_no, new_no, text)`.
    ///
    /// A trailing line terminator is not part of a line's text and is trimmed here, and an
    /// optional `\ No newline at end of file` marker line — which the contract does not define —
    /// is dropped, so this pins numbering and ordering rather than terminator bookkeeping.
    fn content_lines(result: &TextDiff) -> Vec<(LineKind, Option<usize>, Option<usize>, String)> {
        match result {
            TextDiff::Lines(lines) => lines
                .iter()
                .filter(|line| line.kind != LineKind::Hunk)
                .filter(|line| !line.text.starts_with("\\ No newline"))
                .map(|line| {
                    (
                        line.kind,
                        line.old_no,
                        line.new_no,
                        line.text.trim_end_matches('\n').to_string(),
                    )
                })
                .collect(),
            other => panic!("expected TextDiff::Lines, got {other:?}"),
        }
    }

    /// Every line of a unified diff, headers included, as `(kind, old_no, new_no, text)`.
    fn all_lines(result: &TextDiff) -> Vec<(LineKind, Option<usize>, Option<usize>, String)> {
        match result {
            TextDiff::Lines(lines) => lines
                .iter()
                .map(|line| {
                    (
                        line.kind,
                        line.old_no,
                        line.new_no,
                        line.text.trim_end_matches('\n').to_string(),
                    )
                })
                .collect(),
            other => panic!("expected TextDiff::Lines, got {other:?}"),
        }
    }

    fn hunk_texts(result: &TextDiff) -> Vec<String> {
        match result {
            TextDiff::Lines(lines) => lines
                .iter()
                .filter(|line| line.kind == LineKind::Hunk)
                .map(|line| line.text.trim_end_matches('\n').to_string())
                .collect(),
            other => panic!("expected TextDiff::Lines, got {other:?}"),
        }
    }

    /// A hunk header must be shaped like `@@ -a,b +c,d @@`, counts always present.
    fn assert_hunk_shape(text: &str) {
        let inner = text
            .strip_prefix("@@ -")
            .and_then(|rest| rest.strip_suffix(" @@"))
            .unwrap_or_else(|| {
                panic!("a hunk header must be shaped like @@ -a,b +c,d @@: {text:?}")
            });
        let (old, new) = inner
            .split_once(" +")
            .unwrap_or_else(|| panic!("a hunk header must name both sides: {text:?}"));
        for part in [old, new] {
            let (start, count) = part
                .split_once(',')
                .unwrap_or_else(|| panic!("a hunk range must carry a start and a count: {text:?}"));
            assert!(
                start.parse::<usize>().is_ok() && count.parse::<usize>().is_ok(),
                "a hunk range must be two numbers: {text:?}"
            );
        }
    }

    #[test]
    fn marks_are_derived_from_deccys_own_graph_diff_and_never_recomputed() {
        let before = Store::new("marks-from");
        let after = Store::new("marks-to");
        let unchanged = id('t');
        let removed = id('m');
        let changed = id('p');
        let added = id('k');

        before.write(&decision(&unchanged, "Stays put"));
        before.write(&decision(&removed, "Goes away"));
        before.write(&decision(&changed, "Before"));
        after.write(&decision(&unchanged, "Stays put"));
        after.write(&decision(&changed, "After"));
        after.write(&decision(&added, "Brand new"));

        let from = snapshot(before.path(), Side::From);
        let to = snapshot(after.path(), Side::To);
        assert_eq!(from.len(), 3, "the from fixture holds three nodes");
        assert_eq!(to.len(), 3, "the to fixture holds three nodes");

        let expected = deccy::diff::diff(&from, &to);
        assert_eq!(ids(&expected.added), vec![added.clone()]);
        assert_eq!(ids(&expected.removed), vec![removed.clone()]);
        assert_eq!(changed_ids(&expected.changed), vec![changed.clone()]);
        assert_eq!(expected.unchanged, 1);

        let result = from_snapshots(DiffSide::WorkingTree, DiffSide::WorkingTree, &from, &to);

        assert_eq!(result.from, DiffSide::WorkingTree);
        assert_eq!(result.to, DiffSide::WorkingTree);
        assert_eq!(result.from_snapshot, from);
        assert_eq!(result.to_snapshot, to);

        // Every fact comes from `deccy::diff::diff` itself.
        assert_eq!(
            result.graph, expected,
            "the stored GraphDiff must be deccy's own"
        );
        assert_eq!(ids(&result.graph.added), vec![added.clone()]);
        assert_eq!(ids(&result.graph.removed), vec![removed.clone()]);
        assert_eq!(changed_ids(&result.graph.changed), vec![changed.clone()]);
        assert_eq!(result.graph.unchanged, 1);
        assert_eq!(
            result.graph.changed[0].fields,
            vec![deccy::diff::FieldChange::Title {
                from: "Before".to_string(),
                to: "After".to_string(),
            }]
        );

        // And the marks are only an index over those facts.
        let mut expected_marks = BTreeMap::new();
        expected_marks.insert(added.clone(), Mark::Added);
        expected_marks.insert(removed.clone(), Mark::Removed);
        expected_marks.insert(changed.clone(), Mark::Changed);
        assert_eq!(result.marks, expected_marks);
        assert_eq!(
            result.marks.get(&unchanged),
            None,
            "an id with no difference carries no mark"
        );
    }

    #[test]
    fn computing_a_working_tree_against_itself_reports_no_marks() {
        let store = Store::new("self");
        for (letter, title) in [('k', "First"), ('m', "Second"), ('t', "Third")] {
            store.write(&decision(&id(letter), title));
        }

        let request = DiffRequest {
            from: DiffSide::WorkingTree,
            to: DiffSide::WorkingTree,
        };
        let result = compute(store.path(), &path_var(), &request)
            .unwrap_or_else(|error| panic!("a working tree must compare with itself: {error}"));

        assert_eq!(result.from, DiffSide::WorkingTree);
        assert_eq!(result.to, DiffSide::WorkingTree);
        assert!(
            result.marks.is_empty(),
            "nothing changed: {:?}",
            result.marks
        );
        assert!(result.graph.added.is_empty());
        assert!(result.graph.removed.is_empty());
        assert!(result.graph.changed.is_empty());
        assert_eq!(result.graph.unchanged, 3);
        assert_eq!(result.from_snapshot.len(), 3);
        assert_eq!(result.to_snapshot.len(), 3);
    }

    #[test]
    fn a_revision_side_without_a_repository_is_no_repository() {
        let store = Store::new("no-vcs");
        store.write(&decision(&id('k'), "Only node"));
        assert!(
            !store.path().join(".jj").exists(),
            "the fixture has no jj repo"
        );
        assert!(
            !store.path().join(".git").exists(),
            "the fixture has no git repo"
        );

        let request = DiffRequest {
            from: DiffSide::Revision("HEAD".to_string()),
            to: DiffSide::WorkingTree,
        };
        match compute(store.path(), &path_var(), &request) {
            Err(DiffError::NoRepository) => {}
            other => panic!("a revision side with no repository must be NoRepository: {other:?}"),
        }
    }

    #[test]
    fn a_stray_file_in_nodes_comes_back_as_deccys_own_refusal() {
        let store = Store::new("stray");
        store.write(&decision(&id('k'), "Only node"));
        fs::write(
            store.path().join(".deccy/nodes/stray.txt"),
            b"not a node record\n",
        )
        .expect("write the stray file");

        let request = DiffRequest {
            from: DiffSide::WorkingTree,
            to: DiffSide::WorkingTree,
        };
        let error = match compute(store.path(), &path_var(), &request) {
            Ok(_) => panic!("a stray file in .deccy/nodes must not compute"),
            Err(error) => error,
        };
        let refusal = match &error {
            DiffError::Refusal(refusal) => refusal.clone(),
            other => panic!("a refusal must be carried verbatim, got {other:?}"),
        };
        let rendered = error.to_string();
        assert!(
            rendered.contains(&refusal.to_string()),
            "DiffError's Display must include the refusal's own rendering: {rendered:?}"
        );
        assert!(
            refusal.to_string().contains("stray.txt"),
            "the refusal must name the stray file: {refusal}"
        );
    }

    #[test]
    fn a_git_revision_side_marks_added_removed_and_changed_nodes() {
        if !git_available() {
            println!("skip: git is not on PATH");
            return;
        }
        let store = Store::new("git-marks");
        let unchanged = id('t');
        let removed = id('m');
        let changed = id('p');
        let added = id('k');

        store.write(&decision(&unchanged, "Stays put"));
        store.write(&decision(&removed, "Goes away"));
        store.write(&decision(&changed, "Before"));
        commit_store(store.path(), "the committed store");

        store.write(&decision(&changed, "After"));
        store.write(&decision(&added, "Brand new"));
        fs::remove_file(store.record_path(&removed)).expect("delete the removed node");

        let request = DiffRequest {
            from: DiffSide::Revision("HEAD".to_string()),
            to: DiffSide::WorkingTree,
        };
        let result = compute(store.path(), &path_var(), &request)
            .unwrap_or_else(|error| panic!("HEAD against the working tree: {error}"));

        assert_eq!(result.from, DiffSide::Revision("HEAD".to_string()));
        assert_eq!(result.to, DiffSide::WorkingTree);
        assert_eq!(result.marks.get(&added), Some(&Mark::Added));
        assert_eq!(result.marks.get(&removed), Some(&Mark::Removed));
        assert_eq!(result.marks.get(&changed), Some(&Mark::Changed));
        assert_eq!(result.marks.get(&unchanged), None);
        assert_eq!(
            result.marks.len(),
            3,
            "only the three differing ids are marked"
        );
        assert_eq!(result.graph.unchanged, 1);
        assert!(
            result.from_snapshot.node(&removed).is_some(),
            "the revision side still holds the deleted node"
        );
        assert!(
            result.to_snapshot.node(&removed).is_none(),
            "the working tree no longer holds it"
        );
        assert!(result.to_snapshot.node(&added).is_some());
    }

    #[test]
    fn side_bytes_reads_the_working_tree_and_a_revision_and_never_panics() {
        let store = Store::new("side-bytes");
        let node = id('k');
        store.write(&decision(&node, "Committed title"));
        let relative = format!(".deccy/nodes/{node}.json");
        let committed = fs::read(store.path().join(&relative)).expect("read the record bytes");

        let on_disk = side_bytes(store.path(), None, &DiffSide::WorkingTree, &relative)
            .unwrap_or_else(|error| panic!("the working tree holds {relative}: {error}"));
        assert_eq!(on_disk, committed);

        let missing = side_bytes(
            store.path(),
            None,
            &DiffSide::WorkingTree,
            ".deccy/nodes/nope.json",
        )
        .expect_err("a file that is not on disk must be an Err");
        assert!(
            missing.contains("nope.json"),
            "the Err must carry the cause: {missing}"
        );

        let no_oracle = side_bytes(
            store.path(),
            None,
            &DiffSide::Revision("HEAD".to_string()),
            &relative,
        )
        .expect_err("a revision side without an oracle must be an Err");
        assert!(!no_oracle.is_empty(), "the Err must carry the cause");

        if !git_available() {
            println!("skip: git is not on PATH (revision side)");
            return;
        }
        commit_store(store.path(), "the committed store");
        store.write(&decision(&node, "Working tree title"));

        let oracle = deccy::vcs::open(store.path(), &path_var())
            .expect("open the oracle")
            .expect("the fixture is a git repository");
        let at_head = side_bytes(
            store.path(),
            Some(&oracle),
            &DiffSide::Revision("HEAD".to_string()),
            &relative,
        )
        .unwrap_or_else(|error| panic!("HEAD holds {relative}: {error}"));
        assert_eq!(
            at_head, committed,
            "the revision side reads the committed bytes"
        );
        assert_ne!(
            at_head,
            fs::read(store.path().join(&relative)).expect("working tree bytes"),
            "the working tree has moved on since the commit"
        );

        let absent_at_head = side_bytes(
            store.path(),
            Some(&oracle),
            &DiffSide::Revision("HEAD".to_string()),
            ".deccy/nodes/nope.json",
        )
        .expect_err("a path that is absent at the revision must be an Err");
        assert!(
            !absent_at_head.is_empty(),
            "the Err must carry the oracle's cause"
        );
    }

    #[test]
    fn text_diff_reports_a_pure_addition_with_context_and_line_numbers() {
        let result = text_diff(b"a\nb\n", b"a\nb\nc\n");
        assert_eq!(
            content_lines(&result),
            vec![
                (LineKind::Context, Some(1), Some(1), "a".to_string()),
                (LineKind::Context, Some(2), Some(2), "b".to_string()),
                (LineKind::Added, None, Some(3), "c".to_string()),
            ]
        );
        assert_eq!(hunk_texts(&result), vec!["@@ -1,2 +1,3 @@".to_string()]);
    }

    #[test]
    fn text_diff_reports_a_pure_removal_with_context_and_line_numbers() {
        let result = text_diff(b"a\nb\nc\n", b"a\nc\n");
        assert_eq!(
            content_lines(&result),
            vec![
                (LineKind::Context, Some(1), Some(1), "a".to_string()),
                (LineKind::Removed, Some(2), None, "b".to_string()),
                (LineKind::Context, Some(3), Some(2), "c".to_string()),
            ]
        );
        assert_eq!(hunk_texts(&result), vec!["@@ -1,3 +1,2 @@".to_string()]);
    }

    #[test]
    fn text_diff_keeps_exactly_three_lines_of_context_around_a_replacement() {
        let from: String = (1..=11).map(|line| format!("line{line}\n")).collect();
        let to: String = (1..=11)
            .map(|line| {
                if line == 6 {
                    "line6-changed\n".to_string()
                } else {
                    format!("line{line}\n")
                }
            })
            .collect();

        let result = text_diff(from.as_bytes(), to.as_bytes());
        assert_eq!(
            content_lines(&result),
            vec![
                (LineKind::Context, Some(3), Some(3), "line3".to_string()),
                (LineKind::Context, Some(4), Some(4), "line4".to_string()),
                (LineKind::Context, Some(5), Some(5), "line5".to_string()),
                (LineKind::Removed, Some(6), None, "line6".to_string()),
                (LineKind::Added, None, Some(6), "line6-changed".to_string()),
                (LineKind::Context, Some(7), Some(7), "line7".to_string()),
                (LineKind::Context, Some(8), Some(8), "line8".to_string()),
                (LineKind::Context, Some(9), Some(9), "line9".to_string()),
            ],
            "only three context lines each side of the change"
        );
        assert_eq!(hunk_texts(&result), vec!["@@ -3,7 +3,7 @@".to_string()]);
    }

    #[test]
    fn text_diff_numbers_lines_across_two_separate_hunks() {
        let from: String = (1..=20).map(|line| format!("l{line}\n")).collect();
        let to: String = (1..=20)
            .map(|line| match line {
                3 => "l3-new\n".to_string(),
                17 => "l17-new\n".to_string(),
                other => format!("l{other}\n"),
            })
            .collect();

        let result = text_diff(from.as_bytes(), to.as_bytes());
        assert_eq!(
            all_lines(&result),
            vec![
                (LineKind::Hunk, None, None, "@@ -1,6 +1,6 @@".to_string()),
                (LineKind::Context, Some(1), Some(1), "l1".to_string()),
                (LineKind::Context, Some(2), Some(2), "l2".to_string()),
                (LineKind::Removed, Some(3), None, "l3".to_string()),
                (LineKind::Added, None, Some(3), "l3-new".to_string()),
                (LineKind::Context, Some(4), Some(4), "l4".to_string()),
                (LineKind::Context, Some(5), Some(5), "l5".to_string()),
                (LineKind::Context, Some(6), Some(6), "l6".to_string()),
                (LineKind::Hunk, None, None, "@@ -14,7 +14,7 @@".to_string()),
                (LineKind::Context, Some(14), Some(14), "l14".to_string()),
                (LineKind::Context, Some(15), Some(15), "l15".to_string()),
                (LineKind::Context, Some(16), Some(16), "l16".to_string()),
                (LineKind::Removed, Some(17), None, "l17".to_string()),
                (LineKind::Added, None, Some(17), "l17-new".to_string()),
                (LineKind::Context, Some(18), Some(18), "l18".to_string()),
                (LineKind::Context, Some(19), Some(19), "l19".to_string()),
                (LineKind::Context, Some(20), Some(20), "l20".to_string()),
            ]
        );
    }

    #[test]
    fn text_diff_does_not_invent_an_empty_last_line_without_a_trailing_newline() {
        let result = text_diff(b"a\nb\nc", b"a\nB\nc");
        assert_eq!(
            content_lines(&result),
            vec![
                (LineKind::Context, Some(1), Some(1), "a".to_string()),
                (LineKind::Removed, Some(2), None, "b".to_string()),
                (LineKind::Added, None, Some(2), "B".to_string()),
                (LineKind::Context, Some(3), Some(3), "c".to_string()),
            ]
        );
        assert!(
            content_lines(&result)
                .iter()
                .all(|(_, _, _, text)| !text.is_empty()),
            "a side without a trailing newline has no phantom empty line"
        );
    }

    #[test]
    fn text_diff_of_identical_inputs_adds_and_removes_nothing() {
        let text = b"one\ntwo\nthree\n";
        let result = text_diff(text, text);
        assert!(
            matches!(result, TextDiff::Lines(_)),
            "small valid UTF-8 is a line diff, got {result:?}"
        );
        let lines = content_lines(&result);
        assert!(
            lines
                .iter()
                .all(|(kind, _, _, _)| *kind == LineKind::Context),
            "identical inputs produce no added or removed line: {lines:?}"
        );
        assert!(
            hunk_texts(&result).is_empty(),
            "identical inputs have no hunk"
        );
        for (index, (_, old_no, new_no, _)) in lines.iter().enumerate() {
            assert_eq!(
                (*old_no, *new_no),
                (Some(index + 1), Some(index + 1)),
                "a context line is numbered the same on both sides"
            );
        }
    }

    /// The full-file diff keeps every line of both sides: no hunk headers and no
    /// three-line truncation, with context numbered on both sides all the way to the end.
    #[test]
    fn text_diff_full_keeps_every_line_with_no_hunk_headers() {
        let from: String = (1..=20).map(|line| format!("l{line}\n")).collect();
        let to: String = (1..=20)
            .map(|line| {
                if line == 2 {
                    "l2-new\n".to_string()
                } else {
                    format!("l{line}\n")
                }
            })
            .collect();
        let result = text_diff_full(from.as_bytes(), to.as_bytes());
        let lines = all_lines(&result);
        assert!(
            lines.iter().all(|(kind, _, _, _)| *kind != LineKind::Hunk),
            "the full-file diff has no hunk header: {lines:?}"
        );
        assert_eq!(
            lines.len(),
            21,
            "20 context-or-change lines plus one replacement line: {lines:?}"
        );
        assert_eq!(
            lines[0],
            (LineKind::Context, Some(1), Some(1), "l1".to_string())
        );
        assert_eq!(
            lines[1],
            (LineKind::Removed, Some(2), None, "l2".to_string())
        );
        assert_eq!(
            lines[2],
            (LineKind::Added, None, Some(2), "l2-new".to_string())
        );
        assert_eq!(
            lines.last().unwrap(),
            &(LineKind::Context, Some(20), Some(20), "l20".to_string()),
            "the last line, far past the change, is still there"
        );
    }

    /// Pure insertions, pure removals and replacements number both sides exactly as the
    /// hunk-based diff numbers its content lines.
    #[test]
    fn text_diff_full_numbers_each_kind_like_text_diff() {
        for (from, to) in [
            (&b"a\nb\n"[..], &b"a\nb\nc\n"[..]),
            (&b"a\nb\nc\n"[..], &b"a\nc\n"[..]),
            (&b"a\nb\nc\n"[..], &b"a\nB\nC\n"[..]),
        ] {
            let full = content_lines(&text_diff_full(from, to));
            let hunks = content_lines(&text_diff(from, to));
            assert_eq!(full, hunks, "full and hunk diffs agree on content lines");
        }
    }

    /// Empty and identical sides: all-added, all-removed, both-empty and identical all keep
    /// every line and never invent a line.
    #[test]
    fn text_diff_full_handles_empty_and_identical_sides() {
        assert_eq!(all_lines(&text_diff_full(b"", b"")), vec![]);
        assert_eq!(
            all_lines(&text_diff_full(b"", b"a\nb\n")),
            vec![
                (LineKind::Added, None, Some(1), "a".to_string()),
                (LineKind::Added, None, Some(2), "b".to_string()),
            ]
        );
        assert_eq!(
            all_lines(&text_diff_full(b"a\nb\n", b"")),
            vec![
                (LineKind::Removed, Some(1), None, "a".to_string()),
                (LineKind::Removed, Some(2), None, "b".to_string()),
            ]
        );
        let identical = all_lines(&text_diff_full(b"one\ntwo\n", b"one\ntwo\n"));
        assert_eq!(
            identical,
            vec![
                (LineKind::Context, Some(1), Some(1), "one".to_string()),
                (LineKind::Context, Some(2), Some(2), "two".to_string()),
            ]
        );
    }

    /// CRLF and a lone CR tokenise the same way as the hunk-based diff: the same line texts
    /// (the `\r` of a CRLF kept) and the same numbers.
    #[test]
    fn text_diff_full_tokenizes_crlf_and_lone_cr_like_text_diff() {
        for (from, to) in [
            (&b"a\r\nb\r\n"[..], &b"a\r\nB\r\n"[..]),
            (&b"a\rb\r"[..], &b"a\rB\r"[..]),
            (&b"a\r\nb\n"[..], &b"a\nb\r\n"[..]),
        ] {
            assert_eq!(
                all_lines(&text_diff_full(from, to)),
                content_lines(&text_diff(from, to)),
                "full and hunk diffs tokenise {from:?} -> {to:?} the same way"
            );
        }
    }

    /// The full-file diff classifies binary and oversized sides exactly like the hunk diff.
    #[test]
    fn text_diff_full_classifies_binary_and_oversized_like_text_diff() {
        let binary = [0xff, 0xfe, 0x00];
        assert_eq!(text_diff_full(&binary, b"x\n"), text_diff(&binary, b"x\n"));
        assert_eq!(text_diff_full(b"x\n", &binary), text_diff(b"x\n", &binary));
        let oversized = "x".repeat(MAX_TEXT_BYTES + 1);
        assert_eq!(
            text_diff_full(oversized.as_bytes(), b"x\n"),
            text_diff(oversized.as_bytes(), b"x\n")
        );
        let many_lines = "x\n".repeat(MAX_TEXT_LINES + 1);
        assert_eq!(
            text_diff_full(many_lines.as_bytes(), b"x\n"),
            text_diff(many_lines.as_bytes(), b"x\n")
        );
    }

    #[test]
    fn text_diff_hunk_headers_carry_a_start_and_a_count_on_both_sides() {
        let result = text_diff(b"a\nb\nc\nd\ne\n", b"a\nB\nc\nd\nE\n");
        let headers = hunk_texts(&result);
        assert!(!headers.is_empty(), "a change must carry a hunk header");
        for header in &headers {
            assert_hunk_shape(header);
        }
        match &result {
            TextDiff::Lines(lines) => {
                for line in lines.iter().filter(|line| line.kind == LineKind::Hunk) {
                    assert_eq!(line.old_no, None, "a hunk header belongs to neither side");
                    assert_eq!(line.new_no, None, "a hunk header belongs to neither side");
                }
            }
            other => panic!("expected TextDiff::Lines, got {other:?}"),
        }
    }

    #[test]
    fn text_diff_refuses_invalid_utf8_as_binary() {
        assert_eq!(
            text_diff(b"text\n", &[0xff, 0xfe, 0x00]),
            TextDiff::Binary {
                from_bytes: 5,
                to_bytes: 3
            }
        );
        assert_eq!(
            text_diff(&[0xff, 0xfe, 0x00], b"text\n"),
            TextDiff::Binary {
                from_bytes: 3,
                to_bytes: 5
            }
        );
        assert_eq!(
            text_diff(&[0xff], &[0xfe]),
            TextDiff::Binary {
                from_bytes: 1,
                to_bytes: 1
            }
        );
    }

    #[test]
    fn text_diff_refuses_a_side_over_the_byte_cap() {
        assert_eq!(MAX_TEXT_BYTES, 1024 * 1024);
        let over = vec![b'a'; MAX_TEXT_BYTES + 1];
        assert_eq!(
            text_diff(&over, b"small\n"),
            TextDiff::TooLarge {
                from_bytes: MAX_TEXT_BYTES + 1,
                to_bytes: 6
            }
        );
        assert_eq!(
            text_diff(b"small\n", &over),
            TextDiff::TooLarge {
                from_bytes: 6,
                to_bytes: MAX_TEXT_BYTES + 1
            }
        );

        let at_cap = vec![b'a'; MAX_TEXT_BYTES];
        assert!(
            !matches!(text_diff(&at_cap, &at_cap), TextDiff::TooLarge { .. }),
            "a side exactly at the byte cap is still diffed as text"
        );
    }

    #[test]
    fn text_diff_refuses_a_side_over_the_line_cap() {
        assert_eq!(MAX_TEXT_LINES, 5_000);
        let over = "x\n".repeat(MAX_TEXT_LINES + 1);
        assert_eq!(
            text_diff(over.as_bytes(), b"small\n"),
            TextDiff::TooLarge {
                from_bytes: over.len(),
                to_bytes: 6
            }
        );
        assert_eq!(
            text_diff(b"small\n", over.as_bytes()),
            TextDiff::TooLarge {
                from_bytes: 6,
                to_bytes: over.len()
            }
        );

        let at_cap = "x\n".repeat(MAX_TEXT_LINES);
        assert!(
            !matches!(
                text_diff(at_cap.as_bytes(), at_cap.as_bytes()),
                TextDiff::TooLarge { .. }
            ),
            "a side exactly at the line cap is still diffed as text"
        );
    }

    #[test]
    fn a_side_is_labelled_working_tree_or_by_its_revision() {
        assert_eq!(DiffSide::WorkingTree.label(), "working tree");
        assert_eq!(DiffSide::Revision("HEAD".to_string()).label(), "HEAD");
        assert_eq!(
            DiffSide::Revision("fcfaa14722ac1156fd3a166920b95155bff22b8e".to_string()).label(),
            "fcfaa14722ac1156fd3a166920b95155bff22b8e"
        );
        assert!(
            !DiffSide::WorkingTree.label().contains("Revision"),
            "the working tree label names no revision"
        );
    }

    #[test]
    fn a_refusal_travels_verbatim_and_renders_inside_the_error() {
        let refusal = deccy::refusal::Refusal::new("diff could not load the from side")
            .with_evidence("side: from")
            .with_evidence("root: /tmp/example");
        let error = DiffError::Refusal(refusal.clone());
        assert_eq!(
            error.to_string().contains(&refusal.to_string()),
            true,
            "a DiffError::Refusal must render the refusal's own Display: {error}"
        );
        assert!(
            !DiffError::NoRepository.to_string().is_empty(),
            "every error renders something"
        );
        assert!(
            !DiffError::Io("disk on fire".to_string())
                .to_string()
                .is_empty(),
            "every error renders something"
        );
    }

    #[test]
    fn a_side_that_is_a_directory_is_an_error_rather_than_a_panic() {
        let store = Store::new("side-bytes-dir");
        let error = side_bytes(store.path(), None, &DiffSide::WorkingTree, ".deccy/nodes")
            .expect_err("a directory is not a file to read");
        assert!(!error.is_empty(), "the Err must carry the cause");
    }

    /// A path that exists but is not the store's: one directory above a fixture root.
    struct Outside(PathBuf);

    impl Drop for Outside {
        fn drop(&mut self) {
            let _ = fs::remove_file(&self.0);
        }
    }

    impl Outside {
        /// Write `bytes` next to `root` and remember the path so it is removed on drop.
        fn new(root: &Path, bytes: &[u8]) -> Outside {
            let name = root
                .file_name()
                .and_then(|name| name.to_str())
                .expect("a UTF-8 fixture root name");
            let path = root
                .parent()
                .expect("a fixture root has a parent")
                .join(format!("{name}-outside-secret.txt"));
            fs::write(&path, bytes).expect("write the file outside the root");
            Outside(path)
        }

        fn relative_to_root(&self) -> String {
            format!(
                "../{}",
                self.0
                    .file_name()
                    .and_then(|name| name.to_str())
                    .expect("a UTF-8 file name")
            )
        }

        fn absolute(&self) -> String {
            self.0.to_str().expect("a UTF-8 path").to_string()
        }
    }

    /// Every file under `root` with its bytes, so a test can prove nothing was written.
    fn tree(root: &Path) -> BTreeMap<String, Vec<u8>> {
        let mut entries = BTreeMap::new();
        let mut directories = vec![root.to_path_buf()];
        while let Some(directory) = directories.pop() {
            for entry in fs::read_dir(&directory).expect("list a fixture directory") {
                let path = entry.expect("read a fixture entry").path();
                let metadata = fs::symlink_metadata(&path).expect("inspect a fixture entry");
                if metadata.is_dir() {
                    directories.push(path);
                    continue;
                }
                let key = path
                    .strip_prefix(root)
                    .expect("a fixture entry lives under the root")
                    .to_string_lossy()
                    .to_string();
                entries.insert(key, fs::read(&path).unwrap_or_default());
            }
        }
        entries
    }

    #[test]
    fn side_bytes_never_reads_outside_the_store_root() {
        let store = Store::new("side-bytes-escape");
        store.write(&decision(&id('k'), "Only node"));
        let outside = Outside::new(store.path(), b"top secret\n");

        for path in [outside.relative_to_root(), outside.absolute()] {
            let answer = side_bytes(store.path(), None, &DiffSide::WorkingTree, &path);
            let error = answer
                .err()
                .unwrap_or_else(|| panic!("{path:?} leaves the store root; it must not be read"));
            assert!(
                !error.is_empty(),
                "the Err must carry the cause for {path:?}: {error}"
            );
        }

        #[cfg(unix)]
        {
            let link = store.path().join("escape-link.txt");
            std::os::unix::fs::symlink(&outside.0, &link).expect("link out of the root");
            let error = side_bytes(
                store.path(),
                None,
                &DiffSide::WorkingTree,
                "escape-link.txt",
            )
            .expect_err("a symlink out of the root must not be followed");
            assert!(!error.is_empty(), "the Err must carry the cause: {error}");
        }
    }

    #[test]
    fn a_revision_side_never_reads_outside_the_repository() {
        if !git_available() {
            println!("skip: git is not on PATH");
            return;
        }
        let store = Store::new("side-bytes-escape-revision");
        store.write(&decision(&id('k'), "Only node"));
        let outside = Outside::new(store.path(), b"top secret\n");
        commit_store(store.path(), "the committed store");
        let oracle = deccy::vcs::open(store.path(), &path_var())
            .expect("open the oracle")
            .expect("the fixture is a git repository");

        for path in [outside.relative_to_root(), outside.absolute()] {
            let error = side_bytes(
                store.path(),
                Some(&oracle),
                &DiffSide::Revision("HEAD".to_string()),
                &path,
            )
            .expect_err("a revision side is confined to the repository tree");
            assert!(
                !error.is_empty(),
                "the Err must carry the cause for {path:?}: {error}"
            );
        }
    }

    #[test]
    fn text_diff_refuses_a_side_over_the_line_cap_however_its_lines_end() {
        // The differ walks lines that end at "\n", "\r\n" or a lone "\r"; the cap has to be
        // measured with the same ruler, or a carriage-return side walks straight past it.
        let over = "x\r".repeat(MAX_TEXT_LINES + 1);
        assert_eq!(
            text_diff(over.as_bytes(), b"small\n"),
            TextDiff::TooLarge {
                from_bytes: over.len(),
                to_bytes: 6
            },
            "a side of {} carriage-return-terminated lines is over the line cap",
            MAX_TEXT_LINES + 1
        );
        assert_eq!(
            text_diff(b"small\n", over.as_bytes()),
            TextDiff::TooLarge {
                from_bytes: 6,
                to_bytes: over.len()
            },
            "either side being over the cap refuses the whole comparison"
        );

        let at_cap = "x\r".repeat(MAX_TEXT_LINES);
        assert!(
            !matches!(
                text_diff(at_cap.as_bytes(), at_cap.as_bytes()),
                TextDiff::TooLarge { .. }
            ),
            "a carriage-return side exactly at the line cap is still diffed as text"
        );
        let crlf_at_cap = "x\r\n".repeat(MAX_TEXT_LINES);
        assert!(
            !matches!(
                text_diff(crlf_at_cap.as_bytes(), crlf_at_cap.as_bytes()),
                TextDiff::TooLarge { .. }
            ),
            "a CRLF pair is one terminator, so a side at the line cap is still diffed as text"
        );
    }

    #[test]
    fn text_diff_into_an_empty_side_spells_its_hunk_from_zero() {
        let added = text_diff(b"", b"a\n");
        assert_eq!(
            all_lines(&added),
            vec![
                (LineKind::Hunk, None, None, "@@ -0,0 +1,1 @@".to_string()),
                (LineKind::Added, None, Some(1), "a".to_string()),
            ],
            "an insertion into an empty side numbers its hunk from zero"
        );

        let removed = text_diff(b"a\n", b"");
        assert_eq!(
            all_lines(&removed),
            vec![
                (LineKind::Hunk, None, None, "@@ -1,1 +0,0 @@".to_string()),
                (LineKind::Removed, Some(1), None, "a".to_string()),
            ],
            "a deletion to an empty side numbers its hunk from zero on the other side"
        );
    }

    #[test]
    fn text_diff_of_two_empty_sides_is_an_empty_line_diff() {
        assert_eq!(
            text_diff(b"", b""),
            TextDiff::Lines(Vec::new()),
            "two empty sides are text, and they hold no line at all"
        );
    }

    #[test]
    fn text_diff_calls_a_side_that_is_both_binary_and_oversized_binary() {
        let over_and_invalid: Vec<u8> = std::iter::repeat_n(0xffu8, MAX_TEXT_BYTES + 1).collect();
        assert_eq!(
            text_diff(&over_and_invalid, b"small\n"),
            TextDiff::Binary {
                from_bytes: MAX_TEXT_BYTES + 1,
                to_bytes: 6
            },
            "a side that is not text is binary however large it is"
        );
        assert_eq!(
            text_diff(b"small\n", &over_and_invalid),
            TextDiff::Binary {
                from_bytes: 6,
                to_bytes: MAX_TEXT_BYTES + 1
            }
        );
    }

    #[test]
    fn text_diff_keeps_the_carriage_return_that_makes_a_crlf_line_different() {
        let result = text_diff(b"a\r\nb\r\n", b"a\nb\n");
        assert_eq!(
            content_lines(&result),
            vec![
                (LineKind::Removed, Some(1), None, "a\r".to_string()),
                (LineKind::Removed, Some(2), None, "b\r".to_string()),
                (LineKind::Added, None, Some(1), "a".to_string()),
                (LineKind::Added, None, Some(2), "b".to_string()),
            ],
            "a CRLF side and an LF side are different lines, terminator and all"
        );
        assert_eq!(hunk_texts(&result), vec!["@@ -1,2 +1,2 @@".to_string()]);
    }

    #[test]
    fn text_diff_keeps_the_context_it_has_at_the_edges_of_a_side() {
        let from: String = (1..=10).map(|line| format!("l{line}\n")).collect();

        let mut head_lines: Vec<String> = (1..=10).map(|line| format!("l{line}\n")).collect();
        head_lines[0] = "first-changed\n".to_string();
        let head = text_diff(from.as_bytes(), head_lines.concat().as_bytes());
        assert_eq!(
            all_lines(&head),
            vec![
                (LineKind::Hunk, None, None, "@@ -1,4 +1,4 @@".to_string()),
                (LineKind::Removed, Some(1), None, "l1".to_string()),
                (LineKind::Added, None, Some(1), "first-changed".to_string()),
                (LineKind::Context, Some(2), Some(2), "l2".to_string()),
                (LineKind::Context, Some(3), Some(3), "l3".to_string()),
                (LineKind::Context, Some(4), Some(4), "l4".to_string()),
            ],
            "a change on the first line keeps the three context lines that follow it"
        );

        let mut tail_lines: Vec<String> = (1..=10).map(|line| format!("l{line}\n")).collect();
        tail_lines[9] = "last-changed\n".to_string();
        let tail = text_diff(from.as_bytes(), tail_lines.concat().as_bytes());
        assert_eq!(
            all_lines(&tail),
            vec![
                (LineKind::Hunk, None, None, "@@ -7,4 +7,4 @@".to_string()),
                (LineKind::Context, Some(7), Some(7), "l7".to_string()),
                (LineKind::Context, Some(8), Some(8), "l8".to_string()),
                (LineKind::Context, Some(9), Some(9), "l9".to_string()),
                (LineKind::Removed, Some(10), None, "l10".to_string()),
                (LineKind::Added, None, Some(10), "last-changed".to_string()),
            ],
            "a change on the last line keeps the three context lines before it"
        );
    }

    #[test]
    fn a_trailing_newline_change_is_a_changed_last_line_not_a_silent_one() {
        let result = text_diff(b"a\nb\n", b"a\nb");
        assert_eq!(
            all_lines(&result),
            vec![
                (LineKind::Hunk, None, None, "@@ -1,2 +1,2 @@".to_string()),
                (LineKind::Context, Some(1), Some(1), "a".to_string()),
                (LineKind::Removed, Some(2), None, "b".to_string()),
                (LineKind::Added, None, Some(2), "b".to_string()),
            ],
            "a lost trailing newline is a real change of the last line"
        );
        assert!(
            all_lines(&result)
                .iter()
                .all(|(_, _, _, text)| !text.starts_with('\\')),
            "no \\ No newline at end of file marker is ever emitted"
        );
    }

    #[test]
    fn a_revision_that_names_nothing_comes_back_as_deccys_own_refusal() {
        if !git_available() {
            println!("skip: git is not on PATH");
            return;
        }
        let store = Store::new("revision-nope");
        store.write(&decision(&id('k'), "Only node"));
        commit_store(store.path(), "the committed store");

        let request = DiffRequest {
            from: DiffSide::Revision("nope".to_string()),
            to: DiffSide::WorkingTree,
        };
        let error = compute(store.path(), &path_var(), &request)
            .expect_err("a revision that names nothing cannot be loaded");
        let refusal = match &error {
            DiffError::Refusal(refusal) => refusal,
            other => panic!("a refusal must be carried verbatim, got {other:?}"),
        };
        assert!(
            refusal.to_string().contains("nope"),
            "the refusal must name the revision that does not exist: {refusal}"
        );
        assert!(
            error.to_string().contains(&refusal.to_string()),
            "DiffError's Display must include the refusal's own rendering: {error}"
        );

        let oracle = deccy::vcs::open(store.path(), &path_var())
            .expect("open the oracle")
            .expect("the fixture is a git repository");
        let bytes = side_bytes(
            store.path(),
            Some(&oracle),
            &DiffSide::Revision("nope".to_string()),
            ".deccy/nodes/nope.json",
        )
        .expect_err("a file at a revision that does not exist cannot be read");
        assert!(
            bytes.contains("nope"),
            "the Err must carry the cause: {bytes}"
        );
    }

    #[test]
    fn the_same_revision_on_both_sides_reports_no_marks() {
        if !git_available() {
            println!("skip: git is not on PATH");
            return;
        }
        let store = Store::new("same-revision");
        store.write(&decision(&id('k'), "First"));
        store.write(&decision(&id('m'), "Second"));
        commit_store(store.path(), "the committed store");

        let request = DiffRequest {
            from: DiffSide::Revision("HEAD".to_string()),
            to: DiffSide::Revision("HEAD".to_string()),
        };
        let result = compute(store.path(), &path_var(), &request)
            .unwrap_or_else(|error| panic!("HEAD against itself: {error}"));

        assert_eq!(result.from, DiffSide::Revision("HEAD".to_string()));
        assert_eq!(result.to, DiffSide::Revision("HEAD".to_string()));
        assert!(
            result.marks.is_empty(),
            "nothing changed: {:?}",
            result.marks
        );
        assert_eq!(result.graph.unchanged, 2);
        assert_eq!(result.from_snapshot.len(), 2);
        assert_eq!(result.to_snapshot.len(), 2);
    }

    #[test]
    fn an_empty_store_side_is_a_valid_side_with_no_nodes() {
        let store = Store::new("empty-store");
        let request = DiffRequest {
            from: DiffSide::WorkingTree,
            to: DiffSide::WorkingTree,
        };
        let result = compute(store.path(), &path_var(), &request)
            .unwrap_or_else(|error| panic!("an empty store is still a side: {error}"));
        assert!(result.marks.is_empty());
        assert_eq!(result.graph.unchanged, 0);
        assert!(result.from_snapshot.is_empty());
        assert!(result.to_snapshot.is_empty());

        let mut to = deccy::diff::Snapshot::new();
        to.insert(decision(&id('k'), "Brand new"))
            .expect("insert a node into a snapshot");
        let result = from_snapshots(
            DiffSide::Revision("HEAD".to_string()),
            DiffSide::WorkingTree,
            &deccy::diff::Snapshot::new(),
            &to,
        );
        assert_eq!(result.marks.get(&id('k')), Some(&Mark::Added));
        assert_eq!(result.marks.len(), 1, "only the added id is marked");
    }

    #[test]
    fn a_revision_that_holds_no_nodes_is_refused_rather_than_guessed() {
        if !git_available() {
            println!("skip: git is not on PATH");
            return;
        }
        let store = Store::new("bare-revision");
        fs::write(store.path().join("note.txt"), b"no store in this commit\n")
            .expect("write the note");
        git(store.path(), &["init", "--initial-branch=main", "."]);
        git(store.path(), &["add", "note.txt"]);
        git(
            store.path(),
            &["commit", "-m", "a commit that holds no store"],
        );

        let request = DiffRequest {
            from: DiffSide::Revision("HEAD".to_string()),
            to: DiffSide::Revision("HEAD".to_string()),
        };
        let error = compute(store.path(), &path_var(), &request)
            .expect_err("a revision with no .deccy/nodes cannot be a side");
        let refusal = match &error {
            DiffError::Refusal(refusal) => refusal,
            other => panic!("a refusal must be carried verbatim, got {other:?}"),
        };
        assert!(
            refusal.to_string().contains(".deccy/nodes"),
            "the refusal must name what the revision lacks: {refusal}"
        );
    }

    #[test]
    fn a_store_root_that_does_not_exist_is_a_refusal_not_a_panic() {
        let missing = env::temp_dir().join(format!(
            "deccy-gui-diff-engine-missing-{}-{}",
            std::process::id(),
            NEXT_STORE.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&missing);
        assert!(!missing.exists(), "the fixture root must not exist");

        let request = DiffRequest {
            from: DiffSide::WorkingTree,
            to: DiffSide::WorkingTree,
        };
        match compute(&missing, &path_var(), &request) {
            Err(DiffError::Refusal(refusal)) => assert!(
                !refusal.to_string().is_empty(),
                "a refusal renders its own reason"
            ),
            other => panic!("a missing root must be a refusal, got {other:?}"),
        }
        let error = side_bytes(&missing, None, &DiffSide::WorkingTree, "x.json")
            .expect_err("nothing can be read from a root that does not exist");
        assert!(!error.is_empty(), "the Err must carry the cause");
    }

    #[test]
    fn diff_error_io_names_the_cause_it_carries() {
        let rendered = DiffError::Io("disk on fire".to_string()).to_string();
        assert!(
            rendered.contains("disk on fire"),
            "the Io rendering must carry the cause it was given: {rendered:?}"
        );
        let no_repository = DiffError::NoRepository.to_string();
        assert!(
            no_repository.contains(".jj") && no_repository.contains(".git"),
            "the NoRepository rendering must say what it looked for: {no_repository:?}"
        );
    }

    #[test]
    fn computing_and_reading_sides_writes_nothing_to_the_store() {
        let store = Store::new("no-writes");
        let node = id('k');
        store.write(&decision(&node, "Only node"));
        let relative = format!(".deccy/nodes/{node}.json");

        let before = tree(store.path());
        assert!(
            before.contains_key(&relative),
            "the fixture really holds the record: {:?}",
            before.keys().collect::<Vec<_>>()
        );

        let request = DiffRequest {
            from: DiffSide::WorkingTree,
            to: DiffSide::WorkingTree,
        };
        compute(store.path(), &path_var(), &request)
            .unwrap_or_else(|error| panic!("a working tree must compare with itself: {error}"));
        side_bytes(store.path(), None, &DiffSide::WorkingTree, &relative)
            .unwrap_or_else(|error| panic!("the working tree holds {relative}: {error}"));
        side_bytes(
            store.path(),
            None,
            &DiffSide::Revision("HEAD".to_string()),
            &relative,
        )
        .expect_err("there is no repository to read a revision from");

        assert_eq!(
            before,
            tree(store.path()),
            "reading two sides writes nothing to the store or the working tree"
        );
    }

    // ---------------------------------------------------------------------------------------
    // Judge round 2 — adversarial re-review of the two fixes.
    // ---------------------------------------------------------------------------------------

    /// Every shape of path that is not made only of ordinary components is refused before any
    /// file is touched, whichever way the escape is spelled.
    #[test]
    fn side_bytes_refuses_every_path_shape_that_is_not_ordinary_components() {
        let store = Store::new("judge2-shapes");
        let root = store.path();
        let outside = Outside::new(root, b"top secret\n");

        // A real directory inside the root, so a refused `..` shape has something to walk into.
        fs::create_dir_all(root.join("a/b")).expect("make a/b");
        fs::write(root.join("a/b/inside.txt"), b"inside\n").expect("write inside");

        let shapes = vec![
            String::new(),
            ".".to_string(),
            "..".to_string(),
            "./".to_string(),
            "../".to_string(),
            "/".to_string(),
            "//".to_string(),
            "/etc/passwd".to_string(),
            outside.absolute(),
            outside.relative_to_root(),
            "a/../b/inside.txt".to_string(),
            "a/../../b".to_string(),
            "a/./../b/inside.txt".to_string(),
            "a//../../b".to_string(),
            "a/..".to_string(),
            "a/b/../../..".to_string(),
            "./a/b/inside.txt".to_string(),
            "a/./../../etc/passwd".to_string(),
            "a/b/../../../etc/passwd".to_string(),
        ];
        for path in &shapes {
            let answer = side_bytes(root, None, &DiffSide::WorkingTree, path);
            assert!(
                answer.is_err(),
                "{path:?} is not a relative path of ordinary components; it must not be read, got {:?}",
                answer.as_ref().map(|bytes| bytes.len())
            );
        }

        // The ordinary path beside them still reads, so the refusals are not blanket refusals.
        assert_eq!(
            side_bytes(root, None, &DiffSide::WorkingTree, "a/b/inside.txt"),
            Ok(b"inside\n".to_vec()),
            "an ordinary nested path still reads"
        );
    }

    /// Every symlink is refused — as the final component, as a middle directory, when its target
    /// is inside the root, when it is a chain, and when it is named with a trailing slash.
    #[cfg(unix)]
    #[test]
    fn side_bytes_refuses_every_symlink_however_it_is_reached() {
        let store = Store::new("judge2-symlinks");
        let root = store.path();
        let outside = Outside::new(root, b"top secret\n");
        let name = root
            .file_name()
            .and_then(|name| name.to_str())
            .expect("a UTF-8 fixture root name");
        let outside_dir = root
            .parent()
            .expect("a fixture root has a parent")
            .join(format!("{name}-outside-dir"));

        fs::create_dir_all(root.join("a/real")).expect("make a/real");
        fs::write(root.join("a/real/inside.txt"), b"inside\n").expect("write inside");
        fs::write(root.join("a/plain.txt"), b"plain\n").expect("write plain");
        fs::create_dir_all(&outside_dir).expect("make the outside directory");
        fs::write(outside_dir.join("secret.txt"), b"top secret\n").expect("write the secret");

        // 1. a link out of the root, as the final component
        std::os::unix::fs::symlink(&outside.0, root.join("link-out.txt")).expect("link out");
        // 2. a link out of the root, as a middle directory
        std::os::unix::fs::symlink(&outside_dir, root.join("a/link-dir"))
            .expect("link a directory");
        // 3. a link whose target is inside the root
        std::os::unix::fs::symlink(root.join("a/plain.txt"), root.join("link-in.txt"))
            .expect("link inside");
        // 4. a chain of links whose last hop leaves the root
        std::os::unix::fs::symlink(root.join("link-out.txt"), root.join("link-chain.txt"))
            .expect("chain a link");
        // 5. a link to a directory inside the root, used as a middle component
        std::os::unix::fs::symlink(root.join("a/real"), root.join("a/link-inside-dir"))
            .expect("link an inside directory");

        for path in [
            "link-out.txt",
            "link-out.txt/",
            "a/link-dir/secret.txt",
            "a/link-dir",
            "link-in.txt",
            "link-chain.txt",
            "a/link-inside-dir/inside.txt",
        ] {
            let answer = side_bytes(root, None, &DiffSide::WorkingTree, path);
            assert!(
                answer.is_err(),
                "{path:?} names a symlink and must be refused, not followed; got {:?}",
                answer.as_ref().map(|bytes| bytes.len())
            );
        }

        // The plain files beside the links are untouched by the refusal.
        assert_eq!(
            side_bytes(root, None, &DiffSide::WorkingTree, "a/plain.txt"),
            Ok(b"plain\n".to_vec()),
            "a plain file beside a link still reads"
        );
        assert_eq!(
            side_bytes(root, None, &DiffSide::WorkingTree, "a/real/inside.txt"),
            Ok(b"inside\n".to_vec()),
            "a plain nested file still reads"
        );

        let _ = fs::remove_dir_all(&outside_dir);
    }

    /// Ordinary repository-relative paths keep working, including the shapes Rust's component
    /// iterator normalises away, and the walk stays inside the root.
    #[test]
    fn side_bytes_still_reads_ordinary_paths_however_they_are_spelled() {
        let store = Store::new("judge2-ordinary");
        let root = store.path();

        let mut parts = vec!["a".to_string()];
        let mut deep = root.join("a");
        for level in 0..40 {
            let name = format!("d{level}");
            deep = deep.join(&name);
            parts.push(name);
        }
        fs::create_dir_all(&deep).expect("make the deep tree");
        fs::write(deep.join("leaf.txt"), b"leaf\n").expect("write the leaf");
        parts.push("leaf.txt".to_string());
        let relative = parts.join("/");
        let rest = relative.trim_start_matches("a/").to_string();

        assert_eq!(
            side_bytes(root, None, &DiffSide::WorkingTree, &relative),
            Ok(b"leaf\n".to_vec()),
            "a deep ordinary path reads"
        );

        // `Components` normalises an interior `.` and a doubled separator away, so these name
        // the very same file inside the root and must read it.
        for path in [
            format!("a/./{rest}"),
            format!("a//{rest}"),
            format!("a//./{rest}"),
            relative.replace('/', "//"),
        ] {
            assert_eq!(
                side_bytes(root, None, &DiffSide::WorkingTree, &path),
                Ok(b"leaf\n".to_vec()),
                "{path:?} names the same file inside the root and must read it"
            );
        }

        // A trailing separator names no file at all: the leaf is a file, so this is an Err.
        assert!(
            side_bytes(root, None, &DiffSide::WorkingTree, &format!("{relative}/")).is_err(),
            "a file named with a trailing separator is not a file to read"
        );
    }

    /// Nothing a caller can hand `side_bytes` makes it panic; every odd input comes back `Err`.
    #[test]
    fn side_bytes_answers_an_error_rather_than_a_panic_for_every_odd_input() {
        let store = Store::new("judge2-odd");
        let root = store.path();
        fs::create_dir_all(root.join("a")).expect("make a");
        fs::write(root.join("a/file.txt"), b"file\n").expect("write file");

        let very_deep = vec!["a"; 10_000].join("/");
        let long_name = "a".repeat(5_000);
        let nul = "a\0b";

        for path in [
            very_deep.as_str(),
            long_name.as_str(),
            nul,
            "a/file.txt/leaf", // a component that is a regular file where a directory is asked for
            "a/missing.txt",   // a plain missing file
            "a",               // a directory
            "a/",              // a directory named with a trailing separator
            "a/file.txt/",     // a file named with a trailing separator
            "...",             // a legitimate ordinary name that simply does not exist
            " nodes",
        ] {
            let answer = side_bytes(root, None, &DiffSide::WorkingTree, path);
            assert!(
                answer.is_err(),
                "{path:?} must be an Err and never a panic or a read"
            );
        }

        // The file beside them still reads, so the module is not refusing everything.
        assert_eq!(
            side_bytes(root, None, &DiffSide::WorkingTree, "a/file.txt"),
            Ok(b"file\n".to_vec()),
            "an ordinary file still reads"
        );
    }

    /// A root that is itself not canonical — a symlink, a trailing separator, or a path holding a
    /// `..` — still confines the walk to the tree it names.
    #[cfg(unix)]
    #[test]
    fn side_bytes_confines_a_root_that_is_not_canonical() {
        let store = Store::new("judge2-root");
        let root = store.path();
        let outside = Outside::new(root, b"top secret\n");

        fs::create_dir_all(root.join("a/b")).expect("make a/b");
        fs::write(root.join("a/b/inside.txt"), b"inside\n").expect("write inside");

        // A root that is a symlink to the store: the walk inspects the components *under* the
        // root, never the root itself, so this must read the store and still refuse escapes.
        let link_root = root
            .parent()
            .expect("a fixture root has a parent")
            .join(format!(
                "{}-root-link",
                root.file_name().and_then(|n| n.to_str()).expect("utf8")
            ));
        let _ = fs::remove_file(&link_root);
        std::os::unix::fs::symlink(root, &link_root).expect("link the root");

        // A root spelled with a trailing separator, and one spelled through a `..` component.
        let trailing = format!("{}/", root.display());
        let through_parent = root.join("a").join("..");

        for candidate in [
            link_root.as_path(),
            Path::new(&trailing),
            through_parent.as_path(),
        ] {
            assert_eq!(
                side_bytes(candidate, None, &DiffSide::WorkingTree, "a/b/inside.txt"),
                Ok(b"inside\n".to_vec()),
                "{} still reads the store it names",
                candidate.display()
            );
            for escape in [outside.relative_to_root(), outside.absolute()] {
                assert!(
                    side_bytes(candidate, None, &DiffSide::WorkingTree, &escape).is_err(),
                    "{} must still refuse {escape:?}",
                    candidate.display()
                );
            }
        }

        let _ = fs::remove_file(&link_root);
    }

    /// A store-controlled path that names a FIFO must not be able to hang the reader: the walk
    /// has to refuse a path that is not a regular file rather than block in `open`.
    #[cfg(unix)]
    #[test]
    fn side_bytes_refuses_a_fifo_rather_than_blocking_on_it() {
        use std::sync::mpsc;
        use std::time::Duration;

        let store = Store::new("judge2-fifo");
        let root = store.path().to_path_buf();
        fs::write(root.join("plain.txt"), b"plain\n").expect("write a plain file");

        let fifo = root.join("pipe");
        let made = Command::new("mkfifo").arg(&fifo).output();
        match made {
            Ok(output) if output.status.success() => {}
            _ => {
                println!("skip: this machine cannot make a FIFO");
                return;
            }
        }

        let (sender, receiver) = mpsc::channel();
        let walked = root.clone();
        std::thread::spawn(move || {
            let answer = side_bytes(&walked, None, &DiffSide::WorkingTree, "pipe");
            let _ = sender.send(answer.map(|bytes| bytes.len()));
        });

        match receiver.recv_timeout(Duration::from_secs(10)) {
            Ok(Ok(bytes)) => panic!("a FIFO is not a file to read, yet {bytes} bytes came back"),
            Ok(Err(_)) => {}
            Err(mpsc::RecvTimeoutError::Timeout) => panic!(
                "side_bytes blocked forever on a FIFO: a store-controlled path must not be able \
                 to hang the reader"
            ),
            Err(mpsc::RecvTimeoutError::Disconnected) => panic!("the reading thread went away"),
        }

        // The plain file beside the FIFO still reads.
        assert_eq!(
            side_bytes(&root, None, &DiffSide::WorkingTree, "plain.txt"),
            Ok(b"plain\n".to_vec()),
            "an ordinary file still reads"
        );
    }

    /// Every string over a small alphabet, so `line_count` can be held against `similar`'s own
    /// tokenizer on every arrangement of `\n`, `\r`, `\r\n`, a lone `\r` and a multibyte char.
    fn strings_over(alphabet: &[char], longest: usize) -> Vec<String> {
        let mut all = vec![String::new()];
        let mut frontier = vec![String::new()];
        for _ in 0..longest {
            let mut next = Vec::new();
            for base in &frontier {
                for letter in alphabet {
                    let mut grown = base.clone();
                    grown.push(*letter);
                    next.push(grown);
                }
            }
            all.extend(next.iter().cloned());
            frontier = next;
        }
        all
    }

    /// `line_count` is the very ruler `similar`'s own line tokenizer measures with.
    #[test]
    fn line_count_is_the_same_ruler_similar_tokenizes_lines_with() {
        use similar::DiffableStr;

        let mut samples = strings_over(&['a', '\r', '\n', 'é'], 5);
        samples.extend(
            [
                "",
                "\n",
                "\r",
                "\r\n",
                "\r\r\n",
                "a",
                "a\n",
                "a\r",
                "a\r\n",
                "a\r\rb",
                "a\n\n",
                "a\r\n\r\n",
                "a\r\r\n",
                "\r\n\r",
                "\n\r",
                "first\nsecond\rthird\r\nfourth\nlast",
                "é\r\n日本\r",
                "日本\r\n",
                "x\r".repeat(3).as_str(),
                "x\n".repeat(3).as_str(),
                "x\r\n".repeat(3).as_str(),
            ]
            .iter()
            .map(|text| text.to_string()),
        );

        for text in &samples {
            assert_eq!(
                super::line_count(text),
                text.tokenize_lines().len(),
                "line_count must equal similar's own token count for {text:?}"
            );
        }
    }

    /// The cap gate itself is the differ's ruler: over exactly when `similar` sees more lines.
    #[test]
    fn the_text_cap_is_measured_with_the_differs_own_ruler() {
        use similar::DiffableStr;

        let mut samples = strings_over(&['a', '\r', '\n', 'é'], 4);
        for terminator in ["\n", "\r", "\r\n", "\r\r\n"] {
            samples.push(format!("x{terminator}").repeat(MAX_TEXT_LINES));
            samples.push(format!("x{terminator}").repeat(MAX_TEXT_LINES + 1));
            samples.push(format!("x{terminator}").repeat(MAX_TEXT_LINES - 1) + "x");
            samples.push(format!("x{terminator}").repeat(MAX_TEXT_LINES) + "x");
        }

        for text in &samples {
            assert_eq!(
                super::over_text_cap(text),
                text.len() > MAX_TEXT_BYTES || text.tokenize_lines().len() > MAX_TEXT_LINES,
                "the cap gate must agree with similar's own ruler for a {}-byte side",
                text.len()
            );
        }
    }

    /// The line cap stays exact for every way a line can end: a side of exactly the cap is text,
    /// one line more is refused, and a final line with no terminator still counts.
    #[test]
    fn text_diff_keeps_the_line_cap_exact_for_every_way_a_line_can_end() {
        for terminator in ["\n", "\r", "\r\n"] {
            let at_cap = format!("x{terminator}").repeat(MAX_TEXT_LINES);
            let over_cap = format!("x{terminator}").repeat(MAX_TEXT_LINES + 1);
            // The same number of lines, the last one carrying no terminator at all.
            let at_cap_bare_last = format!("x{terminator}").repeat(MAX_TEXT_LINES - 1) + "x";
            // One line more, the last one carrying no terminator at all.
            let over_cap_bare_last = format!("x{terminator}").repeat(MAX_TEXT_LINES) + "x";

            assert!(
                !matches!(
                    text_diff(at_cap.as_bytes(), at_cap.as_bytes()),
                    TextDiff::TooLarge { .. }
                ),
                "a {terminator:?}-ended side of exactly {MAX_TEXT_LINES} lines is still text"
            );
            assert!(
                !matches!(
                    text_diff(at_cap_bare_last.as_bytes(), at_cap_bare_last.as_bytes()),
                    TextDiff::TooLarge { .. }
                ),
                "a {terminator:?}-ended side of {MAX_TEXT_LINES} lines whose last line is bare is still text"
            );
            assert_eq!(
                text_diff(over_cap.as_bytes(), b"small\n"),
                TextDiff::TooLarge {
                    from_bytes: over_cap.len(),
                    to_bytes: 6
                },
                "a {terminator:?}-ended side of {} lines is over the cap",
                MAX_TEXT_LINES + 1
            );
            assert_eq!(
                text_diff(b"small\n", over_cap_bare_last.as_bytes()),
                TextDiff::TooLarge {
                    from_bytes: 6,
                    to_bytes: over_cap_bare_last.len()
                },
                "a {terminator:?}-ended side of {} lines whose last line is bare is over the cap",
                MAX_TEXT_LINES + 1
            );
        }
    }

    /// For every fixture the suite already diffs, the fix changed nothing: a newline-only side
    /// counts the same under the old `str::lines()` ruler and the new one, so `text_diff`'s
    /// verdict and output are unchanged.
    #[test]
    fn the_line_cap_fix_leaves_every_existing_fixture_alone() {
        for text in [
            "",
            "a\n",
            "a\nb",
            "a\nb\n",
            "a\nb\nc",
            "a\nb\nc\n",
            "a\nc\n",
            "a\nB\nc",
            "a\nb\nc\nd\ne\n",
            "a\nB\nc\nd\nE\n",
            "one\ntwo\nthree\n",
            "text\n",
            "small\n",
            "no store in this commit\n",
            "not a node record\n",
            "top secret\n",
            "a\r\nb\r\n",
        ] {
            assert_eq!(
                super::line_count(text),
                text.lines().count(),
                "a newline-only fixture must count the same under both rulers: {text:?}"
            );
        }
    }

    // ---------------------------------------------------------------------------------------
    // Judge round 3 — adversarial re-review of the round-2 regular-file fix.
    // ---------------------------------------------------------------------------------------

    /// Run `work` on another thread and answer within ten seconds.
    ///
    /// A store-controlled path must never be able to hang the reader, so every refusal below is
    /// asserted under a deadline rather than trusted to come back.
    fn within_ten_seconds<T: Send + 'static>(
        label: &str,
        work: impl FnOnce() -> T + Send + 'static,
    ) -> T {
        use std::sync::mpsc;
        use std::time::Duration;

        let (sender, receiver) = mpsc::channel();
        std::thread::spawn(move || {
            let _ = sender.send(work());
        });
        match receiver.recv_timeout(Duration::from_secs(10)) {
            Ok(value) => value,
            Err(mpsc::RecvTimeoutError::Timeout) => panic!(
                "side_bytes blocked for ten seconds on {label}: a store-controlled path must not \
                 be able to hang the reader"
            ),
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                panic!("the reading thread for {label} went away")
            }
        }
    }

    /// The `could not read <path>: cause: <reason>` shape every refusal keeps.
    fn assert_refusal_shape(label: &str, error: &str) {
        assert!(
            error.starts_with("could not read "),
            "{label}: an Err must keep the could-not-read shape: {error}"
        );
        assert!(
            error.contains(": cause: "),
            "{label}: an Err must name its cause: {error}"
        );
    }

    /// Every entry that is not a regular file is refused wherever it sits — as the final
    /// component, as an intermediate one, behind a trailing separator or a trailing dot, and
    /// through a symlink — and none of them is ever opened, so none of them can block.
    #[cfg(unix)]
    #[test]
    fn side_bytes_refuses_every_entry_that_is_not_a_regular_file_wherever_it_sits() {
        use std::os::unix::fs::symlink;
        use std::os::unix::net::UnixListener;

        let store = Store::new("judge3-kinds");
        let root = store.path().to_path_buf();
        fs::create_dir_all(root.join("a/b")).expect("make a/b");
        fs::write(root.join("a/b/inside.txt"), b"inside\n").expect("write inside");
        fs::write(root.join("plain.txt"), b"plain\n").expect("write plain");

        let fifo = root.join("pipe");
        let made = Command::new("mkfifo").arg(&fifo).output();
        if !made.map(|output| output.status.success()).unwrap_or(false) {
            println!("skip: this machine cannot make a FIFO");
            return;
        }
        let _listener = UnixListener::bind(root.join("sock")).expect("bind a unix socket");
        let device = root.join("dev-null");
        let has_device = Command::new("mknod")
            .arg(&device)
            .arg("c")
            .arg("1")
            .arg("3")
            .output()
            .map(|output| output.status.success())
            .unwrap_or(false);

        symlink(&fifo, root.join("link-pipe")).expect("link the fifo");
        symlink(root.join("sock"), root.join("link-sock")).expect("link the socket");
        symlink(root.join("a/b"), root.join("link-dir")).expect("link a directory");
        symlink(root.join("nowhere"), root.join("link-dangling")).expect("link nothing");

        let mut shapes = vec![
            // a FIFO: as the final component, behind a trailing separator, and as a directory
            "pipe".to_string(),
            "pipe/".to_string(),
            "pipe/inner.txt".to_string(),
            "pipe/a/b.txt".to_string(),
            // a socket, in the same three positions
            "sock".to_string(),
            "sock/".to_string(),
            "sock/inner.txt".to_string(),
            // a directory where a file is asked for, however it is spelled
            "a".to_string(),
            "a/".to_string(),
            "a/.".to_string(),
            // a regular file where a directory is asked for
            "plain.txt/inner.txt".to_string(),
            "plain.txt/inner/deeper.txt".to_string(),
            // a symlink to any of them, and one that dangles
            "link-pipe".to_string(),
            "link-pipe/".to_string(),
            "link-pipe/inner.txt".to_string(),
            "link-sock".to_string(),
            "link-dir".to_string(),
            "link-dir/inside.txt".to_string(),
            "link-dangling".to_string(),
            "link-dangling/".to_string(),
            // a regular file named with a trailing separator or a trailing dot: the walk proves
            // it is a file and the kernel refuses to open it as one
            "plain.txt/".to_string(),
            "plain.txt/.".to_string(),
        ];
        if has_device {
            shapes.push("dev-null".to_string());
            shapes.push("dev-null/".to_string());
            shapes.push("dev-null/inner.txt".to_string());
        }

        for path in &shapes {
            let walked = root.clone();
            let asked = path.clone();
            let answer = within_ten_seconds(path, move || {
                side_bytes(&walked, None, &DiffSide::WorkingTree, &asked)
            });
            match answer {
                Ok(bytes) => panic!(
                    "{path:?} is not a regular file to read, yet {} bytes came back",
                    bytes.len()
                ),
                Err(error) => assert_refusal_shape(path, &error),
            }
        }

        // The plain files beside them are untouched by the refusals.
        assert_eq!(
            side_bytes(&root, None, &DiffSide::WorkingTree, "plain.txt"),
            Ok(b"plain\n".to_vec()),
            "a plain file still reads"
        );
        assert_eq!(
            side_bytes(&root, None, &DiffSide::WorkingTree, "a/b/inside.txt"),
            Ok(b"inside\n".to_vec()),
            "a plain nested file still reads"
        );

        let _ = fs::remove_file(&fifo);
        let _ = fs::remove_file(&device);
    }

    /// An empty regular file reads as no bytes, a file the process may not open keeps the
    /// ordinary `Err` shape, and `side_bytes` has no size cap of its own: it hands the whole
    /// file to the pane, whose own caps are `text_diff`'s to apply.
    #[cfg(unix)]
    #[test]
    fn side_bytes_reads_a_regular_file_of_any_size_and_the_text_caps_still_refuse_it() {
        use std::os::unix::fs::PermissionsExt;

        let store = Store::new("judge3-sizes");
        let root = store.path().to_path_buf();

        fs::write(root.join("empty.txt"), b"").expect("write the empty file");
        let walked = root.clone();
        let empty = within_ten_seconds("empty.txt", move || {
            side_bytes(&walked, None, &DiffSide::WorkingTree, "empty.txt")
        });
        assert_eq!(
            empty,
            Ok(Vec::new()),
            "a 0-byte regular file reads as no bytes at all"
        );

        fs::write(root.join("locked.txt"), b"locked\n").expect("write the locked file");
        fs::set_permissions(root.join("locked.txt"), fs::Permissions::from_mode(0o000))
            .expect("chmod 000");
        let walked = root.clone();
        let locked = within_ten_seconds("locked.txt", move || {
            side_bytes(&walked, None, &DiffSide::WorkingTree, "locked.txt")
        });
        match locked {
            Ok(bytes) => assert_eq!(
                bytes,
                b"locked\n".to_vec(),
                "a file this process can open reads its own bytes and nothing else"
            ),
            Err(error) => assert_refusal_shape("locked.txt", &error),
        }

        let big = vec![b'x'; 4 * MAX_TEXT_BYTES];
        fs::write(root.join("big.txt"), &big).expect("write the big file");
        let walked = root.clone();
        let read = within_ten_seconds("big.txt", move || {
            side_bytes(&walked, None, &DiffSide::WorkingTree, "big.txt")
        })
        .unwrap_or_else(|error| panic!("a large regular file still reads: {error}"));
        assert_eq!(
            read.len(),
            big.len(),
            "side_bytes reads a file over the text cap whole"
        );
        assert_eq!(
            text_diff(&read, &read),
            TextDiff::TooLarge {
                from_bytes: read.len(),
                to_bytes: read.len()
            },
            "the caps that refuse it are text_diff's own"
        );
    }

    /// A root that does not exist, and a root that is itself a file, answer an `Err` in the
    /// ordinary shape rather than a panic or a read.
    #[test]
    fn side_bytes_answers_an_error_for_a_root_that_is_missing_or_is_itself_a_file() {
        let store = Store::new("judge3-roots");
        let root = store.path().to_path_buf();
        fs::write(root.join("plain.txt"), b"plain\n").expect("write plain");

        let missing = root.join("no-such-root");
        let walked = missing.clone();
        let answer = within_ten_seconds("a missing root", move || {
            side_bytes(&walked, None, &DiffSide::WorkingTree, "plain.txt")
        });
        match answer {
            Ok(bytes) => panic!(
                "a root that does not exist holds nothing, yet {} bytes came back",
                bytes.len()
            ),
            Err(error) => assert_refusal_shape("a missing root", &error),
        }

        let file_root = root.join("plain.txt");
        let walked = file_root.clone();
        let answer = within_ten_seconds("a root that is a file", move || {
            side_bytes(&walked, None, &DiffSide::WorkingTree, "inner.txt")
        });
        match answer {
            Ok(bytes) => panic!(
                "a root that is a file holds no path, yet {} bytes came back",
                bytes.len()
            ),
            Err(error) => assert_refusal_shape("a root that is a file", &error),
        }

        // The real root beside them still reads.
        assert_eq!(
            side_bytes(&root, None, &DiffSide::WorkingTree, "plain.txt"),
            Ok(b"plain\n".to_vec()),
            "an ordinary root still reads"
        );
    }

    /// The confined walk takes exactly one stat per component and never a second look at a path
    /// before the single open it has already earned.
    #[test]
    fn the_working_tree_walk_takes_one_stat_per_component_and_no_second_look_at_a_path() {
        let path = format!("{}/src/diff_engine.rs", env!("CARGO_MANIFEST_DIR"));
        let source =
            fs::read_to_string(&path).unwrap_or_else(|error| panic!("read {path}: {error}"));
        let cut = source
            .find("\n#[cfg(test)]\nmod tests {")
            .unwrap_or_else(|| panic!("src/diff_engine.rs must have a test-module marker"));
        let production = &source[..cut];
        let start = production
            .find("fn working_tree_bytes")
            .unwrap_or_else(|| panic!("the confined walk must still be one function"));
        let rest = &production[start..];
        let end = rest[1..]
            .find("\nfn ")
            .map(|index| index + 1)
            .unwrap_or(rest.len());
        let body = &rest[..end];

        assert_eq!(
            body.matches("symlink_metadata(").count(),
            1,
            "the walk must take exactly one stat per component, and no component twice: {body}"
        );
        for second_look in [
            "fs::metadata(",
            "fs::read(",
            "fs::read_to_string(",
            "fs::read_dir(",
            "fs::read_link(",
            "fs::canonicalize(",
        ] {
            assert!(
                !body.contains(second_look),
                "the walk must not take a second look at a path with {second_look}: {body}"
            );
        }
    }

    // ---------------------------------------------------------------------------------------
    // Text-diff half of diff mode: the size ceiling the Diff tab's claim loads read through.

    /// Production source only: cut at the test module and drop `//` comments so guards assert
    /// code tokens rather than prose.
    fn production_source() -> String {
        let path = format!("{}/src/diff_engine.rs", env!("CARGO_MANIFEST_DIR"));
        let source =
            fs::read_to_string(&path).unwrap_or_else(|error| panic!("read {path}: {error}"));
        let cut = source
            .find("\n#[cfg(test)]\nmod tests {")
            .unwrap_or_else(|| panic!("src/diff_engine.rs must have a test-module marker"));
        source[..cut]
            .lines()
            .map(|line| line.split("//").next().unwrap_or(""))
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// One top-level function's production source, from `signature` to the next `fn`.
    fn function_source<'a>(source: &'a str, signature: &str) -> &'a str {
        let start = source
            .find(signature)
            .unwrap_or_else(|| panic!("missing {signature}"));
        let rest = &source[start..];
        let end = ["\nfn ", "\npub fn ", "\npub(crate) fn "]
            .iter()
            .filter_map(|marker| rest.find(marker))
            .min()
            .unwrap_or(rest.len());
        &rest[..end]
    }

    /// A path absent from one side is `Ok(None)` so one-sided content diffs can treat it as
    /// empty, while confinement, regular-file and size-cap refusals still stay errors.
    #[test]
    fn side_bytes_capped_or_absent_answers_none_only_for_a_missing_file() {
        let store = Store::new("optional-working");
        let root = store.path();
        assert_eq!(
            side_bytes_capped_or_absent(
                root,
                None,
                &DiffSide::WorkingTree,
                "gone.txt",
                MAX_TEXT_BYTES as u64,
            )
            .expect("a missing working-tree file is absence, not an error"),
            None
        );

        fs::write(root.join("there.txt"), b"there\n").expect("write the file");
        assert_eq!(
            side_bytes_capped_or_absent(
                root,
                None,
                &DiffSide::WorkingTree,
                "there.txt",
                MAX_TEXT_BYTES as u64,
            )
            .expect("an existing file reads"),
            Some(b"there\n".to_vec())
        );

        let over = vec![b'x'; MAX_TEXT_BYTES + 1];
        fs::write(root.join("big.txt"), &over).expect("write the over-cap file");
        assert!(
            side_bytes_capped_or_absent(
                root,
                None,
                &DiffSide::WorkingTree,
                "big.txt",
                MAX_TEXT_BYTES as u64,
            )
            .is_err(),
            "an over-cap file is still a refusal, not absence"
        );

        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(root.join("there.txt"), root.join("alias.txt"))
                .expect("write a symlink");
            assert!(
                side_bytes_capped_or_absent(
                    root,
                    None,
                    &DiffSide::WorkingTree,
                    "alias.txt",
                    MAX_TEXT_BYTES as u64,
                )
                .is_err(),
                "a symlink is still a refusal, not absence"
            );
        }
    }

    #[test]
    fn side_bytes_capped_or_absent_reads_an_absent_revision_path_as_none() {
        if !git_available() {
            println!("skip: git is not on PATH");
            return;
        }
        let store = Store::new("optional-revision");
        let root = store.path();
        fs::write(root.join("present.txt"), b"present\n").expect("write the file");
        git(root, &["init", "--initial-branch=main", "."]);
        git(root, &["add", "-A"]);
        git(root, &["commit", "-m", "first"]);
        let oracle = deccy::vcs::open(root, &path_var())
            .expect("open the oracle")
            .expect("the fixture is a git repository");

        assert_eq!(
            side_bytes_capped_or_absent(
                root,
                Some(&oracle),
                &DiffSide::Revision("HEAD".to_string()),
                "present.txt",
                MAX_TEXT_BYTES as u64,
            )
            .expect("a committed file reads"),
            Some(b"present\n".to_vec())
        );
        assert_eq!(
            side_bytes_capped_or_absent(
                root,
                Some(&oracle),
                &DiffSide::Revision("HEAD".to_string()),
                "absent.txt",
                MAX_TEXT_BYTES as u64,
            )
            .expect("a path absent at the revision is absence, not an error"),
            None
        );
    }

    /// A working-tree side over the cap is refused before anything is read, and the refusal
    /// names the path, the size and the cap; `side_bytes` itself keeps reading the whole file.
    #[test]
    fn side_bytes_capped_refuses_a_working_tree_side_over_the_cap_and_names_path_size_and_cap() {
        let store = Store::new("capped-working");
        let root = store.path();
        let over = vec![b'x'; 4 * MAX_TEXT_BYTES];
        fs::write(root.join("big.txt"), &over).expect("write the big file");

        let error = side_bytes_capped(
            root,
            None,
            &DiffSide::WorkingTree,
            "big.txt",
            MAX_TEXT_BYTES as u64,
        )
        .expect_err("a working-tree side over the cap must not be read");

        assert!(
            error.contains("big.txt"),
            "the refusal must name the path: {error}"
        );
        assert!(
            error.contains(&over.len().to_string()),
            "the refusal must name the size ({} bytes): {error}",
            over.len()
        );
        assert!(
            error.contains(&MAX_TEXT_BYTES.to_string()),
            "the refusal must name the cap ({} bytes): {error}",
            MAX_TEXT_BYTES
        );

        // `side_bytes` is untouched: the very same file still reads whole, 4 MiB and all.
        let whole = side_bytes(root, None, &DiffSide::WorkingTree, "big.txt")
            .unwrap_or_else(|error| panic!("side_bytes still reads a large file whole: {error}"));
        assert_eq!(
            whole.len(),
            over.len(),
            "side_bytes keeps no size cap of its own"
        );
    }

    /// A side exactly at the cap is still read: the ceiling refuses only what is over it.
    #[test]
    fn side_bytes_capped_reads_a_side_exactly_at_the_cap() {
        let store = Store::new("capped-at");
        let at = vec![b'y'; MAX_TEXT_BYTES];
        fs::write(store.path().join("at.txt"), &at).expect("write the file at the cap");

        let read = side_bytes_capped(
            store.path(),
            None,
            &DiffSide::WorkingTree,
            "at.txt",
            MAX_TEXT_BYTES as u64,
        )
        .unwrap_or_else(|error| panic!("a side exactly at the cap must still read: {error}"));
        assert_eq!(read, at, "the bytes at the cap come back unchanged");
    }

    /// A revision side can only be measured once the oracle has answered, so an over-cap one is
    /// refused after the read — with the same three facts, and without touching `side_bytes`.
    #[test]
    fn side_bytes_capped_refuses_a_revision_side_over_the_cap_after_the_oracle_read() {
        if !git_available() {
            println!("skip: git is not on PATH");
            return;
        }
        let store = Store::new("capped-revision");
        let over = vec![b'z'; MAX_TEXT_BYTES + 1];
        fs::write(store.path().join("big.txt"), &over).expect("write the big file");
        commit_store(store.path(), "the committed big file");
        let oracle = deccy::vcs::open(store.path(), &path_var())
            .expect("open the oracle")
            .expect("the fixture is a git repository");

        let error = side_bytes_capped(
            store.path(),
            Some(&oracle),
            &DiffSide::Revision("HEAD".to_string()),
            "big.txt",
            MAX_TEXT_BYTES as u64,
        )
        .expect_err("a revision side over the cap must not be handed back");

        assert!(
            error.contains("big.txt"),
            "the refusal must name the path: {error}"
        );
        assert!(
            error.contains(&over.len().to_string()),
            "the refusal must name the size ({} bytes): {error}",
            over.len()
        );
        assert!(
            error.contains(&MAX_TEXT_BYTES.to_string()),
            "the refusal must name the cap ({} bytes): {error}",
            MAX_TEXT_BYTES
        );

        // The uncapped read of the very same revision side still answers.
        let whole = side_bytes(
            store.path(),
            Some(&oracle),
            &DiffSide::Revision("HEAD".to_string()),
            "big.txt",
        )
        .unwrap_or_else(|error| panic!("side_bytes still reads the revision side: {error}"));
        assert_eq!(whole, over, "side_bytes keeps no size cap of its own");
    }

    /// Every confinement refusal keeps the exact text `side_bytes` already produced: an ordinary
    /// missing file, a directory, a symlink, `..`, an absolute path and the empty path.
    #[test]
    fn side_bytes_capped_keeps_every_refusal_of_side_bytes_unchanged() {
        let store = Store::new("capped-refusals");
        let root = store.path();
        fs::create_dir_all(root.join("a")).expect("make a");
        fs::write(root.join("a/file.txt"), b"file\n").expect("write file");
        let outside = Outside::new(root, b"top secret\n");

        let mut shapes = vec![
            String::new(),             // the empty path
            ".".to_string(),           // a leading `.`
            "..".to_string(),          // a `..` component
            "./".to_string(),          // a leading `.` with a separator
            "/etc/passwd".to_string(), // an absolute path
            outside.absolute(),
            outside.relative_to_root(),
            "a".to_string(),             // a directory
            "a/".to_string(),            // a directory named with a trailing separator
            "a/missing.txt".to_string(), // an ordinary missing file
            "a/file.txt/leaf".to_string(),
        ];
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&outside.0, root.join("link.txt"))
                .expect("link out of the root");
            shapes.push("link.txt".to_string());
        }

        for path in &shapes {
            let uncapped = side_bytes(root, None, &DiffSide::WorkingTree, path)
                .expect_err("every shape here is refused by side_bytes");
            let capped = side_bytes_capped(root, None, &DiffSide::WorkingTree, path, 1024)
                .expect_err("the capped read must refuse the same shape");
            assert_eq!(
                capped, uncapped,
                "the capped read must keep side_bytes' own text for {path:?}"
            );
        }

        // The ordinary file beside them still reads under the cap.
        assert_eq!(
            side_bytes_capped(root, None, &DiffSide::WorkingTree, "a/file.txt", 1024),
            Ok(b"file\n".to_vec()),
            "an ordinary file under the cap still reads"
        );
    }

    /// The capped read goes through `side_bytes` for the bytes themselves, so every confinement
    /// rule above is inherited rather than re-implemented.
    #[test]
    fn side_bytes_capped_reads_its_bytes_through_side_bytes() {
        let production = production_source();
        let capped = function_source(&production, "fn side_bytes_capped(");
        assert!(
            capped.contains("side_bytes("),
            "side_bytes_capped must read through side_bytes: {capped:?}"
        );
    }

    /// Every odd working-tree shape keeps `side_bytes`' own refusal, while a hard link to an
    /// over-cap file (an ordinary regular file, just with a second name) is refused by the cap.
    /// A zero ceiling reads only an empty file.
    #[test]
    fn side_bytes_capped_keeps_refusals_for_links_fifos_directories_and_a_zero_ceiling() {
        let store = Store::new("capped-odd-shapes");
        let root = store.path();
        let over = vec![b'q'; MAX_TEXT_BYTES + 1];
        fs::write(root.join("over.txt"), &over).expect("write the over-cap file");
        fs::create_dir(root.join("a-dir")).expect("make a directory");

        let capped_cap = MAX_TEXT_BYTES as u64;
        let hard = side_bytes_capped(root, None, &DiffSide::WorkingTree, "over.txt", capped_cap)
            .expect_err("a hard-linked regular file is still over the cap");
        assert!(
            hard.contains("over.txt")
                && hard.contains(&over.len().to_string())
                && hard.contains(&MAX_TEXT_BYTES.to_string()),
            "the cap refusal names path, size and cap: {hard}"
        );

        #[cfg(unix)]
        {
            std::fs::hard_link(root.join("over.txt"), root.join("hard.txt"))
                .expect("make a hard link to the over-cap file");
            let linked =
                side_bytes_capped(root, None, &DiffSide::WorkingTree, "hard.txt", capped_cap)
                    .expect_err("a second name for the same bytes must not slip past the cap");
            assert!(
                linked.contains("hard.txt"),
                "the refusal names the linked path: {linked}"
            );
            std::os::unix::fs::symlink("over.txt", root.join("soft.txt"))
                .expect("make a symlink to the over-cap file");
            let linked =
                side_bytes_capped(root, None, &DiffSide::WorkingTree, "soft.txt", capped_cap)
                    .expect_err("a symlink must be refused by side_bytes, not measured by the cap");
            assert_eq!(
                linked,
                side_bytes(root, None, &DiffSide::WorkingTree, "soft.txt")
                    .expect_err("side_bytes refuses a symlink"),
                "a symlink keeps side_bytes' own refusal text"
            );
            let named = "pipe".to_string();
            assert_eq!(unsafe { libc_mkfifo(root.join(&named)) }, 0, "make a FIFO");
            assert_eq!(
                side_bytes_capped(root, None, &DiffSide::WorkingTree, &named, capped_cap)
                    .expect_err("a FIFO must never be opened for a diff"),
                side_bytes(root, None, &DiffSide::WorkingTree, &named)
                    .expect_err("side_bytes refuses a FIFO"),
                "a FIFO keeps side_bytes' own refusal text"
            );
        }

        assert_eq!(
            side_bytes_capped(root, None, &DiffSide::WorkingTree, "a-dir", capped_cap)
                .expect_err("a directory is refused"),
            side_bytes(root, None, &DiffSide::WorkingTree, "a-dir")
                .expect_err("side_bytes refuses a directory"),
            "a directory keeps side_bytes' own refusal text"
        );

        fs::write(root.join("zero.txt"), b"x").expect("write a non-empty file");
        fs::write(root.join("empty.txt"), b"").expect("write an empty file");
        assert!(
            side_bytes_capped(root, None, &DiffSide::WorkingTree, "zero.txt", 0)
                .expect_err("a zero cap refuses one byte")
                .contains("1 bytes is over the 0-byte ceiling"),
            "a zero cap names the size and the ceiling"
        );
        assert_eq!(
            side_bytes_capped(root, None, &DiffSide::WorkingTree, "empty.txt", 0),
            Ok(Vec::new()),
            "an empty file is not over a zero cap"
        );
    }

    /// Make a FIFO without adding a libc dependency; the fixture only runs on Unix.
    #[cfg(unix)]
    unsafe fn libc_mkfifo(path: std::path::PathBuf) -> i32 {
        use std::ffi::CString;
        use std::os::raw::c_char;
        extern "C" {
            fn mkfifo(path: *const c_char, mode: u32) -> i32;
        }
        let path = CString::new(path.as_os_str().as_encoded_bytes()).expect("a NUL-free path");
        mkfifo(path.as_ptr(), 0o600)
    }

    /// A revision side exactly at the cap is read, just like a working-tree side at the cap.
    #[test]
    fn side_bytes_capped_reads_a_revision_side_exactly_at_the_cap() {
        if !git_available() {
            println!("skip: git is not on PATH");
            return;
        }
        let store = Store::new("capped-revision-at");
        let at = vec![b'w'; MAX_TEXT_BYTES];
        fs::write(store.path().join("at.txt"), &at).expect("write the file at the cap");
        commit_store(store.path(), "the committed file at the cap");
        let oracle = deccy::vcs::open(store.path(), &path_var())
            .expect("open the oracle")
            .expect("the fixture is a git repository");
        assert_eq!(
            side_bytes_capped(
                store.path(),
                Some(&oracle),
                &DiffSide::Revision("HEAD".to_string()),
                "at.txt",
                MAX_TEXT_BYTES as u64,
            ),
            Ok(at),
            "a revision side at the cap is still read"
        );
        assert!(
            side_bytes_capped(
                store.path(),
                Some(&oracle),
                &DiffSide::Revision("HEAD".to_string()),
                "at.txt",
                0,
            )
            .expect_err("a zero cap refuses the same file")
            .contains(&MAX_TEXT_BYTES.to_string()),
            "the post-read cap names the revision side's byte count"
        );
    }

    /// The working-tree ceiling is measured before the read, not only on the bytes returned by
    /// `side_bytes`; the revision side can only be measured after its oracle call.
    #[test]
    fn side_bytes_capped_probes_the_working_tree_before_reading() {
        let production = production_source();
        let capped = function_source(&production, "fn side_bytes_capped(");
        let probe = capped
            .find("working_tree_size(")
            .expect("a capped working-tree read must probe the file size first");
        let read = capped
            .find("side_bytes(")
            .expect("a capped read still goes through side_bytes");
        assert!(
            probe < read,
            "the size probe must come before the byte read: {capped:?}"
        );
        assert!(
            capped.find("MAX_TEXT_BYTES").is_none(),
            "the ceiling is a caller argument, not a second hard-coded text cap: {capped:?}"
        );
    }
}
