//! Phase 0 acceptance contract for the gpui -> Rune port.
//!
//! This file is intentionally written before the port: it must fail on the
//! gpui-based tree and pass once `Cargo.toml` and `src/main.rs` are replaced by
//! the minimal Rune bootstrap described in PLAN.md.
//!
//! It uses std only (no `tempfile`, no `assert_cmd`) so it adds no dependency.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::{SystemTime, UNIX_EPOCH};

/// The binary Cargo built for this package. `CARGO_BIN_EXE_<name>` is only set
/// for integration tests when the package defines a binary target with exactly
/// this name, so referencing it also asserts criterion 1: the bin is
/// `deccy-gui`.
const BIN: &str = env!("CARGO_BIN_EXE_deccy-gui");

fn manifest_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn run(args: &[&str]) -> Output {
    Command::new(BIN)
        .args(args)
        // Keep the child out of anything ambient in the caller's shell.
        .env_remove("DECCY_BIN")
        .output()
        .unwrap_or_else(|err| panic!("failed to run {BIN}: {err}"))
}

fn combined(output: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

/// A unique path under the system temp dir; no `tempfile` dependency.
fn temp_png() -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    std::env::temp_dir().join(format!(
        "deccy-gui-port-smoke-{}-{nanos}.png",
        std::process::id()
    ))
}

fn cleanup(path: &Path) {
    let _ = fs::remove_file(path);
}

#[test]
fn binary_is_named_deccy_gui() {
    assert!(
        BIN.ends_with("deccy-gui") || BIN.ends_with("deccy-gui.exe"),
        "expected the built binary to be `deccy-gui`, got {BIN}"
    );
}

#[test]
fn help_exits_zero_and_documents_flags() {
    let output = run(&["--help"]);
    let text = combined(&output);
    assert!(
        output.status.success(),
        "--help should exit 0, got {:?}\n{text}",
        output.status
    );
    assert!(
        text.contains("--deccy-bin"),
        "--help should document --deccy-bin:\n{text}"
    );
    assert!(
        text.contains("PATH"),
        "--help should mention the PATH argument:\n{text}"
    );
}

#[test]
fn version_exits_zero_and_names_the_app() {
    let output = run(&["--version"]);
    let text = combined(&output);
    assert!(
        output.status.success(),
        "--version should exit 0, got {:?}\n{text}",
        output.status
    );
    assert!(
        text.lines().any(|line| line.contains("deccy-gui")),
        "--version should print a line containing `deccy-gui`:\n{text}"
    );
}

#[test]
fn unknown_flag_exits_two() {
    let output = run(&["--definitely-not-a-real-flag"]);
    let text = combined(&output);
    assert_eq!(
        output.status.code(),
        Some(2),
        "an unknown flag should exit 2, got {:?}\n{text}",
        output.status
    );
    assert!(
        text.contains("unknown flag"),
        "an unknown flag should report `unknown flag`:\n{text}"
    );
}

#[test]
fn manifest_and_main_are_rune_based() {
    let cargo_toml_path = manifest_dir().join("Cargo.toml");
    let cargo_toml = fs::read_to_string(&cargo_toml_path).unwrap_or_else(|err| {
        panic!(
            "{} must exist for Phase 0: {err}",
            cargo_toml_path.display()
        )
    });

    assert!(
        cargo_toml
            .lines()
            .any(|line| line.trim_start().starts_with("rune") && line.contains('=')),
        "Cargo.toml should declare a `rune` dependency:\n{cargo_toml}"
    );
    assert!(
        !cargo_toml.contains("gpui-kit"),
        "Cargo.toml should no longer depend on gpui-kit:\n{cargo_toml}"
    );

    let main_path = manifest_dir().join("src/main.rs");
    let main_rs = fs::read_to_string(&main_path)
        .unwrap_or_else(|err| panic!("{} must be readable: {err}", main_path.display()));

    assert!(
        !main_rs.contains("gpui::"),
        "src/main.rs should no longer use gpui::"
    );
    assert!(
        main_rs.contains("rune::") || main_rs.contains("AppSpec"),
        "src/main.rs should bootstrap a Rune app (rune:: / AppSpec)"
    );
}

