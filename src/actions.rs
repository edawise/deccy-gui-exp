//! Pure helpers for step 5 (actions): argv construction, binary discovery and run rendering.
//!
//! This module deliberately contains no gpui types and spawns no processes. The view owns the
//! `Task`, the drawer, the clipboard and the toast; everything here can be tested headlessly.

use std::fs;
use std::path::{Path, PathBuf};

use crate::model::Model;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    Validate,
    ValidateMerge,
    Repin { id: String },
    RefreshClaims { id: String },
    RepinAll { ids: Vec<String> },
}

impl Action {
    /// Button/drawer label.
    pub fn label(&self) -> String {
        match self {
            Action::Validate => "validate".to_string(),
            Action::ValidateMerge => "validate --merge".to_string(),
            Action::Repin { .. } => "repin".to_string(),
            Action::RefreshClaims { .. } => "refresh claims".to_string(),
            Action::RepinAll { ids } => format!("repin all ({})", ids.len()),
        }
    }

    /// First command to run. For `RepinAll` this is the first of several commands.
    pub fn argv(&self) -> Vec<String> {
        match self {
            Action::Validate => vec!["validate".to_string()],
            Action::ValidateMerge => vec!["validate".to_string(), "--merge".to_string()],
            Action::Repin { id } => vec![
                "link".to_string(),
                id.clone(),
                "--repin".to_string(),
            ],
            Action::RefreshClaims { id } => vec![
                "claim".to_string(),
                id.clone(),
                "--refresh".to_string(),
            ],
            Action::RepinAll { ids } => ids
                .first()
                .map(|id| {
                    vec![
                        "link".to_string(),
                        id.clone(),
                        "--repin".to_string(),
                    ]
                })
                .unwrap_or_default(),
        }
    }

    /// One argv per command, in order. Exactly one for every variant except `RepinAll`.
    pub fn argvs(&self) -> Vec<Vec<String>> {
        match self {
            Action::RepinAll { ids } => ids
                .iter()
                .map(|id| Action::Repin { id: id.clone() }.argv())
                .collect(),
            _ => vec![self.argv()],
        }
    }
}

/// Sorted ids of connectors (`deccy::record::Kind::Connector`) with `bad.stale > 0`.
pub fn stale_connectors(model: &Model) -> Vec<String> {
    let mut ids: Vec<String> = model
        .nodes
        .values()
        .filter(|node| {
            node.kind == deccy::record::Kind::Connector && node.bad.stale > 0
        })
        .map(|node| node.id.clone())
        .collect();
    ids.sort();
    ids
}

/// Sorted ids of nodes with `bad.drift > 0`, regardless of kind.
pub fn drift_nodes(model: &Model) -> Vec<String> {
    let mut ids: Vec<String> = model
        .nodes
        .values()
        .filter(|node| node.bad.drift > 0)
        .map(|node| node.id.clone())
        .collect();
    ids.sort();
    ids
}

/// Global validate actions first, then actions for the selected node, then `RepinAll` when
/// nothing is selected and there are stale connectors.
pub fn available_actions(model: &Model, selected: Option<&str>) -> Vec<Action> {
    let mut actions = vec![Action::Validate, Action::ValidateMerge];
    let stale = stale_connectors(model);
    let drift = drift_nodes(model);
    if let Some(node) = selected.and_then(|id| model.nodes.get(id)) {
        if node.kind == deccy::record::Kind::Connector && stale.contains(&node.id) {
            actions.push(Action::Repin { id: node.id.clone() });
        }
        if drift.contains(&node.id) {
            actions.push(Action::RefreshClaims { id: node.id.clone() });
        }
    } else if selected.is_none() && !stale.is_empty() {
        actions.push(Action::RepinAll { ids: stale });
    }
    actions
}

/// Discovery order: explicit, `$DECCY_BIN`, PATH dirs, debug fallback, release fallback.
/// Candidates must be files and, on Unix, executable.
pub fn discover_binary(
    explicit: Option<PathBuf>,
    env_value: Option<PathBuf>,
    path_dirs: impl Iterator<Item = PathBuf>,
    manifest_dir: &Path,
) -> Option<PathBuf> {
    let fallback = manifest_dir
        .join("..")
        .join("deccy-git-hack")
        .join("target");
    explicit
        .into_iter()
        .chain(env_value)
        .chain(path_dirs.map(|dir| dir.join("deccy")))
        .chain([
            fallback.join("debug").join("deccy"),
            fallback.join("release").join("deccy"),
        ])
        .find(|candidate| is_executable_file(candidate))
}

