#![allow(dead_code)]
//! Small headless-process helper shared by the Stage 1B red tests.
//!
//! Every process invocation is bounded by an explicit timeout: a performance
//! regression or a camera refactor that hangs must fail the test instead of
//! wedging the suite.

use std::fs;
use std::io::Read;
use std::path::Path;
use std::process::{Command, Output, Stdio};
use std::thread;
use std::time::{Duration, Instant};

pub fn run_bounded(bin: &str, args: &[&str], timeout: Duration) -> Output {
    let mut child = Command::new(bin)
        .args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn deccy-gui binary");
    let mut stdout = child.stdout.take().expect("child stdout pipe");
    let mut stderr = child.stderr.take().expect("child stderr pipe");
    let stdout_thread = thread::spawn(move || {
        let mut bytes = Vec::new();
        let _ = stdout.read_to_end(&mut bytes);
        bytes
    });
    let stderr_thread = thread::spawn(move || {
        let mut bytes = Vec::new();
        let _ = stderr.read_to_end(&mut bytes);
        bytes
    });
    let started = Instant::now();
    loop {
        match child.try_wait().expect("poll deccy-gui child") {
            Some(status) => {
                let stdout = stdout_thread.join().unwrap_or_default();
                let stderr = stderr_thread.join().unwrap_or_default();
                return Output {
                    status,
                    stdout,
                    stderr,
                };
            }
            None => {
                if started.elapsed() > timeout {
                    let _ = child.kill();
                    let _ = child.wait();
                    let _ = stdout_thread.join();
                    let _ = stderr_thread.join();
                    panic!(
                        "deccy-gui {:?} did not finish within {:?}",
                        args, timeout
                    );
                }
                thread::sleep(Duration::from_millis(2));
            }
        }
    }
}

/// Run `deccy-gui --tree <tree_path> [extra...] --size <size> <store>` with a
/// timeout and return `(tree json, wall time)`.
pub fn gui_tree_timed(
    tree_path: &Path,
    store: &Path,
    size: &str,
    extra: &[&str],
    timeout: Duration,
) -> (String, Duration) {
    let tree_str = tree_path.to_str().expect("utf-8 tree path");
    let store_str = store.to_str().expect("utf-8 store path");
    let mut argv: Vec<&str> = vec!["--tree", tree_str];
    argv.extend_from_slice(extra);
    argv.extend_from_slice(&["--size", size, store_str]);
    let started = Instant::now();
    let out = run_bounded(env!("CARGO_BIN_EXE_deccy-gui"), &argv, timeout);
    let elapsed = started.elapsed();
    assert!(
        out.status.success(),
        "deccy-gui --tree exited with {:?}\nargs: {argv:?}\nstderr:\n{}",
        out.status,
        String::from_utf8_lossy(&out.stderr)
    );
    let text = fs::read_to_string(tree_path).expect("read written element tree");
    assert!(
        text.contains("\"elements\""),
        "element tree has no elements array: {}",
        &text[..text.len().min(500)]
    );
    (text, elapsed)
}

pub fn gui_tree_bounded(
    tree_path: &Path,
    store: &Path,
    size: &str,
    extra: &[&str],
    timeout: Duration,
) -> String {
    gui_tree_timed(tree_path, store, size, extra, timeout).0
}
