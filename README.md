# deccy-gui

`deccy-gui` is a native desktop viewer and workspace for a `deccy` store. Point it at any directory containing `.deccy/` to explore the decision graph, inspect claims and rationale prose, edit claimed files or rationale in a built-in code editor, run maintenance commands through the `deccy` CLI or an embedded terminal shell, and hand a multi-node selection plus a note to an optional CLI agent (platform-drag draws an additive marquee selection on the working tree, and right-clicking a card on the working tree with diff mode off opens the context menu whose first item is `ask agent`). In read-only diff mode, either side may be the working tree or a revision; the canvas shows the same visible graph as the working graph under the current expansion state, plus diff marks/overlay on the visible nodes (a removed card that is not reachable under that expansion is not shown — expand roots before entering diff to inspect hidden parts), with marks for added, removed and changed nodes; a left pane lists impact and the changed nodes, and line-level prose and claim diffs open in the centre pane.

The graph is expandable and view-only: it opens collapsed to the top-level decisions, and the larger high-contrast `+`/`-` chip at the right side of an expandable decision card reveals its directly connected decisions (recursively) with `+` and collapses them again with `-` — see [Interface & Graph Navigation](docs/interface-and-graph.md#expanding--collapsing-decisions). Its arrangement is computed once and cached: expanding/collapsing, `expand all` / `collapse all`, search reveal/clear, and diff enter/leave only show or hide cards, lanes, and edges from that fixed arrangement, so cards that stay visible do not move. The arrangement is recalculated only when an arrangement input changes — a model reload/structure change, the `hide connectors` or grouping/`lanes` ↔ `clusters` toggles, a manual card drag, or `reset` layout — while fit (`f`) still fits the currently visible cards.

`deccy-gui` is read-mostly by design: structural changes to the graph (`validate`, `repin`, `refresh claims`) are executed via the `deccy` CLI binary, while the built-in editor writes only the individual file you explicitly save.

## Window Overview

```text
┌──────────────────────────────────────────────────────────────────────────────────────┐
│ store        [ search…  ]  [actions ▾] [filters ▾] [⚙] [↻] [reset]                       │ 44px
├────────────────────────────────────────────────────────┬─────────────────────────────┤
│                                                        │ [Details]    [Rationale]    │
│                    ┌───────────┐                       │ stale 1 · drift 1           │
│                    │ ● lmlpxu… │                       │                             │
│                    │ objective │                       │ E-decision-details          │
│                    └─────┬─────┘                       │ decision · text             │
│                          │                             │ yrokxxsm…          [copy]   │
│                    ┌─────▽─────┐                       │                             │
│                    │ ◇ yrokxx… │                       │ Claims 0                    │
│                    │ E-decisi… │                       │ Head 2 / Tail 1             │
│                    └──┬─────┬──┘                       │ connector · non-con         │
│            ┌──────────▽┐   ┌▽───────────┐              │                             │
│            │ ● lztszp… │   │ ● prlmzx…  │              │ Claims 0                    │
│            │ decisions │   │ everything │              │ Head 2 / Tail 1             │
│            └───────────┘   └────────────┘              │ connector · non-con         │
├────────────────────────────────────────────────────────┴─────────────────────────────┤
│ [Terminal] [Outputs] [Agent]                                          [↓ bottom (n)]│ 240px
│ $ deccy status                                                                       │
├──────────────────────────────────────────────────────────────────────────────────────┤
│ ▾ close drawer                                                       copied yrokxxsm │ 26px
└──────────────────────────────────────────────────────────────────────────────────────┘
```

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
- **[Interface & Graph Navigation](docs/interface-and-graph.md)** — Window layout, resizable panes, card and edge styling, expanding/collapsing decisions, panning, zooming, moving cards, search, and spotlight filters.
- **[Inspector & CLI Actions](docs/inspector-and-actions.md)** — Using the `Details` and `Rationale` tabs, warning badges, context menus, and running `deccy` maintenance actions.
- **[Diff View](docs/diff-view.md)** — Entering diff mode, choosing sides and revisions in the left pane's history graph, the changelist's impact and node sections, centre-pane text diffs and caps, the graph overlay, and refusals.
- **[Built-in Editor & Terminal Drawer](docs/editor-and-terminal.md)** — Editing claim, rationale, and settings files in place, and using the bottom drawer's live PTY `Terminal`, `Outputs` log and `Agent` tab.
- **[Agent Composer & Agent Drawer Tab](docs/agent.md)** — Multi-node selection, opening the composer, running/cancelling a configured CLI agent, streaming output and quit guarding.
- **[Configuration & Live Reloading](docs/configuration.md)** — Configuring `.deccy/settings.json` in the Settings modal or JSON (`hideEvaluation`, grouping, per-type `nodeColors`, and the optional `agent` command), automatic file watching, and reload recovery.
- **[Keyboard & Mouse Reference](docs/shortcuts.md)** — Complete shortcut tables for the graph, search bar, code editor, and terminal across macOS, Linux, and Windows.
