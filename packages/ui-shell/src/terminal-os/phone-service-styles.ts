// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Loaded with the phone's glass controls. Each program keeps its desktop layout at tablet width.
export const phoneServiceStyles = `
@media (max-width: 700px) {
  .terminal-os .shell :is(.shell-overlay:not([data-leaving]),.workflow-canvas-shell,.inventory-table-scroll)[hidden] { display: none; }
  .terminal-os .shell .phone-service-row { display: flex; align-items: center; justify-content: space-between; gap: var(--density-gap); min-height: var(--touch-target); height: auto; overflow-wrap: anywhere; white-space: normal; }
  .terminal-os .shell .phone-service-row > span { flex: 1 1 auto; min-width: 0; text-align: left; }
  .terminal-os .shell .phone-service-row > .icon { flex: none; width: var(--nav-compact-icon-size); height: var(--nav-compact-icon-size); color: var(--muted); }
  .terminal-os .phone-service-section :is(button,input:not([type=checkbox]),select,summary) { min-height: var(--touch-target); max-width: 100%; }
  .terminal-os .phone-service-section :is(dl > div,.workflow-edge-turn-schema) { display: flex; justify-content: space-between; gap: var(--density-gap); overflow-wrap: anywhere; }
  .terminal-os .shell .skills-design :is(.skills-button,.skills-state,.skills-row-main,.window-action,.skills-tab) { min-height: var(--touch-target); }
  .terminal-os .shell .skills-design :is(.skills-row,.skills-group-head) { grid-template-columns: minmax(0,1fr) calc(var(--px) * 100) var(--touch-target); }
  .terminal-os .shell .skills-design :is(.skills-row,.skills-group-head) > .window-action { width: var(--touch-target); min-width: var(--touch-target); }
  .terminal-os .shell .skills-design .skills-row-main { flex-direction: column; align-items: start; gap: var(--density-pad-block); }
  .terminal-os .shell .skills-design .skills-row-main > * { white-space: normal; max-width: 100%; overflow-wrap: anywhere; }
  .terminal-os .shell .workflow-react-flow :is(.react-flow__controls-button,.wf-canvas-panel button) { min-width: var(--touch-target); min-height: var(--touch-target); }
  .terminal-os .shell .phone-service-section .workflow-console-body { height: auto; max-height: none; }
  .terminal-os .shell .phone-service-section .workflow-console-row { grid-template-columns: auto minmax(0,1fr); overflow-wrap: anywhere; }
  .terminal-os .shell .workflow-code-page pre { overflow-x: auto; max-width: 100%; }
  .terminal-os .shell :is(.workflow-code-facts,.workflow-run-card dl) { grid-template-columns: repeat(2,minmax(0,1fr)); }
  .terminal-os .shell .phone-service-section .workflow-run-card dl > div { display: grid; align-content: start; gap: calc(var(--density-pad-block) / 2); min-width: 0; }
  .terminal-os .shell .phone-service-section .workflow-run-card dt { overflow-wrap: normal; }
  .terminal-os .shell .phone-service-section .workflow-run-card dd { min-width: 0; overflow-wrap: anywhere; }
  .terminal-os .phone-service-section pre { white-space: pre-wrap; overflow-wrap: anywhere; }
  .terminal-os .shell [data-room-window][data-phone-service-view="true"] {
    grid-template-columns: minmax(0,1fr) !important;
  }
  .terminal-os .shell [data-room-window][data-phone-service-view="true"] > :is(.room-panel,.inner-panel-width-splitter) { display: none; }
  .terminal-os .shell [data-room-window][data-phone-service-view="true"] > .room-workspace { grid-column: 1; }
  .terminal-os .shell .room-views-layout[data-phone-service-layout] {
    display: grid; grid-template: minmax(0,1fr) / minmax(0,1fr);
  }
  .terminal-os .shell .room-views-layout[data-phone-service-layout] :is(.room-secondary-views,.room-secondary-tiles,.room-secondary-column) { display: contents; }
  .terminal-os .shell .room-views-layout[data-phone-service-layout] :is(.room-view-separator,.room-view-header,.room-view-surface:not(.view-focused),.room-view-surface[hidden]) { display: none; }
  .terminal-os .shell .room-views-layout .room-view-surface.view-focused[data-phone-service-menu-surface="true"] { grid-template-rows: minmax(0,1fr); grid-area: 1 / 1; }
  /* The header of a second view is not shown here, so its row goes too: the Workflows of a Room get the whole height. */
  .terminal-os .shell .room-views-layout[data-phone-service-layout] .room-view-surface.view-focused.secondary-view { grid-template-rows: minmax(0,1fr); }
  .terminal-os .shell .settings-shell { grid-template: minmax(0,1fr) / minmax(0,1fr); }
  .terminal-os .shell .settings-shell > [hidden] { display: none; }
  .terminal-os .shell .settings-shell > :is(.inner-panel,.room-workspace):not([hidden]) {
    display: flex; flex-direction: column; min-width: 0; width: 100%; height: 100%; box-sizing: border-box;
    grid-area: 1 / 1;
  }
  .terminal-os .shell .settings-shell > .inner-panel { border-right: 0; }
  .terminal-os .shell .settings-shell .status-row.software-update-row { min-height: calc(var(--px) * 44); }
  .terminal-os .shell .settings-shell .inner-panel-head { flex: none; }
  .terminal-os .settings-shell .inner-panel-tabs { flex: 1; min-height: 0; align-content: start; grid-auto-rows: max-content; overflow: auto; padding-bottom: var(--phone-prompt-reserve,4rem); }
  .terminal-os .settings-shell [data-phone-page-back] { display: inline-flex; width: auto; align-self: flex-start; align-items: center; gap: var(--density-gap); flex: none; padding: 0 var(--density-gap); margin: var(--density-pad-block) var(--density-gap); background: transparent; color: var(--muted); font-weight: 500; }
  .terminal-os .settings-shell [data-phone-page-back]:focus-visible { outline-offset: calc(var(--px) * -2); }
  .terminal-os .settings-shell [data-phone-page-back] .icon { width: var(--nav-compact-icon-size); height: var(--nav-compact-icon-size); color: var(--muted); }
  .terminal-os [data-phone-page-back] .icon { transform: rotate(180deg); }
  .terminal-os .shell .settings-shell :is(.nav-row,.nav-row-trailing-action,.theme-card,summary,.settings-accounts-kernel,button:not(.settings-app-action),.button-compact.button-compact,input:not([type=checkbox]),select,.device-switch-row) { min-height: var(--touch-target); max-width: 100%; }
  .terminal-os .shell .settings-shell .settings-kernel-management-row { flex-wrap: wrap; }
  .terminal-os .shell .settings-shell .theme-card-grid { grid-template-columns: repeat(2, minmax(0, 1fr)); }
  .terminal-os .shell .settings-shell .appearance-row { flex-wrap: wrap; }
  .terminal-os .shell .settings-shell .appearance-value { flex: 1 1 auto; }
  .terminal-os .shell .settings-shell .appearance-trail { flex: 0 0 auto; }
  .terminal-os .shell .settings-shell .settings-view { width: 100%; min-width: 0; flex: 1; overflow: auto; }
  .terminal-os .settings-shell .nav-row-compact[aria-haspopup=menu] > .settings-kernel-name { min-width: min-content; overflow-wrap: normal; }
  .terminal-os .settings-shell .nav-row-compact[aria-haspopup=menu] > .nav-row-count { min-width: 0; flex-shrink: 1; text-align: end; }
  .terminal-os .shell .settings-shell .settings-window { min-width: 0; max-width: 100%; box-sizing: border-box; padding-inline: calc(var(--density-gap) * 2); }
  .terminal-os .shell .settings-shell .settings-window > .nav-row:not(.settings-phone-action), .terminal-os .shell .settings-shell .settings-window .nav-row-primary { padding-inline: 0; }
  .terminal-os .shell .settings-shell .settings-window > .settings-phone-action { display: flex; align-items: center; justify-content: space-between; padding: 0 calc(var(--density-pad-inline) + var(--density-pad-block)); border: var(--rule); border-color: color-mix(in srgb, var(--line) 86%, var(--ink)); border-radius: var(--density-radius); }
  .terminal-os .shell .settings-shell .settings-phone-action > span { flex: 1 1 auto; min-width: 0; text-align: left; }
  .terminal-os .shell .settings-shell .settings-window > .settings-phone-action > .icon { width: var(--nav-compact-icon-size); height: var(--nav-compact-icon-size); color: var(--muted); }
  .terminal-os .shell .settings-shell .settings-kernel-management-row { flex-wrap: wrap; padding: var(--density-gap) 0; }
  .terminal-os .shell .settings-shell .settings-kernel-inventory .settings-kernel-management-row .kernel-choice-name { flex: 1 1 calc(var(--density-row) * 5); }
  .terminal-os .shell .settings-shell .settings-kernel-inventory .settings-kernel-management-row .kernel-choice-name > small { white-space: normal; overflow: visible; text-overflow: clip; }
  .terminal-os .shell .settings-shell .settings-kernel-management-row.settings-app-row { flex-wrap: nowrap; }
  .terminal-os .shell .settings-shell .settings-app-action.settings-app-action { height: auto; min-height: var(--touch-target); }
  .terminal-os .shell .settings-shell .settings-app-more.settings-app-more { width: var(--touch-target); min-width: var(--touch-target); }
  .terminal-os .shell .settings-shell .settings-kernel-management-row > button:not(:where(.settings-app-action)) { min-height: var(--density-row); padding-inline: calc(var(--density-pad-inline) + var(--density-pad-block)); }
  .terminal-os .settings-shell :is(.settings-account-text,.nav-row span:not(.machine-name-suffix),.settings-window-section) { white-space: normal; overflow-wrap: anywhere; }
  .terminal-os .shell .settings-shell .settings-account-top-agents { padding-left: var(--density-pad-inline); }
  .terminal-os .shell .settings-shell .settings-account-top-agent-name { flex-basis: 100%; white-space: normal; overflow-wrap: anywhere; }
  .terminal-os .shell .settings-shell .settings-account-top-agent-detail { margin-left: 0; text-align: left; }
  .terminal-os .shell .view-tab { height: auto; min-height: var(--touch-target); }
  .terminal-os .shell .machines-view { padding: 0 var(--density-gap) var(--phone-prompt-reserve,4rem); }
  .terminal-os .shell .machines-view :is(.window-action,.room-setup-row,.center-row-open,.window-tab,.nav-row) { min-height: var(--touch-target); }
  .terminal-os .shell .machines-view .window-action { min-width: var(--touch-target); }
  .terminal-os .phone-machine-detail dl > div { display: flex; justify-content: space-between; padding: var(--density-radius) 0; border-bottom: var(--rule); }
  .terminal-os .phone-machine-detail :is(.nav-row,.window-action), .terminal-os .phone-workflow-picker .nav-row { min-height: var(--touch-target); }
  .terminal-os .phone-machine-detail :is(.nav-row,strong,p), .terminal-os .phone-workflow-picker .nav-row { overflow-wrap: anywhere; white-space: normal; }
  .terminal-os .phone-machine-detail .phone-machine-child { display: flex; flex-direction: column; align-items: flex-start; gap: calc(var(--density-pad-block) / 2); padding-block: var(--density-pad-block); text-align: left; }
  .terminal-os .phone-machine-detail .phone-machine-child > small { color: var(--muted); line-height: 1.3; }
  .terminal-os .shell .workflow-workbench { box-sizing: border-box; padding: 0 0 var(--phone-prompt-reserve,4rem); }
  .terminal-os .shell .workflow-workbench .workflow-trigger-row button { height: auto; min-height: var(--touch-target); }
  .terminal-os .shell .workflow-command-bar :is(.workflow-view-tabs,.workflow-view-overflow) { display: none; }
  .terminal-os .shell .workflow-command-bar { flex-wrap: wrap; }
  .terminal-os .shell .workflow-command-bar :is(.workflow-settings-button,.workflow-run-controls button), .terminal-os .workflow-console-toggle { min-height: var(--touch-target); }
  .terminal-os .shell .workflow-run-controls button { min-width: var(--touch-target); }
  .terminal-os .shell .workflow-settings-inspector[data-phone-sheet] > .workflow-inspector-head button { display: none; }
  .terminal-os .shell .workflow-settings-inspector[data-phone-sheet] .workflow-inspector-body { overflow: visible; height: auto; max-height: none; }
  .terminal-os .shell .workflow-settings-inspector[data-phone-sheet] .workflow-inspector-body > .workflow-settings > .workflow-settings-tabs { top: calc(var(--touch-target) + var(--density-pad-inline) - var(--density-gap) * 1.5); z-index: var(--z-raised); background: var(--panel); }
  .terminal-os .shell .workflow-settings-inspector[data-phone-sheet] .workflow-inspector-body > .workflow-settings > .workflow-settings-tabs::before { background: color-mix(in srgb, var(--ink) 6%, var(--panel)); }
  .terminal-os .shell .workflow-settings-inspector[data-phone-sheet] :is(button,input:not([type=checkbox]),select,summary) { min-height: var(--touch-target); max-width: 100%; }
  .terminal-os .shell .workflow-settings-inspector[data-phone-sheet] :is(input,textarea,pre) { min-width: 0; max-width: 100%; box-sizing: border-box; }
  .terminal-os .shell .workflow-settings-inspector[data-phone-sheet] :is(pre,p,dd) { white-space: pre-wrap; overflow-wrap: anywhere; }
  .terminal-os .shell .center-build { display: flex; flex-direction: column; }
  .terminal-os .shell .center-build .center-talk { min-height: 0; flex: 1; }
  .terminal-os .shell .center-card .center-origin { white-space: normal; overflow-wrap: anywhere; }
  .terminal-os .shell .center-examples { grid-template-columns: minmax(0,1fr); }
  .terminal-os .shell .settings-shell [data-wifi-settings] :is(button,input) { height: auto; min-height: calc(var(--px) * 44); }
  .terminal-os .shell .settings-shell [data-wifi-settings] .settings-kernel-management-row { flex-wrap: wrap; }
  .terminal-os .app-popup :is([data-wifi-password-sheet],[data-wifi-detail-sheet],[data-wifi-forget-sheet]) :is(button,input.ui-input,select.ui-select) { height: auto; min-height: calc(var(--px) * 44); }
  .terminal-os .app-popup :is([data-wifi-password-sheet],[data-wifi-forget-sheet]) { padding-top: calc(var(--density-gap) * 2); }
  .terminal-os .shell [data-lock-settings] :is(button.button-secondary,button.button-inverted,button.button-danger,button,input:not([type=checkbox])), .terminal-os .shell [data-lock-pin-sheet] :is(button.button-secondary,button.button-inverted,button.button-danger,button,input.ui-input) { height: auto; min-height: calc(var(--px) * 44); }
  .terminal-os .shell > .owner-view-indicator { position: fixed; z-index: var(--z-chrome); top: auto; bottom: calc(var(--phone-dock-height, 4rem) + env(safe-area-inset-bottom) + var(--density-radius) + var(--phone-prompt-height, 3.375rem) + var(--density-gap) * 2); right: var(--density-gap); max-width: calc(100vw - var(--density-gap) * 2); box-sizing: border-box; border-radius: var(--density-radius); }
  .terminal-os .shell > .owner-view-indicator > div > span { min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .terminal-os .shell[data-phone-window="true"] > .owner-view-indicator { bottom: calc(env(safe-area-inset-bottom) + var(--density-radius) + var(--phone-prompt-height, 3.375rem) + var(--touch-target) + var(--density-gap) * 4); }
  .terminal-os .shell.variant-a[data-phone-window="true"][data-owner-view="true"] > .owner-view-indicator:not([data-prompt-typing]) { position: relative; grid-area: owner-view; top: auto; right: auto; bottom: auto; justify-self: end; margin: var(--density-gap) var(--density-gap) calc(env(safe-area-inset-bottom) + var(--density-radius) + var(--phone-prompt-height, 3.375rem) + var(--density-gap) * 2); }
  .terminal-os .shell.variant-a[data-phone-window="true"][data-owner-view="true"] > .desktop > .window-layer { --phone-prompt-reserve: var(--density-gap); }
  .terminal-os .shell.variant-a[data-phone-window="true"][data-owner-view="true"] .window-body::after { display: none; }
  .terminal-os .shell:not([data-phone-window="true"])[data-owner-view="true"] > .desktop > .desktop-home { bottom: calc(var(--phone-prompt-reserve, 4rem) + var(--owner-view-height, calc(var(--touch-target) + var(--density-gap) * 2)) + var(--density-gap) * 2); }
  .terminal-os .shell > .owner-view-indicator[data-prompt-typing] { bottom: calc(max(env(safe-area-inset-bottom), var(--phone-keyboard-inset, 0px)) + var(--density-radius) + var(--phone-prompt-height, 3.375rem) + var(--density-gap) * 2); }
  .terminal-os .shell > .owner-view-indicator[data-prompt-typing="inapp"] { bottom: calc(var(--px) * 284 + env(safe-area-inset-bottom) + var(--density-radius) + var(--phone-prompt-height, 3.375rem) + var(--density-gap) * 2); }
  .terminal-os .shell > .owner-view-indicator :is(button, .button-compact.button-compact) { flex: 0 0 auto; height: auto; min-height: var(--touch-target); white-space: nowrap; }
  .terminal-os .shell > .owner-view-indicator ~ :is(.toast, .undo-toast, .ds-toast-region:not([style*="bottom"])), .terminal-os .shell > .owner-view-indicator ~ * :is(.toast, .undo-toast, .ds-toast-region:not([style*="bottom"])) { position: fixed; top: auto !important; left: auto !important; right: var(--density-gap) !important; bottom: calc(var(--phone-dock-height, 4rem) + env(safe-area-inset-bottom) + var(--density-radius) + var(--phone-prompt-height, 3.375rem) + var(--touch-target) + var(--density-gap) * 5) !important; max-width: calc(100vw - var(--density-gap) * 2); }
  .terminal-os .shell[data-phone-window="true"] > .owner-view-indicator ~ :is(.toast, .undo-toast, .ds-toast-region:not([style*="bottom"])), .terminal-os .shell[data-phone-window="true"] > .owner-view-indicator ~ * :is(.toast, .undo-toast, .ds-toast-region:not([style*="bottom"])) { bottom: calc(env(safe-area-inset-bottom) + var(--density-radius) + var(--phone-prompt-height, 3.375rem) + var(--touch-target) * 2 + var(--density-gap) * 7) !important; }
  .terminal-os .shell > .owner-view-indicator[data-prompt-typing] ~ :is(.toast, .undo-toast, .ds-toast-region:not([style*="bottom"])), .terminal-os .shell > .owner-view-indicator[data-prompt-typing] ~ * :is(.toast, .undo-toast, .ds-toast-region:not([style*="bottom"])) { top: calc(env(safe-area-inset-top) + var(--touch-target) + var(--density-gap) * 2) !important; bottom: auto !important; }
  .terminal-os .shell > .owner-view-indicator[data-prompt-typing="inapp"] ~ :is(.toast, .undo-toast, .ds-toast-region:not([style*="bottom"])), .terminal-os .shell > .owner-view-indicator[data-prompt-typing="inapp"] ~ * :is(.toast, .undo-toast, .ds-toast-region:not([style*="bottom"])) { top: auto !important; bottom: calc(var(--px) * 284 + env(safe-area-inset-bottom) + var(--density-radius) + var(--phone-prompt-height, 3.375rem) + var(--touch-target) + var(--density-gap) * 5) !important; }
  .terminal-os .shell > .owner-view-indicator ~ .ds-toast-region[style*="bottom"], .terminal-os .shell > .owner-view-indicator ~ * .ds-toast-region[style*="bottom"] { right: var(--density-gap); max-width: calc(100vw - var(--density-gap) * 2); margin-bottom: calc(var(--touch-target) + var(--density-gap) * 4); }
  .terminal-os .shell[data-phone-window="true"] > .owner-view-indicator ~ .ds-toast-region[style*="bottom"], .terminal-os .shell[data-phone-window="true"] > .owner-view-indicator ~ * .ds-toast-region[style*="bottom"] { margin-bottom: calc(var(--touch-target) * 2 + var(--density-gap) * 6); }
  .terminal-os .shell > .owner-view-indicator[data-prompt-typing] ~ .ds-toast-region[style*="bottom"], .terminal-os .shell > .owner-view-indicator[data-prompt-typing] ~ * .ds-toast-region[style*="bottom"] { margin-bottom: calc(var(--touch-target) + var(--density-gap) * 4); }
  .terminal-os .shell > .owner-view-indicator ~ :is(.toast, .undo-toast, .ds-toast-region) :is(button, .window-tab-action), .terminal-os .shell > .owner-view-indicator ~ * :is(.toast, .undo-toast, .ds-toast-region) :is(button, .window-tab-action) { min-width: var(--touch-target); min-height: var(--touch-target); }
  .terminal-os .shell .settings-shell .software-update-actions > .window-action { min-width: var(--touch-target); }
  .terminal-os .shell .settings-shell .software-update-link { display: inline-flex; align-items: center; min-height: var(--touch-target); }
}
`
