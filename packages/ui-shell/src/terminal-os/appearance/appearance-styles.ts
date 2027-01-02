// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Layout of Settings > Appearance and Customize: only placement over the shell's own components.
// Every row (a property, a layout field, the last change, a refused import, Customize's title line) puts its value in one column and its
// trailing button (Reset, Undo, Dismiss, the device toggle) in another, so values and buttons line up on every row of both pages: the value
// slot is a Room panel's width less a gap (172 px), the trailing slot eight gaps (64 px, room for Dismiss). The inline padding lines the
// trailing edge up with the nav rows' chevrons. Loaded with the Settings window, never on the first load.
export const appearanceStyles = `
.terminal-os .appearance-page { container-type: inline-size; }
.terminal-os .theme-card-grid { display: grid; grid-template-columns: repeat(auto-fill, minmax(min(100%, max(calc(var(--density-gap) * 20), calc((100% - var(--density-gap) * 3) / 4))), 1fr)); grid-auto-rows: 1fr; gap: var(--density-gap); }
.terminal-os .theme-card { display: grid; grid-template-rows: calc(var(--density-gap) * 7) minmax(var(--density-row-compact), 1fr); align-items: center; gap: var(--density-pad-inline); padding: var(--density-radius); border: var(--rule); border-radius: var(--density-radius); background: var(--panel); color: var(--ink); font: inherit; text-align: left; }
.terminal-os .theme-card-foot { display: flex; align-items: center; gap: var(--density-pad-block); min-width: 0; }
.terminal-os .theme-card-name { flex: 1 1 auto; min-width: 0; overflow: hidden; font-weight: 500; text-overflow: ellipsis; white-space: nowrap; }
.terminal-os .theme-card-badge { flex: none; color: var(--muted); }
.terminal-os .theme-card-menu { flex: none; display: inline-flex; align-items: center; justify-content: center; width: var(--density-row-compact); height: var(--density-row-compact); padding: 0; border: 0; border-radius: var(--density-radius); background: transparent; color: var(--muted); font: inherit; }
.terminal-os .theme-card-menu:hover { background: var(--surface-hover); color: var(--ink); }
.terminal-os .theme-card-new { border-style: dashed; }
.terminal-os .theme-card-new-preview { display: grid; place-items: center; height: calc(var(--density-gap) * 7); border: var(--rule); border-style: dashed; border-radius: var(--tooltip-pad-block); color: var(--muted); }
.terminal-os .theme-card-inline { display: grid; grid-template-rows: auto auto; align-content: center; gap: var(--density-pad-block); padding: var(--density-radius); border: var(--rule); border-color: var(--accent); border-radius: var(--density-radius); background: var(--surface-selected); }
.terminal-os .theme-card-inline > .ui-input { width: 100%; min-width: 0; box-sizing: border-box; }
.terminal-os .theme-card-inline > .dialog-actions { margin: 0; padding-top: 0; justify-content: flex-end; gap: var(--density-pad-block); }
.terminal-os .theme-card:hover { background: var(--surface-hover); }
.terminal-os .theme-card.selected, .terminal-os .theme-card.selected:hover { border-color: var(--accent); outline: calc(var(--density-pad-block) / 2) solid color-mix(in srgb, var(--accent) 82%, transparent); outline-offset: calc(var(--density-pad-block) / -4); background: var(--surface-selected); }
.terminal-os .theme-preview { display: grid; grid-template-rows: calc(var(--density-gap) + var(--density-pad-block) / 2) minmax(0, 1fr); gap: calc(var(--density-pad-block) * 1.5); height: calc(var(--density-gap) * 7); padding: calc(var(--density-pad-block) * 1.5); border: var(--rule); border-radius: var(--tooltip-pad-block); }
.terminal-os .theme-preview-bar, .terminal-os .theme-preview-pane { border: var(--rule); border-radius: var(--density-pad-block); }
.terminal-os .theme-preview-panes { position: relative; display: grid; grid-template-columns: 1fr 1fr; gap: calc(var(--density-pad-block) * 1.5); }
.terminal-os .theme-preview-pane::before { display: block; width: 55%; height: var(--density-pad-block); margin: calc(var(--density-pad-block) * 1.5); border-radius: calc(var(--density-pad-block) / 2); background: currentColor; opacity: .7; content: ""; }
.terminal-os .theme-preview-pill { position: absolute; right: var(--density-pad-block); bottom: var(--density-pad-block); width: var(--text-fade-width); height: var(--density-radius); border-radius: var(--density-gap); }
.terminal-os .appearance-row { padding-inline: var(--density-pad-inline); }
.terminal-os .appearance-row > .kernel-choice-name { display: grid; gap: calc(var(--density-pad-block) / 2); flex: 1 1 0; min-width: 0; }
.terminal-os .appearance-value { display: flex; flex: 0 0 calc(var(--room-panel-w) - var(--density-gap)); justify-content: flex-end; min-width: 0; }
.terminal-os .appearance-trail { display: flex; flex: 0 0 calc(var(--density-gap) * 8); justify-content: flex-end; }
.terminal-os .appearance-value > .workflow-settings-button, .terminal-os .appearance-value > input { width: 100%; max-width: 100%; box-sizing: border-box; justify-content: flex-start; overflow: hidden; white-space: nowrap; }
.terminal-os .appearance-page .appearance-value > :is(.workflow-settings-button, input:not([type="checkbox"])) { font-variant-numeric: tabular-nums; }
.terminal-os .appearance-value > .workflow-settings-button > span, .terminal-os .appearance-value > .workflow-settings-button > small { min-width: 0; overflow: hidden; text-overflow: ellipsis; }
.terminal-os .appearance-value > .workflow-settings-button > .icon:last-child:not(:first-child) { margin-left: auto; color: var(--muted); }
.terminal-os .appearance-value > .workflow-settings-button > small { color: var(--muted); }
.terminal-os .appearance-page > .nav-row-primary > small { margin-left: auto; font-variant-numeric: tabular-nums; }
.terminal-os .appearance-page > .nav-row-primary > small + .icon:last-child { margin-left: var(--density-pad-inline); }
.terminal-os [data-import-menu] { width: var(--workflow-settings-width); }
@container (max-width: 30em) {
  .terminal-os .appearance-row { flex-wrap: wrap; align-items: center; row-gap: var(--density-pad-block); min-width: 0; max-width: 100%; box-sizing: border-box; }
  .terminal-os .appearance-row:not(.appearance-row-compact):not(.customize-save-as) > .kernel-choice-name { flex: 1 0 100%; }
  .terminal-os .appearance-row > .kernel-choice-name > span, .terminal-os .appearance-row > .kernel-choice-name > small { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .terminal-os .appearance-row:not(.appearance-row-compact) > .appearance-value { flex: 1 1 0; min-width: 0; max-width: 100%; justify-content: flex-start; }
  .terminal-os .appearance-row > .appearance-trail { flex: 0 0 auto; }
  .terminal-os .appearance-row:not(.appearance-row-compact) > .appearance-trail:empty { display: none; }
  .terminal-os .appearance-row.appearance-row-compact > .kernel-choice-name { flex: 1 1 10em; }
  .terminal-os .appearance-row.appearance-row-compact > .appearance-value { display: none; }
}
.terminal-os .appearance-phone-scrim { display: none; }
@media (max-width: 700px) {
  .terminal-os .appearance-page { min-width: 0; max-width: 100%; box-sizing: border-box; padding: var(--density-gap) var(--overlay-scrollbar-gutter); }
  .terminal-os .appearance-page .theme-card-grid { grid-template-columns: repeat(2, minmax(0, 1fr)); }
  .terminal-os .appearance-page .theme-card { min-height: var(--touch-target); min-width: 0; }
  .terminal-os .appearance-page > .nav-row-primary { min-height: var(--touch-target); min-width: 0; max-width: 100%; box-sizing: border-box; }
  .terminal-os .appearance-page > .nav-row-primary > small { min-width: 0; max-width: 55%; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .terminal-os .appearance-page .workflow-settings-notice.error { white-space: normal; overflow-wrap: anywhere; }
  .terminal-os .appearance-row { display: grid; grid-template-columns: minmax(0, 1fr) 4.5rem; grid-template-rows: auto minmax(var(--touch-target), auto); column-gap: var(--density-gap); row-gap: var(--density-radius); align-items: center; height: auto; padding: var(--density-gap) var(--density-pad-inline); box-sizing: border-box; min-width: 0; max-width: 100%; }
  .terminal-os .appearance-row > .kernel-choice-name { grid-column: 1 / -1; grid-row: 1; min-width: 0; width: 100%; }
  .terminal-os .appearance-row > .kernel-choice-name > span, .terminal-os .appearance-row > .kernel-choice-name > small { display: block; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .terminal-os .appearance-row > .appearance-value { grid-column: 1; grid-row: 2; flex: none; width: 100%; min-width: 0; justify-content: flex-start; }
  .terminal-os .appearance-row > .appearance-trail { grid-column: 2; grid-row: 2; flex: none; width: 4.5rem; justify-content: flex-end; }
  .terminal-os .appearance-row.appearance-row-compact { grid-template-columns: minmax(0, 1fr) 4.5rem; grid-template-rows: minmax(var(--touch-target), auto); }
  .terminal-os .appearance-row.appearance-row-compact > .kernel-choice-name { grid-column: 1; grid-row: 1; }
  .terminal-os .appearance-row.appearance-row-compact > .appearance-value { display: none; }
  .terminal-os .appearance-row.appearance-row-compact > .appearance-trail { grid-column: 2; grid-row: 1; }
  .terminal-os .appearance-page .workflow-settings-button, .terminal-os .appearance-page .appearance-value > input { min-height: var(--touch-target); height: var(--touch-target); box-sizing: border-box; }
  .terminal-os .appearance-page .appearance-trail > .workflow-settings-button { width: 4.5rem; justify-content: center; padding-inline: var(--density-gap); }
  .terminal-os .appearance-page .appearance-trail > .agents-tool { width: var(--touch-target); height: var(--touch-target); min-width: var(--touch-target); min-height: var(--touch-target); padding: 0; justify-content: center; }
  .terminal-os .appearance-phone-scrim { display: block; position: fixed; inset: 0; z-index: var(--z-sheet); background: var(--sheet-shade); backdrop-filter: none; }
  .terminal-os .shell > .provider-menu:is([data-import-menu], [data-colour-picker], [data-own-theme-menu]) { position: fixed; left: var(--density-gap) !important; right: var(--density-gap) !important; bottom: max(var(--density-gap), env(safe-area-inset-bottom)) !important; top: auto !important; width: auto !important; max-width: none !important; max-height: 72dvh !important; overflow: auto; z-index: var(--z-menu); border-radius: calc(var(--density-radius) * 2); padding: var(--density-gap); box-sizing: border-box; }
  .terminal-os :is([data-import-menu], [data-own-theme-menu]) .agent-option-choice { min-height: var(--touch-target); padding-inline: var(--density-gap); }
  .terminal-os .appearance-page .theme-card-menu { width: var(--touch-target); height: var(--touch-target); }
  .terminal-os .appearance-page .theme-card-inline > .ui-input.ui-input.ui-input, .terminal-os .appearance-page .theme-card-inline .button-secondary.button-secondary, .terminal-os .appearance-page .theme-card-inline .button-inverted.button-inverted { min-height: var(--touch-target); height: var(--touch-target); box-sizing: border-box; }
  .terminal-os .appearance-row.customize-save-as { display: flex; flex-wrap: wrap; align-items: center; }
  .terminal-os .appearance-row.customize-save-as > .kernel-choice-name { flex: 1 1 0; width: auto; }
  .terminal-os .appearance-row.customize-save-as > .ui-input.ui-input.ui-input { flex: 1 1 100%; }
  .terminal-os .appearance-row.customize-save-as > .dialog-actions { flex: 1 1 100%; justify-content: flex-end; }
  .terminal-os .appearance-row.customize-save-as > .ui-input.ui-input.ui-input, .terminal-os .appearance-row.customize-save-as .button-secondary.button-secondary, .terminal-os .appearance-row.customize-save-as .button-inverted.button-inverted { min-height: var(--touch-target); height: var(--touch-target); box-sizing: border-box; }
  .terminal-os [data-import-menu] .appearance-import-address { display: grid; grid-template-columns: minmax(0, 1fr) auto; gap: var(--density-gap); align-items: center; }
  .terminal-os [data-import-menu] input[data-import-address], .terminal-os [data-import-menu] .workflow-settings-button { min-height: var(--touch-target); height: var(--touch-target); box-sizing: border-box; }
}
`
