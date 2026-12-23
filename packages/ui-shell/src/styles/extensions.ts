// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
export const extensionsStyles = `.extensions-panel {min-height: 0;}
.extensions-panel > .ds-panel-body {display: grid;grid-template-rows: auto auto auto auto minmax(0, 1fr);gap: var(--ap-gap);min-height: 0;}
.extensions-focused-agent,
.extensions-panel-controls {display: grid;gap: var(--density-gap);min-width: 0;}
.extensions-focused-agent {grid-template-columns: minmax(0, 1fr) max-content;align-items: center;column-gap: var(--ap-gap);row-gap: var(--ap-gap-small);min-height: calc(var(--px)*48);border: var(--px) solid color-mix(in srgb, var(--line) 64%, transparent);border-radius: var(--agent-pane-radius);padding: var(--density-gap) var(--ap-kind);background: color-mix(in srgb, var(--surface-selected) 38%, transparent);}
.extensions-focused-agent span,
.extensions-focused-agent strong,
.extensions-focused-agent small {min-width: 0;overflow: hidden;text-overflow: ellipsis;white-space: nowrap;}
.extensions-focused-agent span {grid-column: 1;grid-row: 1;color: var(--muted);font-size: var(--ui-text-small);font-weight: 600;letter-spacing: .06em;text-transform: uppercase;}
.extensions-focused-agent strong {grid-column: 1 / -1;grid-row: 2;color: var(--text);font-size: var(--ui-text);font-weight: 600;line-height: 1.2;}
.extensions-focused-agent small {grid-column: 2;grid-row: 1;color: var(--muted);font-size: var(--ui-text-small);line-height: 1;}
.extensions-panel input {width: 100%;min-height: calc(var(--density-row) + var(--density-pad-block));border: var(--px) solid color-mix(in srgb, var(--line) 78%, transparent);border-radius: var(--tooltip-radius);padding: var(--density-radius) var(--tooltip-pad-inline);background: color-mix(in srgb, var(--surface-selected) 72%, transparent);color: var(--text);font-family: var(--ui-font);font-size: var(--ui-text);outline: none;transition: border-color var(--desk-slide-duration);}
.extensions-panel input:focus {border-color: color-mix(in srgb, var(--accent) 54%, transparent);box-shadow: var(--window-shadow);}
.extensions-panel-controls {grid-template-columns: minmax(0, 1fr) max-content;align-items: center;}
.extensions-refresh {display: inline-grid;place-items: center;min-width: calc(var(--density-row) + var(--density-pad-block));min-height: calc(var(--density-row) + var(--density-pad-block));}
.extensions-filters {display: grid;grid-template-columns: repeat(3, minmax(0, 1fr));gap: var(--ap-gap-small);min-width: 0;}
.extensions-filters button {width: 100%;min-width: 0;border: var(--px) solid color-mix(in srgb, var(--line) 78%, transparent);border-radius: var(--tooltip-radius);padding: var(--density-pad-inline) var(--density-gap);background: transparent;color: var(--muted);font-family: var(--ui-font);font-size: var(--ui-text-small);font-weight: 500;}
.extensions-filters button[aria-pressed="true"] {border-color: color-mix(in srgb, var(--text) 64%, var(--line));background: var(--surface-selected);color: var(--text);}
.extensions-create-actions {display: grid;grid-template-columns: repeat(3, minmax(0, 1fr));gap: var(--density-radius);}
.extensions-create-actions h3 {grid-column: 1 / -1;margin: 0;color: var(--text);font-size: var(--ui-text-small);font-weight: 600;letter-spacing: .02em;}
.extensions-create-actions button,
.extension-composer button {border: var(--px) solid color-mix(in srgb, var(--line) 78%, transparent);border-radius: var(--tooltip-radius);padding: var(--density-pad-inline) var(--tooltip-pad-inline);background: color-mix(in srgb, var(--surface-selected) 72%, transparent);color: var(--text);font-family: var(--ui-font);font-size: var(--ui-text-small);cursor: var(--cursor-pointer);transition: border-color var(--desk-slide-duration), color var(--desk-slide-duration), background var(--desk-slide-duration);}
.extensions-create-actions button {display: inline-flex;align-items: center;justify-content: center;gap: var(--density-pad-inline);min-width: 0;white-space: nowrap;}
.extensions-create-actions button:hover,
.extension-composer button:hover {border-color: color-mix(in srgb, var(--accent) 54%, var(--line));color: var(--text);background: color-mix(in srgb, var(--accent) 7%, var(--surface-selected) 60%);}
.extension-composer {display: grid;gap: var(--density-gap);min-height: 0;max-height: min(50vh, calc(var(--px)*520));overflow: auto;padding: var(--density-gap);border: var(--px) solid color-mix(in srgb, var(--accent) 42%, var(--line));background: color-mix(in srgb, var(--surface-selected) 80%, transparent);}
.extension-composer header {display: flex;justify-content: space-between;align-items: center;gap: var(--density-gap);}
.extension-composer label {display: grid;gap: var(--ap-gap-small);color: var(--muted);font-size: var(--ui-text-small);}
.extension-composer label.extension-inline {grid-template-columns: max-content minmax(0, 1fr);align-items: center;}
.extension-composer textarea,
.extension-composer select {width: 100%;border: var(--px) solid color-mix(in srgb, var(--line) 78%, transparent);border-radius: var(--tooltip-radius);padding: var(--density-radius) var(--tooltip-pad-inline);background: color-mix(in srgb, var(--surface-selected) 72%, transparent);color: var(--text);font-family: var(--ui-font);font-size: var(--ui-text);outline: none;}
.extension-detail-actions button {border: var(--px) solid color-mix(in srgb, var(--line) 78%, transparent);border-radius: var(--tooltip-radius);padding: var(--ap-gap-small) var(--density-radius);color: var(--text);background: color-mix(in srgb, var(--surface-selected) 72%, transparent);font-family: var(--ui-font);font-size: var(--ui-text);cursor: var(--cursor-pointer);}
.extension-detail-actions button:hover:not(:disabled) {border-color: color-mix(in srgb, var(--text) 48%, transparent);}
.extension-detail-actions button:disabled {cursor: var(--cursor-default);opacity: .58;}
.extensions-panel-body {display: flex;flex-direction: column;flex: 1;min-height: 0;gap: var(--density-gap);}
.extensions-sections {display: flex;flex-direction: column;min-height: 0;gap: var(--tooltip-pad-inline);overflow: auto;scrollbar-width: thin;}
.extension-section {display: grid;grid-template-rows: auto auto;flex: 0 0 auto;min-height: 0;min-width: 0;border-top: var(--px) solid color-mix(in srgb, var(--line) 58%, transparent);}
.extension-section:first-child {border-top: 0;}
.extension-section header {display: flex;align-items: baseline;justify-content: space-between;min-width: 0;padding: var(--tooltip-pad-inline) var(--ap-gap-small) var(--ap-gap-small);color: var(--muted);}
.extension-section h3 {margin: 0;color: var(--muted);font-family: var(--ui-font);font-size: var(--ui-text-small);font-weight: 600;letter-spacing: .06em;text-transform: uppercase;}
.extension-section header span {font-size: var(--ui-text-small);font-variant-numeric: tabular-nums;}
.extension-section-list {display: grid;align-content: start;min-height: 0;gap: var(--density-pad-block);overflow: visible;}
.extension-row {display: grid;grid-template-columns: minmax(0, 1fr) max-content;gap: var(--tooltip-pad-inline);align-items: start;width: 100%;padding: var(--density-pad-inline) var(--ap-gap-small);border-left: calc(var(--px)*2) solid transparent;border-radius: var(--tooltip-radius);color: var(--text);transition: background var(--desk-slide-duration);}
.extension-row:hover,
.extension-row.selected {background: color-mix(in srgb, var(--accent) 8%, transparent);}
.extension-row.selected {border-left-color: color-mix(in srgb, var(--accent) 72%, transparent);}
.extension-row-select {display: grid;grid-template-columns: var(--top-h) minmax(0, 1fr);gap: var(--tooltip-pad-inline);align-items: start;min-width: 0;border: 0;padding: 0;background: transparent;color: var(--text);font: inherit;text-align: left;cursor: var(--cursor-pointer);}
.extension-row-kind {color: var(--muted);font-family: var(--ui-font);font-size: var(--ui-text-small);letter-spacing: .04em;line-height: 1.4;}
.extension-row-main {display: grid;gap: var(--density-pad-block);min-width: 0;}
.extension-row-main strong,
.extension-row-main span {overflow: hidden;text-overflow: ellipsis;white-space: nowrap;}
.extension-row-main strong {font-size: var(--ui-text);font-weight: 600;line-height: 1.2;}
.extension-row-main span {color: var(--muted);font-size: var(--ui-text-small);line-height: 1.3;}
.extension-row-actions {display: flex;gap: var(--ap-gap-small);align-items: center;}
.extension-row-actions button {display: inline-grid;place-items: center;width: calc(var(--ui-text-small) * 2);height: calc(var(--ui-text-small) * 2);border: var(--px) solid color-mix(in srgb, var(--line) 82%, transparent);border-radius: calc(var(--px)*594);padding: 0;background: color-mix(in srgb, var(--surface-selected) 72%, transparent);color: var(--text);cursor: var(--cursor-pointer);transition: border-color var(--desk-slide-duration), color var(--desk-slide-duration), background var(--desk-slide-duration);}
.extension-row-actions button:hover:not(:disabled) {border-color: color-mix(in srgb, var(--accent) 74%, var(--line));color: var(--text);}
.extension-row-actions button:disabled {cursor: var(--cursor-default);opacity: .34;}
.extensions-detail,
.extension-detail-card {min-width: 0;}
.extension-row > .extensions-detail {grid-column: 1 / -1;}
.extension-detail-card {display: grid;gap: var(--density-gap);margin-left: calc(var(--px)*41);padding: var(--density-gap) 0 calc(var(--px)*3);border-top: var(--px) solid color-mix(in srgb, var(--line) 70%, transparent);}
.extension-detail-card p {margin: 0;color: var(--muted);font-size: var(--ui-text-small);line-height: 1.45;}
.extension-detail-actions {display: flex;gap: var(--density-radius);flex-wrap: wrap;}
.extension-runtime-summary {display: grid;gap: var(--density-pad-inline);min-width: 0;border: var(--px) solid color-mix(in srgb, var(--line) 72%, transparent);border-radius: var(--agent-pane-radius);padding: var(--density-gap);background: color-mix(in srgb, var(--surface-selected) 54%, transparent);}
.extension-runtime-summary[data-extension-runtime-summary="home-proxy"] {border-color: color-mix(in srgb, var(--accent) 58%, var(--line));}
.extension-runtime-summary div {display: grid;gap: var(--density-pad-block);min-width: 0;}
.extension-runtime-summary span {color: var(--muted);font-size: var(--ui-text-small);font-weight: 700;letter-spacing: 0;}
.extension-runtime-summary strong {min-width: 0;overflow: hidden;color: var(--text);font-size: var(--ui-text-small);text-overflow: ellipsis;white-space: nowrap;}
.extension-runtime-summary p {margin: 0;color: var(--muted);font-size: var(--ui-text-small);line-height: 1.35;}
.extension-runtime-summary dl {display: grid;grid-template-columns: repeat(3, minmax(0, 1fr));gap: var(--density-pad-inline);margin: 0;}
.extension-runtime-summary dt {color: var(--muted);font-size: var(--ui-text-small);font-weight: 700;letter-spacing: 0;}
.extension-runtime-summary dd {min-width: 0;margin: 0;overflow: hidden;color: var(--text);font-size: var(--ui-text-small);text-overflow: ellipsis;white-space: nowrap;}
.extension-detail-grid {display: grid;gap: var(--density-pad-inline);margin: 0;}
.extension-detail-grid div {display: grid;grid-template-columns: calc(var(--px)*86) minmax(0, 1fr);gap: var(--density-gap);}
.extension-detail-grid dt {color: var(--muted);font-size: var(--ui-text-small);}
.extension-detail-grid dd {min-width: 0;margin: 0;overflow: hidden;text-overflow: ellipsis;}
.extension-audit-log {display: grid;gap: var(--ap-gap-small);border-top: var(--px) solid color-mix(in srgb, var(--line) 62%, transparent);padding-top: var(--density-gap);}
.extension-audit-log h4 {margin: 0;color: var(--muted);font-family: var(--ui-font);font-size: var(--ui-text-small);font-weight: 600;letter-spacing: 0;}
.extension-audit-log dl {display: grid;gap: var(--ap-gap-small);margin: 0;}
.extension-audit-log div {display: grid;grid-template-columns: calc(var(--px)*86) minmax(0, 1fr);gap: var(--density-gap);}
.extension-audit-log dt {color: var(--muted);font-size: var(--ui-text-small);}
.extension-audit-log dd {min-width: 0;margin: 0;overflow: hidden;text-overflow: ellipsis;}
.extension-config summary {cursor: var(--cursor-pointer);color: var(--text);font-size: var(--ui-text-small);}
.extension-config pre {max-height: calc(var(--px)*220);overflow: auto;padding: var(--density-gap);border: var(--rule);font-size: var(--ui-text-small);}
.extensions-message {margin: 0;color: var(--muted);font-size: var(--ui-text-small);line-height: 1.4;}
.extensions-message[data-state="error"] {color: var(--danger);}
.extensions-message[data-state="success"] {color: var(--status-idle);}
.extensions-message[data-state="ready"] {color: var(--status-idle);}
.extensions-message[data-state="warn"] {color: var(--muted);}
.extension-row[aria-busy="true"] .extension-row-main .extension-row-name::after {display: inline-block;width: var(--density-gap);height: var(--density-gap);margin-left: var(--tooltip-pad-inline);border: var(--px) solid color-mix(in srgb, var(--muted) 35%, transparent);border-top-color: var(--text);border-radius: 50%;content: "";animation: ds-spin calc(var(--ms)*800) linear infinite;}
.provider-accounts-intro,
.provider-account-heading,
.provider-account-editor-actions,
.provider-account-inline-form,
.provider-account-actions,
.provider-login-flow form {display: flex;align-items: center;gap: var(--tooltip-pad-inline);}
.provider-account-editor,
.provider-account-login-method,
.provider-login-flow,
.provider-account-delete {display: grid;gap: var(--density-gap);padding: var(--ap-kind);border: var(--px) solid color-mix(in srgb, var(--accent) 45%, var(--line));background: color-mix(in srgb, var(--panel) 84%, var(--accent) 16%);}
.provider-account-list {flex: 1 1 auto;min-height: 0;overflow: auto;display: grid;align-content: start;gap: var(--ap-chrome-small);padding-right: var(--density-pad-block);}
.provider-account-provider,
.provider-account-identity > span,
.provider-login-flow a {display: inline-flex;align-items: center;gap: var(--ap-gap-small);}
.provider-login-flow pre {max-height: var(--room-panel-w);margin: 0;padding: var(--density-gap);overflow: auto;white-space: pre-wrap;overflow-wrap: anywhere;border: var(--rule);background: color-mix(in srgb, var(--panel) 80%, black 20%);font-size: var(--ui-text-small);}`
