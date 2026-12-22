# Interface & Graph Navigation

`deccy-gui` uses a dark-themed single-window layout divided into four regions: the top toolbar, the center graph (or editor) pane, the right inspector rail, and the collapsible bottom drawer above the status/feedback bar.

## Window Regions & Resizing

| Region | Default Size | Resize Bounds | Notes |
| --- | --- | --- | --- |
| **Toolbar** | `44px` tall | Fixed | Displays the store name (folder only), search input, `filters` dropdown, `actions` dropdown (store actions + `diff`, `expand all`, `collapse all`), settings and reload icon buttons, and (when cards have been moved) `reset`. |
| **Center Pane** | Flexible | Minimum `320px` wide, `120px` tall | Renders the interactive graph canvas, or the built-in code editor when a file is open. |
| **Right Rail** | `380px` wide | Minimum `240px` wide | Shown only while a node is selected. Holds the full-width `Details` and `Rationale` inspector tabs and the node warning strip. (In diff mode a separate left pane, 300px, carries the revision history and changelist.) |
| **Bottom Drawer** | `240px` tall (hidden on launch) | `120px` to `60%` of window height | Holds the `Terminal`, `Outputs`, and `Agent` tabs. Remembers its height across open/close toggles during a session. |
| **Feedback Bar** | `26px` tall | Fixed | Left side has the `▴ open drawer` / `▾ close drawer` toggle; right side shows one line of status feedback. |

### Resizing Rules

