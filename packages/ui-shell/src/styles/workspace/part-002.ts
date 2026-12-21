// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
export const workspaceStylesPart002 = `display: block;overflow: hidden;text-overflow: ellipsis;white-space: nowrap;}
.workspace-file-viewer-header strong {font-size: var(--ui-text);}
.workspace-file-viewer-header span {color: var(--muted);font-size: var(--ui-text-small);}
.workspace-file-viewer-icon {display: grid;width: calc(var(--px)*24);height: calc(var(--px)*24);place-items: center;border: var(--px) solid color-mix(in srgb, var(--line) 64%, transparent);border-radius: calc(var(--px)*3);color: var(--accent);font-size: var(--ui-text-small);}
.workspace-file-viewer-header button {display: grid;width: calc(var(--px)*28);height: calc(var(--px)*28);place-items: center;border: var(--px) solid color-mix(in srgb, var(--line) 70%, transparent);border-radius: calc(var(--px)*3);padding: 0;color: var(--text);background: color-mix(in srgb, var(--surface-selected) 72%, transparent);font: inherit;cursor: var(--cursor-pointer);}
.workspace-file-viewer-header button:hover {color: var(--accent);}
.workspace-file-viewer-meta,
.workspace-file-viewer-notice {display: flex;min-width: 0;gap: var(--ap-kind);align-items: center;justify-content: space-between;padding: var(--density-pad-inline) var(--ap-kind);border-bottom: var(--px) solid color-mix(in srgb, var(--line) 52%, transparent);color: var(--muted);font-size: var(--ui-text-small);}
.workspace-file-viewer-meta em {color: var(--pane-added);font-style: normal;}
.workspace-file-viewer-meta strong {color: var(--pane-removed);font-weight: 400;}
.workspace-file-viewer-notice {justify-content: flex-start;color: var(--warning);}
.workspace-file-viewer-body {min-height: 0;overflow: auto;background: color-mix(in srgb, var(--panel) 88%, black);}
.workspace-code-viewer {display: grid;min-width: max-content;margin: 0;padding: var(--density-gap) 0 calc(var(--px)*14);color: var(--text);font: var(--ui-text-small)/1.45 var(--ui-font);tab-size: 2;}
.workspace-code-line {display: grid;grid-template-columns: calc(var(--px)*48) minmax(0, 1fr);min-height: calc(var(--px)*16);padding-right: calc(var(--px)*16);}
.workspace-code-line:hover {background: color-mix(in srgb, var(--surface-selected) 34%, transparent);}
.workspace-code-line-number {padding: 0 var(--ap-kind) 0 var(--density-gap);color: color-mix(in srgb, var(--muted) 64%, transparent);text-align: right;user-select: none;}
.workspace-code-line code {white-space: pre;}
.workspace-code-token.keyword,
.workspace-code-token.property {color: var(--pane-keyword);}
.workspace-code-token.string {color: var(--pane-string);}
.workspace-code-token.number {color: var(--pane-number);}
.workspace-code-token.comment {color: color-mix(in srgb, var(--muted) 78%, transparent);}
.workspace-compare-custom > span:nth-child(2) {display: grid;grid-template-columns: minmax(0, 1fr) auto;gap: var(--density-radius);}
.workspace-compare-custom input,
.workspace-compare-custom button,
.workspace-compare-custom em {font-family: var(--ui-font);font-size: var(--ui-text-small);}
.workspace-compare-custom button {padding: calc(var(--px)*3) var(--density-gap);}
.workspace-compare-custom em {color: var(--muted);font-style: normal;}
.workspace-panel {font-size: var(--ui-text-small);}
.workspace-panel-location {gap: var(--density-gap);padding-bottom: var(--ap-gap);}
.workspace-panel-field,
.workspace-panel-value-button,
.workspace-panel-value-input,
.workspace-panel-actions button,
.workspace-panel-compare-row,
.workspace-panel-compare-row button,
.workspace-panel-commit,
.workspace-panel-commit-caret,
.workspace-panel-commit-message textarea {font-size: var(--ui-text);}
.workspace-panel-field {grid-template-columns: calc(var(--px)*68) minmax(0, 1fr);}
.workspace-panel-value-button,
.workspace-panel-value-input {min-height: calc(var(--px)*28);padding: var(--ap-gap-small) var(--density-gap);}
.workspace-panel-actions {gap: var(--density-gap);padding-top: 0;}
.workspace-panel-actions button {min-height: calc(var(--px)*28);padding: var(--ap-gap-small) var(--density-gap);}
.workspace-panel-refresh,
.workspace-panel-commit-message button,
.workspace-file-viewer-header button {align-items: center;justify-content: center;}
.workspace-panel-refresh svg,
.workspace-panel-commit-message button svg,
.workspace-panel-commit-caret svg,
.workspace-panel-picker-button svg,
.workspace-panel-compare-row svg,
.workspace-file-viewer-header button svg,
.workspace-file-viewer-icon svg {display: block;flex: 0 0 auto;}
.workspace-change-list,
.workspace-change-tree,
.workspace-repo-tree,
.workspace-panel-git-status,
.workspace-panel-commit-message textarea,
.workspace-commit-menu,
.workspace-file-viewer {font-family: var(--font-mono);}
.workspace-change-list .workspace-file-icon,
.workspace-file-icon,
.workspace-change-status,
.workspace-change-row[data-workspace-repo-file-open]:hover .workspace-change-name,
.workspace-commit-menu button:hover:not(:disabled),
.workspace-commit-menu button[aria-checked="true"],
.workspace-action-dialog button:hover:not(:disabled),
.workspace-action-segment button[aria-pressed="true"],
.workspace-file-viewer-icon,
.workspace-file-viewer-header button:hover {color: var(--text);}
.workspace-change-status[data-status="added"],
.workspace-change-status[data-status="new"],
.workspace-change-add,
.workspace-file-viewer-meta em {color: var(--pane-added);}
.workspace-change-status[data-status="deleted"],
.workspace-change-status[data-status="removed"],
.workspace-change-del,
.workspace-file-viewer-meta strong {color: var(--pane-removed);}
.workspace-file-viewer {border-color: var(--line);}
.workspace-file-viewer-header {grid-template-columns: calc(var(--px)*28) minmax(0, 1fr) calc(var(--px)*30) calc(var(--px)*30);gap: var(--density-gap);}
.workspace-file-viewer-header strong {font-size: var(--ui-text);}
.workspace-file-viewer-header span,
.workspace-file-viewer-meta,
.workspace-file-viewer-notice {font-size: var(--ui-text-small);}
.workspace-file-viewer-icon {border-color: var(--line);color: var(--muted);}
.workspace-file-viewer-body {position: relative;min-height: 0;overflow: auto;overscroll-behavior: contain;scrollbar-gutter: stable;scrollbar-width: thin;contain: layout paint;}
.workspace-code-viewer {font: var(--ap-meta)/1.5 var(--font-mono);user-select: text;}`
