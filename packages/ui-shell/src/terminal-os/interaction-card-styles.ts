// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Interaction card, browser-region and passkey popup rules: loaded lazily with their chunks, never in the first paint.
export const interactionCardStyles = `
.terminal-os .interaction-message { margin: 0 0 var(--text-fade-width); line-height: 1.45; white-space: pre-wrap; overflow-wrap: anywhere; }
.terminal-os .signin-card-title { margin: 0 0 calc(var(--density-pad-block) * 0.75); font-weight: 600; line-height: 1.3; color: var(--ink); overflow-wrap: anywhere; }
.terminal-os .signin-card-subtitle { margin: 0 0 calc(var(--density-gap) * 1.5); line-height: 1.45; color: var(--muted); overflow-wrap: anywhere; }
.terminal-os .interaction-problem { margin: 0 0 var(--density-gap); color: var(--danger); font-weight: 500; line-height: 1.35; }
.terminal-os .interaction-field-error { display: block; margin-top: calc(var(--density-pad-block) / 2); color: var(--danger); font-weight: 500; line-height: 1.3; }
/* Row 655: a card's choices (Done, Cancel, Done in browser) never scroll out of view: long text scrolls inside the card. */
.terminal-os [data-interaction-detail] :is(.dialog-actions, .work-editor-actions) { position: sticky; bottom: 0; z-index: var(--z-raised); background: var(--paper); }
.terminal-os [data-interaction-detail][data-signin-card] .dialog-actions { background: transparent; border-top: 0; padding-top: var(--density-gap); }
.terminal-os [data-interaction-detail] .interaction-message { max-height: 22vh; overflow: auto; }
.terminal-os .passkey-popup-meta { margin: 0 0 var(--density-gap); color: var(--muted); overflow-wrap: anywhere; }
.terminal-os .interaction-browser-region { min-width: 0; margin: calc(var(--density-gap) + var(--density-pad-block) / 2) 0; }
.terminal-os .interaction-browser-address { display: flex; align-items: center; justify-content: space-between; gap: var(--density-gap); margin-bottom: calc(var(--density-pad-block) * 1.5); }
.terminal-os .interaction-browser-address span { min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.terminal-os .interaction-browser-address button { flex: none; border: var(--rule); border-radius: calc(var(--density-pad-block) * 1.5); padding: var(--density-pad-block) var(--density-pad-inline); background: var(--panel); color: var(--ink); font: inherit; }
.terminal-os .interaction-region-crop { position: relative; overflow: auto; width: 100%; border: var(--rule); border-radius: calc(var(--density-pad-block) * 1.5); }
.terminal-os .interaction-region-status { position: absolute; inset: 0; display: grid; place-content: center; margin: 0; padding: calc(var(--density-gap) * 2); color: var(--muted); text-align: center; z-index: var(--z-raised); pointer-events: none; }
.terminal-os .interaction-region-scroll { position: relative; overflow: clip; }
.terminal-os .interaction-region-page { position: absolute; left: 0; top: 0; transform-origin: top left; }
.terminal-os .interaction-region-page .kernel-browser-page-surface { position: relative; width: 100%; height: 100%; }
.terminal-os .shell-overlay:has(> .browser-region-popup:not([data-phone-sheet])) { padding: var(--density-pad-inline); }
.terminal-os .app-popup.browser-region-popup { max-width: calc(100vw - var(--density-row)); max-height: calc(100vh - var(--density-row)); }
.terminal-os .interaction-browser-address button { cursor: var(--cursor-pointer); }
.terminal-os [data-interaction-detail] .center-card-command-approval { display: grid; grid-template-columns: minmax(0, 1fr); gap: var(--density-pad-block); min-width: 0; margin: 0 0 var(--text-fade-width); }
.terminal-os [data-interaction-detail] .center-card-command { min-width: 0; max-width: 100%; }
.terminal-os [data-interaction-detail] .center-card-command-approval .ap-code { margin: 0; }
.terminal-os [data-interaction-detail] .center-card-approval-meta { display: flex; gap: var(--density-gap); color: var(--muted); }
.terminal-os [data-sudo-revoke] { min-width: 12ch; justify-content: center; }
`
