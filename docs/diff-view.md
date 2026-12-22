# Diff View

Diff mode is a read-only view of what `deccy diff` found between two sides of a store. Either side
can be the working tree or a revision; the canvas draws the same visible graph as the working
graph under the current expansion state, plus diff marks/overlay on the visible nodes (cards
for nodes that exist only on the `from` side appear only when reachable under that expansion).
A left pane — visible only in diff mode — picks the two sides
from a graph of the repository's recent revisions (top half) and lists impact and
added/removed/changed nodes (bottom half); a node's rationale or claim text diff opens in the centre
pane, replacing the graph until it is closed. No record is written and no structural action is added: the `deccy` CLI
remains the only writer, and the top bar's `actions` dropdown remains the place for `validate`, `repin` and
`refresh claims` when the canvas shows the working tree.

---

## Entering and Leaving Diff Mode

- Press **`d`** in graph view, or click **`diff`** in the toolbar (tooltip `Toggle diff mode (d — graph view)`). `d` keeps its typing meaning in the search field, built-in editor and terminal.
- Diff mode and [conflict mode](conflicts.md#entering-and-leaving-conflict-mode) are **mutually exclusive** and reuse the same left pane (with the conflict workspace in the centre pane): entering conflict mode (`c`, the toolbar `conflicts N` button, or the `actions` menu's `conflicts (N)` row) closes diff mode and its text-diff viewer first, and entering diff mode closes conflict mode and its workspace first.
- Entering opens the **left pane** (300px, resizable) beside the graph and starts a comparison, and lists the repository's recent revisions for the history half. The first request compares the default `from` side described below against the working tree. While it runs, the changelist says `computing diff…` and the bottom feedback bar says `computing diff…`. The right rail keeps only its `Details` and `Rationale` tabs; entering diff mode does not change the rail tab.
- Leave diff mode with `d` again, the toolbar `diff` button, or the **`✕`** button beside the history `From`/`To` toggle (tooltip `Leave diff mode`). Closing restores the working-tree model, drops a selection that named a card only the overlay had, cancels any compute or text-diff load still in flight, and clears the centre text-diff viewer.
- **`Esc`** with the centre text-diff viewer open closes the viewer first (after any open editor); it does not leave diff mode or clear the selection. A second `Esc` follows the normal [Escape priority](shortcuts.md#escape-key-priority).
- Entering, leaving, choosing a side and clicking `↻` all refit the graph viewport. That refit is viewport-only over the currently visible cards; diff enter/leave by itself does not recalculate the arrangement — when the visible set changes it only shows/hides cards, lanes/clusters, and edges from the fixed arrangement, so cards that stay visible keep their exact positions (see [Stable Arrangement](interface-and-graph.md#stable-arrangement-computed-once)). A store reload recomputes a live comparison but never refits; see [Graph Overlay](#graph-overlay).

## Sides, History and the Left Pane

Beside the history `From`/`To` toggle sit three icon buttons: **`⇄`** swaps the two sides (tooltip
`Swap the two sides of the comparison`), **`↻`** recomputes and relists the history (tooltip
`Recompute the comparison`), and **`✕`** leaves diff mode (tooltip `Leave diff mode`). `swap` does
not change which marker (if any) the history rows are relocating.

The pane splits vertically into two resizable halves. The top half is the VCS history; the bottom
half is the [changelist](#the-changelist).

A fresh session resolves its default `from` side once: the first parent of `HEAD`, or the merge
base of the first two parents for a merge. With no repository, no parent, or a refusal while
inspecting them, the base is the working tree. The `to` side starts as the working tree; choosing
a revision there makes it the graph the canvas shows once the comparison lands.

History is listed automatically on entering diff mode (and again on `↻`): the **full graph**
from a read-only `jj log -r all()` (`--ignore-working-copy`, so the working copy is never
snapshotted) or `git log --all`, newest first, with no revision cap. A **`From`/`To`** toggle pair above the history arms one
marker for relocation — while a marker is armed, a line under the toggle says `relocating from
marker — click a change` (or `to`); with no marker armed it paints nothing. It starts with no
marker armed; clicking the armed toggle again disarms it. Rows are:

- The pinned **`working tree`** row at the top, above the revision graph — except under jj,
  where the working tree is the active change itself, so there is no separate row for it.
- One row per listed revision, newest first, showing the revision graph as a single continuous
  drawing behind the rows (one lane per branch, coloured from the accent/ok/warn/purple cycle):
  a lane runs unbroken through every row it crosses, a branch leaves its dot on a cubic curve
  that lands travelling down the lane it claims, and converging branches curve into their
  shared dot the same way — the rows stack edge to edge, so there are no gaps or per-row
  breaks in the lines. The 8-character id — the jj **change id** when
  jj supplied one, otherwise the commit id — and its first description line (`(no description)`
  when blank). There is no `@`/`HEAD` gutter marker and no `F`/`T` chip: the whole row is
  highlighted instead. A row that is the `from` side is tinted accent blue, the `to` side
  purple (a row that is both stays purple), and an unassigned working-copy/working-tree row
  green; `from`/`to` wins over the working-copy tint.

Hovering a history row shows a small tooltip with its title and short ids only (the 8-character
change id when jj supplied one, then the 8-character commit id); the working-tree row shows
`working tree`. Clicking a row pins that same tooltip: it survives the pointer leaving, repaints
and recomputes, and is dismissed by clicking the row again, clicking another row (which switches
the pin), clicking elsewhere, `Esc` (without leaving diff mode), or leaving diff mode. While a row
is pinned its hover tooltip is suppressed. The click still performs its usual side assignment or
preview.

Clicking a row while a marker is armed relocates that marker to the row (the working-tree row
relocates it to the working tree) and recomputes; the marker is then disarmed, so the next click
previews. With **no marker armed**, clicking a row previews that change's edits: the comparison
becomes the change's first parent against the change itself (a root change has no parent and
changes nothing). Clicking the working-tree row with no marker armed previews the working tree
against the previous change — `HEAD` for git; under jj there is no working-tree row, and
clicking the `@` row previews the active change against its parent, which is the same thing.

While the list loads, the history half says `listing revisions…`; a listing failure paints the VCS
tool's own refusal in red in the history half, and the working-tree row stays usable. With no VCS
backend there is nothing to list beyond the working-tree row and a muted `no revisions` note.

With no repository there is no revision side to read: `from` falls back to the working tree, so the
first comparison is a working-tree self-comparison. Asking for a revision on either side without a
repository is refused with `no .jj or .git with jj or git on PATH: a revision side cannot be read`.

## The Changelist

### Status and Impact

The overview at the top of the changelist shows, in order of precedence, a refusal in red,
`computing diff…` while a compute is pending, or deccy's own three counts (added in green, removed
in red, changed in accent blue):

```text
+N added · −N removed · ~N changed
```

When diff mode is off the line says `diff mode is off` in muted text. A refusal paints its own text
in red, and `computing diff…` is muted while a compute is pending. The string
`no comparison yet: cannot load this text diff` belongs to a text-diff toggle whose load could not
be built, not to this status line.

Directly beneath the counts, merged into the same overview, are the impact rows: one per category
with a delta, in this order: `stale`, `dangling`, `collisions`, `cycles`, `orphans`. Each row reads
`<label> +<introduced> −<resolved>`, for example `stale +1 −1`; a category with no change has no
row. A row is clickable when all of its deltas name the same node and that node is in the displayed
graph, and selects that node.

### Node Sections and Details

Below the overview, the changelist paints **`added N`**, **`removed N`** and **`changed N`** sections,
each with one row per node. Marker and id take the mark's colour (green/red/blue); a removed row's
title is red; the selected node's row fills with the selection colour:

- The row's marker is `+`, `−` or `~`, followed by an 8-character ID, the title, `<kind> · <type>`,
  and — for changed nodes — a one-line summary of the changed facts, in record order (kind, type,
  title, rationale), then rationale, claims and pins, with terms such as `claims +1 ~1` and `pins −1`
  omitted when that part did not change.
- A row whose node is in the displayed graph selects that node on click. A row for an ID that is
  absent from the working tree also carries the muted note `not in the working tree`.
  Rows for nodes absent from the displayed graph — for example a connector hidden by
  `hide connectors`, or a node (including a removed card) not reachable under the current
  expansion — are inert. Expand the roots before entering diff mode to inspect hidden parts.
- Selecting a marked node pins a **`Changes · <id8>`** section in its own scroll sub-block at the
  bottom of the changelist half. For a changed node it lists one line
  per changed fact: the abbreviated `digest <from> → <to>`, then field changes such as
  `title "Before" → "After"` and `rationale "<old>" → "<new>"`, `rationale <N> → <M> bytes`, claim rows
  (`claim + <path> <hash>`, `claim − …`, `claim ~ …`) and pin rows (`pin +/−/~ <end> <id8> …`).
  Added and removed nodes show `added <kind> · <type>` or `removed <kind> · <type>`, then their
  `rationale 0 → <N> bytes` / `rationale <N> → 0 bytes` line when they carry rationale, and one claim row per
  recorded claim (`claim + <path> <hash>` for added, `claim − <path> <hash>` for removed).

### Text Diffs in the Centre Pane

The content-bearing fact lines in the **`Changes · <id8>`** section are clickable instead of
having separate buttons: any rationale fact row whose two sides hold different rationale content
(a changed node's `rationale` row or moved-`rationale` field row, and an added or removed node's
`rationale` row, whose absent side is empty) and every claim fact row (`claim +`, `claim −`,
`claim ~`, including each claim of an added or removed node). Clicking a line opens that diff in
the **centre pane**, replacing the graph (an open editor still wins over the viewer, and a dirty
editor refuses the viewer with `unsaved changes: save or close the editor first`; opening a real
editor clears the viewer); clicking the open line again closes the viewer, as does the header's
`✕` button or `Esc`. The open line is highlighted. The viewer's header names the path (or
`rationale`), the `from → to` sides, a `wrap off`/`wrap on` toggle, and the `✕` close button;
`⌥z`/`Alt+Z` toggles wrapping while the viewer is open. Long lines without wrapping scroll
horizontally inside the centre pane and are clipped there rather than painting under the right
rail. Rationale bytes come from the answered comparison's two snapshots; claim bytes are read
from both sides of the answered comparison through the capped reader, so a `to` revision's bytes
come from the VCS rather than from a working-tree file, and a pending recompute's newer request
cannot leak the latest revision into the displayed comparison's facts. A claim path simply absent on one side is read as
empty content, so a newly added or deleted file shows all added or all removed lines; other read
failures (symlink, over-cap, conflict, missing repository) still refuse in red.

Loads are lazy and start when a diff is shown; while one is pending the viewer says `loading
diff…`, and a second diff opened meanwhile queues behind the in-flight load (closing the viewer
drops a still-queued key; an in-flight load may still finish and cache its answer). The viewer
fills the centre pane — it is not capped at 320px — with its own scroll container; soft wrapping
starts off, long lines stay on one line and scroll horizontally (and vertically), and turning
wrapping on constrains rows to the pane width so they wrap with vertical scrolling only. A
wrapped row keeps its line-number/marker gutter as a fixed non-wrapping column and wraps only the
line content beside it, so continuation lines stay aligned under the content. It shows:

- the **full file** on both sides in one continuous unified listing, with no hunk headers and no
  three-line truncation: unchanged lines are context carrying both old and new line numbers, and
  a right-aligned `old | new` gutter carries a `+`, `−` or space marker before each line;
- added rows tinted green (`#34d399`) and removed rows tinted red (`#fb7185`), in Menlo;
- one muted line instead of a diff for a binary or over-limit side: `binary content differs
  (<N> → <M> bytes)` for non-UTF-8 bytes, or `too large to diff (<N> → <M> bytes)` when a side
  exceeds a cap.

The caps are **1 MiB** (`1,048,576` bytes) and **5,000 lines per side**, measured with the same
line tokenizer the differ uses (LF, CRLF and lone CR each end a line). A working-tree file over the
byte cap is refused from its metadata before a byte is read, with a refusal naming the path, size
and ceiling. Revision-side bytes can only be measured after the VCS returns them, so the same
ceiling is applied then. A failed text load paints its refusal in red in the viewer.

## Graph Overlay

While an answered comparison is displayed, the canvas shows the `to` side's graph — the working
tree when `to` is `working tree`, or the revision snapshot when `to` is a revision — under the
current expansion state: the same visible graph as the working graph, plus diff marks/overlay
on the visible nodes. A card for a node that exists only on the `from` side is shown, with the
edges its record pins, only when it is reachable under that expansion; removed cards not
reachable under the current expansion are not shown. Expansion controls remain disabled in
diff mode (the card `+` / `-` signs are hidden and the `expand` / `collapse` and
`expand all` / `collapse all` controls are disabled). Marks come from
deccy's graph diff: marked real cards carry a solid outer ring on the canvas and marked edges are
solid and thick, both in the mark's colour. Card faces carry no chips and no kind glyphs (short id
+ title only, in and out of diff mode); the rail's status strip still carries the diff chip for a
selection. A slim legend at the top-left of the graph counts `+N added` / `~N changed` / `−N removed`
while the overlay is answered. In diff view amber means exclusively "changed": the stale edge tint
and the stale/drift card border are suppressed under an answered overlay.

| Encoding | Meaning | Painted as |
| --- | --- | --- |
| `+ added` | ID present only on the `to` side (the displayed side) | Solid green ring (`theme::OK`) around the card; solid thick green edges. |
| `~ changed` | ID on both sides with a changed fact | Solid amber ring (`theme::WARN`) around the card; an edge whose pin was repinned is solid thick amber (a merely changed endpoint does not mark its edges). |
| `− removed` | ID present only on the `from` side | Solid red ring (`theme::DANGER`) around the card and a red title; the ghost of the same ID is dropped while its card is displayed. |
| Marked edge | A removed/added pin or endpoint, or a repinned pin; priority Removed > Added > Changed | Solid thick line in the mark colour, whatever stale/unpinned/dangling flags say. Under `hide connectors` a condensed edge inherits a Removed/Added mark of a hidden connector on its path (or a pin change on it), at the same priority. |
| Removed card outline | The solid red ring above | Replaces the old dashed outline; ghosts keep their dashed red outline + `missing`. |
| Unmarked node | No difference in the comparison | Dimmed to 25% opacity under the overlay, unless it is in the selected node's neighbourhood. Edges scale too: 15% alpha when neither endpoint is marked, 45% when exactly one is, full when both are or either endpoint is removed. A marked node hit by a generic cause (search/filter/neighbourhood) dims only to 55%. |
| Ghost | A dangling pin target, never a markable ID | Dimmed like an unmarked node under the overlay (25%, including its dashed stroke), 55% for generic causes. |

A selection or search ring wins over the diff ring/tint. Visible removed cards can be selected
from the canvas or their changelist row and inspected in `Details`; their claim and rationale
paths can be missing on the displayed side. Their claim and rationale paths resolve against
the store root, so opening one
opens the working-tree file when it exists and shows a `could not read …` notice when it does not.
On a revision basis only the store actions are withheld (see below); the editor still opens.

### Revision Basis

When the answered `to` side is a revision, the canvas is built from that revision's snapshot
(`Model::from_snapshot`); no working-tree file is read for it. Derived reports and the status
categories — `stale`, `unpinned`, `dangling`, `cycles`, `orphans`, `no-rationale` and `collisions` —
are still shown, but a revision has no working tree to hash or validate, so there are no `validate`
problem findings.

Working-tree-only affordances are disabled while the revision is shown:

- The top bar's `actions` dropdown has no action rows under a revision basis; instead a muted
  note reads exactly `this diff shows a revision — actions need the working tree`.
- The editor still opens on a revision basis from a claim row's `open in editor` menu item, the
  `Rationale` tab's `edit` button and a card's `open claims/rationale in editor` items, resolving
  paths against the store root (a file the revision renamed may instead produce a
  `could not read …` notice). A left click on a claim path in `Details` opens that claim's
  content diff in the centre viewer while diff mode is on (and the editor when it is off).
  Saving writes the working-tree file and reloads/recomputes the diff; it never alters the
  revision. Displayed rationale still comes from the comparison's snapshot — the `to` side, or
  the `from` side for a removed card — rather than from disk.
- A card's context menu omits `ask agent` in diff mode (including a working-tree comparison)
  and on revision bases; under a revision basis it also disables only `validate store`.
  `copy id`, `centre on card` and the two editor items still work.

The toolbar's reload and settings icons and the `actions` dropdown's `diff` row stay usable.
Leaving diff mode with `d`, the `actions` dropdown's `diff` row or the pane's `✕` restores the
working-tree model and every affordance.

Entering or leaving diff mode, choosing a side, clicking `↻` and clicking `✕`
all refit the viewport to the displayed graph. This does not by itself recalculate the
arrangement: when entering/leaving diff changes the visible set, cards, lanes/clusters, and
edges are only shown or hidden from the fixed arrangement — previously visible cards keep
their exact (and grouped lanes/clusters keep their) positions, newly revealed cards appear at
their precomputed positions, and empty lanes/clusters are hidden. Bounds and fit still use
the currently visible cards. A different displayed model (for example a revision snapshot or
`from`-only removed cards) is a structure change and recalculates the arrangement once, as a
model reload does. A store reload recomputes the live comparison
while keeping the displayed basis, zoom and pan. Search, spotlight filters and neighbourhood dimming
keep working over the overlaid graph; see [Interface & Graph
Navigation](interface-and-graph.md#diff-overlay) and
[Stable Arrangement](interface-and-graph.md#stable-arrangement-computed-once).

## Failures

- A compute refusal replaces the changelist's counts line with deccy's or the VCS's own text in red, puts
  the same text in the bottom feedback notice, opens the drawer and appends a **`diff`** entry to
  `Outputs` (no argv, no exit code, the refusal as its stderr). A later successful recompute clears
  that notice without disturbing unrelated notices; stale answers write nothing.
- While the compute runs, the footer shows `computing diff` below any running action and above the
  missing-CLI-binary warning.
- A revision-listing failure is shown in red in the history half; a failed text load is shown in
  red in the centre viewer.
- A failed store reload leaves a live diff alone; see [Configuration & Live
  Reloading](configuration.md#error-recovery-on-reload-refusal).

## Limits

- Diff mode itself only reads: it writes no record and runs no structural action (the editor,
  when opened from a claim or rationale path, edits the working-tree file on disk as usual;
  conflict resolution is a separate mode with its own explicit writes — see [Conflicts](conflicts.md)).
  There is no merge UI, no general VCS log browsing beyond the history half's full revision
  graph, and no side-by-side text diff view.
- Without a repository neither side can read a revision: `from` falls back to the working tree, so
  the first comparison compares the store with itself.
- A revision basis withholds the working-tree-only actions (`validate`, `repin`, `refresh
  claims`); editor entrypoints stay live and open working-tree files (see
  [Revision Basis](#revision-basis)).
- A revision side with no `.deccy/nodes`, or a working tree with a stray file in `.deccy/nodes`, is
  refused with the loader's own refusal — the GUI does not invent an explanation.
- Only text within the byte and line caps is diffed; over-cap rationale or claim sides produce `too
  large to diff (…)` or a refusal, and binary bytes produce `binary content differs (…)`. There
  is no free-text revision field: sides are picked from the history rows (working tree or one of
  the listed revisions), so every side this view can ask for is a revision the VCS listed.
