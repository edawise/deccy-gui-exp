//! Stage 1 read-only VCS conflict awareness.
//!
//! [`list`] asks the VCS which paths are conflicted at `root`, without
//! writing anything: git is asked its `ls-files -u` plumbing verb and jj is
//! always invoked with `--ignore-working-copy` so no read can snapshot the
//! working copy or advance the operation log. [`classify`] then joins those
//! paths against one already-loaded `deccy::graph::Graph` to say how each
//! conflicted path relates to the store. Stage 2 adds explicit, caller-
//! driven resolution ([`take_side`], [`resolve_with_bytes`],
//! [`mark_resolved`]): reads stay read-only, and writes happen only when
//! the caller asks for a resolution.

use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::io::Write as _;
use std::path::{Component, Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

/// How a conflicted path relates to the deccy store.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConflictRole {
    Record { id: String },
    Rationale { node: String, path: String },
    Claim { owners: Vec<String>, path: String },
    Other,
}

/// One conflicted path, classified against the loaded store.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConflictRow {
    pub path: String,
    pub role: ConflictRole,
    pub side_count: Option<usize>,
}

/// One conflicted path as reported by the VCS, before store classification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConflictPath {
    pub path: String,
    pub side_count: Option<usize>,
}

/// The conflict state of a loaded model.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConflictState {
    NoVcs,
    Clean,
    Ready(Vec<ConflictRow>),
    Refused(deccy::refusal::Refusal),
}

impl Default for ConflictState {
    fn default() -> Self {
        ConflictState::Clean
    }
}

/// List the VCS conflicts at `root` for `backend`, read-only.
///
/// `path_var` is the `PATH` the binary lookup must use (the caller supplies
/// the environment's `PATH`, mirroring `deccy::vcs::detect`). `Backend::None`
/// lists nothing and is `Ok(empty)`: no repository is a valid answer, not a
/// failure. A backend whose command fails (for example git outside a
/// repository) is a [`deccy::refusal::Refusal`] naming the binary, the
/// command and the command's stderr.
pub fn list(
    root: &Path,
    backend: deccy::vcs::Backend,
    path_var: &OsStr,
) -> Result<Vec<ConflictPath>, deccy::refusal::Refusal> {
    match backend {
        deccy::vcs::Backend::None => Ok(Vec::new()),
        deccy::vcs::Backend::Git => list_git(root, path_var),
        deccy::vcs::Backend::Jj => list_jj(root, path_var),
    }
}

fn list_git(root: &Path, path_var: &OsStr) -> Result<Vec<ConflictPath>, deccy::refusal::Refusal> {
    let args = ["ls-files", "-u", "-z"];
    let mut command = Command::new("git");
    command.current_dir(root).env("PATH", path_var).args(args);
    let output = run(&mut command, "git", &args)?;
    // `git ls-files -u -z` prints `<mode> <oid> <stage>\t<path>\0` once per
    // index stage (up to three rows per conflicted path). `-z` disables
    // C-quoting, so non-ASCII/tab paths arrive verbatim; the first tab is
    // the only safe separator (the path itself may contain spaces/tabs)
    // and records are NUL-terminated. Take the path verbatim after that
    // tab — never trim it — preserving raw UTF-8.
    let mut by_path: BTreeMap<String, Option<usize>> = BTreeMap::new();
    for record in output.stdout.split(|byte| *byte == 0) {
        if record.is_empty() {
            continue;
        }
        let Some(tab) = record.iter().position(|byte| *byte == b'\t') else {
            continue;
        };
        let path = String::from_utf8_lossy(&record[tab + 1..]).into_owned();
        let path = normalize_path(&path);
        if !path.is_empty() {
            by_path.entry(path).or_insert(None);
        }
    }
    Ok(by_path
        .into_iter()
        .map(|(path, side_count)| ConflictPath { path, side_count })
        .collect())
}

