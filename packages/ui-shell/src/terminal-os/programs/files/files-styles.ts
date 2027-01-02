// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The Files window: the Vault window's layout language (toolbar, table, kernel chooser) and the Machines tabs, with the theme's tokens only.
// Columns share list width (Size & Modified never cut, Name takes the rest with ellipsis); split panes keep >=240px (or 50% when narrower).
import { fileViewerStyles } from "./file-viewer-styles.js"

export const filesStyles = `
.terminal-os .files-phone-conflict-name { display: none; }
.terminal-os .files-window { container: files-window / inline-size; display: flex; flex-direction: column; height: 100%; min-height: 0; min-width: 0; background: var(--panel); color: var(--ink); outline: none; }
.terminal-os .files-window .loading-mark { background: transparent; }
.terminal-os .files-toolbar { display: flex; flex-wrap: nowrap; align-items: center; gap: var(--density-pad-block); min-height: calc(var(--density-row) + var(--density-gap)); padding: var(--density-pad-block) var(--density-pad-inline); overflow-x: auto; scrollbar-width: none; border-bottom: var(--rule); }
.terminal-os .files-kernel-picker > span:not(.kernel-status-dot) { flex: 0 1 auto; min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.terminal-os .files-toolbar-spacer { flex: 1; }
.terminal-os .files-toolbar .button-secondary, .terminal-os .files-toolbar .workflow-settings-button, .terminal-os .files-toolbar .button-inverted { min-height: var(--density-row-compact); height: var(--density-row-compact); }
.terminal-os .files-toolbar .files-toolbar-action { width: calc(var(--density-row-compact) - var(--density-pad-block)); padding: 0; border: 0; background: transparent; color: color-mix(in srgb, var(--ink) 74%, var(--muted)); }
.terminal-os .files-toolbar .files-toolbar-action:disabled { opacity: .52; color: var(--muted); }
.terminal-os .files-toolbar .files-toolbar-action:hover:not(:disabled) { background: var(--surface-hover); color: var(--ink); }
.terminal-os .files-toolbar .files-toolbar-action[data-files-transfers-running] { width: auto; min-width: var(--density-row-compact); padding: 0 var(--density-pad-inline); gap: calc(var(--density-gap) - var(--density-pad-block) / 2); }
.terminal-os .files-transfer-spinner { flex: 0 0 auto; width: var(--nav-compact-icon-size); height: var(--nav-compact-icon-size); box-sizing: border-box; border: calc(var(--px) * 1.5) solid color-mix(in srgb, var(--muted) 28%, transparent); border-top-color: var(--muted); border-radius: 50%; animation: room-card-spin calc(var(--ms) * 720) linear infinite; }
.terminal-os .files-transfers-percent { font-variant-numeric: tabular-nums; }
.terminal-os .files-switch { display: flex; align-items: center; gap: calc(var(--density-pad-block) / 2); padding: calc(var(--density-pad-block) / 2); border: var(--rule); border-radius: var(--density-radius); background: var(--paper); }
.terminal-os .files-switch + .files-switch { margin-left: var(--density-pad-block); }
.terminal-os .files-switch .window-tab { flex: 0 0 auto; box-sizing: border-box; height: calc(var(--density-row-compact) - var(--density-pad-block)); padding: 0 calc(var(--density-pad-block) * 1.5); border: var(--rule); border-color: transparent; border-radius: calc(var(--density-radius) - var(--density-pad-block) / 2); background: transparent; font: inherit; cursor: var(--cursor-pointer); }
.terminal-os .files-switch .window-tab::before, .terminal-os .files-switch .window-tab::after { display: none; }
.terminal-os .files-switch .window-tab.active { border-color: color-mix(in srgb, var(--line) 82%, var(--ink)); background: var(--panel); color: var(--ink); font-weight: 500; }
:root[data-theme="dark"] .terminal-os .files-switch .window-tab.active { border-color: color-mix(in srgb, var(--line) 72%, var(--ink)); background: var(--surface-selected); }
.terminal-os .files-path { display: flex; flex: 0 0 auto; align-items: center; padding: var(--density-pad-block) calc(var(--density-gap) * 1.5); border-bottom: var(--rule); overflow-x: auto; white-space: nowrap; color: var(--muted); scrollbar-width: none; }
.terminal-os .files-path > * { flex: 0 0 auto; display: inline-flex; align-items: center; }
.terminal-os .files-path-segment { flex: 0 0 auto; min-width: calc(var(--px) * 24); min-height: calc(var(--px) * 24); padding: calc(var(--density-pad-block) / 2) var(--density-pad-block); border: 0; border-radius: var(--density-radius); background: transparent; color: inherit; font: inherit; cursor: var(--cursor-pointer); }
.terminal-os .files-path[data-files-path-place] > * { visibility: hidden; }
.terminal-os .files-path-segment:hover, .terminal-os .files-path-segment[aria-current] { color: var(--ink); }
.terminal-os .files-path-segment:hover { background: var(--surface-hover); }
.terminal-os .files-path > .files-path-field { flex: 1 1 auto; }
.terminal-os .files-body { position: relative; display: flex; flex: 1; flex-direction: column; min-height: 0; min-width: 0; }
.terminal-os .files-body[data-files-drop] { border-radius: 0 0 calc(var(--density-radius) + var(--px)) calc(var(--density-radius) + var(--px)); outline: calc(var(--px) * 2) solid var(--accent); outline-offset: -2px; }
.terminal-os .workspace-files { display: flex; flex-direction: column; }
.terminal-os .workspace-files > .files-window { flex: 1; height: auto; }
.terminal-os .files-notice, .terminal-os .files-refusal { white-space: pre-line; margin: 0; padding: var(--density-gap) calc(var(--density-gap) * 1.5); color: var(--danger); line-height: 1.5; overflow-wrap: anywhere; }
.terminal-os .files-empty { grid-column: 1 / -1; margin: calc(var(--px) * 48) calc(var(--density-gap) * 1.5) 0; color: var(--muted); text-align: center; }
.terminal-os .files-notice { border-top: var(--rule); }
.terminal-os .files-trashed { color: var(--ink); display: flex; gap: calc(var(--density-gap) * 1.5); align-items: baseline; }
.terminal-os .files-undo { all: unset; cursor: var(--cursor-pointer); color: var(--accent); }
.terminal-os .files-undo:hover, .terminal-os .files-undo:focus-visible { text-decoration: underline; }
.terminal-os .files-columns { display: flex; flex: 1; min-height: 0; overflow-x: auto; overflow-y: hidden; }
.terminal-os .files-column { flex: 0 0 calc(var(--px) * 232); min-width: 0; padding: var(--density-pad-block); overflow-y: auto; border-right: var(--rule); }
.terminal-os .files-column:focus-visible { outline-offset: -2px; }
.terminal-os .files-columns > .files-column:last-child:not(.files-preview) { flex: 1 0 calc(var(--px) * 232); }
.terminal-os .files-column.files-preview { display: flex; flex: 1 0 calc(var(--px) * 340); flex-direction: column; padding: 0; border-right: 0; overflow: hidden; }
.terminal-os .files-row, .terminal-os .files-tile, .terminal-os .files-list tbody tr { cursor: var(--cursor-default); user-select: none; }
.terminal-os .files-row { display: flex; align-items: center; gap: var(--density-gap); min-height: var(--density-row-compact); padding: calc(var(--px) * 3) var(--density-pad-inline); border-radius: var(--density-radius); color: var(--ink); }
.terminal-os .files-row:hover, .terminal-os .files-row.trail { background: var(--surface-hover); }
.terminal-os .files-row[aria-selected=true], .terminal-os .files-tile[aria-selected=true] { background: var(--surface-selected); }
.terminal-os [data-files-dimmed], .terminal-os [data-files-dragging] { opacity: .5; }
.terminal-os [data-files-drop-target] { background: color-mix(in srgb, var(--accent) 14%, var(--surface-selected)); outline: var(--px) solid var(--accent); outline-offset: -2px; }
.terminal-os .files-list .inventory-table tr[data-files-drop-target] td { color: var(--ink); }
.terminal-os .files-drag-ghost { position: fixed; top: -200px; left: -200px; display: flex; align-items: center; gap: var(--density-gap); max-width: calc(var(--px) * 240); padding: var(--density-pad-block) var(--density-pad-inline); border: var(--rule); border-radius: var(--density-radius); background: var(--panel); color: var(--ink); }
.terminal-os .files-drag-hint { position: fixed; z-index: var(--z-drag); pointer-events: none; padding: var(--density-pad-block) var(--density-pad-inline); border: var(--rule); border-radius: var(--density-radius); background: var(--panel); color: var(--ink); white-space: nowrap; }
.terminal-os .files-drag-count { flex: 0 0 auto; min-width: calc(var(--px) * 16); padding: 0 var(--density-pad-block); border-radius: var(--density-radius); background: var(--accent); color: var(--panel); line-height: calc(var(--px) * 16); text-align: center; }
.terminal-os .files-name { flex: 1; min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.terminal-os .files-name-cell { display: flex; align-items: center; gap: var(--density-gap); min-width: 0; }
.terminal-os .files-glyph { flex: 0 0 calc(var(--px) * 14); width: calc(var(--px) * 14); height: calc(var(--px) * 14); color: var(--muted); }
.terminal-os .files-glyph-file { display: grid; flex: 0 0 auto; width: auto; min-width: calc(var(--px) * 22); height: calc(var(--px) * 14); padding: 0 calc(var(--px) * 3); place-items: center; border-radius: var(--density-pad-block); background: var(--accent-soft); color: var(--accent); font-weight: 600; line-height: 1; }
.terminal-os .files-chevron { flex: 0 0 auto; width: var(--nav-compact-icon-size); height: var(--nav-compact-icon-size); margin-left: auto; color: var(--muted); }
.terminal-os .files-tree-row > .files-chevron { margin-left: 0; }
.terminal-os .files-chevron-space { flex: 0 0 calc(var(--px) * 10); }
.terminal-os .files-list { flex: 1; min-height: 0; }
.terminal-os .files-list .inventory-table { min-width: 0; table-layout: auto; }
.terminal-os .files-list .inventory-table th, .terminal-os .files-list .inventory-table td { padding: var(--density-gap); }
.terminal-os .files-list .inventory-table th:first-child { width: 100%; max-width: 0; overflow: hidden; font-weight: 400; }
.terminal-os .files-list .inventory-table :is(th, td):not(:first-child) { width: 1%; white-space: nowrap; }
.terminal-os .files-list .inventory-table :is(th, td):nth-child(2) { text-align: right; font-variant-numeric: tabular-nums; }
.terminal-os .files-list .inventory-table td { color: var(--muted); }
.terminal-os .files-icons { display: grid; flex: 1; align-content: start; grid-template-columns: repeat(auto-fill, minmax(calc(var(--px) * 96), 1fr)); gap: var(--density-pad-block); min-height: 0; padding: var(--density-gap); overflow: auto; }
.terminal-os .files-tile { display: flex; flex-direction: column; align-items: center; gap: var(--density-gap); padding: calc(var(--density-gap) + var(--density-pad-block) / 2) var(--density-gap) var(--density-gap); border-radius: var(--density-radius); color: var(--ink); text-align: center; }
.terminal-os .files-tile:hover { background: var(--surface-hover); }
.terminal-os .files-tile .files-glyph { flex-basis: calc(var(--px) * 40); width: calc(var(--px) * 40); height: calc(var(--px) * 40); }
.terminal-os .files-tile .files-glyph-file { width: calc(var(--px) * 40); border-radius: var(--density-radius); }
.terminal-os .files-tile .files-name { display: -webkit-box; flex: 0 0 auto; width: 100%; -webkit-box-orient: vertical; -webkit-line-clamp: 2; white-space: normal; overflow-wrap: anywhere; }
.terminal-os .files-split, .terminal-os .files-editor { display: flex; flex: 1; min-height: 0; min-width: 0; }
.terminal-os .files-split-list { display: flex; flex: 1 1 0; flex-direction: column; min-width: 0; min-height: 0; overflow: auto; }
.terminal-os .files-split > .files-split-list:not(:last-child) { flex: 0 0 clamp(min(calc(var(--px) * 240), 50%), var(--files-list-share, 55%), calc(100% - min(calc(var(--px) * 240), 50%))); min-width: min(calc(var(--px) * 240), 50%); }
.terminal-os .files-viewer-pane { display: flex; flex: 1 1 0; flex-direction: column; min-width: 0; min-height: 0; border-left: var(--rule); }
.terminal-os .files-split > .files-viewer-pane { min-width: min(calc(var(--px) * 240), 50%); }
.terminal-os .files-split-handle { position: relative; z-index: var(--z-raised); flex: 0 0 0; width: 0; outline: none; }
.terminal-os .files-split-handle::before { content: ""; position: absolute; top: 0; bottom: 0; left: -4px; width: calc(var(--px) * 9); cursor: var(--cursor-col-resize); }
.terminal-os .files-split-handle:hover::before, .terminal-os .files-split-handle:focus-visible::before { background: color-mix(in srgb, var(--accent) 35%, transparent); }
.terminal-os .files-preview > [data-files-viewer], .terminal-os .files-viewer-pane > [data-files-viewer] { flex: 1; min-height: 0; }
.terminal-os .files-tree-pane { flex: 0 0 calc(var(--px) * 240); min-width: 0; padding: var(--density-pad-block); overflow: auto; border-right: var(--rule); }
.terminal-os .files-editor-main { display: flex; flex: 1; flex-direction: column; min-width: 0; min-height: 0; }
.terminal-os .files-editor .files-viewer-pane { flex: 1; border-left: 0; }
.terminal-os .files-tabs { flex: 0 0 auto; padding: var(--density-pad-block) var(--density-gap); border-bottom: var(--rule); }
.terminal-os .files-tabs .window-tab-main > span { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.terminal-os .files-menu-anchor { position: fixed; width: var(--px); height: var(--px); pointer-events: none; }
.terminal-os .files-menu { position: fixed; right: auto; width: calc(var(--px) * 160); }
.terminal-os .files-panel { position: fixed; right: auto; width: min(calc(var(--px) * 360), calc(100vw - calc(var(--px) * 16))); max-height: min(70vh, calc(var(--px) * 480)); overflow: auto; }
.terminal-os .files-transfers { display: grid; gap: calc(var(--density-pad-block) / 2); padding: var(--density-pad-inline); }
.terminal-os .files-transfer { display: grid; gap: var(--density-pad-block); padding: var(--density-gap); border-bottom: var(--rule); }
.terminal-os .files-transfer:last-child { border-bottom: 0; }
.terminal-os .files-transfer-line { display: flex; align-items: center; gap: var(--density-gap); min-width: 0; }
.terminal-os .files-transfer-state, .terminal-os .files-transfer-detail { color: var(--muted); }
.terminal-os .files-transfer-detail { display: flex; justify-content: space-between; gap: var(--density-gap); }
.terminal-os .files-transfer progress { appearance: none; -webkit-appearance: none; width: 100%; height: var(--density-pad-block); border: 0; border-radius: calc(var(--px) * 999); overflow: hidden; background: color-mix(in srgb, var(--ink) 14%, transparent); }
.terminal-os .files-transfer progress::-webkit-progress-bar { background: color-mix(in srgb, var(--ink) 14%, transparent); border-radius: calc(var(--px) * 999); }
.terminal-os .files-transfer progress::-webkit-progress-value { background: var(--accent); border-radius: calc(var(--px) * 999); }
.terminal-os .files-transfer progress::-moz-progress-bar { background: var(--accent); border-radius: calc(var(--px) * 999); }
.terminal-os .files-transfer .files-refusal { padding: 0; }
.terminal-os .files-transfers .workflow-settings-button { min-height: calc(var(--density-row-compact) - var(--density-pad-block)); padding: 0 var(--density-pad-inline); }
.terminal-os .files-sync-pill { display: inline-flex; align-items: center; gap: var(--density-pad-block); height: var(--density-row-compact); padding: 0 var(--density-pad-inline); border-radius: var(--density-radius); font-weight: 500; white-space: nowrap; flex: 0 0 auto; }
.terminal-os .files-sync-pill .icon { width: var(--nav-compact-icon-size); height: var(--nav-compact-icon-size); }
.terminal-os .files-sync-dot { display: inline-block; width: var(--density-pad-inline); height: var(--density-pad-inline); border-radius: 50%; flex: 0 0 auto; background: var(--muted); }
.terminal-os .files-sync-tone-ok .files-sync-dot { background: var(--status-idle); }
.terminal-os .files-sync-tone-warn .files-sync-dot { background: var(--status-waiting); }
.terminal-os .files-sync-pill.files-sync-tone-warn { color: var(--status-waiting); border-color: color-mix(in srgb, var(--status-waiting) 40%, transparent); }
.terminal-os .files-sync-panel { display: grid; gap: var(--density-gap); padding: var(--density-pad-inline); }
.terminal-os .files-sync-section { display: grid; gap: var(--density-gap); padding-bottom: var(--density-gap); border-bottom: var(--rule); }
.terminal-os .files-sync-section:last-child { padding-bottom: 0; border-bottom: 0; }
.terminal-os .files-sync-row { display: flex; align-items: center; justify-content: space-between; gap: var(--density-gap); min-width: 0; }
.terminal-os .files-sync-badge { display: inline-flex; align-items: center; gap: var(--density-pad-block); padding: calc(var(--density-pad-block) / 2) var(--density-pad-inline); border-radius: var(--density-radius); background: color-mix(in srgb, var(--ink) 7%, transparent); white-space: nowrap; flex: 0 0 auto; }
.terminal-os .files-sync-peers { display: grid; gap: var(--density-pad-block); }
.terminal-os .files-sync-peer { display: grid; grid-template-columns: minmax(0, auto) minmax(0, 1fr) auto; align-items: center; gap: var(--density-gap); }
.terminal-os .files-sync-peer-path { color: var(--muted); overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.terminal-os .files-sync-peer-state { color: var(--muted); white-space: nowrap; }
.terminal-os .files-sync-peer-reason { grid-column: 1 / -1; color: var(--muted); overflow-wrap: anywhere; }
.terminal-os .files-sync-peer-state.files-sync-tone-ok { color: var(--status-idle); }
.terminal-os .files-sync-peer-state.files-sync-tone-warn { color: var(--status-waiting); }
.terminal-os .files-sync-conflicts { display: grid; gap: var(--density-pad-block); }
.terminal-os .files-sync-conflict-row { display: grid; grid-template-columns: minmax(0, 1fr); gap: var(--density-pad-block); height: auto; padding: var(--density-pad-block) var(--density-pad-inline); overflow: hidden; }
.terminal-os .files-sync-conflict-name { display: flex; align-items: center; width: 100%; padding: 0; border: 0; background: transparent; color: var(--ink); font: inherit; text-align: left; min-width: 0; overflow: hidden; }
.terminal-os .files-sync-conflict-name:hover { text-decoration: underline; }
.terminal-os .files-sync-conflict-actions { display: flex; flex-wrap: wrap; align-items: center; gap: var(--density-pad-block); }
.terminal-os .files-sync-confirm { display: grid; gap: var(--density-pad-block); }
.terminal-os .files-sync-list-item { display: flex; align-items: center; justify-content: space-between; gap: var(--density-gap); width: 100%; min-width: 0; text-align: left; }
.terminal-os .files-sync-list-item > .files-sync-badge { display: inline-flex; align-items: center; flex: 0 0 auto; gap: var(--density-pad-block); }
.terminal-os .files-sync-actions { display: flex; flex-wrap: wrap; align-items: center; gap: var(--density-gap); }
.terminal-os .files-sync-note { color: var(--muted); overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.terminal-os .files-sync-field { display: grid; gap: var(--density-pad-block); color: var(--muted); }
.terminal-os .files-sync-field :is(input, select) { width: 100%; box-sizing: border-box; min-height: var(--density-row); padding: var(--density-pad-block) var(--density-pad-inline); border-radius: var(--density-radius); border: var(--rule); background: var(--panel); color: var(--ink); font: inherit; }
@container files-window (max-width: 440px) {
  .terminal-os .files-toolbar { flex-wrap: wrap; overflow-x: visible; padding: var(--density-pad-block) var(--density-pad-inline); gap: calc(var(--density-pad-block) / 2); }
  .terminal-os .files-toolbar > .files-kernel-picker { flex: 0 0 auto; min-width: calc(var(--density-gap) * 8); }
  .terminal-os .files-toolbar-spacer { display: none; }
  .terminal-os .files-switch + .files-switch { margin-left: 0; }
  .terminal-os .files-switch .window-tab { padding: 0 var(--density-pad-block); }
  .terminal-os .files-column { flex: 0 0 min(calc(var(--room-panel-w) + var(--density-gap) * 6), 85%); }
  .terminal-os .files-columns > .files-column:last-child:not(.files-preview) { flex: 1 0 100%; max-width: 100%; }
  .terminal-os .files-column.files-preview { flex: 1 0 100%; max-width: 100%; }
}
@media (max-width: 768px) {
  .terminal-os .files-split { flex-direction: column; }
  .terminal-os .files-split > .files-split-list:not(:last-child) { flex: 0 1 36%; width: 100%; min-width: 0; min-height: calc(var(--px) * 136); max-height: 45%; }
  .terminal-os .files-split > .files-viewer-pane { flex: 1 1 0; min-width: 0; min-height: calc(var(--px) * 192); border-left: 0; border-top: var(--rule); }
  .terminal-os .files-split-handle { width: 100%; height: 0; }
  .terminal-os .files-split-handle::before { top: -4px; right: 0; bottom: auto; left: 0; width: auto; height: calc(var(--px) * 9); cursor: var(--cursor-row-resize); }
  .terminal-os .files-list .inventory-table th, .terminal-os .files-list .inventory-table td { padding: calc(var(--density-gap) * 1.125) var(--density-pad-inline); }
  .terminal-os .files-editor { flex-direction: column; }
  .terminal-os .files-tree-pane { flex: 0 1 auto; width: 100%; max-height: min(32%, calc(var(--px) * 184)); padding: var(--density-pad-block) var(--density-gap); border-right: 0; border-bottom: var(--rule); }
  .terminal-os .files-editor-main { flex: 1 1 0; min-height: 0; }
  .terminal-os .files-tabs { gap: var(--density-pad-block); padding: var(--density-pad-block) var(--density-gap); }
  .terminal-os .files-tabs .window-tab { flex: 0 0 auto; max-width: calc(var(--px) * 224); height: var(--density-row-compact); padding: 0 var(--density-pad-block) 0 var(--density-pad-inline); }
}
@media (max-width: 480px) {
  .terminal-os .files-list .inventory-table :is(th, td):nth-child(3) { display: none; }
  .terminal-os [data-files-viewer] .files-viewer-status { padding: 0 var(--density-pad-inline) 0 var(--density-gap); gap: var(--density-pad-block); }
  .terminal-os [data-files-viewer] .files-viewer-text { padding: var(--density-gap) calc(var(--density-gap) * 1.25); }
}
${fileViewerStyles}
`

