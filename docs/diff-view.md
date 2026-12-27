# Compare (Diff View)

Compare is the explicit two-side A/B tool for inspecting what `deccy diff` finds between two store snapshots. Either side can be the working tree or a revision. It is not the normal history view: the graph's normal view already shows the accumulated diff of the selected history branches, while Compare gives you full control over arbitrary From and To sides. No record is written, no structural action is added, and the `deccy` CLI remains the only writer.

Compare shares the single left **overlay slot** over the full-width graph with the [history overlay](history-view.md) and the [conflict list](conflicts.md). It floats over the canvas without shifting the graph, and it reuses the shared **VCS graph** component for its history rows and lane gutters. Compare and conflict mode are **mutually exclusive**: opening one closes the other.

---

## Entering, Leaving and Controls

- Press **`d`** in graph view, or click **`diff`** in the toolbar (tooltip `toggle compare`), to open or close Compare. `d` keeps its typing meaning in the search field, the built-in editor and the terminal.
- Compare and conflict mode alternate in the shared overlay slot. Opening conflict mode (`c` or the toolbar **`conflicts N`** indicator, shown when `N > 0` or conflict mode is active) closes Compare and its text-diff viewer first; opening Compare closes conflict mode and its workspace first. The history overlay returns when either closes if it was open.
- In the Compare overlay, the header shows the `diff` title with **`↻`** (refresh/relist and recompute; accessible label `refresh compare`) and **`✕`** (close Compare; label `close compare`). Below it are two stacked side selectors: **`From · <label>`** and **`To · <label>`**, with **`⇄`** (swap; label `swap compare sides`) beside From. Clicking a side selector arms its relocation marker; while armed the line under the selectors reads `relocating from marker — click a change` or `relocating to marker — click a change`; clicking the same selector again disarms it.
- Leaving Compare with `d`, the toolbar `diff` button, or the overlay `✕` restores the working-tree model, drops a selection that named a card only Compare had, cancels in-flight compute or text loads, clears the centre text-diff viewer, and returns to the history overlay.
- `Esc` with the centre text-diff viewer open closes the viewer first (after any open editor); it does not leave Compare or clear the selection. A second `Esc` follows the normal [Escape priority](shortcuts.md#escape-key-priority).
- Choosing a side, clicking `↻` or entering/leaving Compare rebuilds the arrangement for the changed displayed model. Fit mode refits the new bounds; a manually pinned zoom/pan is preserved. The same-side controls never rewrite the history overlay's branch selection or replay handles.

## History Half

The top half of the Compare overlay is the history list (a bounded `220px` scroll area) using the shared **VCS graph** component:

- The pinned **`working tree`** row at the top (for git and non-jj backends, even with no repository) plus one row per revision, newest first, from a read-only `jj log -r all()` (`--ignore-working-copy`, so the working copy is never snapshotted) or `git log --all`, with no revision cap. Under jj there is no separate working-tree row; the `@` row is the working-copy position.
- Each revision row paints the same lane gutter as the history overlay: through lanes, converging/branching curves, a dot and the cycling lane palette; the 8-character change id (jj) or commit id, and the first description line (`(no description)` when blank). Compare shows no replay sliders, replay handles, base markers or branch-selection labels.
- Rows matching the current From or To revision receive the accent-selected fill. While the list loads it says `listing revisions…`; a listing failure paints the VCS tool's refusal in red; with no revisions the history area says `no revisions`. The working-tree row remains usable.
- Clicking a row while a marker is armed relocates that marker and recomputes; the marker then disarms. With **no marker armed**, clicking a revision row previews that change: From becomes the revision's first parent and To becomes the revision (a root change with no parent falls back to the working tree as From). Clicking the working-tree row previews the current head (or jj's `@` change) as From against the working tree as To.
- A fresh Compare session resolves its default From side once: the first parent of `HEAD`, or the merge base of the first two parents for a merge. With no repository, no parent, or a refusal while inspecting them, From falls back to the working tree. To starts as the working tree. Asking for a revision side without a repository is refused with `no .jj or .git with jj or git on PATH: a revision side cannot be read`.

