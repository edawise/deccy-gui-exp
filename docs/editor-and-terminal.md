# Built-in Editor & Terminal Drawer

`deccy-gui` includes an embedded code editor for inspecting and modifying claimed files, rationale, and store settings, along with a collapsible bottom drawer housing a live PTY shell (`Terminal`), the CLI action log (`Outputs`) and the agent run log (`Agent`).

---

## Built-in Code Editor

When you open a file for editing, the built-in code editor replaces the center graph/workspace while keeping the toolbar, right inspector rail, and bottom drawer available. The shared left overlay is collapsed while the editor owns the center. No external `$EDITOR` or `$VISUAL` process is launched.

### Ways to Open a File in the Editor

1. **From `Details` → `Claims`**: Left-click any claim path on a plain working tree (on a revision basis or a marked history node the claim opens a content diff instead), or right-click a claim path and choose `open in editor`.
2. **From `Rationale`**: Click the right-aligned `edit` button at the top of the `Rationale` tab on a plain working tree (on a revision basis or a marked history node it opens a content diff instead).
3. **From a Graph Card**: Right-click a card and choose `open claims in editor` (opens the first claimed file) or `open rationale in editor`.
4. **From Settings (`⌘,`)**: Click `open settings.json` in the settings dialog (creates `.deccy/settings.json` from current settings first if it does not exist).
5. **From the Conflict Workspace**: Click `open editor` to edit the selected conflicted working file (only when the file exists on disk).

Opening a file sets an `editing <path>` toast in the status bar and focuses the editor buffer.

### Editor Header & Controls

At the top of the editor pane is a `30px` header bar containing:

- **Buffer State Marker**: Shows `saved` in muted text when the buffer matches disk, or `dirty` in accent blue when you have unsaved edits.
- **File Path**: The path of the open file, truncated when narrow.
- **Unsaved Warning Tag**: Appears as `unsaved — esc again to discard` in the header (and status bar) if you tried to close a dirty buffer.
- **`save` Button**: Writes the buffer to disk.
- **`wrap off` / `wrap on` Button**: Toggles soft line wrapping (same as `⌥z` / `Alt+Z`).
- **`close` Button**: Closes the editor and returns to the graph view.

### Editing Features

- **Line Numbers & Indentation**: A left gutter displays 1-based logical line numbers (soft-wrapped continuation lines are unnumbered) and indentation guides.
- **Syntax Highlighting**:
  - **Markdown**: `.md`, `.mdx`, and `.markdown` files (used by rationale and Markdown claims).
  - **JSON**: `.json` and `.jsonc` files (such as `.deccy/settings.json`).
  - **Plain Text**: All other file extensions open in plain monospace.
- **Soft Wrap Toggle (`⌥z` / `Alt+Z`)**: Soft wrap starts **off** when a file opens. Press `⌥z` (`Alt+Z` on Linux/Windows) while the editor has focus, or click the header's `wrap off`/`wrap on` button, to toggle soft wrapping; the status bar confirms with `wrap on` or `wrap off`.

### Saving Files & Structural Integrity

Press **`⌘s`** (`Ctrl+S` on Linux/Windows) or click **`save`** to write the buffer back to disk:

- On success, the status bar shows `saved <path>` and `deccy-gui` immediately triggers a store reload.
- On write failure, the buffer stays `dirty` and the filesystem error is shown in the status bar.
- On a read-only historical focus (a revision is displayed and Compare is not open), saving is refused with `the history overlay is showing a revision — return to the working tree first`; the buffer stays open and unsaved.

