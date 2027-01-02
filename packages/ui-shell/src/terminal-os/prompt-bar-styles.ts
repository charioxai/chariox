// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Unified prompt area: single rounded floating card on desktop and phone, scoped to `.prompt-bar .prompt-box`
// so Notification center's `.prompt-box.center-prompt` stays untouched. No font-size declarations (TS1).
export const promptBarStyles = `
.terminal-os .variant-a:not(.browser-popout-shell) { grid-template-rows: var(--system-row-h) minmax(0, 1fr) auto; }
.terminal-os .variant-a:not(.browser-popout-shell)[data-local-restarted="true"] { grid-template-rows: var(--system-row-h) auto minmax(0, 1fr) auto; }
@media (max-width: 920px) {
.terminal-os .variant-a:not(.browser-popout-shell) { grid-template-rows: var(--top-h) minmax(0, 1fr) auto; }
.terminal-os .variant-a:not(.browser-popout-shell)[data-local-restarted="true"] { grid-template-rows: var(--system-row-h) auto minmax(0, 1fr) auto; }
}
.terminal-os .prompt-bar { background: transparent; border-top: 0; padding: var(--density-pad-block) var(--density-gap) var(--density-gap); gap: 0; }
.terminal-os .prompt-bar .prompt-bar-pending { --ap-surface: var(--panel); display: flex; flex-direction: column; gap: var(--size-6); padding: 0 var(--size-4) var(--size-8); }
.terminal-os .prompt-bar .prompt-bar-pending .ap-info { justify-content: flex-end; }
.terminal-os .prompt-bar .prompt-bar-pending .ap-meta { width: fit-content; margin-left: auto; padding: var(--size-2) var(--size-8); border-radius: var(--radius-999); background: color-mix(in srgb, var(--panel) 88%, transparent); color: var(--ink); }
.terminal-os .prompt-bar .prompt-box { position: relative; display: flex; flex-direction: column; gap: var(--size-6); height: auto; min-height: 0; padding: var(--size-10) var(--size-10) var(--size-8) var(--size-12); border: var(--rule); border-radius: var(--size-14); background: var(--panel); box-shadow: var(--window-shadow) !important; }
.terminal-os .prompt-bar .prompt-resize-handle { position: absolute; top: calc(-5 * var(--px)); left: calc(18 * var(--px)); right: calc(18 * var(--px)); height: calc(12 * var(--px)); display: flex; align-items: center; justify-content: center; cursor: var(--cursor-ns-resize); touch-action: none; z-index: var(--z-raised); border-radius: calc(999 * var(--px)); outline: none; }
.terminal-os .prompt-bar .prompt-resize-handle::before { content: ""; width: calc(32 * var(--px)); height: calc(3 * var(--px)); border-radius: calc(999 * var(--px)); background: color-mix(in srgb, var(--ink) 18%, transparent); transition: opacity calc(var(--desk-slide-duration) / 2) ease, transform calc(var(--desk-slide-duration) / 2) ease; opacity: 0.72; }
.terminal-os .prompt-bar .prompt-resize-handle:hover::before, .terminal-os .prompt-bar .prompt-resize-handle[data-dragging="true"]::before, .terminal-os .prompt-bar .prompt-resize-handle:focus-visible::before { transform: scaleX(1.35); opacity: 1; background: color-mix(in srgb, var(--ink) 48%, transparent); }
.terminal-os .prompt-bar .prompt-resize-handle:focus-visible { outline: calc(2 * var(--px)) solid var(--accent); outline-offset: var(--px); }
.terminal-os .prompt-bar .prompt-box > .prompt-files { height: auto; padding-bottom: var(--size-2); }
.terminal-os .prompt-bar .prompt-box > .skill-chips { padding: 0 0 var(--size-2); }
.terminal-os .prompt-bar .prompt-box > .prompt-bar-note { margin: 0; padding: 0; }
.terminal-os .prompt-bar .prompt-box > .prompt-composer { grid-column: auto; grid-row: auto; align-self: stretch; width: 100%; min-width: 0; min-height: 0; }
.terminal-os .prompt-bar .prompt-controls { display: flex; align-items: center; gap: var(--size-4); min-width: 0; }
.terminal-os .prompt-bar .prompt-controls > .prompt-plus { grid-column: auto; grid-row: auto; flex: 0 0 auto; margin-left: -3px; }
.terminal-os .prompt-bar .prompt-controls-settings { display: flex; flex: 1 1 auto; min-width: 0; align-items: center; gap: var(--density-gap); container-type: inline-size; }
.terminal-os .prompt-bar .prompt-controls-settings > .prompt-settings { width: auto; flex: 1 1000 auto; min-width: 0; }
.terminal-os .prompt-bar .prompt-recipient { flex: 0 1 auto; min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; color: var(--ink); font-weight: 500; padding-inline-start: var(--density-pad-block); }
.terminal-os .prompt-bar .prompt-recipient[aria-hidden="true"] { visibility: hidden; }
.terminal-os .prompt-bar[data-dictating="true"] .prompt-box, .terminal-os .prompt-bar[data-unlocked-talk] .prompt-box { gap: var(--size-4); padding: var(--size-8) var(--size-10) var(--size-6) var(--size-10); border-color: color-mix(in srgb, var(--ink) 16%, transparent); background: var(--lens, color-mix(in srgb, var(--panel) 88%, transparent)); backdrop-filter: var(--frost, none); }
.terminal-os .prompt-bar[data-dictating="true"] .prompt-controls-settings, .terminal-os .prompt-bar[data-dictating="true"] [data-action="toggle-mute"], .terminal-os .prompt-bar[data-dictating="true"] [data-action="toggle-voice-conversation"] { display: none; }
.terminal-os .prompt-plus-menu .prompt-context-ring { margin: 0; flex: 0 0 auto; }
.terminal-os .prompt-bar[data-dictating="true"] [data-action="cancel-dictation"],
.terminal-os .prompt-bar[data-unlocked-talk="listening"] [data-action="cancel-unlocked-talk"] { background: color-mix(in srgb, var(--ink) 7%, transparent); color: var(--ink); border: var(--rule); border-color: color-mix(in srgb, var(--ink) 16%, transparent); border-radius: calc(999 * var(--px)); margin-left: 0; }
.terminal-os .prompt-bar[data-dictating="true"] [data-action="cancel-dictation"]:hover:not(:disabled), .terminal-os .prompt-bar[data-dictating="true"] [data-action="cancel-dictation"]:active:not(:disabled),
.terminal-os .prompt-bar[data-unlocked-talk="listening"] [data-action="cancel-unlocked-talk"]:hover:not(:disabled), .terminal-os .prompt-bar[data-unlocked-talk="listening"] [data-action="cancel-unlocked-talk"]:active:not(:disabled) { background: color-mix(in srgb, var(--ink) 12%, transparent); }
.terminal-os .prompt-bar .prompt-unlocked-talk-top { display: flex; align-items: center; min-width: 0; min-height: var(--prompt-composer-line-height); padding: var(--size-2) var(--size-4); }
.terminal-os .prompt-bar .prompt-unlocked-talk-hint { flex: 1 1 auto; min-width: 0; color: var(--muted); white-space: nowrap; overflow: hidden; text-overflow: ellipsis; line-height: var(--prompt-composer-line-height); }
.terminal-os .prompt-bar .prompt-unlocked-talk-spacer { flex: 1 1 auto; min-width: 0; }
.terminal-os .prompt-bar[data-unlocked-talk] .prompt-controls { display: flex; align-items: center; gap: var(--size-4); width: 100%; min-width: 0; }
.terminal-os .prompt-bar[data-unlocked-talk] .prompt-controls > .prompt-target-open,
.terminal-os .prompt-bar[data-unlocked-talk] .prompt-controls > .prompt-unlocked-talk-target { flex: 1 1 auto; min-width: 0; max-width: none; padding: 0 var(--size-4) 0 var(--size-2); border-radius: calc(999 * var(--px)); }
.terminal-os .prompt-bar[data-unlocked-talk] .prompt-controls > .dictation-waveform { flex: 0 1 72px; min-width: 36px; }
.terminal-os .prompt-bar[data-unlocked-talk] :is(.prompt-composer, .prompt-plus:not([data-action="cancel-unlocked-talk"]), .prompt-controls-settings, .prompt-files, .skill-chips, .prompt-resize-handle, .prompt-box > .prompt-target-open, .prompt-box > .prompt-target-dot, [data-action="toggle-voice-conversation"], [data-action="toggle-microphone"]) { display: none; }
.terminal-os .prompt-bar[data-unlocked-talk="listening"] [data-action="toggle-mute"] { display: none; }
.terminal-os .prompt-bar[data-unlocked-talk="listening"] .prompt-unlocked-talk-status { display: none; }
.terminal-os .prompt-bar .prompt-unlocked-talk-status { flex: 0 0 auto; font-weight: 500; color: var(--ink); white-space: nowrap; overflow: hidden; text-overflow: ellipsis; line-height: var(--prompt-composer-line-height); }
.terminal-os .prompt-bar .prompt-unlocked-talk-words { flex: 1 1 auto; min-width: 0; color: var(--ink); white-space: nowrap; overflow: hidden; line-height: var(--prompt-composer-line-height); }
.terminal-os .prompt-bar .prompt-unlocked-talk-stop { background: color-mix(in srgb, var(--ink) 8%, transparent); color: var(--ink); border: var(--rule); border-color: color-mix(in srgb, var(--ink) 16%, transparent); border-radius: calc(999 * var(--px)); }
.terminal-os .prompt-bar .prompt-unlocked-talk-stop:hover:not(:disabled), .terminal-os .prompt-bar .prompt-unlocked-talk-stop:active:not(:disabled) { background: color-mix(in srgb, var(--ink) 12%, transparent); }
.terminal-os .prompt-bar .prompt-target-open { flex: 0 1 auto; min-width: 0; gap: var(--size-6); overflow: hidden; }
.terminal-os .prompt-bar .prompt-target-open > .agent-dot,
.terminal-os .prompt-bar .prompt-target-dot > .agent-dot,
.terminal-os .prompt-bar .prompt-unlocked-talk-target > .agent-dot { flex: 0 0 auto; }
.terminal-os .prompt-bar .prompt-target-open > .agent-dot.idle,
.terminal-os .prompt-bar .prompt-target-dot > .agent-dot.idle,
.terminal-os .prompt-bar .prompt-unlocked-talk-target > .agent-dot.idle { display: inline-block; background: var(--status-idle); }
.terminal-os .prompt-bar .prompt-target-dot { display: inline-flex; align-items: center; flex: 0 0 auto; padding-inline: var(--size-2) var(--size-4); }
.terminal-os .prompt-bar .prompt-target-name { min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.terminal-os .prompt-bar .prompt-unlocked-talk-target { display: inline-flex; align-items: center; gap: var(--size-6); flex: 0 1 auto; min-width: 0; overflow: hidden; font-weight: 500; color: var(--ink); }
.terminal-os .prompt-bar .prompt-controls > .prompt-toolbar { grid-column: auto; grid-row: auto; flex: 0 0 auto; gap: var(--size-2); }
.terminal-os .prompt-bar .prompt-setting > :is(.icon, .provider-icon, .kernel-status-dot) { flex: 0 0 auto; }
.terminal-os .prompt-bar .prompt-setting > .provider-icon:empty { display: none; }
.terminal-os .prompt-bar .prompt-setting > span { min-width: 0; overflow: hidden; text-overflow: ellipsis; }
.terminal-os .prompt-bar .prompt-settings-new-room .prompt-settings-full { width: 100%; max-width: 100%; min-width: 0; }
.terminal-os .prompt-bar .prompt-settings-new-room .prompt-setting { flex: 0 0 auto; min-width: var(--density-row-compact); overflow: hidden; }
/* Names give way in turn (worktree, folder, account), then the words Fast and Full to their icons, one after the other, then the model; the variant and fast mode never do. */
.terminal-os .prompt-bar .prompt-settings-new-room .prompt-setting-worktree { flex: 0 1e30 auto; }
.terminal-os .prompt-bar .prompt-settings-new-room .prompt-setting-workspace { flex: 0 1e25 auto; }
.terminal-os .prompt-bar .prompt-settings-new-room .prompt-setting-machine { flex: 0 3 auto; }
.terminal-os .prompt-bar .prompt-settings-new-room .prompt-setting-account { flex: 0 1e20 auto; }
.terminal-os .prompt-bar .prompt-settings-new-room .prompt-setting-access { flex: 0 1e10 auto; }
.terminal-os .prompt-bar .prompt-settings-new-room .prompt-setting-model { flex: 0 1e5 auto; }
.terminal-os .prompt-bar .prompt-settings-new-room :is(.prompt-setting-worktree, .prompt-setting-workspace, .prompt-setting-account, .prompt-setting-access, .prompt-setting-model) { min-width: calc(var(--nav-compact-icon-size) + var(--density-pad-inline) * 2); }
/* The variant button gives up only the word after the lightning: a column that can close, beside ones that keep their width. */
.terminal-os .prompt-bar .prompt-settings-new-room .prompt-setting-variant:has(> .prompt-speed-word) { flex: 0 1e15 auto; display: grid; grid-auto-flow: column; grid-template-columns: auto auto minmax(0, max-content); min-width: min-content; overflow: visible; }
.terminal-os .prompt-bar .prompt-settings-new-room .prompt-setting-variant:has(> span ~ .prompt-speed-word) { grid-template-columns: auto auto auto minmax(0, max-content); }
.terminal-os .prompt-bar .prompt-settings-new-room .prompt-setting-variant > span:not(.prompt-speed-word) { min-width: max-content; overflow: visible; }
.terminal-os .prompt-bar .prompt-settings-collapsed .prompt-workspace-slot { min-width: calc(var(--nav-compact-icon-size) + var(--density-pad-inline) * 2); }
.terminal-os .prompt-bar .prompt-settings-collapsed .prompt-workspace-slot > .prompt-setting-workspace:not(.editing) { flex: 0 1 auto; max-width: 100%; overflow: hidden; }
.terminal-os .prompt-bar .prompt-settings-collapsed > .prompt-compact-slot { flex: 0 1 auto; }
.terminal-os .prompt-bar .prompt-settings-collapsed .prompt-settings-compact > span.prompt-compact-variant { min-width: auto; overflow: visible; }
.terminal-os .prompt-bar .prompt-settings-collapsed .prompt-setting-kernel,
.terminal-os .prompt-bar .prompt-settings-collapsed .prompt-setting-worktree { overflow: hidden; }
/* A name is read or not shown (FitName): its box is one line high, and a name with room for fewer than about four letters wraps out of it. */
.terminal-os :is(.prompt-bar .prompt-setting, .machine-chip) .prompt-fit { display: flex; flex-wrap: wrap; align-content: flex-start; min-width: 0; height: 1lh; line-height: inherit; overflow: hidden; }
.terminal-os :is(.prompt-bar .prompt-setting, .machine-chip) .prompt-fit::before { content: ""; height: 100%; }
.terminal-os :is(.prompt-bar .prompt-setting, .machine-chip) .prompt-fit > span { flex: 1 1 3.2em; max-width: max-content; min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
/* A machine's distinguishing end stands first on the line, so it is the rest of the name that wraps out. */
.terminal-os :is(.prompt-bar .prompt-setting-kernel, .machine-chip) .machine-name-split { flex-flow: row-reverse wrap; justify-content: flex-end; align-content: flex-start; height: 1lh; line-height: inherit; }
.terminal-os :is(.prompt-bar .prompt-setting-kernel, .machine-chip) .machine-name-split > .machine-name-suffix { order: -1; }
.terminal-os :is(.prompt-bar .prompt-setting-kernel, .machine-chip) .machine-name-split > .machine-name-base { flex: 1 1 3.2em; max-width: max-content; }
.terminal-os :is(.prompt-bar .prompt-setting-kernel, .machine-chip) .machine-name-split[data-suffix-only="true"] > .machine-name-base { display: none; }
.terminal-os .prompt-bar .prompt-icon-button.muted { color: var(--muted); opacity: 0.72; }
.terminal-os .prompt-bar .prompt-icon-button[data-dictation-phase="listening"] { background: color-mix(in srgb, var(--ink) 8%, transparent); color: var(--ink); border: var(--rule); border-color: color-mix(in srgb, var(--ink) 16%, transparent); }
.terminal-os .prompt-bar .prompt-icon-button[data-dictation-phase="listening"]:hover:not(:disabled), .terminal-os .prompt-bar .prompt-icon-button[data-dictation-phase="listening"]:active:not(:disabled) { background: color-mix(in srgb, var(--ink) 12%, transparent); }
.terminal-os .prompt-bar .prompt-icon-button[data-dictation-phase="transcribing"] { background: color-mix(in srgb, var(--ink) 6%, transparent); color: var(--muted); border: var(--rule); border-color: color-mix(in srgb, var(--ink) 14%, transparent); }
.terminal-os .prompt-bar .send-button { width: var(--density-row); height: var(--density-row); border-radius: var(--radius-999); }
.terminal-os .prompt-bar .send-button:disabled { border: var(--rule); background: color-mix(in srgb, var(--ink) 12%, var(--panel)); color: var(--muted); opacity: 1; }
.terminal-os .prompt-bar .phone-model-trigger { max-width: 100%; min-width: 0; gap: var(--density-gap); height: var(--density-row); padding: 0 var(--density-pad-inline); border-radius: var(--radius-999); }
.terminal-os .prompt-bar .phone-model-trigger-name { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.terminal-os .prompt-bar .phone-model-details { display: inline-flex; flex: 0 0 auto; align-items: center; gap: var(--density-gap); min-width: 0; max-width: 100%; }
.terminal-os .prompt-bar .phone-model-effort { display: inline-flex; min-width: 0; }
.terminal-os .prompt-bar .phone-model-summary { color: var(--muted); overflow: hidden; text-overflow: ellipsis; white-space: pre; flex: 0 1 auto; min-width: 0; }
.terminal-os .prompt-bar .phone-model-variant { color: var(--muted); white-space: nowrap; flex: 0 0 auto; }
.terminal-os .prompt-bar .prompt-icon-button[data-action="toggle-voice-conversation"].active { background: color-mix(in srgb, var(--accent) 16%, transparent); color: var(--accent); border: var(--rule); border-color: color-mix(in srgb, var(--accent) 34%, transparent); }
.terminal-os .prompt-bar .prompt-icon-button[data-action="toggle-voice-conversation"][data-voice-state="connecting"], .terminal-os .prompt-bar .prompt-icon-button[data-action="toggle-voice-conversation"][data-voice-state="reconnecting"] { animation: voice-talk-pulse calc(var(--desk-slide-duration) * 4) ease-in-out infinite; }
.terminal-os .prompt-bar .prompt-icon-button[data-action="toggle-voice-conversation"][data-voice-state="listening"] { background: color-mix(in srgb, var(--accent) 16%, transparent); color: var(--accent); border: var(--rule); border-color: color-mix(in srgb, var(--accent) 40%, transparent); }
.terminal-os .prompt-bar .prompt-icon-button[data-action="toggle-voice-conversation"][data-voice-state="thinking"] { background: color-mix(in srgb, var(--accent) 20%, transparent); color: var(--accent); border: var(--rule); border-color: var(--accent); animation: voice-talk-pulse calc(var(--desk-slide-duration) * 5) ease-in-out infinite; }
.terminal-os .prompt-bar .prompt-icon-button[data-action="toggle-voice-conversation"][data-voice-state="speaking"] { background: var(--accent); color: var(--paper); border: var(--rule); border-color: var(--accent); }
.terminal-os .prompt-bar .prompt-icon-button[data-action="toggle-voice-conversation"][data-voice-state="speaking"][data-voice-speaker="muted"] { background: color-mix(in srgb, var(--accent) 16%, transparent); color: var(--accent); border: var(--rule); border-color: color-mix(in srgb, var(--accent) 44%, transparent); }
.terminal-os .prompt-bar .prompt-icon-button[data-action="toggle-voice-conversation"][data-voice-state="speaking"][data-voice-speaker="on"] .voice-bar { transform-box: fill-box; transform-origin: center; animation: voice-talk-wave calc(var(--ms) * 760) ease-in-out infinite; }
.terminal-os .prompt-bar .prompt-icon-button[data-action="toggle-voice-conversation"][data-voice-state="speaking"][data-voice-speaker="on"] .voice-bar-1 { animation-delay: var(--motion-0); }
.terminal-os .prompt-bar .prompt-icon-button[data-action="toggle-voice-conversation"][data-voice-state="speaking"][data-voice-speaker="on"] .voice-bar-2 { animation-delay: var(--motion-120); }
.terminal-os .prompt-bar .prompt-icon-button[data-action="toggle-voice-conversation"][data-voice-state="speaking"][data-voice-speaker="on"] .voice-bar-3 { animation-delay: calc(var(--motion-120) * 2); }
.terminal-os .prompt-bar .prompt-icon-button[data-action="toggle-voice-conversation"][data-voice-state="speaking"][data-voice-speaker="on"] .voice-bar-4 { animation-delay: var(--motion-140); }
.terminal-os .prompt-bar .prompt-icon-button[data-action="toggle-voice-conversation"][data-voice-state="speaking"][data-voice-speaker="on"] .voice-bar-5 { animation-delay: calc(var(--ms) * 40); }
@keyframes voice-talk-pulse { 0%, 100% { opacity: 1; } 50% { opacity: 0.72; } }
@keyframes voice-talk-wave { 0%, 100% { transform: scaleY(0.55); } 50% { transform: scaleY(1.18); } }
@media (prefers-reduced-motion: reduce) { .terminal-os .prompt-bar .prompt-icon-button[data-action="toggle-voice-conversation"][data-voice-state], .terminal-os .prompt-bar .prompt-icon-button[data-action="toggle-voice-conversation"] .voice-bar, .terminal-os .phone-folded-voice[data-voice-state], .terminal-os .phone-folded-voice .voice-bar { animation: none; } }
.terminal-os .prompt-bar .prompt-icon-button[data-action="toggle-microphone"].muted { color: var(--muted); }
.terminal-os .prompt-model-mode { flex: 0 0 auto; padding: 0 var(--density-pad-block); border: var(--rule); border-radius: var(--tooltip-radius); background: var(--surface-selected); color: var(--ink); font-weight: 500; white-space: nowrap; }
@media (max-width: 700px) {
.terminal-os .prompt-bar { padding: var(--size-4) var(--size-8) max(var(--size-8), env(safe-area-inset-bottom)); }
.terminal-os .prompt-bar :is(.prompt-icon-button, .send-button) .icon { width: var(--size-20); height: var(--size-20); }
.terminal-os .prompt-bar .prompt-icon-button, .terminal-os .prompt-bar .send-button { width: var(--touch-target); height: var(--touch-target); border-radius: calc(999 * var(--px)); flex: 0 0 auto; }
.terminal-os .prompt-bar[data-phone-expanded="false"] .prompt-box { display: flex; flex-flow: row nowrap; align-items: center; gap: 0; padding: calc(3 * var(--px)) calc(2 * var(--px)); border-radius: calc(26 * var(--px)); }
.terminal-os .prompt-bar[data-phone-expanded="false"] .prompt-controls { display: contents; }
.terminal-os .prompt-bar[data-phone-expanded="false"] .prompt-plus { order: -1; margin-left: 0; }
.terminal-os .prompt-bar[data-phone-expanded="false"] .prompt-box > .prompt-target-open { order: 0; flex: 0 1 auto; max-width: none; min-height: var(--touch-target); height: var(--touch-target); gap: var(--size-4); padding: 0 var(--size-4) 0 var(--size-2); border-radius: calc(999 * var(--px)); }
.terminal-os .prompt-bar[data-phone-expanded="false"] .prompt-box > .prompt-composer { width: auto; flex: 1 1 24px; min-width: 24px; align-self: center; min-height: var(--touch-target); padding: calc((var(--touch-target) - var(--prompt-composer-line-height)) / 2) calc(2 * var(--px)); white-space: nowrap; text-overflow: ellipsis; }
.terminal-os .prompt-bar .prompt-composer:placeholder-shown { white-space: nowrap; text-overflow: ellipsis; overflow: hidden; }
.terminal-os .prompt-composer[data-composer-collapsed="true"]::placeholder, .terminal-os .prompt-composer:placeholder-shown::placeholder { white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
.terminal-os .prompt-bar[data-phone-expanded="false"] .prompt-controls-settings { display: none; }
.terminal-os .prompt-bar[data-phone-expanded="false"] .prompt-toolbar { flex-wrap: nowrap; gap: 0; }
.terminal-os .prompt-bar[data-phone-expanded="true"] .prompt-box { display: flex; flex-direction: column; gap: var(--size-8); padding: var(--size-10) var(--size-8) var(--size-7) var(--size-12); border-radius: calc(var(--px) * 16); }
.terminal-os .prompt-bar[data-phone-expanded="true"] .prompt-controls-settings > .prompt-target-open { min-height: var(--touch-target); height: var(--touch-target); max-width: 45%; padding: 0 var(--size-8); border-radius: calc(999 * var(--px)); }
.terminal-os .prompt-bar[data-dictating="true"] .prompt-box, .terminal-os .prompt-bar[data-unlocked-talk] .prompt-box { display: flex; flex-direction: column; gap: var(--size-6); padding: var(--size-8) var(--size-8) var(--size-6) var(--size-10); border-radius: var(--size-16); }
.terminal-os .prompt-bar[data-dictating="true"] .prompt-controls, .terminal-os .prompt-bar[data-unlocked-talk] .prompt-controls { display: flex; align-items: center; gap: var(--size-4); width: 100%; }
.terminal-os .prompt-bar[data-dictating="true"] .prompt-composer { min-height: calc(var(--prompt-composer-line-height) + var(--size-4)); padding: var(--size-2) var(--size-4); white-space: pre-wrap; }
.terminal-os .prompt-bar[data-unlocked-talk] .prompt-controls > .prompt-target-open,
.terminal-os .prompt-bar[data-unlocked-talk] .prompt-controls > .prompt-unlocked-talk-target { min-height: var(--touch-target); height: var(--touch-target); }
.terminal-os .prompt-bar[data-phone-expanded="true"] .prompt-resize-handle { top: calc(-7 * var(--px)); height: calc(18 * var(--px)); }
.terminal-os .prompt-bar[data-phone-expanded="true"] .prompt-plus { margin-left: -2px; }
.terminal-os .prompt-bar .phone-model-trigger:has(.prompt-model-mode) { display: grid; grid-template-columns: auto minmax(0, 1fr); grid-template-rows: auto auto; align-items: center; align-content: center; column-gap: var(--density-gap); row-gap: 0; padding: 0 var(--density-pad-block); border-radius: var(--density-radius); text-align: left; min-height: var(--touch-target); }
.terminal-os .prompt-bar .phone-model-trigger:has(.prompt-model-mode) > .provider-icon { grid-column: 1; grid-row: 1 / -1; }
.terminal-os .prompt-bar .phone-model-trigger:has(.prompt-model-mode) > .phone-model-trigger-name { grid-column: 2; grid-row: 1; line-height: 1.15; }
.terminal-os .prompt-bar .phone-model-trigger:has(.prompt-model-mode) > .phone-model-details { grid-column: 2; grid-row: 2; justify-self: start; line-height: 1.1; }
.terminal-os .prompt-bar .phone-model-trigger:has(.prompt-model-mode) .phone-model-summary { display: none; }
.terminal-os .prompt-bar .prompt-setting-workspace.editing { min-height: var(--touch-target); }
.terminal-os .prompt-bar .prompt-setting-workspace.editing input { min-height: var(--touch-target); }
/* A narrow phone gives the model's button the spaces between the buttons, and at the narrowest part of the box's side padding, which
 * the line of text shares; every button keeps its touch size and none lies over another. */
@media (max-width: 360px) {
.terminal-os .prompt-bar .prompt-controls, .terminal-os .prompt-bar .prompt-controls > .prompt-toolbar { gap: 0; }
}
@media (max-width: 330px) {
.terminal-os .prompt-bar[data-phone-expanded="true"]:not([data-dictating="true"], [data-unlocked-talk]) .prompt-box { padding-inline: var(--size-8) var(--size-4); }
}
/* No room for one line: the model above, its variant and fast mode below. A named recipient gives way before the model. */
@container (max-width: 220px) {
.terminal-os .prompt-bar .phone-model-trigger:has(> .phone-model-details) { display: grid; grid-template-columns: auto minmax(0, 1fr); grid-template-rows: auto auto; align-items: center; align-content: center; column-gap: var(--density-gap); row-gap: 0; padding: 0 var(--density-pad-block); border-radius: var(--density-radius); text-align: left; min-height: var(--touch-target); }
.terminal-os .prompt-bar .phone-model-trigger:has(> .phone-model-details) > .provider-icon { grid-column: 1; grid-row: 1 / -1; }
.terminal-os .prompt-bar .phone-model-trigger:has(> .phone-model-details) > .phone-model-trigger-name { grid-column: 2; grid-row: 1; line-height: 1.15; }
.terminal-os .prompt-bar .phone-model-trigger:has(> .phone-model-details) > .phone-model-details { grid-column: 2; grid-row: 2; justify-self: start; line-height: 1.1; }
.terminal-os .prompt-bar .phone-model-trigger:has(> .phone-model-details) .prompt-model-mode { flex: 0 1 auto; min-width: 0; overflow: hidden; text-overflow: ellipsis; }
.terminal-os .prompt-bar .prompt-recipient { flex: 0 1000 auto; min-width: 2.5em; }
.terminal-os .prompt-bar .prompt-controls-settings > .prompt-settings-phone { flex: 1 1 auto; }
}
@container (max-width: 120px) {
.terminal-os .prompt-bar .phone-model-summary { display: none; }
.terminal-os .prompt-bar .prompt-recipient { display: none; }
}
/* The model's name comes before the provider icon: the name on the first line, its variant and fast mode below. The icon stands beside
 * the name where both fit, and otherwise wraps to a line outside the button. A long variant reaches past the button, never losing letters. */
@container (max-width: 110px) {
.terminal-os .prompt-bar .prompt-settings-phone { overflow: visible; }
.terminal-os .prompt-bar .phone-model-trigger:has(> .phone-model-details) { display: flex; position: relative; flex-flow: row-reverse wrap; justify-content: center; align-content: flex-start; align-items: center; column-gap: calc(var(--density-gap) / 2); row-gap: 5em; width: 100%; height: var(--touch-target); min-height: var(--touch-target); padding: 0; overflow-x: visible; overflow-y: clip; }
.terminal-os .prompt-bar .phone-model-trigger:has(> .phone-model-details) > .phone-model-trigger-name { order: -2; flex: 0 1 auto; min-width: 0; max-width: 100%; line-height: calc(var(--touch-target) / 2); }
.terminal-os .prompt-bar .phone-model-trigger:has(> .phone-model-details) > .provider-icon { order: -1; flex: 0 0 auto; }
.terminal-os .prompt-bar .phone-model-trigger:has(> .phone-model-details) > .phone-model-details { display: flex; position: absolute; bottom: 0; left: 50%; translate: -50% 0; width: max-content; max-width: none; column-gap: calc(var(--density-gap) / 4); line-height: calc(var(--touch-target) / 2); }
.terminal-os .prompt-bar .phone-model-trigger:has(> .phone-model-details) .prompt-model-mode { display: none; }
}
}
`
