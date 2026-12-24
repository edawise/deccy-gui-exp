# deccy-gui

`deccy-gui` is a native desktop viewer and workspace for a `deccy` store, built in Rust on the Rune UI framework. Point it at any directory containing `.deccy/` to explore the decision graph, inspect claims and rationale prose, edit claimed files or rationale in a built-in code editor, run maintenance commands through the `deccy` CLI or an embedded terminal shell, and hand a multi-node selection plus a note to an optional CLI agent.

The graph fills the window. There is no node list beside it: history, Compare and conflict mode share one non-modal **left overlay slot** that floats over the canvas without shifting or refitting the graph. The **history overlay** (toolbar `history`, or `h`) paints the shared **VCS history graph** — lanes, gutters, revision rows and working-tree row — with branch selection at **branch heads**. Each selected branch has one replay **slider/handle** focus along its track from a **base marker**, and right-clicking a revision row overrides the base for the primary branch (`reset base` clears it). Clicking any revision row selects/promotes that row's branch and focuses that change (rows without a branch label on the current working-copy line show `HEAD`). The active **accumulated** diff is the union of every **selected branch**'s range (the primary/last selected branch chooses the displayed snapshot), and its added, removed and changed **cards** are visible in the normal graph view, outside Compare, along with accumulated edge marks. `[`/`]` step the primary replay focus.

**Compare** (`d` or toolbar `diff`) remains an explicit two-side A/B tool in the same overlay slot, reusing the shared VCS graph component, with From/To sides, swap, refresh, changelist, centre-pane text diffs and its own revision-basis rules; it never moves the history overlay's replay selection. A historical focus withholds mutating actions and offers a **return to working tree** action in the history overlay header (there is no read-only badge in the chrome). The right **inspector** shows `Details` and `Rationale` for the selected node. The bottom **drawer** holds `Terminal`, `Outputs` and `Agent`; the built-in **editor** edits claims, rationale and settings. The toolbar starts with the store folder name (inset from the macOS traffic lights / window controls). Canonical controls live in the **toolbar** (`search`, `history`, `diff`, `actions ▾`, `filters ▾`, `⚙`, `↻`, and conditional `reset`), while the optional CLI agent command is configured in `.deccy/settings.json`.

The store load also detects unresolved git or jj **conflicts** in the working copy — node records conflicted instead of broken, grouped with the rationales, claims and other paths they touch. Conflict mode (toolbar `conflicts N`, shown only when `N > 0` or conflict mode is open, or `c`) lists them in the shared overlay slot and opens each one in a centre workspace with native sides, whole-side resolution, per-region merges for safely parsed text conflicts, and a `mark resolved` step for manual edits. Compare and conflict mode are mutually exclusive and take turns in the same overlay slot; closing either restores the history overlay.

`deccy-gui` is read-mostly by design: structural changes to the graph (`validate`, `repin`, `refresh claims`) are executed via the `deccy` CLI binary, while the built-in editor writes only the individual file you explicitly save. The one exception to read-mostly is explicit conflict resolution: `take side`, per-region apply and `mark resolved` in conflict mode write the working file you chose and stage it with git or snapshot it with jj — still never authoring a record and never repinning or refreshing claims for you.

## Window Overview

```text
┌──────────────────────────────────────────────────────────────────────────────────────┐
│ store-name  [ search… ] [conflicts N] [history] [diff] [actions ▾] [filters ▾] [⚙] [↻] │ 44px
├──────────────────────────────────────────────────────────┬───────────────────────────┤
│ ┌────────────────────────┐                               │ [Details] [Rationale]     │
│ │ History             ✕ │   full-width graph canvas      │ stale 1 · drift 1         │
│ │ [reset base]           │   (cards stay in place when    │                           │
│ │ ▎ ╭─●──╮ branch heads  │    the overlay opens/closes)   │ title                     │
│ │ ● ├─●──┤   replay       │                                │ decision · text           │
│ │ │ ╰─●──╯   handles      │    ┌───────────┐               │ id  …           [copy]    │
│ │ ●        base markers  │    │ ● lmlpxu… │               │ Claims 1                  │
│ │ working tree           │    └─────┬─────┘               │   src/a.rs                │
│ └────────────────────────┘          │                     │ Head / Tail (connectors)  │
│                                     ▽                     │                           │
├──────────────────────────────────────────────────────────┴───────────────────────────┤
│ [Terminal] [Outputs] [Agent]                                                       ▴ │
│ drawer body (when open, floating over the graph): terminal, CLI output, agent log    │
├──────────────────────────────────────────────────────────────────────────────────────┤
│ running action · notice                                                              │ 26px
└──────────────────────────────────────────────────────────────────────────────────────┘
```

- The left overlay is one slot: it shows the history overlay, Compare, or the conflict list — never more than one, and never a layout column.
- The right inspector is always mounted (empty state `no node selected`); drag its divider to resize it.
- The drawer header is always visible above the status bar with the `Terminal`, `Outputs` and `Agent` tabs and the single `▴`/`▾` arrow at its right end. When open, the drawer panel floats over the lower graph without resizing it; its resize grip appears only while open.

## Quick Start

```sh
# Open the store in the current working directory
deccy-gui

# Open a specific store directory
deccy-gui /path/to/store

# Specify a custom deccy CLI binary for actions
deccy-gui /path/to/store --deccy-bin /path/to/deccy
```

When building and running from source with Cargo:

```sh
cargo run -- /path/to/store
```

## Documentation

- **[Getting Started](docs/getting-started.md)** — Prerequisites, building from source, CLI binary discovery, command-line arguments, and opening a store.
- **[Interface & Graph Navigation](docs/interface-and-graph.md)** — Window regions, the shared overlay slot, full-width graph, the quiet colour key, card/edge styling, expanding/collapsing decisions, panning/zooming, moving cards, search, and spotlight filters.
- **[History Overlay](docs/history-view.md)** — The toggleable history overlay, shared VCS graph, branch heads, replay handles and base markers, accumulated diff cards in normal view, read-only scope and return to working tree, and the removed legacy controls.
- **[Compare (Diff View)](docs/diff-view.md)** — The explicit A/B Compare tool in the shared overlay slot: shared VCS graph, From/To sides, swap/refresh/close, changelist, centre text diffs and caps, revision basis, failures.
- **[Conflicts](docs/conflicts.md)** — Unresolved git/jj conflicts grouped by store role, the conflict overlay list and centre workspace, whole-side and per-region resolution, `mark resolved` after manual edits, outcome notices, and safety limits.
- **[Inspector & CLI Actions](docs/inspector-and-actions.md)** — The right inspector rail, `Details` and `Rationale` tabs, plain-text warning status strip, context menus, and the `actions ▾` menu for `deccy` CLI actions and expand/collapse.
- **[Configuration & Live Reloading](docs/configuration.md)** — Settings modal toggles, `.deccy/settings.json` schema, the `agent` command, live store watching, and reload recovery.
- **[Built-in Editor & Terminal Drawer](docs/editor-and-terminal.md)** — Editing claim, rationale and settings files in place, and using the bottom drawer's `Terminal`, `Outputs` and `Agent` tabs.
- **[Agent Composer & Agent Drawer Tab](docs/agent.md)** — Multi-node selection, opening the composer, running/cancelling a configured CLI agent, streaming output and quit guarding.
- **[Keyboard & Mouse Reference](docs/shortcuts.md)** — Complete shortcut tables for the graph, history overlay, search bar, editor, diff viewer, conflicts and terminal across macOS, Linux and Windows.
