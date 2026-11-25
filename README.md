# deccy-gui

A small native gpui viewer for one deccy store. It opens a directory containing `.deccy/`, draws
every node and pin as a directed graph that flows top to bottom (premises above the connector,
conclusion below), and lets you inspect nodes, claims, rationale and
drift/stale badges. The viewer reads the store; structural mutations (repins, claim refreshes) go
through the `deccy` CLI, which remains the writer of record structure and the only thing that knows
the file format. A claim or rationale file can also be opened in an embedded code editor and
saved back to disk explicitly. One window, one store, read-mostly.

Screenshot pending: macOS screen-recording permission was unavailable while building.

## Layout

```
┌──────────────────────────────────────────────────────────────────────────────────────┐
│ deccy-gui  ../deccy-new  [/ search… ][filters ▾][settings][reload][reset layout]│ 44px
├──────────────────────────────────────────────────────────────┬───────────────────────┤
│                                                              │  E-decision-details   │
│                    ┌───────────┐                             │
│                    │ objective │                             │
│                    └─────┬─────┘                             │
│                          │                                   │
│                    ┌─────▽─────┐                             │
│                    │ ◇ E-deci… │                             │
│                    └──┬─────┬──┘                             │
│            ┌──────────▽┐   ┌▽───────────┐                    │
│            │everything │   │ is a …     │                    │
│            └───────────┘   └────────────┘                    │
│       drag a card to move · drag space to pan · scroll zoom  │                       │
├──────────────────────────────────────────────────────────────┴───────────────────────┤
│ drawer (when open): [Terminal][Outputs]  shell prompt / $ validate · exit 0         │ 240px
├──────────────────────────────────────────────────────────────────────────────────────┤
│ ▾ close drawer                                                        copied lmlpxunw │  26px
└──────────────────────────────────────────────────────────────────────────────────────┘
    graph fills the window minus the default 380px rail and its handle          380px
```

The graph fills the full window width except for the right/detail rail (default 380px) and its
resize handle; it pans by dragging empty space, while dragging a card moves the card and
its edges follow. Drag the divider to resize the detail panel: the panel stops at 240px and the
graph keeps at least 320px. The chosen width is session-only and is not saved. Resizing a pane
never moves the graph: the zoom and pan you set stay put, and only `f`, `Enter`, a load or a
layout change refit or recentre. Fit (`f`) and centre (Enter on a selection) both account for the
current divider position. Cards are
painted in front of edges on a canvas. The right rail has `Details` and
`Rationale` tabs: Details puts the full id and the `copy id` button on one row under the title,
claim paths with drift/missing badges, Head/Tail sections only for connectors, and the muted
`kind · kind_type` line bottom-right. Markdown rationale (`.md`/`.mdx`/`.markdown`, any case)
renders as selectable text with clickable links; other extensions stay whitespace-faithful
monospace source. A status strip above the tab body lists the selected
node's warnings — `stale n`, `drift n`, `unpinned n`, `dangling n`, `missing n`,
`missing rationale`, `no rationale` — so they stay visible on the `Rationale` tab too. On the
graph, cards with stale pins or drifted claims carry `stale n`/`drift n` chips and a warning
border, and stale edges draw dashed amber, so the drawer's `repin all (n)` always has a visible
connector target (the chip counts stale pins; one connector can add several pins to that count). The toolbar keeps search, the filters menu, `settings` and `reload`,
plus `reset layout` once any card has been moved; it has no drawer button. A thin feedback bar at
the bottom shows one line on the right — a copy
toast, `running …`, a binary-not-found hint, a notice or a reload error — and a drawer toggle on
the left: a `▴`/`▾` arrow with an `open drawer` / `close drawer` label. The toggle works even with
zero runs; the drawer panel opens above the bar. Its tab row selects `Terminal` (a live shell) or
`Outputs` (the action log, which says `no actions yet` when empty). A drag handle on the drawer's
top edge resizes it: the height defaults to 240px, has a 120px minimum and never
exceeds 60% of the window. Selection
dims non-neighbours; search and the filters dim non-matches without moving the layout. The
`filters ▾` button opens a dropdown with the `stale`, `drift` and `problems` toggles; several can
be active at once, and the button shows the count and turns accent when any is on. Clicking
outside the dropdown closes it, as does `Esc` when the search field is not active.

