# Interface & Graph Navigation

`deccy-gui` uses a dark-themed single-window layout: a top toolbar, a full-width center graph (or editor/workspace) with one shared left overlay slot, a right inspector rail, an always-present bottom drawer header with an overlay panel, and the status bar. There is no side rail or node list beside the graph.

## Window Regions & Resizing

| Region | Default Size | Resize Bounds | Notes |
| --- | --- | --- | --- |
| **Toolbar** | `44px` tall | Fixed | Shows the store folder name (inset from the macOS traffic lights / window controls; no `deccy-gui` prefix), the `search` field (no separate `search` caption), the conditional `conflicts N` indicator, `history` and `diff` toggles, `actions ▾`, `filters ▾`, the settings gear, the reload icon, and `reset` only while manual card positions exist. |
| **Center Graph / Workspace** | Flexible | Minimum `320px` wide, `120px` tall | Renders the full-width graph canvas, or the built-in editor, a conflict workspace, or a centre text-diff viewer. The shared left **overlay slot** (default `300px`, shrinking beside a workspace when needed) floats over the canvas and never shifts it. |
| **Shared Left Overlay Slot** | `300px` wide | Clamped to the canvas / workspace | Hosts exactly one of the **history overlay** (shared VCS graph and replay controls), **Compare** (`diff`), or the **conflict list**. The history overlay starts open; Compare and conflict mode are mutually exclusive and closing either restores the history overlay when it was open. The slot floats over the graph and leaves its canvas geometry unchanged. |
| **Right Inspector Rail** | `380px` wide | Minimum `180px`, maximum `620px` | Always present; holds the full-width `Details` and `Rationale` tabs and the plain-text warning status strip. With no selection it shows `no node selected`. |
| **Bottom Drawer** | `240px` tall (closed on launch) | `120px` to `620px` | The header strip with `Terminal`, `Outputs`, `Agent` tabs and the single `▴` / `▾` open/close arrow on that same line is always visible. While open, the panel floats over the lower workspace without resizing the graph, and its top resize grip appears only then. Remembers its height across open/close toggles during a session. |
| **Status Bar** | `26px` tall | Fixed | Load error only when no store is loaded (the store folder name is not repeated here), `running agent`, `running <action>…`, `computing diff`, and one transient toast/notice line. No read-only badge and no drawer arrow. |

### Resizing Rules

- Drag the vertical divider between the center pane and the right inspector rail to adjust the inspector width. The graph canvas spans the remaining width; toggling the shared overlay or resizing the inspector never shifts the canvas itself.
- When the drawer is open, drag its top grip to adjust its height; the grip is absent while the drawer is closed.
- **Viewport Stability**: Dragging a pane divider, toggling the drawer, or opening/closing the history overlay never alters graph zoom or pan. The graph viewport changes only when you explicitly fit (`f`), centre (`Enter`), reset moved cards (`reset`), toggle `hide connectors`, toggle `group by type`, switch between `lanes` and `clusters`, load the store for the first time, or change the displayed model (entering/leaving Compare, selecting another branch focus, or changing a Compare side). A change of arrangement refits while the view is in fit mode and preserves a manually pinned viewport otherwise. Expanding or collapsing individual cards never refits — a single-card toggle pans so the card stays anchored on screen. `collapse all` refits the collapsed graph into the viewport so it cannot disappear after a manual pan/zoom.
- Both `f` (fit) and `Enter` (centre on selection) account for the current position of the right inspector rail; opening the bottom drawer overlays the graph rather than changing the canvas fitted view.
- Pane sizes are session-only and reset to their defaults on restart.

### Bottom Status Bar

The `26px` bottom bar keeps its left side clear when a store is loaded (only a load error or `no store loaded` appears there; the store folder name is not repeated), then shows `running agent` while an agent starts or runs, `running <action>…` while a `deccy` CLI command executes, `computing diff` while a comparison is loading, and one transient toast/notice (copy/edit/save confirmations, `wrap on`/`wrap off`, refusals, watch/settings messages, reload failures, diff refusals). There is no read-only badge; a revision basis is read-only through its withheld actions and refused writes. The single `▴` / `▾` arrow toggle lives on the drawer header line with the tabs, not in the status bar.

---

## Graph Layout & Visual Encoding

The graph flows **top to bottom**:

