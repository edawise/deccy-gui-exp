# deccy-gui: a small gpui viewer for a deccy store

A native, read-mostly GUI over one `.deccy/` directory. It draws the decision graph, lets you
inspect nodes, claims, rationale and findings, and runs the four safe maintenance verbs through the
`deccy` binary. It never writes a record itself: the CLI stays the only writer, and it stays the
only thing that knows the format.

Target: one weekend of hacking, ~1,900 lines of Rust plus tests, macOS only (the machine is an
M-series Mac with Xcode 26). Windows and Linux are untested; gpui makes them plausible, not free.

## 0. Scope

In:

- open a store (`deccy-gui [PATH]`, default `.`)
- draw every node and every pin as a directed graph; pan and zoom; select
- copy a node id on click, open its record or rationale in `$EDITOR`
- detail panel: kind, type, title, digest, rationale prose, claims, pins, findings
- status bar whose counts must equal `deccy status`
- findings list (everything `Graph` derives: stale, drift, dangling, unpinned, cycles, broken,
  conflicted, collisions, missing claims/rationales, orphans, no-rationale)
- search and filter-as-spotlight
- watch `.deccy/` and reload automatically
- run `deccy validate`, `deccy validate --merge`, `deccy link <id> --repin`,
  `deccy claim <id> --refresh` (and "repin all stale") as subprocesses, showing output

Out (deliberately):

- creating or editing nodes in-app (`new`, `describe`, `rationale`, `claim`, `link` ends). Editing
  prose happens in `$EDITOR`; everything else is a terminal command. Diff mode adds read-only
  free-text revision fields on both sides and a refusal display, but never writes a record;
  structural authoring still happens in `$EDITOR` or the terminal.
- rendering markdown. Rationale is shown as monospace text with wrapping, extension ignored.
- VCS log/diff/merge UI. A read-only diff view now exists (see `docs/diff-view.md`): deccy's own
  graph diff, pickers for the 50 most recent revisions on either side, and unified prose/claim line
  diffs. Still out: a merge UI, general VCS log browsing beyond those pickers, and side-by-side text
  diffs. `validate --merge` output remains the merge story.
- persistence (window size, viewport), multi-window, themes, settings files, packaging.

## 1. What the user sees

```
┌──────────────────────────────────────────────────────────────────────────────────────┐
│ deccy-gui  ../deccy-new   [/ search…      ]  [stale][drift][problems]  [drawer] [reload]│  44px
├────────────────┬─────────────────────────────────────────────┬───────────────────────┤
│ NODES 7        │                                             │  E-decision-details   │
│ ● lmlpxunw…    │    ┌───────────┐         ┌───────────┐      │  connector · non-con  │
│   objective    │    │ objective │────────▷│ ◇ E-deci… │      │  id  yrokxxsm…qxptn   │
│ ● lztszpwm…    │    └───────────┘         └───────────┘      │  digest 0eb71e56      │
│   decisions…   │          │                                   │                       │
│ ◇ prlmzxwq…    │          ├────────▷ ┌──────────────┐         │  [Details][Prose][Rec]│
│   E-decisions  │          │          │ everything   │         │                       │
│ …              │          └─────────▷│ is a …       │         │  Claims 0             │
│                │                     └──────────────┘         │  Head   3             │
│ FINDINGS 0     │                                             │  Tail   1             │
│                │        drag to pan · scroll to zoom          │  [repin] [open record]│
├────────────────┴─────────────────────────────────────────────┴───────────────────────┤
│ 7 nodes · 5 dec · 2 con · stale 0 · drift 0 · problems 0 · vcs jj     copied lmlpxunw │  26px
└──────────────────────────────────────────────────────────────────────────────────────┘
      300px                              flexible                            380px
```

Rules of the chrome:

- **Left rail** is a flat, scrollable list: one 24px row per node (`●` decision, `◇` connector,
  unique id prefix, title), then a findings section grouped by code. Row click selects; findings
  rows select the node they name, or the connector when only an edge is at fault.
- **Center** is the graph. Node cards are DOM-ish `div`s, edges are painted on a `canvas` behind
  them. Click a card = select + copy the full 32-char id to the clipboard + toast. Selected card
  gets a 2px accent ring; its direct neighbours stay full strength and everything else drops to
  0.55 opacity for as long as a node is selected.
- **Right rail** has three tabs: `Details` (facts, claims, pins, findings for this node, actions),
  `Prose` (the rationale, monospace, wrapped, own scroll), `Record` (raw node JSON from
  `store::read_record_bytes`). Tabs, not a single nested-scroll column.