#[test]
fn headless_snapshot_writes_a_png() {
    let out = temp_png();
    // Rune's headless CLI is `--snap OUT.png` plus `--size WxH` (see
    // crates/rune-host/src/app/flags.rs in the Rune checkout).
    let output = run(&[
        "--snap",
        out.to_str().expect("temp path is UTF-8"),
        "--size",
        "320x200",
    ]);
    let text = combined(&output);
    let status = output.status;
    let wrote = fs::metadata(&out);
    let bytes = fs::read(&out);
    cleanup(&out);

    assert!(
        status.success(),
        "headless snapshot should exit 0, got {status:?}\n{text}"
    );
    let wrote = wrote.unwrap_or_else(|err| {
        panic!(
            "headless snapshot should write {}: {err}\n{text}",
            out.display()
        )
    });
    assert!(
        wrote.len() > 0,
        "headless snapshot should write a non-empty PNG\n{text}"
    );
    let bytes = bytes.expect("snapshot file should be readable");
    assert_eq!(
        &bytes[..8],
        b"\x89PNG\r\n\x1a\n",
        "headless snapshot should be a PNG"
    );
}

// ---------------------------------------------------------------------------
// Added by the Phase 0 review: criteria from the plan that the smoke test
// above did not yet encode. These are std-only, like the rest of the file.
// ---------------------------------------------------------------------------

/// The usage text documented in `docs/getting-started.md`; Phase 0 must keep it
/// byte-for-byte.
const USAGE: &str = "usage: deccy-gui [PATH] [--deccy-bin PATH] [--help] [--version]\n\n  PATH            store directory (default: .)\n  --deccy-bin     deccy CLI to use for actions (overrides $DECCY_BIN)\n";

/// The Rune revision agreed for the port.
const RUNE_REV: &str = "42a2073936bd98a4bc24c3029bb7245ebdb3808e";

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

#[test]
fn help_and_version_keep_exact_output() {
    for flag in ["--help", "-h"] {
        let output = run(&[flag]);
        assert!(
            output.status.success(),
            "{flag} should exit 0, got {:?}",
            output.status
        );
        assert_eq!(
            stdout(&output),
            USAGE,
            "{flag} should print the documented usage"
        );
        assert!(
            stderr(&output).is_empty(),
            "{flag} should not write to stderr: {}",
            stderr(&output)
        );
    }

    for flag in ["--version", "-V"] {
        let output = run(&[flag]);
        assert!(
            output.status.success(),
            "{flag} should exit 0, got {:?}",
            output.status
        );
        assert_eq!(stdout(&output), "deccy-gui 0.0.0\n", "{flag} output");
        assert!(
            stderr(&output).is_empty(),
            "{flag} should not write to stderr: {}",
            stderr(&output)
        );
    }
}

#[test]
fn deccy_bin_without_value_exits_two() {
    let output = run(&["--deccy-bin"]);
    let err = stderr(&output);
    assert_eq!(
        output.status.code(),
        Some(2),
        "--deccy-bin without a value should exit 2, got {:?}\n{err}",
        output.status
    );
    assert!(
        err.starts_with(USAGE),
        "--deccy-bin without a value should print usage to stderr:\n{err}"
    );
    assert!(
        err.contains("--deccy-bin needs a PATH"),
        "should explain the missing value:\n{err}"
    );
    assert!(
        stdout(&output).is_empty(),
        "errors should go to stderr, not stdout: {}",
        stdout(&output)
    );
}

#[test]
fn multiple_paths_exit_two() {
    let output = run(&["first-store", "second-store"]);
    let err = stderr(&output);
    assert_eq!(
        output.status.code(),
        Some(2),
        "two positional paths should exit 2, got {:?}\n{err}",
        output.status
    );
    assert!(
        err.starts_with(USAGE),
        "too many paths should print usage to stderr:\n{err}"
    );
    assert!(
        err.contains("expected at most one PATH, got 2"),
        "should report how many paths were given:\n{err}"
    );
    assert!(
        stdout(&output).is_empty(),
        "errors should go to stderr, not stdout: {}",
        stdout(&output)
    );
}

/// Rune-owned flags (such as `--snap`, `--size`, `--list-scenes`) must reach
/// Rune instead of being rejected as unknown app flags.
#[test]
fn rune_tooling_flags_are_forwarded_not_rejected() {
    // `--list-scenes` is a Rune flag that exits without opening a window, so
    // this is a cheap check of the forwarding path.
    let output = run(&["--list-scenes"]);
    let text = combined(&output);
    assert!(
        output.status.success(),
        "a Rune tooling flag should be accepted, got {:?}\n{text}",
        output.status
    );
    assert!(
        !text.contains("unknown flag"),
        "Rune tooling flags must not be rejected as unknown:\n{text}"
    );
}

fn dependency_line<'a>(manifest: &'a str, name: &str) -> &'a str {
    manifest
        .lines()
        .find(|line| {
            line.split_once('=')
                .is_some_and(|(key, _)| key.trim() == name)
        })
        .unwrap_or_else(|| panic!("Cargo.toml should declare `{name}`:\n{manifest}"))
}

