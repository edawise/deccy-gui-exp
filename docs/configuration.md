# Configuration & Live Reloading

`deccy-gui` stores per-repository visual preferences in `.deccy/settings.json` and automatically watches `.deccy/` for external changes on disk.

---

## Store Settings (`.deccy/settings.json`)

Visual settings for a store live in `<store>/.deccy/settings.json`:

```json
{
  "hideEvaluation": false,
  "groupByType": true,
  "groupLayout": "lanes",
  "nodeColors": {
    "non-contradiction": "#6fb6ff",
    "text": "#f0b95c"
  }
}
```

### Opening the Settings Dialog & File

- Click the **settings gear icon** in the top toolbar or press **`⌘,`** (`Ctrl+,` on Linux/Windows) to open the Settings modal dialog.
- Inside the dialog:
  - Toggle **`hide connectors`** to condense or expand connector cards in the graph.
  - Toggle **`group nodes by type`** to switch between the grouped-by-type layout and the free flow layout. See [Grouping Nodes by Type](#grouping-nodes-by-type-groupbytype).
  - With grouping on, choose **`lanes`** (the default aligned-column layout) or **`clusters`** (compact per-type boxes tiled in a 2D grid) from the two layout buttons.
  - Edit the **`agent command`** field (single-line) and click **`save command`** or press **`Enter`** to save the CLI agent command. The field uses shell-like quoting only — quotes and backslashes group or escape argv tokens, but no shell executes and no variables, globs, substitutions, or comments are expanded. Inside double quotes, control whitespace is written as `\n`, `\r`, and `\t` (and literal backslashes as `\\`) so arguments containing newlines, carriage returns, or tabs round-trip through the single-line field. Use `{prompt}` as an argument placeholder; leave the field **empty** to disable the agent and omit `agent` from `.deccy/settings.json`. Save persists the exact parsed argv through the normal settings render path (preserving other fields), and parse/validation errors appear inline in red without changing the saved configuration.
  - Click **`open settings.json`** to create `.deccy/settings.json` (if it does not yet exist) and open it in the built-in JSON editor.
  - Click **`close`**, click the `×` button, click the dimmed backdrop, or press **`Esc`** to dismiss the dialog.
- Saving `.deccy/settings.json` in the built-in editor reloads the store and applies your changes immediately.

### Schema & Merge Behavior

| Field | Type | Default | Description |
| --- | --- | --- | --- |
| `hideEvaluation` | `boolean` | `false` | Backing field for the `hide connectors` switch. When `true`, connector cards are hidden and their edges are condensed. |
| `groupByType` | `boolean` | `true` | Backing field for the `group nodes by type` switch. When `true` (the default), cards are grouped by type; when `false`, the free flow layout with manual card dragging applies. A missing field defaults to `true`; only an explicit `false` disables grouping. |
| `groupLayout` | `"lanes"` or `"clusters"` | `"lanes"` | How grouped mode arranges type groups. `lanes` uses aligned full-height columns; `clusters` packs each type into a compact box and tiles the boxes in a balanced 2D grid. A missing field defaults to `lanes`; any other value (or a non-string) is rejected as an error naming `groupLayout`. |
| `nodeColors` | `object` (`string → string`) | `{}` | Maps each node `type` string (case-sensitive) to a 6-digit hex color (`#rrggbb` or `rrggbb`). |
| `agent` | `object` (`{ "command": [string, ...] }`) | none | Optional CLI agent command used by the `ask agent` composer. See [CLI Agent (`agent`)](#cli-agent-agent). |

How `deccy-gui` reads and updates `.deccy/settings.json`:

1. **Non-Destructive Palette Population**: On every store load, `deccy-gui` checks all node `type` values present in the graph. For any `type` not yet listed in `nodeColors`, it assigns a color from its built-in 8-color palette (in sorted `type` order) and writes the updated file to disk:
   - `#6fb6ff` (blue)
   - `#f0b95c` (amber)
   - `#61d39a` (green)
   - `#ff9ff3` (pink)
   - `#8dd9e8` (cyan)
   - `#ffc48c` (peach)
   - `#c4a3ff` (lavender)
   - `#b7e36b` (lime)
2. **Existing Keys Preserved**: Existing entries in `nodeColors` are never overwritten, and any extra top-level JSON keys in `.deccy/settings.json` are preserved verbatim when the file is saved. The `groupByType` value is likewise preserved by merges and rewrites (an explicit `false` stays `false`, a missing field keeps its `true` default), and it round-trips as the known `groupByType` field rather than an unknown key. `groupLayout` is preserved the same way and rendered as a known field after `groupByType`. If no new node types were discovered on load, the file is not rewritten.
3. **Validation**: If `.deccy/settings.json` contains invalid JSON or wrong field types (`hideEvaluation` or `groupByType` not a boolean, `groupLayout` not exactly `"lanes"` or `"clusters"`, or `nodeColors` not an object of strings), `deccy-gui` falls back to default settings and displays an `invalid <path>: <reason>` notice in the bottom feedback bar.

---

## CLI Agent (`agent`)

The optional `agent` setting configures the command launched by the graph's `ask agent (N)…` action. It is a JSON object whose only required key is `command`, a non-empty array of strings:

```json
{
  "agent": {
    "command": ["my-agent", "--flag", "{prompt}"]
  }
}
```

- **No Shell**: `command` is executed directly as argv. Each element is one literal argument; spaces and shell metacharacters are never re-parsed or expanded. You can edit it either as JSON or from the Settings modal's `agent command` field, where shell-like single/double quoting parses a line into the argv array (without executing a shell) and `save command` / `Enter` persists the validated command to `.deccy/settings.json`; leaving the field empty clears and omits the `agent` setting. Inside double quotes, `\n`, `\r`, and `\t` decode to newline, carriage return, and tab (and `\\` to a literal backslash); these escapes are interpreted only by the modal/parser, never by a shell, so arguments with control whitespace round-trip through the single-line field. Invalid quoting or command shape is reported inline in the dialog and leaves the stored configuration unchanged.
- **Prompt Delivery**: If one argv element is exactly `{prompt}`, the built prompt replaces that single argument. Otherwise the prompt is written to the process's stdin and stdin is closed. At most one `{prompt}` argument is allowed.
- **Process Environment**: The agent runs with the store root as its working directory and inherits the app's environment. Its combined stdout/stderr stream is normalized into the drawer's `Agent` tab.
- **Validation & Error Isolation**: A malformed `agent` value (wrong type, missing/empty/non-string `command`, invalid `{prompt}` usage) never poisons the visual settings; the raw value is preserved on save and its parse error is shown verbatim in the agent composer instead of starting a process. A missing `agent` key leaves the composer blocked with a message pointing at `.deccy/settings.json`.
- **Single Run**: The composer refuses to start while another agent or a `deccy` CLI action is running. Starting a run disables UI-triggered `deccy` CLI action rows until the agent exits or is cancelled, while `ask agent (N)…` stays clickable so the composer can explain the blocker.

See [Agent Composer & Agent Drawer Tab](agent.md) for the user-facing flow.

---

## Hiding Connectors (`hide connectors` / `hideEvaluation`)

Toggling **`hide connectors`** in the `settings` dialog (or setting `"hideEvaluation": true` in `.deccy/settings.json`) switches the graph to a condensed view:

- **Condensed Arrows**: Every connector card is removed from the canvas, and each `premise → connector → conclusion` chain is replaced by a direct `premise → conclusion` arrow (one arrow per distinct premise/conclusion pair). In the flow layout, a condensed arrow spanning multiple ranks is rerouted around any intermediate visible card it would otherwise pass through.
- **Preserved Warning & Problem Flags**: Each condensed arrow carries the logical OR of the `stale`, `unpinned`, `dangling`, and `cycle` flags from every hop in the chain. If either hop through a hidden connector is stale, unpinned, dangling, or part of a cycle, the resulting direct arrow still renders with the corresponding color and dashed style.
- **Selection & Refit**: When you turn `hide connectors` on, if a connector was currently selected it is deselected, and the viewport automatically refits to the condensed graph. This toggle is an arrangement change, so the arrangement is recalculated once; visibility changes such as expanding/collapsing afterwards only filter the cached arrangement (see [Stable Arrangement](interface-and-graph.md#stable-arrangement-computed-once)).
- **Navigation, Search & Neighbourhoods**:
  - `j` / `k` (`↓` / `↑`) keyboard navigation and search match cycling (`Enter` / `Shift-Enter`) skip hidden connectors.
  - Selecting a decision keeps all decisions connected to it through a hidden connector at full brightness (two-hop visible neighbours).

---

## Grouping Nodes by Type (`groupByType`)

Toggling **`group nodes by type`** in the `settings` dialog (or setting `"groupByType": false` in `.deccy/settings.json`) switches the graph layout:

- **Grouped (`true`, default)**: Cards are grouped by their exact node `type` (named types sorted ascending; untyped decisions and ghosts share a final `untyped` group), each group headed by a non-interactive `<type> · <count>` label and tinted subtly from that type's `nodeColors` entry. Global dependency ranks still flow top to bottom. `groupLayout` picks how the groups are drawn:
  - **`lanes` (default)**: Disjoint full-height vertical columns with aligned rank bands across lanes; edges are orthogonal polylines through the gaps between ranks and the gutters between lanes (back-edges loop around the outside).
  - **`clusters`**: Each type becomes a compact bounded box whose members are packed in rows by ascending rank then id. The boxes are tiled in a balanced 2D grid (about `ceil(sqrt(n))` columns, row-major in type order) with reserved headers. Edges are still orthogonal full polylines from source bottom-centre to target top-centre; forward edges run from lower to higher rank, and back/cycle edges loop outside every cluster.
  - Both grouped modes follow the same interaction rules. Free card dragging is disabled — pressing a card selects it, but automatic grouped placement wins.
- **Flow (`false`)**: The automatic top-to-bottom layered layout is used, edges are cubic Bézier curves, and cards can be freely dragged to manual positions that persist across reloads. Toggling back to grouped keeps those manual positions in memory (ignored while grouped) and restores them in flow mode.
- **Refit & Composition**: Toggling grouping (`groupByType` or `groupLayout`) rebuilds the layout and refits the viewport, and composes with `hide connectors` (concealed connector types leave no lane). These toggles are arrangement changes and recalculate the arrangement once. Expanding/collapsing, `expand all` / `collapse all`, and search reveal/clear are visibility-only: they show or hide cards, lanes/clusters, and edges from the cached fixed arrangement without moving the rest — existing lanes/clusters keep their rects, empty ones are hidden, and new ones appear when their types become visible. Bounds and fit (`f`) still use the currently visible cards. See [Stable Arrangement](interface-and-graph.md#stable-arrangement-computed-once).

---

## Customizing Node Colors (`nodeColors`)

Each entry in `nodeColors` matches a node's `type` field — the word after the dot in the inspector's `<kind> · <type>` footer (for example, `"text"` or `"non-contradiction"`), matched **case-sensitively**:

- **Valid Color Formats**: 6-digit hexadecimal RGB strings with or without a leading `#` (e.g., `"#3b5bdb"` or `"3b5bdb"`, case-insensitive hex digits).
- **Automatic Contrast**: When a valid color is configured for a node's `type`, the card background fills with that color, its border is darkened by 25%, and its title, glyph, short ID, and warning chips automatically switch between black (`#000000`) and white (`#ffffff`) based on WCAG relative luminance contrast.
- **Disabling a Type's Fill Color**: Because `deccy-gui` only auto-populates missing keys, if you want a node `type` to use the default dark panel card styling instead of a colored fill, set its value in `nodeColors` to `""` (or any non-hex string such as `"default"`). Existing keys are never overwritten on reload, and non-hex values fall back to the default card surface.

---

## Live File Watching & Reloads

`deccy-gui` watches the store on disk so CLI commands run in the embedded terminal or an external shell appear in the graph automatically.

### What Is Watched

- **Watched Directories**: `.deccy/nodes` (required) and `.deccy/rationale` (best-effort) are watched recursively for file creation, modification, and removal events. Writes to `.deccy/format` are ignored.
- **Coalescing**: File events are debounced over ~300ms (two `150ms` ticks) so multi-file CLI operations trigger a single background reload after disk activity settles.
- **External Edits to Claimed Files**: Workspace files outside `.deccy/` are not watched by the filesystem watcher. If you edit a claimed file in an external editor or shell, press **`r`** (or click **`reload`** in the toolbar) to re-check claim digests. *(Saving a claimed file inside `deccy-gui`'s built-in editor reloads the store automatically.)*

### What Survives a Reload

During a background reload, the current graph remains on screen until the new model is ready. Once applied:

- **Viewport (Zoom & Pan)**: Preserved across both automatic watcher reloads and manual reloads (`r` / `reload`). Zoom-out stops at a looser floor slightly beyond fit-to-current-pane (about 0.8× the fit ratio) without snapping or re-centring the viewport; zoom-in is unbounded.
- **Selection**: Preserved if the selected node ID still exists in the reloaded store (and its rationale/details refresh automatically); cleared if the node was removed.
- **Manual Card Positions**: In the flow layout (`groupByType: false`), any card you dragged to a custom position keeps its position as long as its ID remains in the store. Positions for deleted IDs are dropped. While grouped mode is on, manual positions are kept in memory but ignored, and toggling back to flow restores them.
- **Arrangement**: A reload that changes the graph structure recalculates the arrangement once. Visibility alone (expansion state, search reveal/clear) never does — it only filters the cached arrangement, so cards that stay visible keep their exact positions. See [Stable Arrangement](interface-and-graph.md#stable-arrangement-computed-once).

### Error Recovery on Reload Refusal

If a reload fails (for example, `.deccy/nodes` is temporarily moved or a record is unreadable):
- `deccy-gui` keeps the last good graph on screen rather than blanking the window.
- The refusal message appears in red in the bottom feedback bar and is appended to the drawer's `Outputs` tab (opening the drawer automatically).
- Once the store is restored, press **`r`** or click **`reload`** to recover.
