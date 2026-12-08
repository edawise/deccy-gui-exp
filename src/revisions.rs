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
    use super::{argv, list, parse};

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
}