fn is_executable_file(path: &Path) -> bool {
    let Ok(metadata) = fs::metadata(path) else {
        return false;
    };
    if !metadata.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        metadata.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

/// One completed (or cancelled) CLI invocation, as held by the drawer log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Run {
    pub label: String,
    pub argv: Vec<String>,
    pub exit: Option<i32>,
    pub stdout: String,
    pub stderr: String,
}

impl Run {
    /// `label · exit <code>`, or `label · signal` when there is no exit code.
    pub fn header(&self) -> String {
        match self.exit {
            Some(code) => format!("{} · exit {code}", self.label),
            None => format!("{} · signal", self.label),
        }
    }

    /// `$ <argv joined by spaces>`, then trimmed stdout, then trimmed stderr. Internal lines
    /// are kept verbatim; trailing blank lines are dropped.
    pub fn body(&self) -> String {
        let mut lines = vec![format!("$ {}", self.argv.join(" "))];
        let stdout = self.stdout.trim_end();
        if !stdout.is_empty() {
            lines.push(stdout.to_string());
        }
        let stderr = self.stderr.trim_end();
        if !stderr.is_empty() {
            lines.push(stderr.to_string());
        }
        lines.join("\n")
    }

    /// Only `Some(0)` is success; other codes and missing codes are failures.
    pub fn failed(&self) -> bool {
        self.exit != Some(0)
    }
}

/// `(program, args)` for `sh -c 'exec <editor> "$1"' sh <path>`.
pub fn editor_invocation(
    visual: Option<&str>,
    editor: Option<&str>,
    path: &Path,
) -> (String, Vec<String>) {
    let chosen = visual
        .filter(|value| !value.is_empty())
        .or_else(|| editor.filter(|value| !value.is_empty()))
        .unwrap_or("open -t");
    (
        "/bin/sh".to_string(),
        vec![
            "-c".to_string(),
            format!("exec {chosen} \"$1\""),
            "sh".to_string(),
            path.to_string_lossy().into_owned(),
        ],
    )
}

/// Toast text for a copied id: the node's known short when available, otherwise its 8-char
/// prefix (or the whole id if shorter than 8 chars).
pub fn copy_toast(model: &Model, id: &str) -> String {
    let short = model
        .nodes
        .get(id)
        .map(|node| node.short.clone())
        .unwrap_or_else(|| id.chars().take(8).collect());
    format!("copied {short}")
}

// ---------------------------------------------------------------------------------------------
// Runner and view wiring. Everything above this line is pure; everything below may use gpui.

use std::process::{Command, Output};
use std::time::Duration;

use gpui::Context;

use crate::view::AppView;

/// One CLI result, including spawn failures, as a drawer entry.
fn run_from_output(label: &str, argv: Vec<String>, result: std::io::Result<Output>) -> Run {
    match result {
        Ok(output) => Run {
            label: label.to_string(),
            argv,
            exit: output.status.code(),
            stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
        },
        Err(error) => Run {
            label: label.to_string(),
            argv,
            exit: None,
            stdout: String::new(),
            stderr: error.to_string(),
        },
    }
}

impl AppView {
    /// Start one action slot. A second click while a task is in flight is a no-op.
    pub(crate) fn start_actions(&mut self, actions: Vec<Action>, cx: &mut Context<Self>) {
        if self.action_task.is_some() {
            return;
        }
        let Some(bin) = self.deccy_bin.clone() else {
            return;
        };
        let argvs: Vec<Vec<String>> = actions.iter().flat_map(Action::argvs).collect();
        if argvs.is_empty() {
            return;
        }
        let label = actions
            .iter()
            .map(Action::label)
            .collect::<Vec<_>>()
            .join(", ");
        let root = self.root.clone();
        self.running = Some(label.clone());
        cx.notify();

        self.action_task = Some(cx.spawn(async move |this, cx| {
            let mut new_runs = Vec::with_capacity(argvs.len());
            for argv in argvs {
                let bin = bin.clone();
                let root = root.clone();
                let command = argv.clone();
                let run_label = label.clone();
                let result = cx
                    .background_executor()
                    .spawn(async move {
                        Command::new(&bin)
                            .current_dir(&root)
                            .args(&command)
                            .output()
                    })
                    .await;
                new_runs.push(run_from_output(&run_label, argv, result));
            }
            this.update(cx, |view, cx| {
                view.runs.extend(new_runs);
                view.action_task = None;
                view.running = None;
                view.drawer_open = true;
                view.reload(cx);
                cx.notify();
            })
            .ok();
        }));
    }