fn pinned_rev(line: &str) -> &str {
    line.split("rev = \"")
        .nth(1)
        .and_then(|rest| rest.split('"').next())
        .unwrap_or_else(|| panic!("Rune dependency should pin a git rev: {line}"))
}

#[test]
fn manifest_pins_both_rune_dependencies_and_drops_gpui() {
    let manifest = fs::read_to_string(manifest_dir().join("Cargo.toml"))
        .expect("Cargo.toml must exist for Phase 0");

    assert!(
        !manifest.contains("gpui"),
        "Cargo.toml should no longer mention gpui or gpui-kit:\n{manifest}"
    );

    let rune = dependency_line(&manifest, "rune");
    let rune_kit = dependency_line(&manifest, "rune-kit");
    assert!(
        rune.contains("https://github.com/anomalyco/rune"),
        "`rune` should come from the Rune git repository: {rune}"
    );
    assert!(
        rune_kit.contains("https://github.com/anomalyco/rune"),
        "`rune-kit` should come from the Rune git repository: {rune_kit}"
    );
    assert_eq!(pinned_rev(rune), RUNE_REV, "`rune` rev");
    assert_eq!(
        pinned_rev(rune_kit),
        RUNE_REV,
        "`rune-kit` must be pinned to the same rev as `rune`"
    );
}

/// Whether `source` uses gpui in code, ignoring line comments (the port notes
/// in doc comments legitimately mention the old toolkit).
fn mentions_gpui_code(source: &str) -> bool {
    source.lines().any(|line| {
        let code = line.split("//").next().unwrap_or("");
        code.contains("gpui")
    })
}

/// A module declared in `src/main.rs` is compiled. Phase 0 keeps the old gpui
/// modules in the tree but must not compile them.
#[test]
fn main_does_not_compile_gpui_modules() {
    let main_path = manifest_dir().join("src/main.rs");
    let main_rs = fs::read_to_string(&main_path)
        .unwrap_or_else(|err| panic!("{} must be readable: {err}", main_path.display()));

    assert!(
        !mentions_gpui_code(&main_rs),
        "src/main.rs should no longer use gpui:\n{main_rs}"
    );

    for line in main_rs.lines() {
        let line = line.trim();
        let name = line
            .strip_prefix("pub mod ")
            .or_else(|| line.strip_prefix("mod "))
            .and_then(|rest| rest.strip_suffix(';'))
            .map(str::trim);
        let Some(name) = name else { continue };
        let module_path = manifest_dir().join("src").join(format!("{name}.rs"));
        let Ok(module) = fs::read_to_string(&module_path) else {
            continue;
        };
        assert!(
            !mentions_gpui_code(&module),
            "src/main.rs compiles `{name}`, but {} still uses gpui",
            module_path.display()
        );
    }
}

/// The `--flag=value` spelling and `--size` handling: Rune must produce a
/// complete PNG whose aspect ratio follows the requested viewport.
#[test]
fn headless_snapshot_inline_flags_write_a_complete_png() {
    let out = temp_png();
    let snap = format!("--snap={}", out.display());
    let output = run(&[&snap, "--size=320x200"]);
    let text = combined(&output);
    let bytes = fs::read(&out);
    cleanup(&out);

    assert!(
        output.status.success(),
        "inline headless snapshot should exit 0, got {:?}\n{text}",
        output.status
    );
    let bytes = bytes.unwrap_or_else(|err| {
        panic!(
            "inline headless snapshot should write {}: {err}\n{text}",
            out.display()
        )
    });

    assert!(
        bytes.len() >= 33 && bytes.starts_with(b"\x89PNG\r\n\x1a\n"),
        "snapshot should be a PNG with an IHDR chunk"
    );
    assert_eq!(&bytes[12..16], b"IHDR", "first PNG chunk should be IHDR");
    let width = u32::from_be_bytes(bytes[16..20].try_into().unwrap());
    let height = u32::from_be_bytes(bytes[20..24].try_into().unwrap());
    assert!(width > 0 && height > 0, "PNG dimensions should be non-zero");
    let ratio = f64::from(width) / f64::from(height);
    assert!(
        (ratio - 320.0 / 200.0).abs() < 0.01,
        "--size 320x200 should keep its aspect ratio, got {width}x{height}"
    );
    assert_eq!(
        &bytes[bytes.len() - 8..bytes.len() - 4],
        b"IEND",
        "PNG should end with an IEND chunk"
    );
}
