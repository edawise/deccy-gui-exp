# Agent Composer & Agent Drawer Tab

`deccy-gui` can hand a selection of nodes and a free-form note to an optional CLI agent configured in `.deccy/settings.json`. Configure the `agent` object as JSON in `.deccy/settings.json` (the settings dialog's `open settings.json` button opens it in the built-in editor). The Settings modal only shows a read-only preview of the configured `command` (wrapped/scrollable so long commands stay inside the dialog) and any parse/validation error; it does not edit the command. The agent is spawned directly (no shell), its output streams into the drawer's `Agent` tab, and the store reloads when it exits.

## Selecting Nodes for an Agent

The agent operates on the current selection. Use multi-selection in the graph:

- **Plain click**: replace the selection with one node.
- **Platform-click** (`⌘`-click on macOS, `Ctrl`-click on Linux/Windows): toggle a node in or out of the selection while keeping the primary/anchor semantics.
- **Shift-click**: extend the selection over the visible store-order range from the anchor to the clicked node.
- **Platform-drag**: drag a marquee from empty canvas or over a card to union every visible real node whose card intersects the box into the selection. A small platform-click on a card toggles it; a platform-click on empty canvas is a no-op.

Ghosts, unknown IDs and hidden connectors are not selectable. The agent composer and `deccy` actions are working-tree affordances: on a revision basis (a historical history focus or Compare showing a revision) `ask agent` is absent from the card context menu and starting an agent is refused with the read-only notice.

## Opening the Composer

On a working-tree basis, right-click a graph card and click the card context menu's first item, **`ask agent (N)…`**. `N` is `selection.len().max(1)` — the whole selection count whenever at least one node is selected, or `1` when nothing is selected — regardless of whether the right-clicked card is selected. Activating it opens the composer without changing the selection (an unselected right-clicked card is not added); right-clicking itself never changes the selection. The item stays clickable even when no valid agent is configured so the composer can explain what is missing. It is absent on a revision basis and returns when the working tree basis is restored.

The **ask agent** dialog shows:

- The selected real nodes in stable store order (short ID and title), each with a remove control. Removing a node toggles it out of the selection without closing the composer; reloading a store that removes nodes updates the list live.
- A multiline note field. The note is required (whitespace-only notes are rejected).
- A literal preview of the currently configured `command` argv, wrapped inside a bounded scroll area, with `{prompt}` left visible (the full rendered prompt is not substituted into the preview). The preview follows the current `.deccy/settings.json` `agent` config rather than reusing the last run's template kept for the Agent drawer header.
- Inline validation/config errors, including `.deccy/settings.json` guidance when `agent.command` is missing or malformed. The live blocker is always shown ahead of any stored submit error, and stored errors clear when the selection changes or settings configuration changes while the draft note is preserved.
- **`cancel`** and **`run agent`** buttons. `run agent` is disabled while any blocker applies; blocked submissions keep the composer open and preserve the note.

Closing the composer with `Esc`, the backdrop, or `cancel` only hides the dialog: it leaves the selection unchanged and retains the note draft and any stored/blocker error state.

## Running the Agent

On **`run agent`**:

1. The prompt is built from the working-tree model, the selected node IDs in store order, and the note. Claimed file contents are never embedded in the prompt; only paths and recorded state are included.
2. The configured `agent.command` is validated and invoked: a whole `{prompt}` argv element is replaced by the prompt, otherwise the prompt is delivered on stdin. The process runs in the store root with inherited environment and without a shell.
3. On spawn success the composer closes, the drawer opens on the `Agent` tab, the status bar shows `running agent`, and the run is marked running.
4. While running, a second agent start and UI-triggered `deccy` CLI actions are refused (only the CLI action rows are disabled; the card context menu's `ask agent (N)…` item stays clickable and the composer explains the running-agent blocker). The `Agent` tab shows the last run's command template, status label, a **`cancel`** button and the streaming normalized stdout/stderr log (stderr lines prefixed with `[stderr]`, with a truncation notice if the rolling line cap is exceeded).
5. **`cancel`** terminates the agent process tree. The status remains running until the exit event arrives; output already produced is preserved.
6. On exit (including non-zero exit, signal or cancellation) the log flushes any partial line, the final status is recorded (`exit 0`, `exit <code> (failed)`, `signal`, or `cancelled`), and the store reloads once so claimed-file drift and other changes become visible. A spawn failure reports the OS error inline and leaves the composer draft and drawer untouched.

The Agent tab keeps the last run's status, command template, and output until a later run replaces it; with no run it shows `no agent run yet`.

## Quitting with a Running Agent

`⌘q` / `Ctrl+Q` composes the editor and agent guards in this order:

1. If the editor is dirty and has not been warned, quit warns first with `unsaved — ⌘q again to quit (esc again to discard)` and arms the editor confirmation — even if an agent quit warning was already armed.
2. Otherwise, if an agent is running and its quit has not been armed, quit shows `agent running — ⌘q again to quit` in the status bar (visible even while the running agent otherwise labels the bar) and arms the agent confirmation.
3. Otherwise, if an agent is running and armed, quit cancels the running agent and exits.
4. Otherwise quit exits immediately.

So a dirty editor plus a running agent needs the editor warning and the agent confirmation resolved before quitting; once both are resolved, the confirmed quit cancels the agent and exits. A successful agent start resets the agent arming and clears any stale agent quit-warning notice, and an agent exit clears that warning notice (only that notice, leaving unrelated notices alone) and resets the arming.
