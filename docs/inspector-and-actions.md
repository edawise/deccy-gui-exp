# Inspector & CLI Actions

The right-hand inspector rail (`380px` wide by default, resizable between `180px` and `620px`) is always present. With no selection it shows `no node selected`; with a node selected it holds the full-width `Details` and `Rationale` tabs and the plain-text status strip. Compare and conflict toggles live on the **toolbar** (the `diff` toggle and the conditional `conflicts N` indicator); the `actions ▾` menu is reserved for `deccy` CLI maintenance actions plus `expand all` / `collapse all`.

## Tab Bar & Warning Status Strip

At the top of the right rail are two tabs spanning the rail's full width:

- **`Details`** — Node title, kind/type, one full ID with copy, digest, claims, connector pins and concise findings.
- **`Rationale`** — Wrapped monospace rationale text and an `edit` control (working tree; on a revision basis or marked history node the control opens the rationale content diff in the centre viewer).

Immediately below the tab bar and above the `Details` title is the **status strip**: the selected node's warnings as plain coloured text joined by `·`, with no pill styling. It is not repeated above the `Rationale` tab (whose body already states missing/unset rationale). The strip can include the active mark as plain text and the node's deccy warnings:

| Plain status text | Color | Meaning |
| --- | --- | --- |
| `+ added`, `~ changed`, `− removed` | Green (`#34d399`), amber (`#fbbf24`), red (`#fb7185`) | In an active Compare result or accumulated history view, names the selected node's mark before its deccy warnings. |
| `stale <n>` | Amber warning | Connector has `n` pins whose target digest no longer matches the pinned `at` digest. |
| `drift <n>` | Amber warning | Node has `n` claimed files whose on-disk contents differ from the recorded claim digest. |
| `unpinned <n>` | Amber warning | Connector has `n` pins with no recorded `at` digest. |
| `dangling <n>` | Red danger | Connector has `n` pins pointing to a target ID that does not exist in `.deccy/nodes`. |
| `orphan` | Amber warning | Node is not connected to the graph. |
| `missing <n>` | Red danger | Node has `n` claimed files that cannot be read from disk. |
| `missing rationale` | Red danger | Node's record points to a rationale file under `.deccy/` that is missing or unreadable. |
| `no rationale` | Muted grey | Node has no rationale pointer set. |

If none of these apply the strip is not shown.

---

## `Details` Tab

### With No Node Selected

The inspector shows `no node selected`. Store-wide actions remain available from the toolbar `actions ▾` menu (`validate`, `validate --merge`, and `repin all (n)` when connectors are stale).

### With a Node Selected

Selecting a card populates the `Details` tab from top to bottom:

1. **Title**: The node's full title, large (`(untitled)` when empty).
2. **Status Strip**: The plain-text warnings described above, when present.
3. **Kind/Type**: `<kind> · <type>` (for example `decision · text`); no separate short-ID row.
4. **ID & Copy Button**: The full 32-character node ID shown once in monospace alongside a `copy` button (shortcut: `⌘c` on macOS, `Ctrl+C` on Linux/Windows). Copying places the full ID on the clipboard and shows `copied <short>` in the status bar for 2 seconds.
5. **Digest**: The node's 64-character digest, truncated visually (not selectable).
6. **`Claims <n>`**: Lists each file path claimed by the node:
   - Left-click a claim path to open the file in the built-in code editor on a plain working tree; in Compare, on a historical/revision basis, or for a node with accumulated provenance, it opens the claim's content diff in the centre viewer instead.
   - Right-click a claim path to open its context menu with `open in editor` and `copy claim path`.
   - If a claimed file has changed on disk or cannot be read, plain `drift` or `missing` text appears beside its path.
7. **`Head <n>` and `Tail <n>` (Connectors Only)**: When a connector is selected, these sections list the abbreviated ID of every pinned target node alongside plain `stale`, `unpinned` or `dangling` status text. Decision nodes omit the `Head` and `Tail` sections.
8. **Inline Findings**: Findings already summarized by the status strip or claim/pin rows (no rationale, missing rationale, orphan, missing claims) are omitted; remaining findings are deduplicated, drop the selected node's own full ID, abbreviate other node IDs, wrap inside the rail, and render as plain mono text (amber for work items, red for problems).

