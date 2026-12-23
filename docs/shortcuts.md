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
| `f` | `f` | Zoom and pan to fit the entire visible graph inside the center pane. |
| `r` | `r` | Reload the store from disk (keeping the current viewport and moved card positions). |
| `v` | `v` | Run `deccy validate`. |
| `d` | `d` | Toggle [diff mode](diff-view.md#entering-and-leaving-diff-mode) (a toolbar `diff` button and the left pane's `✕` button do the same). Entering diff mode closes conflict mode, and vice versa. |
| `c` | `c` | Toggle [conflict mode](conflicts.md#entering-and-leaving-conflict-mode) (the toolbar `conflicts N` button and the `actions` menu's `conflicts (N)` row do the same). Keeps its typing meaning in the search field, editor and terminal. |
| `⌘c` | `Ctrl+C` | Copy the selected node's full 32-character ID to the clipboard and show a 2-second toast. |
| `⌘,` | `Ctrl+,` | Open or close the `settings` dialog. |
| `Esc` | `Esc` | Dismiss the topmost active layer in priority order (see [Escape Key Priority](#escape-key-priority) below). |

Expanding and collapsing decisions has **no keyboard shortcut** — use the card `+` / `-` sign, the card context menu's `expand` / `collapse` items, or `expand all` / `collapse all` in the toolbar `actions ▾` popover (see [Mouse & Trackpad Reference](#mouse--trackpad-reference) below and [Expanding & Collapsing Decisions](interface-and-graph.md#expanding--collapsing-decisions)).

---

## Search Input Shortcuts

Active while the toolbar `search…` field is focused:

| macOS | Linux / Windows | Action |
| --- | --- | --- |
| Printable keys, `⌫`, arrows | Printable keys, `Backspace`, arrows | Edit the search query (supports selection, clipboard paste, word deletion, and IME). |
| `Enter` | `Enter` | Select the next matching node in store order (wraps). |
| `Shift-Enter` | `Shift-Enter` | Select the previous matching node in store order (wraps). |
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

Active while a centre-pane text diff is open (and no editor is open):

| macOS | Linux / Windows | Action |
| --- | --- | --- |
| `⌥z` | `Alt+Z` | Toggle soft line wrapping (`wrap on` / `wrap off`). The viewer header's `wrap off`/`wrap on` button does the same. |
| `Esc` | `Esc` | Close the text-diff viewer and return to the graph. |
| Scroll | Scroll | Scroll vertically through the diff; without wrapping, shift-scroll or the horizontal scrollbar scrolls long lines sideways. |

---

## Conflict Mode Shortcuts

Active in graph view while conflict mode is open (the conflict list owns the left pane and the workspace the centre pane):

| macOS | Linux / Windows | Action |
| --- | --- | --- |
| `c` | `c` | Toggle conflict mode off (the list pane's `✕` button does the same). |
| `r` | `r` | Reload the store: re-list conflicts and reconcile the open workspace (the list header's `↻` button does the same). Needed after resolving a conflict outside `.deccy/` in the terminal — the watcher covers `.deccy/` only. |
| `Esc` | `Esc` | Close the conflict workspace when a conflict is selected, leaving conflict mode (the list pane) open; see [Escape Key Priority](#escape-key-priority). |

Resolution itself is button-driven in the workspace (`take side`, `mark resolved`, per-region choices and `apply regions`); see [Conflicts](conflicts.md#resolving-conflicts). Opening the conflicted file in the editor (`open in editor`) puts the editor above the workspace: `⌘s` saves the file but does not complete the VCS resolution — use `mark resolved` afterwards.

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
2. **Centre Text-Diff Viewer Open**: Closes the viewer only, returning the centre to the graph and leaving diff mode, the search query, filters, settings and selection alone; a second `Esc` follows the rest of this list.
3. **Conflict Workspace Open (a conflict selected)**: Closes the workspace only, leaving conflict mode (the list pane) open and the node selection alone. With no conflict selected, `Esc` falls through to the rest of this list and does not leave conflict mode.
4. **Terminal Focused**: Releases keyboard focus from the terminal back to the editor (if open) or graph view.
5. **Search Input Active**: Clears the search query, restores the pre-search expansion (keeping the selected node visible/open), and blurs the search field.
6. **Agent Composer Open**: Closes the agent composer dialog and keeps the node selection intact.
7. **Settings Dialog Open**: Closes the settings modal dialog.
8. **Filters Popover Open**: Closes the `filters` dropdown menu.
9. **Node Selected**: Clears the current node selection in the graph.

---

## Mouse & Trackpad Reference

| Target | Gesture | Action |
| --- | --- | --- |
| **Graph Card** | Left-click | Select the card (dims non-neighbours; leaves search input focus). |
| **Graph Card `+` / `-`** | Left-click on the `+` / `-` sign | Expand (`+`) or collapse (`-`) the card's directly connected decisions. The sign is a larger high-contrast chip at the right side of the card's top row (still just `+` / `-`, no count). Does not select the card, start a drag, or open a menu. Hidden in diff mode. Manual expand/collapse during an active search is preserved across search-query refreshes. |
| **Graph Card** | Platform-click (`⌘`-click / `Ctrl`-click) | Toggle the card in or out of the multi-node selection (working tree only). |
| **Graph Card / Canvas** | Platform-drag (`⌘`-drag / `Ctrl`-drag) | Draw a marquee and add every visible real card it intersects to the selection (working tree only). On a card, a drag past the click threshold does not toggle that card off; a small platform-click on empty canvas is a no-op. |
| **Graph Card** | `Shift`-click | Extend the multi-node selection over the visible store-order range from the anchor to the clicked card (working tree only). |
| **Graph Card** | Left-drag | Move the card to a custom position (reveals `reset` in the toolbar). Flow layout only: with `group nodes by type` on (the default) cards cannot be dragged — a press only selects the card. Turn grouping off in the settings dialog (`⌘,`) to drag cards. |
| **Graph Card** | Hover | Open the card's detail popover (kind/type, full title, plain-text warnings and findings). |
| **Graph Card** | Right-click | Open context menu (`ask agent (N)…` on the plain working tree, `copy id`, `open claims in editor`, `open rationale in editor`, `validate store`, `centre on card`, `expand`, `collapse`). The `expand` / `collapse` items act on the right-clicked card (never the selection), are disabled when not applicable, and are disabled in diff mode. |
| **Empty Graph Canvas** | Left-click | Deselect the current node and leave search input focus. |
| **Empty Graph Canvas** | Left-drag | Pan the graph viewport. |
| **Graph Pane** | Scroll wheel / two-finger vertical scroll | Zoom in (scroll up) or zoom out (scroll down) anchored at the cursor. |
| **Graph Pane** | `Shift` + scroll wheel, or horizontal scroll | Pan the graph viewport. |
| **Claim Path (`Details` Tab)** | Left-click | Open the claimed file in the built-in code editor. |
| **Claim Path (`Details` Tab)** | Right-click | Open context menu (`open in editor`, `copy claim path`). |
| **Markdown Link (`Rationale` Tab)** | Left-click | Open the URL in the system web browser. |
| **Right Rail / Drawer Divider** | Left-drag | Resize the right inspector rail or bottom drawer height. |
| **Terminal Pane** | Left-click | Capture keyboard focus for the PTY shell. |
| **Terminal Pane** | Drag | Select text (highlighted while dragging); copy with `⌘c` / `Ctrl+C`. |
| **Terminal Pane** | Scroll wheel / trackpad scroll | Scroll through the 1,000-line terminal scrollback buffer (wheel down goes back in history). |
| **Conflict Row (conflict mode)** | Left-click | Select the conflict and load it into the centre workspace. |
| **`conflicts N` Toolbar Button / `conflicts (N)` Actions Row** | Left-click | Toggle conflict mode. The toolbar button is shown only while `N > 0` or conflict mode is open; the actions row is always present. |
| **Conflict List `↻` Button** | Left-click | Reload the store and re-list conflicts (same as `r` in graph view). |
| **Conflict List `✕` Button** | Left-click | Leave conflict mode entirely. |
| **Conflict Workspace `✕` Button** | Left-click | Close the workspace only; conflict mode (the list pane) stays open. |
| **`take side` / `mark resolved` / `apply regions` Buttons** | Left-click | Resolve the selected conflict whole-side, after a manual edit, or by the chosen regions. Disabled while a `deccy` action or agent is running; `apply regions` also stays disabled until every region is chosen. See [Conflicts](conflicts.md#resolving-conflicts). |


## History lens

| Key | Action |
| --- | --- |
| `[` / `]` | Previous / next change along the focused branch |
| `b` | Toggle the branch picker/search |
| `l` | Toggle layer markers |
| `o` | Toggle origin/provenance markers |

These shortcuts ignore modifiers and keep their typing meaning in the search field, built-in editor, terminal and branch filter.
