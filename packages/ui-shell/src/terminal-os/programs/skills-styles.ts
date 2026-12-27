// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The Skills window's layout. It reuses the Vault page's inputs and the Environment window's buttons; only the rows, panels and forms are new.
export const skillsStyles = `
.terminal-os .skills-design { container-name: skills; }
.terminal-os .settings-kernel-program .vault-design { background: transparent; }
.terminal-os .skills-design .view-tabs { padding: calc(var(--density-pad-block) * 1.5) calc(var(--density-gap) * 2); gap: var(--density-gap); }
.terminal-os .settings-kernel-program .skills-design .view-tabs, .terminal-os .settings-kernel-program .view-tabs { padding: var(--density-pad-block) 0; gap: var(--density-gap); }
.terminal-os .settings-kernel-program .skills-page { padding-inline: 0; }
.terminal-os .skills-tablist { display: flex; align-items: center; gap: var(--density-pad-block); }
.terminal-os .skills-tools { margin-left: auto; display: flex; gap: var(--density-gap); }
.terminal-os .skills-add { gap: var(--density-pad-block); }
.terminal-os .skills-add .icon { width: var(--nav-compact-icon-size); height: var(--nav-compact-icon-size); }
.terminal-os .skills-page { flex: 1; min-height: 0; overflow: auto; padding: calc(var(--density-gap) * 1.5) calc(var(--density-gap) * 2) calc(var(--density-gap) * 2.5); max-width: none; }
.terminal-os .skills-button { display: inline-flex; align-items: center; justify-content: center; height: var(--density-row-compact); padding: 0 calc(var(--density-pad-inline) + var(--density-pad-block) / 2); border: var(--rule); border-color: color-mix(in srgb, var(--line) 86%, var(--ink)); border-radius: var(--density-radius); background: transparent; color: var(--ink); font: inherit; font-weight: 500; cursor: var(--cursor-pointer); }
.terminal-os .skills-button:hover:not(:disabled) { background: var(--surface-hover); }
.terminal-os .skills-button:disabled { opacity: .45; cursor: var(--cursor-default); }
.terminal-os .skills-design :is(input, select, textarea) { box-sizing: border-box; min-width: 0; color: var(--ink); background: var(--panel); border: var(--rule); border-color: color-mix(in srgb, var(--line) 86%, var(--ink)); border-radius: var(--density-radius); padding: var(--density-pad-block) var(--density-pad-inline); font: inherit; }
.terminal-os .skills-design :is(input, select, textarea):focus-visible { outline: calc(var(--density-pad-block) / 2) solid var(--accent); outline-offset: -1px; border-color: var(--accent); }
.terminal-os .skills-design select { appearance: none; padding-right: calc(var(--px) * 26.4); background-image: linear-gradient(45deg, transparent 50%, var(--muted) 50%), linear-gradient(135deg, var(--muted) 50%, transparent 50%); background-position: calc(100% - var(--px) * 11.52) 50%, calc(100% - var(--px) * 7.36) 50%; background-size: calc(var(--px) * 4.16) calc(var(--px) * 4.16), calc(var(--px) * 4.16) calc(var(--px) * 4.16); background-repeat: no-repeat; }
.terminal-os .skills-design textarea { resize: none; }
.terminal-os .skills-form, .terminal-os .skills-panel { display: flex; flex-direction: column; gap: var(--density-gap); margin-bottom: calc(var(--density-gap) * 2); padding: calc(var(--density-gap) * 1.75) calc(var(--density-gap) * 2); border: var(--rule); border-radius: var(--density-radius); background: var(--paper); }
.terminal-os .skills-inline { flex-direction: row; align-items: center; }
.terminal-os .skills-detail-head { display: flex; flex-wrap: wrap; align-items: baseline; gap: var(--density-gap); }
.terminal-os .skills-form-title, .terminal-os .skills-detail-head strong, .terminal-os .skills-group-head strong { font-weight: 600; color: var(--ink); }
.terminal-os .skills-form-actions { display: flex; flex-wrap: wrap; justify-content: flex-end; gap: var(--density-gap); align-items: center; margin-top: var(--density-pad-block); }
.terminal-os .skills-form button[type="submit"].skills-button, .terminal-os .skills-form-actions > .skills-button:first-child:not(:only-child) { border-color: var(--action-fill); background: var(--action-fill); color: var(--action-label); }
.terminal-os .skills-form button[type="submit"].skills-button:hover:not(:disabled), .terminal-os .skills-form-actions > .skills-button:first-child:not(:only-child):hover:not(:disabled) { opacity: .9; background: var(--action-fill); }
.terminal-os .skills-note { color: var(--muted); overflow-wrap: anywhere; }
.terminal-os .skills-message { padding: var(--density-gap) 0; color: var(--ink); }
.terminal-os .skills-group { padding: 0; margin-bottom: calc(var(--density-gap) * 2); border: var(--rule); border-radius: var(--density-radius); overflow: hidden; }
.terminal-os .skills-row, .terminal-os .skills-group-head { display: grid; grid-template-columns: minmax(0, 1fr) calc(var(--px) * 104) var(--density-row-compact); align-items: center; gap: calc(var(--density-gap) * 1.25); }
.terminal-os .skills-group-head { padding: var(--density-gap) calc(var(--density-pad-inline) + var(--density-pad-block)); background: color-mix(in srgb, var(--ink) 3%, var(--paper)); }
.terminal-os .skills-title { display: flex; align-items: baseline; gap: var(--density-gap); min-width: 0; }
.terminal-os .skills-count { color: var(--muted); white-space: nowrap; }
.terminal-os .skills-section-title { padding: calc(var(--density-gap) * 1.75) 0 var(--density-pad-block); color: var(--muted); font-weight: 600; }
.terminal-os .skills-state { width: 100%; height: var(--density-row-compact); padding: 0 calc(var(--px) * 26.4) 0 var(--density-pad-inline); }
.terminal-os .skills-state.inherited { color: color-mix(in srgb, var(--ink) 78%, var(--muted)); }
.terminal-os .skills-state-text { color: var(--muted); }
.terminal-os .skills-state-text { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; padding: 0 var(--density-pad-inline); }
.terminal-os .skills-menu { position: fixed; right: auto; width: calc(var(--px) * 168); }
.terminal-os .skills-menu .agent-option-choices + .agent-option-choices { border-top: var(--rule); }
.terminal-os .skills-menu .agent-option-choice { width: 100%; text-align: left; }
.terminal-os .skills-menu .skills-danger { color: var(--danger); }
.terminal-os .skills-group ul, .terminal-os .skills-checks, .terminal-os .skills-actions, .terminal-os .skills-files { list-style: none; margin: 0; padding: 0; }
.terminal-os .skills-row { padding: var(--density-gap) calc(var(--density-pad-inline) + var(--density-pad-block)) var(--density-gap) calc(var(--density-pad-inline) * 2); border-top: var(--rule); transition: background calc(var(--ms) * 120) ease; }
.terminal-os .skills-row:hover { background: var(--surface-hover); }
.terminal-os .skills-row-main { display: grid; grid-template-columns: minmax(calc(var(--px) * 160), calc(var(--px) * 224)) minmax(0, 1fr); align-items: baseline; gap: calc(var(--density-gap) * 1.5); min-width: 0; padding: 0; border: 0; background: transparent; color: inherit; font: inherit; text-align: start; cursor: var(--cursor-pointer); }
.terminal-os .skills-row-main strong { min-width: 0; font-weight: 500; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.terminal-os .skills-row[data-skill-state="off"] :is(.skills-row-main strong, .skills-state) { color: var(--muted); }
.terminal-os .skills-row-main .skills-note { min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.terminal-os .skills-row > .window-action, .terminal-os .skills-group-head > .window-action { width: var(--density-row-compact); height: var(--density-row-compact); color: var(--ink); opacity: .82; }
.terminal-os .skills-row > .window-action:hover:not(:disabled), .terminal-os .skills-group-head > .window-action:hover:not(:disabled) { opacity: 1; background: var(--surface-hover); }
.terminal-os .skills-checks label { display: grid; grid-template-columns: auto 1fr; gap: calc(var(--density-pad-block) / 2) var(--density-gap); }
.terminal-os .skills-body { max-height: calc(var(--px) * 280); overflow: auto; margin: 0; padding: var(--density-gap) calc(var(--density-pad-inline) + var(--density-pad-block) / 2); border: var(--rule); border-radius: var(--density-radius); background: var(--panel); font-family: var(--font-mono); line-height: 1.5; white-space: pre-wrap; overflow-wrap: anywhere; }
.terminal-os .skills-files li small { margin-left: var(--density-gap); color: var(--muted); }
.terminal-os .skills-empty { padding: calc(var(--density-gap) * 3) 0; color: var(--muted); }
@container skills (max-width: 576px) {
  .terminal-os .skills-design .view-tabs { padding: calc(var(--density-pad-block) * 1.5) calc(var(--density-gap) * 1.5); }
  .terminal-os .skills-page { padding: calc(var(--density-gap) * 1.5); }
  .terminal-os .skills-row, .terminal-os .skills-group-head { grid-template-columns: minmax(0, 1fr) calc(var(--px) * 100) var(--density-row-compact); gap: var(--density-gap); padding-inline: var(--density-pad-inline); }
  .terminal-os .skills-row-main { grid-template-columns: minmax(0, 1fr); gap: calc(var(--density-pad-block) / 2); }
  .terminal-os .skills-state-text { text-align: left; padding: 0 var(--density-pad-inline); }
}
@media (max-width: 700px) {
  .terminal-os .skills-tablist > .view-tab {
    min-height: var(--touch-target);
  }
  .terminal-os .skills-design :is(.skills-button, button.button-inverted.button-inverted, button.button-inverted.button-compact.button-compact, button.button-secondary.button-secondary, button.button-secondary.button-compact.button-compact, button.button-danger.button-danger) {
    height: auto;
    min-height: var(--touch-target);
  }
  .terminal-os .skills-design :is(input.ui-input.ui-input.ui-input, input.ui-input.ui-input.ui-input.ui-input-compact, select.ui-select.ui-select, select.ui-select.ui-select.ui-select-compact) {
    height: auto;
    min-height: var(--touch-target);
  }
  .terminal-os .skills-row,
  .terminal-os .skills-group-head {
    grid-template-columns: minmax(0, 1fr) calc(var(--px) * 100) var(--touch-target);
    gap: var(--density-gap);
    padding-inline: var(--density-pad-inline);
  }
  .terminal-os .skills-row-main {
    grid-template-columns: minmax(0, 1fr);
    gap: calc(var(--density-pad-block) / 2);
    min-height: var(--touch-target);
    align-content: center;
  }
  .terminal-os .skills-row > .window-action,
  .terminal-os .skills-group-head > .window-action {
    width: var(--touch-target);
    height: var(--touch-target);
    min-width: var(--touch-target);
    min-height: var(--touch-target);
  }
  .terminal-os .skills-inline {
    flex-wrap: wrap;
  }
  .terminal-os .skills-inline > .ui-input.ui-input.ui-input {
    flex: 1 1 calc(var(--px) * 180);
  }
  .terminal-os .skills-checks label {
    min-height: var(--touch-target);
    align-items: center;
  }
}
`