The `type` in `<kind> · <type>` is the type string that `nodeColors` entries in `.deccy/settings.json` are keyed by (see [Configuration & Live Reloading](configuration.md#customizing-node-colors-nodecolors)).

### With a Revision Basis

When the displayed basis is a revision (Compare's `to` side is a revision, or the primary history focus is a revision), the `actions ▾` menu withholds its action rows and shows no description note. The node's title, ID, claims, pins, findings and kind/type still appear in `Details`. On a revision basis, left-clicking a claim row or the `Rationale` tab's `edit` control opens the capped content diff in the centre viewer; the claim row's `open in editor` item, the card menu's `open claims in editor` / `open rationale in editor`, and an already-open editor still open or edit the working-tree file the path resolves to (or show a `could not read …` notice if the revision renamed it away). Leaving the revision basis restores the working-tree model and its actions. The card context menu's `ask agent (N)…` item is absent on a revision basis; it is available on a working-tree basis, including a working-tree comparison.

---

## `Rationale` Tab

With a working-tree basis, the `Rationale` tab displays the rationale file referenced by the selected node's rationale pointer (resolved relative to `.deccy/`):

- **`edit` Button**: When the selected node has a rationale pointer, a right-aligned `edit` button appears near the top of the tab. On a plain working tree it opens the rationale file in the built-in code editor; in Compare, on a revision/revision-looking historical focus, or for a node with accumulated provenance it opens the rationale content diff in the centre viewer instead.
- **Plain Monospace Rendering**: The rationale is rendered as wrapped, selectable monospace text preserving exact characters and whitespace. It is not parsed as Markdown and there are no clickable links.
- **Missing or Unset Rationale**: Displays `no rationale` in muted text when the node has no rationale pointer, shows the filesystem read error in red if the referenced file is missing on a working-tree basis, or shows the comparison's snapshot rationale on a revision basis (or for a removed card, the `from` side).

---

## Shared Overlay Tools

### Compare

Compare is the explicit A/B tool; it lives in the shared left overlay slot over the graph and never writes a record or adds action buttons. Its history graph picks either side (working tree or a revision); its changelist impact rows, node sections and centre-pane text diffs are described in [Compare (Diff View)](diff-view.md).

### Conflict Mode

Conflict mode reuses the same shared left overlay slot (mutually exclusive with Compare) for the conflict list, with the selected conflict in the centre workspace; see [Conflicts](conflicts.md). It is the one exception to the read-only model: its explicit `take side`, per-region apply and `mark resolved` controls write the chosen working file and stage it with git or snapshot it with jj — but never author a record and never repin or refresh claims, which stay in the `actions ▾` menu.

---

## Context Menus

Right-clicking elements in the graph or inspector opens quick-action context menus.

### Graph Card Context Menu (Right-Click a Card)

| Menu Item | Action |
| --- | --- |
| `ask agent (N)…` | Open the agent composer for the current selection. `N` is `selection.len().max(1)` (the full selection count when at least one node is selected, or `1` when nothing is selected), regardless of whether the right-clicked card is selected; activating it does not change the selection. Shown on a working-tree basis and absent on a revision basis; it stays clickable without a configured agent so the composer can explain what is missing. |
| `copy id` | Copy the card's full 32-character node ID to the clipboard. |
| `open claims in editor` | Open the node's first claimed file in the built-in code editor (disabled when the node has no claims). |
| `open rationale in editor` | Open the node's rationale file in the built-in code editor (disabled when the node has no rationale pointer). |
| `centre on card` | Pan the graph viewport so this card is centered in the pane. |
| `expand` / `collapse` | One toggle row whose label matches the action available for the right-clicked card's current state (the same toggle as the larger `+` / `-` chip at the right side of the card's top row). Acts on the right-clicked card, never the selection; disabled when not applicable, and disabled while Compare is open. |
| `validate store` | Run `deccy validate` on the store (present for real nodes, disabled on a revision basis). |

### Claim Row Context Menu (Right-Click a Claim Path in `Details`)

| Menu Item | Action |
| --- | --- |
| `open in editor` | Open the claimed file in the built-in code editor. |
| `copy claim path` | Copy the resolved filesystem path of the claimed file to the clipboard. |

---

## Running CLI Actions

All structural maintenance commands are executed by spawning the discovered `deccy` CLI binary as a subprocess with the store root as its working directory. Actions live in the toolbar's `actions ▾` menu; Compare and conflict mode are toolbar toggles and do not appear here. Actions require a working-tree basis: on a revision basis the action rows are withheld (no description note), as described under [With a Revision Basis](#with-a-revision-basis). The `actions ▾` menu ends with `expand all` and `collapse all` (disabled while Compare is open), with no divider rule above them.

The `actions ▾` menu does not offer `ask agent`; the agent composer opens from the first item of the graph card right-click context menu (see [Agent Composer & Agent Drawer Tab](agent.md)). That item is offered on a working-tree basis only and stays clickable even without a configured agent so the composer can show the configuration error. While an agent is running, only the `deccy` CLI action rows are disabled (and UI-triggered `deccy` actions refused); the card menu's `ask agent (N)…` item stays clickable and the composer explains the running-agent blocker.

| Button Label | When Shown in the `actions ▾` Menu | Keyboard Shortcut | Exact `deccy` CLI Arguments |
| --- | --- | --- | --- |
| `validate` | Always on a working-tree basis | `v` (in graph view) | `deccy validate` |
| `validate --merge` | Always on a working-tree basis | — | `deccy validate --merge` |
| `repin` | Selected node is a connector with `stale > 0` | — | `deccy link <id> --repin` |
| `refresh claims` | Selected node (decision or connector) has `drift > 0` | — | `deccy claim <id> --refresh` |
| `repin all (n)` | **No node is selected**, and `n > 0` connectors in the store have `stale > 0` | — | Runs `deccy link <id> --repin` sequentially for each stale connector in sorted ID order |

If no `deccy` binary was discovered at startup, the menu still opens and pressing an action reports `no deccy binary found; pass --deccy-bin or set $DECCY_BIN` in the status bar instead of running anything.

### Execution Model & Output Logging

- **Single Action Slot**: Only one CLI action (or `repin all` batch) can run at a time, preventing concurrent writes to `.deccy/`. Starting an agent run also blocks UI-triggered CLI actions until the agent exits; only the CLI action rows are disabled while an agent runs, while the card context menu's `ask agent (N)…` item stays clickable and explains the blocker in the composer. While an action is running, action rows are disabled and the status bar displays `running <label>…`.
- **Automatic Reload**: As soon as the CLI command (or the final command in `repin all`) finishes, `deccy-gui` reloads the store in the background and updates cards, edges and warnings.
- **Inspecting Command Output**: Every command run is recorded in the drawer's **`Outputs`** tab with its label/exit header (`<label> · exit <code>` or `<label> · signal`), exact `$ <argv>` line, and captured `stdout` / `stderr`. See [Built-in Editor & Terminal Drawer](editor-and-terminal.md#outputs-tab) for details.
