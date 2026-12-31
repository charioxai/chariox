// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Lazy styles for the single Assistants window (loaded only when the Assistants window opens).
// Token-only: zero raw pixel/color values; reuses Room's .room-shell, .inner-panel, .agent-pane, and .room-window-footer.
export const assistantsStyles = `
.terminal-os .assistants-window.assistants-panel-hidden { grid-template-columns: minmax(0, 1fr); }
.terminal-os .assistants-window.assistants-panel-hidden > .assistants-workspace { grid-column: 1 / -1; }
.terminal-os .assistants-window .assistants-panel { display: flex; min-height: 0; flex-direction: column; }
.terminal-os .assistants-panel-head { justify-content: flex-end; gap: var(--density-pad-block); }
.terminal-os .assistants-panel-head > button.assistants-machine-chip { display: inline-flex; width: auto; height: var(--density-row-compact); max-width: calc(100% - var(--density-row-compact) * 2 - var(--density-gap)); margin-right: auto; padding: 0 var(--density-pad-inline); white-space: nowrap; }
.terminal-os .assistants-panel-list { display: flex; min-height: 0; flex: 1 1 auto; flex-direction: column; gap: calc(var(--density-pad-block) / 2); overflow: auto; padding: var(--density-pad-block) calc(var(--density-pad-block) * 1.5); }
.terminal-os .assistant-window-row { display: grid; width: 100%; min-width: 0; grid-template-columns: minmax(0, 1fr); align-items: center; gap: var(--density-gap); padding: calc(var(--density-pad-block) * 0.75) var(--density-pad-inline); border: var(--rule); border-color: transparent; border-radius: var(--density-radius); background: transparent; color: var(--ink); font: inherit; text-align: left; }
.terminal-os .assistant-window-row:hover { background: var(--surface-hover); }
.terminal-os .assistant-window-row.selected { border-color: var(--line); background: var(--surface-selected); }
.terminal-os .assistant-window-row-body { display: grid; min-width: 0; gap: calc(var(--density-pad-block) * 0.5); }
.terminal-os .assistant-window-row-top { display: flex; min-width: 0; align-items: center; gap: var(--density-pad-block); }
.terminal-os .assistant-window-row-name { flex: 0 1 auto; min-width: 0; overflow: hidden; font-weight: 500; text-overflow: ellipsis; white-space: nowrap; }
.terminal-os .assistant-window-row.selected .assistant-window-row-name { font-weight: 600; }
.terminal-os .assistant-window-row-state { display: inline-flex; flex: none; align-items: center; gap: var(--density-pad-block); margin-left: auto; color: var(--muted); font-variant-numeric: tabular-nums; }
.terminal-os .assistant-window-row-default { flex: 0 0 auto; padding: 0 var(--density-pad-block); border: var(--rule); border-radius: var(--density-radius); color: var(--muted); font-weight: 500; }
.terminal-os .assistant-window-row-bottom { display: flex; min-width: 0; align-items: center; justify-content: space-between; gap: var(--density-gap); }
.terminal-os .assistant-window-row-machine { display: inline-flex; min-width: 0; align-items: center; gap: var(--density-pad-block); color: var(--muted); }
.terminal-os .assistant-window-row-machine .kernel-status-dot { width: calc(var(--density-pad-block) * 1.75); height: calc(var(--density-pad-block) * 1.75); flex: none; }
.terminal-os .assistant-window-row-machine-name { min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.terminal-os .assistants-panel-empty { margin: 0; padding: var(--density-pad-block); color: var(--muted); }
.terminal-os .assistants-workspace { display: flex; min-width: 0; min-height: 0; flex-direction: column; overflow: hidden; }
.terminal-os .assistants-thread-host { display: flex; min-width: 0; min-height: 0; flex: 1 1 auto; flex-direction: column; overflow: hidden; padding: var(--density-gap); }
.terminal-os .assistants-thread-host > .agent-pane,
.terminal-os .assistants-thread-host > .agent-pane.pane-active { flex: 1 1 auto; min-width: 0; min-height: 0; margin: 0; border: var(--rule); border-color: var(--line); border-radius: var(--agent-pane-radius); box-shadow: none !important; transform: none; }
.terminal-os .assistants-empty-canvas { display: grid; flex: 1 1 auto; align-content: center; justify-items: center; gap: var(--density-gap); padding: var(--density-pad-inline); color: var(--muted); text-align: center; }
.terminal-os .assistants-empty-canvas h2 { margin: 0; color: var(--ink); font-weight: 600; }
.terminal-os .assistants-empty-canvas p { max-width: calc(var(--density-row) * 12); margin: 0; }
.terminal-os .assistants-footer-identity { display: grid; flex: 1 1 0; min-width: 0; grid-template-columns: minmax(0, max-content) minmax(0, 1fr); align-items: center; gap: var(--density-gap); overflow: hidden; }
.terminal-os .assistants-footer-identity > .room-footer-field { min-width: 0; max-width: 100%; }
.terminal-os .assistants-footer-identity > [data-assistant-footer-machine] { container: assistant-footer-machine / inline-size; width: 100%; }
@container assistant-footer-machine (max-width: 2.5em) { .terminal-os .assistants-footer-identity > [data-assistant-footer-machine] > * { display: none; } }
.terminal-os .assistants-footer-meta { display: inline-flex; flex: 0 0 auto; min-width: 0; align-items: center; gap: var(--density-gap); margin-left: auto; color: var(--muted); white-space: nowrap; }
.terminal-os .assistants-footer-default-badge { padding: 0 var(--density-pad-block); border: var(--rule); border-radius: var(--density-radius); color: var(--ink); font-weight: 500; }
.terminal-os .assistants-footer-icon-button { display: inline-flex; align-items: center; justify-content: center; width: var(--density-row-compact); height: var(--density-row-compact); padding: 0; border: 0; border-radius: var(--density-radius); background: transparent; color: var(--muted); cursor: var(--cursor-pointer); }
.terminal-os .assistants-footer-icon-button:hover { background: var(--surface-hover); color: var(--ink); }
.terminal-os .assistants-rename-form { display: inline-flex; min-width: 0; }
.terminal-os .assistants-rename-input { width: calc(var(--density-row) * 5); max-width: 100%; min-width: 0; padding: 0 var(--density-pad-block); border: var(--rule); border-color: var(--accent); border-radius: var(--density-radius); background: var(--panel); color: var(--ink); font: inherit; }
@media (max-width: 700px) {
  .terminal-os .shell > .phone-bar-host ~ .desktop .assistants-window [data-action="toggle-assistants-panel"] { display: none; }
  .terminal-os .shell .window-frame .assistants-window { padding-bottom: var(--phone-prompt-reserve, 4rem); grid-template-columns: minmax(0, 1fr); }
  .terminal-os .assistants-window > .assistants-panel { grid-column: 1 / -1; grid-row: 1; width: 100%; border-right: 0; }
  .terminal-os .assistants-window > .assistants-workspace { grid-column: 1 / -1; grid-row: 1; }
  .terminal-os .assistants-panel-head { min-height: var(--touch-target); padding: var(--density-pad-block) var(--density-gap); }
  .terminal-os .assistants-panel-head > button.assistants-machine-chip { height: auto; min-height: var(--touch-target); max-width: calc(100% - var(--touch-target) * 2 - var(--density-gap) * 2); }
  .terminal-os .assistants-panel-head .inner-panel-head-actions button { min-width: var(--touch-target); min-height: var(--touch-target); }
  .terminal-os .assistant-window-row { min-height: var(--touch-target); padding: var(--density-pad-block) var(--density-pad-inline); }
  .terminal-os .assistants-thread-host { padding: 0; }
  .terminal-os .assistants-thread-host > .agent-pane,
  .terminal-os .assistants-thread-host > .agent-pane.pane-active { border: 0; border-radius: 0; }
  .terminal-os .assistants-window > [data-assistants-footer] { flex-wrap: wrap; align-items: center; padding-block: var(--density-pad-block); gap: var(--density-pad-block) var(--density-gap); }
  .terminal-os .assistants-window > [data-assistants-footer] > .room-footer-context { flex: 1 1 auto; min-width: 0; }
  .terminal-os .assistants-window > [data-assistants-footer] > .assistants-footer-meta { flex: 0 1 auto; flex-wrap: wrap; margin-left: auto; gap: var(--density-pad-block); }
  .terminal-os .assistants-window > [data-assistants-footer] :is(button, .assistants-footer-icon-button, .button-compact.button-compact) { min-width: var(--touch-target); min-height: var(--touch-target); height: auto; }
  .terminal-os .assistants-window > [data-assistants-footer] .assistants-footer-icon-button { width: var(--touch-target); }
  .terminal-os .assistants-window .assistants-empty-canvas button { min-height: var(--touch-target); }
}
`

export function ensureAssistantsStyles(doc: Document | null | undefined = typeof document !== "undefined" ? document : null): void {
  if (!doc || doc.getElementById("chariox-assistants-styles")) return
  const style = doc.createElement("style")
  style.id = "chariox-assistants-styles"
  style.textContent = assistantsStyles
  doc.head.append(style)
}
