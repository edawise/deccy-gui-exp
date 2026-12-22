# Inspector & CLI Actions

The right-hand inspector rail (`380px` wide by default) is shown **only while a node is selected** — with nothing selected the graph takes the full width. It lets you examine the selected node's metadata, claims, pins, warnings, and rationale. Store maintenance actions and the diff and conflict toggles live in the top bar's **`actions`** dropdown instead of the rail.

## Tab Bar & Warning Status Strip

At the top of the right rail are two tabs spanning the rail's full width:

- **`Details`** — Node ID, claimed files, connector pins, and kind/type metadata.
- **`Rationale`** — Rendered rationale and an `edit` button for opening the rationale file in the built-in editor (working-tree canvas only).

(There is no `Diff` tab here: entering diff mode replaces the left side with the diff left pane — see [Diff View](diff-view.md) — and the toggle itself is in the top bar's `actions` dropdown.)

Immediately below the tab bar — and visible on **both** tabs — is the **status strip**: the selected node's warnings as plain coloured text joined by `·`, with no pill badges:

| Badge | Color | Meaning |
| --- | --- | --- |
| `+ added`, `~ changed`, `− removed` | Green (`#34d399`), blue (`#38bdf8`), red (`#fb7185`) | With a live diff, the selected node's diff chip leads the strip, before its deccy warning badges. |
| `stale <n>` | Amber warning | Connector has `n` pins whose target digest no longer matches the pinned `at` digest. |
| `drift <n>` | Amber warning | Node has `n` claimed files whose on-disk contents differ from the recorded claim digest. |
| `unpinned <n>` | Amber warning | Connector has `n` pins with no recorded `at` digest. |
| `dangling <n>` | Red danger | Connector has `n` pins pointing to a target ID that does not exist in `.deccy/nodes`. |
| `missing <n>` | Red danger | Node has `n` claimed files that cannot be read from disk. |
| `missing rationale` | Red danger | Node's record points to a rationale file under `.deccy/` that is missing or unreadable. |
| `no rationale` | Muted grey | Node has no rationale pointer set. |

---

## `Details` Tab

### With No Node Selected

The right rail is not shown at all. Store-wide actions (`validate`, `validate --merge`, and
`repin all (n)` when connectors are stale) remain available from the top bar's `actions`
dropdown.

### With a Node Selected

Selecting a card populates the `Details` tab from top to bottom:

1. **Title**: The node's full title, large, with a muted `<kind> · <type>` line beneath it.
2. **ID & Copy Button**: The full 32-character node ID in monospace alongside a small ghost `copy` button (shortcut: `⌘c` on macOS, `Ctrl+C` on Linux/Windows). Copying places the full 32-character ID on the system clipboard and shows `copied <8-char-prefix>` in the bottom feedback bar for 2 seconds.
3. **`Claims <n>`**: Lists each file path claimed by the node:
   - Left-click any claim path to open that file in the built-in code editor (on either basis; the path resolves against the store root).
   - Right-click a claim path to open a context menu with `open in editor` and `copy claim path`.
   - If a claimed file has changed on disk or cannot be read, plain `drift` (amber) or `missing` (red) text appears beneath its path.
4. **`Head <n>` and `Tail <n>` (Connectors Only)**: When a connector is selected, these sections list the abbreviated ID of every pinned target node along with per-pin `stale`, `unpinned`, or `dangling` badges. Decision nodes omit the `Head` and `Tail` sections.
The `<kind> · <type>` line under the title (for example, `decision · text` or
`connector · non-contradiction`) — its second word (`<type>`) is the key used for custom card
colors in `.deccy/settings.json`. CLI actions for the selected node are in the top bar's
`actions` dropdown (see [Running CLI Actions](#running-cli-actions)).

### With a Revision Basis

When the answered `to` side of a diff is a revision, the top bar's `actions` dropdown shows no
action rows, just the muted note `this diff shows a revision — actions need the working tree`.
The node's ID, title, claims, pins and kind/type still appear in `Details`. Claim rows stay
live on a revision basis: a left click (or the context menu's `open in editor`) opens the
working-tree file the path resolves to — or shows a `could not read …` notice if the revision
renamed it away. Leaving diff mode restores the working-tree model and its actions. The card
context menu's `ask agent (N)…` item is absent in all diff mode, including a working-tree comparison.

---

## `Rationale` Tab

When the answered `to` side of a diff is a revision, rationale comes from the comparison's
snapshot — the `to` side, or the `from` side for a removed card — rather than from disk. The
`edit` button is still shown and opens the working-tree rationale file.

With a working-tree basis, the `Rationale` tab displays the rationale file referenced by the selected node's rationale pointer (resolved relative to `.deccy/`):

- **`edit` Button**: When the selected node has a rationale pointer, a right-aligned `edit` button appears at the top of the tab. Clicking it opens the rationale file in the built-in code editor.
- **Markdown Rendering**: If the rationale path ends in `.md`, `.mdx`, or `.markdown` (case-insensitive), it renders as formatted dark-themed Markdown with selectable text, syntax-highlighted code blocks, and clickable links (which open in your system browser).
- **Plain-Text Rendering**: Any other file extension renders as wrapped monospace text, preserving exact characters and whitespace.
- **Missing or Unset Rationale**: Displays `no rationale` in muted text when the node has no rationale pointer, or displays the filesystem read error in red if the referenced file is missing (working-tree basis only).

---

## Diff Mode's Left Pane

Diff mode is read-only: it never writes a record and adds no action buttons. The left pane's history graph picks either side (working tree or a revision); its changelist impact rows and node sections, and the centre-pane text diffs, are described in [Diff View](diff-view.md).

## Conflict Mode

Conflict mode reuses the same left pane (mutually exclusive with diff mode) for the conflict list, with the selected conflict in the centre workspace; see [Conflicts](conflicts.md). It is the one exception to the read-only model: its explicit `take side`, per-region apply and `mark resolved` buttons write the chosen working file and stage it with git or snapshot it with jj — but never author a record and never repin or refresh claims, which stay in this dropdown.

---

## Context Menus

Right-clicking elements in the graph or inspector opens quick-action context menus:

### Graph Card Context Menu (Right-Click a Card)

| Menu Item | Action |
| --- | --- |
| `ask agent (N)…` | Open the agent composer for the right-clicked card. `N` is the selection count when the clicked card is selected, otherwise `1`; an unselected card is selected first. Shown only on the plain working tree (absent in all diff mode and on revision bases), and stays clickable without a configured agent. |
| `copy id` | Copy the card's full 32-character node ID to the clipboard. |
| `open claims in editor` | Open the node's first claimed file in the built-in code editor (disabled only if the node has no claims). |
| `open rationale in editor` | Open the node's rationale file in the built-in code editor (disabled only if the node has no rationale pointer). |
| `validate store` | Run `deccy validate` on the store (disabled when the canvas shows a revision). |
| `centre on card` | Pan the graph viewport so this card is centered in the pane. |
| `expand` / `collapse` | Expand or collapse the right-clicked card's directly connected decisions (the same toggle as the larger `+` / `-` chip at the right side of the card's top row). Act on the right-clicked card, never the selection; each is disabled when not applicable, and both are disabled in diff mode. |

### Claim Row Context Menu (Right-Click a Claim Path in `Details`)

| Menu Item | Action |
| --- | --- |
| `open in editor` | Open the claimed file in the built-in code editor. |
| `copy claim path` | Copy the resolved filesystem path of the claimed file to the clipboard. |

---

## Running CLI Actions

All structural maintenance commands are executed by spawning the discovered `deccy` CLI binary as a subprocess with the store root as its working directory. Actions live in the top bar's `actions` dropdown (its last rows, `conflicts (N)` and `diff`, toggle conflict mode and diff mode; `conflicts (N)` is always present, even at 0, while the toolbar's `conflicts N` button appears only when `N > 0` or conflict mode is open). They require a working-tree basis; a revision basis replaces the action rows with the note described under [With a Revision Basis](#with-a-revision-basis) (the two toggle rows remain). The `conflicts (N)` row is not a CLI action: it opens [conflict mode](conflicts.md), whose `take side` / `apply regions` / `mark resolved` buttons are the read-only exception described under [Conflict Mode](#conflict-mode) — they write the chosen working file and stage or snapshot it through the VCS, with no repin and no claim refresh.

The `actions` dropdown does not offer `ask agent`; the agent composer opens from the first item of the graph card right-click context menu (see [Agent Composer & Agent Drawer Tab](agent.md)). That item is absent in all diff mode (including a working-tree comparison) and on revision bases, and stays clickable even without a configured agent so the composer can show the configuration error. While an agent is running, only the `deccy` CLI action rows are disabled (and UI-triggered `deccy` actions refused); the card menu's `ask agent (N)…` item stays clickable, and the composer explains the running-agent blocker.

| Button Label | When Shown in the `actions` dropdown | Keyboard Shortcut | Exact `deccy` CLI Arguments |
| --- | --- | --- | --- |
| `validate` | Always | `v` (in graph view) | `deccy validate` |
| `validate --merge` | Always | — | `deccy validate --merge` |
| `repin` | Selected node is a connector with `stale > 0` | — | `deccy link <id> --repin` |
| `refresh claims` | Selected node (decision or connector) has `drift > 0` | — | `deccy claim <id> --refresh` |
| `repin all (n)` | **No node is selected**, and `n > 0` connectors in the store have `stale > 0` | — | Runs `deccy link <id> --repin` sequentially for each stale connector in sorted ID order |

### Execution Model & Output Logging

- **Single Action Slot**: Only one CLI action (or `repin all` batch) can run at a time, preventing concurrent writes to `.deccy/`. Starting an agent run also blocks UI-triggered CLI actions until the agent exits; only the CLI action rows are disabled while an agent runs, while the card context menu's `ask agent (N)…` item stays clickable and explains the blocker in the composer. While an action is running, the action rows are disabled and the bottom feedback bar displays `running <label>`.
- **Automatic Reload**: As soon as the CLI command (or the final command in `repin all`) finishes, `deccy-gui` reloads the store in the background and updates all cards, edges, and badges.
- **Inspecting Command Output**: Every command run is recorded in the drawer's **`Outputs`** tab with its exact `$ <argv>`, exit code (`exit 0` in green or non-zero in red), and captured `stdout` / `stderr`. See [Built-in Editor & Terminal Drawer](editor-and-terminal.md#outputs-tab) for details.
