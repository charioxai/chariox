// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The Environment window's layout, ported from the approved mocks. It reuses the Vault page, the filled button, the choice menu and the window-action icon button; only the grid is new.
export const environmentStyles = `
.terminal-os .env-design { container-name: environment; }
.terminal-os .env-design .vault-credentials-page { max-width: none; padding: var(--density-gap) calc(var(--density-gap) * 2) calc(var(--density-gap) * 3.5); }
.terminal-os .env-plain, .terminal-os .env-design .button-inverted { display: inline-flex; align-items: center; justify-content: center; box-sizing: border-box; height: var(--density-row-compact); min-height: var(--density-row-compact); padding: 0 calc(var(--density-pad-inline) + var(--density-pad-block) / 2); border-radius: var(--density-radius); font: inherit; font-weight: 500; white-space: nowrap; cursor: var(--cursor-pointer); }
.terminal-os .env-plain { border: var(--rule); border-color: color-mix(in srgb, var(--line) 86%, var(--ink)); background: transparent; color: var(--ink); }
.terminal-os .env-plain:hover:not(:disabled) { background: var(--surface-hover); }
.terminal-os .env-plain:disabled { opacity: .45; cursor: var(--cursor-default); }
.terminal-os .env-design .button-inverted { border: var(--px) solid var(--action-fill); background: var(--action-fill); color: var(--action-label); }
.terminal-os .env-design .button-inverted:hover:not(:disabled) { opacity: .9; }
.terminal-os .env-toolbar { display: flex; align-items: center; justify-content: space-between; gap: var(--density-gap); min-height: calc(var(--density-row) + var(--density-gap) * 1.25); padding-bottom: var(--density-gap); margin-bottom: var(--density-gap); border-bottom: var(--rule); }
.terminal-os .env-toolbar-left { display: flex; align-items: center; gap: calc(var(--density-gap) * 1.5); min-width: 0; }
.terminal-os .env-toolbar-right { display: flex; align-items: center; gap: var(--density-gap); }
.terminal-os .env-state { color: var(--muted); white-space: nowrap; }
.terminal-os .env-section { padding-top: var(--density-pad-block); }
.terminal-os .env-section + .env-section { margin-top: calc(var(--density-gap) * 1.75); }
.terminal-os .env-section-head { display: flex; align-items: center; justify-content: space-between; min-height: calc(var(--density-row) + var(--density-pad-block)); margin-bottom: var(--density-pad-block); }
.terminal-os .env-section-label { color: var(--ink); font-weight: 600; }
.terminal-os .env-script { display: block; width: 100%; box-sizing: border-box; resize: none; color: var(--ink); background: var(--paper); border: var(--rule); border-color: color-mix(in srgb, var(--line) 86%, var(--ink)); border-radius: var(--density-radius); padding: var(--density-gap) calc(var(--density-pad-inline) + var(--density-pad-block) / 2); font: inherit; font-family: var(--font-mono); line-height: 1.5; }
.terminal-os .env-script:focus-visible, .terminal-os .env-design .env-add-row input:focus-visible { outline: calc(var(--density-pad-block) / 2) solid var(--accent); outline-offset: calc(var(--px) * -1); border-color: var(--accent); }
.terminal-os .env-script:disabled { opacity: .6; }
.terminal-os .env-output { margin: 0; box-sizing: border-box; min-height: calc(var(--density-row) * 2.5); max-height: calc(var(--px) * 192); overflow: auto; white-space: pre-wrap; overflow-wrap: anywhere; color: var(--ink); background: var(--paper); border: var(--rule); border-radius: var(--density-radius); padding: var(--density-gap) calc(var(--density-pad-inline) + var(--density-pad-block) / 2); font-family: var(--font-mono); line-height: 1.5; }
.terminal-os .env-rows { display: flex; flex-direction: column; border-top: var(--rule); }
.terminal-os .env-row { display: grid; grid-template-columns: minmax(0, 1fr) minmax(0, 1.15fr) var(--density-row-compact); column-gap: calc(var(--density-gap) * 1.25); align-items: center; min-height: calc(var(--density-row) + var(--density-pad-block)); padding: var(--density-pad-block) 0; border-bottom: var(--rule); }
.terminal-os .env-cell-name { min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; color: var(--ink); font-weight: 500; }
.terminal-os .env-cell-status { display: flex; min-width: 0; align-items: center; justify-content: space-between; gap: var(--density-gap); overflow: hidden; color: var(--muted); white-space: nowrap; }
.terminal-os .env-cell-remove { display: flex; align-items: center; justify-content: flex-end; }
.terminal-os .env-cell-remove .window-action, .terminal-os .env-cell-status .env-import { width: var(--density-row-compact); height: var(--density-row-compact); color: var(--ink); opacity: .82; }
.terminal-os .env-cell-remove .window-action:hover:not(:disabled), .terminal-os .env-cell-status .env-import:hover:not(:disabled) { opacity: 1; background: var(--surface-hover); }
.terminal-os .env-size { margin-left: var(--density-gap); color: var(--muted); font-weight: 400; font-variant-numeric: tabular-nums; }
.terminal-os .env-cell-status.env-missing { color: var(--status-waiting); color: color-mix(in srgb, var(--status-waiting) 48%, var(--ink)); font-weight: 500; }
.terminal-os .env-proposal-line { font-family: var(--font-mono); font-weight: 400; }
.terminal-os .env-script + .env-rows.env-proposals { margin-top: var(--density-gap); border: var(--rule); border-radius: var(--density-radius); background: var(--surface-selected); overflow: hidden; }
.terminal-os .env-rows.env-proposals .env-row { padding-inline: var(--density-pad-inline); border-bottom: 0; }
.terminal-os .env-rows.env-proposals .env-row + .env-row { border-top: var(--rule); }
.terminal-os .env-empty { display: flex; flex-direction: column; align-items: center; justify-content: center; gap: var(--density-gap); min-height: 60vh; color: var(--ink); }
.terminal-os .env-empty-note { color: var(--muted); }
.terminal-os .env-design .env-add-row input { width: 100%; height: var(--density-row-compact); min-height: var(--density-row-compact); padding: 0 var(--density-pad-inline); box-sizing: border-box; }
.terminal-os .env-design .env-add-row .env-cell-status { gap: var(--density-pad-block); justify-content: flex-start; }
.terminal-os .env-design .env-script + .env-rows { margin-top: var(--density-gap); }
@container environment (max-width: 608px) {
  .terminal-os .env-design .vault-credentials-page { padding-inline: calc(var(--density-gap) * 1.5); }
  .terminal-os .env-toolbar { flex-wrap: wrap; align-items: flex-start; gap: var(--density-gap); }
  .terminal-os .env-toolbar-left { flex: 1 1 100%; justify-content: space-between; }
  .terminal-os .env-toolbar-right { flex: 1 1 100%; justify-content: flex-end; flex-wrap: wrap; }
  .terminal-os .env-row { grid-template-columns: minmax(0, 1fr) var(--density-row-compact); height: auto; min-height: var(--density-row); row-gap: var(--density-pad-block); padding: var(--density-gap) 0; }
  .terminal-os .env-cell-name { grid-column: 1; grid-row: 1; }
  .terminal-os .env-cell-status { grid-column: 1; grid-row: 2; min-width: 0; white-space: normal; overflow-wrap: anywhere; }
  .terminal-os .env-cell-remove { grid-column: 2; grid-row: 1 / 3; }
  .terminal-os .env-cell-status input { flex: 1; min-width: 0; }
}
@media (max-width: 700px) {
  .terminal-os .env-design :is(.env-plain, button.button-inverted.button-inverted, button.button-secondary.button-secondary, button.button-secondary.button-compact.button-compact, button.button-danger.button-danger) {
    height: auto;
    min-height: var(--touch-target);
  }
  .terminal-os .env-design :is(input.ui-input.ui-input.ui-input, input.ui-input.ui-input.ui-input.ui-input-compact, .env-add-row input, select.ui-select.ui-select, select.ui-select.ui-select.ui-select-compact) {
    height: auto;
    min-height: var(--touch-target);
  }
  .terminal-os .env-row {
    grid-template-columns: minmax(0, 1fr) var(--touch-target);
    height: auto;
    row-gap: var(--density-pad-block);
    padding: var(--density-gap) 0;
  }
  .terminal-os .env-cell-name { grid-column: 1; grid-row: 1; }
  .terminal-os .env-cell-status { grid-column: 1; grid-row: 2; min-width: 0; white-space: normal; overflow-wrap: anywhere; }
  .terminal-os .env-cell-remove { grid-column: 2; grid-row: 1 / 3; }
  .terminal-os .env-cell-remove .window-action,
  .terminal-os .env-cell-status .env-import {
    width: var(--touch-target);
    height: var(--touch-target);
    min-width: var(--touch-target);
    min-height: var(--touch-target);
  }
  .terminal-os .env-design .env-add-row .env-cell-status {
    flex-wrap: wrap;
  }
}
`
