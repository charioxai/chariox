// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Shared Room and window rules from os-prototype-spec a697679c7 styles.css.
// A workflow window waiting for its Room fills the window with its Room chip; workbench styles load lazily.
export const workflowStyles = `
.terminal-os .new-workflow-surface { position: absolute; inset: 0; display: grid; align-content: center; justify-items: center; gap: var(--density-gap); padding: var(--density-pad-inline); background: var(--panel); text-align: center; }
.terminal-os .new-workflow-empty { margin: 0; color: var(--muted); }
.terminal-os [data-new-workflow-room] { height: var(--density-row); padding: 0 var(--density-pad-inline); border: var(--rule); border-color: color-mix(in srgb, var(--line) 84%, var(--ink)); border-radius: var(--density-radius); background: var(--panel); color: var(--ink); font-weight: 500; }
@media (max-width: 700px) { .terminal-os [data-new-workflow-room] { height: auto; min-height: var(--touch-target); } }
.terminal-os [data-new-workflow-room]:hover:not(:disabled) { background: var(--surface-hover); }
.terminal-os [data-new-workflow-room]::after { content: "▾"; margin-left: var(--density-pad-block); color: var(--muted); }
.terminal-os .workspace-workflow.room-view-surface { display: grid; grid-template-rows: minmax(0, 1fr); background: var(--desktop); }
.terminal-os .workspace-workflow.room-view-surface.secondary-view { grid-template-rows: auto minmax(0, 1fr); }
.terminal-os :is(.workflow-command-bar, .workflow-canvas-controls, .workflow-inspector, .workflow-surface-page, .workflow-console) button:where(:not(.button-inverted, .button-secondary, .button-danger, .button-ghost, .workflow-settings-button, .workflow-responsible-row)) { border: 0; background: transparent; color: inherit; font: inherit; font-weight: 400; }
.terminal-os .workflow-inspector { animation: none; opacity: 1; transform: none; position: absolute; z-index: var(--z-sidebar); top: 0; right: 0; bottom: 0; display: grid; width: min(calc(var(--px) * 248), 42vw); min-width: calc(var(--px) * 190); min-height: 0; grid-template-columns: minmax(0, 1fr); grid-template-rows: auto minmax(0, 1fr); border-left: var(--rule); background: var(--paper); box-shadow: var(--window-shadow) !important; }
.terminal-os .workflow-inspector-head { display: flex; min-height: calc(var(--density-row) + var(--density-gap)); align-items: center; justify-content: space-between; gap: var(--density-gap); padding: var(--density-pad-block) calc(var(--density-gap) * 1.5); border-bottom: var(--rule); }
.terminal-os .workflow-inspector-head > span { display: flex; min-width: 0; flex-direction: column; }
.terminal-os .workflow-inspector-head small, .terminal-os .workflow-inspector-head strong { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.terminal-os .workflow-inspector-head strong { color: var(--ink); font-weight: 600; }
.terminal-os .workflow-inspector-head small { color: var(--muted); text-transform: none; }
.terminal-os .workflow-inspector-head button { display: grid; place-items: center; width: var(--density-row-compact); height: var(--density-row-compact); padding: 0; border-radius: var(--density-radius); color: var(--muted); cursor: var(--cursor-pointer); }
.terminal-os .workflow-inspector-head button:hover { background: var(--surface-hover); color: var(--ink); }
.terminal-os .workflow-inspector-body { min-height: 0; padding: calc(var(--density-gap) * 1.5); overflow: auto; }
.terminal-os .workflow-inspector.workflow-settings-inspector { width: min(var(--workflow-settings-width), 45%); min-width: 0; container: workflow-settings / inline-size; }
.terminal-os .shell > .link-developer-tool { position: fixed; z-index: var(--z-panel); top: var(--system-row-h); right: 0; bottom: 0; width: min(var(--workflow-settings-width), 100vw); }
@media (max-width: 700px) { .terminal-os .shell > .link-developer-tool { inset: calc(var(--system-row-h) + env(safe-area-inset-top)) 0 0; z-index: var(--z-modal); width: auto; border-left: 0; } }
.terminal-os .workflow-inspector-head button .icon { width: var(--nav-compact-icon-size); height: var(--nav-compact-icon-size); }
.terminal-os .workflow-settings-stats { display: grid; grid-template-columns: repeat(3, minmax(0, 1fr)); gap: var(--density-gap); margin: var(--density-gap) 0 var(--density-pad-block); }
.terminal-os .workflow-settings-stats > div { display: flex; align-items: center; gap: var(--density-pad-block); }
.terminal-os .workflow-settings-stats dt, .terminal-os .workflow-settings-section > header, .terminal-os .workflow-publication small { color: var(--muted); }
.terminal-os .workflow-settings-stats dd { margin: 0; color: var(--ink); font-variant-numeric: tabular-nums; }
.terminal-os .workflow-settings-section { margin-top: calc(var(--density-gap) * 1.5); padding-top: var(--density-gap); }
.terminal-os .workflow-settings-section > header, .terminal-os .workflow-publication > header { display: flex; min-width: 0; min-height: var(--density-row-compact); align-items: center; justify-content: space-between; gap: var(--density-gap); }
.terminal-os .workflow-settings textarea::placeholder { color: var(--muted); }
.terminal-os .workflow-queued-prompts p, .terminal-os .workflow-publication p, .terminal-os .workflow-action-preview p { margin: var(--density-gap) 0; line-height: 1.5; }
.terminal-os .workflow-node-parameters { display: grid; grid-template-columns: auto minmax(0, 1fr); gap: var(--density-gap) calc(var(--density-gap) * 1.5); margin: calc(var(--density-gap) * 1.5) 0; }
.terminal-os .workflow-node-parameters dt { color: var(--muted); }
.terminal-os .workflow-node-parameters dd { min-width: 0; margin: 0; overflow: hidden; color: var(--ink); text-overflow: ellipsis; white-space: nowrap; }
@container workflow-settings (max-width: 230px) { .terminal-os .workflow-settings-stats { grid-template-columns: minmax(0, 1fr); gap: var(--density-pad-block); } }
.terminal-os .workflow-inspector-text textarea { min-height: calc(var(--px) * 70); resize: none; padding: var(--density-pad-block) var(--density-pad-inline); border: var(--rule); border-radius: var(--density-radius); background: var(--panel); color: var(--ink); font: inherit; }
.terminal-os .workflow-inspector pre { margin: var(--density-pad-block) 0 0; padding: var(--density-gap) var(--density-pad-inline); overflow: auto; border: var(--rule); border-radius: var(--density-radius); background: var(--desktop); color: var(--ink); font-family: var(--font-mono); white-space: pre-wrap; }
@media (max-width: 760px) { .terminal-os .workflow-inspector { width: min(calc(var(--px) * 248), 78%); box-shadow: var(--window-shadow) !important; } }
@container (max-width: 520px) { .terminal-os .workflow-inspector { width: min(calc(var(--px) * 248), 82%); box-shadow: var(--window-shadow) !important; } }
.terminal-os .room-shell, .terminal-os .workflow-shell { position: relative; display: grid; width: 100%; height: 100%; min-width: 0; min-height: 0; }
.terminal-os .room-shell.inner-panel-collapsed, .terminal-os .workflow-shell.inner-panel-collapsed { grid-template-columns: calc(var(--px) * 38) minmax(0, 1fr); }
.terminal-os .workspace-surface > .workflow-stage, .terminal-os .workspace-surface > .room-canvas { width: 100%; height: 100%; }
.terminal-os .room-workflow-row { display: grid; min-height: calc(var(--px) * 43); grid-template-columns: minmax(0, 1fr); align-items: stretch; padding-block: calc(var(--px) * 3); }
.terminal-os .room-workflow-content { display: grid; min-width: 0; gap: calc(var(--density-pad-block) / 2); }
.terminal-os .room-workflow-primary { display: grid; min-width: 0; grid-template-columns: minmax(0, 1fr) calc(var(--px) * 12); align-items: center; gap: var(--density-pad-block); }
.terminal-os .room-workflow-primary > strong, .terminal-os .room-workflow-stats, .terminal-os .room-workflow-triggers { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.terminal-os .room-workflow-primary .room-card-state { justify-self: end; }
.terminal-os .room-workflow-stats, .terminal-os .room-workflow-triggers { padding-left: calc(var(--px) * 14); color: var(--muted); }
.terminal-os .inner-panel-collapsed .room-workflow-row { display: grid; grid-template-columns: 1fr; }
.terminal-os .room-view-header { gap: var(--density-pad-block); padding-inline: var(--density-pad-block); cursor: var(--cursor-default); user-select: none; touch-action: none; }
.terminal-os .room-view-header > .workspace-related-title { flex: 1 1 0; gap: var(--density-pad-block); overflow: hidden; }
.terminal-os .room-view-header > .workspace-related-title > span { min-width: 0; }
.terminal-os .room-view-header-actions, .terminal-os .room-view-tabs { display: flex; align-items: center; gap: var(--density-pad-block); min-width: 0; }
.terminal-os .room-view-header-actions { flex: 0 0 auto; margin-left: auto; }
.terminal-os .room-view-surface.view-dragging > .room-view-header { color: var(--muted); cursor: var(--cursor-default); }
.terminal-os .room-view-surface.view-drop-target > .room-view-header { background: var(--pane-active-header-surface); }
.terminal-os .window-list-overlay { background: var(--sheet-shade); backdrop-filter: blur(var(--density-gap)) saturate(.88); }
@media (min-width: 701px) { .terminal-os .window-list-overlay { backdrop-filter: none; } }
.terminal-os .workflow-settings input[type="checkbox"] { appearance: none; -webkit-appearance: none; box-sizing: border-box; display: inline-grid; place-items: center; flex: 0 0 auto; width: var(--nav-compact-icon-size); height: var(--nav-compact-icon-size); margin: 0; padding: 0; border: var(--rule); border-color: color-mix(in srgb, var(--line) 80%, var(--ink)); border-radius: var(--density-pad-block); background: var(--panel); cursor: var(--cursor-pointer); }
.terminal-os .workflow-settings input[type="checkbox"]:is(:checked, :indeterminate) { border-color: var(--accent); background: var(--accent); }
.terminal-os .workflow-settings input[type="checkbox"]:checked:not(:indeterminate)::after { content: ""; width: var(--density-pad-block); height: var(--density-gap); border-right: calc(var(--density-pad-block) / 2) solid var(--paper); border-bottom: calc(var(--density-pad-block) / 2) solid var(--paper); transform: translate(-8%, -14%) rotate(42deg); }
.terminal-os .workflow-settings input[type="checkbox"]:indeterminate::after { content: ""; width: var(--density-gap); height: calc(var(--density-pad-block) / 2); border-radius: calc(var(--density-pad-block) / 4); background: var(--paper); }
.terminal-os .workflow-settings input[type="checkbox"]:disabled { opacity: .5; cursor: var(--cursor-default); background: color-mix(in srgb, var(--ink) 6%, var(--panel)); }
.terminal-os .workflow-settings input[type="checkbox"]:is(:checked, :indeterminate):disabled { background: var(--accent); }
.terminal-os .workflow-settings input[type="checkbox"]:focus-visible { outline: calc(var(--density-pad-block) / 2) solid var(--accent); outline-offset: calc(var(--density-pad-block) / 2); }
`