- **Findings** are never modal. A broken record or a cycle is a row in the left rail and, where it
  has a node, a red badge on the card. Cycles also paint their edges red.
- **Search** (`/`) is a plain case-insensitive substring over id, title, type and claim paths, not
  prose. Matches get an accent ring; non-matches dim. `Enter`/`Shift-Enter` cycle matches.
- **Filters** (`stale`, `drift`, `problems`) are independent toggles with spotlight semantics: no
  relayout, no hidden nodes, just dimming. The layout never moves because a filter changed.
- **Status bar** repeats the counts from `Graph` (not from `status`), plus `vcs jj|git|none` from
  `vcs::detect`. The toast slot shows "copied <id8>" for 2s and action progress.
- **Drawer**: a 200px monospace panel above the status bar, hidden until the first action runs.
  Shows the exact argv, exit code, stdout, stderr; red header on non-zero exit. This is where
  `validate --merge` and `link --repin` output lands.

Keymap (handled by one mode-aware `on_key_down` on the focused root, not by `actions!` — see §9):

| key | action |
| --- | --- |
| `/` | focus search |
| `Esc` | clear search, then selection |
| `j` / `k`, `↓` / `↑` | next / previous node in list order |
| `Enter` | centre selection (and next search match while searching) |
| `f` | fit graph to pane |
| `r` | reload store |
| `v` | run `validate` |
| `⌘c` | copy selected id |
| wheel, `shift`+wheel | zoom at cursor, pan |

`shift`+scroll pans both axes; a horizontal-only scroll also pans.

While the search field holds text, printable keys append instead of firing shortcuts; `Esc` and
`Enter` keep their meanings, and `⌘`-shortcuts still work.

## 2. Prerequisites (blocking, do this first)

`gpui 0.2.2` compiles Metal shaders in its build script. This Mac has Xcode but **not** the Metal
toolchain; a smoke build fails with:

```
error: cannot execute tool 'metal' due to missing Metal Toolchain;
use: xcodebuild -downloadComponent MetalToolchain
```

So:

```sh
xcodebuild -downloadComponent MetalToolchain   # several GB, may ask for sudo, one-off
xcrun metal --version                          # must print a version, not that error
cp ~/.cargo/registry/src/*/gpui-0.2.2/examples/hello_world.rs /tmp/gpui-smoke/src/main.rs
cargo run --manifest-path /tmp/gpui-smoke/Cargo.toml   # a window opens
```

The smoke crate already exists at `/tmp/gpui-smoke` (gpui `0.2.2`, hello_world main). Do not start
step 1 until that window opens. First gpui build is 5–10 minutes, ~700 crates; later builds are
seconds.

Other prerequisites already present: Rust 1.99, Xcode 26, and
`../deccy-cli-exp/target/debug/deccy` built. If the binary is missing:

```sh
cargo build --manifest-path ../deccy-cli-exp/Cargo.toml --bin deccy
```

## 3. Crate

`/Users/galen/projects/verrific/deccy-gui`, standalone (not a workspace member), binary crate.

```toml
[package]
name = "deccy-gui"
version = "0.0.0"
edition = "2021"

[dependencies]
gpui = "=0.2.2"
deccy = { package = "deccy-cli-exp", path = "../deccy-cli-exp" }
notify = "9"

[profile.dev]
opt-level = 1          # gpui debug builds are unusably slow at opt-level 0
[profile.dev.package."*"]
opt-level = 3
```

Pin gpui exactly: 0.x breaks API between patch releases, and the plan below is written against
0.2.2's signatures (`Application::new().run`, `cx.open_window(opts, |window, cx| …)`,
`KeyBinding::new(keys, action, Some(context))`).

`deccy` as a path dependency gives us the store reader and all derivations, so the GUI cannot
disagree with the CLI about digests, staleness, drift or problems. It does **not** give us the
`deccy` binary; mutations stay subprocesses (§7).

No other dependencies: no `anyhow`, no `serde_json` (every deccy report already has a `Display`,
`render()` or `line()`), no UI kit, no icon crate. Badges are glyphs and colors, not images.

Commit `Cargo.lock`.

## 4. Modules

