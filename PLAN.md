# deccy-gui redesign and performance plan

> **Current status:** Stages 0–6 are implemented in the Rune port. The shipped UI, controls, history overlay, Compare and conflict flows are documented in [README.md](README.md) and `docs/`. This file records the agreed design and architecture; it no longer describes a side rail or a persistent history column.

## Clarified design decisions

1. **No side rail** — the graph fills the window. History, Compare and conflicts share one non-modal left overlay slot (`300px` default) that floats over the canvas without shifting or refitting it.
2. **Accumulated diff = union of all selected branches' replayed ranges** (each branch base → focus; the focus may be the working tree). The primary (last selected) branch's focus chooses the displayed snapshot. Added, removed and changed cards are visible in the normal graph view outside Compare.
3. **One focus handle per selected branch** — clicking a branch head at its revision row selects/toggles it (the last selected is primary); each selected branch has one draggable replay handle and one base marker. The range base defaults to the branch fork/root, with secondary-click "set base here" and a header `reset base` action.
4. **Compare stays an explicit two-side tool** (`d` / toolbar `diff`) in the same overlay slot, reusing the shared VCS graph component without replay controls. Compare and conflict mode are mutually exclusive; closing either restores the history overlay.
5. **Read-only historical scope** — when the primary focus/Compare `to` side is a revision, the scope is read-only (no badge in the chrome), the history overlay header offers **return to working tree**, CLI actions are withheld, editor saves and agent starts are refused, and the card context menu omits `ask agent`. Conflict resolution remains the explicit-write exception.

## Current shell

- **Toolbar (`44px`)**: store basename only (inset from the leading window controls via `Cx::titlebar_inset`), `search` field (no adjacent `search` caption), conditional `conflicts N` indicator (only when `N > 0` or conflict mode is open), `history` toggle, `diff` (Compare) toggle, `actions ▾`, `filters ▾`, settings gear, reload icon, and `reset` only when manual card positions exist.
- **Center**: full-width graph canvas (or editor / conflict workspace / centre text-diff viewer) with the shared left overlay slot over it. The graph canvas uses fixed world coordinates inside a live-transformed container; wheel/drag pan/zoom updates a live camera without rebuilding the view or reshaping text. Cards and the edges/lanes/ghost/ring shape are memoized by revision.
- **Shared overlay slot**: exactly one of the history overlay (shared VCS graph, branch heads, replay tracks/handles/base markers), Compare (From/To side selectors, swap, refresh, close, shared VCS graph, changelist, clickable fact rows), or the conflict list.
- **Right inspector (`380px` default, `180–620px`)**: always present; `Details` and `Rationale` tabs; the plain-text warning status strip under the Details title only (`stale n`, `drift n`, `unpinned n`, `dangling n`, `orphan`, `missing n`, `missing rationale`, `no rationale`, plus plain diff mark text); `Details` shows one full ID with copy, kind/type, digest, claims, connector pins, and deduplicated concise findings without repeating the selected ID; wrapped monospace rationale (not Markdown).
- **Drawer header**: always-visible `Terminal` / `Outputs` / `Agent` tab header with the single `▴`/`▾` open/close arrow on the same line (no separate open/close button, no grip while closed). When open, the drawer panel (`240px` default, `120–620px`, plus its top resize grip) floats over the lower workspace without resizing the graph and holds the live PTY terminal, CLI/diff output log, and agent run log.
- **Status bar (`26px`)**: load error only when no store is loaded (never the store folder name), `running agent`, `running <action>…`, `computing diff`, and transient toast/notice; no read-only badge and no drawer arrow.
- **Editor**: replaces the centre; header shows `saved`/`dirty`, path, unsaved warning, `save`, `wrap off`/`wrap on`, `close`. Syntax languages: Markdown, JSON, plain text. No external `$EDITOR` is spawned.

## Canonical control homes

| Control | Single home |
| --- | --- |
| Search | toolbar field (`/`) |
| History overlay | toolbar `history` toggle + `h` |
| Compare | toolbar `diff` toggle + `d`; overlay `✕` / `d` closes |
| Conflicts | toolbar `conflicts N` (only when `N > 0` or open) + `c` |
| deccy actions + expand/collapse all | `actions ▾` only |
| Filters (stale/drift/problems/clear) | `filters ▾` only |
| Hide connectors / group by type / group layout / `settings.json` | settings modal only |
| Reset layout | toolbar, only when manual card positions exist |
| Reload | toolbar reload icon + `r` |
| Working-tree return | history overlay header, only on a revision basis |

## Keyboard highlights

`h` toggles the history overlay; `[`/`]` step the primary branch's replay focus; `d` toggles Compare; `c` toggles conflict mode; `/` focuses search; `j`/`k`/arrows walk visible nodes; `Enter` centres the selection; `f` fits; `r` reloads; `v` runs `deccy validate`; `Esc` follows the documented priority. Legacy `b`/`l`/`o` history shortcuts are removed.

