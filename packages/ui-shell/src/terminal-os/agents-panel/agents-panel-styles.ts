// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The agents panel's content (approved dock mock r3), drawn only with the shell's own tokens and its two type sizes: what its first paint
// draws. The rest loads with the panel's own chunk (agents-panel-more-styles.ts).
// What the rules below do (kept here, not in the sheet: the sheet ships in the first load):
// - The shell's slot is the frame (.agents-panel: its place, width and animation, with --panel-compact and --panel-expanded); this is its content.
// - The filter row: the compact face (one button) and the wide face (the chips) cross-fade in the same 34 px.
// - A row: the Room panel's agent row as the first column (with its status marks beside the name), then "Where". Every line sits on the same 20 px rhythm in both columns.
// - The dots take the time's place at the right of the first column, in both widths.
export const agentsPanelStyles = `
.terminal-os .agents-panel { --agent-col: calc(var(--panel-compact) - calc(var(--px) * 29)); }
.terminal-os .agents-panel-body { display: flex; flex: 1; min-height: 0; flex-direction: column; }
.terminal-os .agents-top { display: flex; align-items: center; gap: calc(var(--density-pad-block) / 2); padding: calc(var(--density-gap) * 1.5) var(--density-gap) calc(var(--density-gap) * 0.75) calc(var(--density-gap) * 1.5); }
.terminal-os .agents-search { display: flex; flex: 1; min-width: 0; align-items: center; gap: var(--density-gap); margin-right: var(--density-pad-block); padding: 0 calc(var(--density-pad-inline) + var(--size-2)); height: calc(var(--density-row) + var(--density-pad-block)); border: var(--rule); border-color: color-mix(in srgb, var(--line) 86%, var(--ink)); border-radius: var(--density-radius); background: var(--panel); }
.terminal-os .agents-search:focus-within { border-color: var(--accent); }
.terminal-os .agents-search .icon { width: var(--nav-compact-icon-size); height: var(--nav-compact-icon-size); color: var(--muted); flex: none; }
.terminal-os .agents-search input { flex: 1; min-width: 0; height: 100%; padding: 0; border: 0; outline: 0; background: transparent; color: var(--ink); font: inherit; }
.terminal-os .agents-search input::placeholder { color: var(--muted); }
.terminal-os .agents-tool { display: grid; flex: none; width: var(--density-row); height: var(--density-row); padding: 0; place-items: center; border: 0; border-radius: var(--density-radius); background: transparent; color: var(--muted); cursor: var(--cursor-pointer); }
.terminal-os .agents-tool:hover { background: var(--surface-hover); color: var(--ink); }
.terminal-os .agents-tool.on { background: var(--surface-selected); color: var(--ink); }
.terminal-os .agents-tool .icon { width: var(--nav-compact-icon-size); height: var(--nav-compact-icon-size); }

.terminal-os .agents-filters { position: relative; flex: none; height: calc(var(--density-row-compact) + var(--density-gap)); border-bottom: var(--rule); }
.terminal-os .agents-filters-compact, .terminal-os .agents-filters-wide { position: absolute; inset: 0; display: flex; align-items: center; gap: var(--density-gap); padding: 0 calc(var(--density-gap) * 1.5) calc(var(--density-gap) * 0.75); transition: opacity calc(var(--ms) * 180); }
.terminal-os .agents-filters-compact { width: var(--panel-compact); padding-right: var(--density-gap); }
.terminal-os .agents-filter { display: inline-flex; align-items: center; gap: var(--density-gap); max-width: calc(var(--px) * 176); min-width: 0; }
.terminal-os .agents-filter > .agents-filter-label { color: var(--muted); flex: none; }
.terminal-os .agents-filter > span { min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.terminal-os .agents-filter > .agents-filter-value { color: var(--ink); }
.terminal-os .agents-filter.set > .agents-filter-value { font-weight: 600; }
.terminal-os .agents-filter > .icon { width: var(--nav-compact-icon-size); height: var(--nav-compact-icon-size); flex: none; transform: rotate(90deg); color: var(--muted); }
.terminal-os .agents-filter-all { width: 100%; max-width: none; }
.terminal-os .agents-filter-all > .agents-filter-summary { flex: 1; text-align: left; }
.terminal-os .agents-filter-all > .agents-filter-by { margin-left: var(--density-gap); }

.terminal-os .agents-list { flex: 1; min-height: 0; overflow: auto; padding: var(--size-2) var(--size-6) var(--size-16); scrollbar-width: none; }
.terminal-os .agents-list::-webkit-scrollbar { display: none; }
.terminal-os .agents-panel { --panel-line-height: var(--size-20); --panel-row-gap: var(--size-6); --panel-header-height: var(--size-20); --panel-header-gap: 0px; --panel-section-gap: var(--size-8); --panel-column-gap: var(--size-10); --panel-agent-max: calc(var(--px) * 224); --panel-where-max: calc(var(--px) * 200); --panel-expanded-min: calc(var(--px) * 524); }
.terminal-os .agents-section { padding-top: var(--panel-section-gap); }
.terminal-os .agents-section:first-of-type { padding-top: var(--panel-header-gap); }
.terminal-os .agents-section-header { display: flex; align-items: center; height: var(--panel-header-height); margin-bottom: var(--panel-header-gap); padding: 0 var(--size-8); }
.terminal-os .agents-section-title, .terminal-os .agents-section-toggle { display: inline-flex; min-width: 0; align-items: baseline; gap: var(--size-6); padding: 0; border: 0; background: transparent; color: var(--muted); font: inherit; font-weight: 600; white-space: nowrap; }
.terminal-os .agents-section-title > span, .terminal-os .agents-section-toggle > span { min-width: 0; overflow: hidden; text-overflow: ellipsis; }
.terminal-os .agents-section-toggle { cursor: var(--cursor-pointer); align-items: center; }
.terminal-os .agents-section-open { cursor: var(--cursor-pointer); }
.terminal-os .agents-section-toggle .icon { width: var(--nav-compact-icon-size); height: var(--nav-compact-icon-size); transition: transform var(--motion-120); }
.terminal-os .agents-section-toggle.expanded .icon { transform: rotate(90deg); }

.terminal-os .agents-row.room-agent-row { display: grid; width: 100%; grid-template-columns: var(--agent-col) minmax(0, 1fr); column-gap: var(--panel-column-gap); align-items: start; padding: calc(var(--panel-row-gap) / 2) var(--size-8); overflow: hidden; text-align: left; font: inherit; }
.terminal-os .agents-row .room-agent-content { grid-auto-rows: var(--panel-line-height); gap: 0; }
.terminal-os .agents-row .room-agent-state { width: auto; min-width: calc(var(--density-pad-block) * 5); flex: none; grid-template-columns: minmax(0, auto); }
.terminal-os .agents-row .room-agent-state > * { grid-area: 1 / 1; }
.terminal-os .agents-row .room-agent-state .agent-dot { grid-area: 1 / 1; justify-self: center; }
.terminal-os .agents-row .room-agent-secondary[data-no-provider="true"] { grid-template-columns: minmax(0, 1fr); }
.terminal-os .agents-row .room-agent-secondary[data-no-provider="true"] .room-agent-provider { display: none; }
.terminal-os .agents-row .room-agent-route { display: grid; align-items: center; }
.terminal-os .agents-wait-line { display: block; min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; color: var(--muted); }
.terminal-os .room-agent-row .agents-wait-line { margin-left: 0; }
.terminal-os .agents-row .kernel-status-dot { width: var(--size-7); height: var(--size-7); }
.terminal-os .agents-row.inner-list-row small { margin-left: 0; }
.terminal-os .agents-empty { display: grid; gap: calc(var(--density-gap) + var(--size-2)); justify-items: center; margin: var(--size-48) calc(var(--density-gap) * 1.5) 0; color: var(--muted); text-align: center; }
.terminal-os .agents-empty p { margin: 0; }

.terminal-os .agents-row ~ .room-agent-menu-trigger { top: calc(var(--panel-row-gap) / 2); right: auto; left: calc(var(--agent-col) - var(--size-12)); }

.terminal-os .agents-assistants { flex: none; padding: var(--density-pad-block) calc(var(--density-pad-block) * 1.5) var(--density-gap); border-bottom: var(--rule); }
.terminal-os :is(.agents-assistants-head, .agents-rooms-head) { display: flex; align-items: center; gap: var(--density-gap); }
.terminal-os .agents-assistants-head { min-height: var(--density-row-compact); padding: 0 var(--density-pad-inline); }
.terminal-os :is(.agents-assistants-actions, .assistants-machine-chip, .assistant-menu-row .room-agent-route, .assistant-menu-name, .agents-new-room) { display: inline-flex; align-items: center; gap: var(--density-pad-block); min-width: 0; }
.terminal-os .agents-assistants-actions { margin-left: auto; }
.terminal-os :is(.assistants-machine-chip, .agents-new-room) { height: var(--density-row-compact); padding: 0 var(--density-pad-inline); font: inherit; }
.terminal-os .assistants-machine-chip { max-width: calc(var(--density-row) * 4); color: var(--muted); }
.terminal-os .assistants-machine-chip.set { color: var(--ink); font-weight: 600; }
.terminal-os :is(.assistants-machine-chip-value, .assistant-menu-name > strong) { min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.terminal-os :is(.assistants-machine-chip, .agents-new-room) > .icon { width: var(--nav-compact-icon-size); height: var(--nav-compact-icon-size); flex: none; }
.terminal-os .assistants-machine-chip > .icon { transform: rotate(90deg); color: var(--muted); }
.terminal-os .agents-assistants-list { display: grid; gap: calc(var(--density-pad-block) / 2); max-height: calc(var(--density-row) * 6); overflow-y: auto; margin-top: calc(var(--density-pad-block) / 2); scrollbar-width: none; }
.terminal-os .agents-assistants-list::-webkit-scrollbar { display: none; }
.terminal-os .assistant-menu-row.room-agent-row { display: grid; width: 100%; min-height: 0; grid-template-columns: minmax(0, 1fr); align-items: start; padding: calc(var(--density-pad-block) * 0.75) var(--density-pad-inline); text-align: left; font: inherit; }
.terminal-os .assistant-menu-row .room-agent-content { gap: 0; }
.terminal-os .assistant-menu-row .room-agent-state { width: auto; min-width: calc(var(--density-pad-block) * 5); flex: none; grid-template-columns: minmax(0, auto); }
.terminal-os .assistant-menu-row .room-agent-state > * { grid-area: 1 / 1; }
.terminal-os .assistant-menu-row .room-agent-state .agent-dot { justify-self: center; }
.terminal-os .assistant-menu-row .room-agent-secondary { grid-template-columns: minmax(0, 1fr) auto; }
.terminal-os .assistant-menu-row .room-agent-route { color: var(--muted); }
.terminal-os .assistant-menu-row .kernel-status-dot { width: calc(var(--density-pad-block) * 1.75); height: calc(var(--density-pad-block) * 1.75); }
.terminal-os .assistant-menu-row.inner-list-row small { margin-left: 0; }
.terminal-os .assistant-menu-name > strong { flex: 0 1 auto; color: var(--ink); }
.terminal-os .assistant-default-tag { flex: none; padding: 0 var(--density-pad-block); border-radius: var(--density-radius); background: var(--surface-selected); color: var(--muted); font-weight: 500; }
.terminal-os .agents-assistants-empty { margin: var(--density-pad-block) var(--density-pad-inline) 0; color: var(--muted); }
.terminal-os .agents-rooms-head { justify-content: space-between; flex: none; padding: var(--density-gap) calc(var(--density-pad-block) * 1.5 + var(--density-pad-inline)) var(--density-pad-block); }
.terminal-os .agents-new-room { flex: none; color: var(--ink); }
.terminal-os .agents-list-wrap { position: relative; display: flex; flex: 1; min-height: 0; flex-direction: column; }
.terminal-os .agents-scroll-thumb { position: absolute; top: 0; right: calc(var(--density-pad-block) / 2); width: var(--density-pad-block); border-radius: var(--density-radius); background: color-mix(in srgb, var(--muted) 52%, transparent); pointer-events: none; opacity: 0; transition: opacity var(--desk-slide-duration) ease; }
.terminal-os .agents-scroll-thumb[data-scrolling="true"] { opacity: 1; will-change: transform, opacity; transition: opacity calc(var(--desk-slide-duration) / 3) ease; }
@media (max-width: 700px) {
  .terminal-os .agents-panel[data-phone-start-panel] :is(.agents-tool, .agents-section-action) { width: var(--touch-target); height: var(--touch-target); min-width: var(--touch-target); min-height: var(--touch-target); }
  .terminal-os .agents-panel[data-phone-start-panel] .agents-search { min-height: calc(var(--touch-target) + var(--line-2)); height: calc(var(--touch-target) + var(--line-2)); }
  .terminal-os .agents-panel[data-phone-start-panel] .agents-filters { height: calc(var(--touch-target) + var(--density-gap)); }
  .terminal-os .agents-panel[data-phone-start-panel] :is(.agents-filter, .assistants-machine-chip, .agents-new-room) { min-height: var(--touch-target); height: var(--touch-target); }
  .terminal-os .agents-panel[data-phone-start-panel] .agents-section-header { min-height: var(--touch-target); height: auto; }
  .terminal-os .agents-panel[data-phone-start-panel] :is(.agents-section-toggle, .agents-section-open) { min-height: var(--touch-target); }
}
`
