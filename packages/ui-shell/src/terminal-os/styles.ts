// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { batteryModeStyles } from "./battery-mode.js"
import { materialStyles } from "./material-styles.js"
import { notificationStyles } from "./notification-styles.js"
import { dockStyles } from "./dock-styles.js"
import { paneStyles } from "./pane-styles.js"
import { paneStripStyles } from "./pane-strip-styles.js"
import { shellFontFaces } from "./fonts.js"
import { workflowStyles } from "./workflows/workflow-styles.js"
import { prototypeStyles } from "./prototype-styles.js"
import { roomViewStyles } from "./room-view-styles.js"
import { agentsPanelStyles } from "./agents-panel/agents-panel-styles.js"
import { buttonStyles } from "./button-styles.js"
import { hiddenAnimationStyles } from "./hidden-animation-styles.js"

// What the prototype leaves to its script: the tiles' gaps, the Room canvas grid, the Prompt box's
// extra control, and the native scrollbars every scroll area hides (a region capture refuses one).
// A capture refuses a backdrop-filter, a transparent icon, a clip-path and scroll snapping anywhere in the
// document. So the three bars (on the opaque --chrome, their blur shows nothing) have none, the Project
// row's hover chevron hides by visibility, and the Room canvas keeps neighbouring columns out of its side
// gutters with borders, which a scroll area clips inside, and scrolls freely.
// Values kept from before the kernel link dropped dim the way the prototype dims a minimized window. */
// The note popup draws with the prototype's parts and the skin's colours, not the classic look. */
// A stripe's controls are buttons with their whole label; a refusal says so in its colour. */
// A stripe with choices puts its buttons under its words when the pane is narrow (a phone): in the row the words column shrank to nothing and the last button was cut off. */
// A question's free-text answer is on its stripe: the buttons and the box sit under the words, the box taking what the buttons leave. */
// A stripe's words read at its buttons' size, a queued prompt as much as a sudo window; a kind with controls says what it holds. */
// Row 655: a card's choices (Done, Cancel, Done in browser) never scroll out of view: long text scrolls inside the card. */
// Keep prepared Desks mounted behind the active Desk, ready for their first switch after reload.
// The active Desk keeps no will-change: a Browser capture proves the host paint below the page from its ancestors' stacking context. */
// Stop reads as the action it is while a turn runs: a filled square in the paper colour on an ink button, unlike Send's pink or a disabled Send. */
// Find in thread sits right of the agent's name inside the header row, which keeps its height. */
// The placeholder stays on the one line of an empty box. */
// The attachments are square tiles in a row above the Prompt box (the classic tile's thumbnail, extension and hover remove); the row's height is attachmentRowHeight. */
// A setting the kernel cannot change right now (the agent's workspace during its turn) looks unavailable. */
// The workspace path edits in place, in the setting's own box. */
// Headerless mode: the window, pane and view headers give their height to the content and take it back, calmly. A carried pane keeps its header, which is also its handle. */
// The pane header that holds the open find field stays, so the search can be seen. */
// The system bar's window close X is a 24 px target (row 355); its 11 px icon and its 20 px hover square stay where they were. */
const shellStyles = `
.terminal-os .skip-to-prompt { position: fixed; z-index: var(--z-modal); top: var(--density-pad-block); left: var(--density-pad-block); width: calc(var(--density-pad-block) / 4); height: calc(var(--density-pad-block) / 4); margin: calc(var(--density-pad-block) / -4); padding: 0; overflow: hidden; white-space: nowrap; border: 0; clip: rect(0 0 0 0); }
.terminal-os .skip-to-prompt:focus, .terminal-os .skip-to-prompt:focus-visible { width: auto; height: auto; margin: 0; padding: var(--density-pad-block) var(--density-pad-inline); overflow: visible; clip: auto; border: var(--rule); border-radius: var(--density-radius); background: var(--paper); color: var(--ink); box-shadow: var(--window-shadow) !important; }
.terminal-os .owner-view-indicator { position: absolute; z-index: var(--z-chrome); top: var(--top-h); right: 0; max-width: 100%; min-width: 0; box-sizing: border-box; padding: var(--size-4) var(--size-8); border: var(--rule); border-radius: 0 0 0 var(--radius-8); background: var(--chrome); color: var(--ink); }
.terminal-os .owner-view-indicator > div { display: flex; align-items: center; gap: var(--size-8); max-width: 100%; min-width: 0; }
.terminal-os .owner-view-indicator > div > span { flex: 0 1 auto; min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.terminal-os .owner-view-indicator :is(button, .button-compact) { flex: 0 0 auto; white-space: nowrap; }

.terminal-os .system-window-reference[data-has-reveal="true"] { min-width: calc(var(--px) * 58); gap: 0; padding: 0; }
.terminal-os .system-window-reveal { display: inline-flex; min-width: 0; height: 100%; flex: 1 1 auto; align-items: center; gap: var(--density-pad-block); padding: 0 var(--density-pad-block) 0 var(--density-pad-inline); border: 0; background: transparent; color: inherit; cursor: var(--cursor-pointer); }
.terminal-os .system-window-reveal:only-child { padding: 0 var(--density-pad-inline); }
.terminal-os .system-window-close { position: relative; display: grid; width: calc(var(--px) * 24); height: calc(var(--px) * 24); flex: 0 0 calc(var(--px) * 24); margin-right: var(--px); padding: 0; place-items: center; border: 0; border-radius: calc(var(--density-radius) - var(--px) * 3); background: transparent; color: var(--muted); cursor: var(--cursor-pointer); }
.terminal-os .system-window-close::before { content: ""; position: absolute; inset: calc(var(--px) * 2); border-radius: calc(var(--density-radius) - var(--px) * 3); }
.terminal-os .system-window-close:hover { color: var(--ink); }
.terminal-os .system-window-close:hover::before { background: var(--surface-hover); }
.terminal-os .system-window-close .icon { position: relative; }
.terminal-os .window-menu-reference .system-window-close { margin-block: calc(var(--px) * -2); }
.terminal-os .system-window-close:focus-visible { outline-offset: calc(var(--px) * -2); }
.terminal-os .system-window-reference:not(.active):not(:hover):not(:focus-within) .system-window-close { opacity: 0.55; }
.terminal-os .system-window-reference .system-window-close .icon { width: calc(var(--px) * 11); height: calc(var(--px) * 11); }
.terminal-os .window-menu-reveal { display: flex; min-width: 0; flex: 1; align-items: center; justify-content: space-between; gap: calc(var(--density-gap) * 1.5); padding: 0; border: 0; background: transparent; color: inherit; cursor: var(--cursor-pointer); text-align: left; }
.terminal-os .window-close-popup { width: min(calc(var(--px) * 340), calc(100vw - var(--size-32))); }
.terminal-os .window-close-popup .app-popup-body { padding: calc(var(--density-gap) * 2); }
.terminal-os .window-close-popup p { margin: 0 0 calc(var(--density-gap) * 2); }

.terminal-os .system-window-reference .window-reference-popout { width: var(--size-9); height: var(--size-9); flex-basis: var(--size-9); opacity: 0.72; }
.terminal-os .browser-popout-shell { display: grid; grid-template-columns: minmax(0, 1fr); grid-template-rows: minmax(0, 1fr) auto; grid-template-areas: "desktop" "prompt"; height: 100dvh; min-height: 0; background: var(--desktop); }
.terminal-os .browser-popout-shell > .desktop { position: relative; inset: auto; height: auto; }
.terminal-os .browser-popout-shell > .system-bar, .terminal-os .browser-popout-shell > .dock, .terminal-os .browser-popout-shell > .dock-edge, .terminal-os .browser-popout-shell > .agents-panel, .terminal-os .browser-popout-shell > .transient-chrome-reveal { display: none; }
.terminal-os .browser-popout-window { min-width: 0; min-height: 0; border: 0; border-radius: 0; left: 0 !important; top: 0 !important; width: 100% !important; height: 100% !important; }
.terminal-os .popout-unavailable { display: grid; min-height: 100dvh; place-content: center; gap: var(--size-6); background: var(--desktop); color: var(--ink); text-align: center; }
.terminal-os .popout-unavailable h1, .terminal-os .popout-unavailable p { margin: 0; }

.terminal-os .window-reference-menu { position: fixed; right: auto; top: auto; }
.terminal-os .agent-usage-menu { position: fixed; right: auto; top: auto; z-index: var(--z-menu); width: max-content; min-width: calc(var(--px) * 248); max-width: min(calc(var(--px) * 360), calc(100vw - var(--size-16))); overflow-y: auto; }
.terminal-os .agent-usage-menu .provider-account { grid-template-columns: auto minmax(0, 1fr); cursor: var(--cursor-default); }
.terminal-os .agent-usage-menu .provider-account-usage { text-align: right; white-space: nowrap; }
.terminal-os .agent-usage-alert { border-top: var(--rule); padding-top: var(--density-gap); margin-top: var(--density-pad-block); display: grid; gap: var(--density-pad-block); }
.terminal-os .agent-usage-alert-row { display: flex; align-items: center; gap: var(--density-pad-block); }
.terminal-os .agent-usage-alert-input { width: 5.5em; min-width: 0; padding: var(--density-pad-block) var(--density-pad-inline); border: var(--rule); border-radius: var(--density-radius); background: var(--panel); color: var(--ink); }
.terminal-os .agent-usage-alert-unit { color: var(--muted); white-space: nowrap; }
.terminal-os .agent-usage-alert-btn { padding: var(--density-pad-block) var(--density-pad-inline); border: var(--rule); border-radius: var(--density-radius); background: var(--panel); color: var(--ink); }
.terminal-os .agent-usage-alert-btn:hover:not(:disabled) { background: var(--surface-hover); }
.terminal-os .agent-usage-alert-error { color: var(--danger); margin: 0; }
.terminal-os .provider-slot { position: relative; display: flex; align-items: center; }
.terminal-os .provider-usage-track { grid-column: 1 / -1; height: var(--size-2); overflow: hidden; border-radius: var(--radius-999); background: var(--surface-selected); }
.terminal-os .prompt-context-ring { display: block; width: var(--size-16); height: var(--size-16); margin: 0 var(--size-5); padding: 0; border: 0; border-radius: 50%; background: conic-gradient(var(--accent) var(--context-used, 0%), color-mix(in srgb, var(--muted) 22%, transparent) 0); cursor: var(--cursor-pointer); }
.terminal-os .prompt-context-ring::after { display: block; width: var(--size-10); height: var(--size-10); margin: var(--size-3); border-radius: 50%; background: var(--panel); content: ""; }
.terminal-os .prompt-route-via { color: color-mix(in srgb, var(--muted) 78%, transparent); }
.terminal-os .prompt-machine-note { color: var(--muted); }
.terminal-os .prompt-setting-kernel .icon-history { width: var(--size-12); height: var(--size-12); margin-inline: var(--size-4) var(--size-2); color: var(--muted); }
.terminal-os .system-providers { display: flex; align-items: center; gap: var(--size-2); }
.terminal-os .system-providers.stale .provider-button { opacity: 0.62; }
.terminal-os .provider-usage-menu .provider-account-usage { grid-column: 2; }
.terminal-os .provider-usage-track > span { display: block; height: 100%; border-radius: inherit; background: var(--accent); }
.terminal-os .provider-usage-menu .provider-account { cursor: var(--cursor-default); }
.terminal-os .topbar-auto-hide .system-bar[data-provider-menu-open="true"] { transform: none; }

.terminal-os, .terminal-os * { scrollbar-width: none; }
.terminal-os .freeform-terminal-code pre { scrollbar-width: none; }
.terminal-os .system-bar, .terminal-os .prompt-bar { backdrop-filter: none; }

.terminal-os .project-disclosure > .icon { opacity: 1; visibility: hidden; }
.terminal-os .project-tree-row:hover .project-disclosure > .icon, .terminal-os .project-tree-row:focus-within .project-disclosure > .icon { visibility: visible; }
html[data-route-shell="terminal"] { line-height: normal; }
.terminal-os { line-height: normal; --ui-font: "Instrument Sans", "Avenir Next", sans-serif; font-family: var(--ui-font); }
.terminal-os .window-frame.tiled-window { position: absolute; }
.terminal-os .window-body { display: flex; flex-direction: column; overflow: hidden; }
.terminal-os .window-body > .chunk-load-failed, .terminal-os .window-body > .workflow-settings[data-chunk-failed] { flex: 1 1 auto; min-height: 0; width: 100%; height: 100%; box-sizing: border-box; }
.terminal-os .workflow-settings[data-chunk-failed] { display: flex; flex-direction: column; padding: 0; }
.terminal-os .chunk-load-failed { flex: 1 1 auto; width: 100%; min-height: 100%; box-sizing: border-box; background: transparent; }
.terminal-os .chunk-load-failed .button-inverted { width: auto; }
.terminal-os .room-card-state.needs-input { background: var(--accent); }
.terminal-os .room-card-state.error { background: var(--danger); }
.terminal-os .project-view { min-height: 0; flex: 1; overflow: auto; }
.terminal-os .toast { display: flex; min-width: 0; align-items: flex-start; gap: var(--density-gap); overflow-wrap: anywhere; }
.terminal-os .toast > span { flex: 1; min-width: 0; }
:root[data-theme="dark"] .terminal-os .toast { background: color-mix(in srgb, var(--accent) 16%, var(--chrome)); color: var(--ink); border-color: color-mix(in srgb, var(--accent) 42%, var(--line)); }
.terminal-os .toast.toast-download { align-items: center; }
.terminal-os .browser-popout-shell[data-local-restarted="true"] { grid-template: "notice" auto "desktop" minmax(0, 1fr) "prompt" auto / minmax(0, 1fr); }
.terminal-os .toast .window-tab-action { width: auto; min-width: var(--size-24); padding: 0 var(--size-6); flex: 0 0 auto; color: inherit; }
.terminal-os .toast .toast-open { width: auto; padding: 0 var(--size-4); }
.terminal-os .ds-toast[data-undo-delete] { align-items: center; }
.terminal-os .ds-toast[data-undo-delete] .window-tab-action { width: auto; min-width: var(--size-24); height: auto; padding: var(--size-2) var(--size-8); flex: 0 0 auto; white-space: nowrap; color: inherit; border: var(--rule); border-radius: var(--size-3); background: transparent; cursor: var(--cursor-pointer); }
.terminal-os .ds-toast[data-undo-delete] .window-tab-action:hover { background: color-mix(in srgb, var(--ink) 8%, transparent); }
.terminal-os .window-body > .room-shell { flex: 1 1 auto; min-height: 0; }
.terminal-os .room-shell { display: grid; grid-template-columns: var(--room-panel-w) minmax(0, 1fr); grid-template-rows: minmax(0, 1fr) auto; min-width: 0; min-height: 0; }
.terminal-os .room-shell > .room-window-footer { grid-column: 1 / -1; }
.terminal-os .room-workspace { grid-column: 2; grid-row: 1; }
.terminal-os .room-panel { grid-column: 1; grid-row: 1; }
.terminal-os .room-canvas { height: 100%; box-sizing: border-box; }
.terminal-os .workspace-browser, .terminal-os .room-browser, .terminal-os .workspace-terminal-window { height: 100%; min-height: 0; }
.terminal-os .app-view-footer-btn { cursor: var(--cursor-pointer); }
.terminal-os .app-view-footer-btn:disabled { cursor: var(--cursor-default); }
.terminal-os .app-view-agent-pane.placement-right > .app-view-agent-resizer,
.terminal-os .app-view-agent-pane.placement-left > .app-view-agent-resizer { cursor: var(--cursor-ew-resize); }
.terminal-os .app-view-agent-pane.placement-bottom > .app-view-agent-resizer { cursor: var(--cursor-ns-resize); }
.terminal-os .room-browser { position: relative; display: flex; flex-direction: column; }
.terminal-os .room-browser-unreachable { flex: 1; display: grid; place-content: center; justify-items: center; gap: var(--size-12); color: var(--muted); }
.terminal-os .room-browser { --surface: var(--panel); --surface-raised: var(--pane-surface); --page: var(--desktop); --text: var(--ink); }
.terminal-os .notes-bubble { height: var(--density-row-compact); gap: var(--size-4); padding: 0 var(--size-8); border: var(--rule); border-radius: var(--density-radius); background: var(--paper); color: var(--ink); font-weight: 500; box-shadow: var(--window-shadow) !important; }
.terminal-os .notes-bubble:hover { border-color: var(--line); background: var(--surface-hover); }
.terminal-os .notes-composer { gap: var(--size-6); padding: var(--size-8); border: var(--rule); border-radius: calc(var(--density-radius) + calc(var(--px) * 2)); background: var(--paper); color: var(--ink); box-shadow: var(--window-shadow) !important; }
.terminal-os .notes-composer blockquote { border-left: var(--line-2) solid var(--accent); color: var(--muted); }
.terminal-os .notes-composer-field textarea { min-height: calc(var(--px) * 64); padding: var(--size-6) calc(var(--px) * 34) var(--size-6) var(--size-8); border: var(--rule); border-radius: var(--radius-7); background: var(--panel); color: var(--ink); font: inherit; }
.terminal-os .notes-composer-field textarea:focus-visible { border-color: var(--pane-focus-border); outline: none; }
.terminal-os .notes-send { width: var(--size-24); height: var(--size-24); border: 0; border-radius: var(--radius-6); background: var(--pink); color: var(--on-accent); cursor: var(--cursor-pointer); }
.terminal-os .notes-send:hover:not(:disabled) { background: var(--pink-strong); }
.terminal-os .notes-error { color: var(--danger); }
.terminal-os .room-open-menu-anchor { position: relative; }
.terminal-os .agent-terminal { font-family: var(--ui-font); }
.terminal-os .agent-terminal.filling > * { visibility: hidden; }
.terminal-os .agent-pane [role="alert"] { margin: 0; padding: var(--density-pad-block) var(--density-pad-inline); color: var(--danger); border-top: var(--rule); }
.terminal-os .agent-work-item[data-work-choice="true"] .work-actions { gap: var(--density-pad-block); }
@container (max-width: 440px) {
.terminal-os .agent-work-item:is([data-work-choice="true"], [data-usage-limit-stripe]) { grid-template-columns: auto minmax(0, 1fr); row-gap: var(--size-4); }
.terminal-os .agent-work-item:is([data-work-choice="true"], [data-usage-limit-stripe]) .work-actions { grid-column: 1 / -1; flex-wrap: wrap; justify-content: flex-end; }
.terminal-os .agent-work-item[data-usage-limit-stripe] .work-copy { white-space: normal; overflow-wrap: anywhere; line-height: 1.4; }
.terminal-os .agent-work-item[data-usage-limit-stripe] .work-copy span { overflow: visible; text-overflow: clip; }
}
.terminal-os .agent-work-item[data-has-inline-reply="true"] { grid-template-columns: auto minmax(0, 1fr); row-gap: var(--size-4); }
.terminal-os .agent-work-item[data-has-inline-reply="true"] .work-actions { grid-column: 1 / -1; flex-wrap: wrap; justify-content: flex-end; }
.terminal-os .agent-work-item[data-has-inline-preview="true"] { grid-template-columns: auto minmax(0, 1fr); row-gap: var(--density-gap); align-items: start; }
.terminal-os .agent-work-item[data-has-inline-preview="true"] .work-actions { grid-column: 1 / -1; flex-wrap: wrap; justify-content: flex-end; }
.terminal-os .work-preview-rows { grid-column: 1 / -1; display: grid; grid-template-columns: minmax(calc(var(--density-row) * 2), auto) minmax(0, 1fr); gap: calc(var(--density-pad-block) / 2) var(--density-gap); margin: 0; padding: var(--density-pad-block) var(--density-pad-inline); border: var(--rule); border-radius: var(--density-radius); background: color-mix(in srgb, var(--desktop) 55%, var(--panel)); color: var(--ink); }
.terminal-os .work-preview-rows > div { display: grid; grid-column: 1 / -1; grid-template-columns: subgrid; align-items: baseline; }
.terminal-os .work-preview-rows dt { color: var(--muted); white-space: nowrap; }
.terminal-os .work-preview-rows dd { margin: 0; color: var(--ink); white-space: pre-wrap; overflow-wrap: anywhere; }
.terminal-os .work-inline-reply { display: flex; flex: 1 1 calc(var(--px) * 200); min-width: 0; gap: var(--size-4); margin: 0; }
.terminal-os .work-inline-reply input { flex: 1 1 auto; min-width: 0; font: inherit; padding: var(--size-2) var(--size-6); color: inherit; background: transparent; border: var(--rule); border-radius: var(--radius-4); }
.terminal-os :is(.agent-work-item, .pane-work-status) .work-copy { line-height: 1.35; }
.terminal-os .agent-work-item[data-work-choice="true"] .work-copy { white-space: normal; overflow-wrap: anywhere; line-height: 1.4; }
.terminal-os .agent-work-item[data-work-choice="true"] .work-kind { color: var(--ink); font-weight: 500; }
.terminal-os .work-icon-action.work-choice { width: auto; height: calc(var(--density-row-compact) - var(--density-pad-block)); padding: 0 var(--density-pad-inline); border: var(--rule); border-color: color-mix(in srgb, var(--line) 86%, var(--ink)); border-radius: calc(var(--density-radius) - var(--density-pad-block) / 2); background: var(--panel); color: var(--ink); font: inherit; font-weight: 500; white-space: nowrap; }
.terminal-os .work-icon-action.work-choice.primary { border-color: transparent; background: var(--action-fill); color: var(--action-label); }
.terminal-os .work-icon-action.work-choice.primary:hover, .terminal-os .work-icon-action.work-choice.primary:focus-visible { background: var(--action-fill); color: var(--action-label); opacity: .9; }
.terminal-os .work-icon-action.work-choice.work-delete { border-color: color-mix(in srgb, var(--danger) 42%, var(--line)); color: var(--danger); }
.terminal-os .work-icon-action.work-choice.work-delete:hover:not(:disabled) { border-color: var(--danger); background: color-mix(in srgb, var(--danger) 10%, var(--panel)); color: var(--danger); }
.terminal-os .work-icon-action.work-choice:disabled { opacity: 0.5; }
.terminal-os .work-steer { display: inline-flex; align-items: center; justify-content: center; width: auto; min-width: calc(var(--density-row) + var(--density-gap)); height: var(--size-22); padding: 0 var(--size-8); border: var(--rule); border-color: color-mix(in srgb, var(--line) 86%, var(--ink)); border-radius: calc(var(--density-radius) - var(--density-pad-block) / 2); background: var(--panel); color: var(--ink); font: inherit; font-weight: 500; white-space: nowrap; cursor: var(--cursor-pointer); }
.terminal-os .work-steer:hover:not(:disabled) { background: var(--surface-hover); }
.terminal-os .room-announcement, .terminal-os .inner-panel-collapsed .inner-panel-tabs span, .terminal-os .inner-panel-collapsed .inner-panel-tabs small, .terminal-os .inner-panel-collapsed .room-workflow-content { position: absolute; width: var(--size-1); height: var(--size-1); margin: -1px; padding: 0; overflow: hidden; white-space: nowrap; border: 0; clip: rect(0 0 0 0); }
.terminal-os .interaction-message { margin: 0 0 var(--density-gap); padding: calc(var(--density-gap) + var(--density-pad-block)); border: var(--rule); border-radius: var(--density-radius); background: color-mix(in srgb, var(--desktop) 60%, var(--panel)); color: var(--ink); line-height: 1.5; white-space: pre-wrap; overflow-wrap: anywhere; }
.terminal-os [data-interaction-detail] :is(.dialog-actions, .work-editor-actions) { position: sticky; bottom: 0; z-index: var(--z-lifted); background: var(--paper); }
.terminal-os [data-interaction-detail] .interaction-message { max-height: 22vh; overflow: auto; }
@media (max-width: 680px) { .terminal-os [data-interaction-detail] .interaction-message { margin: 0; padding: calc(var(--density-gap) * 1.5); max-height: 28vh; } .terminal-os [data-interaction-detail] .work-editor-field { margin-bottom: 0; } }
.terminal-os .work-editor-field select { width: 100%; height: calc(var(--density-row) + var(--density-gap)); border: var(--rule); border-color: color-mix(in srgb, var(--line) 86%, var(--ink)); border-radius: var(--density-radius); padding: var(--density-pad-block) calc(var(--density-gap) * 3) var(--density-pad-block) var(--density-pad-inline); background: var(--panel); color: var(--ink); font: inherit; }
.terminal-os .work-editor-field select:focus-visible { border-color: var(--accent); outline: calc(var(--density-pad-block) / 2) solid var(--accent); outline-offset: calc(var(--density-pad-block) / -4); }
.terminal-os .passkey-popup-layer { z-index: var(--z-approval); inset: 0; }
.terminal-os .app-popup-body > [data-chunk-load-failed] { margin: 0; color: var(--ink); line-height: 1.45; }
.terminal-os .app-popup-body > [data-action="reload-after-failed-chunk"] { justify-self: start; }
.terminal-os .passkey-popup-meta { margin: 0 0 var(--density-gap); color: var(--muted); overflow-wrap: anywhere; }
.terminal-os .app-install-hero { display: flex; align-items: center; gap: calc(var(--density-gap) * 1.5); margin: 0 0 calc(var(--density-gap) * 1.5); }
.terminal-os .app-install-icon { width: calc(var(--px) * 40); height: calc(var(--px) * 40); border-radius: var(--density-radius); overflow: hidden; flex: none; display: grid; place-items: center; color: var(--ink); }
.terminal-os .app-install-icon img { width: 100%; height: 100%; object-fit: cover; display: block; }
.terminal-os .app-install-icon .app-icon-monochrome { width: 72%; height: 72%; display: block; }
.terminal-os .app-install-title-group { min-width: 0; display: grid; gap: calc(var(--px) * 2); }
.terminal-os .app-install-heading { margin: 0; font-weight: 600; color: var(--ink); line-height: 1.3; }
.terminal-os .app-install-machine { display: block; margin: 0; color: var(--muted); }
.terminal-os .notice-detail-head { display: flex; align-items: flex-start; justify-content: space-between; gap: var(--density-gap); }
.terminal-os .notice-detail-source { min-width: 0; color: var(--ink); overflow-wrap: anywhere; }
.terminal-os .notice-detail-time { flex: none; margin-left: auto; color: var(--muted); font-variant-numeric: tabular-nums; }
.terminal-os .notice-detail-title { margin: 0; color: var(--ink); font-weight: 600; line-height: 1.35; overflow-wrap: anywhere; }
.terminal-os .sudo-card-title { margin: 0 0 var(--density-pad-block); color: var(--ink); font-weight: 600; line-height: 1.35; }
.terminal-os .sudo-card-labels { display: flex; flex-wrap: wrap; gap: calc(var(--density-pad-block) * 1.25); margin: 0 0 var(--density-gap); }
.terminal-os .sudo-card-label { display: inline-flex; align-items: center; max-width: 100%; padding: calc(var(--density-pad-block) / 4) calc(var(--density-pad-block) * 1.5); border: var(--rule); border-radius: calc(var(--density-radius) * 0.75); background: color-mix(in srgb, var(--desktop) 55%, var(--panel)); color: var(--muted); line-height: 1.35; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.terminal-os .sudo-card-details { margin: 0 0 var(--density-gap); color: var(--muted); line-height: 1.45; }
.terminal-os .sudo-card-details summary { cursor: var(--cursor-pointer); color: var(--muted); user-select: none; }
.terminal-os .sudo-card-details summary:hover, .terminal-os .sudo-card-details summary:focus-visible { color: var(--ink); outline: 0; }
.terminal-os .sudo-card-details .passkey-popup-meta { margin: var(--density-pad-block) 0 0; }
.terminal-os .sudo-card-details pre.interaction-message { margin: var(--density-pad-block) 0 0; }
.terminal-os .passkey-popup-meta strong { color: var(--ink); font-weight: 600; }
.terminal-os .passkey-popup-requester { display: grid; gap: calc(var(--density-pad-block) / 2); margin: 0 0 var(--density-gap); padding: var(--density-pad-block) var(--density-pad-inline); border: var(--rule); border-radius: var(--density-radius); background: var(--panel); }
.terminal-os .passkey-popup-requester .passkey-popup-meta { margin: 0; }
.terminal-os .passkey-popup-details { margin-top: calc(var(--density-pad-block) / 2); }
.terminal-os .passkey-popup-details summary { color: var(--muted); user-select: none; }
.terminal-os .passkey-popup-details summary:hover { color: var(--ink); }
.terminal-os .passkey-popup-details[open] .passkey-popup-meta { margin-top: calc(var(--density-pad-block) / 2); }
.terminal-os .workspace-surface[hidden] { display: none; }
/* Covers the desk while the lock screen's own code and styles load. */
.terminal-os > .device-lock-wait { position: fixed; inset: 0; z-index: var(--z-lock); background: var(--wall), var(--paper); }
.terminal-os .desktop { position: relative; grid-area: desktop; min-width: 0; min-height: 0; }
.terminal-os .desktop[data-desk-active] { z-index: var(--z-base); }
.terminal-os .desktop[data-desk-active="true"] { z-index: var(--z-raised); }
.terminal-os .desktop[data-desk-active="false"] { will-change: opacity; pointer-events: none; }
${hiddenAnimationStyles.trim()}
@keyframes m-sw-a { from { opacity: 0.78; } }
@keyframes m-sw-b { from { opacity: 0.78; } }
.terminal-os .window-layer[data-machine-switch="a"] { animation: m-sw-a calc(150 * var(--ms)) ease-out; }
.terminal-os .window-layer[data-machine-switch="b"] { animation: m-sw-b calc(150 * var(--ms)) ease-out; }
@media (prefers-reduced-motion: reduce) { .terminal-os .window-layer[data-machine-switch] { animation: none; } }
.terminal-os .terminal-os-output-tail { width: 100%; height: var(--size-2); }
.terminal-os .window-overflow-button { display: none; }
.terminal-os .system-window-area.collapsed .window-overflow-button { display: inline-flex; flex: 0 0 var(--density-row-compact); }
.terminal-os .window-reference-menu { right: auto; left: 0; }
.terminal-os .window-reference-menu .provider-account-list { max-height: calc(100vh - var(--top-h) - var(--prompt-h) - var(--size-48)); overflow-y: auto; }
.terminal-os .window-menu-reference.active { background: var(--pane-active-header-surface); }
.terminal-os .window-menu-copy { display: flex; align-items: center; gap: var(--size-6); }
.terminal-os .window-menu-copy .icon { width: var(--size-13); height: var(--size-13); flex: 0 0 var(--size-13); }
.terminal-os .provider-account-list { padding: var(--size-4); }
.terminal-os .provider-account { display: grid; width: 100%; grid-template-columns: minmax(0, 1fr) auto; gap: var(--size-4) var(--size-8); padding: var(--size-6); border: 0; border-radius: var(--density-radius); background: transparent; color: inherit; cursor: var(--cursor-pointer); text-align: left; }
.terminal-os .provider-account:hover { background: var(--surface-hover); }
.terminal-os .provider-account-copy { min-width: 0; }
.terminal-os .provider-account-name { display: block; overflow: hidden; font-weight: 600; text-overflow: ellipsis; white-space: nowrap; }
.terminal-os .provider-account-usage { align-self: start; color: var(--muted); }
.terminal-os a.account-menu-profile { color: inherit; text-decoration: none; border-radius: var(--density-radius); }
.terminal-os a.account-menu-profile:hover { background: var(--surface-hover); }
.terminal-os .pane-actions { display: flex; flex: 0 0 auto; align-items: center; gap: var(--size-1); }
.terminal-os .pane-action { display: grid; width: var(--size-26); height: var(--size-26); padding: 0; place-items: center; border: 0; border-radius: var(--radius-5); background: transparent; color: var(--muted); cursor: var(--cursor-pointer); }
.terminal-os .pane-action:hover, .terminal-os .pane-action.active { color: var(--ink); background: var(--surface-hover); }
.terminal-os .pane-action .icon { width: var(--size-14); height: var(--size-14); }
.terminal-os .agent-head .agent-path { display: flex; align-items: baseline; min-width: 0; overflow: hidden; white-space: nowrap; font-weight: inherit; }
.terminal-os .agent-path-link { all: unset; cursor: var(--cursor-pointer); color: var(--muted); }
.terminal-os .agent-path-link:hover, .terminal-os .agent-path-link:focus-visible { color: inherit; text-decoration: underline; }
.terminal-os .agent-path-sep, .terminal-os .agent-path-gap { color: var(--muted); flex: none; white-space: pre; }
.terminal-os .agent-path-current { min-width: 0; overflow: hidden; text-overflow: ellipsis; }
.terminal-os .sub-agent-footer { padding: 0 var(--density-pad-inline) var(--size-4); min-width: 0; }
.terminal-os .sub-agent-footer[data-sub-agent-reason] { margin: 0; color: var(--danger); line-height: 1.35; overflow-wrap: anywhere; }
.terminal-os .sub-agent-footer :is(.prompt-settings, .prompt-settings-full) { flex-wrap: wrap; row-gap: var(--size-2); height: auto; max-width: 100%; }
.terminal-os .sub-agent-footer .prompt-setting:disabled { opacity: 1; cursor: var(--cursor-default); }
.terminal-os .prompt-icon-button.prompt-stop-button,
.terminal-os .prompt-icon-button.prompt-stop-button:hover,
.terminal-os .prompt-icon-button.prompt-stop-button:focus-visible,
.terminal-os .send-button[data-action="stop-turn"] { background: var(--ink); color: var(--paper); }
.terminal-os .prompt-icon-button.prompt-stop-button .icon-stop rect,
.terminal-os .send-button[data-action="stop-turn"] .icon-stop rect { fill: currentColor; }
.terminal-os .agent-head .command-search.pane-find { flex: 0 1 calc(var(--px) * 220); min-width: calc(var(--px) * 120); height: calc(var(--density-row) - 2 * var(--density-pad-block) - var(--size-2)); margin: 0; padding: 0 var(--density-pad-inline); gap: var(--density-pad-block); border-radius: var(--density-radius); cursor: var(--cursor-text); user-select: text; }
.terminal-os .pane-find input { min-width: 0; width: 0; flex: 1 1 0; }
.terminal-os .pane-find .icon { flex: 0 0 auto; width: var(--nav-compact-icon-size); height: var(--nav-compact-icon-size); color: var(--muted); }
.terminal-os .pane-find-count { flex: 0 0 auto; color: var(--muted); font-variant-numeric: tabular-nums; white-space: nowrap; }
.terminal-os .window-tab-main > .agent-dot { margin-left: var(--size-2); }
.terminal-os .window-tab.split-visible { border-bottom: var(--line-2) solid var(--accent); }
.terminal-os .window-tab-arrangement-slot { position: relative; display: inline-flex; }
.terminal-os .tab-subwindow-layout { display: grid; grid-template-columns: repeat(2, minmax(0, 1fr)); gap: var(--size-5); padding: var(--size-5); overflow: hidden; background: var(--desktop); }
.terminal-os .tab-subwindow-layout[data-tab-cols="1"] { grid-template-columns: minmax(0, 1fr); }
.terminal-os .tab-subwindow-column { display: grid; min-width: 0; min-height: 0; grid-template-rows: repeat(var(--rows), minmax(0, 1fr)); gap: var(--size-5); }
.terminal-os .tab-subwindow { display: block; min-width: 0; min-height: 0; overflow: hidden; border: var(--rule); border-radius: var(--radius-7); background: var(--frame-surface); }
.terminal-os .tab-subwindow-body { position: relative; width: 100%; height: 100%; min-width: 0; min-height: 0; overflow: auto; }
.terminal-os .tab-subwindow-body > :first-child { width: 100%; height: 100%; }
.terminal-os .arrangement-slot { position: relative; display: flex; flex: 0 0 auto; align-items: center; }
.terminal-os .arrangement-preset, .terminal-os .custom-grid-stepper button { cursor: var(--cursor-pointer); }
.terminal-os .arrangement-glyph > span { display: grid; min-width: 0; grid-template-rows: repeat(var(--rows), minmax(0, 1fr)); gap: var(--size-2); }
.terminal-os .arrangement-column { display: grid; min-width: 0; min-height: 0; grid-template-rows: repeat(var(--rows), minmax(var(--size-48), 1fr)); gap: var(--size-7); }
.terminal-os .arrangement-window { cursor: var(--cursor-grab); }
.terminal-os .arrangement-window:active { cursor: var(--cursor-grabbing); }
.terminal-os .kernel-browser-window .secondary-button, .terminal-os .kernel-browser-window .primary-button { height: var(--density-row-compact); padding: 0 calc(var(--density-pad-inline) + var(--density-pad-block)); border: var(--rule); border-radius: var(--density-radius); color: var(--ink); font: inherit; font-weight: 500; cursor: var(--cursor-pointer); }
.terminal-os .kernel-browser-window .secondary-button { border-color: color-mix(in srgb, var(--line) 86%, var(--ink)); background: var(--panel); }
.terminal-os .kernel-browser-window .primary-button { border-color: transparent; background: var(--action-fill); color: var(--action-label); }
.terminal-os .kernel-browser-window .secondary-button:hover:not(:disabled) { background: var(--surface-hover); }
.terminal-os .kernel-browser-window .primary-button:hover:not(:disabled) { opacity: .9; }
.terminal-os .window-frame[data-desktop-drop]::after { position: absolute; z-index: var(--z-dropdown); inset: var(--size-3); display: grid; border: var(--line-2) solid var(--accent); border-radius: var(--density-radius); background: color-mix(in srgb, var(--accent-soft) 55%, transparent); color: var(--ink); pointer-events: none; place-items: center; content: "Swap windows"; }
.terminal-os .window-frame[data-desktop-drop="split"]::after { content: "Split window"; }
.terminal-os .window-frame[data-desktop-drop="split"][data-desktop-drop-axis="x"]::after { left: 50%; }
.terminal-os .window-frame[data-desktop-drop="split"][data-desktop-drop-axis="y"]::after { top: 50%; }
.terminal-os .window-header.window-drop-target { background: color-mix(in srgb, var(--window-header-surface) 72%, var(--accent-soft)); }
.terminal-os .window-tab.tab-source-hidden { position: absolute; width: var(--size-1); max-width: var(--size-1); height: var(--size-1); overflow: hidden; border: 0; opacity: 0; pointer-events: none; }
.terminal-os .window-tab.tab-drop-placeholder { border-color: var(--accent); border-bottom: calc(var(--density-pad-block) / 2) solid var(--accent); background: var(--pane-active-header-surface); color: var(--ink); pointer-events: none; }
.terminal-os .window-tab.tab-drag-ghost { position: fixed; z-index: var(--z-drag); top: 0; left: 0; border-color: var(--accent); background: var(--window-header-surface); opacity: 0.7; pointer-events: none; }
.terminal-os .window-tabs.tab-preview-strip { pointer-events: none; }
.terminal-os .settings-shell > .room-workspace { background: var(--panel); }
.terminal-os .settings-shell .inner-panel-tabs button { text-transform: none; }
@media (min-width: 701px) {
  @container (max-width: 480px) {
    .terminal-os .shell .settings-shell { grid-template-columns: minmax(0, 1fr); grid-template-rows: auto minmax(0, 1fr); }
    .terminal-os .shell .settings-shell > .inner-panel { grid-column: 1; grid-row: 1; display: block; border-right: 0; border-bottom: var(--rule); overflow: visible; }
    .terminal-os .shell .settings-shell .inner-panel-head { display: none; }
    .terminal-os .shell .settings-shell .inner-panel-tabs { display: flex; flex-direction: row; align-items: center; gap: var(--density-pad-block); overflow-x: auto; overflow-y: hidden; padding: var(--density-pad-block) var(--density-gap); }
    .terminal-os .shell .settings-shell .inner-panel-tabs > .nav-row-action { width: auto; flex: 0 0 auto; }
    .terminal-os .shell .settings-shell [data-customize-tree] > .nav-row-action:first-child { margin-bottom: 0; padding-bottom: 0; border-bottom: 0; }
    .terminal-os .shell .settings-shell .inner-panel-tabs .nav-row { width: auto; white-space: nowrap; padding-inline: var(--density-pad-inline); }
    .terminal-os .shell .settings-shell > .room-workspace { grid-column: 1; grid-row: 2; }
  }
}
.terminal-os .settings-shell { grid-template-columns: calc(var(--room-panel-w) + var(--density-gap) * 5) minmax(0, 1fr); }
.terminal-os .device-settings-section { margin: calc(var(--density-gap) + var(--density-pad-block)) 0 0; padding: 0; font-weight: 600; }
.terminal-os .device-settings-note { padding: 0 var(--density-pad-inline); }
.terminal-os .device-settings-actions { display: flex; flex-wrap: wrap; gap: var(--density-gap); align-items: center; }
.terminal-os .device-settings-row-actions { display: flex; flex-wrap: wrap; gap: var(--density-gap); align-items: center; margin-left: auto; flex: 0 0 auto; }
.terminal-os .device-slider-row { display: grid; gap: var(--density-pad-block); padding: var(--density-pad-block) var(--density-pad-inline); }
.terminal-os .device-slider-head { display: flex; align-items: baseline; justify-content: space-between; gap: var(--density-gap); }
.terminal-os .device-slider-value { color: var(--muted); font-variant-numeric: tabular-nums; flex: 0 0 auto; }
.terminal-os .device-slider { width: 100%; margin: 0; accent-color: var(--accent); }
.terminal-os .device-setting-row { display: grid; gap: calc(var(--density-pad-block) / 2); }
.terminal-os .device-switch-row { padding: 0 var(--density-pad-inline); }
.terminal-os .device-switch-row label { justify-content: space-between; }
.terminal-os .device-switch { appearance: none; display: inline-flex; align-items: center; box-sizing: border-box; width: calc(var(--density-row-compact) + var(--density-gap) * 2); height: calc(var(--density-row-compact) - var(--density-pad-block)); padding: calc(var(--density-pad-block) / 2); margin: 0; border: var(--rule); border-radius: var(--density-row-compact); background: var(--panel); flex: 0 0 auto; }
.terminal-os .device-switch::before { content: ""; height: 100%; aspect-ratio: 1; border-radius: 50%; background: var(--muted); }
.terminal-os .device-switch:checked { justify-content: flex-end; background: var(--accent); border-color: var(--accent); }
.terminal-os .device-switch:checked::before { background: var(--paper); }
.terminal-os .device-switch:disabled { opacity: 0.5; }
.terminal-os .device-secret-field-row { display: flex; align-items: center; gap: var(--density-gap); width: 100%; }
.terminal-os .device-secret-field-row .ui-input { flex: 1 1 auto; min-width: 0; }
.terminal-os [data-menu-anchor] { display: inline-flex; align-items: center; color: var(--muted); }
.terminal-os :is([data-dictation-settings], [data-call-agent-settings]) .nav-row-compact { min-height: var(--density-row); padding-inline: 0; border-radius: 0; border-bottom: var(--rule); }
.terminal-os .choice-row-split { display: flex; align-items: stretch; width: 100%; min-width: 0; }
.terminal-os .choice-row-split > .nav-row-compact.choice-row-main { flex: 1 1 auto; min-width: 0; width: auto; border-radius: 0; padding-inline-end: var(--density-pad-inline); }
.terminal-os .choice-row-split > .nav-row-compact.choice-row-note-action { flex: 0 0 auto; width: auto; align-self: stretch; justify-content: center; border-radius: 0; border-inline-start: var(--rule); padding-inline: var(--density-pad-inline); background: color-mix(in srgb, var(--accent) 11%, transparent); color: var(--accent); font-weight: 600; white-space: nowrap; }
.terminal-os .choice-row-split > .nav-row-compact.choice-row-note-action:hover { background: color-mix(in srgb, var(--accent) 18%, transparent); color: var(--accent); }
.terminal-os :is([data-dictation-settings], [data-call-agent-settings]) .device-switch-row { padding-inline: 0; }
.terminal-os :is([data-dictation-settings], [data-call-agent-settings]) .nav-row-compact > .nav-row-count, .terminal-os [data-empty-apps] { color: var(--muted); }
.terminal-os .inner-list-row > .nav-row-count { margin-left: auto; color: var(--muted); }
.terminal-os .app-tile-badge.inline, .terminal-os .agent-option-choice > .app-tile-badge.inline { position: static; display: grid; margin-left: auto; outline: none; flex: none; }
.terminal-os .agent-option-choice > .app-tile-badge.inline { margin-left: 0; }
.terminal-os [data-empty-apps] { text-align: left; }
.terminal-os [data-dictation-settings] .status-row[role="status"] { padding-inline: 0; color: var(--muted); }
.terminal-os .settings-kernel-management-row button[aria-label^="Remove "] { color: var(--danger); }
.terminal-os .settings-kernel-program .placeholder-view { min-height: calc(var(--room-panel-w) - var(--density-gap) * 2); border: var(--rule); border-radius: var(--density-radius); background: color-mix(in srgb, var(--paper) 65%, var(--panel)); }
.terminal-os .settings-machine-update-guide { display: flex; flex-wrap: wrap; align-items: center; justify-content: space-between; gap: var(--density-gap); padding: var(--density-gap) var(--density-pad-inline); border: var(--rule); border-radius: var(--density-radius); background: color-mix(in srgb, var(--accent-soft) 55%, var(--panel)); }
.terminal-os .settings-machine-update-copy { display: grid; gap: calc(var(--density-pad-block) / 2); min-width: 0; flex: 1 1 calc(var(--room-panel-w) * 0.9); }
.terminal-os .settings-machine-update-copy > small { color: var(--muted); }
.terminal-os .settings-machine-update-actions { display: flex; flex-wrap: wrap; align-items: center; gap: var(--density-pad-block); flex: 0 0 auto; }
.terminal-os .settings-machine-update-actions > a { display: inline-flex; align-items: center; text-decoration: none; }
.terminal-os .settings-kernels { display: grid; gap: var(--size-2); }
.terminal-os :is(.settings-kernel-inventory, .settings-terminal-inventory) { display: grid; gap: var(--density-gap); }
.terminal-os :is(.settings-kernel-management-row, .settings-terminal-management-row) { display: flex; align-items: center; gap: var(--density-gap); padding: var(--density-pad-block) 0; border-bottom: var(--rule); }
.terminal-os :is(.settings-kernel-management-row, .settings-terminal-management-row) > button { flex: 0 0 auto; }
.terminal-os .settings-terminal-management-row > span { display: grid; min-width: 0; flex: 1; }
.terminal-os .settings-kernel-offline > summary { cursor: var(--cursor-pointer); }
.terminal-os .settings-kernel-offline > div { display: grid; gap: var(--density-gap); }
.terminal-os .settings-kernel .nav-row-count { width: auto; flex: 0 0 auto; }
.terminal-os .settings-kernel :is(.nav-row, .status-row) { flex: 1 1 auto; min-width: 0; }
.terminal-os .settings-kernel-name { min-width: 0; flex: 1 1 auto; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.terminal-os .settings-kernel .nav-row-count { max-width: 60%; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.terminal-os .settings-kernel.settings-row-wraps .nav-row-count { max-width: 70%; overflow: visible; white-space: normal; text-align: right; }
.terminal-os .settings-kernel.settings-row-wraps .kernel-choice-name > small { overflow: visible; white-space: normal; }
.terminal-os .settings-add-kernel { display: grid; gap: var(--size-10); }
.terminal-os .settings-add-kernel .room-setup-row :is(.ui-input, .ui-textarea) { grid-column: 3 / -1; }
.terminal-os .settings-accounts-kernel { border-bottom: var(--rule); }
.terminal-os .room-setup-row.settings-accounts-kernel select { grid-area: 1 / 3; width: auto; max-width: 100%; justify-self: end; margin: 0; padding: 0; border: 0; background: transparent; color: var(--muted); font: inherit; text-align: right; text-align-last: right; appearance: none; cursor: var(--cursor-pointer); }
.terminal-os .room-setup-row.settings-accounts-kernel select:disabled { cursor: var(--cursor-default); opacity: 1; }
.terminal-os .settings-accounts-kernel > .icon:last-child { grid-area: 1 / 4; width: var(--nav-compact-icon-size); height: var(--nav-compact-icon-size); color: var(--muted); }
.terminal-os .settings-accounts-kernel[data-select-disabled="true"] { cursor: var(--cursor-default); }
.terminal-os .settings-accounts-kernel select:disabled { grid-column: 3 / -1; }
.terminal-os .settings-accounts-kernel > select:disabled + .icon:last-child { display: none; }
.terminal-os .settings-accounts-note { margin: 0; color: var(--muted); }
.terminal-os .status-row.settings-account-body { min-height: calc(var(--px) * 58); gap: var(--size-10); padding-right: calc(var(--px) * 36); border-bottom: var(--rule); border-radius: 0; }
.terminal-os .room-setup-row textarea { grid-column: 3 / -1; min-width: 0; padding: var(--size-4) var(--size-6); border: var(--rule); border-radius: var(--radius-6); background: var(--panel); color: var(--ink); resize: vertical; }
.terminal-os .room-setup-label small { display: block; color: var(--muted); font-weight: 400; }
.terminal-os .desktop-tile-separator { background: transparent; }
.terminal-os .desktop-tile-separator:hover, .terminal-os .desktop-tile-separator:focus-visible { background: var(--line); outline: 0; }
.terminal-os .prompt-box { grid-template-columns: auto minmax(0, 1fr) auto; }
.terminal-os .prompt-box > .prompt-plus { grid-column: 1; grid-row: 1; align-self: center; margin-left: -6px; }
.terminal-os .prompt-box > .prompt-composer { grid-column: 2; }
.terminal-os .prompt-box > .prompt-toolbar { grid-column: 3; }
.terminal-os .prompt-composer:placeholder-shown { white-space: nowrap; text-overflow: ellipsis; }
.terminal-os .prompt-bar { position: relative; }
.terminal-os .prompt-bar-note { margin: 0 0 var(--size-4); padding: 0 var(--density-pad-inline, var(--size-12)); color: var(--muted); line-height: 1.4; }
.terminal-os .provider-menu.skill-picker, .terminal-os .skill-picker { position: absolute; left: 0; right: 0; top: auto; bottom: calc(100% + var(--density-gap)); z-index: var(--z-dropdown); width: auto; display: flex; flex-direction: column; gap: var(--size-2); max-height: calc(var(--px) * 240); overflow-y: auto; padding: var(--density-pad-block); background: var(--panel); border: var(--rule); border-color: color-mix(in srgb, var(--line) 84%, var(--ink)); border-radius: calc(var(--density-radius) + calc(var(--px) * 2)); color: var(--ink); box-shadow: var(--window-shadow) !important; }
.terminal-os .skill-picker-empty { padding: var(--density-pad-block) var(--density-pad-inline); color: var(--muted); }
.terminal-os .skill-picker .nav-row { flex: 0 0 auto; height: auto; display: flex; flex-direction: column; align-items: flex-start; gap: calc(var(--density-pad-block) / 2); padding: var(--density-pad-block) var(--density-pad-inline); text-align: left; }
.terminal-os .skill-picker .nav-row > span { color: var(--ink); font-weight: 500; line-height: 1.3; }
.terminal-os .skill-picker .nav-row[aria-selected=true] { background: var(--surface-selected); }
.terminal-os .skill-picker .nav-row[aria-selected=true] > span { font-weight: 600; }
.terminal-os .skill-picker small { color: var(--muted); line-height: 1.35; display: -webkit-box; -webkit-line-clamp: 2; -webkit-box-orient: vertical; overflow: hidden; }
.terminal-os .skill-chips { display: flex; flex-wrap: wrap; gap: var(--density-pad-block); padding: 0 calc(var(--density-pad-block) / 2) var(--density-pad-block); }
.terminal-os .skill-chip { padding: calc(var(--density-pad-block) / 2) var(--density-pad-inline); border: var(--rule); border-radius: var(--density-radius); background: color-mix(in srgb, var(--ink) 5%, transparent); color: var(--ink); font-weight: 500; }
.terminal-os .skill-chip[data-invalid=true] { border-style: dashed; border-color: color-mix(in srgb, var(--danger) 58%, var(--line)); background: color-mix(in srgb, var(--danger) 8%, var(--panel)); color: color-mix(in srgb, var(--danger) 72%, var(--ink)); }
.terminal-os .prompt-files { display: flex; min-width: 0; height: calc(var(--px) * 62); flex: none; align-items: flex-start; gap: var(--density-gap); padding-bottom: var(--density-pad-block); overflow-x: auto; scrollbar-width: none; }
.terminal-os .prompt-file-tile { position: relative; display: grid; width: calc(var(--px) * 56); height: calc(var(--px) * 56); flex: none; place-items: center; overflow: hidden; border: var(--rule); border-radius: var(--density-radius); background: var(--panel); color: var(--ink); }
.terminal-os .prompt-file-edit { display: grid; place-items: center; width: 100%; height: 100%; padding: 0; border: 0; background: transparent; cursor: var(--cursor-pointer); }
.terminal-os .prompt-file-edit:focus-visible { outline: var(--line-2) solid var(--accent); outline-offset: -2px; }
.terminal-os .prompt-file-tile img { width: 100%; height: 100%; object-fit: cover; }
.terminal-os .prompt-file-glyph { display: grid; min-width: var(--size-24); height: var(--size-22); margin-bottom: var(--density-gap); place-items: center; padding: 0 var(--density-pad-block); border-radius: var(--density-pad-block); background: var(--accent-soft); color: var(--accent); font-weight: 600; line-height: 1; }
.terminal-os .prompt-file-name { position: absolute; right: 0; bottom: 0; left: 0; overflow: hidden; padding: var(--size-1) var(--density-pad-block); background: color-mix(in srgb, var(--panel) 92%, transparent); line-height: var(--size-14); text-align: center; text-overflow: ellipsis; white-space: nowrap; }
.terminal-os .prompt-file-tile[data-kind="image"] .prompt-file-name { opacity: 0; }
.terminal-os .prompt-file-tile[data-kind="image"]:hover .prompt-file-name, .terminal-os .prompt-file-tile[data-kind="image"]:focus-within .prompt-file-name { opacity: 1; }
.terminal-os .prompt-file-tile[data-kind="note"] { width: auto; min-width: calc(var(--px) * 112); max-width: calc(var(--px) * 180); place-items: stretch; }
.terminal-os .prompt-file-tile[data-kind="note"] > :is(.prompt-file-edit, .prompt-file-note-body) { display: flex; flex-direction: column; align-items: flex-start; justify-content: flex-start; gap: var(--size-2); width: 100%; height: 100%; min-width: 0; padding: var(--size-3) var(--density-pad-inline); box-sizing: border-box; text-align: left; color: inherit; font: inherit; }
.terminal-os .prompt-file-tile[data-kind="note"] .prompt-file-glyph { min-width: 0; height: var(--size-14); margin-bottom: 0; flex: none; }
.terminal-os .prompt-file-tile[data-kind="note"] .prompt-file-name { position: static; right: auto; bottom: auto; left: auto; display: -webkit-box; -webkit-box-orient: vertical; -webkit-line-clamp: 2; width: 100%; padding: 0; background: transparent; line-height: var(--size-16); max-height: calc(var(--size-16) * 2); text-align: left; white-space: normal; overflow-wrap: anywhere; }
.terminal-os .prompt-file-tile[data-kind="capturing"] { background: color-mix(in srgb, var(--ink) 4%, var(--panel)); }
.terminal-os .prompt-file-capturing { display: grid; width: 100%; height: 100%; padding: calc(var(--density-gap) + var(--px) * 2); place-items: center; }
.terminal-os .prompt-file-capturing-frame { max-width: 100%; max-height: 100%; min-width: calc(var(--px) * 14); min-height: calc(var(--px) * 10); border: var(--px) dashed color-mix(in srgb, var(--accent) 55%, var(--line)); border-radius: calc(var(--density-radius) / 2); background: color-mix(in srgb, var(--accent) 10%, var(--paper)); }
.terminal-os .prompt-file-remove { position: absolute; top: var(--size-2); right: var(--size-2); display: grid; width: var(--size-16); height: var(--size-16); padding: 0; place-items: center; border: var(--rule); border-radius: var(--density-pad-block); background: var(--paper); color: var(--muted); cursor: var(--cursor-pointer); opacity: 0; }
.terminal-os .prompt-file-tile:hover .prompt-file-remove, .terminal-os .prompt-file-tile:focus-within .prompt-file-remove { opacity: 1; }
.terminal-os .prompt-file-remove:hover, .terminal-os .prompt-file-remove:focus-visible { background: var(--surface-selected); color: var(--ink); outline: 0; }
.terminal-os .prompt-file-remove .icon { width: var(--size-9); height: var(--size-9); }
.terminal-os .prompt-plus-menu { position: fixed; z-index: var(--z-menu); top: 0; right: auto; overflow-y: auto; width: var(--size-200); padding: var(--density-pad-block); margin-top: calc(var(--density-gap) * -1); }
.terminal-os .prompt-setting-slot { position: relative; display: inline-flex; }
.terminal-os span.prompt-setting { cursor: var(--cursor-default); }
.terminal-os .prompt-setting:disabled { color: var(--muted); opacity: .5; cursor: var(--cursor-default); }
.terminal-os .prompt-setting:disabled:hover { background: transparent; }
.terminal-os .prompt-workspace-slot { min-width: 0; flex: 0 0 auto; }
.terminal-os .prompt-workspace-slot > .prompt-setting-workspace[aria-hidden] { visibility: hidden; }
.terminal-os .prompt-setting-workspace.editing { position: absolute; z-index: var(--z-overlay); top: 0; left: 0; min-width: 100%; height: 100%; background: var(--surface-hover); color: var(--ink); }
.terminal-os .prompt-setting-workspace.editing input { min-width: 0; max-width: calc(var(--px) * 320); height: 100%; padding: 0; border: 0; outline: 0; background: transparent; color: inherit; font: inherit; }
.terminal-os .prompt-settings-collapsed .prompt-workspace-slot { flex: 0 1e12 auto; }
.terminal-os .prompt-options-menu { position: fixed; z-index: var(--z-menu); top: auto; right: auto; bottom: auto; left: 0; width: max-content; min-width: calc(var(--px) * 224); max-width: calc(100vw - (var(--density-gap) * 2)); }
.terminal-os .prompt-options-editor { padding: 0 var(--density-pad-inline) var(--density-pad-inline); }
.terminal-os .prompt-setting-form { display: flex; gap: var(--size-4); }
.terminal-os .prompt-setting-form input { min-width: 0; flex: 1; border: var(--rule); border-radius: var(--radius-6); padding: var(--size-5) var(--size-7); background: var(--panel); color: var(--ink); }
.terminal-os .prompt-setting-form button { display: grid; width: var(--size-26); place-items: center; border: 0; border-radius: var(--radius-6); background: var(--pink); color: var(--on-accent); cursor: var(--cursor-pointer); }
.terminal-os .prompt-setting-form .icon { width: var(--size-13); }
.terminal-os .room-setup-row input:not([type="checkbox"]) { grid-column: 3; min-width: 0; padding: 0; border: 0; background: transparent; color: var(--muted); }
.terminal-os .room-setup-row input.ui-input:not([type="checkbox"]) { grid-column: 3 / -1; width: 100%; min-height: var(--size-28); padding: var(--size-4) var(--size-8); border: var(--rule); border-radius: var(--density-radius); background: var(--panel); color: var(--ink); line-height: var(--size-18); }
.terminal-os .settings-account-popup .room-setup-row :is(.ui-select, input.ui-input:not([type="checkbox"])) { grid-column: 2 / -1; }
.terminal-os .room-setup-row [data-pending] { color: var(--muted); }
.terminal-os .agent-option-submenu { width: max-content; min-width: calc(var(--room-panel-w) - var(--density-gap)); max-width: min(calc(var(--px) * 480), calc(100vw - var(--size-16))); }
.terminal-os .agent-option-choices, .terminal-os .agent-option-choice { min-width: 0; }
.terminal-os .agent-option-choice { max-width: 100%; }
.terminal-os .agent-option-choice > span { display: block; }
.terminal-os .agent-option-choice .kernel-status-dot { margin-right: var(--density-gap); }
.terminal-os .signed-out-status { position: fixed; inset: 0; z-index: var(--z-chrome); display: grid; place-content: center; pointer-events: none; }
.terminal-os .signed-out-status .placeholder-view { min-height: 0; pointer-events: auto; }
.terminal-os .signed-out-status .placeholder-view p:empty { display: none; }
.terminal-os .local-restarted-notice { grid-area: notice; display: flex; flex-wrap: wrap; align-items: center; justify-content: center; gap: 0 var(--density-pad-block); padding: var(--density-pad-block) var(--density-pad-inline); border-bottom: var(--rule); background: var(--panel); color: var(--ink); line-height: 1.4; text-align: center; }
.terminal-os .local-restarted-notice > span { color: var(--muted); }
.terminal-os .system-bar-notice-slot { flex: 1 1 0; min-width: min(calc(var(--px) * 240), 32%); height: 100%; display: flex; align-items: center; justify-content: center; gap: var(--density-gap); overflow: hidden; }
.terminal-os .system-bar-notice-slot:empty { display: none; }
.terminal-os .system-bar-notice-slot > .owner-view-indicator { position: static; top: auto; right: auto; max-width: 100%; min-width: 0; padding: 0 var(--density-pad-inline); border: 0; border-radius: 0; background: transparent; color: var(--ink); }
.terminal-os .system-bar-notice-slot > .owner-view-indicator > div { gap: var(--density-gap); max-width: 100%; min-width: 0; }
.terminal-os .system-bar-notice-slot > .owner-view-indicator .button-compact { flex: 0 0 auto; height: var(--size-24); min-height: var(--size-24); padding: 0 var(--size-8); white-space: nowrap; }
.terminal-os .system-bar[data-reload-notice="true"] > .system-window-area:not(.collapsed) { flex: 0 1 auto; }
.terminal-os .system-bar[data-owner-view="true"] > .system-window-area:not(.collapsed) { flex: 0 1 auto; }
.terminal-os .system-bar[data-reload-notice="true"] > .system-window-area:not(.collapsed) > .system-window-strip { width: auto; }
.terminal-os .system-bar[data-owner-view="true"] > .system-window-area:not(.collapsed) > .system-window-strip { width: auto; }
.terminal-os .system-bar[data-reload-notice="true"] > .system-window-area.collapsed { flex: 0 0 auto; }
.terminal-os .system-bar[data-owner-view="true"] > .system-window-area.collapsed { flex: 0 0 auto; }
.terminal-os .topbar-auto-hide .system-bar:is([data-reload-notice="true"], [data-owner-view="true"]) { border-bottom-color: var(--line); background: var(--chrome); transform: translateY(0); transition-delay: var(--motion-0); }
.terminal-os .reload-notice { display: flex; flex-wrap: nowrap; align-items: center; justify-content: center; gap: var(--density-pad-block) var(--density-gap); max-width: 100%; min-width: 0; padding: 0 var(--density-pad-inline); color: var(--ink); line-height: 1.3; text-align: center; }
.terminal-os .reload-notice > .reload-notice-message { display: block; min-width: 0; max-width: 100%; overflow: hidden; white-space: nowrap; text-overflow: ellipsis; }
.terminal-os .reload-notice > .reload-notice-message.reload-notice-split { display: inline-flex; align-items: baseline; text-overflow: clip; }
.terminal-os .reload-notice-prefix { flex: 0 0 auto; white-space: pre; }
.terminal-os .reload-notice-name { min-width: 2ch; flex: 0 100 auto; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.terminal-os .reload-notice-tail { min-width: 0; flex: 0 1 auto; overflow: hidden; text-overflow: ellipsis; white-space: pre; }
.terminal-os .reload-notice-actions { display: inline-flex; align-items: center; gap: var(--density-pad-block); flex: 0 0 auto; }
.terminal-os .reload-notice .window-tab-action { width: auto; min-width: var(--size-24); height: var(--size-24); padding: 0 var(--size-6); flex: 0 0 auto; color: inherit; }
.terminal-os .kernel-status-dot.connecting, .terminal-os .kernel-status-dot.reconnecting { position: relative; background: transparent; color: var(--muted); }
.terminal-os .kernel-status-dot:is(.connecting, .reconnecting):empty { width: calc(var(--px) * 11); height: calc(var(--px) * 11); flex: 0 0 calc(var(--px) * 11); border: calc(var(--px) * 1.5) solid color-mix(in srgb, currentColor 24%, transparent); border-top-color: currentColor; will-change: transform; animation: kernel-dot-spin calc(var(--ms) * 800) linear infinite; }
@keyframes kernel-dot-spin { to { transform: rotate(360deg); } }
.terminal-os .kernel-status-dot .kernel-status-spin { position: absolute; width: calc(var(--px) * 12); height: calc(var(--px) * 12); left: calc(var(--px) * -2.5); top: calc(var(--px) * -2.5); overflow: visible; will-change: transform; animation: kernel-dot-spin calc(var(--ms) * 800) linear infinite; }
.terminal-os .kernel-status-dot line { stroke: currentColor; stroke-width: 1.5; stroke-linecap: round; opacity: .25; }
.terminal-os .kernel-status-dot line:first-child { opacity: 1; }
@media (prefers-reduced-motion: reduce) { .terminal-os .kernel-status-dot .kernel-status-spin, .terminal-os .kernel-status-dot:is(.connecting, .reconnecting):empty { animation: none; will-change: auto; } }
.terminal-os .desk-card-preview { display: block; padding: 0; border: 0; cursor: var(--cursor-pointer); }
.terminal-os .desk-preview-window[data-focused="true"] { border-color: color-mix(in srgb, var(--accent) 38%, var(--line)); }
.terminal-os .shell.self-hosted { grid-template: "system" var(--system-row-h) "desktop" minmax(0, 1fr) / minmax(0, 1fr); }
.terminal-os .agent-pane .freeform-user-message { margin: 0 0 var(--density-gap); }

.terminal-os :is(.settings-kernel, .agent-option-choice) .kernel-choice-name { display: grid; gap: var(--size-2); min-width: 0; flex: 1; text-align: left; }
.terminal-os .agent-option-choices hr { margin: var(--size-4) 0; border: 0; border-top: var(--rule); }
.terminal-os .kernel-choice-name > span, .terminal-os .kernel-choice-name > small { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.terminal-os .kernel-choice-name > small { color: var(--muted); }
.terminal-os span.machine-name-split { display: inline-flex; align-items: baseline; gap: 0; min-width: 0; max-width: 100%; overflow: hidden; text-overflow: clip; white-space: nowrap; }
.terminal-os span.machine-name-split > .machine-name-base { min-width: 0; flex: 0 1 auto; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.terminal-os span.machine-name-split > .machine-name-suffix { flex: 0 0 auto; overflow: visible; text-overflow: clip; white-space: pre; }
.terminal-os .agent-option-choice > span.agent-option-choice-label { display: flex; align-items: center; gap: 0; min-width: 0; overflow: hidden; text-overflow: clip; }
.terminal-os .agent-option-choice > span.agent-option-choice-label > .machine-name-split { flex: 0 1 auto; }
.terminal-os [data-settings-kernel].settings-kernel-management-row:not(.settings-app-row) { flex-wrap: wrap; row-gap: var(--density-pad-block); }
.terminal-os [data-settings-kernel].settings-kernel-management-row:not(.settings-app-row) > .kernel-choice-name { flex: 1 1 14ch; }
.terminal-os [data-settings-kernel].settings-kernel-management-row:not(.settings-app-row) > .status-row-actions { margin-left: auto; }
.terminal-os [data-kernel-needs-update] .kernel-choice-name > small { white-space: normal; overflow: visible; text-overflow: clip; overflow-wrap: anywhere; }
.terminal-os .agent-option-choices .settings-kernel { display: flex; align-items: center; width: 100%; min-width: 0; }
.terminal-os .settings-kernel > .agent-option-choice { width: 100%; flex: 1; min-width: 0; }
.terminal-os .icon-chevron.expanded { transform: rotate(90deg); }

.terminal-os .agent-terminal > .agent-work-item { flex: none; margin: var(--size-10) 0; padding: var(--size-12); border: var(--rule); border-radius: var(--radius-8); background: var(--panel); }
.terminal-os .agent-terminal > .agent-work-item .work-copy, .terminal-os .agent-terminal > .agent-work-item .work-copy > span { white-space: normal; overflow: visible; text-overflow: clip; text-align: left; }
.terminal-os .shell-overlay.browser-region-popup-layer:not([data-has-phone-sheet="true"]) { padding: var(--density-pad-inline); }
.terminal-os .app-popup.browser-region-popup { max-width: calc(100vw - var(--density-row)); max-height: calc(100vh - var(--density-row)); }
.terminal-os .interaction-browser-address button { cursor: var(--cursor-pointer); }


.terminal-os :is(.window-header, .agent-head:not(.carry-panel-head), .workspace-related-header) { box-sizing: border-box; max-height: calc(var(--px) * 34); transition: max-height var(--motion-200) ease, min-height var(--motion-200) ease, padding var(--motion-200) ease, border-width var(--motion-200) ease, opacity var(--motion-200) ease; }
.terminal-os .shell.headers-hidden :is(.window-header, .agent-head:not(.carry-panel-head, .finding), .workspace-related-header) { max-height: 0; min-height: 0; padding-block: 0; border-bottom-width: 0; overflow: hidden; opacity: 0; pointer-events: none; visibility: hidden; transition: max-height var(--motion-200) ease, min-height var(--motion-200) ease, padding var(--motion-200) ease, border-width var(--motion-200) ease, opacity var(--motion-200) ease, visibility var(--motion-0) linear var(--motion-200); }
.terminal-os[data-viewport-resizing="true"], .terminal-os[data-viewport-resizing="true"] * { transition: none !important; }
@media (prefers-reduced-motion: reduce) { .terminal-os :is(.window-header, .agent-head:not(.carry-panel-head), .workspace-related-header), .terminal-os .shell.headers-hidden :is(.window-header, .agent-head:not(.carry-panel-head), .workspace-related-header) { transition: none; } }

.terminal-os .camera-in-use-pill { display: inline-flex; align-items: center; gap: calc(var(--px) * 6); height: calc(var(--px) * 24); padding: 0 calc(var(--px) * 10); border-radius: calc(var(--px) * 999); border: var(--rule); border-color: color-mix(in srgb, var(--status-idle) 55%, var(--line)); background: color-mix(in srgb, var(--status-idle) 16%, var(--panel)); color: var(--ink); font-weight: 600; white-space: nowrap; flex-shrink: 0; }
.terminal-os .camera-in-use-pill.compact { height: calc(var(--px) * 24); gap: calc(var(--px) * 4); padding: 0 calc(var(--px) * 7); margin-left: calc(var(--px) * 4); }
.terminal-os .battery-saving-sign { display: inline-flex; align-items: center; padding: 0 var(--density-gap); }
.terminal-os .battery-saving-leaf { flex: none; }
.terminal-os .settings-kernel[data-readout]:hover { background: transparent; }
.terminal-os .camera-in-use-icon { display: block; flex-shrink: 0; }
.terminal-os .camera-in-use-dot { width: calc(var(--px) * 8); height: calc(var(--px) * 8); border-radius: 50%; background: var(--status-idle); flex-shrink: 0; }
.terminal-os .phone-camera-indicator { display: inline-flex; align-items: center; justify-content: center; padding: 0 calc(var(--px) * 2); }
.terminal-os .shell.prompt-hidden.variant-a { grid-template: "system system" var(--system-row-h) "dock desktop" minmax(0, 1fr) "dock prompt" 0 / var(--dock-column) minmax(0, 1fr); }
.terminal-os .shell.prompt-hidden.variant-a[data-local-restarted="true"] { grid-template: "system system" var(--system-row-h) "dock notice" auto "dock desktop" minmax(0, 1fr) "dock prompt" 0 / var(--dock-column) minmax(0, 1fr); }
.terminal-os .prompt-bar[data-desktop-hidden="true"][data-desktop-floating="false"] > .prompt-box { display: none; }
.terminal-os .prompt-bar[data-desktop-hidden-pending="true"] { opacity: 0; pointer-events: none; }
.terminal-os .prompt-bar .prompt-resize-handle { right: calc(48 * var(--px)); }
.terminal-os .prompt-bar .prompt-hide-toggle { position: absolute; top: calc(-13 * var(--px)); right: calc(10 * var(--px)); z-index: var(--z-lifted); display: inline-flex; align-items: center; justify-content: center; width: calc(26 * var(--px)); height: calc(26 * var(--px)); padding: 0; border: var(--rule); border-color: color-mix(in srgb, var(--line) 82%, var(--ink)); border-radius: var(--radius-999); background: var(--panel); color: var(--muted); cursor: var(--cursor-pointer); box-shadow: var(--tile-caption-shadow) !important; transition: color var(--motion-120) ease, background-color var(--motion-120) ease, border-color var(--motion-120) ease; }
.terminal-os .prompt-bar .prompt-hide-toggle:hover, .terminal-os .prompt-bar .prompt-hide-toggle:focus-visible { color: var(--ink); background: var(--paper); border-color: color-mix(in srgb, var(--line) 58%, var(--ink)); }
.terminal-os .prompt-bar .prompt-hide-toggle .icon { width: calc(15 * var(--px)); height: calc(15 * var(--px)); }
@media (prefers-reduced-motion: reduce) { .terminal-os .prompt-bar .prompt-hide-toggle { transition: none; } }
`

// The Workflows window's own rules sit between these two parts once its code loads (shell-sheets.ts).
export const terminalOsStylesBeforeWorkflows = shellFontFaces + "\n" + prototypeStyles + dockStyles + roomViewStyles + workflowStyles
export const terminalOsStylesAfterWorkflows = shellStyles + paneStyles + buttonStyles + notificationStyles + paneStripStyles + agentsPanelStyles + materialStyles + batteryModeStyles
export const terminalOsStyles = terminalOsStylesBeforeWorkflows + terminalOsStylesAfterWorkflows
