// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The agents panel's rules that its first paint does not use (hover and focus states, the expanded width and its columns, filter menus, Room header actions,
// search matches, the Undo toast): they load with the panel's own chunk (agents-panel.tsx), into the shell's
// slot after its own rules (shell-sheets.ts), where they stood when all were one sheet.
export const agentsPanelMoreStyles = `
.terminal-os .agents-search input::-webkit-search-cancel-button { display: none; }
.terminal-os .agents-search:focus-within { border-color: var(--accent); outline: var(--line-2) solid var(--accent); outline-offset: -1px; }
.terminal-os .agents-search:focus-within > .icon { color: var(--ink); }
.terminal-os .agents-tool:hover { background: var(--surface-hover); color: var(--ink); }
.terminal-os .agents-filters-gap { flex: 1 1 0; min-width: 0; }
.terminal-os .agents-section-open:hover { color: var(--ink); }
.terminal-os .agents-filters-wide { opacity: 0; gap: var(--size-4); }
.terminal-os .agents-filters-wide .agents-filter { flex: 0 1 auto; min-width: 0; }
.terminal-os .agents-filters-wide .agents-filter.plain { flex: 0 0 auto; }
.terminal-os .agents-panel[data-width="expanded"] .agents-filters-compact { opacity: 0; }
.terminal-os .agents-panel[data-width="expanded"] .agents-filters-wide { opacity: 1; transition-delay: var(--motion-120); }
.terminal-os .agents-cell-where { display: grid; min-width: 0; grid-template-columns: minmax(var(--size-48), 1fr) minmax(0, max-content); grid-auto-rows: var(--size-20); gap: 0 var(--size-8); align-items: center; opacity: 0; transition: opacity var(--motion-160); }
/* Expanded rows are two lines like their text: the compact third line (machine and Room) takes no height there, and the Room column
   puts the Project and the machine side by side under the Room. */
.terminal-os .agents-panel[data-width="expanded"] .agents-row .room-agent-content { grid-template-rows: var(--size-20) minmax(0, auto) 0; overflow: hidden; }
.terminal-os .agents-panel[data-width="expanded"] .agents-row[data-waiting-line] .room-agent-content { grid-template-rows: none; }
.terminal-os .agents-panel[data-width="expanded"] .agents-row[data-waiting-line] .room-agent-route { display: none; }
.terminal-os .agents-panel[data-width="expanded"] .agents-row .room-agent-secondary[data-empty="true"],
.terminal-os .agents-panel[data-width="expanded"] .agents-row .room-agent-secondary[data-inline-route="true"][data-no-provider="true"] { display: none; }
.terminal-os .agents-where-room { grid-column: 1 / -1; }
.terminal-os .agents-where-project:only-child, .terminal-os .agents-where-room + .agents-where-project:last-child, .terminal-os .agents-where-machine:only-child, .terminal-os .agents-where-room + .agents-where-machine { grid-column: 1 / -1; }
.terminal-os .agents-cell-where > * { min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.terminal-os .agents-panel[data-width="expanded"] .agents-cell-where { opacity: 1; transition-delay: var(--motion-140); margin-left: var(--size-10); }
.terminal-os .agents-panel[data-width="expanded"] .agents-row .room-agent-route { opacity: 0; height: 0; overflow: hidden; contain: inline-size; }
.terminal-os .agents-row .room-agent-route { transition: opacity var(--motion-160); }
.terminal-os .agents-filter-menu { position: fixed; z-index: var(--z-menu); width: var(--size-200); }
.terminal-os .agents-filter-menu .agent-option-choice { justify-content: space-between; }
.terminal-os .agents-filter-popover { width: calc(var(--px) * 236); }
.terminal-os .agents-filter-popover .agent-option-row { grid-template-columns: auto minmax(0, 1fr) auto; }
.terminal-os .agents-filter-popover .agent-option-row > .icon { width: var(--nav-compact-icon-size); height: var(--nav-compact-icon-size); color: var(--muted); }
.terminal-os .agents-filter-popover .agent-option-row.open { background: var(--surface-hover); }
.terminal-os .agents-filter-rule { height: var(--size-1); margin: var(--density-pad-block) calc(var(--density-pad-block) * -1); background: var(--line); }
.terminal-os .agents-panel[data-width="expanded"] .agents-row { border-bottom: var(--rule); border-bottom-color: color-mix(in srgb, var(--line) 42%, transparent); border-radius: 0; }
.terminal-os .agents-panel[data-width="expanded"] .agents-row:hover { border-radius: var(--density-radius); }
.terminal-os .agents-section-actions { display: inline-flex; gap: calc(var(--density-pad-block) / 2); margin-left: auto; opacity: 0; }
.terminal-os .agents-section:hover .agents-section-actions, .terminal-os .agents-section-actions:focus-within { opacity: 1; }
.terminal-os .agents-section-action { display: grid; width: var(--size-20); height: var(--size-20); padding: 0; place-items: center; border: 0; border-radius: var(--density-radius); background: transparent; color: var(--muted); cursor: var(--cursor-pointer); }
.terminal-os .agents-section-action:hover { background: var(--surface-hover); color: var(--ink); }
.terminal-os .agents-section-action .icon { width: var(--nav-compact-icon-size); height: var(--nav-compact-icon-size); }
.terminal-os .agents-now { color: color-mix(in srgb, var(--ink) 82%, var(--muted)); }
.terminal-os .agents-now.problem { color: color-mix(in srgb, var(--status-waiting) 48%, var(--ink)); font-weight: 500; }
.terminal-os .agents-said, .terminal-os .agents-cell-where small { color: var(--muted); }
.terminal-os .agents-cell-where > span { color: var(--ink); }
.terminal-os .agents-where-machine { display: inline-flex !important; align-items: center; gap: var(--density-pad-block); }
.terminal-os .agents-where-machine > span:last-child { min-width: 0; overflow: hidden; text-overflow: ellipsis; }
/* A search line sits 2px into its row's bottom padding: the row gives that up, so their boxes never overlap, at rest or in a move. */
.terminal-os .agents-item[data-match-below="true"] .agents-row.room-agent-row { padding-bottom: calc(var(--size-6) / 2 - var(--size-2)); }
.terminal-os .agents-row-match { display: block; width: 100%; height: var(--size-20); margin: 0 0 var(--size-3); padding: 0 var(--size-8) 0 calc(var(--size-8) + var(--nav-compact-icon-size, var(--size-12)) + var(--size-4)); border: 0; background: transparent; color: var(--muted); font: inherit; text-align: left; cursor: var(--cursor-pointer); }
.terminal-os .agents-panel[data-width="expanded"] .agents-row-match { display: none; }
.terminal-os .agents-said-match mark { border-radius: calc(var(--density-pad-block) / 2); background: var(--accent-soft); color: var(--ink); }
.terminal-os .agents-row-match:hover { color: var(--ink); }
.terminal-os .agents-row-match > span { display: block; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.terminal-os .agents-row-match mark { border-radius: calc(var(--density-pad-block) / 2); background: var(--accent-soft); color: var(--ink); }
/* Expanded columns sized to their content: one grid for the whole list, whose sections, items and rows take its tracks
   (subgrid), so every row's columns line up; the agent column (name + status marks) and the Room column each fit their widest line up to
   a compact cap with one gap token between them, while a trailing flexible track, never narrower than the Usage column's widest value or
   header, stretches rows, headers and empty states to the panel width: Agent and Where give way first. */
.terminal-os .agents-panel.agents-panel[data-width="expanded"] { width: max-content; min-width: min(calc(var(--px) * 524), var(--panel-expanded)); max-width: var(--panel-expanded); }
.terminal-os .agents-panel[data-width="expanded"] .agents-list { display: grid; grid-template-columns: fit-content(calc(var(--px) * 224)) fit-content(calc(var(--size-200) + var(--size-10))) minmax(max-content, 1fr); column-gap: 0; align-content: start; }
.terminal-os .agents-panel[data-width="expanded"] .agents-list[data-has-where="false"] { grid-template-columns: minmax(0, 1fr) minmax(max-content, auto); }
.terminal-os .agents-panel[data-width="expanded"] .agents-list[data-has-where="false"] :is(.agents-head-where, .agents-cell-where) { display: none; }
.terminal-os .agents-panel[data-width="expanded"] .agents-list > .agents-empty { grid-column: 1 / -1; }
.terminal-os .agents-panel[data-width="expanded"] :is(.agents-section, .agents-item) { display: grid; grid-column: 1 / -1; grid-template-columns: subgrid; column-gap: 0; }
.terminal-os .agents-panel[data-width="expanded"] .agents-section > :not(.agents-item) { grid-column: 1 / -1; }
.terminal-os .agents-panel[data-width="expanded"] .agents-row.room-agent-row { grid-column: 1 / -1; grid-template-columns: subgrid; column-gap: 0; width: auto; align-items: center; align-content: center; }
/* The row's menu button sits flush at the agent column's end, whatever that column's width: placed in the item's first grid track. */
.terminal-os .agents-panel[data-width="expanded"] .agents-row ~ .room-agent-menu-trigger { grid-column: 1 / 2; grid-row: 1 / 2; left: auto; right: 0; }
.terminal-os .agents-item[data-moving="true"], .terminal-os .agents-row-match[data-moving="true"], .terminal-os .agents-section-header[data-moving="true"] { position: relative; z-index: 1; will-change: transform; }
.terminal-os .agents-item[data-crossing="true"], .terminal-os .agents-row-match[data-crossing="true"] { z-index: 2; isolation: isolate; }
.terminal-os .agents-item[data-crossing="true"]::before, .terminal-os .agents-row-match[data-crossing="true"]::before { content: ""; position: absolute; inset: 0; z-index: -1; pointer-events: none; border-radius: var(--density-radius); background: var(--tint, var(--panel)); border: var(--px) solid var(--panel-edge, var(--edge, var(--line))); opacity: var(--crossing-surface, 0); }
:root[data-theme="light"] .terminal-os .agents-item[data-crossing="true"]::before, :root[data-theme="light"] .terminal-os .agents-row-match[data-crossing="true"]::before { background: var(--surface-selected); }
.terminal-os .agents-item[data-entering="true"], .terminal-os .agents-row-match[data-entering="true"], .terminal-os .agents-section-header[data-entering="true"] { will-change: opacity, transform; }
.terminal-os .agents-list-wrap { position: relative; display: flex; flex: 1; min-height: 0; flex-direction: column; }
.terminal-os .agents-scroll-thumb { position: absolute; top: 0; right: calc(var(--density-pad-block) / 2); width: var(--density-pad-block); border-radius: var(--density-radius); background: color-mix(in srgb, var(--muted) 52%, transparent); pointer-events: none; opacity: 0; transition: opacity var(--desk-slide-duration) ease; }
.terminal-os .agents-scroll-thumb[data-scrolling="true"] { opacity: 1; will-change: transform, opacity; transition: opacity calc(var(--desk-slide-duration) / 3) ease; }
@media (prefers-reduced-motion: reduce) { .terminal-os .agents-item[data-moving="true"], .terminal-os .agents-row-match[data-moving="true"], .terminal-os .agents-section-header[data-moving="true"], .terminal-os .agents-item[data-crossing="true"], .terminal-os .agents-row-match[data-crossing="true"], .terminal-os .agents-item[data-entering="true"], .terminal-os .agents-row-match[data-entering="true"], .terminal-os .agents-section-header[data-entering="true"] { transition: none !important; transform: none !important; opacity: 1 !important; } .terminal-os .agents-item[data-crossing="true"]::before, .terminal-os .agents-row-match[data-crossing="true"]::before { opacity: 0 !important; } .terminal-os .agents-scroll-thumb { transition: none; } }
`
