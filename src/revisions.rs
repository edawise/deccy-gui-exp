//! The revision lister: which changes a repository holds, newest first, read and nothing else.
//!
//! Three pieces, each one smaller than the last:
//!
//! 1. [`argv`] is the *only* place a command line is built. It answers the exact argument vector
//!    each backend is asked, so the read-only rule can be audited in one function: `jj` is always
//!    read with `--ignore-working-copy` and `git` is asked a single `log`.
//! 2. [`parse`] turns that command's stdout into [`deccy::vcs::Change`]s. `jj` answers three
//!    positional lines per revision — commit id, stable change id, first description line — so an
//!    empty description is a blank line and still names a revision; `git` answers one line per
//!    revision, split at its first tab. Empty input is an empty list, never an error.
//! 3. [`list`] is the one adapter that spawns a process: it runs [`argv`] with `current_dir(root)`
//!    and `env("PATH", path)`, and turns a failure into an `Err` naming the binary and the
//!    command's stderr. [`deccy::vcs::Backend::None`] never spawns anything at all.
//!
//! Nothing here writes: no `jj` command in this module may snapshot the working copy, and no
//! `git` subcommand other than `log` is ever built.

use std::ffi::OsStr;
use std::path::Path;
use std::process::Command;

/// jj's three positional lines per revision: the commit id, the stable change id and the first
/// line of the description. Three fields keep the answer unambiguous even when a description
/// contains tabs or is empty.
#[allow(dead_code)] // the jj argv template; the log pane lands later, tests cover it now
const JJ_TEMPLATE: &str =
    "commit_id ++ \"\\n\" ++ change_id ++ \"\\n\" ++ description.first_line() ++ \"\\n\"";

/// The arguments — without the program name — that list the newest `limit` revisions.
///
/// `jj` answers `log -r ancestors(@) --no-graph -T <commit_id ++ "\n" ++ change_id ++ "\n" ++
/// description.first_line() ++ "\n"> --limit <limit> --ignore-working-copy`, where
/// `--ignore-working-copy` keeps the read from ever snapshotting the working copy. `git` answers
/// `log --format=%H%x09%s -n <limit>`. A backend with no history has no command at all.
#[allow(dead_code)] // pure revision contract; the log pane lands later, tests cover it now
pub fn argv(backend: deccy::vcs::Backend, limit: usize) -> Option<Vec<String>> {
    match backend {
        deccy::vcs::Backend::Jj => Some(vec![
            "log".to_string(),
            "-r".to_string(),
            "ancestors(@)".to_string(),
            "--no-graph".to_string(),
            "-T".to_string(),
            JJ_TEMPLATE.to_string(),
            "--limit".to_string(),
            limit.to_string(),
            "--ignore-working-copy".to_string(),
        ]),
        deccy::vcs::Backend::Git => Some(vec![
            "log".to_string(),
            "--format=%H%x09%s".to_string(),
            "-n".to_string(),
            limit.to_string(),
        ]),
        deccy::vcs::Backend::None => None,
    }
}

/// Parse one backend's stdout into the changes it names, in the order the tool printed them.
///
/// For `jj` every revision is exactly three lines: the commit id, the stable change id and the
/// first line of the description. A blank third line is an empty description and still yields a
/// change. For `git` every revision is one line, split at its first tab so a description may
/// itself contain tabs. Ids are trimmed, an empty id is skipped, and blank input is an empty vec.
#[allow(dead_code)] // pure revision contract; the log pane lands later, tests cover it now
pub fn parse(backend: deccy::vcs::Backend, text: &str) -> Vec<deccy::vcs::Change> {
    match backend {
        deccy::vcs::Backend::Jj => parse_jj(text),
        deccy::vcs::Backend::Git => parse_git(text),
        deccy::vcs::Backend::None => Vec::new(),
    }
}

/// jj's answer, read as exactly three lines per revision.
///
/// A blank third line is an empty description and still names a revision; an empty commit id
/// skips that record; a trailing record with fewer than three lines is not a revision at all and
/// is left out rather than guessed at. Ids are trimmed, and an empty change id is no change id.
fn parse_jj(text: &str) -> Vec<deccy::vcs::Change> {
    let mut changes = Vec::new();
    let mut fields = text.lines();
    while let (Some(revision), Some(change_id), Some(description)) =
        (fields.next(), fields.next(), fields.next())
    {
        let revision = revision.trim();
        if revision.is_empty() {
            continue;
        }
        let change_id = change_id.trim();
        changes.push(deccy::vcs::Change {
            revision: revision.to_string(),
            description: description.trim_end().to_string(),
            change_id: (!change_id.is_empty()).then(|| change_id.to_string()),
        });
    }
    changes
}

/// git's answer, one revision per line, split at the first tab so a subject may hold its own
/// tabs. A line without a tab is an id alone; an empty id skips the line.
fn parse_git(text: &str) -> Vec<deccy::vcs::Change> {
    text.lines()
        .filter_map(|line| {
            let (revision, description) = line.split_once('\t').unwrap_or((line, ""));
            let revision = revision.trim();
            if revision.is_empty() {
                return None;
            }
            Some(deccy::vcs::Change {
                revision: revision.to_string(),
                description: description.trim_end().to_string(),
                change_id: None,
            })
        })
        .collect()
}

