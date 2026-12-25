`@opentui/core@0.1.87` retains detached render trees in
`Renderable._shouldUpdateBefore` when an ancestor is hidden. `remove()` must
remove the child from this pending-layout set even when no subsequent visible
layout pass occurs. Destruction also clears pending and cached child lists.

The patch targets the published JavaScript bundle and is applied by pnpm from
the lockfile. `apps/cli/src/hidden-pane-retention.bun-test.ts` exercises real
hidden auxiliary panes, interaction strips, App consent cards and event-stream
reconnects. Keep these tests when upgrading OpenTUI; remove the patch once the
upstream package releases detached children itself.

Repeated empty text updates also allocate native rope nodes without resetting
the text buffer's arena. Split-pane footers repeatedly exercise this path. The
patch skips native replacement and clearing when both the existing buffer and
replacement are empty, for styled text, plain text and direct clears. It preserves
highlight clearing and JS bookkeeping, clears nonempty text and accepts the next
nonempty update. `apps/cli/src/native-text-retention.bun-test.ts` exercises real
TextRenderable updates and verifies bounded native allocation counts. Keep this
guard until upstream empty replacements reuse or reset their native arena.

MP-08 / MP-10: the stdin parser keeps an incomplete CSI report until its final
byte arrives, so an SGR mouse report or key sequence delayed by SSH or renderer
work is never flushed as Escape plus text. While a mouse button is held, a
pending Escape waits up to 500 ms for the rest of a report. A release the terminal
never delivered (a drag that left the window) therefore cannot hold Escape for
ever: after the hold the Escape is its own key and the stale button state is
cleared, so the next key is not an Alt chord and later Escapes are back on the
10 ms deadline. This applies to the renderer's parser and the CLI's own stdin
parser alike. A new ESC and the pending-byte bound still recover malformed input.
`apps/cli/src/tui-mouse-acquisition.bun-test.ts`
covers delayed reports through the real renderer and parser. Keep it on OpenTUI
upgrades.

Row 1520: `Renderable.destroy()` frees its Yoga WASM node, but `add()` and
`insertBefore()` only checked `child.isDestroyed` and not `this._isDestroyed`
or `this._ctx?.isDestroyed`. If a late render or teardown callback appends to a
destroyed container after Yoga's allocator reuses that WASM slot for a
`TextRenderable` (which has a measure function), Yoga aborts with
`Cannot add child: Nodes with measure functions cannot have children. Aborted()`.
The patch guards `add()` and `insertBefore()` on destroyed parents/renderers
and skips `yogaNode.removeChild()` once `yogaNode.free()` has run.
`apps/cli/src/cli-close-destroyed-renderable.bun-test.ts` covers this with the
real renderer and Yoga runtime. Keep it on OpenTUI upgrades.
