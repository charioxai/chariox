// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
export const terminalStylesPart002 = `.sidebar-create-session-dialog,
dialog.passkey-popup .ds-modal-inner {display: grid;width: min(calc(var(--px)*720), calc(100vw - calc(var(--px)*48)));max-height: calc(100vh - calc(var(--px)*48));grid-template-rows: auto minmax(0, 1fr) auto;gap: var(--ap-gap);border: var(--px) solid color-mix(in srgb, var(--accent) 62%, transparent);border-radius: var(--agent-pane-radius);padding: calc(var(--px)*14);background: var(--panel);box-shadow: var(--window-shadow);font-family: var(--ui-font);}
.sidebar-create-session-dialog header,
.sidebar-create-session-dialog footer,
dialog.passkey-popup .ds-modal-footer {display: flex;align-items: center;justify-content: space-between;gap: calc(var(--px)*16);}
.sidebar-create-session-dialog header button,
.sidebar-create-session-dialog footer button,
dialog.passkey-popup .ds-modal-footer button {border: var(--px) solid color-mix(in srgb, var(--line) 80%, transparent);border-radius: calc(var(--px)*3);padding: var(--density-pad-inline) var(--density-gap);color: var(--text);background: color-mix(in srgb, var(--panel) 74%, transparent);font-family: var(--ui-font);font-size: var(--ui-text-small);cursor: var(--cursor-pointer);}
.sidebar-create-session-dialog header button:hover,
.sidebar-create-session-dialog footer button:hover,
dialog.passkey-popup .ds-modal-footer button:hover:not(:disabled) {border-color: color-mix(in srgb, var(--text) 54%, transparent);}
dialog.passkey-popup .ds-modal-inner {width: min(calc(var(--px)*520), calc(100vw - calc(var(--px)*48)));grid-template-rows: minmax(0, 1fr) auto;overflow: auto;}
dialog.passkey-popup .ds-modal-inner:not([data-phone-sheet]) {animation: none;}
dialog.passkey-popup .ds-modal-footer {padding: 0;border: 0;}
dialog.passkey-popup .ds-modal-footer button[data-variant="ghost"] { background: transparent; }
dialog.passkey-popup .ds-modal-body {display: grid;align-content: start;gap: var(--ap-gap);padding: var(--ap-gap-small);margin: calc(var(--px)*-4);color: var(--text);font-size: var(--ui-text-small);}
dialog.passkey-popup section { display: grid; gap: var(--ap-gap); }
dialog.passkey-popup section p { margin: 0; }
dialog.passkey-popup summary { cursor: var(--cursor-pointer); }
.drawer-empty,
.drawer-muted {margin: 0;color: var(--muted);font-family: var(--ui-font);font-size: var(--ui-text-small);line-height: 1.5;}`
