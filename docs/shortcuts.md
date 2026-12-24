# Keyboard & Mouse Reference

On **macOS**, the platform modifier is Command (`⌘`) and the alt modifier is Option (`⌥`). On **Linux and Windows**, the platform modifier is `Ctrl` and the alt modifier is `Alt`.

---

## Global Shortcuts

These shortcuts work from every focus state (graph, search input, built-in editor, and terminal):

| macOS | Linux / Windows | Action |
| --- | --- | --- |
| `⌃`` (`Ctrl+``) | `Ctrl+`` | Open the bottom drawer on the `Terminal` tab and focus the shell; press again when `Terminal` is open to close the drawer. |
| `⌘q` | `Ctrl+Q` | Quit `deccy-gui`. If the built-in editor has unsaved changes, the first press warns and the second quits. If an agent is running, the first press warns and the confirmed second press cancels the agent and quits. |

---

## Graph View Shortcuts

Active whenever the graph view owns focus (i.e., the search input is not focused, the built-in editor is closed, and the terminal is not focused):

| macOS | Linux / Windows | Action |
| --- | --- | --- |
| `/` | `/` | Focus the toolbar search input. |
| `j` or `↓` | `j` or `↓` | Select the next visible node in store order (wraps; skips collapsed-away nodes, and connectors when `hide connectors` is on). |
| `k` or `↑` | `k` or `↑` | Select the previous visible node in store order (wraps; skips collapsed-away nodes, and connectors when `hide connectors` is on). |
| `Enter` | `Enter` | Pan the viewport to center the selected card at the current zoom level. |
| `f` | `f` | Zoom and pan to fit the entire visible graph inside the center canvas. |
| `r` | `r` | Reload the store from disk (keeping the current viewport and moved card positions). In conflict mode, also re-list conflicts and reconcile the open workspace. |
| `v` | `v` | Run `deccy validate`. |
| `d` | `d` | Toggle **Compare** in the shared left overlay slot (the toolbar `diff` button and the Compare overlay's `✕` button do the same). Opening Compare closes conflict mode, and vice versa. |
| `c` | `c` | Toggle [conflict mode](conflicts.md#entering-and-leaving-conflict-mode) (the toolbar `conflicts N` indicator, shown only while conflicts exist or conflict mode is open, does the same). Keeps its typing meaning in the search field, editor and terminal. |
| `h` | `h` | Toggle the non-modal **history overlay** in the shared left overlay slot (the toolbar `history` button and the overlay's `✕` button do the same). |
| `[` | `[` | Replay previous focus: move the primary selected branch's history focus one replay position backward. |
| `]` | `]` | Replay next focus: move the primary selected branch's history focus one replay position forward. |
| `⌘c` | `Ctrl+C` | Copy the selected node's full 32-character ID to the clipboard and show a 2-second toast. |
| `⌘,` | `Ctrl+,` | Open or close the `settings` dialog. |
| `Esc` | `Esc` | Dismiss the topmost active layer in priority order (see [Escape Key Priority](#escape-key-priority) below). |

Expanding and collapsing decisions has **no keyboard shortcut** — use the card `+` / `-` sign, the card context menu's `expand` / `collapse` toggle, or `expand all` / `collapse all` in the toolbar `actions ▾` menu (see [Mouse & Trackpad Reference](#mouse--trackpad-reference) below and [Expanding & Collapsing Decisions](interface-and-graph.md#expanding--collapsing-decisions)).

### History Overlay Shortcuts

The history overlay is non-modal, so these keys work in graph focus while it is open or closed. They ignore modifiers and keep their typing meaning in the search field, built-in editor, terminal and elsewhere text is focused:

| Key | Action |
| --- | --- |
| `h` | Toggle the history overlay in the shared overlay slot. |
| `[` / `]` | Move the primary branch's replay focus to the previous / next position along its base-to-focus track. |
| `d` | Open Compare in the overlay slot (closing the history overlay's slot presence until Compare closes). |
| `c` | Open conflict mode in the overlay slot. |

Replay base changes are mouse actions: secondary-click (right-click) a revision row to set the primary branch's base there, and click `reset base` in the overlay header to restore the fork/root base. The legacy `b`, `l` and `o` history shortcuts were removed.

---

## Search Input Shortcuts

Active while the toolbar `search` field is focused:

| macOS | Linux / Windows | Action |
| --- | --- | --- |
| Printable keys, `⌫`, arrows | Printable keys, `Backspace`, arrows | Edit the search query (supports selection, clipboard paste, word deletion, and IME). |
| `Enter` | `Enter` | Select the next matching node in store order (wraps); there is no previous-match shortcut. |
| `Esc` | `Esc` | Clear the search query, exit search mode, restore the pre-search expansion (the selected node stays selected/visible/open — see [Expanding & Collapsing Decisions](interface-and-graph.md#expanding--collapsing-decisions)), and return focus to the graph. |

---

## Built-in Code Editor Shortcuts

Active while a file is open in the built-in code editor (and the terminal is not focused):

| macOS | Linux / Windows | Action |
| --- | --- | --- |
| `⌘s` | `Ctrl+S` | Save the file to disk and reload the store. |
| `⌥z` | `Alt+Z` | Toggle soft line wrapping (`wrap on` / `wrap off`). |
| `Esc` | `Esc` | Close the editor when clean. When dirty, the first press warns (`unsaved — esc again to discard`) and the second press discards changes and closes. |
| Standard editing keys | Standard editing keys | Cursor movement, selection, copy/cut/paste, undo/redo. |

---

## Diff Viewer Shortcuts

Active while a centre text diff is open (and no editor is open):

| macOS | Linux / Windows | Action |
| --- | --- | --- |
| `⌥z` | `Alt+Z` | Toggle soft line wrapping (`wrap on` / `wrap off`). The viewer header's `wrap off`/`wrap on` button does the same. |
| `Esc` | `Esc` | Close the text-diff viewer and return to the graph or Compare overlay. |
| Scroll | Scroll | Scroll vertically through the diff; without wrapping, shift-scroll or the horizontal scrollbar scrolls long lines sideways. |

---

## Conflict Mode Shortcuts

Active in graph view while conflict mode is open (the conflict list owns the shared left overlay slot and the workspace owns the center):

| macOS | Linux / Windows | Action |
| --- | --- | --- |
| `c` | `c` | Toggle conflict mode off (the conflict overlay's `✕` button does the same). |
| `r` | `r` | Reload the store: re-list conflicts and reconcile the open workspace (the overlay header's `↻` button does the same). Needed after resolving a conflict outside `.deccy/` in the terminal — the watcher covers `.deccy/` only. |
| `Esc` | `Esc` | Close the conflict workspace when a conflict is selected, leaving conflict mode (the overlay list) open; see [Escape Key Priority](#escape-key-priority). |

Resolution itself is button-driven in the workspace (`take side`, `mark resolved`, per-region choices and `apply regions`); see [Conflicts](conflicts.md#resolving-conflicts). Opening the conflicted file in the editor (`open editor`) puts the editor above the workspace: `⌘s` saves the file but does not complete the VCS resolution — use `mark resolved` afterwards.

---

## Terminal Drawer Shortcuts

Active while the drawer's `Terminal` tab is focused (click inside the terminal pane or press `⌃``):

