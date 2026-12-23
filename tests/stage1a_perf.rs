//! Stage 1A startup performance: history/VCS listing must not block startup.

mod common;

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::Command;
use std::time::{Duration, Instant};

use common::{GitFixture, TempDir, TreeSnapshot};

fn real_git_path() -> String {
    let out = Command::new("sh")
        .args(["-c", "command -v git"])
        .output()
        .expect("locate real git");
    assert!(
        out.status.success(),
        "could not locate real git: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn slow_history_git_wrapper(scratch: &TempDir, sleep_seconds: f64) -> PathBuf {
    let bin = scratch.join("slow-history-bin");
    fs::create_dir_all(&bin).expect("create wrapper bin dir");
    let wrapper = bin.join("git");
    let real_git = real_git_path();
    // Only history-listing verbs are slowed; the store load itself may still
    // run git plumbing (rev-parse, ls-files, show, ...) at normal speed.
    let script = format!(
        "#!/bin/sh\nfor arg in \"$@\"; do\n  case \"$arg\" in\n    log|for-each-ref) sleep {sleep_seconds} ;;\n  esac\ndone\nexec \"{real_git}\" \"$@\"\n"
    );
    fs::write(&wrapper, script).expect("write fake git wrapper");
    let mut permissions = fs::metadata(&wrapper)
        .expect("wrapper metadata")
        .permissions();
    permissions.set_mode(0o755);
    fs::set_permissions(&wrapper, permissions).expect("make wrapper executable");
    bin
}

#[test]
fn startup_does_not_block_on_history_listing() {
    let fixture = GitFixture::new();
    let scratch = TempDir::new("stage1a-startup");
    let wrapper_dir = slow_history_git_wrapper(&scratch, 2.0);

    let original_path = std::env::var("PATH").unwrap_or_default();
    let slow_path = format!("{}:{original_path}", wrapper_dir.display());

    let tree_path = scratch.file("startup-tree.json");
    let started = Instant::now();
    let out = Command::new(env!("CARGO_BIN_EXE_deccy-gui"))
        .env("PATH", &slow_path)
        .args([
            "--tree",
            tree_path.to_str().expect("utf-8 tree path"),
            "--size",
            "800x600",
            fixture.root().to_str().expect("utf-8 store root"),
        ])
        .output()
        .expect("run deccy-gui binary with slow history PATH");
    let elapsed = started.elapsed();

    assert!(
        out.status.success(),
        "deccy-gui --tree failed with {:?}:\nstdout: {}\nstderr: {}",
        out.status,
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );

    let tree = fs::read_to_string(&tree_path).expect("read written tree");
    let snapshot = TreeSnapshot::parse(&tree);
    assert!(
        snapshot.element_by_key("graph-canvas").is_some(),
        "startup tree must still contain the graph canvas"
    );
    assert!(
        snapshot.elements.iter().any(|element| element
            .key
            .as_deref()
            .is_some_and(|key| key.starts_with("card-"))),
        "startup tree must still contain rendered decision cards"
    );

    assert!(
        elapsed < Duration::from_millis(1500),
        "startup took {elapsed:?} (threshold 1500ms) with git history commands delayed by 2s each; \
         history listing must not run synchronously before the first frame"
    );
}
