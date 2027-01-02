// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Styles for lazy notification-source, agent-trigger, visitor-permission and colour-picker popovers; installed in shell-sheets.ts when any of them loads.
export const notificationMenuStyles = `
.terminal-os .notification-source-menu { position: fixed; inset: auto; display: flex; flex-direction: column; width: calc(var(--px) * 388); max-width: calc(100vw - var(--density-gap) * 2); max-height: min(calc(var(--px) * 464), calc(100dvh - var(--density-gap) * 2)) !important; padding: var(--density-pad-block); overflow: hidden; }
.terminal-os .notification-source-menu:focus { outline: none; }
.terminal-os .notification-source-search-wrap { flex: 0 0 auto; padding-bottom: var(--density-gap); }
.terminal-os .notification-source-scroll { flex: 1 1 auto; min-height: 0; overflow-y: auto; overscroll-behavior: contain; }
.terminal-os .notification-source-detail { display: flex; flex-direction: column; flex: 1 1 auto; min-height: 0; }
.terminal-os .notification-source-menu .notification-menu-label { margin-top: calc(var(--density-pad-block) + var(--px) * 8); padding: calc(var(--density-pad-block) * 1.5) var(--density-pad-inline) var(--density-pad-block); border-top: var(--rule); color: var(--muted); }
.terminal-os .notification-source-menu .notification-source-group:first-child > .notification-menu-label { margin-top: 0; }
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
.terminal-os .visitor-permissions > [aria-checked="true"] > small { color: var(--ink); font-weight: 600; }
.terminal-os .notification-source-search { box-sizing: border-box; width: 100%; min-height: var(--density-row-compact); padding: var(--density-pad-block) var(--density-pad-inline); border: var(--rule); border-color: color-mix(in srgb, var(--line) 86%, var(--ink)); border-radius: var(--density-radius); background: var(--paper); color: var(--ink); font: inherit; }
.terminal-os .notification-source-search::-webkit-search-cancel-button { appearance: none; }
.terminal-os .notification-source-row { width: 100%; gap: var(--density-gap); text-align: left; }
.terminal-os .notification-source-row-stacked { min-height: calc(var(--px) * 44); height: auto; padding-block: calc(var(--px) * 4); align-items: center; }
.terminal-os .notification-source-machine-row, .terminal-os .notification-source-row-compact, .terminal-os .notification-source-back { min-height: calc(var(--px) * 30); height: auto; align-items: center; }
.terminal-os .notification-source-back { width: 100%; gap: var(--density-gap); color: var(--ink); margin-bottom: var(--density-pad-block); }
.terminal-os .notification-source-back > .icon { width: calc(var(--px) * 16); height: calc(var(--px) * 16); flex: 0 0 auto; }
.terminal-os .notification-source-machine-head { display: flex; align-items: center; gap: var(--density-gap); min-height: calc(var(--px) * 35); padding: 0 var(--density-pad-inline); font-weight: 600; color: var(--ink); }
.terminal-os .notification-source-machine-head > .icon { width: calc(var(--px) * 17); height: calc(var(--px) * 17); flex: 0 0 auto; }
.terminal-os .notification-source-leading { display: inline-flex; align-items: center; justify-content: center; width: calc(var(--px) * 18); height: calc(var(--px) * 18); flex: 0 0 auto; }
.terminal-os .notification-source-icon { width: calc(var(--px) * 17); height: calc(var(--px) * 17); flex: 0 0 auto; }
.terminal-os .notification-source-app-icon { width: calc(var(--px) * 17); height: calc(var(--px) * 17); border-radius: calc(var(--px) * 4); object-fit: contain; display: block; flex: 0 0 auto; }
.terminal-os .notification-source-copy { display: flex; flex-direction: column; flex: 1 1 auto; min-width: 0; gap: calc(var(--px) * 1); }
.terminal-os .notification-source-title { min-width: 0; flex: 1 1 auto; white-space: normal; overflow-wrap: anywhere; line-height: 1.25; }
.terminal-os .notification-source-sub { min-width: 0; color: var(--muted); white-space: normal; overflow-wrap: anywhere; line-height: 1.25; }
.terminal-os .notification-source-chevron { width: calc(var(--px) * 14); height: calc(var(--px) * 14); flex: 0 0 auto; color: var(--muted); }
.terminal-os .notification-source-offline { flex: 0 0 auto; color: var(--muted); font-size: 0.92em; }
.terminal-os .notification-source-menu .notification-source-row:disabled { opacity: 1; color: var(--muted); cursor: var(--cursor-default); }
.terminal-os .notification-source-menu .notification-source-row:disabled > .notification-source-icon, .terminal-os .notification-source-menu .notification-source-row:disabled .notification-source-leading { color: var(--muted); opacity: 1; }
.terminal-os .notification-source-location { min-width: 0; overflow: hidden; text-overflow: ellipsis; color: var(--muted); white-space: nowrap; }
@media (max-width: 700px) {
  .terminal-os .shell .prompt-plus-menu[data-phone-sheet][data-submenu-open="true"] { visibility: hidden !important; pointer-events: none !important; }
  .terminal-os .shell .provider-menu.notification-source-menu[data-phone-sheet] { display: flex; flex-direction: column; overflow: hidden; max-height: min(calc(var(--phone-sheet-height, calc(100dvh - var(--phone-status-height, 0px))) * 0.75), var(--phone-sheet-height, calc(100dvh - var(--phone-status-height, 0px)))) !important; }
  .terminal-os .shell .provider-menu.notification-source-menu[data-phone-sheet][data-machine-detail="true"] { height: fit-content; }
  .terminal-os .notification-source-menu .notification-source-search { min-height: var(--touch-target); }
  .terminal-os .shell .provider-menu.notification-source-menu[data-phone-sheet] button.notification-source-row-stacked { min-height: calc(var(--px) * 56); padding-block: calc(var(--px) * 6); }
  .terminal-os .shell .provider-menu.notification-source-menu[data-phone-sheet] button.notification-source-machine-row, .terminal-os .shell .provider-menu.notification-source-menu[data-phone-sheet] button.notification-source-row-compact { min-height: var(--touch-target); }
  .terminal-os .notification-source-machine-head { min-height: calc(var(--px) * 38); }
  .terminal-os .agent-trigger-menu :is(input:not([type=checkbox]), select, summary, button),
  .terminal-os .agent-trigger-menu .ui-input.ui-input.ui-input { height: auto; min-height: var(--touch-target); }
}
`