| macOS | Linux / Windows | Action |
| --- | --- | --- |
| `Esc` | `Esc` | Release keyboard focus from the terminal back to the graph (or open editor) without closing the drawer. |
| `⌘v` | `Ctrl+V` | Paste clipboard text into the shell (and jump to bottom of scrollback). |
| `⌘c` (with a text selection) | `Ctrl+C` (with a text selection) | Copy the selected terminal text to the clipboard. With no selection, `Ctrl+C` interrupts the shell as usual. |
| `⌘←` / `⌘→` | `Ctrl+A` / `Ctrl+E` | Move cursor to the start / end of the shell line (`0x01` / `0x05`). |
| `⌘⌫` | `Ctrl+U` | Kill the current shell line (`0x15`). |
| `⌥←` / `⌥→` | `Ctrl+←` / `Ctrl+→` or `Alt+←` / `Alt+→` | Move cursor backward / forward by one word (`ESC b` / `ESC f`). |
| `⌥⌫` | `Ctrl+Backspace` or `Alt+Backspace` | Delete the previous word (`0x17` / `Ctrl-W`). |
| `Ctrl+<key>`, arrows, `Tab`, `Enter` | `Ctrl+<key>`, arrows, `Tab`, `Enter` | Sent directly to the PTY shell process. |

