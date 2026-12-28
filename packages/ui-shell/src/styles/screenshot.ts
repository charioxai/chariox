// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
/** The Browser's rules, a Room terminal's tabs and an agent's pointer with them: they load with the code that draws them (kernel-browser/browser-styles.ts). */
export const browserStyles = `
.kernel-browser-window { position: fixed; left: 0; top: 0; width: 100vw; height: 100vh; margin: 0; padding: 0; border: 0; z-index: var(--z-modal);
  display: grid; grid-template-columns: minmax(0, 1fr); grid-template-rows: auto auto minmax(0, 1fr); background: var(--paper); color: var(--text); font-family: var(--ui-font); font-size: var(--ui-text); line-height: 1.3; overflow: hidden; container: kernel-browser-bar / inline-size; }
.kernel-browser-window button { font: inherit; color: inherit; background: none; border: 0; cursor: var(--cursor-pointer); }
.kernel-browser-window button:disabled { opacity: .45; cursor: var(--cursor-default); }
.kernel-browser-window[data-embedded] { position: relative; width: 100%; height: 100%; z-index: auto; }
.kernel-browser-window[data-phone] { grid-template-rows: minmax(0, 1fr); }
.kernel-browser-window[data-phone][data-inline-header="true"] { grid-template-rows: auto minmax(0, 1fr); }
.kernel-browser-window[aria-hidden="true"] { visibility: hidden; opacity: 0; pointer-events: none; }
.kernel-browser-tabstrip { display: flex; align-items: flex-end; gap: calc(var(--px) * 4); min-width: 0; height: calc(var(--px) * 36); padding: calc(var(--px) * 4) var(--density-gap) 0; background: var(--paper); user-select: none; }
.kernel-browser-tabs { display: flex; align-items: flex-end; min-width: 0; flex: 0 1 auto; overflow-x: auto; overflow-y: hidden; scrollbar-width: none; height: 100%; }
.kernel-browser-tab { position: relative; display: flex; align-items: center; gap: calc(var(--px) * 4); flex: 0 1 calc(var(--px) * 240); width: calc(var(--px) * 240); max-width: calc(var(--px) * 240); min-width: calc(var(--px) * 36); height: calc(var(--px) * 32); padding: 0 calc(var(--px) * 6) 0 calc(var(--px) * 10); border-radius: calc(var(--px) * 8) calc(var(--px) * 8) 0 0; box-sizing: border-box; container-type: inline-size; }
.kernel-browser-tab[data-selected] { background: var(--surface-selected); }
.kernel-browser-tab:not([data-selected]):hover { background: var(--panel); }
.kernel-browser-tab:not([data-selected]):not(:hover) + .kernel-browser-tab:not([data-selected]):not(:hover)::before { content: ""; position: absolute; left: 0; top: calc(var(--px) * 7); bottom: calc(var(--px) * 7); width: var(--px); background: var(--line); pointer-events: none; }
.kernel-browser-tab[data-dragging] { opacity: .45; }
.kernel-browser-tab[data-drop-before] { border-inline-start: calc(var(--px) * 2) solid var(--accent); }
.kernel-browser-tab[data-drop-after] { border-inline-end: calc(var(--px) * 2) solid var(--accent); }
.kernel-browser-tab [role="tab"] { display: flex; align-items: center; gap: calc(var(--px) * 6); flex: 1; min-width: 0; height: 100%; padding: 0; text-align: left; overflow: hidden; white-space: nowrap; }
.kernel-browser-tab-icon { flex: none; width: calc(var(--px) * 16); height: calc(var(--px) * 16); display: block; }
/* Shared by Room terminal tabs (TabText); browser tabs are always single-line Chrome tabs. */
.kernel-browser-tab-text { display: grid; min-width: 0; line-height: 1.2; }
.kernel-browser-tab-title { flex: 1; min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.kernel-browser-tab-agent > span { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.kernel-browser-tab-agent { display: flex; min-width: 0; align-items: center; gap: var(--density-pad-inline); color: var(--muted); font-size: var(--ui-text-small); }
.kernel-browser-tab-agent-pill { display: inline-flex; align-items: center; gap: calc(var(--px) * 4); flex: 0 1 auto; max-width: calc(var(--px) * 76); height: calc(var(--px) * 18); padding: 0 calc(var(--px) * 6); border-radius: calc(var(--px) * 9); background: color-mix(in srgb, var(--accent) 12%, transparent); color: var(--muted); font-size: var(--ui-text-small); line-height: 1; overflow: hidden; }
.kernel-browser-tab-agent-dot { flex: none; width: calc(var(--px) * 6); height: calc(var(--px) * 6); border-radius: 50%; background: var(--accent); }
.kernel-browser-tab-agent-name { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
@container (max-width: 112px) { .kernel-browser-tab-agent-name { display: none; } .kernel-browser-tab-agent-pill { padding: 0 calc(var(--px) * 3); background: transparent; } }
@container (max-width: 68px) { .kernel-browser-tab-agent-pill { display: none; } .kernel-browser-tab:not([data-selected]) .kernel-browser-tab-close { display: none; } }
.kernel-browser-tab-audio { display: inline-grid; place-items: center; width: calc(var(--px) * 20); height: calc(var(--px) * 20); padding: 0; border-radius: 50%; flex: none; color: var(--muted); }
.kernel-browser-tab-audio.playing { color: var(--accent); background: color-mix(in srgb, var(--accent) 14%, transparent); }
.kernel-browser-tab-audio:hover { background: var(--line); color: var(--text); }
.kernel-browser-tab-audio.playing:hover { background: color-mix(in srgb, var(--accent) 24%, transparent); color: var(--accent); }
.kernel-browser-tab-close { display: inline-grid; place-items: center; width: calc(var(--px) * 16); height: calc(var(--px) * 16); padding: 0; border-radius: 50%; font-size: var(--ui-text); line-height: 1; flex: none; color: var(--muted); }
.kernel-browser-window-close, .kernel-browser-new-tab, .kernel-browser-tool { display: inline-grid; place-items: center; width: calc(var(--px) * 24); height: calc(var(--px) * 24); border-radius: 50%; font-size: var(--ui-text); line-height: 1; flex: none; }
.kernel-browser-new-tab { width: calc(var(--px) * 28); height: calc(var(--px) * 28); margin: 0 auto calc(var(--px) * 2) 0; font-size: var(--ui-text); }
.kernel-browser-window-close { border-radius: var(--density-radius); margin-left: var(--density-pad-block); }
.kernel-browser-tab-close:hover, .kernel-browser-window-close:hover, .kernel-browser-new-tab:hover:not(:disabled), .kernel-browser-tool:hover:not(:disabled) { background: var(--line); color: var(--text); }
.kernel-browser-session { position: relative; display: flex; align-items: center; gap: var(--density-pad-block); height: 100%; flex: none; }
.kernel-browser-menu { position: absolute; right: 0; top: 100%; z-index: var(--z-overlay); width: min(calc(var(--px) * 260), calc(100vw - var(--density-gap) * 2)); padding: var(--density-radius); border: var(--rule); border-radius: var(--agent-pane-radius); background: var(--surface-selected); box-shadow: var(--window-shadow); }
.kernel-browser-menu button, .kernel-browser-menu p { display: block; width: 100%; margin: 0; padding: var(--ap-kind) var(--ap-gap); text-align: left; border-radius: var(--ap-gap-small); }
.kernel-browser-menu button:hover { background: var(--panel); }
.kernel-browser-menu button[aria-pressed="true"] { color: var(--accent); }
.kernel-browser-warning { color: var(--warning); }
.kernel-browser-toolbar { display: flex; align-items: center; gap: var(--density-radius); min-width: 0; height: calc(var(--px) * 40); padding: 0 var(--density-gap); background: var(--surface-selected); border-bottom: var(--rule); }
.kernel-browser-tool { width: calc(var(--px) * 32); height: calc(var(--px) * 32); font-size: var(--ui-text); }
.kernel-browser-omnibox { flex: 1 1 0; min-width: 0; height: calc(var(--px) * 30); padding: 0 calc(var(--px) * 14); border: 0; border-radius: var(--ap-text); background: var(--paper); color: var(--text); font: inherit; font-size: var(--ui-text); outline: none; overflow: hidden; text-overflow: ellipsis; }
.kernel-browser-omnibox:focus { outline: calc(var(--px) * 2) solid var(--accent); outline-offset: 0; text-overflow: clip; }
@container kernel-browser-bar (max-width: 520px) {
  .kernel-browser-toolbar { gap: var(--density-pad-block); padding-inline: var(--density-pad-block); }
  .kernel-browser-tool { width: calc(var(--px) * 28); height: calc(var(--px) * 28); }
  .kernel-browser-omnibox { padding-inline: calc(var(--px) * 10); }
  .kernel-browser-vault-label { display: none; }
  .kernel-browser-session .kernel-browser-vault-button.button-secondary.button-secondary { width: calc(var(--px) * 28); min-width: calc(var(--px) * 28); padding: 0; gap: 0; }
  .kernel-browser-session .kernel-browser-vault-button.button-secondary.button-secondary .icon { width: calc(var(--px) * 15); height: calc(var(--px) * 15); }
  .kernel-browser-band-actions { gap: var(--density-pad-block); padding-inline: var(--density-pad-block); }
  .kernel-browser-band-actions::before { width: calc(var(--px) * 16); }
}
@container kernel-browser-bar (max-width: 280px) {
  .kernel-browser-toolbar { gap: calc(var(--px) * 2); }
  .kernel-browser-tool { width: calc(var(--px) * 24); height: calc(var(--px) * 24); }
  .kernel-browser-tool[data-browser-nav="forward"] { display: none; }
}
.kernel-browser-page { position: relative; min-height: 0; overflow: hidden; background: var(--paper); }
.kernel-browser-window[data-band] { grid-template-rows: auto minmax(0, 1fr); }
/* Embedded windows can omit the session bar; the page still occupies the flexible row. */
.kernel-browser-window[data-band] > .kernel-browser-page { grid-row: 2; }
.kernel-browser-window[data-band][data-embedded] { grid-template-rows: minmax(0, 1fr); }
.kernel-browser-window[data-band][data-embedded] > .kernel-browser-page { grid-row: 1; }
.kernel-browser-sessionbar { display: flex; justify-content: flex-end; height: calc(var(--px) * 32); padding: 0 var(--density-gap); background: var(--paper); }
.kernel-browser-band-actions::before { content: ""; position: absolute; right: 100%; top: 0; bottom: 0; width: calc(var(--px) * 28); background: linear-gradient(to right, transparent, var(--band-toolbar-bg)); pointer-events: none; }
.kernel-browser-native { position: absolute; display: flex; flex-direction: column; }
.kernel-browser-band-slot { --band-toolbar-bg: var(--paper); position: relative; flex: none; background: var(--paper); container: kernel-browser-bar / inline-size; }
/* Chrome's toolbar row is the lower 46 of the band's 87 px; the actions cover its right end (menu and profile icons). The actions share the page layers' stacking level and sit above them, popups and the drawer: the Vault menu opens down over the page. */
.kernel-browser-band-actions { position: absolute; right: 0; bottom: 0; z-index: var(--z-overlay); display: flex; align-items: center; gap: var(--density-gap); height: 53%; padding: 0 var(--density-gap); background: var(--band-toolbar-bg); }
.kernel-browser-band { display: block; width: 100%; height: 100%; outline: none; }
.kernel-browser-native-page { position: relative; flex: 1; min-height: 0; }
.kernel-browser-plain, .kernel-browser-plain-page { display: contents; }
.kernel-browser-popup { position: absolute; z-index: calc(var(--z-raised) + 2); overflow: hidden; }
.kernel-browser-popup:not([data-painted]) { visibility: hidden; }
.kernel-browser-popup[data-warm] { visibility: hidden; }
.kernel-browser-layer { position: absolute; inset: 0; }
.kernel-browser-window-layer { position: absolute; inset: 0; z-index: calc(var(--z-raised) - 1); display: block; width: 100%; height: 100%; pointer-events: none; }
.kernel-browser-native-page[data-window-front] .kernel-browser-layer { opacity: 0; pointer-events: none; }
/* Chrome's own window pixels sit under the mirror only while a Tab opens or changes. Left painted under the shown page they showed through its translucent parts (a fading banner, an animation), as doubled text. */
.kernel-browser-native-page:not([data-window-front]) .kernel-browser-window-layer { visibility: hidden; }
.kernel-browser-layer[data-incoming] { z-index: calc(var(--z-raised) - 1); }
.kernel-browser-layer:not([data-incoming]) { z-index: var(--z-raised); }
.kernel-browser-layer[data-background] { visibility: hidden; z-index: calc(var(--z-raised) - 1); }
/* The page runtime shows its frame with an inline visibility: visible, which would show a retained Tab through its hidden layer (and make a region capture refuse the overlap). */
.kernel-browser-layer[data-background] iframe { visibility: hidden !important; }
.kernel-browser-layer[data-left], .kernel-browser-layer[data-left] * { visibility: hidden !important; }
.kernel-browser-tab-loading { position: absolute; inset: 0; z-index: calc(var(--z-raised) + 2); pointer-events: none; }
.kernel-browser-tab-loading-bar { position: absolute; left: 0; top: 0; height: var(--density-pad-block); width: 40%; background: var(--accent); animation: kernel-browser-tab-loading-bar calc(var(--ms) * 1100) ease-in-out infinite; }
.kernel-browser-tab-loading-spinner { position: absolute; left: 50%; top: 40%; width: calc(var(--ui-text-small) * 2); height: calc(var(--ui-text-small) * 2); margin: calc(var(--ui-text-small) * -1) 0 0 calc(var(--ui-text-small) * -1); border-radius: 50%; border: calc(var(--px) * 2) solid color-mix(in srgb, var(--text) 12%, transparent); border-top-color: var(--accent); animation: kernel-browser-tab-loading-spin calc(var(--ms) * 800) linear infinite; }
.kernel-browser-tab-icon.kernel-browser-tab-loading-spinner { position: static; width: calc(var(--px) * 16); height: calc(var(--px) * 16); margin: 0; box-sizing: border-box; }
@keyframes kernel-browser-tab-loading-bar { from { transform: translateX(-100%); } to { transform: translateX(250%); } }
@keyframes kernel-browser-tab-loading-spin { to { transform: rotate(360deg); } }
@media (prefers-reduced-motion: reduce) { .kernel-browser-tab-loading-bar, .kernel-browser-tab-loading-spinner { animation-duration: var(--ap-shimmer-duration); } }
/* The page below a notice stays clickable; only its button takes the pointer. */
.kernel-browser-notice { pointer-events: none; position: absolute; left: var(--ap-gap); bottom: var(--ap-gap); z-index: calc(var(--z-raised) + 2); max-width: min(40rem, calc(100% - var(--ap-gap) * 2)); margin: 0; padding: var(--density-gap) var(--ap-gap); border-radius: var(--agent-pane-radius); background: var(--surface-selected); color: var(--text); }
.kernel-browser-notice-action { pointer-events: auto; }
/* Stands above the "Video fallback" notice, which has the same corner. */
.kernel-browser-typing-lost { bottom: calc(var(--ap-gap) * 2 + 2.5rem); }
.screenshot-kernel-browser-surface { background: var(--paper); display: block; width: 100%; height: 100%; object-fit: contain; touch-action: none; touch-action: pinch-zoom; }
.screenshot-kernel-browser-surface[data-anchor="top"] { object-position: 50% 0; }
.screenshot-kernel-browser-surface[hidden] { display: none; }
.kernel-browser-page-surface { position: absolute; inset: 0; overflow: hidden; background: var(--paper); }
.kernel-browser-page-placeholder { position: absolute; inset: 0; z-index: var(--z-raised); display: grid; place-items: center; background: var(--paper); color: var(--muted); pointer-events: none; }
.kernel-browser-page-picture { position: absolute; inset: 0; z-index: var(--z-raised); display: block; width: 100%; height: 100%; pointer-events: none; user-select: none; }
.kernel-browser-empty { pointer-events: auto; }
.kernel-browser-empty .kernel-browser-new-tab { width: calc(var(--px) * 56); height: calc(var(--px) * 56); margin: 0; font-size: var(--ui-text); }
.kernel-browser-empty-failed { display: flex; flex-direction: column; align-items: center; gap: var(--ap-gap); max-width: min(24rem, calc(100% - var(--ap-gap) * 2)); text-align: center; }
.kernel-browser-empty-message { margin: 0; color: var(--muted); font-size: var(--ui-text-small); line-height: 1.45; }
.kernel-browser-page-inputs, .kernel-browser-page-pointer { position: absolute; inset: 0; transform-origin: 0 0; }
.kernel-browser-page-pointer { z-index: calc(var(--z-raised) + 3); pointer-events: none; }
/* Under two fingers the page is one picture that the compositor scales. Let go, it is drawn once more at its new size, sharp. */
.kernel-browser-page-surface:is([data-page-zoom-held], [data-page-zoom-moves]) > :is(.kernel-browser-page-inputs, .kernel-browser-page-pointer) { will-change: transform; }
.kernel-browser-page-surface[data-page-zoom-moves] > :is(.kernel-browser-page-inputs, .kernel-browser-page-pointer) { transition: transform var(--move-duration, var(--desk-slide-duration)) ease-out; }
.kernel-browser-agent-pointer { position: absolute; z-index: calc(var(--z-raised) + 3); display: flex; align-items: flex-start; gap: var(--density-pad-block); color: var(--terminal-prompt); pointer-events: none; transition: left calc(var(--ms) * 156) ease-out, top calc(var(--ms) * 156) ease-out, opacity var(--desk-slide-duration); }
.kernel-browser-agent-pointer[data-color="green"] { color: var(--pane-ansi-green); }
.kernel-browser-agent-pointer[data-color="blue"] { color: var(--pane-ansi-blue); }
.kernel-browser-agent-pointer[data-color="cyan"] { color: var(--pane-ansi-cyan); }
.kernel-browser-agent-pointer[data-color="amber"] { color: var(--status-waiting); }
.kernel-browser-agent-pointer[data-color="orange"] { color: var(--warning); }
.kernel-browser-agent-pointer[data-color="violet"] { color: var(--pane-ansi-magenta); }
.kernel-browser-agent-pointer[data-color="slate"] { color: var(--muted); }
.kernel-browser-agent-pointer svg { width: var(--nav-icon-size); height: var(--nav-icon-size); margin: calc(var(--px) * -2) 0 0 calc(var(--px) * -2); fill: currentColor; stroke: white; stroke-width: 1; }
.kernel-browser-agent-pointer span { margin-top: var(--ui-text-small); padding: var(--density-pad-block) var(--density-radius); border-radius: var(--ap-gap-small); background: var(--terminal-prompt); color: var(--action-label); font-size: var(--ui-text-small); line-height: 1.2; white-space: nowrap; }
.kernel-browser-agent-pointer[data-color="green"] span { background: var(--pane-ansi-green); }
.kernel-browser-agent-pointer[data-color="blue"] span { background: var(--pane-ansi-blue); }
.kernel-browser-agent-pointer[data-color="cyan"] span { background: var(--pane-ansi-cyan); }
.kernel-browser-agent-pointer[data-color="amber"] span { background: var(--status-waiting); }
.kernel-browser-agent-pointer[data-color="orange"] span { background: var(--warning); }
.kernel-browser-agent-pointer[data-color="violet"] span { background: var(--pane-ansi-magenta); }
.kernel-browser-agent-pointer[data-color="slate"] span { background: var(--muted); }
.kernel-browser-agent-pointer[data-dimmed] { opacity: .34; }
.kernel-browser-mirror { position: absolute; }
/* The page's overlay scroll thumbs (no scrollbar takes room in the page): one per axis, over the page area, fading after a scroll. */
.kernel-browser-scroll-thumbs { position: absolute; z-index: calc(var(--z-raised) + 1); overflow: hidden; pointer-events: none; }
.kernel-browser-scroll-thumb { position: absolute; box-sizing: border-box; border: var(--px) solid color-mix(in srgb, white 26%, transparent); border-radius: calc(var(--px) * 999); background: color-mix(in srgb, black 44%, transparent); opacity: 0; pointer-events: none; will-change: transform, opacity; }
.kernel-browser-scroll-thumb[data-axis="y"] { top: 0; right: var(--density-pad-block); width: calc(var(--px) * 6); transition: opacity calc(var(--ms) * 200) ease-out, width calc(var(--ms) * 120) ease-out; }
.kernel-browser-scroll-thumb[data-axis="x"] { left: 0; bottom: var(--density-pad-block); height: calc(var(--px) * 6); transition: opacity calc(var(--ms) * 200) ease-out, height calc(var(--ms) * 120) ease-out; }
.kernel-browser-scroll-thumb[data-shown] { opacity: 1; pointer-events: auto; }
.kernel-browser-scroll-thumb[data-shown][data-axis="y"] { transition: opacity calc(var(--ms) * 60) ease-in, width calc(var(--ms) * 120) ease-out; }
.kernel-browser-scroll-thumb[data-shown][data-axis="x"] { transition: opacity calc(var(--ms) * 60) ease-in, height calc(var(--ms) * 120) ease-out; }
.kernel-browser-scroll-thumb[data-shown][data-axis="y"]:hover { width: calc(var(--px) * 8); }
.kernel-browser-scroll-thumb[data-shown][data-axis="x"]:hover { height: calc(var(--px) * 8); }
.kernel-browser-scroll-thumb[hidden] { display: none; }
/* The previous page stays visible but inert while the next document fills (handover): a click there is not delivered, so the cursor says the page is busy. */
.kernel-browser-mirror[data-mirror-busy] { cursor: progress; }
.kernel-browser-recovery { position: absolute; bottom: var(--ap-gap); left: var(--ap-gap); right: var(--ap-gap); z-index: calc(var(--z-raised) + 1); margin: 0; padding: var(--ap-kind) calc(var(--px) * 14); background: var(--panel); color: var(--text); box-shadow: var(--window-shadow); }
/* A page dialog belongs to its Browser viewport only, leaving the rest of the desktop usable. */
.kernel-browser-page > .kernel-browser-dialog-layer,
.kernel-browser-page > [data-browser-dialog-theme] > .kernel-browser-dialog-layer { position: absolute; inset: 0; z-index: calc(var(--z-raised) + 4); padding: var(--density-pad-inline); }
.kernel-browser-page > [data-browser-dialog-theme] { position: absolute; inset: 0; z-index: calc(var(--z-raised) + 4); }
/* An offer waits in the bottom-right corner: the page above and beside it stays clear and takes the clicks. */
.terminal-os .shell-overlay.kernel-browser-offer-layer { place-items: end end; background: none; backdrop-filter: none; pointer-events: none; }
[data-browser-dialog-theme="beside"] { pointer-events: none; }
.terminal-os .kernel-browser-offer-layer > .kernel-browser-dialog { width: min(calc(var(--px) * 320), calc(100% - var(--density-gap) * 4)); pointer-events: auto; }
/* A page dialog is headerless and compact, with no separator above its buttons. */
.terminal-os .kernel-browser-dialog { width: min(calc(var(--density-gap) * 50), calc(100% - var(--density-gap) * 4)); max-height: calc(100% - var(--density-gap) * 4); }
.terminal-os .kernel-browser-dialog .app-popup-body { padding: calc(var(--density-gap) * 2); gap: calc(var(--density-gap) * 1.5); }
.terminal-os .kernel-browser-dialog .work-editor-field { margin-bottom: 0; }
.terminal-os .kernel-browser-dialog .work-editor-actions { border-top: 0; padding-top: 0; }
.terminal-os .kernel-browser-dialog [role="alert"] { margin: 0; color: var(--danger); }
.kernel-browser-dialog [data-browser-dialog-message] { color: var(--ink); margin: 0; line-height: 1.45; }
`

/** The frame a person draws around the part of the screen to capture. */
export const captureStyles = `
.screenshot-capture-overlay {
  position: fixed; inset: 0; z-index: calc(var(--z-toast) * 21474836 + 47); margin: 0; padding: 0; border: 0;
  width: 100vw; height: 100vh; max-width: none; max-height: none;
  cursor: crosshair; background: transparent; touch-action: none;
}
.screenshot-capture-overlay::backdrop { background: transparent; }
.screenshot-capture-selection {
  position: absolute; border: calc(var(--px) * 2) solid var(--accent);
  background: color-mix(in srgb, var(--status-unread) 8%, transparent); pointer-events: none;
}
`

export const screenshotStyles = browserStyles + captureStyles