- Drag the vertical divider between the center pane and the right rail to adjust the inspector width. With no node selected the rail is hidden and the graph takes the full width.
- When the drawer is open, drag its top border to adjust its height.
- **Viewport Stability**: Dragging a pane divider or toggling the drawer never alters your graph zoom or pan. The graph viewport changes only when you explicitly fit (`f`), centre (`Enter`), reset moved cards (`reset`), toggle `hide connectors`, toggle `group nodes by type`, switch between `lanes` and `clusters`, load the store for the first time, or enter/leave diff mode or change either diff side (see [Diff Overlay](#diff-overlay)). Expanding or collapsing cards (single or all) is not in this list: it never refits — a single-card toggle pans so the card stays anchored on screen (see [Expanding & Collapsing Decisions](#expanding--collapsing-decisions)).
- Both `f` (fit) and `Enter` (centre on selection) account for the current positions of the right rail and bottom drawer splitters.
- Pane sizes are session-only and reset to their defaults on restart.

### Bottom Feedback Bar

The right side of the `26px` bottom bar displays a single priority-ordered message:

1. **Running Agent** (amber warning, or red danger while a notice is set): `running agent` while an agent runs, unless a notice is present — then that notice takes the line (for example the quit warning `agent running — ⌘q again to quit`).
2. **Toast** (accent blue, 2 seconds when triggered by copy): e.g., `copied <8-char-id>`, `editing <path>`, `saved <path>`, or `wrap on` / `wrap off`.
3. **Running Action** (amber warning): `running <action label>` while a `deccy` CLI command is executing.
4. **Diff Compute** (amber warning): `computing diff` while a comparison is running.
5. **Missing CLI Binary** (red danger): `deccy binary not found; set DECCY_BIN`.
6. **Notice / Error** (red danger): Unsaved editor warnings, agent quit warnings, file read/write errors, settings errors, store reload refusals, or diff compute refusals.

---

## Graph Layout & Visual Encoding

The graph flows **top to bottom**:

- **Tail pins** run from a premise/support node at the top into a connector below it (`target → connector`).
- **Head pins** run from a connector at the top into a conclusion/dependent node below it (`connector → target`).
- **Back-edges and cycles** (where a target is not strictly below its source) loop outward around the side of the ranks so loops remain clearly visible and still carry an arrowhead at the destination.

### Grouped by Type (Default) vs Flow Layout

By default (`groupByType: true`) the graph uses the **grouped-by-type layout**; turning `group nodes by type` off in the settings dialog (or setting `"groupByType": false` in `.deccy/settings.json`) switches back to the free **flow layout** described by the pins above.

In grouped mode:

- **Type groups**: Cards are grouped by their exact node `type`, with named types sorted ascending and a final `untyped` group holding untyped decisions and ghost cards. Each group has a very subtle fill and border, tinted from that type's color in `nodeColors` (muted when the type is untyped or has no valid color), painted behind the cards and edges.
- **Group headers**: Every group is headed by a non-interactive label showing the type name and its member count (for example `text · 12`), so grouping is readable from the text alone, not from color alone. Headers never intercept clicks, drags, or panning.
- **Layout modes (`groupLayout`)**: Choose `lanes` or `clusters` with the two buttons in the settings dialog. `lanes` (the default) draws disjoint vertical columns with aligned global-rank bands across lanes. `clusters` draws one compact box per type, with members packed in rows by ascending rank then id, and tiles the boxes in a balanced 2D grid (about `ceil(sqrt(n))` columns, row-major in type order). Both keep the same grouping keys, membership, and global ranks.
- **Global ranks**: Dependency ranks are still computed globally and flow top to bottom, so a card's position keeps its dependency depth regardless of its type group.
- **Orthogonal edges**: Edges are routed as right-angled polylines from source bottom-centre to target top-centre. In `lanes` they travel down from the source, across in the gap between ranks, and into the target through the gutter beside the source lane; in `clusters` they route around the packed boxes. Forward edges run from lower to higher rank, while back-edges and cycles loop outside every group. They carry the same colors, dashing, and arrowheads as flow edges; the arrowhead follows the final segment into the target.
- **No free dragging**: Cards cannot be dragged in grouped mode — pressing a card selects it as usual, but the automatic grouped placement always wins. Manual positions made in flow mode are kept in memory while grouped and are restored when you toggle back to flow.

Toggling `group nodes by type`, switching between `lanes` and `clusters`, or toggling `hide connectors` in the settings dialog rebuilds the layout and refits the graph to the pane; the toggles compose, so hidden connector types leave no group behind. Grouped rendering works the same under `hide connectors`, the diff overlay, and search/filter dimming.

### Stable Arrangement (Computed Once)

The arrangement of the whole graph — every card, lane/cluster, and edge — is computed once and cached. Visibility changes only show or hide cards, lanes, and edges from that fixed arrangement; they do not recalculate it:

- **Visibility only**: Expanding/collapsing a card, `expand all` / `collapse all`, search reveal/clear, and diff enter/leave when the visible set changes. Previously visible cards keep their exact positions, newly revealed cards appear at their precomputed positions, and collapsing hides cards without moving the rest.
- **Grouped layouts**: Existing lanes/clusters keep their rects when members are added; empty lanes/clusters are hidden; new lanes/clusters appear at their precomputed rects when their types become visible. Manual flow positions are still preserved but ignored in grouped mode, as before.
- **Recalculated only on arrangement changes**: A model reload/structure change, the `hide connectors` toggle, the `group nodes by type` / `lanes` ↔ `clusters` toggles, a manual card drag (flow mode), or `reset` layout.
- **Bounds still follow visibility**: Bounds, fit (`f`), and the fit centre are recomputed from the currently visible cards, even though those cards keep their fixed arrangement positions.

### Node Cards

Cards are drawn in front of edges and come in three shapes:

| Card Kind | Glyph | World Size | Description |
| --- | --- | --- | --- |
| **Decision** | — | `216 × 64` | Standard decision node. Top row shows the shortest unique ID prefix and, at its right end, a larger high-contrast `+` / `-` chip when the decision is expandable (no neighbour count); second row shows the title. No kind glyph and no other chips are painted on the card face. |
| **Connector** | — | `176 × 48` | Connector node linking tail premises to head conclusions. Can be hidden via Settings (`hide connectors`). |
| **Missing Target (Ghost)** | — | `160 × 40` | Dashed red outline rendered when a connector pins a node ID that does not exist on disk. Displays the abbreviated ID in red and the label `missing`. |

#### Card Borders & Warnings

- **Selected or Search Match**: `2px` accent-blue border (`#38bdf8`).
- **Hover**: `1px` accent-blue border.
- **Stale or Drift Warning**: Cards with stale pins or drifted claims get a warning-amber border (`#fbbf24`) when not selected/search-matched and no answered diff overlay is displayed (in diff view amber means exclusively "changed"). No chips are painted on the card face; the warning counts appear as text lines in the hover popover and the rail status strip.
  - Note: `repin all (n)` in the `Details` tab counts the number of stale connectors.
- **Custom Type Colors**: If a node's `type` has a color in `.deccy/settings.json`, the card body fills with that color and its text automatically switches to black or white for contrast.

### Edges (Arrows)

In the flow layout edges are cubic Bézier curves; in the grouped-by-type layout they are orthogonal polylines through the inter-rank gaps and inter-lane gutters (see [Grouped by Type](#grouped-by-type-default-vs-flow-layout)). Either way they have filled arrowheads indicating direction:

| Edge Condition | Color | Line Style |
| --- | --- | --- |
| **Normal** | Slate (`#64748b`) | Solid |
| **Unpinned** | Muted grey (`#94a3b8`) | Dashed |
| **Stale** | Amber (`#fbbf24`) | Dashed |
| **Dangling** | Red (`#fb7185`) | Dashed |
| **Cycle** | Red (`#fb7185`) | Solid (or dashed if also stale/unpinned/dangling) |

When multiple conditions apply to the same edge, color priority from highest to lowest is: **Cycle / Dangling** (red) → **Stale** (amber) → **Unpinned** (muted) → **Normal**.

In the flow layout, when connectors are hidden and a condensed edge spans multiple ranks, the curve is rerouted around any intermediate visible card it would otherwise pass through; unobstructed condensed edges keep their direct Bézier routing.

### Diff Overlay

In diff mode the canvas paints the `to` side's graph — the working tree when `to` is `working tree`, or the answered revision's snapshot when `to` is a revision — under the **current expansion state**: the same visible graph as the working graph, plus diff marks/overlay on the visible nodes. Diff mode no longer expands everything. A card for a node that exists only on the `from` side is shown only when it is reachable under that expansion, so expand the roots before entering diff mode to inspect hidden parts. Marked real cards get a solid outer ring on the canvas and marked edges are solid and thick, both in the mark's colour; card faces carry no chips or kind glyphs. Expansion controls remain disabled in diff mode: the card `+` / `-` toggles are hidden, and the context-menu `expand` / `collapse` items and the `actions` popover's `expand all` / `collapse all` buttons are disabled; your expansion state is unchanged when you leave diff mode (see [Expanding & Collapsing Decisions](#expanding--collapsing-decisions)). Selection and search rings win over the diff ring/tint. A slim top-left legend counts `+N added` / `~N changed` / `−N removed` while the overlay is answered, and the stale edge tint and stale/drift card border are suppressed there (amber means exclusively "changed").

| Card / edge mark | Ring / edge colour | Border, title and edges |
| --- | --- | --- |
| `+ added` (only on the `to` side) | Green (`theme::OK`, `#34d399`) | Solid green ring around the card; solid thick green edges. |
| `~ changed` | Amber (`theme::WARN`, `#fbbf24`) | Solid amber ring around the card; an edge whose pin was repinned is solid thick amber (a merely changed endpoint does not mark its edges). |
| `− removed` (only on the `from` side) | Red (`theme::DANGER`, `#fb7185`) | Solid red ring around the card and a red title; the ghost of the same ID is dropped while the card is displayed. Ghosts keep their dashed red outline + `missing`. |
| Marked edge (priority Removed > Added > Changed) | Mark colour | Solid and thick whatever stale/unpinned/dangling flags say, arrowhead kept. Under `hide connectors` a condensed edge inherits a hidden connector's Removed/Added mark (or a pin change on it). |
| Unmarked stale edge under the overlay | Slate (`theme::EDGE`) | The stale amber tint is suppressed in diff view (outside diff mode stale edges stay amber and dashed). |

Unmarked cards dim to `25%` under the overlay unless they are in the selected node's neighbourhood, and edges dim with them (15% alpha when neither endpoint is marked, 45% when exactly one is, full strength when both endpoints are marked or either is removed). A marked card hit by a generic cause (search/filter/neighbourhood) dims only to `55%`; ghosts follow the same two levels, their dashed stroke included. Removed cards that are visible under the current expansion can be selected and inspected just like working-tree cards. A revision basis disables only the card command `validate store`; `open claims in editor` and `open rationale in editor` stay live (they open the working-tree files), as do `copy id` and `centre on card`; see [Revision Basis](diff-view.md#revision-basis). Entering or leaving diff mode, choosing a side, or clicking `refresh`/`close` refits the viewport; a store reload recomputes while keeping the displayed basis without refitting. See [Diff View](diff-view.md#graph-overlay) for the full comparison UI.

### Hover Popovers

Hovering the cursor over any real node card opens a `320px` popover anchored to the card containing details that may be clipped on the card face:

- `<kind> · <type>` header in muted small text
- Full node title, large
- A one-line diff summary when the node is marked (`added <kind> · <type>`, `removed <kind> · <type>`, or `changed: <summary>`)
- Warnings as plain coloured text lines (no digest, no node id), each shown once
- Finding count and up to 3 human-readable finding lines (plus `<n> more findings` if more exist)

Ghost cards do not have hover popovers, and no popover opens while you are dragging a card, drawing a marquee or panning the graph.

---

## Navigating & Arranging the Graph

### Panning and Zooming

- **Pan with Mouse**: Click and drag empty space on the graph canvas (without the platform modifier; platform-drag draws a marquee on the working tree).
- **Pan with Wheel / Trackpad**: Hold `Shift` while scrolling, or perform a purely horizontal scroll gesture.
- **Zoom**: Scroll the mouse wheel or trackpad vertically over the graph. Scrolling up (away from you) zooms in; scrolling down zooms out. Zooming is anchored at the cursor when the cursor is inside the graph pane, or at the pane centre otherwise. Zoom-in is unbounded. Zoom-out stops at a looser floor slightly beyond fit-to-pane (about 0.8× the fit-to-pane ratio), so the view can shrink a little past the whole graph but never disappears; manual zoom never snaps or re-centres the viewport, and repeated zoom-out at the floor does nothing. Press `f` to fit the visible graph exactly and centred.
- **Fit to Pane (`f`)**: Press `f` at any time to zoom and pan so the entire **visible** graph fits centered inside the current graph pane. Fit always uses the raw pane-to-graph ratio, so the whole visible graph fits for any pane size, however large or small.
- **Centre on Node (`Enter`)**: With a node selected (and search inactive), press `Enter` — or right-click any card and choose `centre on card` — to pan the selected card to the center of the pane without changing your current zoom level.

### Selecting Nodes & Neighbourhood Spotlight

- **Mouse Selection**: Left-click any node card to select it. Clicking a card selects it without copying its ID. Platform-click (`⌘`-click on macOS, `Ctrl`-click on Linux/Windows) toggles a card in the multi-node selection, platform-drag draws a marquee from empty canvas or over a card to add every intersecting visible real card to the selection, and `Shift`-click extends the selection over the visible store-order range from the anchor to the clicked card. A platform-click on empty canvas is a no-op. Multi-selection is available on the working tree only and feeds the `ask agent (N)…` item in the graph card right-click context menu. That item is absent in all diff mode (including a working-tree comparison), returns when diff mode is left, and is never offered on a revision basis.
- **Keyboard Selection (`j` / `k` or `↓` / `↑`)**: Steps forward (`j` / `↓`) or backward (`k` / `↑`) through the **visible** real nodes in store order (visible decisions sorted by ID, followed by visible connectors sorted by ID), wrapping around at the ends. Collapsed-away nodes are skipped, as are connectors when `hide connectors` is enabled.
- **Deselecting**: Click empty space on the graph canvas, or press `Esc` when no modal, menu, or search is active.
- **Neighbourhood Dimming**: Outside diff mode, while a node is selected, only that node and its directly connected neighbours (plus the edges between them) remain at full opacity; all other cards, ghosts and edges dim at diff-overlay strength (`25%` card opacity, `15%` edge alpha — the same as an unmarked card in the diff overlay). Search/filter misses with no selection dim only to `55%` / `50%`. In diff mode marked cards stay bright (generic causes dim them only to `55%`) and unmarked ones drop to `25%` instead (see [Diff Overlay](#diff-overlay)). When `hide connectors` is enabled, nodes linked through a hidden connector are treated as visible neighbours and remain bright.

### Expanding & Collapsing Decisions

The graph is **view-only expandable**: expanding and collapsing changes only what is shown, never the store. It is session-only state — preserved across reloads for decision IDs that still exist, pruned when an ID disappears, never written to settings or the store, and reset to the collapsed default on restart. There are no keyboard shortcuts for it.

- **Default (collapsed) view**: Only top-level decisions are visible — decisions with no incoming premise→conclusion decision link. A component or cycle with no top-level member (for example a pure cycle) seeds its lowest-ID decision instead, so every part of the graph has a starting card.
- **`+` / `-` on the card**: An expandable decision card shows `+` (collapsed) or `-` (expanded) as a larger high-contrast chip (bigger hit box and glyph) at the right side/end of its top row, with no neighbour count. A decision is expandable only when it has a directly connected decision or ghost leaf. Clicking the sign toggles that card; it does not select the card, start a drag, or open a menu. The card's right-click context menu offers the same toggle as separate `expand` and `collapse` items (each disabled when not applicable), and the `actions ▾` popover (top toolbar) has `expand all` and `collapse all` buttons below `diff`; `collapse all` returns to the default top-level view. In diff mode the `+` / `-` signs are hidden and all of these controls are disabled (see [Diff Overlay](#diff-overlay)).
- **What expanding reveals**: The card's **direct neighbours in both directions** — its premises and its conclusions — reached through connector chains (a premise→conclusion link may pass through zero or more connectors). **Co-premises** of one connector are not direct neighbours and are not revealed. Connectors are not independently expandable: a visible connector appears only on a link between two visible decisions (or between an expanded decision and a revealed ghost), and `hide connectors` condenses those links exactly as before. Ghosts (missing targets) are **leaves**: they appear only when an adjacent decision is expanded, and never expand further.
- **What collapsing hides**: Only that decision's own reveal contribution. A shared neighbour stays visible if another visible, expanded decision also reaches it, and the collapsed card itself always stays visible. Hidden descendants remember their own expanded/collapsed state, so re-expanding restores them as they were. Cycles terminate rather than looping forever.
- **Accumulative expansion**: Toggling one card changes only its own expansion flag — other expanded flags are not discarded (a shared neighbour therefore stays visible while any visible, expanded card still reaches it, as before). Manual expand/collapse during an active search is likewise preserved across search-query refreshes: it is mirrored into the pre-search base that each refresh builds on, and `expand all` / `collapse all` during search do the same.
- **Viewport**: Toggling a card anchors it — the view pans so the card stays at the same screen position, with no refit. Press `f` to fit the currently visible graph.
- **Search reveal**: While a search query is active, hidden matches are temporarily revealed (see the Search section below). Clearing the search restores the pre-search expansion for unrelated search-only reveals. The selected node is the exception: it remains selected, visible and open — its reveal path stays expanded, and its own expansion flag made during search is kept (a root or already-visible selection is untouched).
- **Diff mode**: Respects the current expansion state — the same visible graph as the working graph, plus diff marks/overlay on the visible nodes — with expansion controls disabled; removed cards not reachable under the current expansion are not shown, so expand the roots before entering diff mode to inspect hidden parts. Leaving diff mode leaves your expansion state as it was (see [Diff Overlay](#diff-overlay)).
- **Stable positions**: Expanding and collapsing only show or hide cards, lanes/clusters, and edges from the cached fixed arrangement (see [Stable Arrangement](#stable-arrangement-computed-once)) — revealed cards take their precomputed positions and the rest do not move.
- **Visible-only consequences**: Every layout — flow, grouped `lanes`, and grouped `clusters` — draws only the visible cards, groups/lanes, and edges, filtered from the full arrangement (manual flow positions are preserved by ID for when a card reappears). Selection, `j`/`k` navigation, marquee and `Shift`-click ranges, the `ask agent` selection, and context menus likewise only see visible real nodes; collapsing a card drops any selection that is no longer visible (clearing a search instead keeps the selected node visible/open, as above).

### Moving Cards & Resetting Layout

Free card dragging is a **flow-layout-only** feature: in grouped-by-type mode (the default) a card press selects the card but never starts a drag, and the lane placement always wins.

- **Drag a Card (flow layout only)**: With `group nodes by type` turned off, click and drag any node card to reposition it. The dragged card renders on top of all other cards while moving, and all attached edges re-route smoothly in real time. A drag is an arrangement change, so the arrangement is recalculated with the new manual position; by contrast, expanding/collapsing does not recalculate it (see [Stable Arrangement](#stable-arrangement-computed-once)).
- **Persistence Across Reloads**: Manual card positions are kept in memory across automatic file-watcher reloads and manual reloads (`r`) for as long as the node ID remains in the store. While grouped mode is on they are preserved but ignored, and toggling back to flow restores them.
- **Reset Layout**: Moving any card reveals a `reset` button on the right side of the top toolbar. Clicking `reset` discards all manual card positions, recalculates the automatic arrangement for the active mode, and refits the graph to the pane.

---

## Search & Spotlight Filters

Search and filters both use **spotlight semantics**: they highlight matching cards and dim non-matching cards to `55%` opacity. Filters only dim the currently visible cards. Search additionally **temporarily reveals hidden matches** (see below), preserves manual expand/collapse made during the search, and on clearing restores the pre-search expansion except for the selected node (see [Expanding & Collapsing Decisions](#expanding--collapsing-decisions)).

### Searching (`/`)

1. Press `/` or click the `search…` input in the toolbar to focus the search field.
2. Type a query. Search performs a **case-insensitive substring match** across every node's:
   - Full 32-character ID
   - Title
   - `type` (`kind_type`)
   - Claimed file paths
   *(Note: Rationale is not searched, and ghost cards never match a non-empty search query.)*
3. Every matching card receives a `2px` accent-blue border, while non-matching cards dim. A match hidden by collapsing is **temporarily revealed** for the duration of the query, built on your pre-search expansion. Manual expand/collapse during the search updates that base, so it survives later query edits/refreshes instead of being discarded with the temporary reveal.
4. Press `Enter` to select the next matching node, or `Shift-Enter` to select the previous matching node (wrapping around in store order over the revealed matches).
5. **Leaving Search vs. Clearing Search**:
   - Clicking a card, the graph canvas, or another panel blurs the search input so single-key graph shortcuts (`f`, `j`, `k`, `r`, `v`) work again, while **keeping your search query, its spotlight, and any temporary reveal active**.
   - Pressing `Esc` (or clearing the query) clears the search, exits search mode completely, and **restores the pre-search expansion** — except that the selected node remains selected, visible and open, with its reveal path expanded and any own expansion flag made during search kept; a root/already-visible selection is untouched. Unrelated search-only reveals are dropped.

### Spotlight Filters (`filters ▾`)

Click the `filters` button in the toolbar to open the filters popover:

- **`stale`**: Matches connectors with one or more stale pins (`stale > 0`).
- **`drift`**: Matches nodes with one or more drifted claims (`drift > 0`).
- **`problems`**: Matches nodes that own one or more structural validation problems (`validate` errors such as broken records, cycles, dangling pins, unpinned connectors, or missing claims/rationales).

Filter behavior:
- Filters spotlight only the currently visible cards; they do not reveal collapsed-away decisions (use search, or expand, to reveal those).
- Checking a box toggles that filter immediately without closing the popover, so you can toggle multiple filters at once.
- When multiple filters are active, they combine as a **union (OR)**: any node matching at least one checked filter stays bright, and all other nodes (plus ghosts) dim.
- While any filter is active, the toolbar button turns accent blue and displays the active count (`filters 1`, `filters 2`, or `filters 3`).
- Close the filters popover by clicking outside it or pressing `Esc`.
