// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Styles for lazy notification-source, agent-trigger, visitor-permission and colour-picker popovers; installed in shell-sheets.ts when any of them loads.
export const notificationMenuStyles = `
.terminal-os .notification-source-menu { position: fixed; inset: auto; width: calc(var(--px) * 288); max-width: calc(100vw - var(--density-gap) * 2); padding: var(--density-pad-block); overflow-y: auto; }
.terminal-os .agent-trigger-menu { position: fixed; inset: auto; width: calc(var(--px) * 288); max-width: calc(100vw - var(--density-gap) * 2); margin-left: var(--density-gap); padding: var(--density-gap) calc(var(--density-gap) + var(--density-pad-block)); overflow-y: auto; }
.terminal-os .agent-trigger-menu > .workflow-settings-section { margin-top: 0; padding-top: 0; }
.terminal-os .agent-trigger-menu .workflow-endpoint-field { display: grid; gap: var(--density-pad-block); margin: var(--density-gap) 0; }
.terminal-os .agent-trigger-menu .workflow-endpoint-field > span { color: var(--muted); }
.terminal-os .agent-trigger-menu .workflow-node-schema-picker, .terminal-os .agent-trigger-menu .workflow-node-schema-picker > summary { width: 100%; justify-content: space-between; list-style: none; }
.terminal-os .agent-trigger-menu .workflow-node-schema-picker > summary::-webkit-details-marker { display: none; }
.terminal-os .agent-trigger-menu textarea { resize: none; padding: var(--density-gap) var(--density-pad-inline); background: var(--panel); border-color: color-mix(in srgb, var(--line) 86%, var(--ink)); border-radius: var(--density-radius); line-height: 1.45; }
.terminal-os .agent-trigger-menu .workflow-node-field-actions > button:last-child:not(:disabled) { border-color: transparent; background: var(--action-fill); color: var(--action-label); font-weight: 500; }
.terminal-os .agent-trigger-menu .agent-trigger-error { margin: var(--density-gap) 0 0; color: var(--danger); }
.terminal-os .visitor-permissions { margin: 0 calc(-1 * var(--density-pad-inline)); }
.terminal-os .visitor-permissions > p { padding: 0 var(--density-pad-inline) var(--density-pad-block); }
.terminal-os .visitor-permissions > [data-public-address] { display: flex; align-items: center; gap: var(--density-gap); }
.terminal-os .visitor-address { flex: 1 1 auto; min-width: 0; color: var(--ink); overflow-wrap: anywhere; user-select: text; }
.terminal-os .visitor-permissions > [aria-checked="true"] > small { color: var(--ink); font-weight: 600; }
.terminal-os .notification-source-search { box-sizing: border-box; width: 100%; min-height: var(--density-row-compact); padding: var(--density-pad-block) var(--density-pad-inline); border: var(--rule); border-color: color-mix(in srgb, var(--line) 86%, var(--ink)); border-radius: var(--density-radius); background: var(--paper); color: var(--ink); font: inherit; }
.terminal-os .notification-source-search::-webkit-search-cancel-button { appearance: none; }
.terminal-os .notification-source-row { width: 100%; min-height: var(--density-row); gap: var(--density-gap); text-align: left; }
.terminal-os .notification-source-row:disabled { opacity: 1; color: var(--ink); }
.terminal-os .notification-source-row > span:first-child { min-width: 0; flex: 1 1 auto; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.terminal-os .notification-source-location { min-width: 0; overflow: hidden; text-overflow: ellipsis; color: var(--muted); white-space: nowrap; }
@media (max-width: 700px) {
  .terminal-os .notification-source-menu .notification-source-search { min-height: var(--touch-target); }
  .terminal-os .agent-trigger-menu :is(input:not([type=checkbox]), select, summary, button),
  .terminal-os .agent-trigger-menu .ui-input.ui-input.ui-input { height: auto; min-height: var(--touch-target); }
}
`
