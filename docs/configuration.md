# Configuration & Live Reloading

`deccy-gui` stores per-repository visual preferences in `.deccy/settings.json` and automatically watches `.deccy/` for edits to the store on disk.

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

- Click the **settings gear** in the top toolbar or press **`⌘,`** (`Ctrl+,` on Linux/Windows) to open the Settings modal dialog.
- Inside the dialog:
  - Toggle **`hide connectors`** to hide or show connector cards in the graph (persisted as `hideEvaluation`).
  - Toggle **`group by type`** to switch between the grouped-by-type layout and the free flow layout (persisted as `groupByType`). See [Grouping Nodes by Type](#grouping-nodes-by-type-groupbytype).
  - With grouping configured, choose **`lanes`** (the default aligned-column layout) or **`clusters`** (compact per-type boxes tiled in a 2D grid) from the two segmented layout buttons (persisted as `groupLayout`).
  - The **`agent command`** section shows a read-only preview of the currently configured `agent.command` argv (or `no agent configured`), wrapped and constrained to an internal scroll region so long commands stay inside the dialog width, plus any parse/validation error in red. It is not an editable field and has no save button: edit the `agent` object as JSON in `.deccy/settings.json` (see [CLI Agent (`agent`)](#cli-agent-agent)).
  - Click **`open settings.json`** to create `.deccy/settings.json` (from the current settings, if it does not yet exist) and open it in the built-in JSON editor.
  - Click **`close`**, press **`Esc`**, or click the dimmed modal backdrop to dismiss the dialog.
- Toggling a control updates the running session immediately and persists a rendered `.deccy/settings.json` on the background settings writer (preserving existing `nodeColors` and unknown top-level keys). The settings file is read when the app opens the store; manual JSON edits to the file take effect on the next launch, so use the modal toggles or edit the JSON and reopen.

### Schema & Merge Behavior

| Field | Type | Default | Description |
| --- | --- | --- | --- |
| `hideEvaluation` | `boolean` | `false` | Backing field for the `hide connectors` switch. When `true`, connector cards are hidden and their edges are condensed. |
| `groupByType` | `boolean` | `true` | Backing field for the `group by type` switch. When `true` (the default), cards are grouped by type; when `false`, the free flow layout with manual card dragging applies. A missing field defaults to `true`; only an explicit `false` disables grouping. |
| `groupLayout` | `"lanes"` or `"clusters"` | `"lanes"` | How grouped mode arranges type groups. `lanes` uses aligned full-height columns; `clusters` packs each type into a compact box and tiles the boxes in a balanced 2D grid. A missing field defaults to `lanes`; any other value (or a non-string) is rejected as an error naming `groupLayout`. |
| `nodeColors` | `object` (`string → string`) | `{}` | Maps a node `type` string (case-sensitive) to a 6-digit hex color (`#rrggbb` or `rrggbb`); entries are parsed, preserved and rendered in sorted order when settings are written. The canvas currently paints with its fixed built-in type palette and does not apply `nodeColors` yet. Edit `nodeColors` in `.deccy/settings.json`. |
| `agent` | `object` (`{ "command": [string, ...] }`) | none | Optional CLI agent command used by the `ask agent` composer. See [CLI Agent (`agent`)](#cli-agent-agent). |

How `deccy-gui` reads and writes `.deccy/settings.json`:

1. **Parsing & defaults**: Missing visual fields use their defaults (`hideEvaluation: false`, `groupByType: true`, `groupLayout: "lanes"`, empty `nodeColors`). Wrong field types are rejected by the parser; a malformed visual settings file falls back to the default settings in memory.
2. **Existing keys preserved**: Existing `nodeColors` entries are never overwritten, and any extra top-level JSON keys in `.deccy/settings.json` are preserved when the modal saves the file. `groupByType` and `groupLayout` are known fields rendered in order after `hideEvaluation` and before `nodeColors`; other unknown keys follow.
3. **Malformed agent isolation**: A malformed `agent` value does not poison the visual settings: it is preserved as an error (`agent_error`) and shown in the settings dialog and agent composer while the visual settings still load and work. Valid `agent` extras are preserved on render.
4. **Validation messages**: If the JSON itself cannot be parsed or a visual field has the wrong type, loading falls back to defaults without partial application; invalid `agent` values are reported inline in the settings dialog and composer with the parser's message.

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

- **Editing**: Edit the `agent` object as JSON in `.deccy/settings.json` (the dialog's `open settings.json` button opens it in the built-in editor). The Settings modal only previews the parsed `command` and reports any parse/validation error; there is no editable command field in the modal. After saving, the updated `agent` configuration is parsed when the settings file is loaded.
- **No Shell**: `command` is executed directly as argv. Each element is one literal argument; spaces and shell metacharacters are never re-parsed or expanded.
- **Prompt Delivery**: If one argv element is exactly `{prompt}`, the built prompt replaces that single argument. Otherwise the prompt is written to the process's stdin and stdin is closed. At most one `{prompt}` argument is allowed.
- **Process Environment**: The agent runs with the store root as its working directory and inherits the app's environment. Its combined stdout/stderr stream is normalized into the drawer's `Agent` tab.
- **Validation & Error Isolation**: A malformed `agent` value (wrong type, missing/empty/non-string `command`, invalid `{prompt}` usage) never poisons the visual settings; the raw value is preserved on save and its parse error is shown verbatim in the agent composer instead of starting a process. A missing `agent` key leaves the composer blocked with a message pointing at `.deccy/settings.json`.
- **Single Run**: The composer refuses to start while another agent or a `deccy` CLI action is running. Starting a run disables UI-triggered `deccy` CLI action rows until the agent exits or is cancelled, while `ask agent (N)…` stays clickable so the composer can explain the blocker.

See [Agent Composer & Agent Drawer Tab](agent.md) for the user-facing flow.

---

## Hiding Connectors (`hide connectors` / `hideEvaluation`)

Toggling **`hide connectors`** in the settings dialog (or setting `"hideEvaluation": true` in `.deccy/settings.json`) switches the graph to a condensed view:

- **Condensed Arrows**: Every connector card is removed from the canvas, and each `premise → connector → conclusion` chain is replaced by a direct `premise → conclusion` arrow (one arrow per distinct premise/conclusion pair). In the flow layout, a condensed arrow spanning multiple ranks is rerouted around any intermediate visible card it would otherwise pass through.
- **Preserved Warning & Problem Flags**: Each condensed arrow carries the logical OR of the `stale`, `unpinned`, `dangling`, and `cycle` flags from every hop in the chain. If either hop through a hidden connector is stale, unpinned, dangling, or part of a cycle, the resulting direct arrow still renders with the corresponding color and dashed style.
- **Selection & Refit**: When you turn `hide connectors` on, if a connector was currently selected it is deselected; the graph refits when the view is in fit mode and preserves a manually pinned camera otherwise. This toggle is an arrangement change, so the arrangement is recalculated once; visibility changes such as expanding/collapsing afterwards only filter the cached arrangement (see [Stable Arrangement](interface-and-graph.md#stable-arrangement-computed-once)).
- **Navigation, Search & Neighbourhoods**:
  - `j` / `k` (`↓` / `↑`) keyboard navigation and search match cycling (`Enter`) skip hidden connectors.
  - Selecting a decision keeps all decisions connected to it through a hidden connector at full brightness (two-hop visible neighbours).

---

## Grouping Nodes by Type (`groupByType`)

Toggling **`group by type`** in the settings dialog (or setting `"groupByType": false` in `.deccy/settings.json`) switches the graph layout:

- **Grouped (`true`, default)**: Cards are grouped by their exact node `type` (named types sorted ascending; untyped decisions and ghosts share a final `untyped` group), each group headed by a non-interactive `<type> · <count>` label with a subtle type-tinted surface. Global dependency ranks still flow top to bottom. `groupLayout` picks how the groups are drawn:
  - **`lanes` (default)**: Disjoint full-height vertical columns with aligned rank bands across lanes; edges are orthogonal polylines through the gaps between ranks and the gutters between lanes (back-edges loop around the outside).
  - **`clusters`**: Each type becomes a compact bounded box whose members are packed in rows by ascending rank then id. The boxes are tiled in a balanced 2D grid (about `ceil(sqrt(n))` columns, row-major in type order) with reserved headers. Edges are still orthogonal full polylines from source bottom-centre to target top-centre; forward edges run from lower to higher rank, and back/cycle edges loop outside every cluster.
  - Both grouped modes follow the same interaction rules. Free card repositioning is disabled — pressing a card selects it, a drag on a card pans the canvas, and automatic grouped placement wins.
- **Flow (`false`)**: The automatic top-to-bottom layered layout is used, edges are cubic Bézier curves, and cards can be freely dragged to manual positions that persist across reloads. Toggling back to grouped keeps those manual positions in memory (ignored while grouped) and restores them in flow mode.
- **Refit & Composition**: Toggling grouping (`groupByType` or `groupLayout`) rebuilds the layout (refitting while in fit mode, preserving a manually pinned camera otherwise), and composes with `hide connectors` (concealed connector types leave no lane). These toggles are arrangement changes and recalculate the arrangement once. Expanding/collapsing, `expand all` / `collapse all`, and search reveal/clear are visibility-only: they show or hide cards, lanes/clusters, and edges from the cached fixed arrangement without moving the rest — existing lanes/clusters keep their rects, empty ones are hidden, and new ones appear when their types become visible. Bounds and fit (`f`) still use the currently visible cards. See [Stable Arrangement](interface-and-graph.md#stable-arrangement-computed-once).

---

## Customizing Node Colors (`nodeColors`)

`nodeColors` maps a node's `type` field — the word after the dot in the inspector's `<kind> · <type>` line (for example, `"text"` or `"non-contradiction"`) — to a colour string. Entries are parsed and preserved when settings are read and written, but the canvas currently paints cards, lanes and edges with its fixed built-in type palette; configured `nodeColors` entries are not applied to graph painting yet.

- **Valid Color Formats**: 6-digit hexadecimal RGB strings with or without a leading `#` (e.g., `"#3b5bdb"` or `"3b5bdb"`, case-insensitive hex digits). Non-hex values are accepted as strings and ignored by any consumer that requires a hex colour.
- **Case-sensitive keys**: `nodeColors` keys match node `type` values exactly; `"Text"`, `"text"` and `"TEXT"` are distinct entries.
- **Preservation**: The map is read from `.deccy/settings.json` and preserved in order when settings are rendered. Edit `nodeColors` in the JSON file (or via `open settings.json` in the settings dialog).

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
- **Manual Card Positions**: In the flow layout (`groupByType: false`), any card you dragged to a custom position keeps its position as long as its ID remains in the store. Stored positions for IDs that disappear are retained in memory but ignored by the layout (and keep `reset` visible until reset). While grouped mode is on, manual positions are kept in memory but ignored, and toggling back to flow restores them.
- **Arrangement**: A reload that changes the graph structure recalculates the arrangement once. Visibility alone (expansion state, search reveal/clear) never does — it only filters the cached arrangement, so cards that stay visible keep their exact positions. See [Stable Arrangement](interface-and-graph.md#stable-arrangement-computed-once).

### Error Recovery on Reload Refusal

If a reload fails (for example, `.deccy/nodes` is temporarily moved or a record is unreadable):
- `deccy-gui` keeps the last good graph on screen rather than blanking the window.
- The refusal message appears in the bottom status bar and is appended to the drawer's `Outputs` tab (opening the drawer automatically).
- Once the store is restored, press **`r`** or click **`reload`** to recover.
