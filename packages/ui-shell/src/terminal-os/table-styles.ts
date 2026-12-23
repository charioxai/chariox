// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Shared desktop data table styles (Vault, Machines, Files, Notification Center).
export const inventoryTableStyles = `
.terminal-os .inventory-table-scroll { max-width: 100%; overflow: auto; }
.terminal-os .inventory-table { width: 100%; min-width: calc(var(--px) * 864); table-layout: fixed; border-collapse: collapse; }
.terminal-os .inventory-table[data-table-compact] { min-width: 0; }
.terminal-os .inventory-table th, .terminal-os .inventory-table td { padding: calc(var(--density-pad-block) * 2.25) var(--density-gap); border-bottom: var(--rule); text-align: left; vertical-align: middle; line-height: 1.45; overflow-wrap: anywhere; }
.terminal-os .inventory-table thead th { color: var(--muted); font-weight: 500; white-space: nowrap; }
.terminal-os .inventory-table thead th[aria-sort] { padding-block: 0; }
.terminal-os .inventory-table[data-has-actions] thead th:last-child { width: calc(var(--density-row) + var(--density-pad-block)); }
.terminal-os .inventory-table .table-sort-button { display: inline-flex; align-items: center; gap: var(--density-pad-block); max-width: 100%; padding: calc(var(--density-pad-block) * 2.25) 0; border: 0; background: transparent; color: inherit; font: inherit; font-weight: inherit; text-align: inherit; cursor: var(--cursor-pointer); }
.terminal-os .inventory-table .table-sort-button > span { min-width: 0; overflow: hidden; text-overflow: ellipsis; }
.terminal-os .inventory-table .table-sort-button:hover, .terminal-os .inventory-table .table-sort-button:focus-visible { color: var(--ink); }
.terminal-os .inventory-table .table-sort-button:focus-visible { outline: calc(var(--density-pad-block) / 2) solid var(--accent); outline-offset: calc(var(--density-pad-block) / 2); border-radius: var(--density-radius); }
.terminal-os .inventory-table .table-sort-icon { width: calc(var(--px) * 12); height: calc(var(--px) * 12); flex: 0 0 auto; opacity: 0; transform: rotate(90deg); }
.terminal-os .inventory-table .table-sort-button:hover .table-sort-icon, .terminal-os .inventory-table .table-sort-button:focus-visible .table-sort-icon { opacity: .45; }
.terminal-os .inventory-table thead th[aria-sort="ascending"] .table-sort-button, .terminal-os .inventory-table thead th[aria-sort="descending"] .table-sort-button { color: var(--ink); }
.terminal-os .inventory-table thead th[aria-sort="ascending"] .table-sort-icon { opacity: 1; transform: rotate(-90deg); }
.terminal-os .inventory-table thead th[aria-sort="descending"] .table-sort-icon { opacity: 1; transform: rotate(90deg); }
.terminal-os .inventory-table :is(th, td)[data-align="right"] { text-align: right; }
.terminal-os .inventory-table th[data-align="right"] .table-sort-button { justify-content: flex-end; }
.terminal-os .inventory-table td[data-numeric="true"] { font-variant-numeric: tabular-nums; white-space: nowrap; }
.terminal-os [data-inventory-table] tbody tr:hover, .terminal-os [data-inventory-table] tr[aria-selected=true] { background: var(--surface-selected); }
.terminal-os [data-inventory-table] .window-action { color: color-mix(in srgb, var(--ink) 80%, var(--muted)); }
@container (max-width: 704px) {
  .terminal-os .inventory-table-scroll, .terminal-os [data-inventory-table], .terminal-os [data-inventory-table] > tbody { display: block; min-width: 0; }
  .terminal-os [data-inventory-table] > colgroup, .terminal-os [data-inventory-table] > thead { display: none; }
  .terminal-os [data-inventory-table] > tbody > tr { display: flex; align-items: center; border-bottom: var(--rule); }
  .terminal-os [data-inventory-table] > tbody > tr > th { flex: 1; min-width: 0; width: auto; border: 0; font-weight: 400; }
  .terminal-os [data-inventory-table] > tbody > tr > td { display: none; }
  .terminal-os [data-inventory-table] > tbody > tr > td:last-child { display: block; border: 0; }
}
`
