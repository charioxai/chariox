// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
export const notesStyles = `.notes-overlay { position: fixed; inset: 0; margin: 0; width: 100%; height: 100%; border: 0; padding: 0; background: transparent; color: var(--text); pointer-events: none; }
.notes-bubble,.notes-composer { pointer-events: auto; position: fixed; background: var(--panel); color: var(--text); border: var(--rule); border-radius: var(--tooltip-radius); box-shadow: var(--window-shadow); }
.notes-bubble { display: inline-flex; align-items: center; gap: var(--density-radius); height: calc(var(--px)*30); padding: 0 var(--ap-kind); font: inherit; font-size: var(--ui-text); cursor: var(--cursor-pointer); white-space: nowrap; }
.notes-bubble:hover { border-color: var(--accent); }
.notes-composer { padding: var(--ap-kind); display: grid; gap: var(--density-gap); }
.notes-composer blockquote { margin: 0; padding-left: var(--density-gap); border-left: calc(var(--px)*3) solid var(--accent); color: var(--muted); font-size: var(--ui-text-small); white-space: pre-wrap; overflow-wrap: anywhere; max-height: min(12em, 25dvh); overflow: auto; }
.notes-composer-field { display: flex; align-items: center; gap: var(--density-radius); min-width: 0; }
.notes-composer-field textarea { box-sizing: border-box; flex: 1; min-width: 0; height: calc(var(--px)*36); min-height: calc(var(--px)*36); resize: none; padding: var(--density-gap); overflow: hidden; background: var(--panel); color: var(--text); border: var(--rule); border-radius: var(--tooltip-radius); font: inherit; font-size: var(--ui-text); line-height: calc(var(--px)*18); }
.notes-send { flex: none; position: static; width: calc(var(--px)*30); height: calc(var(--px)*30); display: inline-flex; align-items: center; justify-content: center; }
.notes-send:disabled { opacity: .5; cursor: var(--cursor-default); }
.notes-recipient { margin: 0; color: var(--text); font-size: var(--ui-text-small); overflow-wrap: anywhere; }
.notes-error { margin: 0; color: var(--danger); font-size: var(--ui-text-small); }`
