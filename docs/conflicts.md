# Conflicts

Conflict mode views the working copy's unresolved VCS conflicts and resolves them one path at a time, through the VCS's own formats. Listing and loading are read-only; writing happens only when you explicitly take a side, apply chosen regions, or mark a manually edited file resolved. Conflict management writes the working file and stages it with git or snapshots it with jj, but it never authors a deccy record and never repins or refreshes claims for you.

---

## When Conflicts Appear

On every store load, `deccy-gui` asks the repository's VCS which paths are conflicted in the working copy: git's unmerged index stages (`git ls-files -u`) under git, or `jj resolve --list -r @ --ignore-working-copy` under jj. Each conflicted path is then classified against the loaded store, in this priority order:

- **Record** — a node record under `.deccy/nodes/` that the graph refused as conflicted (shown under the `records` heading).
- **Rationale** — a rationale file some loaded node's pointer resolves to under `.deccy/` (the `rationales` heading).
- **Claim** — a path some node's claims name (the `claims` heading).
- **Other** — any other conflicted path (the `other` heading).

Rows are sorted by that role order, then by path. A conflict in a node record does not break the graph: the working-tree load is conflict-aware, so a conflicted node record is reported as *conflicted* rather than as a broken or missing record, and every other conflicted path still appears in the list even when it has no store role (`Other`).

