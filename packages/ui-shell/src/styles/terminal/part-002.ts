// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
export const terminalStylesPart002 = `.session-detail-config span,
.session-detail-config em {min-width: 0;overflow: hidden;text-overflow: ellipsis;white-space: nowrap;}
.session-detail-config span {color: var(--text);}
.session-detail-config em {color: var(--muted);font-style: normal;}
.session-detail-config-button:hover span,
.session-detail-config-button:focus-visible span,
.session-detail-config-button:hover em,
.session-detail-config-button:focus-visible em {color: var(--accent);}
.session-detail-config-button:disabled {cursor: not-allowed;opacity: 0.58;}
.session-detail-config-button:disabled span,
.session-detail-config-button:disabled em,
.session-detail-config-button:disabled:hover span,
.session-detail-config-button:disabled:hover em {color: var(--muted);}
.session-detail-config-button:focus-visible {outline: none;}
.sidebar-create-session-overlay {position: fixed;inset: 0;z-index: var(--z-modal);display: grid;place-items: center;padding: calc(var(--px)*24);background: color-mix(in srgb, black 58%, transparent);}
.sidebar-create-session-dialog,
dialog.passkey-popup .ds-modal-inner {display: grid;width: min(calc(var(--px)*720), calc(100vw - calc(var(--px)*48)));max-height: calc(100vh - calc(var(--px)*48));grid-template-rows: auto minmax(0, 1fr) auto;gap: var(--ap-gap);border: var(--px) solid color-mix(in srgb, var(--accent) 62%, transparent);border-radius: var(--agent-pane-radius);padding: calc(var(--px)*14);background: var(--panel);box-shadow: var(--window-shadow);font-family: var(--ui-font);}
.sidebar-create-session-dialog header,
.sidebar-create-session-dialog footer,
dialog.passkey-popup .ds-modal-footer {display: flex;align-items: center;justify-content: space-between;gap: calc(var(--px)*16);}
.sidebar-create-session-dialog header strong {color: var(--text);font-size: var(--ui-text);font-weight: 700;}
.sidebar-create-session-dialog header button,
.sidebar-create-session-dialog footer button,
dialog.passkey-popup .ds-modal-footer button {border: var(--px) solid color-mix(in srgb, var(--line) 80%, transparent);border-radius: calc(var(--px)*3);padding: var(--density-pad-inline) var(--density-gap);color: var(--text);background: color-mix(in srgb, var(--panel) 74%, transparent);font-family: var(--ui-font);font-size: var(--ui-text-small);cursor: pointer;}
.sidebar-create-session-dialog header button:hover,
.sidebar-create-session-dialog footer button:hover,
dialog.passkey-popup .ds-modal-footer button:hover:not(:disabled) {border-color: color-mix(in srgb, var(--text) 54%, transparent);}
.sidebar-create-session-dialog footer span {min-width: 0;overflow: hidden;color: var(--muted);font-size: var(--ui-text-small);text-overflow: ellipsis;white-space: nowrap;}
dialog.passkey-popup .ds-modal-inner {width: min(calc(var(--px)*520), calc(100vw - calc(var(--px)*48)));grid-template-rows: minmax(0, 1fr) auto;animation: none;overflow: auto;}
dialog.passkey-popup .ds-modal-footer {padding: 0;border: 0;}
dialog.passkey-popup .ds-modal-footer button[data-variant="ghost"] { background: transparent; }
dialog.passkey-popup .ds-modal-body {display: grid;align-content: start;gap: var(--ap-gap);padding: var(--ap-gap-small);margin: calc(var(--px)*-4);color: var(--text);font-size: var(--ui-text-small);}
dialog.passkey-popup section { display: grid; gap: var(--ap-gap); }
dialog.passkey-popup section p { margin: 0; }
dialog.passkey-popup summary { cursor: pointer; }
.sidebar-create-session-menu {display: grid;min-height: 0;align-content: start;gap: var(--px);overflow-y: auto;}
.sidebar-create-row {display: grid;min-width: 0;min-height: calc(var(--px)*32);grid-template-columns: calc(var(--px)*18) calc(var(--px)*150) minmax(0, 1fr) calc(var(--px)*58);column-gap: var(--ap-gap);align-items: center;border-radius: var(--tooltip-radius);padding: var(--px) var(--density-pad-block);color: var(--text);font-size: var(--ui-text-small);}
.sidebar-create-session-dialog[data-mode="managed-machine"] .sidebar-create-row {grid-template-columns: 1.125rem 13rem minmax(0, 1fr) 3.625rem;}
.sidebar-create-row.selected {background: color-mix(in srgb, var(--panel) 52%, transparent);}
.sidebar-create-marker {display: inline-grid;place-items: center;color: var(--accent);}
.sidebar-create-label {min-width: 0;border: 0;padding: 0;overflow: hidden;color: inherit;background: transparent;font-family: inherit;font-size: inherit;text-align: right;text-overflow: ellipsis;white-space: nowrap;cursor: pointer;}
.sidebar-create-value {min-width: 0;overflow: hidden;color: var(--muted);text-overflow: ellipsis;white-space: nowrap;}
.sidebar-create-value.editing {overflow: visible;white-space: normal;}
.sidebar-create-value-stack {display: grid;min-width: 0;gap: var(--px);}
.sidebar-create-value-stack span,
.sidebar-create-value-stack small {min-width: 0;overflow: hidden;text-overflow: ellipsis;white-space: nowrap;}
.sidebar-create-value-stack small {color: color-mix(in srgb, var(--muted) 72%, transparent);font-size: var(--ui-text-small);}
.sidebar-create-cycles {display: inline-flex;justify-content: end;gap: var(--ap-gap-small);}
.sidebar-create-cycles button {width: calc(var(--px)*24);height: calc(var(--ui-text-small) * 2);border: var(--px) solid color-mix(in srgb, var(--line) 80%, transparent);border-radius: var(--tooltip-radius);color: var(--text);background: transparent;font-family: var(--ui-font);cursor: pointer;}
.sidebar-create-workspace-editor,
.sidebar-create-suggestions {display: grid;min-width: 0;gap: var(--ap-gap-small);}
.drawer-empty,
.drawer-muted {margin: 0;color: var(--muted);font-family: var(--ui-font);font-size: var(--ui-text-small);line-height: 1.5;}`
