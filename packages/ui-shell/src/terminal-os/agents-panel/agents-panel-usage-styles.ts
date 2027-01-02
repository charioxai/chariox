// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Sortable DataTable styles for the expanded Agents panel (Row 535); loaded with the panel's lazy chunk.
export const agentsPanelUsageStyles = `
.terminal-os .agents-panel[data-width="expanded"] .agents-list { display: block; padding: 0; }
.terminal-os .agents-data-table { width: 100%; border-collapse: collapse; table-layout: fixed; }
.terminal-os .agents-data-table th { position: sticky; top: 0; background: var(--panel); }
.terminal-os .agents-table-section-row td { padding: var(--density-pad-block) var(--density-pad-inline); background: var(--panel); border-bottom: var(--rule); border-bottom-color: color-mix(in srgb, var(--line) 42%, transparent); }
.terminal-os .agents-table-section-row .agents-section-header { display: flex; align-items: center; gap: var(--density-gap); padding: 0; }
.terminal-os .agents-table-section-row:hover .agents-section-actions,
.terminal-os .agents-table-section-row .agents-section-actions:focus-within { opacity: 1; }
.terminal-os .agents-table-row td { vertical-align: middle; padding: calc(var(--density-pad-block) / 2) var(--density-pad-inline); }
.terminal-os .agents-table-row td:first-child { padding: 0; }
.terminal-os .agents-panel[data-width="expanded"] .agents-table-row[aria-selected="true"] { background: color-mix(in srgb, var(--ink) 12%, var(--surface-selected)); }
.terminal-os .agents-panel[data-width="expanded"] .agents-table-row .agents-row.room-agent-row { display: flex; width: 100%; border-bottom: 0; border-radius: 0; padding: calc(var(--density-pad-block) / 2) var(--density-pad-inline); }
.terminal-os .agents-panel[data-width="expanded"] .agents-table-row .agents-row.room-agent-row:is(.agents-row, .active, :hover, [data-pressed]) { background: transparent; }
.terminal-os .agents-panel[data-width="expanded"] .agents-table-row .agents-cell-where { opacity: 1; margin-left: 0; transition: none; }
.terminal-os .agents-panel[data-width="expanded"] .agents-table-match-row .agents-row-match { display: block; margin: 0; }
.terminal-os .agents-table-row [data-agent-usage],
.terminal-os .agents-table-row [data-agent-burn] { font-variant-numeric: tabular-nums; white-space: nowrap; color: var(--ink); }
.terminal-os .agents-table-row .agents-usage-empty { color: var(--muted); }
.terminal-os .agents-table-row td[data-actions] { padding-inline: calc(var(--density-pad-block) / 2); text-align: right; }
.terminal-os .agents-table-row .room-agent-menu-trigger { position: static; transform: none; opacity: 0; }
.terminal-os .agents-table-row:hover .room-agent-menu-trigger,
.terminal-os .agents-table-row:focus-within .room-agent-menu-trigger,
.terminal-os .agents-table-row.menu-open .room-agent-menu-trigger { opacity: 1; }
.terminal-os .agents-table-match-row td { padding: 0 var(--density-pad-inline) var(--density-pad-block); }
`
