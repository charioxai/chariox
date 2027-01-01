// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { structure } from "@chariox/terminal-os-model"

// Styles for the lazy-loaded App View window (footer, Agent Pane chrome, recovery banner, Dev Mode, Folder Grants, drop overlay).
export const appViewStyles = `
.terminal-os .workspace-app-view { position: relative; display: flex; flex-direction: column; height: 100%; min-height: 0; background: transparent; }
.terminal-os .workspace-app-view .app-view-workspace { position: relative; display: flex; flex: 1; min-width: 0; min-height: 0; background: transparent; }
.terminal-os .workspace-app-view .app-view-workspace.placement-bottom { flex-direction: column; }
.terminal-os .workspace-app-view .app-view-stage { position: relative; display: flex; flex-direction: column; flex: 1; min-width: 0; min-height: 0; background: transparent; }
.terminal-os .workspace-app-view .app-view-frame { position: relative; flex: 1; min-height: 0; width: 100%; height: 100%; background: transparent; }
.terminal-os .workspace-app-view .app-view-frame > iframe { background: transparent; }
.terminal-os .workspace-app-view .app-view-frame-staged { position: absolute; inset: 0; visibility: hidden; pointer-events: none; z-index: var(--z-behind); }
/* What the App asks has a strip of its own above the page: the page begins below it while the question stands there, so nothing of the App is covered. On the phone it is a sheet. */
.terminal-os .workspace-app-view .app-view-requests { flex: 0 0 auto; box-sizing: border-box; max-height: 50%; overflow: auto; border-bottom: var(--rule); background: var(--paper); }
.terminal-os .workspace-app-view .app-view-drop-overlay { position: absolute; inset: 0; z-index: var(--z-dropdown); display: grid; place-items: center; background: color-mix(in srgb, var(--panel) 84%, transparent); border: calc(var(--density-pad-block) / 2) dashed var(--accent); color: var(--ink); font-weight: 500; }
.terminal-os .workspace-app-view[data-state=failed] .app-view-frame,
.terminal-os .workspace-app-view[data-state=blocked] .app-view-frame { display: none; }
.terminal-os .workspace-app-view .app-view-failure-actions { display: flex; flex-wrap: wrap; align-items: center; justify-content: center; gap: var(--density-gap); }
/* Keep alpha < 1 so Chromium never marks the opaque-origin App iframe occluded and throttles its rAF before first paint. */
.terminal-os .workspace-app-view .app-view-loading-overlay { position: absolute; inset: 0; z-index: var(--z-raised); background: color-mix(in srgb, var(--panel) 99%, transparent); display: flex; flex-direction: column; }
.terminal-os .workspace-app-view .app-view-progress { position: relative; width: min(calc(var(--density-row) * 5), 60%); height: calc(var(--density-pad-block) * 0.75); margin-top: var(--density-pad-block); border-radius: var(--tooltip-radius); background: var(--line); overflow: hidden; }
.terminal-os .workspace-app-view .app-view-progress-bar { display: block; height: 100%; border-radius: inherit; background: var(--accent); transform-origin: left center; transition: transform var(--desk-slide-duration) ease-out; }
.terminal-os .workspace-app-view .app-view-progress.is-determinate .app-view-progress-bar { width: 100%; }
.terminal-os .workspace-app-view .app-view-progress.is-indeterminate .app-view-progress-bar { width: 40%; animation: app-view-progress-slide calc(var(--desk-slide-duration) * 5) ease-in-out infinite; }
@keyframes app-view-progress-slide { 0% { transform: translateX(-100%); } 100% { transform: translateX(250%); } }
@media (prefers-reduced-motion: reduce) { .terminal-os .workspace-app-view .app-view-progress.is-indeterminate .app-view-progress-bar { animation: none; width: 60%; margin-inline: auto; } }
.terminal-os .workspace-app-view .app-view-placeholder-icon { position: relative; width: calc(var(--density-row) + var(--density-gap)); height: calc(var(--density-row) + var(--density-gap)); border: var(--rule); border-radius: calc(var(--density-radius) + var(--density-pad-block)); overflow: hidden; display: grid; place-items: center; background: color-mix(in srgb, var(--surface-selected) 45%, var(--panel)); color: var(--ink); }
:root[data-theme="dark"] .terminal-os .workspace-app-view .app-view-placeholder-icon:not(:has(> :is(.app-icon-monochrome, .app-icon-monochrome-raster))) { background: color-mix(in srgb, var(--ink) 88%, var(--panel)); }
.terminal-os .workspace-app-view .app-view-placeholder-icon > img { width: 100%; height: 100%; object-fit: cover; display: block; }
.terminal-os .workspace-app-view .app-view-placeholder-icon > .app-icon-monochrome { width: 68%; height: 68%; color: var(--ink); display: block; }
.terminal-os .app-view-footer { justify-content: space-between; gap: var(--density-gap); }
.terminal-os .app-view-footer-items { display: flex; flex: 1; min-width: 0; align-items: center; gap: calc(var(--density-pad-block) * 1.5); overflow-x: auto; }
.terminal-os .app-view-footer[data-project] { flex: 0 0 auto; }
.terminal-os .app-project-controls {
  display: grid; width: 100%; align-items: center; gap: var(--density-pad-block);
  grid-template-columns: calc(var(--px) * 64) calc(var(--px) * 86) minmax(0, 1fr) calc(var(--px) * 88);
}
.terminal-os .app-view-footer .app-project-controls .app-view-footer-btn {
  justify-content: center; padding-inline: var(--density-pad-block); min-width: 0;
}
.terminal-os .app-project-status {
  min-width: 0; text-align: center; white-space: nowrap; overflow: hidden; text-overflow: ellipsis; color: var(--ink);
}
.terminal-os .app-view-footer-chrome { display: flex; flex: 0 0 auto; align-items: center; gap: var(--density-pad-block); }
.terminal-os .app-view-footer-sep { width: calc(var(--density-pad-block) / 4); height: var(--ui-text); background: var(--line); flex: 0 0 auto; }
.terminal-os .app-view-footer-status { display: inline-flex; align-items: center; gap: var(--density-pad-block); color: var(--muted); white-space: nowrap; }
.terminal-os .app-view-footer-status.tone-accent { color: var(--accent); }
.terminal-os .app-view-footer-status.tone-danger { color: var(--danger); }
.terminal-os .app-view-footer-status .icon { width: var(--ap-small); height: var(--ap-small); flex: 0 0 auto; }
.terminal-os .app-view-footer-btn { display: inline-flex; align-items: center; gap: var(--density-pad-block); height: calc(var(--density-row-compact) - var(--density-pad-block) * 1.5); padding: 0 var(--tooltip-pad-inline); border: var(--rule); border-radius: var(--tooltip-radius); background: var(--panel); color: var(--ink); white-space: nowrap; }
.terminal-os .app-view-footer-btn .icon { width: var(--ap-small); height: var(--ap-small); flex: 0 0 auto; }
.terminal-os .app-view-footer-btn:hover:not(:disabled),
.terminal-os .app-view-footer-btn:focus-visible:not(:disabled) { background: var(--surface-hover); outline: 0; }
.terminal-os .app-view-footer-btn.pressed { border-color: var(--accent); background: var(--surface-selected); color: var(--ink); }
.terminal-os .app-view-footer-btn.variant-primary { border-color: var(--ink); background: var(--ink); color: var(--paper); }
.terminal-os .app-view-footer-btn.variant-primary:hover:not(:disabled) { background: color-mix(in srgb, var(--ink) 85%, var(--paper)); color: var(--paper); }
.terminal-os .app-view-footer-btn.variant-danger { color: var(--danger); }
.terminal-os .app-view-footer-btn:disabled { opacity: 0.5; }
.terminal-os .app-view-agent-pane { position: relative; display: flex; flex-direction: column; flex: 0 0 auto; min-width: calc(var(--density-row) * 4); max-width: calc(var(--density-row) * 40); min-height: 0; background: var(--panel); color: var(--ink); }
.terminal-os .app-view-agent-pane.placement-right { border-left: var(--rule); }
.terminal-os .app-view-agent-pane.placement-left { border-right: var(--rule); }
.terminal-os .app-view-agent-pane.placement-bottom { width: auto; max-width: none; min-height: calc(var(--density-row) * 4); max-height: calc(var(--density-row) * 40); border-top: var(--rule); }
.terminal-os .app-view-agent-pane.placement-floating { position: absolute; right: var(--ap-gap); bottom: var(--ap-gap); z-index: var(--z-sidebar); max-width: calc(100% - var(--ap-gap) * 2); height: min(calc(var(--density-row) * 14), calc(100% - var(--ap-gap) * 2)); border: var(--rule); border-radius: var(--agent-pane-radius); box-shadow: var(--window-shadow); overflow: hidden; }
.terminal-os .app-view-agent-resizer { position: absolute; z-index: var(--z-raised); }
.terminal-os .app-view-agent-pane.placement-right > .app-view-agent-resizer { top: 0; bottom: 0; left: calc(var(--density-pad-block) * -1); width: var(--density-gap); }
.terminal-os .app-view-agent-pane.placement-left > .app-view-agent-resizer { top: 0; bottom: 0; right: calc(var(--density-pad-block) * -1); width: var(--density-gap); }
.terminal-os .app-view-agent-pane.placement-bottom > .app-view-agent-resizer { left: 0; right: 0; top: calc(var(--density-pad-block) * -1); height: var(--density-gap); }
/* Give the App and its docked transcript the full phone width. Moving the
   divider never changes the signed frame's mount or the saved placement. */
@media (max-width: 700px) {
  .terminal-os .workspace-app-view .app-view-workspace { flex-direction: column; }
  .terminal-os .app-view-agent-pane:not(.placement-floating) {
    min-width: 0; max-width: none; min-height: 0; max-height: 50%;
    border-inline: none; border-block-start: var(--rule); border-radius: 0; box-shadow: none !important;
  }
  .terminal-os .app-view-agent-pane.placement-left { border-block-start: none; border-block-end: var(--rule); }
  .terminal-os .app-view-agent-pane:is(.placement-left,.placement-right) > .app-view-agent-resizer {
    inset: calc(var(--density-pad-block) * -1) 0 auto; width: auto; height: var(--density-gap); cursor: var(--cursor-ns-resize);
  }
  .terminal-os .app-view-agent-pane.placement-left > .app-view-agent-resizer { top: auto; bottom: calc(var(--density-pad-block) * -1); }
  .terminal-os .app-view-agent-pane.placement-floating { max-width: calc(100% - var(--ap-gap) * 2); }
  .terminal-os .workspace-app-view .app-view-footer-btn { height: auto; min-height: var(--touch-target); min-width: var(--touch-target); justify-content: center; }
  .terminal-os .workspace-app-view .app-view-agent-prompt-input { height: auto; min-height: var(--touch-target); }
  .terminal-os .workspace-app-view .app-view-requests .work-icon-action.work-choice { height: auto; min-height: var(--touch-target); }
  .terminal-os .app-view-footer { padding-block: var(--density-pad-block); }
  .terminal-os .app-view-footer[data-project] .app-view-agent-toggle span { display: none; }
  .terminal-os .app-view-footer[data-project] .app-view-agent-toggle { padding: 0; width: var(--touch-target); }
  .terminal-os .app-project-controls {
    grid-template-columns: var(--size-48) calc(var(--px) * 68) minmax(var(--touch-target), 1fr) calc(var(--px) * 68);
    height: var(--touch-target);
  }
  .terminal-os .app-view-footer .app-project-controls .app-view-footer-btn {
    height: var(--touch-target); font-size: var(--ui-text-small) !important;
  }
  .terminal-os .workspace-app-view .app-project-controls .app-project-status {
    display: -webkit-box; -webkit-line-clamp: 2; -webkit-box-orient: vertical;
    white-space: normal; font-size: var(--ui-text-small) !important; line-height: 1.2;
  }
}
.terminal-os .app-view-agent-controls { display: flex; align-items: center; justify-content: space-between; gap: var(--density-gap); min-height: var(--density-row); padding: var(--density-pad-block) var(--density-pad-inline); border-bottom: var(--rule); background: var(--chrome); }
.terminal-os .app-view-agent-title { display: inline-flex; align-items: center; gap: calc(var(--density-pad-block) * 1.5); min-width: 0; font-weight: 500; color: var(--ink); }
.terminal-os .app-view-agent-title.empty { color: var(--muted); }
.terminal-os .app-view-agent-title .icon { width: var(--nav-compact-icon-size); height: var(--nav-compact-icon-size); flex: 0 0 auto; color: var(--muted); }
.terminal-os .app-view-agent-title > span { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.terminal-os .app-view-agent-actions { display: flex; flex: 0 0 auto; align-items: center; gap: calc(var(--density-pad-block) / 2); }
.terminal-os .provider-menu.app-view-agent-menu { position: fixed; right: auto; z-index: var(--z-menu); width: auto; min-width: calc(var(--density-row) * 4); }
.terminal-os .provider-menu.app-view-agent-menu .agent-option-choice { position: relative; width: 100%; justify-content: center; padding-inline: calc(var(--density-pad-inline) * 2.5); text-align: center; }
.terminal-os .provider-menu.app-view-agent-menu .agent-option-choice.selected::after { position: absolute; right: var(--density-pad-inline); }
@media (max-width: 700px) {
  .terminal-os .shell .provider-menu.app-view-agent-menu[data-phone-sheet] { inset: auto calc(var(--px) * -1) 0 !important; height: auto !important; max-height: 60dvh !important; padding-top: var(--density-pad-block); padding-bottom: max(var(--density-gap), env(safe-area-inset-bottom)); }
}
.terminal-os .app-view-agent-transcript { flex: 1; min-height: 0; overflow: auto; padding: var(--density-pad-inline); display: flex; flex-direction: column; gap: var(--density-gap); }
.terminal-os .app-view-agent-turn { display: flex; flex-direction: column; gap: calc(var(--density-pad-block) / 2); padding: calc(var(--density-pad-block) * 1.5) var(--density-pad-inline); border: var(--rule); border-radius: calc(var(--density-pad-block) * 1.5); background: var(--paper); }
.terminal-os .app-view-agent-turn p { margin: 0; overflow-wrap: anywhere; }
.terminal-os .app-view-agent-turn-meta,
.terminal-os .app-view-agent-empty { color: var(--muted); }
.terminal-os .app-view-agent-inline-prompt { border-top: var(--rule); background: var(--chrome); padding: calc(var(--density-pad-block) * 1.5) var(--density-pad-inline); }
.terminal-os .app-view-agent-prompt-form { display: flex; align-items: center; gap: calc(var(--density-pad-block) * 1.5); padding: calc(var(--density-pad-block) * 1.5) var(--density-pad-inline); border-top: var(--rule); background: var(--chrome); }
.terminal-os .app-view-agent-inline-prompt .app-view-agent-prompt-form { padding: 0; border-top: 0; }
.terminal-os .app-view-agent-prompt-input { flex: 1; min-width: 0; height: calc(var(--density-gap) * 3); padding: 0 var(--density-pad-inline); border: var(--rule); border-radius: var(--button-curve, var(--tooltip-radius)); background: var(--panel); color: var(--ink); }
.terminal-os .app-view-agent-prompt-input:focus-visible { border-color: var(--pane-focus-border); outline: 0; }
.terminal-os .app-view-recovery { display: flex; flex-wrap: wrap; align-items: center; justify-content: space-between; gap: var(--density-gap); padding: calc(var(--density-pad-block) * 1.5) var(--ap-kind); border-bottom: var(--rule); background: var(--accent-soft); color: var(--ink); }
.terminal-os .app-view-recovery-text { flex: 1 1 ${structure["size-200"]}; min-width: 0; }
.terminal-os .app-connect-form { display: flex; flex-direction: column; flex: 1 0 100%; gap: var(--density-gap); }
.terminal-os .app-view-recovery-actions { display: flex; flex: 0 0 auto; flex-wrap: wrap; align-items: center; gap: calc(var(--density-pad-block) * 1.5); }
.terminal-os .app-dev-mode-panel { position: absolute; right: var(--ap-gap); bottom: var(--density-row); z-index: var(--z-dropdown); width: min(calc(var(--room-panel-w) * 2 + var(--density-gap) * 10), calc(100% - var(--ap-gap) * 2)); max-height: min(calc(var(--density-row) * 15 + var(--ap-kind)), calc(100% - var(--ap-gap) * 4)); overflow: auto; display: flex; flex-direction: column; gap: var(--density-gap); padding: var(--ap-kind); border: var(--rule); border-radius: var(--agent-pane-radius); background: var(--panel); color: var(--ink); box-shadow: var(--window-shadow); }
.terminal-os .app-dev-mode-row { display: flex; align-items: center; justify-content: space-between; gap: calc(var(--density-pad-block) * 1.5); flex-wrap: wrap; }
.terminal-os .app-dev-mode-group { display: inline-flex; align-items: center; gap: var(--density-pad-block); }
.terminal-os .app-dev-mode-meta { color: var(--muted); }
.terminal-os .app-dev-mode-form { display: flex; align-items: center; gap: calc(var(--density-pad-block) * 1.5); }
.terminal-os .app-dev-mode-errors { margin: 0; padding: calc(var(--density-pad-block) * 1.5) var(--density-pad-inline); list-style: none; border: var(--rule); border-radius: calc(var(--density-pad-block) * 1.5); background: var(--paper); color: var(--danger); display: flex; flex-direction: column; gap: var(--density-pad-block); }
.terminal-os .app-dev-mode-inspector { display: flex; flex-direction: column; gap: calc(var(--density-pad-block) * 1.5); border-top: var(--rule); padding-top: var(--density-gap); }
.terminal-os .app-dev-mode-sections { display: flex; flex-direction: column; gap: var(--density-gap); }
.terminal-os .app-dev-mode-section { display: flex; flex-direction: column; gap: var(--density-pad-block); }
.terminal-os .app-dev-mode-item { display: flex; flex-direction: column; gap: calc(var(--density-pad-block) / 2); padding: var(--tooltip-offset) var(--tooltip-pad-inline); border: var(--rule); border-radius: var(--tooltip-radius); background: var(--paper); }
.terminal-os .app-dev-mode-code { margin: calc(var(--density-pad-block) / 2) 0 0; padding: var(--tooltip-offset) calc(var(--density-pad-block) * 1.5); border-radius: var(--density-pad-block); background: var(--chrome); overflow: auto; max-height: calc(var(--density-row) * 4); white-space: pre-wrap; overflow-wrap: anywhere; }
.terminal-os .workspace-app-view[data-file-drop-active="true"] { outline: calc(var(--density-pad-block) / 2) dashed var(--accent); outline-offset: calc(var(--density-pad-block) / -2); }
.terminal-os .app-folder-grants-section { display: grid; gap: calc(var(--density-pad-block) * 1.5); }
.terminal-os .app-folder-grant-card { display: grid; gap: calc(var(--density-pad-block) * 1.5); padding: var(--density-gap); border: var(--rule); border-radius: calc(var(--density-pad-block) * 1.5); background: var(--panel); }
.terminal-os .app-folder-grant-row { display: flex; align-items: center; justify-content: space-between; gap: var(--density-gap); padding: calc(var(--density-pad-block) * 1.5) var(--density-pad-inline); border: var(--rule); border-radius: calc(var(--density-pad-block) * 1.5); }
.terminal-os .app-folder-grant-meta { display: grid; gap: calc(var(--density-pad-block) / 2); min-width: 0; }
.terminal-os .app-folder-grant-meta > span, .terminal-os .app-folder-grant-meta > small { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.terminal-os .app-folder-grant-meta > small { color: var(--muted); }
.terminal-os .window-frame[data-has-app-view][hidden] { display: flex; visibility: hidden; pointer-events: none; }
.terminal-os .window-body[data-app-view-panel][hidden],
.terminal-os .tab-subwindow-column[data-app-view-panel][hidden],
.terminal-os .tab-subwindow[data-app-view-panel][hidden],
.terminal-os [data-put-away-tab][data-app-view-panel][hidden] { display: flex; position: absolute; inset: 0; visibility: hidden; pointer-events: none; z-index: var(--z-behind); }
`
