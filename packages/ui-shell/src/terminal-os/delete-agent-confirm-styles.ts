// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The Delete agent confirmation's layout, loaded lazily into document.head when the confirmation mounts (delete-agent-confirm.tsx),
// never on the first load. Its layer stacks above the carried panels (.carry-layer, 500) so a carried agent never covers the question.
export const deleteAgentConfirmStyles = `
.terminal-os .delete-agent-popup-layer { z-index: var(--z-sheet); inset: 0; }
@media (max-width: 700px) { .terminal-os .shell > .shell-overlay.delete-agent-popup-layer:not([inert]):not([data-under-sheet]) { z-index: var(--z-menu); } }
.terminal-os .delete-agent-popup { width: min(calc(var(--density-gap) * 52.5), calc(100vw - var(--density-gap) * 4)); }
.terminal-os .delete-agent-popup .app-popup-body { padding: calc(var(--density-gap) * 2); }
.terminal-os .delete-agent-popup p { margin: 0 0 calc(var(--density-gap) * 1.25); }
.terminal-os .delete-agent-list { display: grid; gap: calc(var(--density-gap) * .75); margin: 0 0 calc(var(--density-gap) * 1.75); padding: 0; list-style: none; max-height: calc(var(--density-gap) * 30); overflow: auto; }
.terminal-os .delete-agent-list li { display: grid; gap: calc(var(--density-pad-block) / 2); padding: calc(var(--density-gap) * .75) var(--density-pad-inline); border: var(--rule); border-radius: var(--density-radius); background: var(--panel); }
.terminal-os .delete-agent-list small { color: var(--muted); overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
`

const mountedDocs = new WeakSet<Document>()

export function ensureDeleteAgentConfirmStyles(doc: Document | null | undefined): void {
  if (!doc || mountedDocs.has(doc)) return
  mountedDocs.add(doc)
  const existing = doc.head.querySelector("style[data-delete-agent-confirm-styles]")
  if (existing) return
  const style = doc.createElement("style")
  style.setAttribute("data-delete-agent-confirm-styles", "")
  style.textContent = deleteAgentConfirmStyles
  doc.head.append(style)
}