/// Run the backend's `log` in `root` with `path` as its `PATH` and parse the answer.
///
/// The process is started with `current_dir(root)` and `env("PATH", path)`. A
/// [`deccy::vcs::Backend::None`] backend spawns nothing and answers `Ok(vec![])`. Any failure —
/// the binary cannot be run, or it exits non-zero — is an `Err` naming the binary and carrying
/// the command's stderr.
#[allow(dead_code)] // pure revision contract; the log pane lands later, tests cover it now
pub fn list(
    backend: deccy::vcs::Backend,
    root: &Path,
    path: &OsStr,
    limit: usize,
) -> Result<Vec<deccy::vcs::Change>, String> {
    let Some(args) = argv(backend, limit) else {
        return Ok(Vec::new());
    };
    let binary = backend.as_str();
    let output = Command::new(binary)
        .args(&args)
        .current_dir(root)
        .env("PATH", path)
        .output()
        .map_err(|error| {
            format!(
                "could not run {binary} in {}: cause: {error}",
                root.display()
            )
        })?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!(
            "{binary} {} failed: {}",
            args.join(" "),
            stderr.trim_end()
        ));
    }
    Ok(parse(backend, &String::from_utf8_lossy(&output.stdout)))
}

/// The side a fresh diff should compare against: the first parent of HEAD, the merge base when HEAD has two
/// parents, and the working tree when there is no repository, no parent, or any refusal.
#[allow(dead_code)] // the revision pickers land later, tests cover it now
pub fn default_from(root: &Path, path: &OsStr) -> crate::diff_engine::DiffSide {
    use crate::diff_engine::DiffSide;

    let working_tree = DiffSide::WorkingTree;
    // No repository, or an environment that cannot be inspected: the working tree compares
    // against itself rather than a guess.
    let Ok(Some(oracle)) = deccy::vcs::open(root, path) else {
        return working_tree;
    };
    let Ok(head) = oracle.head() else {
        return working_tree;
    };
    let Ok(parents) = oracle.parents(&head.revision) else {
        return working_tree;
    };
    match parents.as_slice() {
        [] => working_tree,
        [only] => DiffSide::Revision(only.clone()),
        [first, second, ..] => match oracle.merge_base(first, second) {
            Ok(base) => DiffSide::Revision(base),
            Err(_) => working_tree,
        },
    }
}

#[cfg(test)]
mod tests {
    use std::env;
    use std::ffi::{OsStr, OsString};
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::process::Command;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    use deccy::vcs::{Backend, Change};

    // Targeted imports: a source gate below must not be satisfied by a test-only helper.
    use super::{argv, default_from, list, parse};
    use crate::diff_engine::DiffSide;

    static NEXT_DIR: AtomicUsize = AtomicUsize::new(0);

    /// The `PATH` a fixture command is asked with; an unset one is an empty search path.
    fn path_var() -> OsString {
        env::var_os("PATH").unwrap_or_default()
    }

    /// A fresh directory under the process temp dir, removed on drop.
    struct TempDir {
        root: PathBuf,
    }

    impl TempDir {
        fn new(name: &str) -> TempDir {
            let unique = format!(
                "deccy-gui-revisions-{name}-{}-{}-{}",
                std::process::id(),
                NEXT_DIR.fetch_add(1, Ordering::Relaxed),
                SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map_or(0, |elapsed| elapsed.as_nanos())
            );
            let root = env::temp_dir().join(unique);
            if root.exists() {
                fs::remove_dir_all(&root).expect("remove stale temp dir");
            }
            fs::create_dir_all(&root).expect("create temp dir");
            TempDir { root }
        }

        fn path(&self) -> &Path {
            &self.root
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.root);
        }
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

