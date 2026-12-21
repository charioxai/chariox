// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
export const tokenStylesPart002 = `.workspace-panel {grid-template-rows: auto auto minmax(0, 1fr) auto;height: 100%;min-height: 0;overflow: hidden;}
.workspace-panel-location {display: grid;gap: var(--density-radius);border-bottom: var(--rule);border-bottom-color: color-mix(in srgb, var(--line) 58%, transparent);padding-bottom: var(--density-gap);}
.workspace-panel-field {display: grid;min-width: 0;grid-template-columns: var(--prompt-h) minmax(0, 1fr);gap: var(--density-gap);align-items: center;font-family: var(--ui-font);font-size: var(--ui-text-small);}
.workspace-panel-field > span:first-child {color: var(--muted);text-transform: lowercase;}
.workspace-panel-value-button,
.workspace-panel-select,
.workspace-panel-value-input {box-sizing: border-box;min-width: 0;width: 100%;min-height: calc(var(--ui-text-small) * 2);border: var(--rule);border-color: color-mix(in srgb, var(--line) 78%, transparent);border-radius: calc(var(--px)*3);padding: var(--density-pad-block) var(--density-pad-inline);overflow: hidden;color: var(--text);background: color-mix(in srgb, var(--surface-selected) 72%, transparent);font-family: var(--ui-font);font-size: var(--ui-text-small);text-align: left;text-overflow: ellipsis;white-space: nowrap;}
.workspace-panel-value-input {outline: none;}
.workspace-panel-value-button:not(:disabled),
.workspace-panel-select:not(:disabled) {cursor: var(--cursor-pointer);}
.workspace-panel-value-button:hover:not(:disabled),
.workspace-panel-select:hover:not(:disabled) {border-color: color-mix(in srgb, var(--text) 44%, transparent);}
.workspace-panel-directory-editor {display: grid;position: relative;min-width: 0;}
.workspace-panel-directory-editor input,
.workspace-compare-dialog input {width: 100%;}
.workspace-panel-suggestions {position: absolute;z-index: var(--z-modal);top: calc(100% + var(--ap-gap-small));left: 0;right: 0;display: grid;max-height: calc(var(--px)*138);gap: var(--px);overflow-y: auto;border: var(--rule);border-color: color-mix(in srgb, var(--line) 74%, transparent);border-radius: var(--density-radius);padding: var(--ap-gap-small);background: color-mix(in srgb, var(--panel) 94%, black);box-shadow: var(--window-shadow);}
.workspace-panel-suggestions button {display: block;width: 100%;min-width: 0;border: 0;border-radius: calc(var(--px)*3);padding: calc(var(--px)*3) var(--density-pad-inline);color: var(--muted);background: transparent;font-family: var(--ui-font);font-size: var(--ui-text-small);line-height: 1.3;overflow-wrap: anywhere;text-align: left;white-space: normal;cursor: var(--cursor-pointer);}
.workspace-panel-suggestions button:hover,
.workspace-panel-suggestions button.selected {color: var(--text);background: color-mix(in srgb, var(--surface-selected) 74%, transparent);}
.workspace-panel-suggestions em {color: var(--muted);font-family: var(--ui-font);font-size: var(--ui-text-small);font-style: normal;}
.workspace-panel-picker-button {display: grid;grid-template-columns: minmax(0, 1fr) auto;gap: var(--density-radius);align-items: center;}
.workspace-panel-picker-button span:first-child {min-width: 0;overflow: hidden;text-overflow: ellipsis;white-space: nowrap;}
.workspace-panel-actions {display: grid;grid-template-columns: repeat(3, minmax(0, 1fr));gap: var(--ap-gap-small);padding-top: var(--density-pad-block);}
.workspace-panel-actions button,
.workspace-panel-compare-row button,
.workspace-panel-refresh,
.workspace-panel-commit,
.workspace-panel-commit-caret,
.workspace-panel-commit-message button,
.workspace-commit-menu button,
.workspace-compare-dialog button {border: var(--rule);border-color: color-mix(in srgb, var(--line) 78%, transparent);border-radius: calc(var(--px)*3);color: var(--text);background: color-mix(in srgb, var(--surface-selected) 72%, transparent);font-family: var(--ui-font);cursor: var(--cursor-pointer);}
.workspace-panel-actions button {min-width: 0;padding: var(--ap-gap-small) calc(var(--px)*3);overflow: hidden;font-size: var(--ui-text-small);text-overflow: ellipsis;white-space: nowrap;}
.workspace-panel-actions button:disabled,
.workspace-panel-compare-row button:disabled,
.workspace-panel-commit:disabled,
.workspace-panel-commit-caret:disabled,
.workspace-panel-commit-message button:disabled,
.workspace-commit-menu button:disabled {cursor: var(--cursor-default);opacity: .58;}
.workspace-panel-body {display: grid;flex: 1;min-height: 0;grid-template-rows: auto minmax(0, 1fr);gap: var(--ap-kind);overflow: hidden;}
.workspace-panel-tabs {display: grid;min-width: 0;grid-template-columns: repeat(3, max-content) minmax(0, 1fr);`