## The Changelist

### Status and Impact

The changelist fills the lower half of the overlay (its own scroll area). At its top:

- an error/refusal in red replaces everything else; otherwise
- while a compute is pending with no prior result, it says `computing diff…` in muted text, and the centre graph shows the same muted `computing diff…` note instead of an empty-store state while a revision basis has no answered snapshot yet;
- with no comparison yet it says `no comparison yet`;
- with an answered result it shows a counts row: the added, removed and changed totals in green, red and amber.

Directly beneath the counts are impact rows, one per category with a delta in this order: `stale`, `dangling`, `collisions`, `cycles`, `orphans`. Each row reads `<label> +<introduced> −<resolved>`, for example `stale +1 −1`; a category with no change has no row. A row is clickable when all its deltas name the same node and that node is in the displayed graph, and selects that node.

### Node Sections and Details

Below the overview are the **`added`**, **`removed`** and **`changed`** sections (only non-empty sections are drawn), each with one row per node. The row's `+`/`~`/`−` marker and 8-character ID take the mark's colour (green/red/amber); a removed row's title is red. Node rows always use a transparent fill (hover and press washes only), so selection does not fill the row; selecting one pins its `Changes · <id8>` section below.

- Each row shows the ID, the title (or `(not in the displayed graph)` when the displayed model lacks it), `<kind> · <type>`, and — for changed nodes — a one-line summary of the changed facts in record order: kind, type, title, rationale, rationale byte counts, claims (`claims +1 ~1 −0`) and pins (`pins +0 ~1 −0`) with zero-count parts omitted.
- A row whose node is in the displayed graph selects that node on click (`select_marked`); a row for an ID absent from the working tree also carries the muted note `not in the working tree`. Rows for nodes not in the displayed graph — for example a connector hidden by `hide connectors`, or a removed card not reachable under the current expansion — are inert.
- Selecting a marked node pins a **`Changes · <id8>`** section in its own scroll area below the node sections (or below a divider). It shows `no recorded change` if the selected node is not marked. For a changed node it lists one line per changed fact: the abbreviated `digest <from> → <to>`, then field rows such as `kind`, `type`, `title "Before" → "After"` and `rationale "<old>" → "<new>"`, followed by `rationale <N> → <M> bytes`, claim rows (`claim + <path> <hash>`, `claim − …`, `claim ~ <from> → <to>`), and pin rows (`pin +/−/~ <head|tail> <id8> …`). Added and removed nodes show `added <kind> · <type>` / `removed <kind> · <type>`, their `rationale` row when a pointer exists, and one claim row per recorded claim (`claim + <path> <hash>` for added, `claim − <path> <hash>` for removed).

### Text Diffs in the Centre Viewer

The clickable content-bearing fact rows in **`Changes · <id8>`** — rationale rows and every claim row — open a text diff in the **centre** text-diff viewer, replacing the graph while the overlay stays in place. Clicking the already-open row toggles the viewer closed; the header `✕` or `Esc` closes it too. An open dirty editor refuses the viewer with `unsaved changes: save or close the editor first`; opening a real editor clears the viewer.