```
src/main.rs        60   argv ([PATH] [--deccy-bin P] [--help|--version]), resolve root, open window
src/theme.rs       90   colors, sizes, `scale(px, zoom)`
src/model.rs      280   Graph → Model (cards, edges, findings index), loads in background; tests
src/layout.rs     240   Model → geometry (ranks, ordering, rects, bezier control points); tests
src/view.rs       420   AppView: state, reload, watcher, actions, keymap, render composition
src/graph_pane.rs 240   canvas edges + absolutely positioned cards, pan/zoom, click, hover
src/panels.rs     300   toolbar, left rail, detail tabs, status bar, drawer
src/actions.rs    220   binary discovery, subprocess runner, `$EDITOR`, clipboard, drawer log
src/diff_engine.rs 3025  read-only comparison, capped text diff, unified hunks; tests
src/revisions.rs   1329  read-only 50-revision jj/git log, default `from` side; tests
src/diff_view.rs   13961 Diff tab, revision pickers, text-diff pane, overlay wiring; tests
src/watch.rs       70   notify watcher → debounced mpsc, held by AppView
```

The three diff module counts above are `wc -l` at the landed diff revision, including their test
modules.

Rule of thumb: `model.rs` and `layout.rs` contain no gpui types at all and are tested headlessly;
everything gpui-shaped is in `view.rs`, `graph_pane.rs`, `panels.rs`, `diff_view.rs`.

## 5. Model

Read once per reload, on a background executor. `Graph::load` does all the work; the model only
projects it into what the view needs, and pre-joins the findings so rendering never searches.

```rust
// src/model.rs — no gpui imports.
use deccy::graph::{Graph, NodeInfo};
use deccy::record::Kind;

pub struct Model {
    pub root: PathBuf,
    pub vcs: deccy::vcs::Backend,          // detect(root, PATH) — display only
    pub nodes: BTreeMap<String, VisNode>,  // id → node
    pub order: Vec<String>,                // left-rail order: kind (dec first), then id
    pub edges: Vec<VisEdge>,
    pub ghosts: BTreeMap<String, Ghost>,   // dangling ids: id → who pins it
    pub findings: Vec<Finding>,            // every Graph report, flattened, in graph order
    pub counts: Counts,                    // mirrors `deccy status`
}

pub struct VisNode {
    pub id: String,
    pub short: String,            // ids::abbreviate(&all_ids, &id)
    pub kind: Kind,
    pub kind_type: String,
    pub title: String,
    pub digest: String,           // 64 hex, full; the view abbreviates
    pub rationale: Option<String>,
    pub claims: Vec<ClaimRow>,
    pub head: Vec<PinRow>,
    pub tail: Vec<PinRow>,
    pub bad: Badness,             // counts + flags, drives card badges and ring color
    pub findings: Vec<usize>,     // indices into Model::findings
}

pub struct ClaimRow { pub path: String, pub at: String,
                      pub drift: Option<String>,   // has-digest when drifting
                      pub missing: Option<String> }
pub struct PinRow   { pub target: String, pub at: String, pub stale: Option<(String, String)>,
                      pub unpinned: bool, pub dangling: bool }

pub struct VisEdge { pub from: String, pub to: String,      // tail: pin target → connector; head: connector → pin target
                     pub ends: Vec<End>,                    // Head / Tail, both if both pins agree
                     pub stale: bool, pub unpinned: bool, pub cycle: bool, pub dangling: bool }

pub enum End { Head, Tail }
pub struct Ghost { pub id: String, pub short: String, pub pinned_by: Vec<String> }
pub struct Badness { pub stale: usize, pub unpinned: usize, pub dangling: usize,
                     pub drift: usize, pub missing_claim: usize, pub missing_rationale: bool,
                     pub orphan: bool, pub no_rationale: bool, pub in_cycle: bool, pub broken: bool }
pub struct Counts { /* exactly status's keys, see step 8 */ }

pub struct Finding { pub code: String,      // "stale" | "drift" | "cycle" | "broken" | …
                     pub line: String,      // pre-rendered, from Graph's own line()/render()
                     pub severity: Level,   // Problem | WorkItem
                     pub node: Option<String> }
```

Building it (one pass, all lookups keyed first):

1. `let graph = Graph::load(&root)?`
2. `all_ids: Vec<String> = graph.nodes.keys().cloned().collect()`; `short` for every node via
   `deccy::ids::abbreviate`.