## Architecture / modules

```
src/main.rs        Rune bootstrap: argv, root, AppSpec, scenes, setup/poll hooks
src/ui.rs          Rune shell: toolbar, centre + shared overlay slot, right inspector, drawer, status
src/ui/            centre graph, chrome, history_overlay, vcs_graph, diff_pane, conflict_pane,
                   drawer, editor_pane, terminal_view, agent_view, overlays, keys, widgets, theme
src/app_state.rs   plain state hub, caches, replay/accumulated coordination, diff/conflict state
src/background.rs  setup/poll: watcher reloads, listing, diff/replay workers, CLI/agent/conflict jobs
src/replay.rs      pure branch tracks, replay selection, accumulated diff union
src/history_view.rs pure history listing/range layer cache and derived memoization
src/history.rs     pure DAG, cursors, version state/stack composition, reveal
src/revisions.rs   git/jj revision listing, branch refs, graph lane projection, default diff side
src/diff_engine.rs read-only snapshot diff, capped full-file/hunk text diff
src/conflicts.rs   VCS conflict listing, loading, region parsing and guarded resolution
src/model.rs       store load -> model, findings index, removed-card snapshot projection
src/layout.rs      model -> layout geometry (flow, grouped lanes, grouped clusters)
src/graph.rs       viewport/world geometry helpers
src/graph_cache.rs derived visibility/order/search/neighbourhood caches
src/expansion.rs   session-only expansion state and reveal helpers
src/settings.rs    `.deccy/settings.json` parse/render/merge and agent command helpers
src/agent*.rs      CLI agent config/prompt/process and view projection
src/terminal.rs    PTY session and pure terminal helpers
src/selection.rs   multi-node selection state machine
src/watch.rs       notify watcher -> debounced reload channel
src/editor_state.rs editor buffer, containment resolution and save/dirty logic
```

Pure modules contain no Rune view types and are tested headlessly; all Rune-shaped code lives in `src/ui`.

## Performance design

- **Startup**: only the synchronous store load runs before the first frame; history listing, replay ranges and diffs run through background latest-wins jobs with a waker. A synchronous `bootstrap_history` helper exists for waker-less unit tests.
- **History/VCS stay off the UI path**: listings, per-branch range diffs and text diffs are cached by source/target sides or snapshots on workers; results are applied by generation and superseded answers are dropped. Replay accumulation reuses cached per-branch results and refreshes only when selection/focus/base changes.
- **Canvas**: fixed world-coordinate cards/edges with a live camera transform; memoized card/head/title subtrees and a cached world shape; hover pan/zoom causes no view rerun or layout rebuild. Derived visibility/order/search/neighbourhood and world geometry are cached by revision.
- **Layout**: grouped/cluster layouts route edges through regions/gutters rather than full-grid BFS, memoize condensed chain plans, and avoid whole-model clones and quadratic scans. Manual card drag updates incrementally.
- **History overlay**: virtualized revision rows; gutters are projected from the pure `HistoryGraph` row data; replay handles/markers are positioned from row index plus scroll offset.

## Invariants and tests

- `tests/phase1_core.rs` … `phase7_cleanup.rs` cover pure core, shell, graph, inspector, diff/conflict, terminal/agent, and the Rune-only/no-orphan cleanup gate.
- `tests/stage0_*` provides synthetic 100/300/1000-node stores, git/jj history fixtures and scene smoke checks.
- `tests/stage1a_perf.rs`, `tests/stage1b_perf.rs`, `tests/perf_smoke.rs` verify startup non-blocking, live camera pan/zoom, bounded selection/search, fixed world typography, and print baseline metrics.
- `tests/stage2_shell.rs` … `tests/stage5_compare.rs` cover the redesigned shell, shared overlay slot, history overlay/replay/accumulated cards, widget/design constraints, and Compare/conflict integration.
- `tests/stage6_docs.rs` locks README/docs to the shipped UI; `tests/phase7_cleanup.rs` keeps Rune pinned, the module walk orphan-free, and legacy source files/references gone.
- `Cargo.toml` pins `rune` and `rune-kit` to the Rune git rev and declares `rust-version = "1.100"`; no other UI framework is referenced.

## Remaining design boundaries

- The app is read-mostly: CLI `validate`/`repin`/`refresh claims` are subprocesses; the editor writes only the explicitly saved file; conflict resolution writes the chosen working file and stages/snapshots it through the VCS without authoring records or repinning/refreshing claims.
- No settings authoring UI for `nodeColors`; edit `.deccy/settings.json`. Entries are parsed and preserved, while canvas painting uses the fixed built-in type palette until `nodeColors` is wired. The settings modal owns the visual toggles and opens the JSON file; it previews the configured agent command and reports errors.
- No markdown rendering for rationale (wrapped monospace with selectable text); no merge UI beyond conflict resolution; no free-text diff revision field (sides come from the VCS history graph).