The `settings` button opens a centred modal over a dimmed backdrop. Its single `hide connectors`
toggle (☑/☐) removes connector cards from the layout: each premise→connector→conclusion chain becomes
one direct premise→conclusion arrow, fanning out to one arrow per distinct premise/conclusion pair.
A collapsed arrow carries the OR of the flags on every hop, so a stale, unpinned, dangling or
cyclic hop still colours/dashes the resulting arrow. With connectors hidden they cannot be selected;
if one was selected it is deselected, and the view refits to the condensed graph. Search matches
and `j`/`k` navigation also skip hidden connectors. Pressing the backdrop or `×` closes the modal;
pressing the panel or a toggle does not. The toggle is session-only — it is not saved, and a reload
of the store keeps the current setting.

Mouse behaviour: click a card to select it (this leaves search mode but does not copy the id);
click empty graph space to deselect and leave search mode. Drag a card to move it — edges follow
to its new position — and the moved card paints above its neighbours; dragging empty graph space
pans the graph. Card drags and pans keep the selection and search unchanged. Clicking anywhere
else — toolbar, rails, footer or buttons —
leaves search mode while keeping the selection and closes the filters menu; clicking the search
field itself focuses it, keeps search active and closes the filters menu. Clicking a card or empty
graph space also closes the filters menu; pressing a menu row toggles its filter without closing it.
Clicking the terminal pane captures typing; clicking any other pane or control releases it (as does
`Esc` inside the terminal).

## Run

Prerequisites:

- Rust (the crate uses gpui through `gpui-kit 0.11`, which pins the `gpui-pre 0.3.14` snapshot) and
  Xcode 26 on macOS. gpui's build script needs the
  Metal toolchain; install it once with `xcodebuild -downloadComponent MetalToolchain` and check
  with `xcrun metal --version`.
- A built `deccy` binary. If the usual sibling checkout is not built:
  `cargo build --manifest-path ../deccy-cli-exp/Cargo.toml --bin deccy`.
- The first gpui build compiles roughly 700 crates and takes about 5–10 minutes; later builds
  are quick. `cargo build` output is otherwise unremarkable.

```sh
cargo run --                 # open the current directory (default PATH is .)
cargo run -- /path/to/store  # or: deccy-gui /path/to/store
cargo run --release --       # release build, same default store
cargo test                   # headless test suite
```

Flags (exactly what `deccy-gui --help` prints):

```
usage: deccy-gui [PATH] [--deccy-bin PATH] [--help] [--version]

  PATH            store directory (default: .)
  --deccy-bin     deccy CLI to use for actions (overrides $DECCY_BIN)
```

`-h` and `-V` are aliases for `--help` and `--version`. At most one PATH is accepted; unknown
flags exit 2 with the usage line. The window title is `deccy-gui — <store basename>`.

The CLI used by action buttons is discovered once at startup in this order: `--deccy-bin PATH`,
`$DECCY_BIN`, then executable `deccy` on `PATH`. There is no source-tree guess: install the CLI
(`cargo install --path ../deccy-cli-exp` builds the `deccy` binary from the same crate this
viewer links as a path dependency, since `deccy-cli-exp` is not published). Candidates must be
executable files, not directories. If none is found the viewer still opens,
but the buttons are disabled and the feedback bar says `deccy binary not found; set DECCY_BIN`.

## Keys

Buttons carry tooltips with their shortcut, and hovering a card shows its kind/type, full title,
digest, findings and badges. Right-clicking a card opens a menu (copy id, open claims, open
rationale, validate, centre on card); right-clicking a claim row opens it or copies its path.