3. Index the reports so lookups are O(1):
   - `stale[(connector, end, id)] = StalePin` from `graph.stale`
   - `unpinned[(connector, end, id)]` from `graph.unpinned`
   - `dangling[(connector, end, id)]` from `graph.dangling`
   - `drift[(id, path)]`, `missing_claim[(id, path)]`, `missing_rationale[id]`
   - `cycle_edges: BTreeSet<(String, String)>` — for each `Cycle.ids`, walk `ids[i] → ids[i+1]`
     and keep the pair when the node actually pins the next one; also every node in a cycle gets
     `in_cycle`.
4. Build `VisNode` from `NodeInfo` (`record.head`/`record.tail` pins), joining the maps above.
5. Build `VisEdge` per pin (dedupe `(from,to)`, merging `ends`). Skip self-pins as edges; they are
   a finding/flag only.
6. Ghosts: every dangling `id` with the set of connectors that pin it.
7. Findings, without duplicates. `graph.problems` already covers conflicted, broken, collision,
   dangling, cycle, missing_claim, missing_rationale and unpinned, so those come from
   `Problem::render()` (severity `Problem`). Add only what `validate` does not report: stale
   (`Stale::lines()`), drift (`Drift::line()`), `orphan <id>`, `no-rationale <id>` (severity
   `WorkItem`). Each carries the node it belongs to (connector for stale/unpinned/dangling; the
   node itself otherwise); a collision names both owners.
8. `counts` copies `status`'s categories exactly so §11 can assert equality. The one judgment the
   model makes: a `Finding` is a `Problem` exactly when `validate` would report it, and a `WorkItem`
   otherwise. That is the difference between "the store is broken" and "somebody has work to do".