    /// Production source only: cut at the test module and drop `//` comments so the gate asserts
    /// code tokens rather than prose.
    fn production_source() -> String {
        let path = format!("{}/src/revisions.rs", env!("CARGO_MANIFEST_DIR"));
        let source =
            fs::read_to_string(&path).unwrap_or_else(|error| panic!("read {path}: {error}"));
        let cut = source
            .find("\n#[cfg(test)]\nmod tests {")
            .unwrap_or_else(|| panic!("src/revisions.rs must have a test-module marker"));
        source[..cut]
            .lines()
            .map(|line| line.split("//").next().unwrap_or(""))
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn argv_is_the_exact_read_only_command_for_each_backend() {
        assert_eq!(
            argv(Backend::Jj, 20),
            Some(vec![
                "log".to_string(),
                "-r".to_string(),
                "ancestors(@)".to_string(),
                "--no-graph".to_string(),
                "-T".to_string(),
                "commit_id ++ \"\\n\" ++ change_id ++ \"\\n\" ++ description.first_line() ++ \"\\n\""
                    .to_string(),
                "--limit".to_string(),
                "20".to_string(),
                "--ignore-working-copy".to_string(),
            ]),
            "the jj argv is exactly the read-only log template"
        );
        assert_eq!(
            argv(Backend::Git, 20),
            Some(vec![
                "log".to_string(),
                "--format=%H%x09%s".to_string(),
                "-n".to_string(),
                "20".to_string(),
            ]),
            "the git argv is exactly one log with a tab-separated format"
        );
        assert_eq!(argv(Backend::None, 20), None, "no history means no command");
    }

    #[test]
    fn the_jj_argv_carries_the_read_only_flag_and_no_mutating_subcommand_exists() {
        let production = production_source();
        assert!(
            production.contains("\"--ignore-working-copy\""),
            "src/revisions.rs production source must build a jj argv carrying --ignore-working-copy"
        );
        for banned in [
            // git verbs that write
            "\"commit\"",
            "\"commit-tree\"",
            "\"add\"",
            "\"checkout\"",
            "\"switch\"",
            "\"restore\"",
            "\"reset\"",
            "\"revert\"",
            "\"merge\"",
            "\"rebase\"",
            "\"cherry-pick\"",
            "\"am\"",
            "\"apply\"",
            "\"stash\"",
            "\"push\"",
            "\"pull\"",
            "\"fetch\"",
            "\"tag\"",
            "\"branch\"",
            "\"mv\"",
            "\"rm\"",
            "\"clean\"",
            "\"update-ref\"",
            // jj verbs that write
            "\"new\"",
            "\"describe\"",
            "\"edit\"",
            "\"split\"",
            "\"squash\"",
            "\"abandon\"",
            "\"duplicate\"",
            "\"move\"",
            "\"undo\"",
            "\"redo\"",
            "\"fix\"",
            "\"chmod\"",
            "\"bookmark\"",
            "\"workspace\"",
            "\"config\"",
        ] {
            assert!(
                !production.contains(banned),
                "src/revisions.rs must never build the mutating argument {banned}"
            );
        }

        let jj = argv(Backend::Jj, 5).expect("jj has an argv");
        assert!(
            jj.iter()
                .any(|argument| argument == "--ignore-working-copy"),
            "the built jj argv must carry --ignore-working-copy: {jj:?}"
        );
    }

    #[test]
    fn parse_reads_three_positional_lines_per_jj_revision() {
        let text = "aaa111\nchg-aaa\nfirst line\nbbb222\nchg-bbb\nsecond line\n";
        assert_eq!(
            parse(Backend::Jj, text),
            vec![
                Change {
                    revision: "aaa111".to_string(),
                    description: "first line".to_string(),
                    change_id: Some("chg-aaa".to_string()),
                },
                Change {
                    revision: "bbb222".to_string(),
                    description: "second line".to_string(),
                    change_id: Some("chg-bbb".to_string()),
                },
            ]
        );
    }

    #[test]
    fn parse_keeps_a_jj_revision_whose_description_line_is_blank() {
        assert_eq!(
            parse(Backend::Jj, "aaa111\nchg-aaa\n\n"),
            vec![Change {
                revision: "aaa111".to_string(),
                description: String::new(),
                change_id: Some("chg-aaa".to_string()),
            }],
            "a blank third line is an empty description, not a missing revision"
        );
    }

    #[test]
    fn parse_trims_jj_ids_and_answers_nothing_for_blank_input() {
        assert_eq!(
            parse(Backend::Jj, "  aaa111  \n  chg-aaa  \nfirst line\n"),
            vec![Change {
                revision: "aaa111".to_string(),
                description: "first line".to_string(),
                change_id: Some("chg-aaa".to_string()),
            }]
        );
        assert!(
            parse(Backend::Jj, "").is_empty(),
            "blank input lists nothing"
        );
        assert!(parse(Backend::Jj, "\n").is_empty());
        assert!(parse(Backend::Jj, "   \n  \n").is_empty());
        assert!(
            parse(Backend::Jj, "\nchg-aaa\nfirst line\n").is_empty(),
            "an empty commit id must be skipped"
        );
    }

    #[test]
    fn parse_splits_each_git_line_at_its_first_tab() {
        assert_eq!(
            parse(
                Backend::Git,
                "aaa111\tfirst subject\nbbb222\tsecond subject\n"
            ),
            vec![
                Change {
                    revision: "aaa111".to_string(),
                    description: "first subject".to_string(),
                    change_id: None,
                },
                Change {
                    revision: "bbb222".to_string(),
                    description: "second subject".to_string(),
                    change_id: None,
                },
            ]
        );
        assert_eq!(
            parse(Backend::Git, "aaa111\tsub\tject\n"),
            vec![Change {
                revision: "aaa111".to_string(),
                description: "sub\tject".to_string(),
                change_id: None,
            }],
            "only the first tab separates the id from the description"
        );
    }

    #[test]
    fn parse_trims_git_ids_and_answers_nothing_for_blank_input() {
        assert_eq!(
            parse(Backend::Git, "  aaa111  \tfirst subject\n"),
            vec![Change {
                revision: "aaa111".to_string(),
                description: "first subject".to_string(),
                change_id: None,
            }]
        );
        assert!(
            parse(Backend::Git, "").is_empty(),
            "blank input lists nothing"
        );
        assert!(parse(Backend::Git, "\n").is_empty());
        assert!(parse(Backend::Git, "   \n").is_empty());
        assert!(
            parse(Backend::Git, "\tsubject without an id\n").is_empty(),
            "an empty id must be skipped"
        );
    }

    #[test]
    fn list_answers_nothing_without_a_backend() {
        let temp = TempDir::new("no-backend");
        assert_eq!(
            list(Backend::None, temp.path(), &path_var(), 10),
            Ok(Vec::new()),
            "a backend with no history spawns nothing and lists nothing"
        );
    }

    #[test]
    fn list_reads_a_git_log_newest_first_and_honours_the_limit() {
        if !git_available() {
            println!("skip: git is not on PATH");
            return;
        }
        let temp = TempDir::new("git-log");
        git(temp.path(), &["init", "--initial-branch=main", "."]);
        fs::write(temp.path().join("first.txt"), b"one\n").expect("first file");
        git(temp.path(), &["add", "-A"]);
        git(temp.path(), &["commit", "-m", "first subject"]);
        fs::write(temp.path().join("second.txt"), b"two\n").expect("second file");
        git(temp.path(), &["add", "-A"]);
        git(temp.path(), &["commit", "-m", "second subject"]);
        let head = git(temp.path(), &["rev-parse", "HEAD"]).trim().to_string();

        let changes = list(Backend::Git, temp.path(), &path_var(), 10)
            .unwrap_or_else(|error| panic!("git log must succeed: {error}"));
        assert_eq!(changes.len(), 2, "both commits are listed: {changes:?}");
        assert_eq!(changes[0].revision, head, "HEAD comes first");
        assert_eq!(changes[0].description, "second subject");
        assert_eq!(changes[0].change_id, None, "git has no change id");
        assert_eq!(changes[1].description, "first subject");

        let limited = list(Backend::Git, temp.path(), &path_var(), 1)
            .unwrap_or_else(|error| panic!("git log must succeed: {error}"));
        assert_eq!(limited.len(), 1, "the limit is honoured: {limited:?}");
        assert_eq!(limited[0].revision, head);
        assert_eq!(limited[0].description, "second subject");
    }

    #[test]
    fn list_names_the_binary_and_carries_stderr_when_the_command_fails() {
        let temp = TempDir::new("failing");
        git(temp.path(), &["init", "--initial-branch=main", "."]);

        let error = list(Backend::Git, temp.path(), &path_var(), 10)
            .expect_err("a repository with no commit cannot be logged");
        assert!(
            error.contains("git"),
            "the Err must name the binary: {error}"
        );
        assert!(
            error.contains("fatal"),
            "the Err must carry the command's stderr: {error}"
        );

        let missing = list(
            Backend::Git,
            temp.path(),
            OsStr::new("/nonexistent-bin-dir"),
            10,
        )
        .expect_err("a PATH without git cannot be run");
        assert!(
            missing.contains("git"),
            "the Err must name the binary: {missing}"
        );
    }

    /// Whether this machine can run `jj` at all; a fixture that needs it skips without one.
    fn jj_available() -> bool {
        Command::new("jj")
            .arg("--version")
            .output()
            .map(|output| output.status.success())
            .unwrap_or(false)
    }

    /// One jj command inside a fixture repository, with an identity and no ambient user.
    fn jj(root: &Path, args: &[&str]) -> String {
        let output = Command::new("jj")
            .current_dir(root)
            .env("JJ_USER", "deccy gui tests")
            .env("JJ_EMAIL", "tests@deccy.invalid")
            .args(args)
            .output()
            .unwrap_or_else(|error| panic!("run jj {args:?}: {error}"));
        assert!(
            output.status.success(),
            "jj {args:?} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8_lossy(&output.stdout).to_string()
    }

    #[test]
    fn parse_answers_nothing_for_a_backend_with_no_history() {
        assert_eq!(
            parse(Backend::None, "aaa111\tfirst subject\n"),
            Vec::new(),
            "a backend with no history has no change to read"
        );
    }

    #[test]
    fn parse_reads_a_jj_record_with_a_blank_change_id_and_drops_a_truncated_tail() {
        assert_eq!(
            parse(Backend::Jj, "aaa111\n\nfirst line\n"),
            vec![Change {
                revision: "aaa111".to_string(),
                description: "first line".to_string(),
                change_id: None,
            }],
            "a blank change-id line is no change id, and the revision still counts"
        );
        assert_eq!(
            parse(Backend::Jj, "aaa111\nchg-aaa\nfirst\tsecond line\n"),
            vec![Change {
                revision: "aaa111".to_string(),
                description: "first\tsecond line".to_string(),
                change_id: Some("chg-aaa".to_string()),
            }],
            "a description may hold its own tabs: three lines are positional"
        );
        assert!(
            parse(Backend::Jj, "aaa111\nchg-aaa\n").is_empty(),
            "a trailing record of two lines is not a revision and is not guessed at"
        );
        assert!(
            parse(Backend::Jj, "aaa111\n").is_empty(),
            "a trailing record of one line is not a revision either"
        );
        assert_eq!(
            parse(Backend::Jj, "\n\n\nAAA\nchg2\nsecond\n"),
            vec![Change {
                revision: "AAA".to_string(),
                description: "second".to_string(),
                change_id: Some("chg2".to_string()),
            }],
            "an empty record is skipped and the next three lines still line up"
        );
    }

    #[test]
    fn parse_reads_a_git_line_without_a_tab_and_skips_a_blank_one() {
        assert_eq!(
            parse(Backend::Git, "aaa111\n"),
            vec![Change {
                revision: "aaa111".to_string(),
                description: String::new(),
                change_id: None,
            }],
            "a line with no tab is an id with an empty description"
        );
        assert_eq!(
            parse(Backend::Git, "aaa\t\tleading tab kept\n"),
            vec![Change {
                revision: "aaa".to_string(),
                description: "\tleading tab kept".to_string(),
                change_id: None,
            }],
            "only the id is trimmed; the description keeps its own leading tab"
        );
        assert_eq!(
            parse(Backend::Git, "aaa\tfirst\n\nbbb\tsecond\n"),
            vec![
                Change {
                    revision: "aaa".to_string(),
                    description: "first".to_string(),
                    change_id: None,
                },
                Change {
                    revision: "bbb".to_string(),
                    description: "second".to_string(),
                    change_id: None,
                },
            ],
            "a blank line between revisions names nothing"
        );
    }

    #[test]
    fn argv_spells_a_zero_limit_and_list_answers_nothing_for_one() {
        assert_eq!(
            argv(Backend::Jj, 0),
            Some(vec![
                "log".to_string(),
                "-r".to_string(),
                "ancestors(@)".to_string(),
                "--no-graph".to_string(),
                "-T".to_string(),
                "commit_id ++ \"\\n\" ++ change_id ++ \"\\n\" ++ description.first_line() ++ \"\\n\""
                    .to_string(),
                "--limit".to_string(),
                "0".to_string(),
                "--ignore-working-copy".to_string(),
            ]),
            "a zero limit is spelled as the backend's own zero"
        );
        assert_eq!(
            argv(Backend::Git, 0),
            Some(vec![
                "log".to_string(),
                "--format=%H%x09%s".to_string(),
                "-n".to_string(),
                "0".to_string(),
            ])
        );

        if !git_available() {
            println!("skip: git is not on PATH");
            return;
        }
        let temp = TempDir::new("git-zero");
        git(temp.path(), &["init", "--initial-branch=main", "."]);
        fs::write(temp.path().join("first.txt"), b"one\n").expect("first file");
        git(temp.path(), &["add", "-A"]);
        git(temp.path(), &["commit", "-m", "first subject"]);

        assert_eq!(
            list(Backend::Git, temp.path(), &path_var(), 0),
            Ok(Vec::new()),
            "a limit of zero lists no revision at all"
        );
    }

    #[test]
    fn list_is_an_error_when_the_root_does_not_exist() {
        let missing = env::temp_dir().join(format!(
            "deccy-gui-revisions-missing-{}-{}",
            std::process::id(),
            NEXT_DIR.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&missing);
        assert!(!missing.exists(), "the fixture root must not exist");

        let error = list(Backend::Git, &missing, &path_var(), 5)
            .expect_err("a root that does not exist cannot be listed");
        assert!(
            error.contains("git"),
            "the Err must name the binary: {error}"
        );
        assert!(!error.is_empty(), "the Err must carry the cause: {error}");
    }

    #[test]
    fn list_names_jj_when_jj_cannot_be_run() {
        let temp = TempDir::new("jj-missing");
        let error = list(
            Backend::Jj,
            temp.path(),
            OsStr::new("/nonexistent-bin-dir"),
            5,
        )
        .expect_err("a PATH without jj cannot be run");
        assert!(
            error.contains("jj"),
            "the Err must name the binary: {error}"
        );
    }

    #[test]
    fn list_runs_the_jj_argv_and_never_snapshots_the_working_copy() {
        if !jj_available() {
            println!("skip: jj is not on PATH");
            return;
        }
        let temp = TempDir::new("jj-log");
        jj(temp.path(), &["git", "init", "."]);
        fs::write(temp.path().join("first.txt"), b"one\n").expect("first file");
        jj(temp.path(), &["describe", "-m", "first\tsubject"]);
        jj(temp.path(), &["new", "-m", "second subject"]);
        // An uncommitted file in the working copy: a read that snapshotted it would move `@`.
        fs::write(temp.path().join("second.txt"), b"two\n").expect("second file");
        let before = jj(
            temp.path(),
            &[
                "log",
                "-r",
                "@",
                "--no-graph",
                "-T",
                "commit_id",
                "--ignore-working-copy",
            ],
        )
        .trim()
        .to_string();
        assert!(
            !before.is_empty(),
            "the fixture has a working-copy revision"
        );

        let changes = list(Backend::Jj, temp.path(), &path_var(), 10)
            .unwrap_or_else(|error| panic!("jj log must succeed: {error}"));
        let after = jj(
            temp.path(),
            &[
                "log",
                "-r",
                "@",
                "--no-graph",
                "-T",
                "commit_id",
                "--ignore-working-copy",
            ],
        )
        .trim()
        .to_string();
        assert_eq!(
            before, after,
            "listing revisions must never snapshot the working copy"
        );

        assert!(
            changes.len() >= 2,
            "both jj revisions are listed: {changes:?}"
        );
        assert_eq!(changes[0].description, "second subject", "newest first");
        assert_eq!(
            changes[1].description, "first\tsubject",
            "a description keeps its own tab"
        );
        for change in &changes {
            assert!(
                !change.revision.is_empty(),
                "every listed revision names itself: {change:?}"
            );
            assert!(
                change
                    .change_id
                    .as_ref()
                    .is_some_and(|change_id| !change_id.is_empty()),
                "jj answers a stable change id for every revision: {change:?}"
            );
        }

        let limited = list(Backend::Jj, temp.path(), &path_var(), 1)
            .unwrap_or_else(|error| panic!("jj log must succeed: {error}"));
        assert_eq!(limited.len(), 1, "the limit is honoured: {limited:?}");
        assert_eq!(limited[0].description, "second subject");
        assert_eq!(
            list(Backend::Jj, temp.path(), &path_var(), 0),
            Ok(Vec::new()),
            "a limit of zero lists no revision at all"
        );
    }

    // -----------------------------------------------------------------------------------------
    // The default `from` side a fresh comparison opens with.

    /// One commit in a fresh fixture repository, with a file so the tree is not empty.
    fn commit(root: &Path, name: &str, message: &str) {
        fs::write(root.join(name), format!("{message}\n").as_bytes())
            .expect("write a fixture file");
        git(root, &["add", "-A"]);
        git(root, &["commit", "-m", message]);
    }

    /// A repository with `commits` linear commits on `main`; answers the revision ids, oldest first.
    fn linear_repo(name: &str, commits: &[&str]) -> (TempDir, Vec<String>) {
        let temp = TempDir::new(name);
        git(temp.path(), &["init", "--initial-branch=main", "."]);
        let mut revisions = Vec::new();
        for (index, message) in commits.iter().enumerate() {
            commit(temp.path(), &format!("file{index}.txt"), message);
            revisions.push(git(temp.path(), &["rev-parse", "HEAD"]).trim().to_string());
        }
        (temp, revisions)
    }

    /// `git status --porcelain` in a fixture repository: an empty answer means nothing was written.
    fn dirty(root: &Path) -> String {
        git(root, &["status", "--porcelain"])
    }

    #[test]
    fn default_from_is_the_working_tree_without_a_repository() {
        let temp = TempDir::new("default-no-repo");
        fs::write(temp.path().join("plain.txt"), b"no history here\n").expect("write a file");

        assert_eq!(
            default_from(temp.path(), &path_var()),
            DiffSide::WorkingTree,
            "a directory with no .jj and no .git has no parent to compare against"
        );
        assert!(
            !temp.path().join(".git").exists() && !temp.path().join(".jj").exists(),
            "answering the default side must never create a repository"
        );
    }

    #[test]
    fn default_from_is_the_working_tree_for_a_root_commit_and_for_a_refusal() {
        if !git_available() {
            println!("skip: git is not on PATH");
            return;
        }
        // A repository with no commit at all: `head()` refuses, and a refusal is the working tree.
        let empty = TempDir::new("default-no-commit");
        git(empty.path(), &["init", "--initial-branch=main", "."]);
        assert_eq!(
            default_from(empty.path(), &path_var()),
            DiffSide::WorkingTree,
            "a repository whose HEAD cannot be read falls back to the working tree"
        );

        // One commit: HEAD exists but has no parent.
        let (single, revisions) = linear_repo("default-root-commit", &["only commit"]);
        assert_eq!(revisions.len(), 1);
        assert_eq!(
            default_from(single.path(), &path_var()),
            DiffSide::WorkingTree,
            "a root commit has no parent, so the default side stays the working tree"
        );
        assert_eq!(
            dirty(single.path()),
            "",
            "asking for the default side must not write to the repository"
        );
    }

    #[test]
    fn default_from_is_the_first_parent_of_head() {
        if !git_available() {
            println!("skip: git is not on PATH");
            return;
        }
        let (temp, revisions) = linear_repo("default-first-parent", &["first", "second", "third"]);
        assert_eq!(revisions.len(), 3);
        let head = git(temp.path(), &["rev-parse", "HEAD"]).trim().to_string();
        assert_eq!(head, revisions[2], "HEAD is the newest commit");

        assert_eq!(
            default_from(temp.path(), &path_var()),
            DiffSide::Revision(revisions[1].clone()),
            "one parent means the default base is that parent"
        );
        assert_eq!(
            dirty(temp.path()),
            "",
            "asking for the default side must not write to the repository"
        );
        assert_eq!(
            git(temp.path(), &["rev-parse", "HEAD"]).trim(),
            head,
            "asking for the default side must not move HEAD"
        );
    }

    #[test]
    fn default_from_is_the_merge_base_of_a_merge_commit() {
        if !git_available() {
            println!("skip: git is not on PATH");
            return;
        }
        let temp = TempDir::new("default-merge-base");
        git(temp.path(), &["init", "--initial-branch=main", "."]);
        commit(temp.path(), "base.txt", "base");
        let base = git(temp.path(), &["rev-parse", "HEAD"]).trim().to_string();

        git(temp.path(), &["checkout", "-b", "side"]);
        commit(temp.path(), "side.txt", "side work");
        let side = git(temp.path(), &["rev-parse", "HEAD"]).trim().to_string();

        git(temp.path(), &["checkout", "main"]);
        commit(temp.path(), "main.txt", "main work");
        let main = git(temp.path(), &["rev-parse", "HEAD"]).trim().to_string();

        git(
            temp.path(),
            &["merge", "--no-ff", "side", "-m", "merge side"],
        );
        let parents: Vec<String> = git(temp.path(), &["rev-list", "--parents", "-n", "1", "HEAD"])
            .split_whitespace()
            .skip(1)
            .map(str::to_string)
            .collect();
        assert_eq!(
            parents,
            vec![main.clone(), side.clone()],
            "the fixture's HEAD is a two-parent merge commit"
        );
        let expected = git(temp.path(), &["merge-base", &parents[0], &parents[1]])
            .trim()
            .to_string();
        assert_eq!(expected, base, "the merge base is the shared ancestor");

        assert_eq!(
            default_from(temp.path(), &path_var()),
            DiffSide::Revision(base),
            "two parents mean the default base is their merge base"
        );
        assert_eq!(
            dirty(temp.path()),
            "",
            "asking for the default side must not write to the repository"
        );
    }

    #[test]
    fn default_from_is_the_working_tree_for_a_root_that_does_not_exist() {
        let missing = env::temp_dir().join(format!(
            "deccy-gui-revisions-default-missing-{}-{}",
            std::process::id(),
            NEXT_DIR.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&missing);
        assert!(!missing.exists(), "the fixture root must not exist");

        assert_eq!(
            default_from(&missing, &path_var()),
            DiffSide::WorkingTree,
            "a root that cannot be inspected must answer the working tree, never panic"
        );
        assert!(
            !missing.exists(),
            "asking for the default side must never create the root"
        );
    }

    // -----------------------------------------------------------------------------------------
    // Judge round: `default_from` against a real jj repository, and the no-write rule.

    /// One read-only jj command in a fixture repository; every read carries
    /// `--ignore-working-copy` so the probe itself can never snapshot the working copy.
    fn jj_read(root: &Path, args: &[&str]) -> String {
        let mut all = args.to_vec();
        all.push("--ignore-working-copy");
        jj(root, &all)
    }

    /// The operation log of a fixture repository, one line per operation, newest first.
    fn jj_operations(root: &Path) -> Vec<String> {
        jj_read(root, &["op", "log", "--no-graph", "-T", "id ++ \"\\n\""])
            .lines()
            .map(str::to_string)
            .collect()
    }

    /// The commit id `jj` answers for the working-copy revision.
    fn jj_at(root: &Path) -> String {
        jj_read(root, &["log", "-r", "@", "--no-graph", "-T", "commit_id"])
            .trim()
            .to_string()
    }

    /// The parents `jj` answers for `revision`, newest first.
    fn jj_parents(root: &Path, revision: &str) -> Vec<String> {
        let revset = format!("parents({revision})");
        jj_read(
            root,
            &[
                "log",
                "-r",
                &revset,
                "--no-graph",
                "-T",
                "commit_id ++ \"\\n\"",
            ],
        )
        .lines()
        .map(|line| line.trim().to_string())
        .filter(|line| !line.is_empty())
        .collect()
    }

    /// The newest common ancestor of two revisions, as `deccy`'s own oracle asks it.
    fn jj_merge_base(root: &Path, left: &str, right: &str) -> String {
        let revset = format!("ancestors({left}) & ancestors({right})");
        jj_read(
            root,
            &[
                "log",
                "-r",
                &revset,
                "--no-graph",
                "-T",
                "commit_id ++ \"\\n\"",
            ],
        )
        .lines()
        .next()
        .unwrap_or_else(|| panic!("the fixture must have a common ancestor of {left} and {right}"))
        .trim()
        .to_string()
    }

    /// A jj repository with a base commit, two diverging commits and a merge on top whose
    /// working copy is conflicted; answers the base commit id.
    fn jj_conflicted_merge(name: &str) -> (TempDir, String) {
        let temp = TempDir::new(name);
        jj(temp.path(), &["git", "init", "."]);
        fs::write(temp.path().join("f.txt"), b"base\n").expect("base file");
        jj(temp.path(), &["describe", "-m", "base"]);
        let base = jj_at(temp.path());
        jj(temp.path(), &["new", &base, "-m", "A"]);
        fs::write(temp.path().join("f.txt"), b"A\n").expect("A file");
        jj(temp.path(), &["bookmark", "create", "A", "-r", "@"]);
        jj(temp.path(), &["new", &base, "-m", "B"]);
        fs::write(temp.path().join("f.txt"), b"B\n").expect("B file");
        jj(temp.path(), &["bookmark", "create", "B", "-r", "@"]);
        jj(temp.path(), &["new", "A", "B", "-m", "merge"]);
        (temp, base)
    }

    #[test]
    fn default_from_reads_the_first_parent_of_a_jj_working_copy_commit() {
        if !jj_available() {
            println!("skip: jj is not on PATH");
            return;
        }
        let temp = TempDir::new("default-jj-linear");
        jj(temp.path(), &["git", "init", "."]);
        fs::write(temp.path().join("first.txt"), b"one\n").expect("first file");
        jj(temp.path(), &["describe", "-m", "first"]);
        jj(temp.path(), &["new", "-m", "second"]);
        // An uncommitted file: a read that snapshotted the working copy would move `@`.
        fs::write(temp.path().join("second.txt"), b"two\n").expect("second file");

        let at = jj_at(temp.path());
        let parents = jj_parents(temp.path(), &at);
        assert_eq!(
            parents.len(),
            1,
            "the fixture's @ has one parent: {parents:?}"
        );
        let operations = jj_operations(temp.path());
        let working_copy = fs::read(temp.path().join("second.txt")).expect("read back");

        assert_eq!(
            default_from(temp.path(), &path_var()),
            DiffSide::Revision(parents[0].clone()),
            "a jj repository's default side is the first parent of its working-copy commit"
        );
        assert_eq!(
            jj_operations(temp.path()),
            operations,
            "asking for the default side must add no operation to the log"
        );
        assert_eq!(jj_at(temp.path()), at, "asking must not move @");
        assert_eq!(
            fs::read(temp.path().join("second.txt")).expect("read back"),
            working_copy,
            "asking must not touch the working copy"
        );
    }

    #[test]
    fn default_from_reads_the_merge_base_of_a_conflicted_jj_merge() {
        if !jj_available() {
            println!("skip: jj is not on PATH");
            return;
        }
        let (temp, base) = jj_conflicted_merge("default-jj-merge");
        let at = jj_at(temp.path());
        let parents = jj_parents(temp.path(), &at);
        assert_eq!(
            parents.len(),
            2,
            "the fixture's @ is a two-parent merge: {parents:?}"
        );
        let expected = jj_merge_base(temp.path(), &parents[0], &parents[1]);
        assert_eq!(expected, base, "the merge base is the shared ancestor");

        let conflicted = jj_read(temp.path(), &["resolve", "--list", "-r", "@"]);
        assert!(
            conflicted.contains("f.txt"),
            "the fixture's working copy must really be conflicted: {conflicted:?}"
        );

        let operations = jj_operations(temp.path());
        assert_eq!(
            default_from(temp.path(), &path_var()),
            DiffSide::Revision(expected),
            "a conflicted working copy is not a refusal: two parents still mean their merge base"
        );
        assert_eq!(
            jj_operations(temp.path()),
            operations,
            "a conflicted working copy must not be snapshotted by the default side"
        );
        assert_eq!(jj_at(temp.path()), at, "asking must not move @");
    }

    #[test]
    fn default_from_uses_the_first_two_parents_of_a_jj_octopus_merge() {
        if !jj_available() {
            println!("skip: jj is not on PATH");
            return;
        }
        let temp = TempDir::new("default-jj-octopus");
        jj(temp.path(), &["git", "init", "."]);
        fs::write(temp.path().join("f.txt"), b"base\n").expect("base file");
        jj(temp.path(), &["describe", "-m", "base"]);
        let base = jj_at(temp.path());
        for name in ["A", "B", "C"] {
            jj(temp.path(), &["new", &base, "-m", name]);
            fs::write(temp.path().join(format!("f{name}.txt")), name.as_bytes())
                .expect("branch file");
            jj(temp.path(), &["bookmark", "create", name, "-r", "@"]);
        }
        jj(temp.path(), &["new", "A", "B", "C", "-m", "octopus"]);

        let at = jj_at(temp.path());
        let parents = jj_parents(temp.path(), &at);
        assert_eq!(
            parents.len(),
            3,
            "the fixture's @ has three parents: {parents:?}"
        );
        let expected = jj_merge_base(temp.path(), &parents[0], &parents[1]);
        assert_eq!(expected, base, "the first two parents share the base");

        assert_eq!(
            default_from(temp.path(), &path_var()),
            DiffSide::Revision(expected),
            "more than two parents still means the merge base of the first two"
        );
    }

    #[test]
    fn default_from_answers_the_virtual_root_of_a_jj_repository_with_no_commit() {
        if !jj_available() {
            println!("skip: jj is not on PATH");
            return;
        }
        let temp = TempDir::new("default-jj-empty");
        jj(temp.path(), &["git", "init", "."]);
        let at = jj_at(temp.path());
        let parents = jj_parents(temp.path(), &at);
        // jj always hangs the working-copy commit off its virtual root, so a repository with no
        // commit still has exactly one parent and never reaches the "no parent" branch.
        assert_eq!(
            parents,
            vec!["0".repeat(40)],
            "a repository with no commit has the virtual root as its only parent: {parents:?}"
        );
        let operations = jj_operations(temp.path());

        assert_eq!(
            default_from(temp.path(), &path_var()),
            DiffSide::Revision("0".repeat(40)),
            "one parent means the default base is that parent, root or not"
        );
        assert_eq!(
            jj_operations(temp.path()),
            operations,
            "asking must add no operation to the log"
        );
        assert_eq!(jj_at(temp.path()), at, "asking must not move @");
    }

    #[test]
    fn default_from_is_the_working_tree_when_jj_refuses_the_head() {
        // A repository that claims to be jj, and a `jj` on PATH that refuses every question.
        let temp = TempDir::new("default-jj-refuses");
        fs::create_dir_all(temp.path().join(".jj")).expect("a .jj directory");
        let bin = TempDir::new("default-jj-refuses-bin");
        let script = bin.path().join("jj");
        fs::write(
            &script,
            "#!/bin/sh\necho 'jj: simulated refusal' >&2\nexit 1\n",
        )
        .expect("write the fake jj");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mut permissions = fs::metadata(&script).expect("stat").permissions();
            permissions.set_mode(0o755);
            fs::set_permissions(&script, permissions).expect("chmod");
        }

        let path = OsString::from(bin.path().as_os_str());
        assert_eq!(
            default_from(temp.path(), &path),
            DiffSide::WorkingTree,
            "a jj that cannot answer the head leaves the default side on the working tree"
        );
        let error = list(Backend::Jj, temp.path(), &path, 5)
            .expect_err("the same refusing jj cannot list revisions");
        assert!(
            error.contains("jj"),
            "the Err must name the binary: {error}"
        );
    }

    #[test]
    fn default_from_and_list_never_write_to_a_git_repository() {
        if !git_available() {
            println!("skip: git is not on PATH");
            return;
        }
        let (temp, _revisions) = linear_repo("default-git-no-write", &["first", "second"]);
        // A staged change and an untracked file: a writer would move the index or HEAD.
        fs::write(temp.path().join("file0.txt"), b"edited\n").expect("edit a tracked file");
        git(temp.path(), &["add", "-A"]);
        fs::write(temp.path().join("untracked.txt"), b"loose\n").expect("untracked file");

        let index_before = fs::read(temp.path().join(".git").join("index")).expect("read index");
        let head_before = git(temp.path(), &["rev-parse", "HEAD"]).trim().to_string();
        let status_before = dirty(temp.path());

        let side = default_from(temp.path(), &path_var());
        let listed = list(Backend::Git, temp.path(), &path_var(), 10);

        assert_eq!(
            fs::read(temp.path().join(".git").join("index")).expect("read index"),
            index_before,
            "the git index must be byte-identical after asking"
        );
        assert_eq!(
            git(temp.path(), &["rev-parse", "HEAD"]).trim(),
            head_before,
            "HEAD must not move"
        );
        assert_eq!(
            dirty(temp.path()),
            status_before,
            "the working tree must be untouched: {status_before:?}"
        );
        assert_eq!(
            side,
            DiffSide::Revision(
                git(temp.path(), &["rev-parse", "HEAD~1"])
                    .trim()
                    .to_string()
            ),
            "the default side is the first parent of HEAD"
        );
        let listed = listed.unwrap_or_else(|error| panic!("git log must succeed: {error}"));
        assert_eq!(listed.len(), 2, "both commits are listed: {listed:?}");
    }
}
