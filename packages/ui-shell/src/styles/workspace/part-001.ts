// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
export const workspaceStylesPart001 = `.workspace-panel-content {min-height: 0;overflow: auto;overscroll-behavior: contain;padding-right: var(--density-pad-block);scrollbar-gutter: stable;scrollbar-width: thin;}
.workspace-change-list,
.workspace-change-tree,
.workspace-repo-tree {display: grid;gap: var(--px);min-width: max-content;padding-bottom: calc(var(--px)*64);font-family: var(--ui-font);}
.workspace-change-list {min-width: 100%;}
.workspace-change-row {display: grid;grid-template-columns: calc(var(--px)*18) calc(var(--ui-text-small) * 2) minmax(10ch, 1fr) auto auto;gap: var(--tooltip-pad-inline);align-items: center;padding: var(--ap-gap-small) 0 var(--ap-gap-small) calc(var(--depth) * calc(var(--px)*16));color: var(--text);font-size: var(--ui-text-small);line-height: 1.2;}
.workspace-change-row.folder {font-size: var(--ui-text-small);}
.workspace-change-list .workspace-change-row.changed-file {grid-template-columns: calc(var(--ui-text-small) * 2) minmax(0, 1fr) calc(var(--ui-text-small) * 2);gap: var(--tooltip-pad-inline);min-width: 0;padding: var(--ap-gap-small) var(--density-pad-block);}
.workspace-change-list .workspace-file-icon {width: calc(var(--ui-text-small) * 2);min-width: calc(var(--ui-text-small) * 2);color: color-mix(in srgb, var(--muted) 76%, var(--accent));}
.workspace-change-file-text {display: grid;grid-template-columns: minmax(0, max-content) minmax(0, 1fr);min-width: 0;align-items: baseline;gap: var(--tooltip-pad-inline);}
.workspace-change-name,
.workspace-change-path {min-width: 0;overflow: hidden;text-overflow: ellipsis;white-space: nowrap;}
.workspace-change-path {color: var(--muted);}
.workspace-change-status {justify-self: end;color: color-mix(in srgb, var(--accent) 58%, var(--muted));font-weight: 700;}
.workspace-change-status[data-status="added"],
.workspace-change-status[data-status="new"],
.workspace-change-add {color: var(--pane-added);}
.workspace-change-status[data-status="deleted"],
.workspace-change-status[data-status="removed"],
.workspace-change-del {color: var(--pane-removed);}
.workspace-change-row[data-workspace-repo-file-open] {cursor: pointer;}
.workspace-change-row[data-workspace-repo-file-open]:hover .workspace-change-name {color: var(--accent);}
.workspace-file-icon {display: inline-grid;width: calc(var(--ui-text-small) * 2);min-width: calc(var(--ui-text-small) * 2);place-items: center;color: color-mix(in srgb, var(--muted) 82%, var(--accent));font-size: var(--ui-text-small);line-height: 1;white-space: nowrap;}
.workspace-change-chevron {width: calc(var(--px)*18);border: 0;padding: 0;color: var(--muted);background: transparent;font: inherit;text-align: center;}
button.workspace-change-chevron:not(:disabled) {cursor: pointer;}
button.workspace-change-chevron:hover:not(:disabled) {color: var(--text);}
.workspace-change-name {min-width: 0;overflow: hidden;text-overflow: ellipsis;white-space: nowrap;}
.workspace-change-add {color: var(--pane-added);}
.workspace-change-del {color: var(--pane-removed);}
.workspace-panel-footer {display: grid;grid-template-columns: minmax(0, 1fr);gap: var(--tooltip-pad-inline);border-top: var(--px) solid color-mix(in srgb, var(--line) 58%, transparent);padding-top: var(--density-gap);padding-bottom: var(--density-pad-block);}
.workspace-panel-git-status {overflow: hidden;color: var(--muted);font-family: var(--ui-font);font-size: var(--ui-text-small);text-overflow: ellipsis;white-space: nowrap;}
.workspace-panel-git-status[data-state="error"] {color: var(--danger);}
.workspace-panel-git-status[data-state="success"] {color: var(--status-idle);}
.workspace-panel-commit-message {display: grid;grid-template-columns: minmax(0, 1fr) calc(var(--px)*32);gap: var(--density-radius);min-width: 0;}
.workspace-panel-commit-message textarea {min-width: 0;min-height: calc(var(--px)*30);max-height: calc(var(--px)*108);border: var(--px) solid color-mix(in srgb, var(--line) 72%, transparent);border-radius: var(--tooltip-radius);padding: var(--tooltip-pad-inline) var(--density-gap);resize: none;overflow-y: hidden;color: var(--text);background: color-mix(in srgb, var(--surface-selected) 66%, transparent);font: var(--ui-text-small)/1.35 var(--ui-font);outline: none;}
.workspace-panel-commit-message textarea:focus {border-color: color-mix(in srgb, var(--accent) 62%, var(--line));}
.workspace-panel-commit-message button {display: grid;place-items: center;padding: 0;}
.workspace-panel-button-spinner {width: calc(var(--px)*14);height: calc(var(--px)*14);border: calc(var(--px)*2) solid color-mix(in srgb, var(--muted) 34%, transparent);border-top-color: var(--accent);border-radius: calc(var(--px)*594);animation: freeform-spin calc(var(--ms)*728) linear infinite;}
.workspace-panel-footer-actions {display: grid;position: relative;grid-template-columns: minmax(0, 1fr) var(--top-h);gap: 0;align-items: center;min-width: 0;width: 100%;justify-self: stretch;}
.workspace-panel-commit {display: inline-grid;grid-template-columns: auto minmax(0, auto);gap: var(--density-gap);align-items: center;justify-content: center;min-width: 0;min-height: var(--top-h);border-right-width: 0;border-radius: calc(var(--px)*3) 0 0 calc(var(--px)*3);padding: var(--density-gap) var(--ap-kind);font-size: var(--ui-text-small);}
.workspace-panel-commit-label {min-width: 0;overflow: hidden;text-overflow: ellipsis;white-space: nowrap;}
.workspace-panel-commit-caret {align-self: stretch;min-width: var(--top-h);min-height: var(--top-h);border-radius: 0 calc(var(--px)*3) calc(var(--px)*3) 0;padding: 0;font-size: var(--ui-text-small);}
.workspace-commit-menu {position: absolute;right: 0;bottom: calc(100% + var(--density-radius));left: 0;z-index: var(--z-modal);width: 100%;overflow: hidden;border: var(--px) solid color-mix(in srgb, var(--accent) 54%, var(--line));border-radius: var(--agent-pane-radius);background: var(--panel);box-shadow: var(--window-shadow);font-family: var(--ui-font);}
.workspace-commit-menu button {display: grid;width: 100%;min-height: calc(var(--px)*24);grid-template-columns: calc(var(--ui-text-small) * 2) minmax(0, 1fr) calc(var(--px)*18);gap: var(--ap-kind);align-items: baseline;border: 0;border-radius: var(--tooltip-radius);padding: var(--density-pad-block) var(--density-gap);color: var(--text);background: transparent;font: inherit;font-size: var(--ui-text);text-align: left;}
.workspace-commit-menu button em {color: var(--text);font-style: normal;text-align: right;}
.workspace-commit-menu button:hover:not(:disabled),
.workspace-commit-menu button[aria-checked="true"] {color: var(--accent);outline: none;}
.workspace-compare-overlay {position: fixed;inset: 0;z-index: var(--z-modal);display: grid;align-items: start;justify-items: start;padding: calc(var(--px)*124) 0 0 calc(calc(var(--px)*64) + var(--terminal-app-sidebar-width, (var(--px) * 224)) + calc(var(--px)*28));background: color-mix(in srgb, black 48%, transparent);}
.workspace-compare-dialog {grid-template-rows: auto minmax(0, 1fr) auto;width: min(calc(var(--px)*420), calc(100vw - calc(var(--px)*48)));max-height: calc(100vh - (var(--px) * 160));}
.workspace-action-overlay {position: fixed;inset: 0;z-index: var(--z-modal);display: grid;align-items: start;justify-items: start;padding: calc(var(--px)*112) 0 0 calc(calc(var(--px)*64) + var(--terminal-app-sidebar-width, (var(--px) * 224)) + calc(var(--px)*24));background: color-mix(in srgb, black 50%, transparent);}
.workspace-action-dialog {display: grid;width: min(calc(var(--px)*440), calc(100vw - calc(var(--px)*48)));max-height: calc(100vh - var(--workflow-panel-w));grid-template-rows: auto minmax(0, 1fr) auto;overflow: hidden;border: var(--px) solid color-mix(in srgb, var(--accent) 50%, var(--line));border-radius: var(--agent-pane-radius);background: var(--panel);box-shadow: var(--window-shadow);color: var(--text);font-family: var(--ui-font);}
.workspace-action-dialog header,
.workspace-action-dialog footer {display: grid;align-items: center;gap: var(--density-gap);border-color: color-mix(in srgb, var(--line) 68%, transparent);}
.workspace-action-dialog header {grid-template-columns: minmax(0, 1fr) calc(var(--px)*30);border-bottom: var(--px) solid color-mix(in srgb, var(--line) 68%, transparent);padding: var(--ap-chrome-small) var(--ap-kind);}
.workspace-action-dialog header strong {overflow: hidden;font-size: var(--ui-text);text-overflow: ellipsis;white-space: nowrap;}
.workspace-action-dialog footer {grid-template-columns: minmax(0, 1fr) minmax(calc(var(--px)*84), auto);border-top: var(--px) solid color-mix(in srgb, var(--line) 68%, transparent);padding: var(--ap-chrome-small) var(--ap-kind);}
.workspace-action-dialog button,
.workspace-action-link {border: var(--px) solid color-mix(in srgb, var(--line) 76%, transparent);border-radius: calc(var(--px)*3);color: var(--text);background: color-mix(in srgb, var(--surface-selected) 72%, transparent);font: var(--ap-gap)/1.2 var(--ui-font);}
.workspace-action-dialog button {min-height: calc(var(--px)*28);padding: var(--density-pad-inline) var(--density-gap);cursor: pointer;}
.workspace-action-dialog button:hover:not(:disabled) {border-color: color-mix(in srgb, var(--accent) 58%, var(--line));color: var(--accent);}
.workspace-action-dialog button:disabled {cursor: default;opacity: .58;}
.workspace-action-dialog button.danger {border-color: color-mix(in srgb, var(--danger) 58%, var(--line));color: var(--danger);}
.workspace-action-body {display: grid;gap: var(--ap-kind);overflow: auto;padding: var(--ap-gap);}
.workspace-action-segment {display: grid;grid-template-columns: repeat(2, minmax(0, 1fr));gap: var(--ap-gap-small);}
.workspace-action-segment button[aria-pressed="true"] {border-color: color-mix(in srgb, var(--accent) 62%, var(--line));color: var(--accent);}
.workspace-action-field {display: grid;gap: var(--density-pad-inline);color: var(--muted);font-size: var(--ui-text-small);text-transform: lowercase;}
.workspace-action-field input,
.workspace-action-field textarea {width: 100%;min-width: 0;border: var(--px) solid color-mix(in srgb, var(--line) 72%, transparent);border-radius: calc(var(--px)*3);padding: var(--tooltip-pad-inline) var(--density-gap);color: var(--text);background: color-mix(in srgb, var(--surface-selected) 66%, transparent);font: var(--ap-gap)/1.35 var(--ui-font);outline: none;text-transform: none;}
.workspace-action-field textarea {resize: vertical;}
.workspace-action-field input:focus,
.workspace-action-field textarea:focus {border-color: color-mix(in srgb, var(--accent) 62%, var(--line));}
.workspace-action-note,
.workspace-action-message,
.workspace-action-blockers,
.workspace-action-summary {margin: 0;color: var(--muted);font: var(--ui-text-small)/1.35 var(--ui-font);}
.workspace-action-message[data-state="error"],
.workspace-action-blockers {color: var(--danger);}
.workspace-action-message[data-state="success"] {color: var(--status-idle);}
.workspace-action-summary {display: grid;gap: var(--ap-gap-small);}
.workspace-action-summary span,
.workspace-action-blockers strong {color: var(--muted);font-size: var(--ui-text-small);text-transform: uppercase;}
.workspace-action-summary strong,
.workspace-action-summary em,
.workspace-action-blockers span,
.workspace-action-link {overflow: hidden;text-overflow: ellipsis;white-space: nowrap;}
.workspace-action-summary em {font-style: normal;}
.workspace-action-blockers {display: grid;gap: var(--ap-gap-small);border: var(--px) solid color-mix(in srgb, var(--danger) 58%, var(--line));border-radius: var(--agent-pane-radius);padding: var(--density-gap);}
.workspace-action-check {display: grid;grid-template-columns: calc(var(--px)*16) minmax(0, 1fr);gap: var(--tooltip-pad-inline);align-items: start;color: var(--muted);font: var(--ui-text-small)/1.35 var(--ui-font);}
.workspace-action-check input {margin: var(--px) 0 0;}
.workspace-action-link {display: block;padding: var(--tooltip-pad-inline) var(--density-gap);text-decoration: none;}
.workspace-compare-options {border-top: var(--px) solid color-mix(in srgb, var(--line) 64%, transparent);border-bottom: var(--px) solid color-mix(in srgb, var(--line) 64%, transparent);}
.workspace-compare-custom {display: grid;gap: var(--density-radius);padding: var(--density-gap) var(--ap-gap) var(--ap-kind);color: var(--muted);font: inherit;font-size: var(--ui-text);}
.workspace-compare-custom > span:first-child {color: var(--muted);font: inherit;font-size: var(--ui-text-small);text-transform: uppercase;}
.workspace-file-viewer-overlay {position: fixed;inset: 0;z-index: var(--z-modal);display: grid;place-items: center;padding: calc(var(--px)*32);background: color-mix(in srgb, black 54%, transparent);}
.workspace-file-viewer {display: grid;grid-template-rows: auto auto auto minmax(0, 1fr);width: min(calc(var(--px)*980), calc(100vw - calc(var(--px)*64)));max-height: min(calc(var(--px)*780), calc(100vh - calc(var(--px)*64)));min-height: min(calc(var(--px)*520), calc(100vh - calc(var(--px)*64)));overflow: hidden;border: var(--px) solid color-mix(in srgb, var(--accent) 50%, var(--line));border-radius: var(--agent-pane-radius);background: var(--panel);box-shadow: var(--window-shadow);color: var(--text);font-family: var(--ui-font);}
.workspace-file-viewer-header {display: grid;grid-template-columns: calc(var(--px)*28) minmax(0, 1fr) calc(var(--px)*32) calc(var(--px)*32);gap: var(--density-gap);align-items: center;padding: var(--ap-chrome-small) var(--ap-kind);border-bottom: var(--px) solid color-mix(in srgb, var(--line) 68%, transparent);}
.workspace-file-viewer-header strong,
.workspace-file-viewer-header span {`