The toolbar shows a `conflicts N` indicator only while `N > 0` or conflict mode is open; it is hidden at zero when conflict mode is closed. See [Entering and Leaving Conflict Mode](#entering-and-leaving-conflict-mode).

## Entering and Leaving Conflict Mode

Two entry points do the same thing:

- the toolbar **`conflicts N`** indicator (shown when `N > 0` or conflict mode is active; danger-styled while `N > 0`, primary-styled while conflict mode is open);
- **`c`** in graph view. Like `d`, it keeps its typing meaning in the search field, the built-in editor and the terminal.

Entering conflict mode opens the conflict list in the **shared left overlay slot** (floating over the full-width graph) and the conflict workspace in the centre beside it, replacing the graph (an open editor, or a centre text-diff viewer, still paints over the centre). Compare and conflict mode are **mutually exclusive** and share the overlay slot: entering conflict mode closes Compare (and its text-diff viewer) first, and entering Compare with `d` closes conflict mode and its workspace first. Closing conflict mode restores the history overlay when it was open. The node selection is untouched either way.

Leaving, closing and `Esc`:

- The conflict list overlay's **`✕`** button (accessible label `close conflicts`) leaves conflict mode entirely, clearing the list selection, workspace and notice.
- The workspace header's **`✕`** button closes only the centre workspace; conflict mode — the overlay list — stays open. Conflict mode also stays open after a conflict is resolved: the workspace closes with a `resolved <path>` notice and the list remains, so you can pick the next conflict from it. Leave with `c` or the toolbar indicator.
- **`Esc`** closes the workspace the same way, in this priority order: built-in editor, then the centre text-diff viewer, then the conflict workspace (only while a conflict is selected), then context menus, menus, search and selection. See [Escape Key Priority](shortcuts.md#escape-key-priority). With conflict mode open but nothing selected, `Esc` does not leave conflict mode; it falls through to the later layers.

## The Conflict List Overlay

The overlay header reads **`conflicts N · jj`** or **`conflicts N · git`** (the detected backend), with a **`↻`** refresh button (reloads the store, re-lists conflicts and reconciles the open workspace — see [Refresh and Reloading](#refresh-and-reloading)) and the **`✕`** leave button described above. A resolution outcome notice appears under the list with a success/danger colour.

The body shows one of:

- `no repository — conflicts need jj or git` when there is no VCS backend;
- `no unresolved conflicts` when the VCS lists none;
- the VCS tool's own refusal in red, when the conflict listing itself failed; or
- the conflicted paths grouped under **`records`**, **`rationales`**, **`claims`** and **`other`** headings, one row per path: `<path> · <role>`, plus `· <N>-sided` under jj when jj reported a side count.

Clicking a row selects that conflict and loads it into the workspace.

## The Workspace

The workspace fills the centre area beside the overlay slot. Its header names the selected path, its store role and the backend (`git` or `jj`), and carries:
- an `open editor` button (accessible label `open working file in editor`; opens the working file in the built-in editor only when the file exists);
- `mark resolved` while a document is loaded;
- a `✕` button (accessible label `close conflict workspace`) that closes only the workspace.

With nothing selected the centre says `select a conflict`. While loading it says `loading conflict…`; load failures paint in red in the workspace. Below the header the scrollable document lists, when available, a `versions` stack (base first, then every VCS side in document order, with **`take this version`** only in this conflict context for side versions), then the document sides — `<label>: present (N bytes)` or `<label>: absent`, with `base: absent` when there is no base — each side with its own **`take side`** button, followed by the `working file` raw text (or a notice, below) and, when the markers parse, `merge by region`. A `resolving…` line appears while a resolution is in flight.

Side labels come from the VCS's native formats:

- **git** labels are the index stages: `stage 1 (base)`, `stage 2 (ours)` and `stage 3 (theirs)`. These are stage names, not branch names: during a rebase the stage 2/stage 3 roles do not match merge intuition, so check which commit each stage holds before taking one. A stage with no entry (for example the deleted side of a delete/modify conflict) is shown as absent, and taking it deletes the file.
- **jj** labels come from the materialized conflict in the working file: each side is named by the parent change/commit it came from, and a base, when jj materialized one, is labelled `base: <that change>`. jj conflicts can be **N-sided** (the list shows `<N>-sided`); every side is listed and can be taken whole. When the working file itself cannot be parsed, the sides are recovered read-only from the conflicted commit's parents instead.

Text documents show the raw working file exactly as it stands, with a `<N> conflict region(s)` count when the conflict markers parse. Two kinds of document get a notice instead of a preview:

- **Binary** conflicts (a NUL byte or invalid UTF-8 on any side): `binary conflict — no text preview`. Whole-side resolution still works.
- **Too-large** files (over the 1 MiB cap, see [Safety](#safety)): `too large to preview`.

If the markers are malformed or unterminated, the raw text is still shown but no regions are parsed, so the per-region merge is not offered; whole-side resolution and manual editing still work from the VCS's own side contents.

## Resolving Conflicts

Resolution is per path. There is no resolve-all and no commit: nothing is committed, described or otherwise finished beyond clearing that one path's conflict in the working copy.

### Take a Side

Each side's **`take side`** button resolves the path to exactly that side: a present side writes its exact bytes to the working file, and an absent side removes the file (the delete side of a delete/modify conflict). In the `versions` stack, `take this version` routes a side through the same guarded resolution path (the base is never takeable).

- **git** writes the stage's blob (or removes the file), stages the result with `git add -A -- <path>`, and verifies the index no longer lists the path as unmerged.
- **jj**, for a two-sided conflict in an existing regular text file, prefers jj's native resolution: `jj resolve --tool=:ours -- <path>` for the first side, `--tool=:theirs` for the second. Otherwise — N-sided conflicts, absent sides and failed native resolves alike — it writes the exact side bytes (or removes the file), snapshots the working copy, and verifies the path is no longer listed. If jj still lists the path afterwards, the outcome is *partial*, not resolved (see [Outcome Notices](#outcome-notices)).

The path must still be conflicted when you take a side; a path the VCS no longer lists is refused rather than written (an absent side of a clean path would otherwise delete a good file).

### Mark Resolved After a Manual Edit

**`open editor`** opens the working file in the built-in editor (only when the file exists). Edit and save it there — saving alone does not complete the VCS resolution — then return to the workspace and click **`mark resolved`**. This never rewrites the file: git stages what is on disk with `git add -A` and verifies the index, and jj snapshots it and verifies the conflict list. If markers remain in the file, jj still lists the path and the outcome is partial. You can equally edit in the terminal and then mark resolved, or resolve entirely in the terminal and refresh (see below).

### Merge by Region

When the document is text and its conflict markers parsed safely into regions, the workspace offers a per-region merge below the raw file. Each region (`region 1`, `region 2`, …) has buttons for each side (`side N · <label>`), **`both`** (the sides concatenated in order, offered when the region has at least two sides), and **`base`** (only when the region carries base text — git diff3 markers or a jj diff segment). Choosing buttons fills in a live preview of the merged file; until every region has a choice the section says `choose a side for every region` and **`apply regions`** stays disabled.

Applying is guarded against intervening edits: the file is reloaded from disk first and compared with the loaded document (same kind, same raw text, same region count). If it changed, nothing is overwritten: the changed file replaces the workspace document, the region choices are reset, and an error tells you to choose again; if it can no longer be reloaded, the choices are likewise reset and the apply refused. Only an unchanged file is written, through the same stage-or-snapshot finalization as `take side`.

For a **node record**, resolve whole-side: take one side, or edit manually and mark resolved. A record is a single JSON document, so the workspace does not merge records region by region.

### Outcome Notices

Every resolution attempt ends in one of these, shown in the workspace and/or the list:

- `resolved <path>` — the VCS no longer lists the path as conflicted. Region choices clear, the workspace closes, the store reloads, and conflict mode stays open.
- A **partial** notice — the bytes landed but jj still lists the path as conflicted (residual markers will do this). The document is reloaded so you can see what remains.
- `<path> written but not resolved: …` — the file was written but the final stage/snapshot step failed. The document is reloaded, the notice survives the reload it triggers, and the path stays in the list.
- Any other refusal, in red, with nothing written (or nothing staged or snapshotted). This includes the busy refusal below.

Resolving does **not** repin connectors or refresh claims. After a resolution the store reloads, so digests, drift and the conflict list are current, but a resolved claim still shows `drift` until you run `refresh claims`, and pins onto it can go `stale` until you `repin` — see [Inspector & CLI Actions](inspector-and-actions.md#running-cli-actions).

### Refresh and Reloading

The overlay's **`↻`** button and **`r`** in graph view both reload the store: conflicts are re-listed, a still-conflicted open document is reloaded from disk (resetting its region choices), and a document whose path left the list closes with the `resolved <path>` notice. Reloading is also what follows every resolution outcome above.

One caveat: the file watcher watches `.deccy/` only. Resolving a conflict outside `.deccy/` in the terminal (or any external change to the conflict list) does not reload the view by itself — press **`r`** or click **`↻`** to refresh the conflict state.

### Busy Guard

While a `deccy` CLI action is running, an agent is starting/running, or another resolution is already in flight, the resolution buttons (`take side`, `mark resolved`, `apply regions`, `take this version`) are disabled, and an attempt through any other path is refused with `busy: an action or agent is running; conflict resolution refused`. Viewing, selecting and choosing regions stay available.

## Safety

- **Path validation.** Conflict paths must be repo-relative and stay inside the repository root: absolute paths, `..` escapes, NULs, and any symlink in an existing path component (or a destination resolving outside the root) are refused, for loading, resolving and opening in the editor alike.
- **Size cap.** Working files and sides are capped at **`1 MiB`** (`MAX_CONFLICT_BYTES`); an over-cap working file is refused from its metadata before a byte is read and shown as too large. Binary detection (NUL byte or invalid UTF-8) likewise refuses a text preview but not a whole-side take.
- **Atomic writes.** Resolutions write through a temporary sibling file and rename it into place, preserving the existing file's mode and never following a symlink at the destination.
- **Changed-on-disk guard.** Per-region application re-reads the file and compares its raw text with the loaded document before writing; a mismatch reloads the document and resets the choices instead of overwriting (see [Merge by Region](#merge-by-region)).
- **Read-only inspection under jj.** Listing, loading and label resolution run with `--ignore-working-copy`, so merely viewing a conflict never snapshots the working copy or advances jj's operation log. Snapshotting happens only as part of an explicit resolution (`jj status` or jj's native resolve tool).
- **Explicit only.** Nothing resolves, stages or snapshots without a button press, one path at a time; there is no automatic resolve-all and no commit. And because the watcher covers `.deccy/` only, conflict state changed outside the app needs an explicit refresh (`r` or `↻`) to appear.