- **Tail pins** run from a premise/support node at the top into a connector below it (`target → connector`).
- **Head pins** run from a connector at the top into a conclusion/dependent node below it (`connector → target`).
- **Back-edges and cycles** (where a target is not strictly below its source) loop outward around the side of the ranks so loops remain clearly visible and still carry an arrowhead at the destination.

### Grouped by Type (Default) vs Flow Layout

By default (`groupByType: true`) the graph uses the **grouped-by-type layout**; turning `group by type` off in the settings dialog (or setting `"groupByType": false` in `.deccy/settings.json`) switches back to the free **flow layout** described by the pins above.

In grouped mode:

- **Type groups**: Cards are grouped by their exact node `type`, with named types sorted ascending and a final `untyped` group holding untyped decisions and ghost cards. Each group has a very subtle fill and border derived from a small fixed type-accent palette (`storage`, `model`, `intent`, `non-contradiction`/`schema`, and a default accent), painted behind the cards and edges.
- **Group headers**: Every group is headed by a non-interactive label showing the type name and its member count (for example `text · 12`), so grouping is readable from the text alone, not from color alone. Headers never intercept clicks, drags, or panning.
- **Layout modes (`groupLayout`)**: Choose `lanes` or `clusters` with the two segmented buttons in the settings dialog. `lanes` (the default) draws disjoint vertical columns with aligned global-rank bands across lanes. `clusters` draws one compact box per type, with members packed in rows by ascending rank then id, and tiles the boxes in a balanced 2D grid (about `ceil(sqrt(n))` columns, row-major in type order). Both keep the same grouping keys, membership, and global ranks.
- **Global ranks**: Dependency ranks are still computed globally and flow top to bottom, so a card's position keeps its dependency depth regardless of its type group.
- **Orthogonal edges**: Edges are routed as right-angled polylines from source bottom-centre to target top-centre. In `lanes` they travel down from the source, across in the gap between ranks, and into the target through the gutter beside the source lane; in `clusters` they route around the packed boxes. Forward edges run from lower to higher rank, while back-edges and cycles loop outside every group. They carry the same colors, dashing, and arrowheads as flow edges; the arrowhead follows the final segment into the target.
- **No free dragging**: Cards cannot be repositioned by dragging in grouped mode — a press selects the card as usual, and dragging over a card pans the canvas; the automatic grouped placement always wins. Manual positions made in flow mode are kept in memory while grouped and are restored when you toggle back to flow.

Toggling `hide connectors`, `group by type`, or `lanes` ↔ `clusters` in the settings dialog rebuilds the layout; the graph refits when the view is in fit mode and keeps a manually pinned viewport otherwise. The toggles compose, so hidden connector types leave no group behind. Grouped rendering works the same under `hide connectors`, the Compare overlay, the accumulated diff view, and search/filter dimming.

### Stable Arrangement (Computed Once)

The arrangement of the whole graph — every card, lane/cluster, and edge — is computed once and cached for a displayed model and arrangement settings. Visibility-only changes show or hide cards, lanes, and edges from that fixed arrangement; they do not recalculate it:

- **Visibility only**: Expanding/collapsing a card, `expand all` / `collapse all`, search reveal/clear, and accumulated-diff marking of cards. Previously visible cards keep their exact positions, newly revealed cards appear at their precomputed positions, and collapsing hides cards without moving the rest.
- **Grouped layouts**: Existing lanes/clusters keep their rects when members are added; empty lanes/clusters are hidden; new lanes/clusters appear at their precomputed rects when their types become visible. Manual flow positions are still preserved but ignored in grouped mode, as before.
- **Recalculated on arrangement changes**: A model reload/structure change, the `hide connectors` toggle, the `group by type` / `lanes` ↔ `clusters` toggles, a manual card drag (flow mode), `reset` layout, or a different displayed model (a Compare `to` side or a historical replay focus).
- **Bounds still follow visibility**: Bounds, fit (`f`), and the fit centre are recomputed from the currently visible cards, even though those cards keep their fixed arrangement positions.

### Node Cards

Cards are drawn in front of edges and come in three shapes:

| Card Kind | Glyph | World Size | Description |
| --- | --- | --- | --- |
| **Decision** | — | `216 × 64` | Standard decision node. Top row shows the shortest unique ID prefix and, at its right end, a larger high-contrast `+` / `-` chip when the decision is expandable (no neighbour count); second row shows the title. No kind glyph and no other chips are painted on the card face. |
| **Connector** | — | `176 × 48` | Connector node linking tail premises to head conclusions. Can be hidden via Settings (`hide connectors`). |
| **Missing Target (Ghost)** | — | `160 × 40` | Dashed red outline rendered when a connector pins a node ID that does not exist on disk. Displays the abbreviated ID in red and the label `missing node`. |

