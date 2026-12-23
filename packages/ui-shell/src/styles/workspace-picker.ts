// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
export const workspacePickerStyles = `.workspace-picker-overlay {position: fixed;inset: 0;z-index: var(--z-dropdown);display: grid;place-items: center;padding: calc(var(--px)*24);background: color-mix(in srgb, black 58%, transparent);}
.workspace-picker {display: grid;grid-template-rows: auto minmax(0, 1fr);width: min(calc(var(--px)*520), calc(100vw - calc(var(--px)*48)));max-height: min(calc(var(--px)*460), calc(100dvh - calc(var(--px)*72)));min-height: 0;overflow: hidden;border: var(--px) solid color-mix(in srgb, var(--accent) 54%, var(--line));border-radius: var(--agent-pane-radius);background: var(--panel);box-shadow: var(--window-shadow);font-family: var(--ui-font);}
.workspace-picker-title {padding: var(--ap-kind) var(--ap-gap) var(--density-radius);color: var(--text);font-size: var(--ui-text);}
.workspace-picker-option-list {display: grid;align-content: start;min-height: 0;overflow-y: auto;scrollbar-gutter: stable;padding: 0 var(--density-gap) var(--ap-kind);scrollbar-color: color-mix(in srgb, var(--accent) 38%, transparent) transparent;scrollbar-width: thin;}
.workspace-picker-option-list:focus {outline: none;}
.workspace-picker-option-list::-webkit-scrollbar {width: var(--density-pad-inline);}
.workspace-picker-option-list::-webkit-scrollbar-track {background: transparent;}
.workspace-picker-option-list::-webkit-scrollbar-thumb {border-radius: calc(var(--px)*594);background: color-mix(in srgb, var(--accent) 42%, transparent);}
.workspace-picker-option-list::-webkit-scrollbar-thumb:hover {background: color-mix(in srgb, var(--accent) 62%, transparent);}
.workspace-picker-option-row {display: grid;min-width: 0;min-height: calc(var(--px)*24);grid-template-columns: calc(var(--px)*18) minmax(0, 1fr) minmax(0, 0.7fr);gap: var(--ap-kind);align-items: baseline;border: 0;border-radius: var(--tooltip-radius);padding: var(--px) var(--density-gap);color: var(--text);background: transparent;font: inherit;font-size: var(--ui-text);text-align: left;cursor: var(--cursor-pointer);}
.workspace-picker-option-marker {display: inline-grid;place-items: center;color: var(--accent);}
.workspace-picker-option-label,
.workspace-picker-option-detail {min-width: 0;overflow: hidden;text-overflow: ellipsis;white-space: nowrap;}
.workspace-picker-option-detail {color: var(--muted);text-align: right;}
.workspace-picker-option-row:hover,
.workspace-picker-option-row:focus-visible,
.workspace-picker-option-row.selected {color: var(--accent);outline: none;}
.workspace-picker-option-row[data-tone="danger"] .workspace-picker-option-label,
.workspace-picker-option-row[data-tone="danger"] .workspace-picker-option-detail {color: var(--danger);}
.workspace-picker-option-row[data-tone="warning"] .workspace-picker-option-detail {color: var(--warning);}`