    /// Select a graph card and copy its full id, with a two-second status-bar toast.
    pub(crate) fn select_and_copy(&mut self, id: String, cx: &mut Context<Self>) {
        self.selected = Some(id.clone());
        self.refresh_extras();
        self.copy_id(&id, cx);
    }

    pub(crate) fn copy_id(&mut self, id: &str, cx: &mut Context<Self>) {
        cx.write_to_clipboard(gpui::ClipboardItem::new_string(id.to_string()));
        let toast = self
            .model
            .as_ref()
            .map_or_else(|| copy_toast_unknown(id), |model| copy_toast(model, id));
        self.toast = Some(toast.clone());
        let timer = cx.background_executor().timer(Duration::from_millis(2000));
        self.toast_task = Some(cx.spawn(async move |this, cx| {
            timer.await;
            this.update(cx, |view, cx| {
                view.toast = None;
                view.toast_task = None;
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    /// Launch `$VISUAL`/`$EDITOR` through `sh`, inheriting stdio and not waiting for it.
    pub(crate) fn open_in_editor(&self, path: PathBuf) {
        let visual = std::env::var("VISUAL").ok().filter(|value| !value.is_empty());
        let editor = std::env::var("EDITOR").ok().filter(|value| !value.is_empty());
        let (program, args) = editor_invocation(visual.as_deref(), editor.as_deref(), &path);
        let _ = Command::new(program)
            .args(args)
            .current_dir(&self.root)
            .spawn();
    }
}

fn copy_toast_unknown(id: &str) -> String {
    format!("copied {}", id.chars().take(8).collect::<String>())
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicUsize, Ordering};

    use crate::model::{Badness, Counts, VisNode};

    use super::*;

    /// deccy ids are 32 reverse-hex characters (`k..z`), not 0-9a-f.
    fn id(letter: char) -> String {
        letter.to_string().repeat(32)
    }

    fn argv(parts: &[&str]) -> Vec<String> {
        parts.iter().map(|part| part.to_string()).collect()
    }

    fn node(id: &str) -> VisNode {
        VisNode {
            id: id.to_string(),
            short: id.chars().take(8).collect(),
            kind: deccy::record::Kind::Decision,
            kind_type: "text".to_string(),
            title: String::new(),
            digest: "0".repeat(64),
            rationale: None,
            claims: Vec::new(),
            head: Vec::new(),
            tail: Vec::new(),
            bad: Badness::default(),
            findings: Vec::new(),
        }
    }

    fn connector(id: &str) -> VisNode {
        let mut node = node(id);
        node.kind = deccy::record::Kind::Connector;
        node
    }

    fn model(nodes: Vec<VisNode>) -> Model {
        Model {
            root: PathBuf::from("/unused"),
            vcs: deccy::vcs::Backend::None,
            order: nodes.iter().map(|node| node.id.clone()).collect(),
            nodes: nodes
                .into_iter()
                .map(|node| (node.id.clone(), node))
                .collect(),
            edges: Vec::new(),
            ghosts: std::collections::BTreeMap::new(),
            findings: Vec::new(),
            counts: Counts::default(),
        }
    }

    static NEXT_TEMP: AtomicUsize = AtomicUsize::new(0);

    /// Fresh directory under the process temp dir, unique per test, removed on drop.
    struct TempDir {
        root: PathBuf,
    }

    impl TempDir {
        fn new(test: &str) -> TempDir {
            let unique = format!(
                "deccy-vis-actions-{test}-{}-{}",
                std::process::id(),
                NEXT_TEMP.fetch_add(1, Ordering::Relaxed)
            );
            let root = std::env::temp_dir().join(unique);
            if root.exists() {
                fs::remove_dir_all(&root).expect("remove stale temp dir");
            }
            fs::create_dir_all(&root).expect("create temp dir");
            TempDir { root }
        }

        /// `deccy` under `manifest/../deccy-git-hack/target/<profile>/`.
        fn fallback(&self, manifest: &Path, profile: &str) -> PathBuf {
            manifest
                .join("..")
                .join("deccy-git-hack")
                .join("target")
                .join(profile)
                .join("deccy")
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    fn write_file(path: &Path, mode: u32) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("create candidate parent");
        }
        fs::write(path, "binary\n").expect("write candidate");
        fs::set_permissions(path, fs::Permissions::from_mode(mode)).expect("set candidate mode");
    }

    #[test]
    fn action_labels_and_single_command_argvs() {
        let repin_id = id('k');
        let refresh_id = id('j');

        assert_eq!(Action::Validate.label(), "validate");
        assert_eq!(Action::ValidateMerge.label(), "validate --merge");
        assert_eq!(
            Action::Repin {
                id: repin_id.clone()
            }
            .label(),
            "repin"
        );
        assert_eq!(
            Action::RefreshClaims {
                id: refresh_id.clone()
            }
            .label(),
            "refresh claims"
        );

        assert_eq!(Action::Validate.argv(), argv(&["validate"]));
        assert_eq!(Action::ValidateMerge.argv(), argv(&["validate", "--merge"]));
        assert_eq!(
            Action::Repin {
                id: repin_id.clone()
            }
            .argv(),
            argv(&["link", repin_id.as_str(), "--repin"])
        );
        assert_eq!(
            Action::RefreshClaims {
                id: refresh_id.clone()
            }
            .argv(),
            argv(&["claim", refresh_id.as_str(), "--refresh"])
        );
    }

    #[test]
    fn argvs_expands_repin_all_to_one_command_per_id() {
        let ids = vec![id('z'), id('y'), id('k')];
        let all = Action::RepinAll { ids: ids.clone() };

        assert_eq!(all.label(), "repin all (3)");
        assert_eq!(all.argvs().len(), 3);
        assert_eq!(
            all.argvs(),
            ids.iter()
                .map(|id| argv(&["link", id.as_str(), "--repin"]))
                .collect::<Vec<_>>()
        );
        assert_eq!(
            all.argv(),
            all.argvs()[0].clone(),
            "argv is the first command"
        );

        let single = Action::Repin { id: ids[0].clone() };
        assert_eq!(single.argvs(), vec![single.argv()]);
        assert_eq!(Action::Validate.argvs(), vec![argv(&["validate"])]);
    }

    #[test]
    fn stale_connectors_are_sorted_and_exclude_decisions() {
        let mut z = connector(&id('z'));
        z.bad.stale = 2;
        let mut k = connector(&id('k'));
        k.bad.stale = 1;
        let mut clean = connector(&id('y'));
        clean.bad.stale = 0;
        let mut decision = node(&id('x'));
        decision.bad.stale = 7;

        let input = model(vec![decision, z, clean, k]);
        assert_eq!(stale_connectors(&input), vec![id('k'), id('z')]);
    }

    #[test]
    fn drift_nodes_are_sorted_and_include_connectors() {
        let mut z = node(&id('z'));
        z.bad.drift = 1;
        let mut y = connector(&id('y'));
        y.bad.drift = 3;
        let mut k = node(&id('k'));
        k.bad.drift = 2;
        let clean = node(&id('x'));

        let input = model(vec![z, clean, y, k]);
        assert_eq!(drift_nodes(&input), vec![id('k'), id('y'), id('z')]);
    }

    #[test]
    fn available_actions_for_selected_connector_and_selected_decision() {
        let con_id = id('z');
        let mut con = connector(&con_id);
        con.bad.stale = 2;
        let dec_id = id('y');
        let mut dec = node(&dec_id);
        dec.bad.drift = 4;

        // The stale connector is deliberately in the model: RepinAll is gated on no selection.
        let input = model(vec![con, dec]);
        assert_eq!(
            available_actions(&input, Some(con_id.as_str())),
            vec![
                Action::Validate,
                Action::ValidateMerge,
                Action::Repin { id: con_id },
            ]
        );
        assert_eq!(
            available_actions(&input, Some(dec_id.as_str())),
            vec![
                Action::Validate,
                Action::ValidateMerge,
                Action::RefreshClaims { id: dec_id },
            ]
        );
    }

    #[test]
    fn available_actions_for_a_node_without_stale_or_drift() {
        let plain_id = id('x');
        let clean_connector_id = id('w');
        let input = model(vec![node(&plain_id), connector(&clean_connector_id)]);
        let expected = vec![Action::Validate, Action::ValidateMerge];

        assert_eq!(available_actions(&input, Some(plain_id.as_str())), expected);
        assert_eq!(
            available_actions(&input, Some(clean_connector_id.as_str())),
            expected
        );
        let unknown_id = id('q');
        assert_eq!(
            available_actions(&input, Some(unknown_id.as_str())),
            expected,
            "an unrecognised selection has no node-specific action"
        );
    }

    #[test]
    fn available_actions_without_selection_offers_sorted_repin_all_only_when_stale() {
        let mut z = connector(&id('z'));
        z.bad.stale = 1;
        let mut k = connector(&id('k'));
        k.bad.stale = 3;
        let drifting = node(&id('y')); // drift alone must not trigger RepinAll
        let input = model(vec![z, k, drifting]);

        assert_eq!(
            available_actions(&input, None),
            vec![
                Action::Validate,
                Action::ValidateMerge,
                Action::RepinAll {
                    ids: vec![id('k'), id('z')],
                },
            ]
        );

        let clean = model(vec![node(&id('x'))]);
        assert_eq!(
            available_actions(&clean, None),
            vec![Action::Validate, Action::ValidateMerge]
        );
    }

    #[test]
    fn discovery_precedence_explicit_env_path_debug_then_release() {
        let temp = TempDir::new("precedence");
        let manifest = temp.root.join("app");
        let explicit = temp.root.join("explicit/deccy");
        let env = temp.root.join("env/deccy");
        let path_a = temp.root.join("path-a/deccy");
        let path_b = temp.root.join("path-b/deccy");
        let debug = temp.fallback(&manifest, "debug");
        let release = temp.fallback(&manifest, "release");

        for candidate in [&explicit, &env, &path_a, &path_b, &debug, &release] {
            write_file(candidate, 0o755);
        }
        let dirs = || {
            vec![
                path_a.parent().unwrap().to_path_buf(),
                path_b.parent().unwrap().to_path_buf(),
            ]
            .into_iter()
        };

        assert_eq!(
            discover_binary(Some(explicit.clone()), Some(env.clone()), dirs(), &manifest),
            Some(explicit.clone()),
            "--deccy-bin wins"
        );
        assert_eq!(
            discover_binary(None, Some(env.clone()), dirs(), &manifest),
            Some(env.clone()),
            "$DECCY_BIN beats PATH"
        );
        assert_eq!(
            discover_binary(None, None, dirs(), &manifest),
            Some(path_a.clone()),
            "first PATH dir wins"
        );
        assert_eq!(
            discover_binary(None, None, std::iter::empty(), &manifest),
            Some(debug.clone()),
            "debug fallback precedes release"
        );

        fs::remove_file(&debug).expect("remove debug fallback");
        assert_eq!(
            discover_binary(None, None, std::iter::empty(), &manifest),
            Some(release),
            "release fallback is last"
        );
    }

    #[test]
    fn discovery_skips_non_files_and_non_executables() {
        let temp = TempDir::new("invalid");
        let manifest = temp.root.join("app");
        let explicit = temp.root.join("explicit/deccy");
        let env = temp.root.join("env/deccy");
        write_file(&explicit, 0o644);
        write_file(&env, 0o755);

        assert_eq!(
            discover_binary(
                Some(explicit),
                Some(env.clone()),
                std::iter::empty(),
                &manifest
            ),
            Some(env),
            "a non-executable explicit candidate must fall through"
        );

        let no_exec = temp.root.join("path-a/deccy");
        write_file(&no_exec, 0o644);
        let as_dir = temp.root.join("path-b/deccy");
        fs::create_dir_all(&as_dir).expect("create directory candidate");
        let good = temp.root.join("path-c/deccy");
        write_file(&good, 0o755);
        let dirs = vec![
            no_exec.parent().unwrap().to_path_buf(),
            as_dir.parent().unwrap().to_path_buf(),
            good.parent().unwrap().to_path_buf(),
        ];
        assert_eq!(
            discover_binary(None, None, dirs.into_iter(), &manifest),
            Some(good),
            "non-files and non-executables are skipped"
        );

        let debug = temp.fallback(&manifest, "debug");
        write_file(&debug, 0o644);
        assert_eq!(
            discover_binary(None, None, std::iter::empty(), &manifest),
            None,
            "a non-executable fallback is skipped too"
        );
    }

    #[test]
    fn run_header_body_and_failed_render_both_streams() {
        let ok = Run {
            label: "validate --merge".to_string(),
            argv: argv(&["validate", "--merge"]),
            exit: Some(0),
            stdout: "merged 1 node\nsecond line\n".to_string(),
            stderr: String::new(),
        };
        assert_eq!(ok.header(), "validate --merge · exit 0");
        assert_eq!(ok.body(), "$ validate --merge\nmerged 1 node\nsecond line");
        assert!(!ok.failed(), "exit 0 succeeds");

        let long = "x".repeat(256);
        let failed = Run {
            label: "validate".to_string(),
            argv: argv(&["validate"]),
            exit: Some(1),
            stdout: format!("{long}\n"),
            stderr: "refused\n".to_string(),
        };
        assert_eq!(failed.header(), "validate · exit 1");
        assert_eq!(failed.body(), format!("$ validate\n{long}\nrefused"));
        assert!(
            failed.body().contains(&long),
            "long output must not be truncated"
        );
        assert!(failed.failed(), "exit 1 fails");
    }

    #[test]
    fn run_without_exit_code_renders_signal_and_counts_as_failed() {
        let run = Run {
            label: "repin".to_string(),
            argv: argv(&["link", id('k').as_str(), "--repin"]),
            exit: None,
            stdout: String::new(),
            stderr: "killed\n".to_string(),
        };
        assert_eq!(run.header(), "repin · signal");
        assert_eq!(run.body(), format!("$ link {} --repin\nkilled", id('k')));
        assert!(run.failed(), "a signal has no exit 0");
    }

    #[test]
    fn editor_invocation_prefers_visual_and_keeps_flags_in_the_shell_string() {
        let path = PathBuf::from("/tmp/a store/.deccy/rationale/note.md");
        let (program, args) = editor_invocation(Some("code -w"), Some("vim -f"), &path);

        assert_eq!(program, "/bin/sh");
        assert_eq!(
            args,
            argv(&[
                "-c",
                "exec code -w \"$1\"",
                "sh",
                path.to_str().expect("utf-8 path"),
            ])
        );
    }

    #[test]
    fn editor_invocation_falls_back_to_editor_then_open() {
        let path = PathBuf::from("/tmp/store/.deccy/nodes/note.md");

        let (program, args) = editor_invocation(None, Some("vim -f"), &path);
        assert_eq!(program, "/bin/sh");
        assert_eq!(
            args,
            argv(&["-c", "exec vim -f \"$1\"", "sh", path.to_str().unwrap()])
        );

        let (program, args) = editor_invocation(None, None, &path);
        assert_eq!(program, "/bin/sh");
        assert_eq!(
            args,
            argv(&["-c", "exec open -t \"$1\"", "sh", path.to_str().unwrap()])
        );
    }

    #[test]
    fn copy_toast_uses_known_shorts_then_the_eight_char_prefix() {
        let known_id = id('z');
        let mut known = node(&known_id);
        known.short = "zzabc123".to_string();
        let collide_id = format!("{}y", "z".repeat(31));
        let mut collide = node(&collide_id);
        collide.short = "zzabc124".to_string();
        let input = model(vec![known, collide]);

        assert_eq!(copy_toast(&input, &known_id), "copied zzabc123");
        assert_eq!(copy_toast(&input, &collide_id), "copied zzabc124");

        let unknown = id('k');
        assert_eq!(
            copy_toast(&input, &unknown),
            format!("copied {}", &unknown[..8]),
            "unknown ids use the 8-char prefix"
        );
        assert_eq!(
            copy_toast(&input, "abc"),
            "copied abc",
            "an id shorter than 8 chars is used whole"
        );
    }

    #[test]
    fn available_actions_for_a_node_with_both_stale_and_drift_orders_repin_then_refresh() {
        let con_id = id('z');
        let mut con = connector(&con_id);
        con.bad.stale = 3;
        con.bad.drift = 2;
        let dec_id = id('y');
        let mut dec = node(&dec_id);
        dec.bad.stale = 9; // stale decisions must never offer a link --repin
        dec.bad.drift = 1;
        let input = model(vec![con, dec]);

        assert_eq!(
            available_actions(&input, Some(&con_id)),
            vec![
                Action::Validate,
                Action::ValidateMerge,
                Action::Repin { id: con_id.clone() },
                Action::RefreshClaims { id: con_id },
            ],
            "a stale drifting connector gets both node actions, repin first"
        );
        assert_eq!(
            available_actions(&input, Some(&dec_id)),
            vec![
                Action::Validate,
                Action::ValidateMerge,
                Action::RefreshClaims { id: dec_id },
            ],
            "a decision with stale set still gets no repin"
        );
        assert_eq!(
            available_actions(&input, Some(id('x').as_str())),
            vec![Action::Validate, Action::ValidateMerge],
            "an unknown selection suppresses RepinAll"
        );
    }

    #[test]
    fn discovery_falls_through_directory_env_and_missing_path_to_fallback() {
        let temp = TempDir::new("fallthrough");
        let manifest = temp.root.join("app");
        let fallback = temp.fallback(&manifest, "debug");
        write_file(&fallback, 0o755);

        let env_dir = temp.root.join("env-dir");
        fs::create_dir_all(&env_dir).expect("create directory env candidate");
        assert_eq!(
            discover_binary(None, Some(env_dir), std::iter::empty(), &manifest),
            Some(fallback.clone()),
            "$DECCY_BIN naming a directory is not a binary"
        );
        assert_eq!(
            discover_binary(
                Some(temp.root.join("missing/deccy")),
                None,
                std::iter::empty(),
                &manifest
            ),
            Some(fallback.clone()),
            "a missing explicit path falls through"
        );
        assert_eq!(
            discover_binary(
                None,
                None,
                vec![temp.root.join("no-such-dir")].into_iter(),
                &manifest
            ),
            Some(fallback),
            "PATH without deccy falls through to the debug fallback"
        );
    }

    #[test]
    fn editor_invocation_whitespace_only_visual_is_not_trimmed() {
        let path = PathBuf::from("/tmp/store/note.md");
        let (_, args) = editor_invocation(Some("   "), Some("vim -f"), &path);
        assert_eq!(
            args[1], "exec     \"$1\"",
            "documented: the plan's env-var rule rejects only empty strings, not whitespace"
        );
        let (_, args) = editor_invocation(Some(""), Some("vim -f"), &path);
        assert_eq!(args[1], "exec vim -f \"$1\"", "empty VISUAL falls back");
    }

    #[test]
    fn copy_toast_for_short_and_unknown_long_ids() {
        let input = model(Vec::new());
        assert_eq!(copy_toast(&input, "abcdefg"), "copied abcdefg");
        let long = "z".repeat(40);
        assert_eq!(
            copy_toast(&input, &long),
            format!("copied {}", &long[..8]),
            "unknown ids use exactly the first eight characters"
        );
    }

    #[test]
    fn run_body_handles_empty_and_unterminated_streams() {
        let empty = Run {
            label: "validate".to_string(),
            argv: argv(&["validate"]),
            exit: Some(0),
            stdout: String::new(),
            stderr: String::new(),
        };
        assert_eq!(empty.body(), "$ validate");
        assert!(!empty.failed());

        let no_trailing_newline = Run {
            label: "validate".to_string(),
            argv: argv(&["validate"]),
            exit: Some(1),
            stdout: "line one".to_string(),
            stderr: "first\nsecond".to_string(),
        };
        assert_eq!(
            no_trailing_newline.body(),
            "$ validate\nline one\nfirst\nsecond"
        );
    }

    #[test]
    fn repin_all_empty_ids_has_a_zero_label_and_no_commands() {
        let empty = Action::RepinAll { ids: vec![] };
        assert_eq!(empty.label(), "repin all (0)");
        assert!(empty.argv().is_empty());
        assert!(empty.argvs().is_empty());
    }

    #[test]
    fn empty_model_has_no_stale_or_drift_actions() {
        let input = model(Vec::new());
        assert!(stale_connectors(&input).is_empty());
        assert!(drift_nodes(&input).is_empty());
        assert_eq!(
            available_actions(&input, None),
            vec![Action::Validate, Action::ValidateMerge]
        );
    }
}