The search field is a real text input from the component library (selection, mouse placement,
paste, word deletion, IME), so while it has focus plain keys edit the query instead of firing
shortcuts; `Esc` and `Enter` keep their search meanings and `⌘`-shortcuts still work there.

| key | action |
| --- | --- |
| `/` | focus the search field (case-insensitive substring of id, title, type, claim path) |
| `Esc` | close the settings modal, else close the filters menu, else clear the search, else clear the selection (during search, clear the query) |
| ``⌃\` `` | open the drawer on the terminal and focus it; press again to close it |
| `j` / `↓` | select the next node in store order (wraps) |
| `k` / `↑` | select the previous node in store order (wraps) |
| `Enter` | centre the selection; while searching, cycle to the next match (`Shift-Enter` goes back) |
| `f` | fit the graph to the centre pane at any time |
| `r` | manually reload the store (a refused load shows the error in the drawer) |
| `v` | run `deccy validate` |
| `⌘,` | open or close the settings dialog |
| `⌘s` (editor open) | save the open file back to disk |
| `Esc` (editor open) | close the editor; on a dirty buffer, the first press warns and the second discards |
| `⌘c` | copy the selected node's full id and show a 2s toast |
| `⌘v` (terminal focused) | paste clipboard text into the shell |
| `⌘←` / `⌘→` (terminal focused) | start / end of the shell line (Ctrl-A / Ctrl-E) |
| `⌥←` / `⌥→` (terminal focused) | word back / forward (ESC b / f) |
| `⌘⌫` / `⌥⌫` (terminal focused) | kill the line (Ctrl-U) / delete the word (Ctrl-W) |
| `⌘q` | quit (also while the terminal is focused) |
| wheel | zoom at the cursor |
| `Shift`-wheel | pan |
| drag in the graph | pan when over empty space |
| drag a card | move the card; edges follow |

`⌘` is the macOS Command key. On other platforms gpui reports the platform modifier as `Ctrl`, so
the same bindings use Ctrl (Ctrl-←/→/⌫ do word editing in the terminal there, and Ctrl-V pastes).

Ranks flow top to bottom; a manual drag keeps the card wherever you drop it and re-routes its
edges. Scroll away from you (up) zooms in; scroll toward you (down) zooms out. `Shift`-wheel still
pans both axes, and a horizontal-only scroll pans as well. `reset layout` in the toolbar
restores the automatic layout and refits the graph.

Clicking a card only selects it; copy the full id with `⌘c` or the `copy id` button. The labelled
drawer toggle at the left of the feedback bar opens or closes the drawer at any time,
including before the first action. With the terminal focused, plain keys, arrows, `Ctrl` keys and
`Alt` keys go to the shell, `⌘v` pastes, and `Esc` releases the keys back to the viewer; `⌘c` and
`⌘q` stay global.

## Actions

All five buttons run the `deccy` CLI as a subprocess with the store root as its working
directory. The exact argv is:

The Rationale tab's `edit` button opens that record's rationale in the built-in editor; no
external editor subprocess is launched.

| button | where it lives | argv |
| --- | --- | --- |
| `validate` | `Details` tab → Actions (also `v`) | `validate` |
| `validate --merge` | `Details` tab → Actions | `validate --merge` |
| `repin` (a stale connector) | `Details` tab → Actions when that connector is selected | `link <id> --repin` |
| `refresh claims` (a drifting node) | `Details` tab → Actions when that node is selected | `claim <id> --refresh` |
| `repin all (n)` | Details with no selection, when n connectors are stale | `link <id> --repin` once per stale connector, sequentially |

There is a single action slot: clicks while a command is running are ignored, the buttons are
disabled, and the feedback bar shows `running <label>`. This keeps two writers away from one store.
After the last command finishes the graph reloads automatically.

The drawer starts hidden; the feedback-bar toggle can open it at any time. Its `Outputs` tab is a
scrollable monospace action log (240px tall by default, resizable via the top-edge handle), and it
shows `no actions yet` when there are no entries. Each entry shows the exact
`$ argv`, the exit code and stdout/stderr as captured (trailing blank lines trimmed); the header is
red on a non-zero exit. `validate --merge` and `link --repin` output lands here, as do CLI
refusals. Without a discovered binary the buttons are disabled and an inline hint next to the
actions row reads `deccy binary not found; set DECCY_BIN`.

The drawer's `Terminal` tab spawns a real shell in a pseudo-terminal the first time the tab is
shown: the program comes from `$SHELL` (fallback `/bin/zsh` on macOS, `/bin/sh` on other Unix, and
`%COMSPEC%`/`cmd.exe` on Windows), its working directory is the store
root, and `TERM=xterm-256color` plus `COLORTERM=truecolor` are set. `portable-pty 0.9` owns the
PTY and child process; `vt100 0.15` parses the output stream into a screen, so ANSI colours (16,
256 and true-colour), bold/inverse, alternate-screen programs and a steady block cursor render
in gpui text runs; the cursor stays solid and visible whenever the child has not hidden it. Output is
polled about every 30ms, the PTY is resized with the drawer, and an exited shell is marked
`[process exited]`. Opening the drawer focuses the terminal when its tab is active; focus the
pane to type, or press ``⌃\` `` from anywhere to toggle the drawer on the terminal. `Esc` releases the keys, `⌘v` pastes clipboard text,
and `⌘q` still quits. Wheel-up scrolls back through the captured 1000-line scrollback and
wheel-down returns toward the live screen, with fractional wheel steps accumulated so trackpads
feel smooth. While scrolled back, the tab row shows a `↓ bottom (n)` button that resets to the
live screen; typing or pasting also returns to the bottom. Mouse text selection is not
implemented yet.

## Editor

Clicking a claim row in the Details tab opens that claim file in the built-in editor; `edit` in
the Rationale tab opens the record's rationale pointer in that same built-in editor when it has
one. The `edit` button is right-aligned in the tab. The graph pane is replaced by gpui-kit's code
editor, so selection, mouse placement, clipboard, undo/redo, IME/dead keys and the standard editing
keys come from the toolkit on every platform — there is no AppKit view and no `$VISUAL`/`$EDITOR`
launch. A left gutter shows 1-based logical line numbers (wrapped continuations stay unnumbered)
and grows with the digit count, and the buffer is highlighted with tree-sitter for markdown
(`.md`/`.mdx`, so claims and rationale) and JSON (`.deccy/settings.json`); anything else is plain
monospace. The header shows the path, a `saved`/`dirty` marker and `save` / `close` buttons.

`⌘s` (or `save`) writes the buffer straight back to the file and shows `saved <path>`; a failed
write keeps the buffer dirty and shows the error. `⌥z` toggles soft wrap and reports `wrap on` /
`wrap off`; there is no wrap button in the editor header, so this stays a keyboard-only shortcut.
`Esc` (or `close`) leaves immediately when the buffer is clean; when dirty, the first
`Esc` shows `unsaved — esc again to discard` and the second discards. `⌘q` asks the same question
(`unsaved — ⌘q again to quit`) when the buffer is dirty. `⌘s`, `⌥z` and `Esc` belong to the editor
only while it has the keys: the terminal drawer and the search field keep theirs.

The editor writes only the file you opened: editing a claim file can break its digest, and the
watcher will then surface the resulting findings — the `deccy` CLI is still the tool that repairs
record structure. Closing the editor returns focus to the viewer; closing the terminal drawer
returns it to the editor when one is open.

## Components

The chrome is gpui-component 0.11 (through `gpui-kit`): the search field is its `Input`, the
toolbar and editor actions are `Button`s, the filters menu is a `Popover` with `Checkbox` rows,
`settings` opens a `Dialog` with a `Switch`, the drawer and rail tabs are `TabBar`s, badges are
`Tag`s, the graph/rail and drawer splitters are the library's resizable panels (clamps in
`size_range`, collapse via `visible`), and the details, rationale-source and outputs panes scroll
with its themed scrollbars. `theme.rs::install` forces the library's dark theme at startup and
maps this crate's palette (`theme.rs`) onto it (surfaces, borders, accent/selection/caret, tabs,
lists, buttons, scrollbars and the editor's gutter/active-line colours), so the components and the
hand-drawn graph agree. The graph
canvas, cards and terminal grid stay hand-drawn: they are the domain rendering, not chrome.

Buttons carry tooltips naming their action and, where there is one, their shortcut. Hovering a
graph card opens a popover with its kind/type, full title, digest, findings and badges — the
details the clipped card cannot show.

## Settings

The store's `.deccy/settings.json` holds two things:

```json
{
  "hideEvaluation": false,
  "nodeColors": {
    "text": "#3b5bdb",
    "non-contradiction": "#2f9e44"
  }
}
```

`hideEvaluation` is the settings menu's hide-connectors switch: connectors leave the graph and
their premise/conclusion links are condensed. `nodeColors` is keyed by the record `type` field
(the word after the kind in the Details header); the graph card for that type is filled with the
colour and its title, meta and badges switch to black or white, whichever contrasts more.

On every load the viewer adds a palette entry for each type present in the graph without touching
existing entries or unknown keys, and rewrites the file only when it added something. Colours are
validated per entry: `#rrggbb` or `rrggbb`, anything else is ignored and the card keeps its normal
styling. The settings menu's `open settings.json` button creates the file when missing and opens
it in the built-in editor; saving it reloads the store from the watcher, so edits apply at once.

