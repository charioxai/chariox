// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { promptBarStyles } from "./prompt-bar-styles.js"

// Light skins invert ink/panel; dark skins choose a palette fill and base label.
// Canonical standalone button, form control, tab and status primitives shared across terminal-os.
// Repeated class selectors raise specificity to beat scoped element resets (e.g. .workflow-inspector button, .ap-preview-actions button, .workflow-settings input).
// Every control answers a press at once, whatever its action takes (`data-pressed` is a finger's press, press-feedback.ts): the shade lies over the control's own surface, so no control needs a
// pressed rule of its own and none changes size. It must win over each control's own and hover surface. A field takes it as an inner shadow:
// its background may hold the arrow of a select.
export const buttonStyles = `
.terminal-os :is(button, summary, a[href], [role="button"], [role="menuitem"], [role="menuitemradio"], [role="menuitemcheckbox"], [role="option"], [role="tab"], [role="switch"], [role="row"][tabindex]):is(:active, [data-pressed]):not(:disabled, [aria-disabled="true"], :has(:is(button, a[href], [role="button"]):active)) { background-image: linear-gradient(var(--press-shade), var(--press-shade)) !important; }
.terminal-os :is(input, textarea, select)[data-pressed]:not(:disabled) { box-shadow: var(--press-shade-inset) !important; }
.terminal-os .button-inverted.button-inverted { display: inline-flex; flex: 0 0 auto; align-items: center; justify-content: center; gap: calc(var(--px) * 6); height: calc(var(--px) * 28); min-height: calc(var(--px) * 28); padding: calc(var(--px) * 4) calc(var(--px) * 10); border: var(--px) solid transparent; border-radius: var(--density-radius); background: var(--action-fill); color: var(--action-label); font: inherit; font-weight: 500 !important; line-height: 1.43; text-decoration: none; white-space: nowrap; cursor: var(--cursor-pointer); }
.terminal-os .button-inverted.button-inverted:hover:not(:disabled) { background: color-mix(in srgb, var(--action-fill) 92%, var(--action-label)); }
.terminal-os .button-inverted.button-inverted:active:not(:disabled) { background: color-mix(in srgb, var(--action-fill) 84%, var(--action-label)); }
.terminal-os .button-inverted.button-inverted:focus-visible { outline: calc(var(--px) * 2) solid var(--action-fill); outline-offset: calc(var(--px) * 2); }
.terminal-os .button-inverted.button-inverted:disabled { opacity: .45; cursor: var(--cursor-default); }
.terminal-os .button-inverted .kernel-status-dot { margin: 0; color: inherit; }
.terminal-os .button-secondary.button-secondary, .terminal-os .button-danger.button-danger, .terminal-os .button-ghost.button-ghost { display: inline-flex; flex: 0 0 auto; align-items: center; justify-content: center; gap: calc(var(--px) * 6); height: calc(var(--px) * 28); min-height: calc(var(--px) * 28); padding: calc(var(--px) * 4) calc(var(--px) * 10); border: var(--rule); border-color: color-mix(in srgb, var(--line) 84%, var(--ink)); border-radius: var(--density-radius); background: var(--panel); color: var(--ink); font: inherit; font-weight: 500; line-height: 1.43; text-decoration: none; white-space: nowrap; cursor: var(--cursor-pointer); }
.terminal-os .button-secondary.button-secondary:hover:not(:disabled) { background: var(--surface-hover); }
.terminal-os .button-secondary.button-secondary[aria-pressed="true"] { background: var(--surface-selected); border-color: var(--ink); }
.terminal-os .button-ghost.button-ghost { border-color: transparent; background: transparent; color: var(--muted); }
.terminal-os .button-ghost.button-ghost:hover:not(:disabled) { background: var(--surface-hover); color: var(--ink); }
.terminal-os .button-ghost.button-ghost[aria-pressed="true"] { background: var(--surface-selected); color: var(--ink); }
.terminal-os .button-danger.button-danger { border-color: color-mix(in srgb, var(--danger) 42%, transparent); background: var(--panel); color: var(--danger); }
.terminal-os .button-danger.button-danger:hover:not(:disabled) { background: color-mix(in srgb, var(--danger) 10%, var(--panel)); border-color: var(--danger); }
.terminal-os .button-danger.button-danger[data-solid="true"] { border-color: transparent; background: var(--danger-fill); color: var(--danger-label); font-weight: 500 !important; }
.terminal-os .button-danger.button-danger[data-solid="true"]:hover:not(:disabled) { border-color: transparent; background: color-mix(in srgb, var(--danger-fill) 86%, var(--danger-label)); }
.terminal-os .button-success.button-success { border-color: color-mix(in srgb, var(--status-idle) 42%, transparent); background: var(--panel); color: var(--status-idle); }
.terminal-os .button-success.button-success:hover:not(:disabled) { background: color-mix(in srgb, var(--status-idle) 10%, var(--panel)); border-color: var(--status-idle); }
.terminal-os .button-success.button-success[data-solid="true"] { border-color: transparent; background: var(--status-idle); color: var(--action-label); font-weight: 500 !important; }
.terminal-os .button-success.button-success[data-solid="true"]:hover:not(:disabled) { border-color: transparent; background: color-mix(in srgb, var(--status-idle) 88%, var(--ink)); }
.terminal-os :is(.button-secondary.button-secondary, .button-danger.button-danger, .button-success.button-success, .button-ghost.button-ghost):focus-visible { outline: calc(var(--px) * 2) solid var(--pane-focus-border); outline-offset: calc(var(--px) * 2); }
.terminal-os :is(.button-secondary.button-secondary, .button-danger.button-danger, .button-success.button-success, .button-ghost.button-ghost):disabled { opacity: .45; cursor: var(--cursor-default); }
.terminal-os :is(.button-inverted, .button-secondary, .button-danger, .button-success, .button-ghost).button-compact.button-compact { height: calc(var(--density-row-compact) - var(--density-pad-block) / 2); min-height: calc(var(--density-row-compact) - var(--density-pad-block) / 2); padding: 0 var(--density-pad-inline); gap: var(--density-pad-block); }
.terminal-os :is(.button-inverted, .button-secondary, .button-danger, .button-success, .button-ghost) .icon { width: calc(var(--px) * 13); height: calc(var(--px) * 13); flex: none; }
.terminal-os .ap-preview-actions .window-action { padding: 0; border: 0; border-radius: var(--density-radius); background: transparent; color: var(--muted); }
.terminal-os .ap-preview-actions .window-action:hover { background: var(--surface-hover); color: var(--ink); }
.terminal-os .dialog-actions { display: flex; flex-wrap: wrap; align-items: center; justify-content: flex-end; gap: calc(var(--px) * 8); padding-top: calc(var(--px) * 8); }
.terminal-os .dialog-actions-lead { margin-right: auto; }
.terminal-os [data-interaction-detail] .dialog-actions { position: sticky; bottom: 0; z-index: var(--z-lifted); background: var(--paper); }
.terminal-os .ui-input, .terminal-os .ui-select, .terminal-os .ui-textarea { width: 100%; min-width: 0; }
.terminal-os .ui-input.ui-input.ui-input, .terminal-os .ui-select.ui-select, .terminal-os .ui-textarea.ui-textarea { min-height: calc(var(--px) * 28); padding: calc(var(--px) * 4) calc(var(--px) * 8); border: var(--rule); border-color: color-mix(in srgb, var(--line) 84%, var(--ink)); border-radius: var(--density-radius); background: var(--paper); color: var(--ink); font: inherit; line-height: 1.43; }
.terminal-os :is(.ui-input, .ui-textarea)::placeholder { color: var(--muted); }
.terminal-os .secret-key-field { display: flex; align-items: center; gap: var(--density-pad-block); width: 100%; min-width: 0; }
.terminal-os .secret-key-field > .ui-input.ui-input.ui-input.secret-key-input { flex: 1 1 0; min-width: 0; font-family: var(--font-mono); }
.terminal-os .secret-key-icon-btn { flex: 0 0 auto; width: calc(var(--px) * 28); height: calc(var(--px) * 28); display: inline-grid; place-items: center; padding: 0; border: var(--rule); border-color: color-mix(in srgb, var(--line) 84%, var(--ink)); border-radius: var(--density-radius); background: var(--panel); color: var(--ink); cursor: var(--cursor-pointer); }
.terminal-os .secret-key-icon-btn:hover:not(:disabled) { background: var(--surface-hover); }
.terminal-os .secret-key-icon-btn:disabled { opacity: .45; cursor: var(--cursor-default); }
.terminal-os .secret-key-paste { min-width: calc(var(--px) * 76); }
/* Offer Paste once: when the phone in-app keyboard is open, its strip owns Paste. */
.terminal-os .shell[data-inapp-keyboard="true"] .secret-key-paste.button-secondary.button-secondary,
dialog.ds-modal[data-phone-kbd-open="true"] .secret-key-paste.button-secondary.button-secondary { display: none; }
@media (max-width: 700px) {
  .terminal-os .secret-key-field { flex-wrap: wrap; gap: var(--density-pad-block); }
  .terminal-os .secret-key-field > .ui-input.ui-input.ui-input.secret-key-input { flex: 1 0 100%; min-height: var(--touch-target); height: var(--touch-target); }
  .terminal-os .secret-key-icon-btn { width: var(--touch-target); height: var(--touch-target); min-width: var(--touch-target); min-height: var(--touch-target); }
  .terminal-os .secret-key-paste.button-secondary.button-secondary { min-height: var(--touch-target); height: var(--touch-target); min-width: calc(var(--px) * 84); padding-inline: var(--density-pad-inline); }
  .terminal-os .button-inverted.button-inverted,
  .terminal-os .button-danger.button-danger,
  .terminal-os :is(.button-inverted, .button-danger).button-compact.button-compact { height: auto; min-height: var(--touch-target); }
}
.terminal-os .ui-input.ui-input.ui-input.ui-input-compact, .terminal-os .ui-select.ui-select.ui-select-compact { min-height: calc(var(--px) * 24); padding: calc(var(--px) * 2) calc(var(--px) * 7); }
.terminal-os .ui-textarea.ui-textarea { min-height: calc(var(--px) * 68); resize: vertical; }
.terminal-os :is(.ui-input.ui-input.ui-input, .ui-select.ui-select, .ui-textarea.ui-textarea):focus-visible { outline: calc(var(--px) * 2) solid var(--pane-focus-border); outline-offset: var(--px); }
.terminal-os :is(.ui-input.ui-input.ui-input, .ui-select.ui-select, .ui-textarea.ui-textarea):disabled { opacity: .5; cursor: var(--cursor-default); }
.terminal-os .view-tabs { display: flex; flex: none; align-items: center; gap: var(--density-pad-block); padding: calc(var(--density-pad-block) * 1.5) calc(var(--density-gap) + var(--density-pad-block)); border-bottom: var(--rule); }
.terminal-os .view-tab { display: inline-flex; align-items: center; gap: calc(var(--px) * 6); height: calc(var(--px) * 26); padding: 0 calc(var(--px) * 10); border: var(--px) solid transparent; border-radius: var(--density-radius); background: transparent; color: var(--muted); font: inherit; cursor: var(--cursor-pointer); }
.terminal-os .view-tab:hover:not(:disabled) { background: var(--surface-hover); color: var(--ink); }
.terminal-os .view-tab[aria-selected="true"] { background: var(--surface-selected); border-color: color-mix(in srgb, var(--line) 68%, transparent); color: var(--ink); font-weight: 500; }
.terminal-os .view-tab:focus-visible { outline: calc(var(--px) * 2) solid var(--pane-focus-border); outline-offset: var(--px); }
.terminal-os .status-row { display: flex; align-items: center; gap: var(--density-gap); min-height: var(--density-row-compact); padding: var(--density-pad-block) var(--density-pad-inline); border-radius: var(--density-radius); color: var(--ink); }
.terminal-os .status-row > .icon { width: var(--nav-compact-icon-size); height: var(--nav-compact-icon-size); flex: none; color: var(--muted); }
.terminal-os .status-row-actions { display: inline-flex; align-items: center; gap: calc(var(--px) * 6); margin-left: auto; flex: none; }
.terminal-os .command-search .icon { width: calc(var(--px) * 14); height: calc(var(--px) * 14); flex: none; color: var(--muted); }
.terminal-os .settings-inline-add { display: grid; grid-template-columns: minmax(0, 1fr) auto; align-items: end; gap: var(--density-gap); }
.terminal-os .settings-inline-add .work-editor-field { margin: 0; min-width: 0; }
.terminal-os .settings-inline-add :is(input,button) { min-height: var(--touch-target); }
.terminal-os .choice-row-chevron { width: calc(var(--px) * 12); height: calc(var(--px) * 12); flex: none; color: var(--muted); }
.terminal-os .nav-row:disabled:not([data-setting-loading]) { opacity: .45; cursor: var(--cursor-default); }
.terminal-os .nav-row[data-setting-loading]:disabled { cursor: var(--cursor-default); }
.terminal-os .menu-status-note { margin: 0; padding: calc(var(--px) * 6) calc(var(--px) * 8); color: var(--muted); }
.terminal-os .mini-avatar { display: inline-grid; place-items: center; width: calc(var(--px) * 20); height: calc(var(--px) * 20); flex: none; border-radius: 50%; background: var(--accent-soft); color: var(--accent); }
.terminal-os .room-setup-row-actions { grid-column: 3 / -1; display: flex; flex-wrap: wrap; align-items: center; justify-content: space-between; gap: calc(var(--px) * 8); min-width: 0; }
.terminal-os [data-room-invite] { display: flex; flex-direction: column; gap: calc(var(--px) * 12); }
.terminal-os [data-room-invite] .room-setup-list { margin: 0; }
.terminal-os [data-room-invite] .room-setup-row { padding-inline: calc(var(--px) * 8); }
.terminal-os [data-room-invite] .room-setup-row input:not([type="checkbox"]) { grid-column: 3 / -1; }
.terminal-os [data-room-invite] .room-invite-access { align-items: start; cursor: var(--cursor-default); }
.terminal-os [data-room-invite] .room-invite-access > .icon { margin-top: calc(var(--px) * 9); }
.terminal-os [data-room-invite] .room-invite-access .room-setup-label { padding-top: calc(var(--px) * 9); }
.terminal-os [data-room-invite] .agent-option-choices { grid-column: 3 / -1; padding: calc(var(--px) * 4) 0; gap: calc(var(--px) * 2); }
.terminal-os [data-room-invite] .agent-option-choice { display: grid; line-height: 1.45; grid-template-columns: calc(var(--px) * 96) 1fr; gap: calc(var(--px) * 12); align-items: start; color: var(--ink); }
.terminal-os [data-room-invite] .agent-option-choice:disabled { color: var(--muted); cursor: var(--cursor-default); }
.terminal-os [data-room-invite] .agent-option-choice > span { display: block; }
.terminal-os .room-history-view { min-width: 0; overflow-y: auto; padding: calc(var(--px) * 12); display: grid; gap: calc(var(--px) * 10); align-content: start; }
.terminal-os .room-history-list { display: grid; min-width: 0; gap: calc(var(--px) * 8); }
.terminal-os .room-history-card { display: grid; min-width: 0; gap: var(--density-pad-block); padding: calc(var(--density-pad-inline) + var(--density-pad-block) / 2) calc(var(--density-gap) + var(--density-pad-block)); border: var(--rule); border-radius: var(--density-radius); background: var(--panel); }
.terminal-os .room-history-card > header { display: flex; flex-wrap: wrap; align-items: baseline; justify-content: space-between; gap: var(--density-pad-block) var(--density-gap); min-width: 0; }
.terminal-os .room-history-card > header > span { display: flex; flex: 1 1 auto; min-width: 0; flex-direction: column; gap: var(--px); }
.terminal-os .room-history-card strong { font-weight: 600; color: var(--ink); overflow-wrap: anywhere; }
.terminal-os .room-history-card small { font-weight: 400; overflow-wrap: anywhere; }
.terminal-os .room-history-card small, .terminal-os .room-history-card time { color: var(--muted); }
.terminal-os .room-history-card time { flex: 0 1 auto; min-width: 0; max-width: 100%; overflow-wrap: anywhere; font-variant-numeric: tabular-nums; }
.terminal-os .room-history-card p { margin: calc(var(--px) * 4) 0 0; min-width: 0; overflow-wrap: anywhere; }
.terminal-os .pane-operation-status { display: flex; flex: none; max-height: 60%; overflow-y: auto; overflow-wrap: anywhere; flex-wrap: wrap; align-items: center; gap: var(--density-gap); padding: var(--density-gap) calc(var(--density-gap) + var(--density-pad-block)); border-top: var(--rule); background: var(--pane-surface); }
.terminal-os .pane-operation-status form { display: flex; align-items: center; gap: calc(var(--px) * 6); flex: 1 1 calc(var(--px) * 180); min-width: 0; }
.terminal-os .apply-to-all-machines-row { display: flex; flex-wrap: wrap; align-items: center; gap: var(--density-gap); justify-content: flex-end; padding: var(--density-pad-block) 0; }
.terminal-os .machine-settings-rows > .nav-row { padding-inline-start: calc(3 * var(--px)); }
.terminal-os .machine-rename-row { position: relative; }
.terminal-os .machine-rename-row > .room-name-form { position: absolute; inset: 0; display: flex; }
.terminal-os .machine-rename-row > .room-name-form > input { flex: 1 1 auto; height: 100%; min-width: 0; }
.terminal-os .machine-rename-row > button[aria-hidden="true"] { visibility: hidden; }
.terminal-os .settings-kernel:is(.selected, :hover) { border-radius: calc(var(--density-radius) - var(--density-pad-block) / 2); background: var(--surface-hover); }
.terminal-os .settings-kernel.selected { background: var(--surface-selected); }
.terminal-os .settings-kernel > .agent-option-choice:is(.selected, :hover) { background: transparent; }
.terminal-os .settings-kernel > .agent-option-choice.selected::after { content: none; }
.terminal-os .settings-kernel > .machine-row-edit { position: static; flex: 0 0 auto; width: var(--density-row-compact); height: var(--density-row-compact); color: var(--ink); opacity: 1; pointer-events: auto; transform: none; }
.terminal-os :is(.machine-row-edit, .machine-chip-warning) > .icon { width: var(--nav-compact-icon-size); height: var(--nav-compact-icon-size); }
` + promptBarStyles
