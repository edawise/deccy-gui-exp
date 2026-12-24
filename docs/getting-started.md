# Getting Started

This guide covers system requirements, building and launching `deccy-gui`, how it locates your `deccy` CLI executable, and what happens when you open a directory.

## Prerequisites

1. **Rust Toolchain** — Rust **1.100 or newer** (`cargo` and `rustc`): Rune and its crates require the 1.100 language and library features. The floor is declared as `rust-version = "1.100"` in `Cargo.toml`, so Cargo rejects older toolchains up front and accepts any newer stable — there is no exact toolchain pin. Verify with `rustc --version`.
2. **Platform Graphics Dependencies**:
   - **macOS**: Xcode (or the Command Line Tools) for the native window and Metal-backed renderer; no separate shader toolchain step is needed.
   - **Linux**: the windowing/input runtime libraries, e.g. `libxkbcommon0` and `libwayland-client0` on Debian/Ubuntu; add `libxkbcommon-x11-0` for X11 sessions and a Vulkan driver (such as `mesa-vulkan-drivers`) if the default renderer needs one.
3. **`deccy` CLI Binary** — `deccy-gui` invokes the `deccy` executable for store validation, repinning, and claim refreshes. Ensure `deccy` is installed on your `PATH` (for example, via `cargo install --path ../deccy-cli-exp`) or point to it explicitly with `--deccy-bin` or `$DECCY_BIN`.

> **Note:** The first build compiles several hundred crates (Rune is fetched from git at the pinned revision) and can take several minutes. Subsequent incremental builds complete in seconds.

## Building and Running

Run directly from a source checkout with Cargo, or install the binary:

```sh
# Open the current directory (default PATH is .)
cargo run --

# Open a specific store directory
cargo run -- /path/to/store

# Build an optimized release binary
cargo build --release
./target/release/deccy-gui /path/to/store
```

## Command-Line Interface

`deccy-gui --help` (or `-h`) prints:

```text
usage: deccy-gui [PATH] [--deccy-bin PATH] [--help] [--version]

  PATH            store directory (default: .)
  --deccy-bin     deccy CLI to use for actions (overrides $DECCY_BIN)
```

### Arguments and Flags

| Argument / Flag | Description |
| --- | --- |
| `PATH` | Optional path to the directory containing `.deccy/`. Defaults to `.` (the current directory). At most one `PATH` is accepted. |
| `--deccy-bin PATH` | Path to the `deccy` CLI executable to run when triggering actions in the UI. Overrides `$DECCY_BIN` and `$PATH`. |
| `-h`, `--help` | Print usage information and exit `0`. |
| `-V`, `--version` | Print the version string (`deccy-gui 0.0.0`) and exit `0`. |

Passing an unknown flag, passing `--deccy-bin` without a value, or supplying more than one positional `PATH` prints the usage message to `stderr` and exits with code `2`.

## `deccy` CLI Discovery

At startup, `deccy-gui` searches once for a `deccy` executable in the following order:

1. The path passed to `--deccy-bin PATH`.
2. The path in the `DECCY_BIN` environment variable.
3. The first executable file named `deccy` found on `PATH`.

Every candidate must be an existing executable file (directories and non-executable files are skipped). `deccy-gui` never guesses relative source-tree build paths.

If no `deccy` binary is found:
- The window still opens and renders the store normally.
- The `actions ▾` menu still opens with its `deccy` actions; triggering one (or pressing `v`) does not run a subprocess and instead shows the status-bar notice:
  `no deccy binary found; pass --deccy-bin or set $DECCY_BIN`
- Viewing, searching, history, Compare, conflict listing/inspection, the editor, terminal and agent (if separately configured) still work.

## Opening a Store

When `deccy-gui` opens a directory:

- **Window Title**: `deccy-gui`.
- **Toolbar Label**: Shows only the store directory's basename (for example `deccy-new`), inset from the leading window controls (macOS traffic lights) and truncated when narrow so the toolbar controls stay visible.
- **Initial Viewport**: On the first successful load, the graph automatically zooms and pans to fit the center canvas.
- **Initial Overlay**: The non-modal history overlay starts open at launch in the shared left overlay slot over the graph; with no repository revisions it shows its empty/listing state, and `h` or the toolbar `history` button toggles it closed or open.
- **Initial Selection / Inspector**: Nothing is selected at launch; the right inspector rail is still present and shows `no node selected`.

### Missing or Uninitialized Stores

If the target directory does not contain a readable `.deccy/nodes` directory, `deccy-gui` opens in an empty refusal state rather than exiting:
- The center workspace shows the loader's own refusal text (`no store loaded` with the CLI's reason/evidence) plus the resolved store name.
- You can initialize the store right away by opening the built-in terminal drawer (`⌃``), running `deccy init`, and pressing `r` (or clicking `↻` reload).