## Watching

`notify 9` watches `.deccy/nodes` (required) and `.deccy/rationale` (best effort, so prose edits
reload too) recursively; a failure to watch rationale alone does not stop the viewer. Only
create/modify/remove events under those two directories trigger a reload; `.deccy/format` writes
are ignored. The gpui loop polls on a 150ms tick, waits a second 150ms tick to let a save's burst
settle, then drains the channel and reloads once in the background. The previous model stays on
screen during the load; selection and viewport survive when the node still exists. Manual card
overrides survive watcher reloads only for ids still present in the store: a node keeps its
position while the node remains, and a missing-node ghost can inherit an existing override only
while its id is still referenced. Overrides for vanished ids are dropped; `reset layout` discards
them all. Auto-fit runs once on the first successful load and
again after `reset layout`; `f` fits at any time, while a manual `r` reload keeps the viewport and
does not refit. On refusal (for example, the store is renamed away) the old model
is kept and the error is reported in the feedback bar and drawer; pressing `r` after restoring the
store recovers.

## Limits

- Structural authoring (`new`, `describe`, `rationale`, `claim`, `link`) stays in the CLI; the
  embedded editor only saves the raw file you opened, so a hand-edited claim can break its digest
  until `deccy` repairs it. The rationale is edited in the built-in editor via `edit`
  (right-aligned in the Rationale tab); there is no `$EDITOR`/`$VISUAL` launch anywhere.