> **Important:** The editor writes only the raw file you opened — it never rewrites node records on its own.
> - If you edit and save a **claimed file**, its on-disk digest will change and the node will show `drift` after reload. Use **`refresh claims`** in the `actions ▾` menu (or run `deccy claim <id> --refresh`) to update the node's claim snapshot, and **`repin`** any downstream connectors that become stale.
> - If you edit and save a **rationale file** under `.deccy/rationale/`, the node's own digest changes, which may mark connectors pinning that node as `stale` until you click **`repin`**.
> - If you edit and save a **conflicted file**, saving does not complete the VCS resolution: the path stays conflicted until you mark it resolved. Return to the conflict workspace and click **`mark resolved`** (git stages the file; jj snapshots it), resolve it in the built-in terminal, or use `take side` there instead — see [Conflicts](conflicts.md#mark-resolved-after-a-manual-edit).

### Unsaved Changes Protection

`deccy-gui` guards against accidental data loss whenever the editor buffer is `dirty`:

- **Closing (`Esc` or `close`)**:
  - If the buffer is `saved`, pressing `Esc` or clicking `close` exits the editor immediately.
  - If the buffer is `dirty`, the first `Esc` (or `close` click) keeps the editor open and displays `unsaved — esc again to discard` in both the editor header and the status bar. Pressing `Esc` (or clicking `close`) a second time discards the edits and returns to the graph.
- **Opening Another File**: Attempting to open a different file while the current buffer is `dirty` is refused with `unsaved changes: save or close the editor first`.
- **Quitting the App (`⌘q` / `Ctrl+Q`)**: Pressing `⌘q` while the editor is `dirty` warns `unsaved — ⌘q again to quit (esc again to discard)` on the first press; pressing `⌘q` a second time quits immediately when no agent is running. The unwarned dirty-editor warning always comes first, even if an agent quit warning is already armed. If a CLI agent is also running, the next quit warns `agent running — ⌘q again to quit` (shown in the status bar while the agent runs) and a further confirmed quit cancels the agent and exits; starting or finishing an agent resets the agent arming and clears a stale agent quit-warning notice (see [Agent Composer & Agent Drawer Tab](agent.md#quitting-with-a-running-agent)).

---

## Bottom Drawer (`Terminal`, `Outputs` & `Agent`)

The bottom drawer starts closed when `deccy-gui` launches, but its tab strip is always visible above the status bar. Its three tabs are `Terminal` (live PTY shell), `Outputs` (CLI action log) and `Agent` (the latest agent run).

### Opening, Closing, and Resizing the Drawer

- **Drawer Header Arrow Toggle**: Click the **`▴`** / **`▾`** arrow at the right end of the drawer header — on the same line as the `Terminal`, `Outputs` and `Agent` tabs — at any time (even before any action has run). This is the only drawer toggle; it preserves the current tab, starts closed on `Terminal`, and is located in the header rather than the status bar.
- **Keyboard Toggle (`⌃`` / `Ctrl+``)**: Press `Ctrl+`` from any mode (graph, search, editor, or terminal) to open the drawer directly to the `Terminal` tab and focus it, or to close the drawer if `Terminal` is already open.
- **Overlay behaviour**: Opening the drawer floats its panel over the lower workspace; it never resizes or re-fits the graph canvas, and the header row stays in the shell flow below the workspace.
- **Resizing**: The 5px grip appears along the top edge of the open drawer panel only (it is not mounted while closed). Its height defaults to `240px`, has a minimum of `120px`, and is clamped up to `620px`. The drawer remembers its last height when closed and reopened during the same session.

### `Terminal` Tab

The first time the `Terminal` tab is displayed, `deccy-gui` spawns an interactive shell inside a pseudo-terminal (PTY):

- **Shell Executable**:
  - Uses `$SHELL` when set and non-empty.
  - Falls back to `/bin/zsh` on macOS, `/bin/sh` on Linux/other Unix, and `%COMSPEC%` (or `cmd.exe`) on Windows.
- **Environment & Working Directory**: Starts in the store root directory with `TERM=xterm-256color` and `COLORTERM=truecolor`. A failed PTY spawn shows an inline error in the tab instead of panicking.
- **Display**: Supports 16-color, 256-color, and 24-bit truecolor ANSI sequences, bold text, inverse video, alternate-screen programs, and a solid block cursor. The PTY row/column grid resizes automatically whenever you resize the drawer or window.
- **Process Exit**: If the shell exits (for example, after `exit` or `Ctrl-D`), the terminal pane appends `[process exited]` in amber.

#### Terminal Focus & Keyboard Routing

- Opening the drawer on the `Terminal` tab (or clicking anywhere inside the terminal pane) focuses the terminal so typing, arrow keys, `Ctrl` sequences, and `Alt` sequences go straight to the shell.
- **Releasing Focus**: Press **`Esc`** or click outside the terminal pane (such as the graph, toolbar, editor, or inspector rail) to return keyboard shortcuts to the viewer or open editor.
- **Paste**: Press `⌘v` on macOS (`Ctrl+V` on Linux/Windows) while the terminal is focused to paste clipboard text into the shell and return to the live prompt.
- **Text Selection**: Drag inside the terminal pane to select text — selected cells highlight as you drag. Press `⌘c` on macOS (`Ctrl+C` on Linux/Windows) with a selection to copy it; with no selection, `Ctrl+C` still interrupts the shell as usual (`⌘C` only copies). Clicking without dragging, or typing, clears the selection. Selection covers the visible screen only.
- **Line & Word Editing**:
  - On **macOS**, `⌘←` / `⌘→` jump to the start/end of the line (`Ctrl-A` / `Ctrl-E`), `⌘⌫` kills the line (`Ctrl-U`), `⌥←` / `⌥→` move by word (`ESC b` / `ESC f`), and `⌥⌫` deletes the previous word (`Ctrl-W`).
  - On **Linux / Windows**, `Ctrl+←` / `Ctrl+→` and `Alt+←` / `Alt+→` move by word, and `Ctrl+Backspace` / `Alt+Backspace` delete the previous word.
- **Global Shortcuts**: `⌃`` (toggle drawer) and `⌘q` / `Ctrl+Q` (quit) remain active even while the terminal is focused.

#### Scrollback

- The terminal retains **1,000 lines** of scrollback history.
- Scroll with the mouse wheel or trackpad over the terminal pane to move through scrollback: wheel **down** goes back to earlier output, wheel **up** comes forward toward the live screen (the direction is deliberately flipped from the graph's).
- While scrolled back, a **`↓ bottom (<n>)`** button appears on the right side of the terminal tab showing how many lines above the bottom you are. Click `↓ bottom (<n>)`, type any key, or paste into the terminal to jump straight back to the live prompt.

### `Outputs` Tab

The `Outputs` tab is a scrollable monospace log of every `deccy` CLI action triggered from the UI (`validate`, `validate --merge`, `repin`, `refresh claims`, `repin all`), any store reload failures, and failed diff computes:

- Before anything is logged, the pane displays `no output yet`.
- Each entry displays:
  - A header line: `<label> · exit <code>` (or `<label> · signal` when there is no exit code, including reload failures and diff compute refusals), coloured **green** when the exit code is `0` and **red** when it is non-zero or missing.
  - The captured output below the header: `$ <argv>` for real CLI runs, then `stdout` and `stderr`; a synthetic diff refusal has no argv line and shows the refusal as stderr.
- If a background store reload fails (for example, `.deccy/nodes` becomes unreadable), the drawer opens automatically and records the refusal in `Outputs`.
- A failed diff compute is logged the same way as a `diff` entry with header `diff · signal`, no argv or exit code, and the refusal text; see [Compare (Diff View)](diff-view.md#failures).

### `Agent` Tab

The `Agent` tab shows the most recent agent run and opens automatically when an agent spawns:

- Before any run it displays `no agent run yet` in muted text; after a run with no output yet it displays `no agent output yet`.
- The header shows the `agent` section heading, the status label (`running`, `exit 0`, `exit <code> (failed)`, `signal`, or `cancelled`), a `cancel` button once a run exists (it only acts while a process is alive), and an `ask agent…` button to reopen the composer. The last run's command argv is previewed literally (with `{prompt}` intact) and kept until a later run replaces it, while the composer preview always follows the current configured `agent` command.
- The scrollable monospace body streams normalized stdout and `[stderr]` output. If the rolling 5,000-line cap drops older lines, a `truncated: older agent output was dropped` notice appears above the log; while a quit is armed, `quit armed: press quit again to cancel the agent and quit` appears below it.
- Cancelling terminates the process tree but keeps partial output and leaves the status running until the exit event arrives. Every exit (including non-zero, signaled or cancelled) flushes the log and triggers one store reload. See [Agent Composer & Agent Drawer Tab](agent.md).
