# History Overlay

History browsing lives in a non-modal **history overlay** mounted in the shared left overlay slot over the full-width graph. It is not a separate mode and not a layout column: the canvas keeps its full width and cards stay in place while the overlay opens, closes, or scrolls. Toggle it with **`h`** or the toolbar `history` button; the overlay's close `✕` button closes it too. The overlay opens by default at launch, floats over the left edge of the graph, and can be closed to inspect the graph unobstructed.

The same left overlay slot also hosts [Compare](diff-view.md) (`d`/toolbar `diff`) and the [conflict list](conflicts.md) (`c`/toolbar `conflicts N`). Opening Compare or conflict mode replaces the history overlay in the slot; closing that tool restores the history overlay when it was open. Only one of the three is mounted at a time.

## The Shared VCS Graph

The overlay renders the repository's revisions with the shared VCS graph component (also reused by Compare):

- **Revision rows**: one `28px` row per listed revision, newest first, from the full git or jj history. Each row shows the 8-character jj change id (or git commit id) and the first description line (`(no description)` when blank). Under git, a pinned **`working tree`** row sits above the revision rows; under jj there is no separate row because the `@` working-copy row is the working-tree position. Unreferenced rows inherit a branch label from their newest descendant; the unbookmarked working-copy line is labelled `HEAD` (other unref'd lines `detached`).
- **Lane gutter**: every row paints the pure lanes from the history graph — through lanes running vertically, converging curves into the row's dot, branching curves out of it, and a diamond dot — coloured from a cycling four-colour lane palette. The gutter width grows with the lane count.
- **Row state**: the primary selected branch's focus row gets the accent-selected fill; another selected branch's focus row gets a subtle hover fill. Branch heads render their branch name at the head row as a clickable label.

## Branch Heads and Replay Tracks

A branch is selected from its **branch head** label on the revision row (`main`, `feature`, …). Clicking a branch head toggles or promotes that branch:

- selecting an unselected branch appends it to the selection and makes it **primary** (the last selected branch wins);
- clicking the primary branch while other branches remain selected deselects it and promotes the previous last-selected branch;
- clicking an already selected non-primary branch promotes it to primary (for the current branch) or toggles it off;
- the default selection on a fresh listing is only the current branch, with its focus on the working tree and its base at the computed fork/root.

Each **selected branch** keeps its own replay track: a thin lane-coloured slider track from its base row to its focus row, one hollow **base marker** at the base row, and one draggable **focus handle** (a **slider** for that branch) at the focus row. The handle and marker are positioned over the virtualised revision rows and clip inside the overlay as the list scrolls.

- **Focus handle**: drag the handle vertically to the nearest replay position along that branch (from base up to head, plus the working tree position for the current branch). Using a branch's handle promotes that branch to primary so its solid/active handle follows the slider you are actually moving. Clicking **any revision row** selects/promotes the branch that owns that row and focuses that change — including rows on other branches and rows below the branch's default fork base, in which case the base extends to that change's parent (`reset base` restores the fork base). Clicking the `working tree` row (or jj's `@` row) focuses the current branch on the working tree.
- **Base marker and override**: the base is computed by default as the branch fork point: the parent of the first commit on the branch's first-parent path that is not reachable from other branch heads, falling back to the root commit when the whole path is shared (or the head itself when it has no parent). Secondary-click (right-click) a revision row to **set base** there for the primary branch; only commits on that branch's first-parent path are accepted. When the primary base is overridden, the overlay header shows a `reset base` button that restores the fork/root base; the base marker moves with it.
- **Stepping**: **`[`** and **`]`** move the primary branch's focus one replay position backward or forward, clamped at the ends of its track. Other selected branches keep their own independent foci.

## Accumulated Diff Across Selected Branches

Every selected branch computes its own range from its base marker to its focus handle. The graph shows the **accumulated** union of those ranges across all **selected branches** in selection order, with the primary (last selected) branch winning per node. The primary branch's focus also chooses the displayed snapshot: the working tree when its focus is working tree, otherwise that revision's snapshot.

The accumulated result updates the **normal view** directly, **outside Compare**:

- added, removed and changed **cards** carry solid green/amber/red outer rings; removed cards also get a red title and are backfilled from the contributing base snapshots so they appear as real cards even when the working tree no longer contains them;
- added, removed and changed **cards** are always visible in the normal graph view, regardless of the default collapsed expansion (marked cards are forced into the visible set; other cards still obey expansion);
- marked edges are solid and thick in the mark colour with priority Removed > Added > Changed; unmarked cards and edges dim like the diff overlay;
- the inspector status strip names an inspected node's mark as plain text (`+ added`, `~ changed`, `− removed`), and selecting a marked node shows its accumulated provenance sides in a clickable rationale/claim content diff in the capped centre text viewer.

The overlay header stays minimal: the `History` title, a `reset base` action only when the primary base was overridden, and the close `✕` button. The accumulated diff itself is shown on the graph and in the inspector, not as a changelist inside the overlay.

## Read-Only Historical Scope

The scope follows the primary branch's focus (the displayed snapshot):

- When the primary focus is the working tree, the view is writable as usual: CLI actions, editor saves, and the agent are available if other conditions allow.
- When the primary focus is a revision, the scope is **read-only** without an on-screen badge: the chrome carries no `revision · read-only` indicator, so the scope is only expressed through behaviour. The overlay header has a **`return to working tree`** button (tooltip: return to the current branch's working tree). The `actions ▾` menu simply withholds its action rows (no description note and no divider before expand/collapse); CLI actions and agent starts are refused; the card context menu omits `ask agent`; and saving an open editor buffer is refused with the working-tree notice. Clicking **return to working tree** selects/promotes the current branch, moves its focus to the working tree, and restores the writable scope. `[`/`]` can also step the primary focus back to the working-tree position.

## Compare Stays Separate

Pressing **`d`** or the toolbar `diff` button opens **Compare**, the explicit two-side A/B tool in the same overlay slot. Compare has its own From/To sides, swap, refresh, changelist, centre text diffs and revision-basis rules, and reuses the shared VCS graph rows and lane gutters without replay handles or branch selection. Compare clicks never move the history overlay's branch selection, bases or foci; closing Compare returns to the history overlay.

## Removed Legacy Controls

The overlay replaces the older history controls, which are gone:

- The legacy `b` shortcut for the branch-picker was removed.
- The follow toggle was removed.
- The layers toggle was removed.
- The origins/provenance toggle was removed.
- The legacy anchor pin was removed.
- The Versions rail was removed.

There is no branch filter list, scope/breadcrumb/range strip, changed-path button wall, or expandable panel chrome; those were removed with the old controls. Use the branch heads, replay handles, `reset base`, `[`/`]`, and the read-only return action described above.
