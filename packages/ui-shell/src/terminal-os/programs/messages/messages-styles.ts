// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { communicationMaterial } from "../communication-material.js"

// Scoped styles for the built-in Messages App window (row 1039). Uses only Chariox palette
// and registry tokens, with desktop 2-pane layout, phone stack navigation, >= 44px touch
// targets, and 0px horizontal overflow.
export const messagesProgramStyles = `
.terminal-os .messages-window { display: flex; flex-direction: column; height: 100%; min-height: 0; width: 100%; max-width: 100%; overflow-x: hidden; background: var(--paper); color: var(--ink); }
.terminal-os .messages-header { display: flex; align-items: center; justify-content: space-between; gap: var(--density-gap); padding: var(--density-gap) calc(var(--density-gap) * 2); border-bottom: var(--rule); background: var(--panel); flex: none; }
.terminal-os .messages-header-left { display: flex; align-items: center; gap: var(--density-gap); min-width: 0; }
.terminal-os .messages-title { margin: 0; font: inherit; font-weight: 600; white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
.terminal-os .messages-header-actions { display: flex; align-items: center; gap: var(--density-pad-block); flex: none; }
.terminal-os .messages-btn { display: inline-flex; align-items: center; justify-content: center; gap: calc(var(--px) * 6); min-height: calc(var(--px) * 44); min-width: calc(var(--px) * 44); padding: 0 calc(var(--px) * 14); border-radius: var(--density-radius); border: var(--rule); background: var(--panel); color: var(--ink); font: inherit; font-weight: 500; cursor: var(--cursor-pointer); }
.terminal-os .messages-btn .icon { width: var(--nav-compact-icon-size); height: var(--nav-compact-icon-size); flex: none; }
.terminal-os .messages-btn:hover:not(:disabled) { background: var(--surface-hover); }
.terminal-os .messages-btn:focus-visible { outline: calc(var(--px) * 2) solid var(--pane-focus-border); outline-offset: var(--px); }
.terminal-os .messages-btn:disabled { opacity: 0.5; cursor: var(--cursor-default); }
.terminal-os .messages-btn-primary { background: var(--ink); border-color: var(--ink); color: var(--paper); }
.terminal-os .messages-btn-primary:hover:not(:disabled) { opacity: 0.9; background: var(--ink); }
.terminal-os .messages-btn-danger { color: var(--danger); }
.terminal-os .messages-error-bar { display: flex; align-items: center; justify-content: space-between; gap: var(--density-gap); padding: var(--density-gap) calc(var(--density-gap) * 2); background: color-mix(in srgb, var(--danger) 8%, var(--panel)); color: var(--danger); border-bottom: var(--px) solid color-mix(in srgb, var(--danger) 30%, var(--line)); flex: none; }
.terminal-os .messages-body { display: flex; flex: 1 1 auto; min-height: 0; width: 100%; overflow: hidden; }
.terminal-os .messages-sidebar { width: calc(var(--px) * 300); max-width: 42%; border-right: var(--rule); display: flex; flex-direction: column; min-height: 0; overflow-y: auto; }
.terminal-os .messages-window[data-compact="true"] .messages-sidebar { width: 100%; max-width: 100%; border-right: 0; }
.terminal-os .messages-thread-row { display: flex; align-items: center; justify-content: space-between; gap: var(--density-gap); width: 100%; min-height: calc(var(--px) * 56); padding: var(--density-gap) calc(var(--density-gap) * 2); border: 0; border-bottom: var(--rule); background: transparent; color: inherit; font: inherit; text-align: left; cursor: var(--cursor-pointer); }
.terminal-os .messages-thread-row:hover { background: var(--surface-hover); }
.terminal-os .messages-thread-row[data-selected="true"] { background: var(--surface-selected); }
.terminal-os .messages-thread-main { min-width: 0; flex: 1 1 auto; }
.terminal-os .messages-thread-name { font-weight: 600; white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
.terminal-os .messages-thread-preview { color: var(--muted); white-space: nowrap; overflow: hidden; text-overflow: ellipsis; margin-top: calc(var(--px) * 2); }
.terminal-os .messages-thread-meta { display: flex; flex-direction: column; align-items: flex-end; gap: var(--density-pad-block); flex: none; }
.terminal-os .messages-time { color: var(--muted); font-variant-numeric: tabular-nums; white-space: nowrap; }
.terminal-os .messages-unread-pill { display: inline-grid; place-items: center; min-width: calc(var(--px) * 20); height: calc(var(--px) * 20); padding: 0 calc(var(--px) * 6); border-radius: calc(var(--px) * 999); background: color-mix(in srgb, var(--status-unread) 76%, var(--ink)); color: var(--paper); font-weight: 650; line-height: 1; font-variant-numeric: tabular-nums; }
:root[data-theme="dark"] .terminal-os .messages-unread-pill { background: var(--status-unread); color: var(--paper); }
.terminal-os .messages-main { flex: 1 1 auto; min-width: 0; min-height: 0; display: flex; flex-direction: column; }
.terminal-os .messages-thread-header { display: flex; align-items: center; justify-content: space-between; gap: var(--density-gap); padding: var(--density-gap) calc(var(--density-gap) * 2); border-bottom: var(--rule); background: var(--panel); flex: none; }
.terminal-os .messages-thread-title-group { min-width: 0; flex: 1 1 auto; }
.terminal-os .messages-thread-title { margin: 0; font: inherit; font-weight: 600; white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
.terminal-os .messages-thread-sub { color: var(--muted); }
.terminal-os .messages-scroll { flex: 1 1 auto; min-height: 0; overflow-y: auto; padding: calc(var(--density-gap) * 2); display: flex; flex-direction: column; gap: var(--density-gap); }
.terminal-os .messages-scroll > time { align-self: center; }
.terminal-os .messages-bubble-wrap { display: flex; flex-direction: column; max-width: 82%; }
.terminal-os .messages-bubble-wrap[data-direction="inbound"] { align-self: flex-start; align-items: flex-start; }
.terminal-os .messages-bubble-wrap[data-direction="outbound"] { align-self: flex-end; align-items: flex-end; }
.terminal-os .messages-bubble { padding: calc(var(--px) * 10) calc(var(--px) * 14); border-radius: calc(var(--px) * 14); line-height: 1.4; white-space: pre-wrap; word-break: break-word; }
.terminal-os .messages-bubble:focus-visible, .terminal-os .messages-bubble[data-menu-open] { outline: calc(var(--px) * 2) solid var(--pane-focus-border); outline-offset: calc(var(--px) * 2); }
.terminal-os .messages-bubble-wrap[data-direction="inbound"] .messages-bubble { background: var(--panel); border: var(--rule); color: var(--ink); }
.terminal-os .messages-bubble-wrap[data-direction="outbound"] .messages-bubble { background: var(--ink); color: var(--paper); }
.terminal-os .messages-bubble-wrap[data-state="uncertain"] .messages-bubble { background: var(--panel); border: var(--rule); color: var(--ink); }
.terminal-os .messages-bubble-wrap[data-state="failed"] .messages-bubble { background: color-mix(in srgb, var(--danger) 10%, var(--panel)); border: var(--px) solid color-mix(in srgb, var(--danger) 36%, var(--line)); color: var(--ink); }
.terminal-os .messages-bubble-meta { display: flex; align-items: center; gap: var(--density-gap); margin-top: calc(var(--px) * 3); color: var(--muted); }
.terminal-os .messages-uncertain-row { display: flex; align-items: center; gap: var(--density-gap); margin-top: var(--density-pad-block); color: var(--muted); }
.terminal-os .messages-failed-row { display: flex; align-items: center; gap: var(--density-gap); margin-top: var(--density-pad-block); color: var(--danger); }
.terminal-os .messages-composer { display: flex; align-items: flex-end; gap: var(--density-gap); padding: var(--density-gap) calc(var(--density-gap) * 2); border-top: var(--rule); background: var(--panel); flex: none; }
.terminal-os .messages-compose-actions { display: flex; align-items: center; justify-content: flex-end; gap: var(--density-gap); }
.terminal-os .messages-mic-btn { padding: 0; border-radius: calc(var(--px) * 999); flex: 0 0 auto; }
.terminal-os .messages-mic-btn .icon { width: calc(var(--px) * 20); height: calc(var(--px) * 20); }
.terminal-os .messages-mic-btn[data-dictation-phase="listening"] { background: color-mix(in srgb, var(--ink) 8%, transparent); border-color: color-mix(in srgb, var(--ink) 16%, transparent); color: var(--ink); }
.terminal-os .messages-dictation-slot { display: flex; flex-direction: column; gap: var(--density-pad-block); padding: var(--density-pad-block) calc(var(--density-gap) * 2); background: var(--panel); border-top: var(--rule); flex: none; }
.terminal-os .messages-panel .messages-dictation-slot { padding: 0; border-top: 0; background: transparent; }
.terminal-os .messages-input { flex: 1 1 auto; min-width: 0; box-sizing: border-box; min-height: calc(var(--px) * 44); padding: calc(var(--px) * 10) calc(var(--px) * 12); border-radius: var(--density-radius); border: var(--rule); background: var(--paper); color: var(--ink); font: inherit; }
.terminal-os .messages-readonly-bar { padding: calc(var(--density-gap) * 1.5); border-top: var(--rule); background: var(--panel); color: var(--muted); text-align: center; }
.terminal-os .messages-locked-bar { display: flex; align-items: center; justify-content: space-between; gap: var(--density-gap); padding: var(--density-gap) calc(var(--density-gap) * 2); border-bottom: var(--rule); background: var(--panel); color: var(--muted); }
.terminal-os .messages-bubble[data-text-locked] { opacity: .7; }
.terminal-os .messages-panel { flex: 1 1 auto; min-height: 0; overflow-y: auto; padding: calc(var(--density-gap) * 2); display: flex; flex-direction: column; gap: calc(var(--density-gap) * 1.5); }
.terminal-os .messages-field { display: flex; flex-direction: column; gap: var(--density-pad-block); }
.terminal-os .messages-label { font-weight: 600; color: var(--muted); }
.terminal-os .messages-contact-list { display: flex; flex-direction: column; border: var(--rule); border-radius: var(--density-radius); background: var(--panel); overflow: hidden; max-height: calc(var(--px) * 220); overflow-y: auto; }
.terminal-os .messages-contact-item { display: flex; align-items: center; justify-content: space-between; gap: var(--density-gap); min-height: calc(var(--px) * 44); padding: var(--density-gap) calc(var(--px) * 12); border: 0; border-bottom: var(--rule); background: transparent; color: inherit; font: inherit; text-align: left; cursor: var(--cursor-pointer); }
.terminal-os .messages-contact-item:hover { background: var(--surface-hover); }
.terminal-os .messages-contact-item:last-child { border-bottom: 0; }
.terminal-os .messages-empty { padding: calc(var(--px) * 28) calc(var(--px) * 18); text-align: center; color: var(--muted); }
.terminal-os .messages-rule-card { border: var(--rule); border-radius: var(--density-radius); background: var(--panel); padding: calc(var(--px) * 12); display: flex; flex-direction: column; gap: var(--density-gap); }
.terminal-os .messages-rule-row { display: flex; align-items: center; justify-content: space-between; gap: var(--density-gap); flex-wrap: wrap; }
.terminal-os [data-action="messages-compose-send"] { min-width: 13ch; justify-content: center; }
@media (pointer: coarse) {
  .terminal-os .messages-bubble { user-select: none; -webkit-user-select: none; -webkit-touch-callout: none; }
}
@media (max-width: 700px) {
  .terminal-os .messages-composer { padding-bottom: calc(var(--density-gap) + var(--phone-prompt-reserve, var(--prompt-h))); }
  .terminal-os :is(.messages-panel,.messages-sidebar) { padding-bottom: calc(var(--density-gap) * 2 + var(--phone-prompt-reserve, var(--prompt-h))); }
  .terminal-os .messages-thread-row { content-visibility: auto; contain-intrinsic-size: auto calc(var(--px) * 56); contain: layout style; }
}
` + communicationMaterial
