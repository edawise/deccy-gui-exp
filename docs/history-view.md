# History Lens, Version Stacks and Compare

History browsing is part of the graph, not a separate diff mode. The graph stays
interactive while a persistent, collapsible history panel selects branches and a
revision cursor; the previous two-side diff experience remains available as an
explicit **Compare** tool.

## History panel

- The panel lists real git branches/heads or jj bookmarks/heads. Use **`b`** or
  the branch control to search branches (case-insensitive). The primary branch
  stays pinned while filtering; selecting another branch makes it primary and
  gives it its own cursor.
- Each branch has a focus cursor and an optional anchor. A focus without an
  anchor shows that change against its parent; pinning an anchor shows the
  layered range `(anchor, focus]`. Working tree is a distinct pseudo-focus whose
  uncommitted change is computed against the current head.
- Previous/next change use **`[`** and **`]`**. With follow enabled, stepping
  centres the focused change without changing zoom; with follow off the viewport
  is left alone.
- The panel is collapsible and its scope is always visible. A revision focus is
  read-only: validate, repin, refresh claims and agent mutations are withheld,
  editor saves are refused, and **return to working tree** restores the normal
  writing scope. Compare and conflict mode take over the left area; the history
  panel returns when they close.

## Progressive layers and caching

Each parent→child history edge has a precomputed change layer containing node
versions, added/removed/changed facts, affected paths and origin provenance.
Only metadata is precomputed; prose and claim text diffs stay lazy.

- An anchored range requests missing edges nearest the focus first. Answers may
  arrive in any order and are composed in DAG order; the nearest edge's fact
  wins. Cached seeks start no compute.
- While edges are still loading, counts and coverage are marked provisional.
  Final counts appear only when every edge is answered. A failed layer shows a
  local error and leaves other layers browsable, keeping the range provisional.
  A successful retry clears its error.
- Stale answers and conflicting revisits never paint over the cached truth.
  Working-tree layers are keyed by both head and content generation: a store
  reload invalidates them and recomputes, while immutable revision layers stay
  cached. Switching heads also never reuses another head's working layer.
- Merges compose through version state rather than adding parent deltas, so a
  branch change already present at the merge is never double-counted and an
  ancestor cannot overwrite a descendant or resurrect a removed node.

## Reveal, paths and stacks

Changed nodes are revealed automatically by temporarily composing the ancestor
paths needed to show them with your own expansion state. Your base expansion is
not edited, expansion remains usable during history browsing, and the temporary
reveal is restored when the focus changes. Large ranges are capped.

The focused change and range list changed node paths. Clicking a path reveals
its node and opens the existing lazy, capped text-diff viewer in the centre pane.

A node with two or more distinct versions across the selected version set is a
**stack**: distinctness is by content digest, so identical content across
copied/rebased commits collapses to one version, and reverting content makes the
repeated digest current again without growing the stack. The front is the
primary focus version; the graph badge shows the count and opens the **Versions**
rail, which lists branch/commit origin, an introduced-in line, version
selection, and compare-with-focus. Compare opens the explicit two-side tool and
does not move the history cursor. Expansion state is shared by node identity.

Keyboard controls include **`l`** to toggle layer display, **`o`** to toggle
origin/provenance display, **`b`** for the branch picker, and **`[`** / **`]`**
for previous/next change. These do not fire with modifiers and keep their typing
meaning in search, editor, terminal and the branch filter.

## Compare

Press **`d`** or the toolbar control to open Compare for arbitrary A/B snapshots.
Compare keeps its own from/to sides, swap, side pickers, impact summary, text
diff viewer and revision-basis behaviour, independent of the history cursor.
Leaving Compare returns to the history panel.

## Conflict versions

The same version-stack model serves conflict resolution. A conflicted node shows
base and VCS sides in their native labels (git stage names or jj side labels),
including absent sides. Record conflicts map to the node; rationale and claim
conflicts remain path-scoped in the conflict workspace. **take this version**
appears only in conflict context with a loaded document and routes through the
existing guarded resolution path. History and Compare stacks are read-only and
never offer it. Resolving a conflict clears its stack and updates the conflict
list and count.