export const phoneFilesStyles = `
@media (max-width: 700px) {
  .terminal-os [data-phone-files], .terminal-os [data-phone-files] > .files-viewer-pane { display: flex; flex-direction: column; flex: 1; min-height: 0; min-width: 0; }
  .terminal-os .files-window[data-cached-window=files], .terminal-os [data-window-id] > .window-body > .files-window { box-sizing: border-box; }
  .terminal-os .files-phone-conflict-name { display: block; padding: var(--density-gap); overflow-wrap: anywhere; }
  .terminal-os .phone-files-list { padding-bottom: var(--phone-prompt-reserve,4rem); }
  .terminal-os [data-files-finder-mode=icons] .phone-files-list:not([hidden]) { display: grid; align-content: start; grid-template-columns: repeat(auto-fill,minmax(8.125rem,1fr)); }
  .terminal-os .phone-files-list { overflow: auto; flex: 1; }
  .terminal-os .files-toolbar .files-toolbar-action, .terminal-os .phone-file-row button:last-child { flex: 0 0 auto; justify-content: center; }
  .terminal-os .files-toolbar .files-toolbar-action .icon, .terminal-os .phone-file-row button:last-child .icon { width: var(--nav-icon-size); height: var(--nav-icon-size); flex: none; }
  .terminal-os .files-toolbar .files-toolbar-action[data-labeled="true"] { flex: 1 0 auto; width: auto; height: auto; flex-direction: column; padding: var(--density-pad-block); gap: 0; }
  .terminal-os .files-toolbar .files-toolbar-action:disabled { opacity: 1; color: var(--glass-secondary); }
  .terminal-os .files-toolbar .files-toolbar-action:disabled .icon { opacity: .65; }
  .terminal-os .phone-file-row small { margin-left: auto; color: var(--glass-secondary); text-align: right; white-space: nowrap; }
  .terminal-os .phone-file-row { display: flex; border-bottom: var(--rule); content-visibility: auto; contain-intrinsic-size: auto var(--touch-target); contain: layout style; }
  .terminal-os .phone-file-row button { display: flex; align-items: center; gap: var(--density-gap); min-height: var(--touch-target); min-width: var(--touch-target); padding: var(--density-radius); background: transparent; color: var(--ink); border: 0; }
  .terminal-os .phone-file-row button:first-child { flex: 1; min-width: 0; text-align: start; overflow-wrap: anywhere; }
  .terminal-os [data-files-finder-mode=icons] .phone-file-row { position: relative; border-bottom: 0; contain-intrinsic-size: auto calc(var(--touch-target) * 2.5); }
  .terminal-os [data-files-finder-mode=icons] .phone-file-row button:first-child { flex-direction: column; justify-content: flex-start; padding-block-start: calc(var(--density-gap) * 1.5); text-align: center; }
  .terminal-os [data-files-finder-mode=icons] .phone-file-row button:last-child { position: absolute; inset-block-start: 0; inset-inline-end: 0; }
  .terminal-os [data-files-finder-mode=icons] .phone-file-row .files-glyph { flex-basis: calc(var(--px) * 40); width: calc(var(--px) * 40); height: calc(var(--px) * 40); }
  .terminal-os [data-files-finder-mode=icons] .phone-file-row .files-glyph-file { width: auto; min-width: calc(var(--px) * 40); border-radius: var(--density-radius); white-space: nowrap; }
  .terminal-os [data-files-finder-mode=icons] .phone-file-row .files-glyph + span { display: -webkit-box; width: 100%; -webkit-box-orient: vertical; -webkit-line-clamp: 2; overflow: hidden; }
  .terminal-os [data-files-finder-mode=icons] .phone-file-row small { display: none; }
  .terminal-os .shell > .phone-bar-host ~ .desktop .files-window[data-cached-window=files] .files-toolbar [data-phone-service-menu] { display: none; }
  .terminal-os .phone-files-navigation .files-switch button { min-height: var(--touch-target); }
  .terminal-os .phone-files-navigation .files-switch { margin-block: var(--density-gap); }
  .terminal-os .phone-files-navigation .files-switch + .files-switch { margin-left: 0; }
  .terminal-os .phone-files-navigation nav[aria-label="Folders"] .nav-row-primary { min-height: var(--touch-target); }
  .terminal-os .phone-files-navigation nav[aria-label="Folders"] .nav-row-primary > span { min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .terminal-os .phone-file-row [aria-pressed=true] { background: var(--surface-selected); }
  .terminal-os .files-window .files-viewer-pane { padding-bottom: var(--phone-prompt-reserve,4rem); box-sizing: border-box; }
  .terminal-os .phone-files-preview-bar { display: flex; align-items: center; gap: var(--density-gap); flex: 0 0 auto; min-width: 0; padding-inline: var(--density-pad-block) var(--density-pad-inline); border-bottom: var(--rule); }
  .terminal-os .phone-files-preview-back { display: inline-flex; align-items: center; gap: var(--density-pad-block); flex: 0 0 auto; min-height: var(--touch-target); padding: 0 var(--density-pad-block); background: transparent; color: var(--ink); border: 0; font: inherit; font-weight: 500; }
  .terminal-os .phone-files-preview-back .icon { width: var(--nav-icon-size); height: var(--nav-icon-size); flex: none; }
  .terminal-os .phone-files-preview-name { flex: 1 1 0; min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; font-weight: 500; color: var(--ink); }
  .terminal-os .files-toolbar, .terminal-os .files-path { overflow-x: auto; flex-wrap: nowrap; flex-shrink: 0; }
  .terminal-os .files-toolbar { padding-inline: var(--density-pad-inline) 0; scroll-padding-inline-end: calc(var(--density-gap) * 2); }
  .terminal-os .files-toolbar::after { content: ""; flex: 0 0 calc(var(--density-gap) * 2); }
  .terminal-os .files-toolbar :is(button, .button-secondary, .workflow-settings-button, .button-inverted, .files-sync-pill), .terminal-os .files-path button { min-width: var(--touch-target); min-height: var(--touch-target); height: auto; }
  .terminal-os .files-trashed { align-items: center; flex-wrap: wrap; }
  .terminal-os .files-trashed [data-files-undo].button-ghost.button-compact.button-compact { height: auto; min-width: var(--touch-target); min-height: var(--touch-target); box-sizing: border-box; }
  .terminal-os .files-sync-panel .files-sync-conflict-name,
  .terminal-os .files-sync-panel .files-sync-list-item,
  .terminal-os .files-sync-panel .files-sync-field :is(input, select) { height: auto; min-height: var(--touch-target); box-sizing: border-box; }
  .terminal-os .files-sync-panel :is(.files-sync-conflict-actions, .files-sync-actions) :is(button.button-secondary.button-compact.button-compact, button.button-inverted.button-compact.button-compact, button.button-ghost.button-compact.button-compact),
  .terminal-os .files-transfers :is(button.button-secondary.button-compact.button-compact, .workflow-settings-button) { height: auto; min-height: var(--touch-target); box-sizing: border-box; }
  .terminal-os .shell .files-panel[data-files-sheet="content"], .terminal-os .shell .files-panel[data-files-sheet="content"][data-phone-sheet] { position: fixed; inset: auto calc(var(--px) * -1) 0 !important; width: calc(100% + var(--px) * 2) !important; max-width: none; height: auto; max-height: 75dvh !important; margin: 0; padding-top: 0; padding-bottom: max(var(--density-gap), env(safe-area-inset-bottom)); border: var(--rule); border-bottom-color: transparent !important; border-radius: calc(var(--density-gap) * 2) calc(var(--density-gap) * 2) 0 0; }
}
`
