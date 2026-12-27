// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
export const notificationStyles = `
.terminal-os .notification-source-menu { position: fixed; inset: auto; width: calc(var(--px) * 288); max-width: calc(100vw - var(--density-gap) * 2); padding: var(--density-pad-block); overflow-y: auto; }
.terminal-os .agent-trigger-menu { position: fixed; inset: auto; width: calc(var(--px) * 288); max-width: calc(100vw - var(--density-gap) * 2); margin-left: var(--density-gap); padding: var(--density-gap) calc(var(--density-gap) + var(--density-pad-block)); overflow-y: auto; }
.terminal-os .agent-trigger-menu > .workflow-settings-section { margin-top: 0; padding-top: 0; }
.terminal-os .agent-trigger-menu .workflow-endpoint-field { display: grid; gap: var(--density-pad-block); margin: var(--density-gap) 0; }
.terminal-os .agent-trigger-menu .workflow-endpoint-field > span { color: var(--muted); }
.terminal-os .agent-trigger-menu .workflow-node-schema-picker, .terminal-os .agent-trigger-menu .workflow-node-schema-picker > summary { width: 100%; justify-content: space-between; list-style: none; }
.terminal-os .agent-trigger-menu .workflow-node-schema-picker > summary::-webkit-details-marker { display: none; }
.terminal-os .agent-trigger-menu textarea { resize: none; padding: var(--density-gap) var(--density-pad-inline); background: var(--panel); border-color: color-mix(in srgb, var(--line) 86%, var(--ink)); border-radius: var(--density-radius); line-height: 1.45; }
.terminal-os .agent-trigger-menu .workflow-node-field-actions > button:last-child:not(:disabled) { border-color: transparent; background: var(--action-fill); color: var(--action-label); font-weight: 500; }
.terminal-os .visitor-permissions { margin: 0 calc(-1 * var(--density-pad-inline)); }
.terminal-os .visitor-permissions > p { padding: 0 var(--density-pad-inline) var(--density-pad-block); }
.terminal-os .visitor-permissions > [aria-checked="true"] > small { color: var(--ink); font-weight: 600; }
.terminal-os .notification-source-search { box-sizing: border-box; width: 100%; min-height: var(--density-row-compact); padding: var(--density-pad-block) var(--density-pad-inline); border: var(--rule); border-color: color-mix(in srgb, var(--line) 86%, var(--ink)); border-radius: var(--density-radius); background: var(--paper); color: var(--ink); font: inherit; }
.terminal-os .notification-source-search::-webkit-search-cancel-button { appearance: none; }
.terminal-os .notification-menu-label { min-height: var(--density-row-compact); display: flex; align-items: center; margin-top: var(--density-pad-block); padding: calc(var(--density-pad-block) * 1.5) var(--density-pad-inline) var(--density-pad-block); border-top: var(--rule); color: var(--muted); text-transform: none; }
.terminal-os .notification-source-row { width: 100%; min-height: var(--density-row); gap: var(--density-gap); text-align: left; }
.terminal-os .notification-source-row:disabled { opacity: 1; color: var(--ink); }
.terminal-os .notification-source-row > span:first-child { min-width: 0; flex: 1 1 auto; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.terminal-os .notification-source-location { min-width: 0; overflow: hidden; text-overflow: ellipsis; color: var(--muted); white-space: nowrap; }
.terminal-os .notification-list { display: grid; gap: 0; }
.terminal-os .notification-list-row { display: flex; align-items: center; gap: var(--density-gap); min-width: 0; min-height: var(--density-row-compact); padding: 0 var(--density-pad-block) 0 var(--density-pad-inline); }
.terminal-os .notification-list-name { flex: 1 1 auto; min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.terminal-os .notification-list-row .nav-row-trailing-action { position: static; opacity: 1; pointer-events: auto; transform: none; width: var(--density-row-compact); height: var(--density-row-compact); padding: var(--density-pad-block); }
.terminal-os .notification-list-row .icon { width: var(--nav-compact-icon-size); height: var(--nav-compact-icon-size); }
.terminal-os .notification-exit-switch { display: flex; align-items: center; gap: var(--density-gap); min-height: var(--density-row); padding: 0 var(--density-pad-block) 0 var(--density-pad-inline); }
.terminal-os .notification-exit-switch label { display: flex; align-items: center; flex: 1; gap: var(--density-gap); }
.terminal-os .notification-exit-switch .workflow-settings-button { padding: var(--density-pad-block); min-width: var(--density-row-compact); min-height: var(--density-row-compact); }
.terminal-os .notification-exit-switch .icon { width: var(--nav-compact-icon-size); height: var(--nav-compact-icon-size); }
.terminal-os .workflow-settings-section > header, .terminal-os .workflow-inspector-head-label { text-transform: none; }
@media (max-width: 700px) {
  .terminal-os .notification-source-search { min-height: var(--touch-target); }
  .terminal-os .notification-source-row { min-height: var(--touch-target); height: auto; }
  .terminal-os .notification-list-row .nav-row-trailing-action,
  .terminal-os .notification-exit-switch :is(.workflow-settings-button, button.button-ghost.button-compact.button-compact) {
    width: var(--touch-target);
    height: var(--touch-target);
    min-width: var(--touch-target);
    min-height: var(--touch-target);
  }
  .terminal-os .notification-exit-switch,
  .terminal-os .notification-exit-switch label { min-height: var(--touch-target); }
}
`