---

## Escape Key Priority

Because `Esc` is used across several contexts, `deccy-gui` resolves it in a deterministic order:

1. **Built-in Editor Open**: Closes the editor if clean, or arms/confirms the unsaved-changes discard warning if dirty.
2. **Centre Text-Diff Viewer Open**: Closes the viewer only, returning the center to the graph or Compare overlay and leaving Compare, the history overlay, the search query, filters, settings and selection alone; a second `Esc` follows the rest of this list.
3. **Conflict Workspace Open (a conflict selected)**: Closes the workspace only, leaving conflict mode (the overlay list) open and the node selection alone. With no conflict selected, `Esc` falls through to the rest of this list and does not leave conflict mode.
4. **Context Menu Open**: Closes the graph-card or claim context menu.
5. **Actions or Filters Popover Open**: Closes the open `actions ▾` or `filters ▾` popover.
6. **Search Input Active**: Clears the search query, restores the pre-search expansion (keeping the selected node visible/open), and blurs the search field.
7. **Agent Composer Open**: Closes the agent composer dialog and keeps the node selection intact.
8. **Settings Dialog Open**: Closes the settings modal dialog.
9. **Node Selected**: Clears the current node selection in the graph.

---

## Mouse & Trackpad Reference

| Target | Gesture | Action |
| --- | --- | --- |
| **Graph Card** | Left-click | Select the card (dims non-neighbours; leaves search input focus). |
| **Graph Card `+` / `-`** | Left-click on the `+` / `-` sign | Expand (`+`) or collapse (`-`) the card's directly connected decisions. The sign is a larger high-contrast chip at the right side of the card's top row (still just `+` / `-`, no count). Does not select the card, start a drag, or open a menu. Hidden in Compare. Manual expand/collapse during an active search is preserved across search-query refreshes. |
| **Graph Card** | Platform-click (`⌘`-click / `Ctrl`-click) | Toggle the card in or out of the multi-node selection. |
| **Graph Card / Canvas** | Platform-drag (`⌘`-drag / `Ctrl`-drag) | Draw a marquee and add every visible real card it intersects to the selection. On a card, a drag past the click threshold does not toggle that card off; a small platform-click on empty canvas is a no-op. |
| **Graph Card** | `Shift`-click | Extend the multi-node selection over the visible store-order range from the anchor to the clicked card. |
| **Graph Card** | Left-drag | Move the card to a custom position (reveals `reset` in the toolbar). Flow layout only: with `group by type` on (the default) cards cannot be repositioned — a press selects the card and a drag pans the canvas. Turn grouping off in the settings dialog (`⌘,`) to drag cards. |
| **Graph Card** | Hover | Open the card's detail popover (full title, short ID beside the literal kind `decision` or `connector`, and one plain-text warnings line). |
| **Graph Card** | Right-click | Open the context menu: `ask agent (N)…` on a working-tree basis (absent on a revision basis), `copy id`, `open claims in editor`, `open rationale in editor`, `validate store`, `centre on card`, and the single `expand`/`collapse` toggle for the right-clicked card (disabled when not applicable, and while Compare is open). |
| **Empty Graph Canvas** | Left-click | Deselect the current node and leave search input focus. |
| **Empty Graph Canvas** | Left-drag | Pan the graph viewport. |
| **Graph Pane** | Scroll wheel / two-finger vertical scroll | Zoom in (scroll up) or zoom out (scroll down) anchored at the cursor. |
| **Graph Pane** | `Shift` + scroll wheel, or horizontal scroll | Pan the graph viewport. |
| **History Overlay Branch Head** | Left-click | Select/toggle the branch, or promote it to primary; the primary has one focus handle and base marker. |
| **History Overlay Revision Row** | Left-click | Select/promote the branch that owns that revision and focus that change — any listed row works, including other branches and rows below the current base (the base extends to its parent, resettable with `reset base`). The working-tree row focuses the current branch on the working tree. |
| **History Overlay Revision Row** | Right-click | Set the primary branch's base to that revision (base override; reset with `reset base` in the overlay header). |
| **History Overlay Focus Handle** | Drag | Move that branch's replay focus to the nearest position along its track; the dragged branch becomes primary so its handle is the solid/active one. |
| **History Overlay `✕`** | Left-click | Close the history overlay. |
| **History Overlay `return to working tree`** | Left-click | Return to the working tree (selects/promotes the current branch, restores writable scope). |
| **Compare From / To** | Left-click | Arm the marker for that side, or disarm it if already armed. |
| **Compare History Row** | Left-click | Relocate the armed marker to that side, or preview the change/parent comparison when no marker is armed. |
| **Compare `⇄` / `↻` / `✕`** | Left-click | Swap sides and recompute, refresh history and recompute, or close Compare. |
| **Claim Path (`Details` Tab)** | Left-click | Open the claimed file in the built-in code editor on a plain working tree; in Compare, on a historical/revision basis, or for an accumulated-marked node, open its content diff in the centre viewer instead. |
| **Claim Path (`Details` Tab)** | Right-click | Open context menu (`open in editor`, `copy claim path`). |
| **Rationale Tab `edit`** | Left-click | Open the rationale in the editor on a plain working tree; in Compare, on a historical/revision basis, or for an accumulated-marked node, open the rationale content diff in the centre viewer instead. |
| **Right Inspector / Drawer Grip** | Left-drag | Resize the right inspector rail or the open bottom drawer height (the drawer grip only exists while open). |
| **Terminal Pane** | Left-click | Capture keyboard focus for the PTY shell. |
| **Terminal Pane** | Drag | Select text (highlighted while dragging); copy with `⌘c` / `Ctrl+C`. |
| **Terminal Pane** | Scroll wheel / trackpad scroll | Scroll through the 1,000-line terminal scrollback buffer (wheel down goes back in history). |
| **Conflict Row (conflict mode)** | Left-click | Select the conflict and load it into the centre workspace. |
| **`conflicts N` Toolbar Indicator** | Left-click | Toggle conflict mode. Shown only while `N > 0` or conflict mode is open. |
| **Conflict Overlay `↻` Button** | Left-click | Reload the store and re-list conflicts (same as `r` in graph view). |
| **Conflict Overlay `✕` Button** | Left-click | Leave conflict mode entirely. |
| **Conflict Workspace `✕` Button** | Left-click | Close the workspace only; conflict mode (the overlay list) stays open. |
| **`take side` / `mark resolved` / `apply regions` Buttons** | Left-click | Resolve the selected conflict whole-side, after a manual edit, or by the chosen regions. Disabled while a `deccy` action, agent run, or resolution is in progress; `apply regions` also stays disabled until every region is chosen. See [Conflicts](conflicts.md#resolving-conflicts). |
| **Drawer Header Arrow** | Left-click | The single `▴` / `▾` arrow at the right end of the drawer header line (with the `Terminal` / `Outputs` / `Agent` tabs) toggles the bottom drawer; there is no separate `open`/`close` button in the status bar. |