- Loads are lazy and start when a fact is opened. While loading, the viewer says `loading diff…`. A second diff opened while one is in flight queues behind it; closing the viewer drops a still-queued key, while an in-flight load may finish and cache its answer.
- The header has two compact rows: the fact title (`rationale` or the claim path) with the close `✕` button, then the `from → to` side labels with a `wrap off`/`wrap on` button.
- `⌥z` / `Alt+Z` toggles wrapping while the viewer is open. Wrapping off keeps long lines on one line and scrolls both horizontally and vertically; wrapping on constrains rows to the pane width and scrolls vertically. A wrapped row keeps its line-number/marker gutter as a fixed non-wrapping column and wraps only the content beside it, so continuation lines align under the content. Long lines are clipped inside the viewer rather than painting under the rest of the window.
- The body is a **full-file** unified diff, not hunk-truncated: every unchanged line is shown as context with both old and new line numbers, no hunk headers are printed, and the gutter carries `old | new` numbers plus a `+`, `−` or space marker. Added rows are tinted green (`#34d399`) and removed rows red (`#fb7185`) in monospace.
- Rationale bytes come from the answered comparison's two snapshots; claim bytes are read from both sides of the answered comparison through the capped reader, so a `to` revision's bytes come from the VCS rather than from a working-tree file. A claim path absent on one side is read as empty content, so a newly added or deleted file shows all added or all removed lines; other read failures (symlink, over-cap, conflict, missing repository) refuse in red in the viewer.
- Binary or over-limit sides show one muted line instead of a diff: `binary content differs (<N> → <M> bytes)` for non-UTF-8 bytes, or `too large to diff (<N> → <M> bytes); the text-diff ceiling is 1048576 bytes` when a side exceeds a cap. A failed text load paints its refusal in red in the viewer.

The caps are **1 MiB** (`1,048,576` bytes) and **5,000 lines per side**, measured with the same line tokenizer the differ uses (LF, CRLF and lone CR each end a line). Working-tree file reads are capped from metadata before reading; revision-side bytes are checked after the VCS returns them.

## Graph Overlay

While an answered comparison is displayed, the canvas shows the `to` side's graph — the working tree when To is `working tree`, or the revision snapshot when To is a revision — under the current expansion state: the same visible graph as the working graph, plus diff marks/overlay on visible nodes. A card that exists only on the `from` side is backfilled as a removed card and shown only when reachable under that expansion; expand the roots before entering Compare to inspect hidden parts. Expansion controls remain disabled in Compare: the card `+` / `-` signs are hidden, and the context menu's expand toggle and the `actions` menu's `expand all` / `collapse all` rows are disabled. Leaving Compare restores your expansion state unchanged.

Marks come from deccy's graph diff: marked real cards carry a solid outer ring, and marked edges are solid and thick, both in the mark's colour. Card faces carry no mark chips and no kind glyphs (short id + title only). The canvas legend is a quiet **colour key** — plain `added`, `changed` and `removed` labels at the top-left — with no count totals. In Compare amber means exclusively "changed": the stale edge tint is suppressed under an answered overlay, while stale pins and drift remain plain-text status lines in the inspector and hover popover (never card borders).

| Encoding | Meaning | Painted as |
| --- | --- | --- |
| `+ added` | ID present only on the `to` side | Solid green ring (`theme::OK`) around the card; solid thick green edges. |
| `~ changed` | ID on both sides with a changed fact | Solid amber ring (`theme::WARN`) around the card; an edge whose pin was repinned is solid thick amber (a merely changed endpoint does not mark its edges). |
| `− removed` | ID present only on the `from` side | Solid red ring (`theme::DANGER`) around the card and a red title; the ghost of the same ID is dropped while its card is displayed. |
| Marked edge | A removed/added pin or endpoint, or a repinned pin; priority Removed > Added > Changed | Solid thick line in the mark colour whatever stale/unpinned/dangling flags say. Under `hide connectors` a condensed edge inherits a Removed/Added mark of a hidden connector on its path (or a pin change on it), at the same priority. |
| Removed card outline | The solid red ring above | Replaces the dashed outline; ghosts keep their dashed red outline + `missing node`. |
| Unmarked node | No difference in the comparison | Dimmed to 25% opacity under the overlay, unless it is in the selected node's neighbourhood. Edges scale too: 15% alpha when neither endpoint is marked, 45% when exactly one is, full when both are or either endpoint is removed. A marked node under the overlay stays full strength unless a search or filter misses (then 55%). |
| Ghost | A dangling pin target, never a markable ID | Dimmed like an unmarked node under the overlay (25%, including its dashed stroke), 55% for generic causes. |