fn list_jj(root: &Path, path_var: &OsStr) -> Result<Vec<ConflictPath>, deccy::refusal::Refusal> {
    let args = ["resolve", "--list", "-r", "@", "--ignore-working-copy"];
    let mut command = Command::new("jj");
    command.current_dir(root).env("PATH", path_var).args(args);
    let output = match command.output() {
        Ok(output) => output,
        Err(error) => return Err(spawn_refusal("jj", &args, &error)),
    };
    if !output.status.success() {
        // `jj resolve --list` exits non-zero when there are no conflicts at
        // all. That is a clean empty answer, not a failed query; every other
        // non-zero exit is still a refusal.
        let stderr = String::from_utf8_lossy(&output.stderr);
        let stdout = String::from_utf8_lossy(&output.stdout);
        if stderr.contains("No conflicts found at this revision")
            || stdout.contains("No conflicts found at this revision")
        {
            return Ok(Vec::new());
        }
        return Err(failed_refusal("jj", &args, &output));
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let mut by_path: BTreeMap<String, Option<usize>> = BTreeMap::new();
    for line in text.lines() {
        if let Some(conflict) = parse_jj_conflict_line(line) {
            by_path
                .entry(conflict.path.clone())
                .or_insert(conflict.side_count);
        }
    }
    Ok(by_path
        .into_iter()
        .map(|(path, side_count)| ConflictPath { path, side_count })
        .collect())
}

/// Parse one `jj resolve --list` line: `<path>    <N>-sided conflict`.
///
/// The path may contain spaces, so it is recovered from the right: strip the
/// trailing ` conflict`, then the last whitespace-delimited token must be
/// `<N>-sided`; everything before the whitespace run preceding it is the path.
fn parse_jj_conflict_line(line: &str) -> Option<ConflictPath> {
    let trimmed = line.trim_end();
    if trimmed.is_empty() {
        return None;
    }
    let without_suffix = trimmed
        .strip_suffix(" conflict")
        .unwrap_or(trimmed)
        .trim_end();
    // Find the last whitespace character; the token after it is `<N>-sided`.
    let split = without_suffix.rfind(|c: char| c.is_whitespace())?;
    let token = &without_suffix[split + 1..];
    let digits = token.strip_suffix("-sided")?;
    let side_count = digits.parse::<usize>().ok();
    // Strip only the separator whitespace immediately before `<N>-sided`
    // (the `trim_end` above, on the slice before that token); never trim
    // the leading side, so a path with leading spaces survives verbatim.
    let path = normalize_path(without_suffix[..split].trim_end());
    if path.is_empty() {
        return None;
    }
    Some(ConflictPath { path, side_count })
}

/// Strip leading `./` segments (repeatedly) from a repo-relative path.
///
/// Whitespace is preserved verbatim: a filename may legitimately start or
/// end with spaces, so no `trim()`/`trim_start()` is applied here.
fn normalize_path(path: &str) -> String {
    let mut path = path;
    while let Some(rest) = path.strip_prefix("./") {
        path = rest;
    }
    path.to_string()
}

/// Normalize a path for comparison: drop `.` and empty components, keeping
/// any `..` or ordinary components verbatim.
fn normalize_for_match(path: &str) -> String {
    let mut parts: Vec<&str> = Vec::new();
    for component in path.split('/') {
        if component.is_empty() || component == "." {
            continue;
        }
        parts.push(component);
    }
    parts.join("/")
}

fn spawn_refusal(name: &str, args: &[&str], error: &std::io::Error) -> deccy::refusal::Refusal {
    deccy::refusal::Refusal::new(format!("cannot run {name}"))
        .with_evidence(format!("command: {name} {}", args.join(" ")))
        .with_evidence(format!("error: {error}"))
        .with_evidence("deccy never installs or configures a VCS")
}

fn failed_refusal(
    name: &str,
    args: &[&str],
    output: &std::process::Output,
) -> deccy::refusal::Refusal {
    let stderr = String::from_utf8_lossy(&output.stderr)
        .trim_end()
        .to_string();
    let stderr = if stderr.is_empty() {
        String::from_utf8_lossy(&output.stdout)
            .trim_end()
            .to_string()
    } else {
        stderr
    };
    deccy::refusal::Refusal::new(format!("{name} command failed ({})", output.status))
        .with_evidence(format!("command: {name} {}", args.join(" ")))
        .with_evidence(format!(
            "stderr: {}",
            if stderr.is_empty() {
                "(empty)"
            } else {
                &stderr
            }
        ))
}

fn run(
    command: &mut Command,
    name: &str,
    args: &[&str],
) -> Result<std::process::Output, deccy::refusal::Refusal> {
    let output = command
        .output()
        .map_err(|error| spawn_refusal(name, args, &error))?;
    if output.status.success() {
        Ok(output)
    } else {
        Err(failed_refusal(name, args, &output))
    }
}

/// Role rank for sorting: Record first, then Rationale, Claim, Other.
fn role_rank(role: &ConflictRole) -> u8 {
    match role {
        ConflictRole::Record { .. } => 0,
        ConflictRole::Rationale { .. } => 1,
        ConflictRole::Claim { .. } => 2,
        ConflictRole::Other => 3,
    }
}

/// Classify one conflicted path against the loaded graph.
///
/// Priority is Record (the graph refused this node file as conflicted), then
/// Rationale (a loaded node's rationale pointer resolves to this path under
/// `.deccy/`), then Claim (the graph's claim owners name this path), else
/// Other.
pub fn classify_one(conflict: &ConflictPath, graph: &deccy::graph::Graph) -> ConflictRow {
    let path = normalize_path(&conflict.path);
    let matched = normalize_for_match(&path);

    let role = if let Some(conflicted) = graph
        .conflicted
        .iter()
        .find(|entry| normalize_for_match(&entry.path) == matched)
    {
        ConflictRole::Record {
            id: conflicted.id.clone(),
        }
    } else if let Some(node_id) = graph.nodes.iter().find_map(|(id, info)| {
        let pointer = info
            .rationale
            .as_deref()
            .or(info.record.rationale.as_deref())?;
        let resolved = format!(".deccy/{pointer}");
        (normalize_for_match(&resolved) == matched).then(|| id.clone())
    }) {
        ConflictRole::Rationale {
            node: node_id,
            path: path.clone(),
        }
    } else if let Some(owners) = graph.claim_owners.iter().find_map(|(claimed, owners)| {
        (normalize_for_match(claimed) == matched).then(|| owners.clone())
    }) {
        let mut owners = owners;
        owners.sort();
        owners.dedup();
        ConflictRole::Claim {
            owners,
            path: path.clone(),
        }
    } else {
        ConflictRole::Other
    };

    ConflictRow {
        path,
        role,
        side_count: conflict.side_count,
    }
}

/// Classify every conflicted path against the loaded graph, sorted by role
/// rank (Record, Rationale, Claim, Other) and then by path.
pub fn classify(conflicts: &[ConflictPath], graph: &deccy::graph::Graph) -> Vec<ConflictRow> {
    let mut rows: Vec<ConflictRow> = conflicts
        .iter()
        .map(|conflict| classify_one(conflict, graph))
        .collect();
    rows.sort_by(|left, right| {
        role_rank(&left.role)
            .cmp(&role_rank(&right.role))
            .then_with(|| left.path.cmp(&right.path))
    });
    rows
}

// ---------------------------------------------------------------------------
// Stage 2: conflict content loading and native resolution.

pub const MAX_CONFLICT_BYTES: usize = 1_048_576;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SideState {
    Present(Vec<u8>),
    Absent,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConflictSide {
    pub label: String,
    pub id: Option<String>,
    pub state: SideState,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConflictRegion {
    pub base: Option<String>,
    pub sides: Vec<String>,
}

/// Stage 5 (skeleton): per-region choice for a parsed text conflict.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RegionChoice {
    Side(usize),
    Both,
    Base,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConflictContentKind {
    Text,
    Binary,
    TooLarge,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConflictDocument {
    pub path: String,
    pub backend: deccy::vcs::Backend,
    pub base: Option<ConflictSide>,
    pub sides: Vec<ConflictSide>,
    pub raw: Option<String>,
    pub kind: ConflictContentKind,
    pub regions: Vec<ConflictRegion>,
}

/// Where one conflict version comes from: the shared base or one VCS side.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConflictVersionRole {
    Base,
    Side(usize),
}

/// One version in a conflict stack: the VCS' own label, its role, its state and
/// a stable identity (the VCS blob id when known, else the content identity).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConflictVersion {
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
pub struct ConflictStack {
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
    pub fn model(&self) -> crate::history_view::VersionStackModel {
        crate::history_view::VersionStackModel {
            subject: self.path.clone(),
            entries: self
                .versions
                .iter()
                .map(|version| {
                    let role = match version.role {
                        ConflictVersionRole::Base => "base".to_string(),
                        ConflictVersionRole::Side(index) => format!("side {}", index + 1),
                    };
                    crate::history_view::VersionStackEntry {
                        label: version.label.clone(),
                        detail: format!(
                            "{role} · {}",
                            if version.is_absent() {
                                "absent"
                            } else {
                                "present"
                            }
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

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResolveOutcome {
    Resolved,
    Partial { message: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolveFailure {
    pub wrote: bool,
    pub refusal: deccy::refusal::Refusal,
}

// ---------------------------------------------------------------------------
// Stage 2: conflict content loading and native resolution.

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

fn none_refusal() -> deccy::refusal::Refusal {
    deccy::refusal::Refusal::new("no VCS backend to load or resolve conflicts")
        .with_evidence("backend: none")
        .with_evidence("there is no .jj or .git repository with its binary on PATH")
}

fn fail(wrote: bool, refusal: deccy::refusal::Refusal) -> ResolveFailure {
    ResolveFailure { wrote, refusal }
}

fn spawn_refusal_args(
    name: &str,
    args: &[String],
    error: &std::io::Error,
) -> deccy::refusal::Refusal {
    deccy::refusal::Refusal::new(format!("cannot run {name}"))
        .with_evidence(format!("command: {name} {}", args.join(" ")))
        .with_evidence(format!("error: {error}"))
        .with_evidence("deccy never installs or configures a VCS")
}

fn failed_refusal_args(
    name: &str,
    args: &[String],
    output: &std::process::Output,
) -> deccy::refusal::Refusal {
    let stderr = String::from_utf8_lossy(&output.stderr)
        .trim_end()
        .to_string();
    let stderr = if stderr.is_empty() {
        String::from_utf8_lossy(&output.stdout)
            .trim_end()
            .to_string()
    } else {
        stderr
    };
    deccy::refusal::Refusal::new(format!("{name} command failed ({})", output.status))
        .with_evidence(format!("command: {name} {}", args.join(" ")))
        .with_evidence(format!(
            "stderr: {}",
            if stderr.is_empty() {
                "(empty)"
            } else {
                &stderr
            }
        ))
}

/// Run a command (PATH taken from `path_var`); success is required.
fn exec_ok(
    root: &Path,
    path_var: &OsStr,
    name: &str,
    args: &[String],
) -> Result<std::process::Output, deccy::refusal::Refusal> {
    let output = exec_raw(root, path_var, name, args)?;
    if output.status.success() {
        Ok(output)
    } else {
        Err(failed_refusal_args(name, args, &output))
    }
}

/// Run a command without requiring success (caller inspects the `Output`).
fn exec_raw(
    root: &Path,
    path_var: &OsStr,
    name: &str,
    args: &[String],
) -> Result<std::process::Output, deccy::refusal::Refusal> {
    let mut command = Command::new(name);
    command.current_dir(root).env("PATH", path_var).args(args);
    command
        .output()
        .map_err(|e| spawn_refusal_args(name, args, &e))
}

fn strings(args: &[&str]) -> Vec<String> {
    args.iter().map(|s| s.to_string()).collect()
}

// --- path safety -----------------------------------------------------------

pub(crate) struct SafePath {
    pub(crate) full: PathBuf,
    pub(crate) relative: String,
}

fn path_refusal(path: &str, why: &str) -> deccy::refusal::Refusal {
    deccy::refusal::Refusal::new(format!("unsafe conflict path {path:?}: {why}"))
        .with_evidence(format!("path: {path}"))
        .with_evidence(
            "conflict paths must be relative, inside the repository root, and free of symlinks",
        )
}

/// Validate `path` against `root` and return the absolute location plus the
/// normalized repo-relative spelling. Rejects absolute paths, `..`
/// components, symlinks in any existing component, and anything escaping
/// the canonical root. Spaces and non-ASCII names pass through verbatim.
pub(crate) fn validate_path(root: &Path, path: &str) -> Result<SafePath, deccy::refusal::Refusal> {
    if path.is_empty() || path.contains('\0') {
        return Err(path_refusal(path, "empty or contains NUL"));
    }
    let candidate = Path::new(path);
    if candidate.is_absolute() {
        return Err(path_refusal(path, "absolute path"));
    }
    let mut parts: Vec<String> = Vec::new();
    for component in candidate.components() {
        match component {
            Component::Normal(os) => match os.to_str() {
                Some(text) => parts.push(text.to_string()),
                None => return Err(path_refusal(path, "non-UTF-8 component")),
            },
            Component::CurDir => continue,
            Component::ParentDir => return Err(path_refusal(path, "`..` component")),
            Component::RootDir | Component::Prefix(_) => {
                return Err(path_refusal(path, "absolute path"))
            }
        }
    }
    if parts.is_empty() {
        return Err(path_refusal(path, "does not name a file"));
    }
    let relative = parts.join("/");
    let root_canon = std::fs::canonicalize(root).map_err(|e| {
        deccy::refusal::Refusal::new(format!("cannot resolve repository root {}", root.display()))
            .with_evidence(format!("path: {path}"))
            .with_evidence(format!("error: {e}"))
    })?;
    // No existing component may be a symlink.
    let mut current = root_canon.clone();
    for part in &parts {
        current.push(part);
        match std::fs::symlink_metadata(&current) {
            Ok(md) if md.file_type().is_symlink() => {
                return Err(path_refusal(path, "path component is a symlink"));
            }
            Ok(_) => continue,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => break,
            Err(e) => {
                return Err(deccy::refusal::Refusal::new(format!(
                    "cannot inspect {}",
                    current.display()
                ))
                .with_evidence(format!("path: {path}"))
                .with_evidence(format!("error: {e}")));
            }
        }
    }
    let full = root_canon.join(&relative);
    // An existing destination must canonicalize inside the root; a missing
    // one must have its nearest existing ancestor inside the root.
    let anchor = if full.exists() {
        full.clone()
    } else {
        let mut probe = full.clone();
        while !probe.exists() {
            match probe.parent() {
                Some(parent) => probe = parent.to_path_buf(),
                None => break,
            }
        }
        probe
    };
    match std::fs::canonicalize(&anchor) {
        Ok(canon) if canon.starts_with(&root_canon) => {}
        Ok(canon) => {
            return Err(path_refusal(
                path,
                &format!("resolves outside the root to {}", canon.display()),
            ));
        }
        Err(e) => {
            return Err(deccy::refusal::Refusal::new(format!(
                "cannot canonicalize {}",
                anchor.display()
            ))
            .with_evidence(format!("path: {path}"))
            .with_evidence(format!("error: {e}")));
        }
    }
    Ok(SafePath { full, relative })
}

// --- working-tree bytes ----------------------------------------------------

/// Read the working file without loading an over-cap file into memory.
/// Returns `(bytes, over_cap, exists)`; `bytes` is `None` when absent or
/// over the cap.
fn read_working(
    full: &Path,
    path: &str,
) -> Result<(Option<Vec<u8>>, bool, bool), deccy::refusal::Refusal> {
    let md = match std::fs::symlink_metadata(full) {
        Ok(md) => md,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok((None, false, false)),
        Err(e) => {
            return Err(
                deccy::refusal::Refusal::new(format!("cannot inspect {path}"))
                    .with_evidence(format!("path: {path}"))
                    .with_evidence(format!("error: {e}")),
            );
        }
    };
    if md.file_type().is_symlink() {
        return Err(path_refusal(path, "path is a symlink"));
    }
    if md.is_dir() {
        return Err(
            deccy::refusal::Refusal::new(format!("conflict path {path:?} is a directory"))
                .with_evidence(format!("path: {path}")),
        );
    }
    if !md.is_file() {
        return Err(deccy::refusal::Refusal::new(format!(
            "conflict path {path:?} is not a regular file"
        ))
        .with_evidence(format!("path: {path}")));
    }
    if md.len() > MAX_CONFLICT_BYTES as u64 {
        return Ok((None, true, true));
    }
    let bytes = std::fs::read(full).map_err(|e| {
        deccy::refusal::Refusal::new(format!("cannot read {path}"))
            .with_evidence(format!("path: {path}"))
            .with_evidence(format!("error: {e}"))
    })?;
    Ok((Some(bytes), false, true))
}

fn is_binary(bytes: &[u8]) -> bool {
    bytes.contains(&0) || std::str::from_utf8(bytes).is_err()
}

fn side_is_binary(side: &ConflictSide) -> bool {
    matches!(&side.state, SideState::Present(bytes) if is_binary(bytes))
}

fn side_is_too_large(side: &ConflictSide) -> bool {
    matches!(&side.state, SideState::Present(bytes) if bytes.len() > MAX_CONFLICT_BYTES)
}

fn determine_kind(
    too_large: bool,
    working: Option<&[u8]>,
    sides: &[ConflictSide],
    base: Option<&ConflictSide>,
) -> ConflictContentKind {
    if too_large || sides.iter().any(side_is_too_large) || base.is_some_and(side_is_too_large) {
        return ConflictContentKind::TooLarge;
    }
    let binary = working.is_some_and(is_binary)
        || sides.iter().any(side_is_binary)
        || base.is_some_and(side_is_binary);
    if binary {
        ConflictContentKind::Binary
    } else {
        ConflictContentKind::Text
    }
}

// --- atomic writes ---------------------------------------------------------

fn file_refusal(path: &str, what: String, error: &std::io::Error) -> deccy::refusal::Refusal {
    deccy::refusal::Refusal::new(what)
        .with_evidence(format!("path: {path}"))
        .with_evidence(format!("error: {error}"))
}

/// Write `bytes` to `full` via a fresh temp sibling + rename, preserving the
/// existing file's mode when there is one. Never follows a symlink at `full`.
fn atomic_write(
    full: &Path,
    display_path: &str,
    bytes: &[u8],
) -> Result<(), deccy::refusal::Refusal> {
    let parent = full.parent().ok_or_else(|| {
        deccy::refusal::Refusal::new(format!(
            "conflict path {display_path:?} has no parent directory"
        ))
        .with_evidence(format!("path: {display_path}"))
    })?;
    std::fs::create_dir_all(parent).map_err(|e| {
        file_refusal(
            display_path,
            format!("cannot create directory for {display_path}"),
            &e,
        )
    })?;
    let mut preserved_mode: Option<u32> = None;
    match std::fs::symlink_metadata(full) {
        Ok(md) => {
            if md.file_type().is_symlink() {
                return Err(path_refusal(display_path, "refusing to follow a symlink"));
            }
            if md.is_dir() {
                return Err(deccy::refusal::Refusal::new(format!(
                    "conflict path {display_path:?} is a directory"
                ))
                .with_evidence(format!("path: {display_path}")));
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                preserved_mode = Some(md.permissions().mode());
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => {
            return Err(file_refusal(
                display_path,
                format!("cannot inspect {display_path}"),
                &e,
            ))
        }
    }
    let pid = std::process::id();
    let mut last_error: Option<std::io::Error> = None;
    for _ in 0..64 {
        let unique = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let temp = parent.join(format!(".deccy-resolve-{pid}-{unique}"));
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = match options.open(&temp) {
            Ok(file) => file,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => {
                return Err(file_refusal(
                    display_path,
                    format!("cannot create temp file for {display_path}"),
                    &e,
                ));
            }
        };
        let write_result = file.write_all(bytes).and_then(|()| file.sync_all());
        drop(file);
        if let Err(e) = write_result {
            let _ = std::fs::remove_file(&temp);
            return Err(file_refusal(
                display_path,
                format!("cannot write {display_path}"),
                &e,
            ));
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = preserved_mode.unwrap_or(0o644);
            if let Err(e) = std::fs::set_permissions(&temp, std::fs::Permissions::from_mode(mode)) {
                let _ = std::fs::remove_file(&temp);
                return Err(file_refusal(
                    display_path,
                    format!("cannot set mode on {display_path}"),
                    &e,
                ));
            }
        }
        match std::fs::rename(&temp, full) {
            Ok(()) => return Ok(()),
            Err(e) => {
                last_error = Some(e);
                let _ = std::fs::remove_file(&temp);
                break;
            }
        }
    }
    match last_error {
        Some(e) => Err(file_refusal(
            display_path,
            format!("cannot install {display_path}"),
            &e,
        )),
        None => Err(deccy::refusal::Refusal::new(format!(
            "cannot create a unique temp file for {display_path}"
        ))
        .with_evidence(format!("path: {display_path}"))),
    }
}

fn remove_working_file(full: &Path, display_path: &str) -> Result<(), deccy::refusal::Refusal> {
    match std::fs::symlink_metadata(full) {
        Ok(md) => {
            if md.file_type().is_symlink() {
                return Err(path_refusal(
                    display_path,
                    "refusing to remove through a symlink",
                ));
            }
            if md.is_dir() {
                return Err(deccy::refusal::Refusal::new(format!(
                    "conflict path {display_path:?} is a directory"
                ))
                .with_evidence(format!("path: {display_path}")));
            }
            std::fs::remove_file(full).map_err(|e| {
                file_refusal(display_path, format!("cannot remove {display_path}"), &e)
            })
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(file_refusal(
            display_path,
            format!("cannot inspect {display_path}"),
            &e,
        )),
    }
}

fn write_or_remove(safe: &SafePath, bytes: Option<&[u8]>) -> Result<(), deccy::refusal::Refusal> {
    match bytes {
        Some(bytes) => atomic_write(&safe.full, &safe.relative, bytes),
        None => remove_working_file(&safe.full, &safe.relative),
    }
}

// --- git helpers -----------------------------------------------------------

/// Unmerged stages for `relative`: `(stage, oid)` pairs from `ls-files -u -z`.
fn git_unmerged(
    root: &Path,
    path_var: &OsStr,
    relative: &str,
) -> Result<Vec<(u32, String)>, deccy::refusal::Refusal> {
    let args = vec![
        "ls-files".to_string(),
        "-u".to_string(),
        "-z".to_string(),
        "--".to_string(),
        relative.to_string(),
    ];
    let output = exec_ok(root, path_var, "git", &args)?;
    let mut stages = Vec::new();
    for record in output.stdout.split(|b| *b == 0) {
        if record.is_empty() {
            continue;
        }
        let Some(tab) = record.iter().position(|b| *b == b'\t') else {
            continue;
        };
        let listed_path = String::from_utf8_lossy(&record[tab + 1..]).into_owned();
        if normalize_for_match(&listed_path) != normalize_for_match(relative) {
            continue;
        }
        let left = String::from_utf8_lossy(&record[..tab]).into_owned();
        let mut fields = left.split_whitespace();
        let _mode = fields.next();
        let Some(oid) = fields.next() else { continue };
        let Some(stage) = fields.next().and_then(|s| s.parse::<u32>().ok()) else {
            continue;
        };
        stages.push((stage, oid.to_string()));
    }
    Ok(stages)
}

fn git_blob(root: &Path, path_var: &OsStr, oid: &str) -> Result<Vec<u8>, deccy::refusal::Refusal> {
    let args = vec!["cat-file".to_string(), "blob".to_string(), oid.to_string()];
    Ok(exec_ok(root, path_var, "git", &args)?.stdout)
}

fn git_add(root: &Path, path_var: &OsStr, relative: &str) -> Result<(), deccy::refusal::Refusal> {
    let args = vec![
        "add".to_string(),
        "-A".to_string(),
        "--".to_string(),
        relative.to_string(),
    ];
    exec_ok(root, path_var, "git", &args)?;
    Ok(())
}

fn git_unmerged_empty(
    root: &Path,
    path_var: &OsStr,
    relative: &str,
) -> Result<bool, deccy::refusal::Refusal> {
    Ok(git_unmerged(root, path_var, relative)?.is_empty())
}

// --- jj helpers ------------------------------------------------------------

/// Snapshot the working copy with a non-ignore command (`jj status`).
fn jj_snapshot(root: &Path, path_var: &OsStr) -> Result<(), deccy::refusal::Refusal> {
    exec_ok(root, path_var, "jj", &strings(&["status"]))?;
    Ok(())
}

/// Read-only conflict list at `@`; paths still listed as conflicted.
fn jj_listed_conflicts(
    root: &Path,
    path_var: &OsStr,
) -> Result<Vec<String>, deccy::refusal::Refusal> {
    let args = strings(&["resolve", "--list", "-r", "@", "--ignore-working-copy"]);
    let output = exec_raw(root, path_var, "jj", &args)?;
    if !output.status.success() {
        let combined = format!(
            "{}{}",
            String::from_utf8_lossy(&output.stderr),
            String::from_utf8_lossy(&output.stdout)
        );
        if combined.contains("No conflicts found") {
            return Ok(Vec::new());
        }
        return Err(failed_refusal_args("jj", &args, &output));
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let mut paths = Vec::new();
    for line in text.lines() {
        if let Some(listed) = parse_jj_conflict_line(line) {
            paths.push(listed.path);
        }
    }
    Ok(paths)
}

fn jj_still_listed(
    root: &Path,
    path_var: &OsStr,
    relative: &str,
) -> Result<bool, deccy::refusal::Refusal> {
    let target = normalize_for_match(relative);
    Ok(jj_listed_conflicts(root, path_var)?
        .iter()
        .any(|p| normalize_for_match(p) == target))
}

/// Read-only `jj file show` for one revision; the raw output lets the caller
/// distinguish an absent file from another failure.
fn jj_file_show_raw(
    root: &Path,
    path_var: &OsStr,
    revision: &str,
    relative: &str,
) -> Result<std::process::Output, deccy::refusal::Refusal> {
    let args = vec![
        "file".to_string(),
        "show".to_string(),
        "-r".to_string(),
        revision.to_string(),
        "--ignore-working-copy".to_string(),
        "--".to_string(),
        relative.to_string(),
    ];
    exec_raw(root, path_var, "jj", &args)
}

fn jj_output_indicates_absent(output: &std::process::Output) -> bool {
    let combined = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stderr),
        String::from_utf8_lossy(&output.stdout)
    );
    combined.contains("No such path")
        || combined.contains("No such file")
        || combined.contains("does not exist")
}

// --- git marker regions ----------------------------------------------------

fn strip_eol(line: &str) -> &str {
    line.strip_suffix('\n')
        .unwrap_or(line)
        .strip_suffix('\r')
        .unwrap_or(line.strip_suffix('\n').unwrap_or(line))
}

fn is_marker(content: &str, marker: char) -> bool {
    let seven: String = std::iter::repeat_n(marker, 7).collect();
    match content.strip_prefix(&seven) {
        Some(rest) => rest.is_empty() || rest.starts_with(' '),
        None => false,
    }
}

fn is_separator(content: &str) -> bool {
    content.trim_end() == "======="
}

/// Parse git merge/diff3 markers. `None` means malformed or unterminated:
/// the caller then exposes no regions while keeping the raw text.
fn parse_git_regions(raw: &str) -> Option<Vec<ConflictRegion>> {
    #[derive(PartialEq)]
    enum State {
        Ours,
        Base,
        Theirs,
    }
    let mut regions = Vec::new();
    let mut lines = raw.split_inclusive('\n').peekable();
    while let Some(line) = lines.next() {
        if !is_marker(strip_eol(line), '<') {
            continue;
        }
        let mut ours = String::new();
        let mut base = String::new();
        let mut theirs = String::new();
        let mut has_base = false;
        let mut state = State::Ours;
        let mut closed = false;
        for inner in lines.by_ref() {
            let content = strip_eol(inner);
            match state {
                State::Ours => {
                    if is_marker(content, '<') {
                        return None;
                    } else if is_marker(content, '|') {
                        has_base = true;
                        state = State::Base;
                    } else if is_separator(content) {
                        state = State::Theirs;
                    } else if is_marker(content, '>') {
                        return None;
                    } else {
                        ours.push_str(inner);
                    }
                }
                State::Base => {
                    if is_marker(content, '<') || is_marker(content, '|') || is_marker(content, '>')
                    {
                        return None;
                    } else if is_separator(content) {
                        state = State::Theirs;
                    } else {
                        base.push_str(inner);
                    }
                }
                State::Theirs => {
                    if is_marker(content, '>') {
                        closed = true;
                        break;
                    } else if is_marker(content, '<')
                        || is_marker(content, '|')
                        || is_separator(content)
                    {
                        return None;
                    } else {
                        theirs.push_str(inner);
                    }
                }
            }
        }
        if !closed {
            return None;
        }
        regions.push(ConflictRegion {
            base: has_base.then_some(base),
            sides: vec![ours, theirs],
        });
    }
    Some(regions)
}

// --- jj conflict blocks ----------------------------------------------------

struct JjSegment {
    is_diff: bool,
    label: Option<String>,
    base_label: Option<String>,
    lines: Vec<String>,
}

struct JjParsed {
    regions: Vec<ConflictRegion>,
    side_labels: Vec<String>,
    base_label: Option<String>,
    assembled_sides: Vec<Vec<u8>>,
    assembled_base: Option<Vec<u8>>,
}

fn jj_segment_side(segment: &JjSegment) -> String {
    let mut out = String::new();
    for line in &segment.lines {
        if segment.is_diff {
            if line.starts_with('+') || line.starts_with(' ') {
                out.push_str(&line[1..]);
            }
        } else {
            out.push_str(line);
        }
    }
    out
}

fn jj_segment_base(segment: &JjSegment) -> String {
    let mut out = String::new();
    for line in &segment.lines {
        if line.starts_with('-') || line.starts_with(' ') {
            out.push_str(&line[1..]);
        }
    }
    out
}

/// Length of the leading run of `marker` in `content` when it is a
/// plausible jj block marker: at least 7 copies, followed by end-of-line
/// or whitespace. jj lengthens the whole marker run (to 11, say) when a
/// side's own content contains marker-looking lines, so shorter runs in
/// content are not markers for that block.
fn jj_marker_run(content: &str, marker: char) -> Option<usize> {
    let run = content.chars().take_while(|c| *c == marker).count();
    if run < 7 {
        return None;
    }
    let rest = &content[run..];
    if rest.is_empty() || rest.starts_with(|c: char| c.is_whitespace()) {
        Some(run)
    } else {
        None
    }
}

/// Opening `<<<<<<< conflict ...` line: a `<` run whose remainder is empty
/// or the ` conflict ...` header jj emits, so marker-like common text
/// before a block is not mistaken for its opening.
fn jj_opening_run(content: &str) -> Option<usize> {
    let run = jj_marker_run(content, '<')?;
    let rest = &content[run..];
    if rest.is_empty() || rest.starts_with(" conflict") {
        Some(run)
    } else {
        None
    }
}

/// Closing `>>>>>>> conflict ... ends` line for a block opened with run
/// length `marker_len`.
fn jj_closing_run(content: &str, marker_len: usize) -> bool {
    match jj_marker_run(content, '>') {
        Some(run) if run == marker_len => {
            let rest = &content[run..];
            rest.is_empty() || rest.starts_with(" conflict")
        }
        _ => false,
    }
}

/// Parse jj materialized conflict blocks. `None` means malformed or
/// unterminated. Assembled sides/base are the true full texts rebuilt from
/// the common text plus each block's per-side hunks. Each block's marker
/// run length is derived from its opening `<<<<<...` line, and segment /
/// closing markers must use that same run length.
fn parse_jj_blocks(raw: &str) -> Option<JjParsed> {
    let mut regions: Vec<ConflictRegion> = Vec::new();
    let mut side_labels: Vec<String> = Vec::new();
    let mut base_label: Option<String> = None;
    let mut assembled_sides: Vec<Vec<u8>> = Vec::new();
    let mut assembled_base: Option<Vec<u8>> = None;
    let mut prefix: Vec<u8> = Vec::new();
    let mut first_done = false;
    let mut segments: Option<Vec<JjSegment>> = None;
    let mut block_marker_len: usize = 0;

    for line in raw.split_inclusive('\n') {
        let content = strip_eol(line);
        if segments.is_none() {
            if let Some(run) = jj_opening_run(content) {
                block_marker_len = run;
                segments = Some(Vec::new());
            } else if first_done {
                for side in &mut assembled_sides {
                    side.extend_from_slice(line.as_bytes());
                }
                if let Some(base) = &mut assembled_base {
                    base.extend_from_slice(line.as_bytes());
                }
            } else {
                prefix.extend_from_slice(line.as_bytes());
            }
            continue;
        }
        // Inside a block.
        let segs = segments.as_mut().expect("inside block");
        if jj_closing_run(content, block_marker_len) {
            let finished = segments.take().expect("inside block");
            if finished.is_empty() {
                return None;
            }
            let mut region_sides: Vec<String> = Vec::new();
            let mut region_base: Option<String> = None;
            let mut labels: Vec<String> = Vec::new();
            for segment in &finished {
                labels.push(segment.label.clone().unwrap_or_default());
                region_sides.push(jj_segment_side(segment));
                if segment.is_diff && region_base.is_none() {
                    region_base = Some(jj_segment_base(segment));
                }
            }
            let first_base_label = finished
                .iter()
                .find(|s| s.is_diff)
                .and_then(|s| s.base_label.clone());
            if !first_done {
                assembled_sides = vec![prefix.clone(); region_sides.len()];
                assembled_base = region_base.as_ref().map(|_| prefix.clone());
                side_labels = labels.clone();
                base_label = first_base_label;
                first_done = true;
            } else if region_sides.len() != assembled_sides.len() {
                return None;
            }
            for (slot, side) in assembled_sides.iter_mut().zip(region_sides.iter()) {
                slot.extend_from_slice(side.as_bytes());
            }
            match (&mut assembled_base, &region_base) {
                (Some(acc), Some(hunk)) => acc.extend_from_slice(hunk.as_bytes()),
                (Some(_), None) => assembled_base = None,
                _ => {}
            }
            regions.push(ConflictRegion {
                base: region_base,
                sides: region_sides,
            });
        } else if jj_marker_run(content, '%') == Some(block_marker_len) {
            let after = content[block_marker_len..].trim_start();
            let label = after
                .strip_prefix("diff from:")
                .map(|s| s.trim().to_string());
            segs.push(JjSegment {
                is_diff: true,
                label: None,
                base_label: label,
                lines: Vec::new(),
            });
        } else if jj_marker_run(content, '+') == Some(block_marker_len) {
            let label = content[block_marker_len..].trim().to_string();
            segs.push(JjSegment {
                is_diff: false,
                label: Some(label),
                lines: Vec::new(),
                base_label: None,
            });
        } else if jj_marker_run(content, '\\') == Some(block_marker_len) {
            let after = content[block_marker_len..].trim_start();
            let label = after.strip_prefix("to:").map(|s| s.trim().to_string());
            match segs.last_mut() {
                Some(segment) if segment.is_diff => segment.label = label,
                _ => return None,
            }
        } else {
            match segs.last_mut() {
                Some(segment) => segment.lines.push(line.to_string()),
                None => return None,
            }
        }
    }
    if segments.is_some() {
        return None;
    }
    Some(JjParsed {
        regions,
        side_labels,
        base_label,
        assembled_sides,
        assembled_base,
    })
}

fn is_hex_token(token: &str) -> bool {
    token.len() >= 8 && token.chars().all(|c| c.is_ascii_hexdigit())
}

/// The commit-id token of a jj materialized label such as
/// `tpokwxzw 9c84f70f "A"` (the hex token, preferring the second field).
fn jj_label_commit(label: &str) -> Option<String> {
    let tokens: Vec<&str> = label.split_whitespace().collect();
    if let Some(second) = tokens.get(1) {
        if is_hex_token(second) {
            return Some(second.to_string());
        }
    }
    tokens
        .iter()
        .find(|token| is_hex_token(token) && token.len() <= 40)
        .map(|token| token.to_string())
}

// --- load ------------------------------------------------------------------

pub fn load(
    root: &std::path::Path,
    backend: deccy::vcs::Backend,
    path_var: &std::ffi::OsStr,
    path: &str,
) -> Result<ConflictDocument, deccy::refusal::Refusal> {
    if backend == deccy::vcs::Backend::None {
        return Err(none_refusal());
    }
    let safe = validate_path(root, path)?;
    match backend {
        deccy::vcs::Backend::Git => load_git(root, path_var, &safe),
        deccy::vcs::Backend::Jj => load_jj(root, path_var, &safe),
        deccy::vcs::Backend::None => Err(none_refusal()),
    }
}

fn load_git(
    root: &Path,
    path_var: &OsStr,
    safe: &SafePath,
) -> Result<ConflictDocument, deccy::refusal::Refusal> {
    let stages = git_unmerged(root, path_var, &safe.relative)?;
    let mut by_stage: BTreeMap<u32, String> = BTreeMap::new();
    for (stage, oid) in stages {
        by_stage.entry(stage).or_insert(oid);
    }
    let stage_side = |stage: u32,
                      _label: &str|
     -> Result<(Option<String>, SideState), deccy::refusal::Refusal> {
        match by_stage.get(&stage) {
            Some(oid) => {
                let bytes = git_blob(root, path_var, oid)?;
                Ok((Some(oid.clone()), SideState::Present(bytes)))
            }
            None => Ok((None, SideState::Absent)),
        }
    };
    let (base_id, base_state) = stage_side(1, "stage 1 (base)")?;
    let base = match base_state {
        SideState::Present(bytes) => Some(ConflictSide {
            label: "stage 1 (base)".to_string(),
            id: base_id,
            state: SideState::Present(bytes),
        }),
        SideState::Absent => None,
    };
    let mut sides = Vec::new();
    for (stage, label) in [(2u32, "stage 2 (ours)"), (3u32, "stage 3 (theirs)")] {
        let (id, state) = stage_side(stage, label)?;
        sides.push(ConflictSide {
            label: label.to_string(),
            id,
            state,
        });
    }
    let (working, working_too_large, _exists) = read_working(&safe.full, &safe.relative)?;
    let kind = determine_kind(working_too_large, working.as_deref(), &sides, base.as_ref());
    let raw = match (&kind, &working) {
        (ConflictContentKind::Text, Some(bytes)) => {
            std::str::from_utf8(bytes).ok().map(str::to_string)
        }
        _ => None,
    };
    let regions = match (&kind, &raw) {
        (ConflictContentKind::Text, Some(text)) => parse_git_regions(text).unwrap_or_default(),
        _ => Vec::new(),
    };
    Ok(ConflictDocument {
        path: safe.relative.clone(),
        backend: deccy::vcs::Backend::Git,
        base,
        sides,
        raw,
        kind,
        regions,
    })
}

fn load_jj(
    root: &Path,
    path_var: &OsStr,
    safe: &SafePath,
) -> Result<ConflictDocument, deccy::refusal::Refusal> {
    let (working, working_too_large, _exists) = read_working(&safe.full, &safe.relative)?;
    // Parse the working materialization when it is there. Binary working
    // files are still parsed (exactly when valid UTF-8, lossily only for
    // labels otherwise; exact side bytes then come from `jj file show`).
    let mut parsed: Option<JjParsed> = working
        .as_deref()
        .and_then(|bytes| std::str::from_utf8(bytes).ok())
        .and_then(parse_jj_blocks);
    let mut trusted = parsed.is_some();
    if parsed.is_none() {
        if let Some(bytes) = working.as_deref() {
            let lossy = String::from_utf8_lossy(bytes).into_owned();
            parsed = parse_jj_blocks(&lossy);
            trusted = false;
        }
    }

    let mut sides: Vec<ConflictSide> = Vec::new();
    let mut base: Option<ConflictSide> = None;
    let mut unresolved = false;
    if let Some(parsed_ref) = &parsed {
        if !parsed_ref.side_labels.is_empty() {
            let (built, any_unresolved) =
                jj_sides_from_parsed(root, path_var, safe, parsed_ref, trusted);
            sides = built;
            unresolved = any_unresolved;
            base = resolve_jj_base(root, path_var, safe, parsed_ref, trusted);
        }
    }
    if unresolved {
        // Lossy assembled bytes are not exact; prefer the parents' files.
        if let Some((parent_sides, parent_base)) = jj_sides_from_parents(root, path_var, safe) {
            if parent_sides.len() == sides.len() {
                sides = parent_sides;
                unresolved = false;
                if base.is_none() {
                    base = parent_base;
                }
            }
        }
    }
    if sides.is_empty() {
        // Working file missing / too large / not a materialization, but `@`
        // may still hold the conflict: read its stored materialization
        // read-only (`jj file show -r @ --ignore-working-copy`).
        if let Some((stored, stored_trusted)) = jj_stored_parsed(root, path_var, safe) {
            if !stored.side_labels.is_empty() {
                let (built, any_unresolved) =
                    jj_sides_from_parsed(root, path_var, safe, &stored, stored_trusted);
                sides = built;
                unresolved = any_unresolved;
                base = resolve_jj_base(root, path_var, safe, &stored, stored_trusted);
                parsed = Some(stored);
            }
        }
        if unresolved {
            if let Some((parent_sides, parent_base)) = jj_sides_from_parents(root, path_var, safe) {
                if parent_sides.len() == sides.len() {
                    sides = parent_sides;
                    if base.is_none() {
                        base = parent_base;
                    }
                }
            }
        }
    }
    if sides.is_empty() && jj_still_listed(root, path_var, &safe.relative).unwrap_or(false) {
        // Last resort: the conflicted commit's parents (or nearest merge
        // ancestor's parents) via read-only `jj file show`.
        if let Some((parent_sides, parent_base)) = jj_sides_from_parents(root, path_var, safe) {
            sides = parent_sides;
            if base.is_none() {
                base = parent_base;
            }
        }
    }

    let kind = determine_kind(working_too_large, working.as_deref(), &sides, base.as_ref());
    let raw = match (&kind, &working) {
        (ConflictContentKind::Text, Some(bytes)) => {
            std::str::from_utf8(bytes).ok().map(str::to_string)
        }
        _ => None,
    };
    let regions = match (&kind, &parsed) {
        (ConflictContentKind::Text, Some(parsed_ref)) => parsed_ref.regions.clone(),
        _ => Vec::new(),
    };
    Ok(ConflictDocument {
        path: safe.relative.clone(),
        backend: deccy::vcs::Backend::Jj,
        base,
        sides,
        raw,
        kind,
        regions,
    })
}

/// Build sides from a parsed materialization. Returns the sides and
/// whether any side could not be resolved exactly (only possible for a
/// lossy parse whose label commit could not be shown). Exact parses pass
/// their assembled reconstruction as the fallback; lossy parses pass
/// `None` so corrupted assembled bytes are never trusted.
fn jj_sides_from_parsed(
    root: &Path,
    path_var: &OsStr,
    safe: &SafePath,
    parsed: &JjParsed,
    trusted: bool,
) -> (Vec<ConflictSide>, bool) {
    let mut sides = Vec::new();
    let mut unresolved = false;
    for (index, label) in parsed.side_labels.iter().enumerate() {
        let token = jj_label_commit(label);
        let assembled = if trusted {
            parsed.assembled_sides.get(index).cloned()
        } else {
            None
        };
        let (id, state, resolved) =
            resolve_jj_side_bytes(root, path_var, safe, token.as_deref(), assembled);
        if !resolved {
            unresolved = true;
        }
        sides.push(ConflictSide {
            label: label.clone(),
            id,
            state,
        });
    }
    (sides, unresolved)
}

/// Exact side bytes for jj: prefer read-only `jj file show` at the label's
/// commit, then the assembled materialized reconstruction (when trusted).
/// The third result reports whether the state is exact.
fn resolve_jj_side_bytes(
    root: &Path,
    path_var: &OsStr,
    safe: &SafePath,
    token: Option<&str>,
    assembled: Option<Vec<u8>>,
) -> (Option<String>, SideState, bool) {
    if let Some(revision) = token {
        if let Ok(output) = jj_file_show_raw(root, path_var, revision, &safe.relative) {
            if output.status.success() {
                return (
                    Some(revision.to_string()),
                    SideState::Present(output.stdout),
                    true,
                );
            }
            if jj_output_indicates_absent(&output) {
                return (Some(revision.to_string()), SideState::Absent, true);
            }
        }
    }
    match assembled {
        Some(bytes) => (token.map(str::to_string), SideState::Present(bytes), true),
        None => (token.map(str::to_string), SideState::Absent, false),
    }
}

fn resolve_jj_base(
    root: &Path,
    path_var: &OsStr,
    safe: &SafePath,
    parsed: &JjParsed,
    trusted: bool,
) -> Option<ConflictSide> {
    let label = parsed.base_label.clone()?;
    let display_label = format!("base: {label}");
    let token = jj_label_commit(&label);
    if let Some(revision) = token.as_deref() {
        if let Ok(output) = jj_file_show_raw(root, path_var, revision, &safe.relative) {
            if output.status.success() {
                return Some(ConflictSide {
                    label: display_label,
                    id: Some(revision.to_string()),
                    state: SideState::Present(output.stdout),
                });
            }
            if jj_output_indicates_absent(&output) {
                return None;
            }
        }
    }
    if !trusted {
        return None;
    }
    parsed.assembled_base.clone().map(|bytes| ConflictSide {
        label: display_label,
        id: token,
        state: SideState::Present(bytes),
    })
}

/// Stored materialization at `@` via read-only `jj file show`, parsed.
/// Used when the working file is missing (or otherwise unusable) but `@`
/// still lists the path conflicted. Returns the parse and whether it was
/// exact UTF-8 (`true`) or a lossy label-only parse (`false`).
fn jj_stored_parsed(root: &Path, path_var: &OsStr, safe: &SafePath) -> Option<(JjParsed, bool)> {
    let output = jj_file_show_raw(root, path_var, "@", &safe.relative).ok()?;
    if !output.status.success() || output.stdout.len() > 16 * 1024 * 1024 {
        return None;
    }
    match std::str::from_utf8(&output.stdout) {
        Ok(text) => parse_jj_blocks(text).map(|parsed| (parsed, true)),
        Err(_) => {
            let lossy = String::from_utf8_lossy(&output.stdout).into_owned();
            parse_jj_blocks(&lossy).map(|parsed| (parsed, false))
        }
    }
}

fn jj_short_id(commit_id: &str) -> String {
    commit_id.chars().take(8).collect()
}

struct JjParentInfo {
    commit_id: String,
    label: String,
    short: String,
}

/// Parents of `revision` (in jj's parent order, which matches materialized
/// side order) as `change short "description"` labels, read-only.
fn jj_parent_infos(root: &Path, path_var: &OsStr, revision: &str) -> Vec<JjParentInfo> {
    let template = r#"parents.map(|c| c.change_id() ++ " " ++ c.commit_id() ++ " \"" ++ c.description().first_line() ++ "\"").join("\n")"#;
    let args = vec![
        "log".to_string(),
        "-r".to_string(),
        revision.to_string(),
        "--no-graph".to_string(),
        "-T".to_string(),
        template.to_string(),
        "--ignore-working-copy".to_string(),
    ];
    let mut infos = Vec::new();
    if let Ok(output) = exec_raw(root, path_var, "jj", &args) {
        if output.status.success() {
            for line in String::from_utf8_lossy(&output.stdout).lines() {
                let line = line.trim_end();
                if line.is_empty() {
                    continue;
                }
                let mut fields = line.splitn(3, ' ');
                let change = fields.next().unwrap_or("");
                let commit = fields.next().unwrap_or("");
                let desc = fields.next().unwrap_or("").trim();
                if commit.is_empty() || !commit.chars().all(|c| c.is_ascii_hexdigit()) {
                    continue;
                }
                let short = jj_short_id(commit);
                let label = if desc.is_empty() {
                    commit.to_string()
                } else {
                    format!("{change} {short} {desc}")
                };
                infos.push(JjParentInfo {
                    commit_id: commit.to_string(),
                    label,
                    short,
                });
            }
            if !infos.is_empty() {
                return infos;
            }
        }
    }
    // Fallback template: commit ids only.
    let args = vec![
        "log".to_string(),
        "-r".to_string(),
        revision.to_string(),
        "--no-graph".to_string(),
        "-T".to_string(),
        r#"parents.map(|c| c.commit_id()).join("\n")"#.to_string(),
        "--ignore-working-copy".to_string(),
    ];
    if let Ok(output) = exec_raw(root, path_var, "jj", &args) {
        if output.status.success() {
            for line in String::from_utf8_lossy(&output.stdout).lines() {
                let commit = line.trim();
                if commit.is_empty() || !commit.chars().all(|c| c.is_ascii_hexdigit()) {
                    continue;
                }
                infos.push(JjParentInfo {
                    short: jj_short_id(commit),
                    label: commit.to_string(),
                    commit_id: commit.to_string(),
                });
            }
        }
    }
    infos
}

/// Whether `jj resolve --list -r <revision>` lists `relative`, read-only.
fn jj_listed_at_revision(root: &Path, path_var: &OsStr, revision: &str, relative: &str) -> bool {
    let args = vec![
        "resolve".to_string(),
        "--list".to_string(),
        "-r".to_string(),
        revision.to_string(),
        "--ignore-working-copy".to_string(),
    ];
    let Ok(output) = exec_raw(root, path_var, "jj", &args) else {
        return false;
    };
    if !output.status.success() {
        return false;
    }
    let target = normalize_for_match(relative);
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter_map(parse_jj_conflict_line)
        .any(|listed| normalize_for_match(&listed.path) == target)
}

/// Base side from the fork point of `parents`, read-only. `None` when
/// there is no single fork point, it is the root, or its file is absent.
fn jj_fork_point_base(
    root: &Path,
    path_var: &OsStr,
    safe: &SafePath,
    parents: &[JjParentInfo],
) -> Option<ConflictSide> {
    if parents.len() < 2 {
        return None;
    }
    let joined = parents
        .iter()
        .map(|p| p.commit_id.as_str())
        .collect::<Vec<_>>()
        .join(" | ");
    let revset = format!("exactly(fork_point({joined}), 1)");
    let args = vec![
        "log".to_string(),
        "-r".to_string(),
        revset,
        "--no-graph".to_string(),
        "-T".to_string(),
        r#"change_id ++ " " ++ commit_id ++ " " ++ description.first_line()"#.to_string(),
        "--ignore-working-copy".to_string(),
    ];
    let output = exec_raw(root, path_var, "jj", &args).ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let line = text.lines().find(|l| !l.trim().is_empty())?;
    let mut fields = line.splitn(3, ' ');
    let change = fields.next().unwrap_or("");
    let commit = fields.next().unwrap_or("");
    let desc = fields.next().unwrap_or("").trim();
    if commit.is_empty()
        || !commit.chars().all(|c| c.is_ascii_hexdigit())
        || commit.chars().all(|c| c == '0')
    {
        return None;
    }
    let output = jj_file_show_raw(root, path_var, commit, &safe.relative).ok()?;
    if !output.status.success() {
        return None;
    }
    let short = jj_short_id(commit);
    let label = if desc.is_empty() {
        format!("base: {change} {short}")
    } else {
        format!("base: {change} {short} \"{desc}\"")
    };
    Some(ConflictSide {
        label,
        id: Some(short),
        state: SideState::Present(output.stdout),
    })
}

/// Sides (and base where derivable) from the conflicted commit's parents
/// via read-only `jj file show --ignore-working-copy` at each parent. When
/// `@` has fewer than two parents (a conflict inherited from a merge
/// ancestor), the nearest merge ancestor still listing the path supplies
/// the side parents. `None` unless at least two side parents are found.
fn jj_sides_from_parents(
    root: &Path,
    path_var: &OsStr,
    safe: &SafePath,
) -> Option<(Vec<ConflictSide>, Option<ConflictSide>)> {
    let mut source = jj_parent_infos(root, path_var, "@");
    if source.len() < 2 {
        let args = vec![
            "log".to_string(),
            "-r".to_string(),
            "ancestors(@) & merges()".to_string(),
            "--no-graph".to_string(),
            "-T".to_string(),
            "commit_id".to_string(),
            "--ignore-working-copy".to_string(),
        ];
        if let Ok(output) = exec_raw(root, path_var, "jj", &args) {
            if output.status.success() {
                let text = String::from_utf8_lossy(&output.stdout).into_owned();
                for line in text.lines() {
                    let commit = line.trim();
                    if commit.is_empty() {
                        continue;
                    }
                    if jj_listed_at_revision(root, path_var, commit, &safe.relative) {
                        let parents = jj_parent_infos(root, path_var, commit);
                        if parents.len() >= 2 {
                            source = parents;
                            break;
                        }
                    }
                }
            }
        }
    }
    if source.len() < 2 {
        return None;
    }
    let mut sides = Vec::new();
    for parent in &source {
        let state = match jj_file_show_raw(root, path_var, &parent.commit_id, &safe.relative) {
            Ok(output) if output.status.success() => SideState::Present(output.stdout),
            _ => SideState::Absent,
        };
        sides.push(ConflictSide {
            label: parent.label.clone(),
            id: Some(parent.short.clone()),
            state,
        });
    }
    let base = jj_fork_point_base(root, path_var, safe, &source);
    Some((sides, base))
}

// --- resolution ------------------------------------------------------------

fn finalize_git(
    root: &Path,
    path_var: &OsStr,
    safe: &SafePath,
    wrote: bool,
) -> Result<ResolveOutcome, ResolveFailure> {
    git_add(root, path_var, &safe.relative).map_err(|r| fail(wrote, r))?;
    let empty = git_unmerged_empty(root, path_var, &safe.relative).map_err(|r| fail(wrote, r))?;
    if !empty {
        return Err(fail(
            wrote,
            deccy::refusal::Refusal::new(format!(
                "git still reports {path} as unmerged after staging",
                path = safe.relative
            ))
            .with_evidence(format!("command: git ls-files -u -z -- {}", safe.relative))
            .with_evidence(format!("path: {}", safe.relative)),
        ));
    }
    Ok(ResolveOutcome::Resolved)
}

fn finalize_jj(
    root: &Path,
    path_var: &OsStr,
    safe: &SafePath,
    wrote: bool,
) -> Result<ResolveOutcome, ResolveFailure> {
    jj_snapshot(root, path_var).map_err(|r| fail(wrote, r))?;
    let still = jj_still_listed(root, path_var, &safe.relative).map_err(|r| fail(wrote, r))?;
    if still {
        return Ok(ResolveOutcome::Partial {
            message: format!("{} is still listed as conflicted by jj", safe.relative),
        });
    }
    Ok(ResolveOutcome::Resolved)
}

fn finalize(
    root: &Path,
    backend: deccy::vcs::Backend,
    path_var: &OsStr,
    safe: &SafePath,
    wrote: bool,
) -> Result<ResolveOutcome, ResolveFailure> {
    match backend {
        deccy::vcs::Backend::Git => finalize_git(root, path_var, safe, wrote),
        deccy::vcs::Backend::Jj => finalize_jj(root, path_var, safe, wrote),
        deccy::vcs::Backend::None => Err(fail(false, none_refusal())),
    }
}

fn out_of_range_refusal(path: &str, index: usize, count: usize) -> deccy::refusal::Refusal {
    deccy::refusal::Refusal::new(format!("conflict side {index} does not exist for {path}"))
        .with_evidence(format!("path: {path}"))
        .with_evidence(format!("side index: {index}"))
        .with_evidence(format!("side count: {count}"))
}

pub fn take_side(
    root: &std::path::Path,
    backend: deccy::vcs::Backend,
    path_var: &std::ffi::OsStr,
    path: &str,
    side_index: usize,
) -> Result<ResolveOutcome, ResolveFailure> {
    if backend == deccy::vcs::Backend::None {
        return Err(fail(false, none_refusal()));
    }
    let safe = validate_path(root, path).map_err(|r| fail(false, r))?;
    // Verify the path is actually conflicted before anything is written.
    // A clean git path has no unmerged stages (load would otherwise yield
    // Absent sides and taking one would delete the file); a jj path must
    // still be listed by `resolve --list` at `@` (read-only). Legitimate
    // modify/delete conflicts have stages/listing, so they still pass.
    let is_conflicted = match backend {
        deccy::vcs::Backend::Git => match git_unmerged(root, path_var, &safe.relative) {
            Ok(stages) => !stages.is_empty(),
            Err(refusal) => return Err(fail(false, refusal)),
        },
        deccy::vcs::Backend::Jj => match jj_still_listed(root, path_var, &safe.relative) {
            Ok(listed) => listed,
            Err(refusal) => return Err(fail(false, refusal)),
        },
        deccy::vcs::Backend::None => false,
    };
    if !is_conflicted {
        return Err(fail(
            false,
            deccy::refusal::Refusal::new(format!(
                "path {} is not conflicted; refusing to take a side",
                safe.relative
            ))
            .with_evidence(format!("path: {}", safe.relative))
            .with_evidence(format!("backend: {backend:?}")),
        ));
    }
    // Load first (read-only for both backends): validates the index before
    // anything is written and supplies the exact side bytes.
    let doc = load(root, backend, path_var, path).map_err(|r| fail(false, r))?;
    let side = doc
        .sides
        .get(side_index)
        .ok_or_else(|| {
            fail(
                false,
                out_of_range_refusal(&safe.relative, side_index, doc.sides.len()),
            )
        })?
        .clone();

    // jj, 2-sided: prefer the native tool for an existing regular text side.
    let regular_working_file = std::fs::symlink_metadata(&safe.full)
        .map(|md| md.is_file() && !md.file_type().is_symlink())
        .unwrap_or(false);
    if backend == deccy::vcs::Backend::Jj
        && doc.sides.len() == 2
        && doc.kind == ConflictContentKind::Text
        && regular_working_file
        && matches!(side.state, SideState::Present(_))
    {
        let tool = if side_index == 0 { ":ours" } else { ":theirs" };
        let args = vec![
            "resolve".to_string(),
            format!("--tool={tool}"),
            "--".to_string(),
            safe.relative.clone(),
        ];
        if exec_ok(root, path_var, "jj", &args).is_ok() {
            return match jj_still_listed(root, path_var, &safe.relative) {
                Ok(false) => Ok(ResolveOutcome::Resolved),
                Ok(true) => Ok(ResolveOutcome::Partial {
                    message: format!(
                        "{} is still listed as conflicted by jj after native resolve",
                        safe.relative
                    ),
                }),
                Err(r) => Err(fail(true, r)),
            };
        }
        // Native tool refused: fall through to writing the exact side bytes.
    }

    match &side.state {
        SideState::Present(bytes) => {
            atomic_write(&safe.full, &safe.relative, bytes).map_err(|r| fail(false, r))?;
        }
        SideState::Absent => {
            remove_working_file(&safe.full, &safe.relative).map_err(|r| fail(false, r))?;
        }
    }
    finalize(root, backend, path_var, &safe, true)
}

pub fn resolve_with_bytes(
    root: &std::path::Path,
    backend: deccy::vcs::Backend,
    path_var: &std::ffi::OsStr,
    path: &str,
    bytes: Option<&[u8]>,
) -> Result<ResolveOutcome, ResolveFailure> {
    if backend == deccy::vcs::Backend::None {
        return Err(fail(false, none_refusal()));
    }
    let safe = validate_path(root, path).map_err(|r| fail(false, r))?;
    write_or_remove(&safe, bytes).map_err(|r| fail(false, r))?;
    finalize(root, backend, path_var, &safe, true)
}

pub fn mark_resolved(
    root: &std::path::Path,
    backend: deccy::vcs::Backend,
    path_var: &std::ffi::OsStr,
    path: &str,
) -> Result<ResolveOutcome, ResolveFailure> {
    if backend == deccy::vcs::Backend::None {
        return Err(fail(false, none_refusal()));
    }
    let safe = validate_path(root, path).map_err(|r| fail(false, r))?;
    // Never rewrite the file: only stage (git) or snapshot (jj) what is there.
    finalize(root, backend, path_var, &safe, false)
}

// --- Stage 5 per-region resolution ---------------------------------------

pub fn resolve_regions(
    doc: &ConflictDocument,
    choices: &[Option<RegionChoice>],
) -> Result<Vec<u8>, deccy::refusal::Refusal> {
    if doc.kind != ConflictContentKind::Text {
        return Err(deccy::refusal::Refusal::new(format!(
            "per-region resolution requires a Text conflict document, got {:?} for {}",
            doc.kind, doc.path
        ))
        .with_evidence(format!("path: {}", doc.path))
        .with_evidence(format!("kind: {:?}", doc.kind)));
    }
    let Some(raw) = doc.raw.as_deref() else {
        return Err(deccy::refusal::Refusal::new(format!(
            "per-region resolution needs the raw text of {}",
            doc.path
        ))
        .with_evidence(format!("path: {}", doc.path))
        .with_evidence("raw: absent"));
    };
    if doc.regions.is_empty() {
        return Err(deccy::refusal::Refusal::new(format!(
            "incomplete per-region choices: {} has no conflict regions (region count 0)",
            doc.path
        ))
        .with_evidence(format!("path: {}", doc.path))
        .with_evidence("region count: 0"));
    }
    if choices.len() != doc.regions.len() {
        return Err(deccy::refusal::Refusal::new(format!(
            "incomplete per-region choices for {}: region count is {} but {} choices were provided",
            doc.path,
            doc.regions.len(),
            choices.len()
        ))
        .with_evidence(format!("path: {}", doc.path))
        .with_evidence(format!("region count: {}", doc.regions.len()))
        .with_evidence(format!("choices provided: {}", choices.len())));
    }
    // Validate every choice against its region, collecting replacement texts.
    let mut replacements: Vec<String> = Vec::with_capacity(doc.regions.len());
    for (index, (region, choice)) in doc.regions.iter().zip(choices.iter()).enumerate() {
        let Some(choice) = choice else {
            return Err(deccy::refusal::Refusal::new(format!(
                "incomplete per-region choices for {}: region {} has no choice (region count {})",
                doc.path,
                index + 1,
                doc.regions.len()
            ))
            .with_evidence(format!("path: {}", doc.path))
            .with_evidence(format!("region: {}", index + 1)));
        };
        let text = match choice {
            RegionChoice::Side(side_index) => {
                region.sides.get(*side_index).cloned().ok_or_else(|| {
                    deccy::refusal::Refusal::new(format!(
                        "invalid side {side_index} for region {} of {}: the region has {} side(s)",
                        index + 1,
                        doc.path,
                        region.sides.len()
                    ))
                    .with_evidence(format!("path: {}", doc.path))
                    .with_evidence(format!("region: {}", index + 1))
                    .with_evidence(format!("side index: {side_index}"))
                    .with_evidence(format!("side count: {}", region.sides.len()))
                })?
            }
            RegionChoice::Both => {
                if region.sides.len() < 2 {
                    return Err(deccy::refusal::Refusal::new(format!(
                        "both choices need at least two sides in region {} of {} (side count {})",
                        index + 1,
                        doc.path,
                        region.sides.len()
                    ))
                    .with_evidence(format!("path: {}", doc.path))
                    .with_evidence(format!("region: {}", index + 1)));
                }
                let mut both = region.sides[0].clone();
                both.push_str(&region.sides[1]);
                both
            }
            RegionChoice::Base => region.base.clone().ok_or_else(|| {
                deccy::refusal::Refusal::new(format!(
                    "region {} of {} has no base text to choose as base",
                    index + 1,
                    doc.path
                ))
                .with_evidence(format!("path: {}", doc.path))
                .with_evidence(format!("region: {}", index + 1))
            })?,
        };
        replacements.push(text);
    }
    // Locate each conflict block's span in the raw text, in either git
    // marker form or jj materialized form, and prove the parsed regions
    // align exactly with the document's regions before replacing anything.
    let spans = find_region_spans(raw, &doc.regions).ok_or_else(|| {
        deccy::refusal::Refusal::new(format!(
            "cannot align conflict regions with the raw text of {} (unalignable regions)",
            doc.path
        ))
        .with_evidence(format!("path: {}", doc.path))
        .with_evidence(format!("region count: {}", doc.regions.len()))
    })?;
    if spans.len() != doc.regions.len() {
        return Err(deccy::refusal::Refusal::new(format!(
            "incomplete alignment for {}: region count mismatch between regions and raw markers",
            doc.path
        ))
        .with_evidence(format!("path: {}", doc.path))
        .with_evidence(format!("region count: {}", doc.regions.len())));
    }
    let mut out = String::new();
    let mut cursor = 0usize;
    for ((start, end), replacement) in spans.iter().zip(replacements.iter()) {
        out.push_str(&raw[cursor..*start]);
        out.push_str(replacement);
        cursor = *end;
    }
    out.push_str(&raw[cursor..]);
    Ok(out.into_bytes())
}

/// Split `raw` into `(start, end, line)` triples with byte offsets, keeping
/// line terminators (`split_inclusive`) so common text round-trips exactly,
/// including CRLF endings and a final line without a newline.
fn line_spans(raw: &str) -> Vec<(usize, usize, &str)> {
    let mut lines = Vec::new();
    let mut start = 0usize;
    for line in raw.split_inclusive('\n') {
        let end = start + line.len();
        lines.push((start, end, line));
        start = end;
    }
    lines
}

/// Span-aware twin of [`parse_git_regions`]: `(start, end)` byte ranges of
/// each complete git merge/diff3 block, plus the regions parsed from them.
/// `None` means malformed or unterminated, exactly as the plain parser.
fn parse_git_region_spans(raw: &str) -> Option<Vec<(usize, usize, ConflictRegion)>> {
    #[derive(PartialEq)]
    enum State {
        Ours,
        Base,
        Theirs,
    }
    let lines = line_spans(raw);
    let mut regions = Vec::new();
    let mut index = 0usize;
    while index < lines.len() {
        if !is_marker(strip_eol(lines[index].2), '<') {
            index += 1;
            continue;
        }
        let block_start = lines[index].0;
        let mut ours = String::new();
        let mut base = String::new();
        let mut theirs = String::new();
        let mut has_base = false;
        let mut state = State::Ours;
        let mut closed = false;
        let mut block_end = 0usize;
        index += 1;
        while index < lines.len() {
            let inner = lines[index].2;
            let content = strip_eol(inner);
            match state {
                State::Ours => {
                    if is_marker(content, '<') {
                        return None;
                    } else if is_marker(content, '|') {
                        has_base = true;
                        state = State::Base;
                    } else if is_separator(content) {
                        state = State::Theirs;
                    } else if is_marker(content, '>') {
                        return None;
                    } else {
                        ours.push_str(inner);
                    }
                }
                State::Base => {
                    if is_marker(content, '<') || is_marker(content, '|') || is_marker(content, '>')
                    {
                        return None;
                    } else if is_separator(content) {
                        state = State::Theirs;
                    } else {
                        base.push_str(inner);
                    }
                }
                State::Theirs => {
                    if is_marker(content, '>') {
                        closed = true;
                        block_end = lines[index].1;
                        index += 1;
                        break;
                    } else if is_marker(content, '<')
                        || is_marker(content, '|')
                        || is_separator(content)
                    {
                        return None;
                    } else {
                        theirs.push_str(inner);
                    }
                }
            }
            index += 1;
        }
        if !closed {
            return None;
        }
        regions.push((
            block_start,
            block_end,
            ConflictRegion {
                base: has_base.then_some(base),
                sides: vec![ours, theirs],
            },
        ));
    }
    Some(regions)
}

/// Byte spans of each jj materialized block in `raw`, using the same
/// marker-run rules as [`parse_jj_blocks`] (opening run length must match
/// the closing run). `None` means unterminated; no blocks gives `Some([])`.
fn parse_jj_region_spans(raw: &str) -> Option<Vec<(usize, usize)>> {
    let lines = line_spans(raw);
    let mut spans = Vec::new();
    let mut index = 0usize;
    while index < lines.len() {
        let Some(run) = jj_opening_run(strip_eol(lines[index].2)) else {
            index += 1;
            continue;
        };
        let block_start = lines[index].0;
        index += 1;
        let mut closed = false;
        while index < lines.len() {
            if jj_closing_run(strip_eol(lines[index].2), run) {
                spans.push((block_start, lines[index].1));
                closed = true;
                index += 1;
                break;
            }
            index += 1;
        }
        if !closed {
            return None;
        }
    }
    Some(spans)
}

/// Align `doc_regions` with the conflict blocks in `raw`. Tries the git
/// marker form first (whose span parser also rebuilds the regions), then
/// the jj materialized form (validated against the existing jj parser,
/// whose reconstructed region sides are what replacements use). Either
/// way the parsed regions must equal the document's regions exactly.
fn find_region_spans(raw: &str, doc_regions: &[ConflictRegion]) -> Option<Vec<(usize, usize)>> {
    if let Some(git_spans) = parse_git_region_spans(raw) {
        let parsed: Vec<ConflictRegion> = git_spans
            .iter()
            .map(|(_, _, region)| region.clone())
            .collect();
        if parsed == doc_regions {
            return Some(
                git_spans
                    .into_iter()
                    .map(|(start, end, _)| (start, end))
                    .collect(),
            );
        }
    }
    if let Some(parsed) = parse_jj_blocks(raw) {
        if parsed.regions == doc_regions {
            if let Some(spans) = parse_jj_region_spans(raw) {
                if spans.len() == doc_regions.len() {
                    return Some(spans);
                }
            }
        }
    }
    None
}
