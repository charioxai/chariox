// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { inventoryTableStyles } from "../table-styles.js"
import { machinesDialogStyles } from "./machines-dialog-styles.js"

// Vault table visuals; Machines only arranges its tree and menus.
export const machinesStyles = inventoryTableStyles + machinesDialogStyles + `
.terminal-os .machines-tabs { display:flex; flex:0 0 auto; align-items:center; padding-bottom:0; border-bottom:var(--rule); }
.terminal-os .machines-tablist { display:flex; flex:0 0 auto; align-items:center; min-height:calc(var(--density-row-compact) + var(--density-pad-block) / 2); gap:var(--density-pad-block); }
.terminal-os .machines-view:not(.center-view) [data-inventory-table] tbody td:not(:nth-child(2)):not(:last-child) { color:var(--muted); font-variant-numeric:tabular-nums; }
.terminal-os .machines-view .window-action .icon { width:var(--nav-compact-icon-size); height:var(--nav-compact-icon-size); }
.terminal-os .machines-identity { display:flex; align-items:flex-start; gap:var(--density-pad-block); font-weight:400; }
.terminal-os .machines-identity > div { min-width:0; }
.terminal-os .machines-disclosure { flex:0 0 calc(var(--px) * 23); }
.terminal-os .machines-disclosure + div { padding-top:var(--size-3); }
.terminal-os .machines-identity small { display:block; color:var(--muted); line-height:1.3; }
.terminal-os .machines-disclosure[aria-expanded="true"] .icon { transform:rotate(90deg); }
.terminal-os .machines-leaf { width:calc(var(--px) * 27); flex:0 0 calc(var(--px) * 27); }
.terminal-os .machines-state { display:flex; align-items:center; flex-wrap:wrap; gap:var(--density-gap); }
/* Red only here, where a lost or outdated kernel can be removed or updated; every picker, menu and footer draws it settled grey. */
.terminal-os .machines-view .kernel-status-dot.unreachable { background:var(--danger); }
.terminal-os .machines-menu { position:fixed; right:auto; width:calc(var(--px) * 210); }
.terminal-os .machines-placement { width:min(calc(var(--px) * 320),calc(100vw - var(--size-16))); }
.terminal-os .machines-menu .agent-option-choice { color:var(--ink); flex-wrap:wrap; gap:var(--density-pad-block) var(--density-gap); }
.terminal-os .machines-menu small { display:block; width:100%; color:var(--muted); }
.terminal-os .machines-menu button:disabled { opacity:.45; cursor:var(--cursor-default); }
.terminal-os .machines-menu hr { margin:var(--density-pad-block) 0; border:0; border-top:var(--rule); }
.terminal-os .health-confirmation { width:min(calc(var(--px) * 416), calc(100vw - var(--size-32))); max-width:min(calc(var(--px) * 416), calc(100vw - var(--size-32))); background:var(--paper); color:var(--ink); border:var(--rule); border-radius:calc(var(--density-radius) + var(--density-pad-block)); padding:calc(var(--density-gap) * 2.5); }
.terminal-os .health-confirmation p { margin:0 0 calc(var(--density-gap) * 2); color:var(--ink); font-weight:500; line-height:1.5; }
.terminal-os .health-confirmation > div { display:flex; justify-content:flex-end; align-items:center; gap:var(--density-gap); }
.terminal-os .health-confirmation button { height:var(--density-row); min-height:var(--density-row); padding:0 calc(var(--density-pad-inline) + var(--density-pad-block)); border-radius:var(--density-radius); font-weight:500; }
.terminal-os .health-confirmation .button-inverted { background:var(--danger); border:var(--rule); border-color:var(--danger); color:var(--paper); }
.terminal-os .health-confirmation .button-inverted:hover:not(:disabled) { opacity:.9; }
.terminal-os .health-confirmation .button-inverted:focus-visible { outline-color:var(--danger); }
.terminal-os .health-confirmation .workflow-settings-button { border:var(--rule); border-color:color-mix(in srgb, var(--line) 86%, var(--ink)); background:var(--panel); color:var(--ink); }
.terminal-os .machines-action { margin-left:auto; margin-bottom:calc(var(--density-pad-block) / 2); width:var(--density-row-compact); height:var(--density-row-compact); border:var(--rule); border-radius:var(--density-radius); background:var(--panel); color:var(--ink); }
.terminal-os .machines-action[aria-disabled="true"], .terminal-os .machines-action[aria-disabled="true"]:hover { background:color-mix(in srgb, var(--ink) 4%, transparent); border-color:color-mix(in srgb, var(--line) 86%, var(--ink)); color:color-mix(in srgb, var(--muted) 74%, var(--panel)); opacity:1; cursor:var(--cursor-default); }
.terminal-os .machines-menu-slot { display:block; width:calc(var(--px) * 23); height:calc(var(--px) * 23); }
.terminal-os .machines-status { display:flex; align-items:center; gap:var(--density-gap); }
.terminal-os .machines-renewing { margin:0 0 0 auto; color:var(--muted); }
/* Below the list, so the list keeps its place when this comes and goes. */
.terminal-os .machines-no-remote { flex:0 0 auto; margin:0; padding:var(--density-gap) calc(var(--density-gap) * 1.5); color:var(--ink); line-height:1.5; }
.terminal-os .machines-status .kernel-status-dot { margin-right:0; }
.terminal-os .machines-status .kernel-status-dot.connecting { color:var(--ink); }
.terminal-os .machines-step { color:var(--muted); min-width:0; }
.terminal-os .machines-status > span:not(.machines-step) { flex:none; white-space:nowrap; }
.terminal-os .machines-status-failed { color:var(--danger); }
.terminal-os .pane-machine-creation { display:grid; gap:var(--density-gap); padding:var(--density-pad-block) var(--density-pad-block); max-width:calc(var(--px) * 520); }
.terminal-os .pane-machine-creation-actions { display:flex; justify-content:flex-start; gap:var(--density-gap); }
.terminal-os .machines-phone-row { width:100%; display:flex; align-items:center; justify-content:space-between; gap:var(--density-gap); text-align:left; }
.terminal-os .machines-phone-main { flex:1 1 auto; min-width:0; display:flex; flex-direction:column; gap:calc(var(--density-pad-block) / 2); }
.terminal-os .machines-phone-head { display:flex; align-items:center; flex-wrap:wrap; gap:var(--density-pad-block) var(--density-gap); min-width:0; }
.terminal-os .machines-phone-name { font-weight:500; color:var(--ink); min-width:0; overflow-wrap:anywhere; }
.terminal-os .machines-phone-state { color:var(--muted); }
.terminal-os .machines-phone-detail, .terminal-os .machines-phone-notes small { display:block; color:var(--muted); line-height:1.3; }
.terminal-os .machines-phone-row > .icon { flex:0 0 auto; width:var(--nav-compact-icon-size); height:var(--nav-compact-icon-size); color:var(--muted); }
`