Marked real cards also get a mark-coloured `1px` card border unless selected; a selected marked card uses the `1.5px` accent border and accent-selected fill while the outer mark-coloured ring remains. Search and filters paint no ring — they only dim non-matching cards to `55%` opacity. Visible removed cards can be selected from the canvas or their changelist row and inspected in `Details`; their claim and rationale paths can be missing on the displayed side, resolve against the store root, and display `could not read …` when unavailable.

### Revision Basis

When the answered `to` side is a revision, the canvas is built from that revision's snapshot (`Model::from_snapshot`); no working-tree file is read for it. Derived reports and status categories — `stale`, `unpinned`, `dangling`, `cycles`, `orphans`, `no-rationale` and `collisions` — are still shown, but a revision has no working tree to hash or validate, so there are no `validate` problem findings.

While a revision basis is displayed:

- The `actions ▾` menu has no action rows (and no description note). The `expand all` / `collapse all` rows remain in the menu (disabled while Compare is open).
- The editor still opens from a claim row's `open in editor` context-menu item, a card's `open claims in editor` / `open rationale in editor` context-menu items (and from the editor when already open). On a revision basis, left-clicking a claim path in `Details` and the `Rationale` tab's `edit` button open the claim/rationale content diff in the centre viewer instead of the editor; the card and claim context menus open the working-tree file. Saving writes the working-tree file and reloads/recomputes the comparison; it never alters the revision. Displayed rationale comes from the comparison's snapshot (the `to` side, or the `from` side for a removed card).
- The card context menu omits `ask agent` on a revision basis (and offers it on a working-tree basis, including a working-tree comparison); it also disables `validate store` on a revision basis. `copy id`, `centre on card`, and the two editor items still work; `expand`/`collapse` is disabled while Compare is open.
- The toolbar's reload and settings icons stay usable. Leaving Compare with `d`, the toolbar `diff` button, or the overlay `✕` restores the working-tree model and every affordance.

Entering or leaving Compare, choosing a side, and clicking `↻`/`✕` rebuild the arrangement when the displayed model changes; fit mode refits it and a manually pinned camera stays where it is. A store reload recomputes the live comparison while keeping the displayed basis, zoom and pan. Search, spotlight filters and neighbourhood dimming keep working over the overlaid graph; see [Interface & Graph Navigation](interface-and-graph.md#diff-overlay-compare-and-accumulated-view).

## Failures

- A compute refusal replaces the changelist with the refusal in red, puts the same text in the bottom status notice, opens the drawer and appends a **`diff`** entry to `Outputs` (no argv, no exit code, the refusal as stderr). A later successful recompute clears that notice without disturbing unrelated notices; stale answers write nothing.
- While the compute runs, the status bar shows `computing diff` below any running-action status.
- A revision-listing failure is shown in red in the history half; a failed text load is shown in red in the centre viewer.
- A failed store reload leaves a live comparison alone; see [Configuration & Live Reloading](configuration.md#error-recovery-on-reload-refusal).

## Limits

- Compare itself only reads: it writes no record and runs no structural action (the editor, when opened from a claim or rationale path, edits the working-tree file on disk as usual; conflict resolution is a separate mode with its own explicit writes — see [Conflicts](conflicts.md)). There is no merge UI, no general VCS log browsing beyond the history graph, and no side-by-side text diff view.
- Without a repository neither side can read a revision: From falls back to the working tree, so the first comparison compares the store with itself.
- A revision basis withholds the working-tree-only actions (`validate`, `repin`, `refresh claims`); editor entrypoints stay live and open working-tree files (see [Revision Basis](#revision-basis)).
- A revision side with no `.deccy/nodes`, or a working tree with a stray file in `.deccy/nodes`, is refused with the loader's own refusal — the GUI does not invent an explanation.
- Only text within the byte and line caps is diffed; over-cap rationale or claim sides produce `too large to diff (…)` or a refusal, and binary bytes produce `binary content differs (…)`. There is no free-text revision field: sides are picked from the history rows (working tree or one of the listed revisions).