#### Card Borders & Warnings

- **Default**: Cards use the base surface fill and a `1px` `theme.border` border (`#3f3f46`).
- **Selected**: The selected card gets a `1.5px` accent border (`#38bdf8`) and an accent-selected fill. Selection only changes the card face; no separate selection ring is drawn.
- **Search/filter spotlight**: Matching cards stay at full opacity while non-matching cards dim to `55%` opacity; search and filters paint no border or ring.
- **Hover**: Hovering opens the detail popover (below) without changing the card border.
- **Stale pins and drift**: These warnings paint no amber card border and no warning glyph or chip on the card face. Hazard text appears only as plain coloured status text in the hover popover and the inspector status strip.
  - Note: `repin all (n)` in the `actions ▾` menu counts the number of stale connectors.
- **Accumulated marks in normal view**: Cards marked added, changed or removed by the selected branches' accumulated diff get a solid coloured outer ring (`green`/`amber`/`red`) plus a mark-coloured `1px` card border; the inspector status strip names the mark as plain text (`+ added`, `~ changed`, `− removed`). Under an active overlay a selected marked card shows its `1.5px` accent border and accent-selected fill while the outer mark-coloured ring remains.

### Edges (Arrows)

In the flow layout edges are cubic Bézier curves; in the grouped-by-type layout they are orthogonal polylines through the inter-rank gaps and inter-lane gutters (see [Grouped by Type](#grouped-by-type-default-vs-flow-layout)). Either way they have filled arrowheads indicating direction:

| Edge Condition | Color | Line Style |
| --- | --- | --- |
| **Normal** | `theme.border` (`#3f3f46`) | Solid |
| **Unpinned** | Muted secondary text (`tok::theme(true).text_secondary`) | Dashed |
| **Stale** | Amber (`#fbbf24`) | Dashed |
| **Dangling** | Red (`#fb7185`) | Dashed |
| **Cycle** | Red (`#fb7185`) | Solid (or dashed if also stale/unpinned/dangling) |

When multiple conditions apply to the same edge, color priority from highest to lowest is: **Cycle / Dangling** (red) → **Stale** (amber) → **Unpinned** (muted) → **Normal**.

In the flow layout, when connectors are hidden and a condensed edge spans multiple ranks, the curve is rerouted around any intermediate visible card it would otherwise pass through; unobstructed condensed edges keep their direct Bézier routing.

### Diff Overlay (Compare and Accumulated View)

The canvas paints diff marks for whichever comparison is active: in the normal view the accumulated union across all selected history branches, or in Compare the explicit From/To result. In both cases marked real cards get a solid outer ring and marked edges are solid and thick in the mark's colour; card faces carry no mark chips or kind glyphs. Compare respects the current expansion state, with expansion controls disabled (the card `+` / `-` toggles are hidden and the context-menu expand toggle and `actions` expand/collapse rows are disabled); the normal view's accumulated marks always reveal their marked cards, including added and removed cards. Marked real cards also get a mark-coloured `1px` card border unless selected; a selected marked card uses the `1.5px` accent border and accent-selected fill, while the outer mark-coloured ring remains visible. Search and filters paint no ring — they only dim non-matching cards.

While a comparison overlay is answered, the canvas shows a quiet **colour key** — the plain labels `added`, `changed` and `removed` in green, amber and red at the top-left — and does not repeat count totals. The stale edge amber tint is suppressed under an answered overlay so amber means exclusively "changed"; stale pins and drift remain plain-text status lines in the inspector strip and hover popover, not card borders.

| Card / edge mark | Ring / edge colour | Border, title and edges |
| --- | --- | --- |
| `+ added` (exists only on the newer/`to` side) | Green (`theme::OK`, `#34d399`) | Solid green ring around the card; solid thick green edges. |
| `~ changed` | Amber (`theme::WARN`, `#fbbf24`) | Solid amber ring around the card; an edge whose pin was repinned is solid thick amber (a merely changed endpoint does not mark its edges). |
| `− removed` (exists only on the older/`from` side) | Red (`theme::DANGER`, `#fb7185`) | Solid red ring around the card and a red title; the ghost of the same ID is dropped while its card is displayed. Ghosts keep their dashed red outline + `missing node`. |
| Marked edge (priority Removed > Added > Changed) | Mark colour | Solid and thick whatever stale/unpinned/dangling flags say, arrowhead kept. Under `hide connectors` a condensed edge inherits a hidden connector's Removed/Added mark (or a pin change on it). |
| Unmarked stale edge under the overlay | `theme.border` (`#3f3f46`) | The stale amber tint is suppressed in diff view (outside diff mode stale edges stay amber and dashed); the stale dash pattern remains unless a mark overrides it. |

Unmarked cards dim to `25%` under the overlay unless they are in the selected node's neighbourhood, and edges dim with them (15% alpha when neither endpoint is marked, 45% when exactly one is, full strength when both endpoints are marked or either is removed). A marked card under the overlay stays full strength unless a search or filter misses (then it dims to `55%`); ghosts follow the same unmarked dim levels, their dashed stroke included. Marked cards in the normal view stay visible even when the default collapsed expansion would hide them, and removed cards can be selected and inspected just like working-tree cards. A revision basis disables the card command `validate store`; `open claims in editor` and `open rationale in editor` stay live (they open the working-tree files), as do `copy id` and `centre on card`; see [Revision Basis](diff-view.md#revision-basis) and [History Overlay](history-view.md).

### Hover Popovers

Hovering the cursor over any real node card opens a `320px` popover anchored to the right of the card containing details that may be clipped on the card face:

- Full node title, large (wrapped inside the popover width)
- The node's short ID in accent monospace beside the literal kind `decision` or `connector` in muted monospace (not the node's `type` string)
- One optional warnings line with `stale <n>`, `drift <n>`, `unpinned <n>` and/or `dangling <n>` joined by ` · ` in amber, including only counts greater than zero

The popover shows no digest, node id, finding count or finding lines. It is suppressed while a context menu is open; ghost cards do not have hover popovers, and no popover opens while you are dragging a card, drawing a marquee or panning the graph.

---

## Navigating & Arranging the Graph

### Panning and Zooming

- **Pan with Mouse**: Click and drag empty space on the graph canvas (without the platform modifier; platform-drag draws a marquee on the working tree).
- **Pan with Wheel / Trackpad**: Hold `Shift` while scrolling, or perform a purely horizontal scroll gesture.
- **Zoom**: Scroll the mouse wheel or trackpad vertically over the graph. Scrolling up (away from you) zooms in; scrolling down zooms out. Zooming is anchored at the cursor when the cursor is inside the graph pane, or at the pane centre otherwise. Zoom-in is unbounded. Zoom-out stops at a looser floor slightly beyond fit-to-pane (about 0.8× the fit-to-pane ratio), so the view can shrink a little past the whole graph but never disappears; manual zoom never snaps or re-centres the viewport, and repeated zoom-out at the floor does nothing. Press `f` to fit the visible graph exactly and centred.
- **Fit to Pane (`f`)**: Press `f` at any time to zoom and pan so the entire **visible** graph fits centered inside the current graph pane. Fit always uses the raw pane-to-graph ratio, so the whole visible graph fits for any pane size, however large or small.
- **Centre on Node (`Enter`)**: With a node selected (and search inactive), press `Enter` — or right-click any card and choose `centre on card` — to pan the selected card to the center of the pane without changing your current zoom level.

### Selecting Nodes & Neighbourhood Spotlight

- **Mouse Selection**: Left-click any node card to select it. Clicking a card selects it without copying its ID. Platform-click (`⌘`-click on macOS, `Ctrl`-click on Linux/Windows) toggles a card in the multi-node selection, platform-drag draws a marquee from empty canvas or over a card to add every intersecting visible real card to the selection, and `Shift`-click extends the selection over the visible store-order range from the anchor to the clicked card. A platform-click on empty canvas is a no-op. Multi-selection feeds the `ask agent (N)…` item in the graph card right-click context menu, which is offered only on a working-tree basis (absent on a revision basis).
- **Keyboard Selection (`j` / `k` or `↓` / `↑`)**: Steps forward (`j` / `↓`) or backward (`k` / `↑`) through the **visible** real nodes in store order (visible decisions sorted by ID, followed by visible connectors sorted by ID), wrapping around at the ends. Collapsed-away nodes are skipped, as are connectors when `hide connectors` is enabled.
- **Deselecting**: Click empty space on the graph canvas, or press `Esc` when no modal, menu, or search is active.
- **Neighbourhood Dimming**: Outside an active diff overlay, while a node is selected, only that node and its directly connected neighbours (plus the edges between them) remain at full opacity; all other cards, ghosts and edges dim at diff-overlay strength (`25%` card opacity, `15%` edge alpha — the same as an unmarked card in the diff overlay). Search/filter misses with no selection dim only the cards, to `55%` (edges are not dimmed by search/filter). Under an overlay marked cards stay bright (generic causes dim them only to `55%`) and unmarked ones drop to `25%` instead (see [Diff Overlay](#diff-overlay-compare-and-accumulated-view)). When `hide connectors` is enabled, nodes linked through a hidden connector are treated as visible neighbours and remain bright.

### Expanding & Collapsing Decisions

The graph is **view-only expandable**: expanding and collapsing changes only what is shown, never the store. It is session-only state — preserved across reloads for decision IDs that still exist, pruned when an ID disappears, never written to settings or the store, and reset to the collapsed default on restart. There are no keyboard shortcuts for it.

- **Default (collapsed) view**: Only top-level decisions are visible — decisions with no incoming premise→conclusion decision link. A component or cycle with no top-level member (for example a pure cycle) seeds its lowest-ID decision instead, so every part of the graph has a starting card. Accumulated-diff marked cards from selected history branches are always included on top of this visibility rule.
- **`+` / `-` on the card**: An expandable decision card shows `+` (collapsed) or `-` (expanded) as a larger high-contrast chip (bigger hit box and glyph) at the right side/end of its top row, with no neighbour count. A decision is expandable only when it has a directly connected decision or ghost leaf. Clicking the sign toggles that card; it does not select the card, start a drag, or open a menu. The card's right-click context menu offers the same toggle as a single `expand`/`collapse` item (disabled when not applicable or while Compare is open), and the `actions ▾` popover (top toolbar) has `expand all` and `collapse all` rows; `collapse all` returns to the default top-level view. In Compare the `+` / `-` signs are hidden and all of these controls are disabled (see [Diff Overlay](#diff-overlay-compare-and-accumulated-view)).
- **What expanding reveals**: The card's **direct neighbours in both directions** — its premises and its conclusions — reached through connector chains (a premise→conclusion link may pass through zero or more connectors). **Co-premises** of one connector are not direct neighbours and are not revealed. Connectors are not independently expandable: a visible connector appears only on a link between two visible decisions (or between an expanded decision and a revealed ghost), and `hide connectors` condenses those links exactly as before. Ghosts (missing targets) are **leaves**: they appear only when an adjacent decision is expanded, and never expand further.
- **What collapsing hides**: Only that decision's own reveal contribution. A shared neighbour stays visible if another visible, expanded decision also reaches it, and the collapsed card itself always stays visible. Hidden descendants remember their own expanded/collapsed state, so re-expanding restores them as they were. Cycles terminate rather than looping forever.
- **Accumulative expansion**: Toggling one card changes only its own expansion flag — other expanded flags are not discarded (a shared neighbour therefore stays visible while any visible, expanded card still reaches it, as before). Manual expand/collapse during an active search is likewise preserved across search-query refreshes: it is mirrored into the pre-search base that each refresh builds on, and `expand all` / `collapse all` during search do the same.
- **Viewport**: Toggling a card anchors it — the view pans so the card stays at the same screen position, with no refit. Press `f` to fit the currently visible graph.
- **Search reveal**: While a search query is active, hidden matches are temporarily revealed (see the Search section below). Clearing the search restores the pre-search expansion for unrelated search-only reveals. The selected node is the exception: it remains selected, visible and open — its reveal path stays expanded, and its own expansion flag made during search is kept (a root or already-visible selection is untouched).
- **Compare**: Respects the current expansion state — the same visible graph as the working graph, plus diff marks/overlay on the visible nodes — with expansion controls disabled; removed cards not reachable under the current expansion are not shown, so expand the roots before entering Compare to inspect hidden parts. Leaving Compare leaves your expansion state as it was (see [Diff Overlay](#diff-overlay-compare-and-accumulated-view)).
- **Stable positions**: Expanding and collapsing only show or hide cards, lanes/clusters, and edges from the cached fixed arrangement (see [Stable Arrangement](#stable-arrangement-computed-once)) — revealed cards take their precomputed positions and the rest do not move.
- **Visible-only consequences**: Every layout — flow, grouped `lanes`, and grouped `clusters` — draws only the visible cards, groups/lanes, and edges, filtered from the full arrangement (manual flow positions are preserved by ID for when a card reappears). Selection, `j`/`k` navigation, marquee and `Shift`-click ranges, the `ask agent` selection, and context menus likewise only see visible real nodes; collapsing a card drops any selection that is no longer visible (clearing a search instead keeps the selected node visible/open, as above).

### Moving Cards & Resetting Layout

Free card dragging is a **flow-layout-only** feature: in grouped-by-type mode (the default) a card press selects the card, dragging a card pans the canvas rather than moving the card, and the lane placement always wins.

- **Drag a Card (flow layout only)**: With `group by type` turned off, click and drag any node card to reposition it. The dragged card moves in place with the pointer but is not z-lifted or reordered above other cards; its edge routes update incrementally while it moves. On release the full arrangement is recalculated with the new manual position (a drag is an arrangement change); by contrast, expanding/collapsing does not recalculate it (see [Stable Arrangement](#stable-arrangement-computed-once)).
- **Persistence Across Reloads**: Manual card positions are kept in memory across automatic file-watcher reloads and manual reloads (`r`) for as long as the node ID remains in the store. While grouped mode is on they are preserved but ignored, and toggling back to flow restores them.
- **Reset Layout**: Moving any card reveals a `reset` button on the right side of the top toolbar. Clicking `reset` discards all manual card positions, recalculates the automatic arrangement for the active mode, and refits the graph to the pane.

---

## Search & Spotlight Filters

Search and filters both use **spotlight semantics**: they highlight matching cards and dim non-matching cards to `55%` opacity. Filters only dim the currently visible cards. Search additionally **temporarily reveals hidden matches** (see below), preserves manual expand/collapse made during the search, and on clearing restores the pre-search expansion except for the selected node (see [Expanding & Collapsing Decisions](#expanding--collapsing-decisions)).

### Searching (`/`)

1. Press `/` or click the `search` field in the toolbar to focus the search input.
2. Type a query. Search performs a **case-insensitive substring match** across every node's:
   - Full 32-character ID
   - Title
   - `type` (`kind_type`)
   - Claimed file paths
   *(Note: Rationale is not searched, and ghost cards never match a non-empty search query.)*
3. Matching cards stay bright while non-matching cards dim to `55%` opacity; no match border or ring is painted. A match hidden by collapsing is **temporarily revealed** for the duration of the query, built on your pre-search expansion. Manual expand/collapse during the search updates that base, so it survives later query edits/refreshes instead of being discarded with the temporary reveal.
4. Press `Enter` to select the next matching node (wrapping around in store order over the revealed matches).
5. **Leaving Search vs. Clearing Search**:
   - Clicking a card, the graph canvas, or another panel blurs the search input so single-key graph shortcuts (`f`, `j`, `k`, `r`, `v`) work again, while **keeping your search query, its spotlight, and any temporary reveal active**.
   - Pressing `Esc` (or clearing the query) clears the search, exits search mode completely, and **restores the pre-search expansion** — except that the selected node remains selected, visible and open, with its reveal path expanded and any own expansion flag made during search kept; a root/already-visible selection is untouched. Unrelated search-only reveals are dropped.

### Spotlight Filters (`filters ▾`)

Click the `filters ▾` button in the toolbar to open the filters popover. It owns only the spotlight filters (`stale`, `drift`, `problems`, and `clear filters`); layout toggles such as `hide connectors`, `group by type` and `lanes`/`clusters` live in the settings dialog.

- **`stale`**: Matches connectors with one or more stale pins (`stale > 0`).
- **`drift`**: Matches nodes with one or more drifted claims (`drift > 0`).
- **`problems`**: Matches nodes that own one or more structural validation problems (`validate` errors such as broken records, cycles, dangling pins, unpinned connectors, or missing claims/rationales).

Filter behavior:
- Filters spotlight only the currently visible cards; they do not reveal collapsed-away decisions (use search, or expand, to reveal those).
- Checking a box toggles that filter immediately without closing the popover, so you can toggle multiple filters at once.
- When multiple filters are active, they combine as a **union (OR)**: any node matching at least one checked filter stays bright, and all other nodes (plus ghosts) dim.
- While any filter is active, the toolbar button turns accent blue and shows the active count (for example `filters (1) ▾`).
- Close the filters popover by clicking outside it or pressing `Esc`; `clear filters` resets all three checkboxes.
