// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// NC-13 / NC-18: the Notification center lays out existing parts (the Machines tabs and table, the
// prompt box, workflow settings sections); this adds only their arrangement for sources.
export const sourcesStyles = `
.terminal-os .center-view .machines-tabs .window-action[aria-pressed="true"] { background: var(--surface-selected); color: var(--ink); }
.terminal-os .center-talk .agent-terminal, .terminal-os .center-talk .agent-terminal p { line-height: 1.5; }
.terminal-os .center-dry + .center-text { margin-top: var(--density-gap); }
.terminal-os .center-name { height: var(--density-row-compact); min-width: 0; width: min(100%, calc(var(--px) * 256)); margin-left: auto; margin-bottom: var(--density-pad-block); padding: 0 var(--density-pad-inline); border: var(--rule); border-color: color-mix(in srgb, var(--line) 86%, var(--ink)); border-radius: var(--density-radius); background: var(--paper); color: var(--ink); font: inherit; }
.terminal-os .center-view .inventory-table { min-width: 0; }
.terminal-os .center-text { margin: 0; line-height: 1.45; }
.terminal-os .center-dry { display: grid; gap: var(--density-gap); margin: 0; padding: 0; list-style: none; }
.terminal-os .center-view .workflow-settings-actions { display: flex; flex-wrap: wrap; justify-content: flex-end; gap: var(--density-gap); margin-top: calc(var(--density-gap) * 1.5); }
.terminal-os .center-create { display: grid; width: min(calc(var(--px) * 760), 100%); margin: 0 auto; padding: calc(var(--density-gap) * 2) 0 calc(var(--density-gap) * 3); justify-items: center; gap: calc(var(--density-gap) * 2); }
.terminal-os .center-view .center-create h2 { margin: 0; color: var(--ink); font-weight: 500; }
.terminal-os .center-view .center-create > .workflow-settings-button { border-color: transparent; background: transparent; color: var(--muted); }
.terminal-os .center-view .center-create > .workflow-settings-button:hover { background: var(--surface-hover); color: var(--ink); }
.terminal-os .center-prompt { position: relative; display: flex; width: 100%; height: auto; min-height: 0; box-sizing: border-box; align-items: flex-end; gap: var(--density-gap); padding: var(--density-pad-inline) var(--density-pad-inline) var(--density-pad-inline) calc(var(--density-gap) + var(--density-pad-block)); border-color: color-mix(in srgb, var(--line) 86%, var(--ink)); box-shadow: none !important; }
.terminal-os .center-prompt:focus-within { border-color: var(--accent); }
.terminal-os .center-prompt .prompt-composer { position: static; flex: 1 1 auto; width: auto; height: auto; min-height: calc(var(--px) * 22); padding: 0; border: 0; background: transparent; resize: none; line-height: 1.5; }
.terminal-os .center-prompt .prompt-toolbar { position: static; align-self: flex-end; flex: 0 0 auto; }
.terminal-os .center-create .center-prompt .prompt-composer { min-height: calc(var(--px) * 62); }
.terminal-os .center-examples { display: grid; width: 100%; grid-template-columns: repeat(auto-fill, minmax(calc(var(--px) * 170), 1fr)); gap: var(--density-gap); }
.terminal-os .center-example { display: grid; align-content: start; gap: var(--density-pad-block); padding: calc(var(--density-gap) + var(--density-pad-block)); border: var(--rule); border-radius: var(--density-radius); background: color-mix(in srgb, var(--ink) 2.5%, var(--panel)); color: var(--ink); cursor: var(--cursor-pointer); font: inherit; text-align: left; }
.terminal-os .center-example:hover { background: var(--surface-hover); }
.terminal-os .center-example .icon { width: var(--nav-compact-icon-size); height: var(--nav-compact-icon-size); color: var(--muted); }
.terminal-os .center-example strong { font-weight: 500; }
.terminal-os .center-example small { color: var(--muted); line-height: 1.35; }
.terminal-os .center-build { display: grid; min-height: 0; flex: 1 1 auto; grid-template-columns: minmax(0, 1fr) minmax(0, 1fr); gap: calc(var(--density-gap) * 1.5); }
.terminal-os .center-talk, .terminal-os .center-preview { display: flex; min-height: 0; flex-direction: column; gap: calc(var(--density-gap) + var(--density-pad-block)); border: var(--rule); border-radius: var(--density-radius); background: var(--panel); padding: calc(var(--density-gap) * 1.5); }
.terminal-os .center-talk .agent-terminal { flex: 1 1 auto; padding: 0; }
.terminal-os .center-preview { overflow: auto; gap: calc(var(--density-gap) * 1.75); }
.terminal-os .center-sentence { margin: 0; line-height: 1.4; }
.terminal-os .center-preview .workflow-inspector-check small { margin-left: auto; }
.terminal-os .center-runs-on { display: flex; align-items: flex-start; flex-wrap: wrap; gap: var(--density-gap); color: var(--muted); }
.terminal-os .center-runs-on .kernel-status-dot { margin-top: 0.45em; }
@container (max-width: 768px) {
  .terminal-os .center-view .machines-tabs { flex-wrap: wrap; row-gap: var(--density-gap); }
  .terminal-os .center-view .machines-tabs:has(.center-name) { border-bottom: 0; }
  .terminal-os .center-view .machines-tabs:has(.center-name) .machines-tablist { flex: 1 0 100%; border-bottom: var(--rule); }
  .terminal-os .center-view .machines-tabs .center-name { flex: 1 0 100%; width: 100%; margin-left: 0; margin-bottom: 0; }
  .terminal-os .center-build { grid-template-columns: minmax(0, 1fr); grid-template-rows: minmax(calc(var(--px) * 224), 1fr) auto; gap: calc(var(--density-gap) * 1.25); }
  .terminal-os .center-talk { min-height: calc(var(--px) * 224); }
  .terminal-os .center-preview { flex: 0 0 auto; }
  .terminal-os .center-prompt { padding: var(--density-gap); }
  .terminal-os .center-prompt .prompt-composer { min-width: 0; flex: 1 1 0; }
}
`