- Markdown rationale renders as formatted prose; non-markdown rationale stays wrapped monospace
  text so its exact whitespace and characters are preserved.
- The component library is used for chrome only; the graph canvas, node cards and the terminal
  grid are painted by this crate. `Esc` inside the focused search input closes the search through
  the shared `CloseEditor` action, so it never reaches the input's own escape handling.
- No VCS log/diff/merge UI; `validate --merge` output is the merge story.
- The editor is gpui-kit's code editor on every platform, so the macOS/`$EDITOR` split is gone;
  only markdown and JSON grammars are compiled in (`tree-sitter-markdown`), so other file types
  open as plain text. `Esc` always means "close the editor" here, so it does not dismiss an editor
  popup first. Windows and Linux are not exercised: the shell and shortcut selection compile, but
  only macOS is tested.
- Single window; no persistence of window size or viewport.
- Manual card positions are memory-only and lost on restart; the store is never changed by them.
- The app writes the store only through the editor's explicit `save` (⌘s or the button); it never
  rewrites records on its own, and all structural edits still go through the `deccy` CLI.
- gpui comes from `gpui-kit 0.11` (lib name `gpui`, upstream pin `gpui-pre =0.3.14`); the embedded
  terminal additionally depends on `portable-pty 0.9` and `vt100 0.15`. Terminal mouse text
  selection is not implemented yet.