Errors: `Graph::load` refuses when `.deccy/nodes` is missing or unreadable. Keep the `Refusal` as-is
in `LoadError::Refusal(Refusal)` and render `reason` + `evidence` lines in the empty-state pane
(`Refusal`'s `Display` already formats them). Don't invent messages.

Per-node extras are read on selection, not during reload:

```rust
deccy::store::read_record_bytes(&root, &id)   // Record tab, exact bytes
fs::read(root.join(".deccy").join(pointer))   // Prose tab, then String::from_utf8_lossy
```

Reading prose directly (not via `store::read_node`) avoids re-validating the whole record just to
show text, and still shows bytes for a record the graph calls broken.

## 6. Layout

Pure function; deterministic; no gpui. Output is world coordinates; the pane applies
`screen = world * zoom + pan`.

```
sizes:   decision 216×64, connector 176×48, ghost 160×40
gaps:    layer dx 110, row dy 28, margin 60
```

1. **Rank.** Longest-path layering on the pin graph, direction tail `pin target → connector` and
   head `connector → pin target`, so
   support/premise sits left of the thing it is wired to. Kahn from in-degree 0; `rank[v] =
   max(rank[u] + 1)`. Remaining nodes (in or downstream of a cycle) are then assigned
   `1 + max(rank of already-ranked predecessors, default -1)` in id order, repeating until stable.
   Termination is guaranteed: rank only reads already-assigned values, and the second loop is
   bounded by the node count.
2. **Order.** Per layer, initial order by id, then four barycenter sweeps (layer `1..n` down, then
   `n-1..0` up): sort each layer by the mean index of its neighbours in the adjacent layer, stable,
   ties by id. Then stack rows: `y = margin + Σ(row + dy)`, and centre each layer vertically on the
   tallest one. `x = margin + Σ(layer width + dx)`.
3. **Edges.** For each `VisEdge`, source = the from card's right edge, target = the to card's left edge,
   cubic bezier with control points at the horizontal midpoint. If the target starts less than 24px
   right of the source (back edge, cycle, same layer), offset the controls vertically by
   `±(80 + 16·k)` where `k` is the edge's index among same-layer edges, so the loop is visible and
   does not overlap its siblings. Arrowhead: a small filled triangle at the target end, rotated to
   the incoming direction (for the straight case: pointing +x).
4. **Ghosts** (dangling pins) sit one layer left of their connector, in that layer's order by id,
   drawn dashed with the id prefix and "missing". The edge into the connector is dashed red.
5. **Bounds** for `f`: union of all rects plus margins; `f` sets the raw
   `zoom = min(pane.w/bw, pane.h/bh)` so the whole graph fits any pane size, then pans so the
   graph's centre lands in the pane's centre. Wheel zoom-out uses a looser relative floor,
   0.8× that same ratio: it may shrink a little past fit but not vanish, stays cursor-anchored
   (no snap or re-centre), and zooming in stays unbounded.

Unit tests (headless, synthetic `Model`):

- chain `a→b→c` gets ranks 0,1,2; fan-in and fan-out; a 3-node cycle still terminates and marks
  all three nodes and all three edges;
- every edge references an existing card (or a ghost); no two cards in a layer overlap;
- `rank(from) < rank(to)` for every non-back edge;
- layout is byte-identical across runs (deterministic) — compare `Vec<(String, Rect)>`.

## 7. Actions

Four commands (five buttons), all read-only or re-assert-only, all through the CLI:

| button | argv (cwd = store root) |
| --- | --- |
| `validate` | `validate` |
| `validate --merge` | `validate --merge` |
| `repin` (connector, badge `stale n`) | `link <id> --repin` |
| `refresh claims` (badge `drift n`) | `claim <id> --refresh` |
| `repin all (n)` | `link <id> --repin` for each stale connector, sequentially |

Every action re-runs the graph load on completion. Nothing else is offered, because nothing else
is safe to drive from a viewer without a way to edit text.

**Binary discovery**, in order, resolved once at startup:

1. `--deccy-bin PATH`
2. `$DECCY_BIN`
3. `deccy` on `PATH` (stat + executable bit, same rule as `vcs::binary_on_path`)
4. `env!("CARGO_MANIFEST_DIR")/../deccy-cli-exp/target/debug/deccy`, then `.../release/deccy`

Missing: action buttons render disabled with the tooltip "deccy binary not found; set DECCY_BIN",
and the status bar says so. The viewer still works.

**Runner** — one at a time, to keep two writers away from one store:

```rust
struct Run { label: String, out: std::io::Result<Output>, started: Instant }   // held, then shown
struct Actions { bin: Option<PathBuf>, task: Option<Task<()>>, last: Option<Run>, log: Vec<Run> }

fn start(&mut self, argv: Vec<String>, cx: &mut Context<AppView>) {
    let Some(bin) = self.bin.clone() else { return };
    let root = self.root.clone();
    self.task = Some(cx.spawn(async move |this, cx| {
        let output = cx.background_executor()
            .spawn(async move { Command::new(&bin).current_dir(&root).args(&argv).output() })
            .await;
        this.update(cx, |view, cx| { view.finish_action(output); cx.notify(); }).ok();
    }));
}
```

Notes that will bite:

- the returned `Task` **must be stored** on the view; dropping it cancels the action;
- `deccy`'s verbs resolve paths against the process cwd, so `current_dir(root)` is mandatory and
  every argv must be relative to the store root (all of ours are);
- the drawer shows `argv.join(" ")`, exit code, stdout, stderr verbatim — refusals print to stderr
  and exit 1, which is exactly what we want to see;
- while `task.is_some()`, buttons are disabled and the status bar shows "running <label>".

**`$EDITOR`.** Spawn through `sh` so `$EDITOR` may carry arguments, and pass the path as `$1` so no
path needs quoting:

```rust
fn open_in_editor(&self, path: PathBuf) {
    let editor = std::env::var("VISUAL").or_else(|_| std::env::var("EDITOR"))
        .unwrap_or_else(|_| "open -t".into());
    let _ = Command::new("/bin/sh")
        .arg("-c").arg(format!("exec {editor} \"$1\""))
        .arg("sh").arg(path).current_dir(&self.root).spawn();
}
```

Inherited stdio means a terminal editor (`vim`, `hx`) attaches to the terminal the app was launched
from — which is how this thing is launched. Launched from Finder there is no `$EDITOR`, and `open
-t` is the fallback. Note it in the README; second-order fix (Terminal.app via `osascript`) is not
worth the code.

**Clipboard.** `cx.write_to_clipboard(ClipboardItem::new_string(id))` on node click, then a toast
"copied <id8>" for 2s. Detail-panel header also has a copy affordance (same call) so keyboard-only
selection can copy without clicking a card.

## 8. Watching and reloading

`notify 9` with the default `RecommendedWatcher`, watching `.deccy/nodes` and `.deccy/rationale`
recursively (rationale too, so prose edits reload the Prose tab; if the second `watch` fails, keep
going). The watcher handle must be held by `AppView` — dropping it stops events.

Debounce in the gpui loop rather than in the callback:

```rust
// in AppView::new — a failed watcher is a status-bar warning, not a failure to open
let (tx, rx) = std::sync::mpsc::channel();
let watcher = watch::spawn(&root, tx).ok();              // held in AppView
self.watch_task = Some(cx.spawn(async move |this, cx| {
    loop {
        cx.background_executor().timer(Duration::from_millis(150)).await;
        if rx.try_iter().next().is_some() {
            // coalesce a burst: one more tick, then load
            cx.background_executor().timer(Duration::from_millis(150)).await;
            rx.try_iter().for_each(drop);
            this.update(cx, |view, cx| { view.reload(cx); }).ok();
        }
    }
}));
```

Reload state machine, in `AppView`:

```
reloading: bool       // a load task is in flight
again: bool           // another reload was requested while in flight
```

`reload()` sets `again = true` and returns if `reloading`, else spawns the load, sets
`reloading = true`, and on completion applies the model, clears the flag, and calls `reload()`
again if `again` was set. Keep the previous model visible (no flicker) while a reload is in flight;
on refusal, keep the model and show the error in the drawer.

The selected node and the viewport survive a reload when the node still exists; if it vanished,
selection clears and the centre stays put. `f` is only applied automatically on the *first*
successful load.

## 9. gpui notes for 0.2.2

Confirmed against the vendored source and examples (`~/.cargo/registry/src/*/gpui-0.2.2`):

- bootstrap: `Application::new().run(|cx: &mut App| { … cx.open_window(WindowOptions {
  window_bounds: Some(WindowBounds::Windowed(Bounds::centered(None, size(px(1440.), px(900.)), cx))),
  ..Default::default() }, |window, cx| cx.new(|cx| AppView::new(window, cx))).expect("window");
  cx.activate(true) })`. The window title is `window.set_window_title(&title)` on the first render
  (`deccy-gui — <store basename>`).
- there is **no** element transform/scale in `Style`, so zoom is manual: multiply every explicit
  `px(...)` — card width, height, font size, gaps, bezier control offsets, stroke width — by
  `zoom`. Every size therefore goes through `theme::scale`; never hard-code a px in the pane.
  `theme::scale` is linear (`value * zoom`) with no fixed clamp, so text, padding and strokes
  track the card/header geometry at every zoom. Fit-to-pane is the raw ratio so the full graph
  always fits the pane; manual zoom-out is floored at 0.8× that ratio (a looser, dynamic limit),
  and zoom-in is unbounded.
- `canvas(|bounds, window, cx| T, |bounds, T, window, cx| ())` closures are `'static + FnOnce`:
  build the edge geometry into a `Vec<…>`, then `move` a clone into the paint closure. The canvas
  goes first in the pane's children so cards paint on top; both live in one `div().relative()`.
- paint with `window.paint_path(PathBuilder::fill()…build().unwrap(), color)`; strokes need
  `PathBuilder::stroke(px(w))`, dashes via `.dash_array(&[px(6.), px(4.)])`.
- text wraps automatically when the parent gives a definite width and `WhiteSpace::Normal`; use
  `.line_clamp(1)` on card titles (deccy titles are one line) and no wrapping tricks elsewhere.
  `line_height` must scale with font size.
- scroll: `.on_scroll_wheel(cx.listener(Self::on_scroll))` on the pane; `ScrollDelta::Pixels(p)` or
  `Lines(p)`. Plain scroll zooms at the cursor (`1.0025^dy`, with
  `pan = cursor - (cursor - pan) * (new / old)`); zoom-out is floored at 0.8× the current fit
  ratio (no snapping or re-centring; at or below the floor an out-step is a no-op) while zoom-in
  is unbounded;
  shift or horizontal-only pans; `ScrollDelta::Lines` scales by 12px.
- element event callbacks receive `&mut App`, not the view context: every handler is
  `cx.listener(Self::…)`, which yields `(&mut Self, &E, &mut Window, &mut Context<Self>)`.
- pan: `on_mouse_down(MouseButton::Left, …)` sets `dragging`, `on_mouse_move` adds delta while
  dragging, `on_mouse_up` clears. Mouse-move events are only delivered while the pointer is over
  the pane, which is sufficient.
- keyboard: `div().track_focus(&self.focus).on_key_down(cx.listener(Self::on_key))` on the root,
  with `self.mode: Normal | Search` deciding what a key means. This deliberately skips
  `actions!`/`cx.bind_keys`: with mode-aware handling there is no context-predicate puzzle about
  whether `j` should jump or type, and the only focusable element is the root (the search field is
  painted text, not a widget). `window.focus(&self.focus)` once at startup. Keep the one global
  binding that matters, `KeyBinding::new("cmd-q", Quit, None)` + `cx.on_action(|_: &Quit, cx|
  cx.quit())`, so the app can quit from the keyboard. If real actions are ever wanted,
  `div().on_action(cx.listener(Self::f))` is the typed route (0.2.2: `Context::listener` yields
  `Fn(&A, &mut Window, &mut App)`; `App::on_action` is `Fn(&A, &mut App)`).
- search input is a minimal key-driven field: `on_key` appending `ev.keystroke.key_char`, a
  `backspace` branch, explicit `Enter`/`Esc`. No cursor, selection, IME or focus ring — the ~700-line
  `examples/input.rs` `EntityInputHandler` implementation is the drop-in upgrade if that ever
  matters.
- toast and drawer are plain conditional children with a `cx.notify()` timer task; no overlay layer
  needed.
- keep every spawned `Task` (reload, watch loop, actions, toast expiry) in a field. Dropping a
  `Task` cancels it.

## 10. Build order

Each step ends with something visible and verifiable.

1. **Prereqs** (§2). Metal toolchain, smoke window. 30–60 min, mostly download.
2. **Skeleton** — Cargo.toml, main.rs, theme, model.rs, layout.rs, a view that renders the left
   rail from a loaded `Model` and a debug `div` listing counts. `cargo test` green for model/layout.
   `cargo run -- ../deccy-new` shows 7 nodes and `stale 0 drift 0 problems 0`.
3. **Graph pane** — cards, canvas edges, selection, hover, pan/zoom, fit. Check against
   `deccy list`/`show`: 7 cards, 6 edges (2 pins from `prlmzxwq`, 4 from `yrokxxsm`).
4. **Panels** — toolbar, search, filters, detail tabs + prose + record, status bar, findings list.
5. **Actions** — discovery, runner, buttons, drawer, clipboard, `$EDITOR`.
6. **Watcher + keys + empty/error states** — notify, reload state machine, keymap, no-store pane.
7. **Polish** — README with the run recipe and keymap, window title `deccy-gui — <store basename>`,
   screenshot, and the acceptance script below recorded in the README.

If step 2's `Graph::load` call fights the path dependency, the fallback is to shell out to
`deccy list --json`/`show --json` and hand-parse `.deccy/nodes/*.json`; but that loses digests,
staleness and every finding, so spend the time on the path dependency instead.

## 11. Testing and acceptance

### Fixtures

`deccy-new` (in `/Users/galen/projects/verrific/deccy-new`) is the happy-path store: 7 nodes, 5
decisions, 2 connectors, 6 pins/edges, prose for every node, no findings. Use it for looks.

`/tmp/vis-demo` (script below) has all three work-item classes at once:

```sh
DECCY=/Users/galen/projects/verrific/deccy-cli-exp/target/debug/deccy
rm -rf /tmp/vis-demo && mkdir -p /tmp/vis-demo && cd /tmp/vis-demo
$DECCY init
printf 'alpha\n' > alpha.md; printf 'beta\n' > beta.md
A=$(printf 'Alpha reason.\n' | $DECCY new --kind decision --type text --title "Alpha" --claim alpha.md --rationale -)
B=$(printf 'Beta reason.\n'  | $DECCY new --kind decision --type text --title "Beta"  --claim beta.md  --rationale -)
C=$(printf 'Why A implies B.\n' | $DECCY new --kind connector --type non-contradiction \
     --title "A implies B" --tail $A --head $B --rationale -)
printf 'edited\n' >> alpha.md                 # drift on A
$DECCY describe $B --title "Beta, renamed"    # stale pin on C
$DECCY status                                 # stale 1, drift 1
```

Cycles/ghosts, by hand (both records stay valid JSON):

```sh
cp -r /tmp/vis-demo /tmp/vis-weird && cd /tmp/vis-weird
# dangling: point C's head pin at a well-formed id nobody owns
python3 - <<'PY'
import json,glob
for f in glob.glob('.deccy/nodes/*.json'):
    d=json.load(open(f))
    if d['kind']=='connector':
        d['head'][0]['id']='z'*32
        json.dump(d,open(f,'w'),indent=2); break
PY
```

For a cycle, create two skeleton connectors and hand-write their tails to pin each other (each
record stays valid; the `at` digests are deliberately wrong, which also exercises stale):

```sh
cp -r /tmp/vis-demo /tmp/vis-cycle && cd /tmp/vis-cycle
X=$($DECCY new --kind connector --type review-criteria --title "Loop X")
Y=$($DECCY new --kind connector --type review-criteria --title "Loop Y")
python3 - "$X" "$Y" <<'PY'
import json, sys
x, y = sys.argv[1], sys.argv[2]
for me, other in ((x, y), (y, x)):
    path = f".deccy/nodes/{me}.json"
    record = json.load(open(path))
    record["tail"] = [{"at": "0" * 64, "id": other}]
    json.dump(record, open(path, "w"), indent=2)
PY
$DECCY validate        # cycle <X> -> <Y> -> <X>
$DECCY status          # stale 2
```

The graph paints the loop's edges red and the findings list gets the cycle row; the stale pins show
as two amber edges. `deccy link --repin` on either connector breaks nothing, which is exactly what
the `repin` button should prove.

### Headless tests (`cargo test`)

- `model.rs`: unreadable/missing store yields `LoadError::Refusal` (not a panic); a store with one
  decision + one connector yields exactly one edge with `ends == [Head]`; stale/unpinned/dangling
  pins map onto the right `PinRow` and `VisEdge`; dedupe keeps both ends; findings indices are
  stable and point at existing nodes.
- `layout.rs`: the invariants in §6.
- No gpui test context needed; do not use `TestAppContext` (it drags in the whole platform).

### Acceptance script (manual, one pass)

1. `cargo run -- ../deccy-new` — 7 cards, 6 arrows; tail arrows leave premises and point into
   connectors, head arrows leave connectors and point into conclusions; status bar equals
   `deccy status`'s counts, `vcs jj`.
2. Click "E-decision-details": clipboard has its 32-char id; Prose tab shows the rationale;
   Record tab shows the exact file bytes; all 4 pins listed, all clean.
3. `cargo run -- /tmp/vis-demo` — stale badge on C, drift badge on A, findings 2. Prose for A and
   C renders. Claim row for `alpha.md` shows drift and clicking it opens `$EDITOR`.
4. Detail of C → `repin` → drawer shows `id <C>` and exit 0; badges and counts drop to `stale 0`
   and match `deccy status` in the terminal.
5. Detail of A → `refresh claims` → drift clears; `deccy status` agrees.
6. `validate` → drawer `valid 0 problems`; `validate --merge` → either silent or the real merge
   report, exit code shown.
7. With the app open, run `deccy describe <B> --title "Beta the second"` in another terminal — card
   title updates within ~300ms, no manual reload, selection and zoom survive.
8. Rename `.deccy` away and hit `r` — full-pane refusal with `deccy init` hint, no panic; restore
   and `r` recovers.
9. `/beta` dims everything else; `Esc` restores; `f` refits after a pan/zoom.

## 12. Risks

| risk | mitigation |
| --- | --- |
| **Metal toolchain missing** — hard blocker, big download | §2, verified with the smoke crate before any vis code exists |
| gpui 0.x API drift | pin `=0.2.2`, copy signatures from the vendored examples, not from docs on the web |
| first build 5–10 min, several hundred crates | one dependency tree; no UI kit, no `rfd`, no `image`; `opt-level = 1` in dev |
| zoom without transforms | every size goes through linear `theme::scale` (no clamp); card titles and grouped lane headers are one clipped line, so nothing reflows or spills |
| canvas paint is `'static` | precompute `Vec<EdgeGeom>` and move a clone into the closure |
| dropped `Task` cancels work | all tasks live in named `Option<Task<…>>` fields |
| two actions racing one store | single-slot runner; buttons disabled while `task.is_some()` |
| watcher storms on editor save | 150ms tick plus a second drain before loading; only events touching `.deccy/nodes` or `.deccy/rationale` are considered |
| path dependency breaks when deccy-cli-exp reformats records | that is the point — a format change is a compile error or a visible diff, not a silent misread |
| huge stores (1k+ nodes) | edges and cards are culled against the viewport; left rail switches to `uniform_list` if it gets slow; culling is a `retain` on a precomputed rect list, no change to the model |

## 13. Later, if it earns it

- collapsed connectors mode (one tail + N heads → N labelled edges head→tail, hiding the connector
  card) — the view the old VSCode viewer had, on top of the same model;
- rationale search (cache the bytes from the Prose tab reads and match them too);
- `deccy new`/`describe`/`link` authoring with the `examples/input.rs` text field;
- conflict-aware load: `vcs::open` → `conflicts()` → `Graph::load_with_conflicts`, so conflicted
  records are reported as conflicted instead of broken;
- a real markdown renderer for prose, and clickable claim paths that select the owning node from a
  `collision` finding.
