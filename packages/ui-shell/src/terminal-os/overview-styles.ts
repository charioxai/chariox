// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Overview and shortcut sheet rules: loaded lazily with DeskOverview, RoomWindows, WorkflowWindows and ShortcutHelp.
export const overviewStyles = `
.terminal-os .window-list-overlay { background: var(--sheet-shade); backdrop-filter: blur(var(--density-gap)) saturate(.88); }
@media (min-width: 701px) { .terminal-os .window-list-overlay { backdrop-filter: none; } }
.terminal-os .overview-sheet { width: min(calc(var(--room-panel-w) * 5 + var(--density-gap) * 2.5), 94vw); max-height: min(calc(var(--room-panel-w) * 3.75 + var(--density-gap) * .625), 88vh); overflow: auto; border: 0; border-radius: var(--text-fade-width); background: transparent; box-shadow: none !important; scrollbar-width: thin; }
.terminal-os .overview-sheet > header, .terminal-os .shortcut-sheet > header { position: sticky; z-index: var(--z-raised); top: 0; display: flex; align-items: center; justify-content: space-between; padding: var(--nav-icon-size) calc(var(--density-gap) * 2.5); border-bottom: var(--rule); background: var(--paper); }
.terminal-os .service-overview-sheet > header { position: static; padding: 0 calc(var(--density-pad-block) * 0.75) calc(var(--density-gap) * 1.5); border: 0; background: transparent; }
.terminal-os .overview-sheet h2, .terminal-os .shortcut-sheet h2 { margin: var(--density-pad-block) 0 0; font-family: var(--serif-font); font-weight: 600; letter-spacing: -.03em; }
.terminal-os .overview-sheet header > button, .terminal-os .shortcut-sheet header > button { display: grid; width: var(--density-row); height: var(--density-row); padding: 0; place-items: center; border: 0; border-radius: var(--density-radius); background: var(--panel); color: var(--muted); }
.terminal-os .overview-grid { display: grid; grid-template-columns: repeat(auto-fit, minmax(calc(var(--room-panel-w) + var(--density-gap) * 6), 1fr)); gap: calc(var(--density-gap) * 2); padding: 0 calc(var(--density-pad-block) * 0.75) calc(var(--density-pad-block) * 0.75); }
.terminal-os .window-card { position: relative; display: grid; grid-template-columns: minmax(0, 1fr); min-width: 0; overflow: hidden; gap: var(--tooltip-offset); padding: var(--tooltip-pad-inline); border: var(--rule); border-radius: var(--density-radius); background: var(--frame-surface); color: var(--ink); text-align: left; box-shadow: var(--window-shadow) !important; transition: border-color calc(var(--desk-slide-duration) / 2) ease, background calc(var(--desk-slide-duration) / 2) ease; }
.terminal-os .window-card.focused { border-color: color-mix(in srgb, var(--ink) 35%, var(--line)); }
.terminal-os .window-card:hover { border-color: var(--line); background: var(--surface-hover); }
.terminal-os .window-card-preview { position: relative; height: clamp(var(--workflow-panel-w), 24vh, calc(var(--room-panel-w) + var(--density-gap) * 5)); min-height: calc(var(--workflow-panel-w) - var(--density-gap)); overflow: hidden; border-radius: var(--tooltip-pad-inline); background: var(--desktop); color: var(--accent); }
.terminal-os .window-preview-surface { position: absolute; top: 0; left: 0; width: 200%; height: 200%; overflow: hidden; background: var(--desktop); container-type: size; pointer-events: none; transform: scale(.5); transform-origin: top left; user-select: none; }
.terminal-os .window-card-title { display: flex; min-width: 0; align-items: center; gap: var(--density-gap); margin-top: calc(var(--density-pad-block) * 0.75); }
.terminal-os .window-card-title strong { flex: 1 1 auto; min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.terminal-os .window-status { flex: 0 0 auto; white-space: nowrap; margin-left: auto; padding: calc(var(--density-pad-block) / 2) var(--tooltip-offset); border: var(--rule); border-radius: var(--room-panel-w); color: var(--muted); text-transform: uppercase; }
.terminal-os .window-card.minimized .window-status { border-color: var(--line); color: color-mix(in srgb, var(--accent) 80%, var(--ink)); }
.terminal-os .window-card > strong { margin-top: calc(var(--density-pad-block) * 0.75); }
.terminal-os .window-card > small { min-width: 0; max-width: 100%; overflow: hidden; color: var(--muted); text-overflow: ellipsis; white-space: nowrap; }
.terminal-os .window-card.minimized .window-card-preview { opacity: .5; }
.terminal-os .new-window-card { min-height: calc(var(--workflow-panel-w) + var(--density-gap)); place-content: center; justify-items: center; border-style: solid; color: var(--accent); text-align: center; }
.terminal-os .overview-empty { grid-column: 1 / -1; padding: var(--prompt-h) calc(var(--density-gap) * 2.5); color: var(--muted); text-align: center; }
.terminal-os .desk-overview-sheet { width: min(calc(var(--room-panel-w) * 5 + var(--density-gap) * 7.5), 94vw); }
.terminal-os .desk-overview-grid { grid-template-columns: repeat(auto-fit, minmax(calc(var(--room-panel-w) + var(--density-row) * 2), 1fr)); }
.terminal-os .overview-sheet .desk-card-preview { height: clamp(var(--workflow-panel-w), 24vh, calc(var(--room-panel-w) + var(--density-gap) * 5)); min-height: calc(var(--workflow-panel-w) - var(--density-gap)); }
.terminal-os .desk-card { overflow: hidden; grid-template-rows: minmax(0, 1fr) auto; padding: var(--tooltip-pad-inline); }
.terminal-os .desk-card.focused { background: var(--pane-active-header-surface); box-shadow: var(--window-shadow) !important; border-color: color-mix(in srgb, var(--ink) 34%, var(--line)); }
.terminal-os .desk-card-preview { position: relative; display: block; width: 100%; min-height: calc(var(--density-row) * 4); padding: 0; border: 0; overflow: hidden; border-radius: var(--tooltip-pad-inline); background: var(--desktop); }
.terminal-os .desk-preview-surface { position: absolute; top: 0; left: 0; width: 100%; height: 100%; overflow: hidden; background: var(--desktop); pointer-events: none; user-select: none; }
.terminal-os .desk-preview-window { position: absolute; display: grid; grid-template-rows: calc(var(--density-gap) * 2.5) minmax(0, 1fr); overflow: hidden; border: var(--rule); border-radius: var(--density-pad-block); background: var(--frame-surface); box-shadow: var(--window-shadow); }
.terminal-os .desk-preview-window[data-focused="true"] { border-color: var(--accent); }
.terminal-os .desk-preview-window > header { display: flex; min-width: 0; align-items: center; gap: var(--density-pad-block); padding: 0 var(--tooltip-offset); border-bottom: var(--rule); background: var(--chrome); }
.terminal-os .desk-preview-window > header .icon { width: var(--density-gap); height: var(--density-gap); }
.terminal-os .desk-preview-window > header strong { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.terminal-os .desk-preview-window-body { position: relative; min-width: 0; min-height: 0; overflow: hidden; }
.terminal-os .desk-preview-window-body > div { position: absolute; top: 0; left: 0; width: 300%; height: 300%; overflow: hidden; transform: scale(.333333); transform-origin: top left; }
.terminal-os .desk-preview-empty { position: absolute; top: 50%; left: 50%; color: var(--muted); transform: translate(-50%, -50%); }
.terminal-os .desk-card-footer { display: flex; min-width: 0; min-height: var(--density-row-compact); align-items: center; justify-content: space-between; gap: var(--density-gap); padding: calc(var(--density-pad-block) / 4) calc(var(--density-pad-block) / 2) 0 var(--tooltip-offset); }
.terminal-os .desk-card-footer > strong { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.terminal-os .desk-delete-button { display: grid; width: calc(var(--density-row-compact) - var(--density-pad-block) * 0.75); height: calc(var(--density-row-compact) - var(--density-pad-block) * 0.75); flex: 0 0 auto; padding: 0; border: 0; border-radius: var(--density-radius); background: transparent; color: var(--danger); place-items: center; }
.terminal-os .desk-delete-button:hover { background: color-mix(in srgb, var(--danger) 10%, transparent); }
.terminal-os .desk-delete-button:disabled { color: var(--muted); opacity: .35; }
.terminal-os .desk-delete-button .icon { width: var(--ui-text); height: var(--ui-text); }
.terminal-os .desk-delete-confirmation { position: absolute; z-index: var(--z-raised); right: var(--tooltip-pad-inline); bottom: var(--tooltip-pad-inline); left: var(--tooltip-pad-inline); display: flex; min-height: calc(var(--density-row-compact) * 2); align-items: center; justify-content: space-between; gap: calc(var(--density-gap) + var(--density-pad-block) / 2); padding: var(--density-pad-inline); border: var(--rule); border-color: color-mix(in srgb, var(--danger) 38%, var(--line)); border-radius: var(--density-radius); background: var(--paper); box-shadow: var(--window-shadow) !important; }
.terminal-os .desk-delete-confirmation[hidden] { display: none; }
.terminal-os .desk-delete-confirmation > span:first-child { display: grid; min-width: 0; gap: calc(var(--density-pad-block) / 2); }
.terminal-os .desk-delete-confirmation small { color: var(--muted); }
.terminal-os .desk-delete-actions { display: flex; flex: 0 0 auto; gap: var(--density-pad-block); }
.terminal-os .desk-delete-actions button { height: calc(var(--density-row-compact) - var(--density-pad-block) * 0.75); padding: 0 var(--density-pad-inline); border: var(--rule); border-radius: var(--density-radius); background: transparent; color: var(--ink); }
.terminal-os .desk-delete-actions .danger { border-color: var(--danger); background: var(--danger); color: var(--action-label); }
.terminal-os .desk-new-card { min-height: var(--room-panel-w); }
.terminal-os .shortcut-sheet { width: min(calc(var(--room-panel-w) * 3.5 - var(--density-gap) * 1.25), 94vw); }
.terminal-os .shortcut-list { padding: calc(var(--density-pad-block) * 1.5) var(--nav-icon-size) var(--text-fade-width); flex: 1 1 auto; min-height: 0; overflow: auto; }
.terminal-os .shortcut-row { display: flex; min-height: calc(var(--density-row) + var(--text-fade-width)); align-items: center; justify-content: space-between; gap: calc(var(--density-gap) * 2.5); border-bottom: var(--rule); margin-inline: calc(var(--density-pad-inline) * -1); padding-inline: var(--density-pad-inline); border-bottom-color: color-mix(in srgb, var(--line) 58%, transparent); border-radius: var(--density-radius); }
.terminal-os .key-binding { min-width: calc(var(--prompt-h) + var(--text-fade-width)); height: var(--density-row-compact); padding: 0 var(--density-pad-inline); border: var(--rule); border-bottom-width: calc(var(--density-pad-block) / 2); border-radius: var(--tooltip-pad-inline); background: var(--panel); color: var(--muted); font-family: var(--mono-font); font-variant-numeric: tabular-nums; font-weight: 500; cursor: var(--cursor-pointer); }
.terminal-os .shortcut-help { line-height: normal; margin: 0; padding: var(--text-fade-width) var(--nav-icon-size) var(--nav-icon-size); color: var(--muted); flex: none; border-top: var(--rule); }
.terminal-os .shortcut-sheet [role="alert"] { color: var(--danger); }
@media (max-width: 700px) {
  .terminal-os .overview-sheet > header > button,
  .terminal-os .shortcut-sheet > header > button { width: var(--touch-target); height: var(--touch-target); min-width: var(--touch-target); min-height: var(--touch-target); }
  .terminal-os .shortcut-sheet .command-search input { min-height: var(--touch-target); }
  .terminal-os .shortcut-sheet .shortcut-row { padding-block: calc(var(--density-pad-block) * 1.5); gap: var(--density-gap); }
  .terminal-os .shortcut-sheet .shortcut-row > span { min-width: 0; }
  .terminal-os .shortcut-sheet .key-binding { flex: 0 0 auto; height: auto; min-height: var(--touch-target); white-space: nowrap; }
  .terminal-os .shortcut-sheet[data-phone-sheet] .shortcut-help { padding-bottom: calc(var(--touch-target) + var(--density-gap) * 3 + env(safe-area-inset-bottom)); }
  .terminal-os .overview-grid { grid-template-columns: repeat(2, minmax(0, 1fr)); }
  .terminal-os .window-card-title { flex-wrap: wrap; row-gap: calc(var(--density-pad-block) / 2); }
  .terminal-os .window-card-title strong { flex: 1 1 100%; }
  .terminal-os .window-status { margin-left: 0; }
  .terminal-os .desk-delete-button { width: var(--touch-target); height: var(--touch-target); min-width: var(--touch-target); min-height: var(--touch-target); }
  .terminal-os .desk-delete-confirmation { flex-direction: column; align-items: stretch; gap: var(--density-gap); }
  .terminal-os .desk-delete-confirmation .dialog-actions { display: grid; grid-template-columns: repeat(2, minmax(0, 1fr)); gap: var(--density-pad-block); }
  .terminal-os .desk-delete-confirmation .dialog-actions > button { height: auto; min-height: var(--touch-target); min-width: 0; padding-inline: var(--density-pad-block); }
}
`