## Acceptance

The happy-path store `deccy-new` (in `/Users/galen/projects/verrific/deccy-new`) has 7 nodes,
5 decisions, 2 connectors and 6 pins/edges with no findings. Build a store with both work-item
classes at once (stale and drift, `/tmp/vis-demo`); this script is meant to be pasted as-is in any
directory:

```sh
DECCY=/Users/galen/projects/verrific/deccy-cli-exp/target/debug/deccy
rm -rf /tmp/vis-demo && mkdir -p /tmp/vis-demo && cd /tmp/vis-demo
$DECCY init                         # deccy init: create the store
printf 'alpha\n' > alpha.md; printf 'beta\n' > beta.md
A=$(printf 'Alpha reason.\n' | $DECCY new --kind decision --type text --title "Alpha" --claim alpha.md --rationale -)
B=$(printf 'Beta reason.\n'  | $DECCY new --kind decision --type text --title "Beta"  --claim beta.md  --rationale -)
C=$(printf 'Why A implies B.\n' | $DECCY new --kind connector --type non-contradiction \
     --title "A implies B" --tail $A --head $B --rationale -)
printf 'edited\n' >> alpha.md       # deccy drift on A: claim digest no longer matches
$DECCY describe $B --title "Beta, renamed"   # deccy describe: stale pin on the connector C
$DECCY status                       # expect stale 1 and drift 1
$DECCY validate                     # expect valid 0 problems
```

Manual pass, once:

1. `cargo run -- ../deccy-new` — 7 cards, 6 arrows; tail arrows leave premises and point into
   connectors, head arrows leave connectors and point into conclusions.
2. Click `E-decision-details`: the Details row shows its full 32-char id with `copy id`; the
   Rationale tab shows the rationale; a decision's Details pane has no Head/Tail sections.
3. `cargo run -- /tmp/vis-demo` — stale badge on C, drift badge on A, 2 findings. Rationale for A
   and C renders; the `alpha.md` claim row shows drift and clicking it opens the built-in editor.
4. Select C → `repin` — drawer shows `id <C>` and exit 0; stale badges clear and `deccy status`
   agrees in the terminal.
5. Select A → `refresh claims` — drift clears; `deccy status` agrees.
6. `validate` — drawer reports `valid 0 problems`; `validate --merge` prints either nothing or
   the real merge report, with its exit code.
7. With the app open, run `deccy describe <B> --title "Beta the second"` in another terminal:
   the card title updates within about 300ms, with no manual reload; selection and zoom survive.
8. Rename `.deccy` away and press `r` — refusal in the feedback bar and the pane's `deccy init`
   hint, no panic; restore the directory and press `r` again to recover.
9. Type `/beta` to dim everything else; `Esc` restores; pan or zoom, then `f` refits.

## Testing

`cargo test` runs the full headless suite: model loading and findings, layout invariants, graph-pane
viewport/culling, panels/search, action argv and binary discovery, pure keymap and watch
coalescing, the README checks in `src/main.rs`, a real `notify` integration test that writes a
node file and ignores `.deccy/format`, and a fixture test that loads `../deccy-new` (7 cards,
6 arrows). No `TestAppContext` or GPU window is needed; rendering is exercised through pure
geometry and state tests.
