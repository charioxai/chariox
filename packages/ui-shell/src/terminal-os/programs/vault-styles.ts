// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// existing table, WorkEditor and workflow settings primitives.
export const vaultStyles = `
.terminal-os .vault-design { container-type: inline-size; height: 100%; display: flex; flex-direction: column; min-height: 0; min-width: 0; background: var(--panel); }
.terminal-os .vault-design .loading-mark { background: transparent; }
.terminal-os .vault-credentials-page { flex: 1; min-height: 0; overflow: auto; padding: var(--density-gap) calc(var(--density-gap) * 2) calc(var(--density-gap) * 2.5); }
.terminal-os .vault-filters { display: flex; gap: var(--density-gap); min-height: calc(var(--density-row) + var(--density-pad-block)); align-items: center; margin-bottom: var(--density-gap); }
.terminal-os .vault-filters input { flex: 1; min-width: 0; }
.terminal-os .vault-filters select { min-width: calc(var(--px) * 112); }
.terminal-os .vault-filters > .button-inverted { height: calc(var(--density-row) + var(--density-pad-block)); min-height: calc(var(--density-row) + var(--density-pad-block)); padding: 0 calc(var(--density-pad-inline) + var(--density-pad-block)); border: var(--px) solid var(--action-fill); border-radius: var(--density-radius); background: var(--action-fill); color: var(--action-label); font-weight: 500; white-space: nowrap; }
.terminal-os .vault-filters > .button-inverted:disabled { opacity: 1; background: var(--surface-selected); border-color: var(--line); color: var(--muted); }
.terminal-os .vault-design :is(input, select) { box-sizing: border-box; min-width: 0; height: calc(var(--density-row) + var(--density-pad-block)); color: var(--ink); background: var(--panel); border: var(--rule); border-color: color-mix(in srgb, var(--line) 86%, var(--ink)); border-radius: var(--density-radius); padding: 0 var(--density-pad-inline); font: inherit; }
.terminal-os .vault-design :is(input, select):focus-visible { outline: calc(var(--density-pad-block) / 2) solid var(--accent); outline-offset: calc(var(--px) * -1); border-color: var(--accent); }
.terminal-os .vault-design select { appearance: none; padding-right: var(--density-row-compact); background-image: linear-gradient(45deg, transparent 50%, var(--muted) 50%), linear-gradient(135deg, var(--muted) 50%, transparent 50%); background-position: calc(100% - var(--px) * 12.48) 50%, calc(100% - var(--px) * 8.32) 50%; background-size: calc(var(--px) * 4.32) calc(var(--px) * 4.32), calc(var(--px) * 4.32) calc(var(--px) * 4.32); background-repeat: no-repeat; }
.terminal-os .vault-design button:disabled { opacity: .45; cursor: var(--cursor-default); }
.terminal-os .vault-table-scroll { max-width: 100%; overflow: auto; }
.terminal-os [data-vault-table] th:first-child { padding-left: var(--density-pad-block); }
.terminal-os [data-vault-table] tbody td:is(:nth-child(5), :nth-child(6)) { color: var(--muted); white-space: nowrap; font-variant-numeric: tabular-nums; }
.terminal-os [data-vault-table] .vault-use-cell { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.terminal-os [data-vault-table] tbody tr:not(.vault-detail-row):not(.vault-new-row) td:last-child { padding-right: var(--density-pad-block); text-align: right; }
.terminal-os [data-vault-table] [data-vault-menu] { width: var(--density-row-compact); height: var(--density-row-compact); color: color-mix(in srgb, var(--ink) 84%, var(--muted)); opacity: 1; }
.terminal-os [data-vault-table] [data-vault-menu]:hover, .terminal-os [data-vault-table] [data-vault-menu]:focus-visible { opacity: 1; background: var(--surface-hover); }
.terminal-os [data-vault-table] tbody tr:hover, .terminal-os [data-vault-table] tr[aria-selected=true] { background: var(--surface-selected); }
.terminal-os [data-vault-table] tbody tr:is(.vault-detail-row, .vault-new-row), .terminal-os [data-vault-table] tbody tr:is(.vault-detail-row, .vault-new-row):hover { background: transparent; }
.terminal-os [data-vault-table] :is(.vault-detail-row, .vault-new-row) > td { padding: 0; border-bottom: 0; }
.terminal-os .vault-expand { display: grid; grid-template-rows: 0fr; transition: grid-template-rows calc(var(--ms) * 200) ease; }
.terminal-os .vault-expand.grown { grid-template-rows: 1fr; }
.terminal-os .vault-expand-clip { min-height: 0; overflow: hidden; }
@media (prefers-reduced-motion: reduce) { .terminal-os .vault-expand { transition: none; } }
.terminal-os .vault-entry { width: 100%; padding: 0; border: 0; background: transparent; color: var(--ink); font: inherit; font-weight: 600; text-align: left; cursor: var(--cursor-pointer); }
.terminal-os .vault-row-actions { position: fixed; right: auto; width: calc(var(--px) * 144); }
.terminal-os .vault-entry-detail { margin: var(--density-gap) 0; padding: calc(var(--density-gap) * 1.75) calc(var(--density-gap) * 2); border: var(--rule); border-radius: var(--density-radius); background: var(--paper); min-width: 0; text-align: left; }
.terminal-os .vault-entry-detail h2 { margin: 0 0 var(--density-gap); font: inherit; font-weight: 600; color: var(--ink); text-align: left; overflow-wrap: anywhere; }
.terminal-os .vault-entry-detail dl, .terminal-os .vault-delete-confirm dl { max-width: none; margin: 0 0 var(--density-gap); }
.terminal-os .vault-delete-confirm { margin-top: calc(var(--density-gap) * 1.5); border-top: var(--rule); padding-top: calc(var(--density-gap) * 1.5); }
.terminal-os .vault-delete-confirm p { margin: 0 0 var(--density-gap); font-weight: 500; }
.terminal-os .vault-entry-detail dl > div, .terminal-os .vault-delete-confirm dl > div { display: grid; grid-template-columns: calc(var(--px) * 136) minmax(0, 1fr); align-items: center; gap: var(--density-gap); min-height: var(--density-row); padding: var(--density-pad-block) 0; border-bottom: var(--rule); }
.terminal-os .vault-entry-detail dl > div:last-child, .terminal-os .vault-delete-confirm dl > div:last-child { border-bottom: 0; }
.terminal-os .vault-entry-detail dt, .terminal-os .vault-delete-confirm dt { color: var(--muted); }
.terminal-os .vault-entry-detail dd, .terminal-os .vault-delete-confirm dd { margin: 0; display: flex; flex-wrap: wrap; align-items: center; gap: var(--density-gap); line-height: 1.45; overflow-wrap: anywhere; }
.terminal-os .vault-entry-detail .vault-use-value { display: block; min-width: 0; max-width: 100%; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.terminal-os .vault-secret-line { display: grid; grid-template-columns: minmax(0, 1fr) var(--density-row-compact) repeat(4, auto); grid-template-rows: auto; min-width: 0; align-items: center; gap: var(--density-pad-block) var(--density-gap); padding-top: calc(var(--density-gap) * 1.25); border-top: var(--rule); text-align: left; }
.terminal-os .vault-secret-line[data-vault-editing="true"] { grid-template-columns: minmax(0, 1fr) repeat(3, auto); }
.terminal-os .vault-secret-line[data-vault-username-row] { grid-template-columns: minmax(0, 1fr) auto; padding-bottom: calc(var(--density-gap) * 1.25); }
.terminal-os .vault-secret-line > label { color: var(--muted); grid-column: 1 / -1; text-align: left; }
.terminal-os .vault-secret-line > button:not(.vault-reveal) { height: var(--density-row-compact); min-height: var(--density-row-compact); padding: 0 calc(var(--density-pad-inline) + var(--density-pad-block)); border-radius: var(--density-radius); white-space: nowrap; font-weight: 500; }
.terminal-os .vault-secret-line > :is([data-vault-copy], [data-vault-copy-username]) { background: var(--action-fill); border: var(--px) solid var(--action-fill); color: var(--action-label); }
.terminal-os .vault-entry-detail :is(.vault-change-use, [data-vault-activity], [data-vault-replace]) { background: transparent; border: var(--rule); border-color: color-mix(in srgb, var(--line) 86%, var(--ink)); color: var(--ink); font-weight: 500; }
.terminal-os .vault-entry-detail :is(.vault-change-use, [data-vault-activity], [data-vault-replace]):hover:not(:disabled) { background: var(--surface-hover); }
.terminal-os .vault-value-field { flex: 1 1 calc(var(--px) * 144); min-width: 0; min-height: var(--density-row-compact); display: flex; align-items: center; }
.terminal-os .vault-value-field > input { width: 100%; height: var(--density-row-compact); }
.terminal-os .vault-value-field input.ui-input.ui-input.ui-input[readonly], .terminal-os .vault-value-field input[readonly] { border: var(--rule); background: var(--panel); padding-inline: var(--density-pad-inline); color: var(--ink); font-family: var(--font-mono); }
.terminal-os .vault-entry-actions { display: flex; gap: var(--density-gap); align-items: center; margin-top: calc(var(--density-gap) * 1.5); }
.terminal-os .agent-option-choice.vault-danger { color: var(--danger); }
.terminal-os .workflow-settings .vault-danger { color: var(--danger); height: var(--density-row-compact); min-height: var(--density-row-compact); border-radius: var(--density-radius); padding: 0 calc(var(--density-pad-inline) + var(--density-pad-block)); font-weight: 500 !important; }
.terminal-os .vault-activity-popup .app-popup-body { max-height: min(60vh, calc(var(--px) * 416)); overflow: auto; }
.terminal-os [data-vault-value-activity] table { min-width: 0; }
.terminal-os .vault-empty { color: var(--muted); padding: calc(var(--density-gap) * 1.5); }
.terminal-os .vault-action-notice { color: var(--danger); padding: 0 calc(var(--density-gap) * 1.5); line-height: 1.5; }
.terminal-os .vault-window-toolbar { display: flex; flex: 0 0 auto; flex-wrap: wrap; justify-content: flex-start; align-items: center; min-height: calc(var(--density-row) + var(--density-gap)); gap: var(--density-pad-block) var(--density-gap); padding: var(--density-pad-block) calc(var(--density-gap) + var(--density-pad-block)); border-bottom: var(--rule); }
.terminal-os .vault-state { display: inline-flex; gap: var(--density-gap); align-items: baseline; min-width: 0; max-width: 100%; overflow: hidden; white-space: nowrap; color: var(--muted); }
.terminal-os .vault-state > strong { color: var(--ink); font-weight: 600; }
.terminal-os .vault-lease { min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.terminal-os .vault-window-body { display: flex; flex-direction: column; height: 100%; min-height: 0; }
.terminal-os .vault-window-body > .vault-design, .terminal-os .vault-window-body > .vault-placeholder { flex: 1; min-height: 0; }
.terminal-os .vault-toolbar-spacer { flex: 1; }
.terminal-os .vault-window-toolbar > :is(.button-secondary, .workflow-settings-button) { height: var(--density-row-compact); min-height: var(--density-row-compact); margin-right: 0; }
.terminal-os .vault-locked-line { max-width: calc(var(--px) * 304); }
.terminal-os .vault-unlock-button { margin-top: var(--density-pad-block); }
.terminal-os .vault-secret-line > .vault-reveal { width: var(--density-row-compact); height: var(--density-row-compact); border: var(--rule); border-color: color-mix(in srgb, var(--line) 86%, var(--ink)); border-radius: var(--density-radius); padding: 0; color: var(--ink); }
/* While a value is replaced, the buttons for the saved one can do nothing: the new field brings its own. */
.terminal-os .vault-secret-line[data-vault-editing="true"] > :is(.vault-reveal, [data-vault-copy], [data-vault-activity]) { display: none; }
.terminal-os .vault-secret-line > .vault-reveal:hover:not(:disabled) { background: var(--surface-hover); }
.terminal-os .vault-reveal > .icon { width: var(--nav-compact-icon-size); height: var(--nav-compact-icon-size); }
.terminal-os [data-vault-reveal] { user-select: none; }
.terminal-os .vault-field-error { color: var(--danger); line-height: 1.45; }
.terminal-os .vault-kind-hint { grid-column: 1 / -1; margin: 0; color: var(--muted); line-height: 1.5; }
.terminal-os .vault-use-edit { max-width: none; margin-bottom: var(--density-gap); }
.terminal-os .vault-change-use { margin-left: var(--density-pad-block); height: calc(var(--density-row-compact) - var(--density-pad-block)); min-height: 0; padding: 0 var(--density-pad-inline); border-radius: var(--density-radius); }
.terminal-os .vault-phone-meta { display: none; }
.terminal-os .vault-new-form { display: grid; grid-template-columns: repeat(3, minmax(0, 1fr)); gap: calc(var(--density-gap) * 1.75) calc(var(--density-gap) * 1.5); margin: var(--density-gap) 0; padding: calc(var(--density-gap) * 1.75) calc(var(--density-gap) * 2); border: var(--rule); border-radius: var(--density-radius); background: var(--paper); text-align: left; }
.terminal-os .vault-new-form label, .terminal-os .vault-new-form .vault-new-field { display: grid; align-content: start; gap: var(--density-pad-block); color: var(--muted); font-weight: 500; text-align: left; }
.terminal-os .vault-new-value { grid-column: span 2; }
.terminal-os .vault-new-form .card-note { grid-column: span 2; align-self: end; margin: 0; }
.terminal-os .vault-new-actions { display: flex; align-items: flex-end; justify-content: flex-end; gap: var(--density-gap); }
.terminal-os .vault-new-actions > button { height: calc(var(--density-row) + var(--density-pad-block)); min-height: calc(var(--density-row) + var(--density-pad-block)); padding: 0 calc(var(--density-pad-inline) + var(--density-pad-block)); border-radius: var(--density-radius); font-weight: 500; }
.terminal-os .vault-new-actions > [data-vault-create-save] { background: var(--action-fill); border-color: var(--action-fill); color: var(--action-label); }
.terminal-os .vault-new-actions > [data-vault-create-save]:hover:not(:disabled) { opacity: .9; }
.terminal-os .vault-new-actions > button:last-child { padding-inline: var(--density-pad-inline); margin-right: calc(var(--density-pad-inline) * -1); border-color: transparent; background: transparent; color: var(--muted); }
.terminal-os .vault-new-actions > button:last-child:hover:not(:disabled) { background: var(--surface-hover); color: var(--ink); }
.terminal-os .vault-new-form .vault-action-notice { grid-column: 1 / -1; }
@container (max-width: 704px) {
  .terminal-os .vault-credentials-page :is(.vault-table-scroll, .inventory-table-scroll), .terminal-os [data-vault-table], .terminal-os [data-vault-table] > tbody { display: block; min-width: 0; overflow: visible; }
  .terminal-os [data-vault-table] > thead { display: none; }
  .terminal-os [data-vault-table] > tbody > tr { display: flex; align-items: center; border-bottom: var(--rule); }
  .terminal-os [data-vault-table] > tbody > tr[aria-selected=true] { border-radius: var(--density-radius); border-bottom-color: transparent; }
  .terminal-os [data-vault-table] > tbody > tr > th { flex: 1; min-width: 0; width: auto; padding-left: var(--density-pad-inline); border: 0; }
  .terminal-os [data-vault-table] > tbody > tr > td { display: none; }
  .terminal-os [data-vault-table] > tbody > tr > td:last-child { display: block; border: 0; }
  .terminal-os [data-vault-table] > tbody > .vault-new-row, .terminal-os [data-vault-table] > tbody > tr.vault-detail-row { display: block; border-bottom: 0; }
  .terminal-os [data-vault-table] > tbody > tr.vault-detail-row > td, .terminal-os [data-vault-table] > tbody > .vault-new-row > td { display: block; }
  .terminal-os .vault-phone-meta { display: block; color: var(--muted); font-weight: 400; margin-top: calc(var(--density-pad-block) / 2); overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .terminal-os [data-vault-table] [data-vault-menu] { position: relative; }
  .terminal-os [data-vault-table] [data-vault-menu]::after { content: ""; position: absolute; inset: calc(var(--density-pad-block) * -1); }
  .terminal-os .vault-entry-detail .vault-change-use { margin-left: auto; }
  .terminal-os .vault-new-form { grid-template-columns: 1fr; }
  .terminal-os .vault-new-value { grid-column: auto; }
  .terminal-os .vault-new-actions > [data-vault-generate] { margin-right: auto; order: 1; }
  .terminal-os .vault-new-actions > button:last-child { margin-right: 0; order: 2; }
  .terminal-os .vault-new-actions > [data-vault-create-save] { order: 3; }
  .terminal-os .vault-secret-line { grid-template-columns: minmax(0, 1fr) var(--density-row-compact) repeat(4, auto); gap: var(--density-pad-block); }
  .terminal-os .vault-secret-line[data-vault-editing="true"] { grid-template-columns: minmax(0, 1fr) repeat(3, auto); }
  .terminal-os .vault-secret-line[data-vault-username-row] { grid-template-columns: minmax(0, 1fr) auto; }
  .terminal-os .vault-secret-line > button:not(.vault-reveal) { padding-inline: var(--density-pad-inline); }
}
@container (max-width: 560px) {
  .terminal-os .vault-credentials-page { padding-inline: var(--density-gap); }
  .terminal-os .vault-filters { flex-wrap: wrap; padding-block: var(--density-gap); }
  .terminal-os .vault-entry-detail dl > div, .terminal-os .vault-delete-confirm dl > div { grid-template-columns: calc(var(--px) * 104) minmax(0, 1fr); }
  .terminal-os .vault-secret-line { display: flex; flex-wrap: wrap; align-items: center; gap: var(--density-gap); }
  .terminal-os .vault-secret-line > label { flex: 1 0 100%; }
  .terminal-os .vault-secret-line > .vault-value-field { flex: 1 1 calc(100% - var(--density-row-compact) - var(--density-gap)); min-width: 0; }
  .terminal-os .vault-secret-line > .vault-reveal { flex: 0 0 var(--density-row-compact); }
  .terminal-os .vault-secret-line > button:not(.vault-reveal) { flex: 1 1 auto; justify-content: center; padding-inline: var(--density-pad-inline); }
  .terminal-os .vault-secret-line[data-vault-username-row] { display: grid; grid-template-columns: minmax(0, 1fr) auto; }
}
@media (max-width: 700px) {
  .terminal-os .vault-window-body[data-cached-window=vault] { box-sizing: border-box; }
  .terminal-os [data-vault-table] > tbody > tr:not(.vault-detail-row):not(.vault-new-row) { content-visibility: auto; contain-intrinsic-size: auto var(--touch-target); }
  .terminal-os .vault-window-toolbar[data-has-unlock-at-start="true"] { gap: var(--density-gap); padding-block: var(--density-gap); }
  .terminal-os .vault-window-toolbar[data-has-unlock-at-start="true"] .vault-state { flex: 1 0 100%; }
  .terminal-os .vault-window-toolbar[data-has-unlock-at-start="true"] .vault-toolbar-spacer { display: none; }
  .terminal-os .vault-window-toolbar[data-has-unlock-at-start="true"] [data-vault-lock] { margin-left: auto; }
  .terminal-os .vault-window-toolbar > :is(.button-secondary, .workflow-settings-button, .button-inverted) { min-width: var(--touch-target); min-height: var(--touch-target); height: auto; }
  .terminal-os .vault-filters > .button-inverted, .terminal-os .vault-design :is(input, select) { min-height: var(--touch-target); height: var(--touch-target); }
  .terminal-os [data-vault-table] [data-vault-menu] { width: var(--touch-target); height: var(--touch-target); min-width: var(--touch-target); min-height: var(--touch-target); }
  .terminal-os .vault-phone-detail .vault-new-form { grid-template-columns: minmax(0, 1fr); }
  .terminal-os .vault-phone-detail .vault-new-form > * { grid-column: 1; }
  .terminal-os .vault-phone-detail .vault-secret-line { display: flex; flex-wrap: wrap; }
  .terminal-os .vault-phone-detail .vault-secret-line[data-vault-username-row] { display: grid; grid-template-columns: minmax(0, 1fr) auto; }
  .terminal-os .vault-phone-detail .vault-secret-line > .vault-value-field { flex: 1 1 calc(100% - var(--touch-target) - var(--density-gap)); min-height: var(--touch-target); }
  .terminal-os .vault-phone-detail .vault-secret-line[data-vault-editing="true"] > .vault-value-field { flex-basis: 100%; }
  .terminal-os .vault-phone-detail .vault-secret-line > .vault-value-field > input { min-width: 0; flex: 1 1 100%; height: var(--touch-target); }
  .terminal-os .vault-phone-detail :is(input.ui-input.ui-input.ui-input, select.ui-select.ui-select, button.button-inverted.button-inverted, button.button-secondary.button-secondary, button.button-danger.button-danger, button.button-ghost.button-ghost, input, select, button), .terminal-os .vault-entry, .terminal-os .vault-secret-line > :is(button.button-inverted.button-inverted, button.button-secondary.button-secondary, button:not(.vault-reveal)), .terminal-os .vault-new-actions > :is(button.button-inverted.button-inverted, button.button-secondary.button-secondary, button) { min-height: var(--touch-target); height: auto; }
  .terminal-os .vault-secret-line > .vault-reveal { flex: 0 0 var(--touch-target); width: var(--touch-target); height: var(--touch-target); }
}
`
