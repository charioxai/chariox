// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The frame carries the blur once. Contents tint that frame without filtering
// each scrollable row. Menus and sheets need a stronger wash over text.
const host = ".terminal-os[data-look]"
const shell = ".terminal-os[data-look] .shell"
const lockedCall = ".terminal-os[data-look] > dialog.call-layer"
const dialogs = ':is(dialog,[role="dialog"],.app-popup)'
const overlays = ':is([role="menu"],[role="listbox"],[role="tooltip"],.toast,.provider-menu,.sub-agents-popup,.desk-arrangement-popover,.phone-model-sheet,.phone-room-menu,.incoming-call-banner-wrap > :where(.center-card))'
const cards = ':is(.theme-card,.desk-card,.desk-card-preview,.phone-card-preview,.phone-model-sheet-card,.window-card,.phone-card,.app-view-agent-turn,.room-history-card,.files-viewer-card,.app-folder-grant-card,.agent-work-item,.settings-account-output,.settings-notif-card,.work-choice:not(:where(.primary)),.messages-rule-card,.messages-contact-list,.phone-transcript,.center-card,.center-talk,.center-preview,.center-example,.store-card,.store-detail-section)'
const controls = ':is(.ui-input,.ui-select,.ui-textarea,.window-action,.window-tab-action,.app-view-footer-btn,.phone-sheet-controls,button.secondary-button,button.primary-button,.button-secondary,.button-danger,.button-success,.button-inverted,.work-choice:where(.primary),.button-ghost,.view-tab,.center-filter-pill,.kernel-browser-tab,.kernel-browser-omnibox,.kernel-browser-tool,.phone-switch-desk,.phone-switcher-start,.phone-key,.phone-control-btn,.phone-tab,.phone-search,.messages-input,.messages-btn,.person-call-control,.person-call-banner-collapse,.incoming-call-audio-btn,.store-machine-trigger)'

/** Row 1363: a film below the page shows only where the page has exactly one colour. A soft shadow changes that colour and
 * would leave a black edge beside the menu until the page shows its own pictures again. */
const filmBelow = `
:root[data-chariox-film-below] .terminal-os.terminal-os.terminal-os :is(${dialogs},${overlays},.notification-banner,.live-call-panel,.person-call-banner,.center-card,.session-flyout-panel,[data-phone-sheet]) { box-shadow: none !important; }
`

export const materialSurfaces = filmBelow + `
${shell} ${overlays},
${shell} .center-view.incoming-call-banners > :is(.live-call-panel,.person-call-banner),
${host} .center-view.incoming-call-banners > :is(.live-call-panel,.person-call-banner),
${host} .center-view.incoming-call-banners > .incoming-call-banner-wrap > .center-card,
${shell} .shell-overlay > [data-phone-sheet],
${shell} :is(.provider-menu,.session-flyout-panel)[data-phone-sheet] {
  border-radius: var(--pane-curve);
  corner-shape: var(--cut, round);
  background: var(--lens);
  color: var(--ink);
  border-color: var(--edge);
  box-shadow: var(--lift) !important;
  backdrop-filter: var(--frost);
}
/* Row 2989 / 3295: dialogs and notifications stay 100% opaque at rest in every theme and viewport so underlying text never shines through. */
${shell} ${dialogs},
${shell} .notification-banner,
${host} dialog.ds-modal {
  border-radius: var(--pane-curve);
  corner-shape: var(--cut, round);
  background: var(--tint, var(--panel));
  color: var(--ink);
  border-color: var(--edge);
  box-shadow: var(--lift) !important;
  backdrop-filter: none;
  -webkit-backdrop-filter: none;
}
/* A menu that holds a second list beside it must not blur by itself: a filter makes it the frame its fixed list is placed in and cut off by.
   A layer behind its rows blurs instead, and draws the bright line at the top, which it would blur away otherwise. */
${shell} :is(.provider-menu,.session-flyout-panel[role="menu"])[data-has-list]:not([data-phone-sheet]) { backdrop-filter: none; isolation: isolate; }
${shell} :is(.provider-menu,.session-flyout-panel[role="menu"])[data-has-list]:not([data-phone-sheet]) > :not([role="menu"]) { position: relative; z-index: var(--z-raised); }
${shell} .provider-menu[data-has-list]:not([data-phone-sheet]) { box-shadow: var(--window-shadow) !important; }
${shell} :is(.provider-menu,.session-flyout-panel[role="menu"])[data-has-list]:not([data-phone-sheet])::before {
  content: "";
  position: absolute;
  z-index: var(--z-base);
  inset: 0;
  border-radius: calc(var(--pane-curve) - var(--px));
  corner-shape: inherit;
  box-shadow: var(--glass-shine-top) !important;
  backdrop-filter: var(--frost);
}
${lockedCall} .incoming-call-audio-btn:not(:hover,:focus,[aria-pressed=true]),
${shell} :is(.ui-input,.ui-select,.ui-textarea,.agents-search,.command-search,.store-search,.store-machine-trigger,.store-filter-chip,.center-filter-pill,.center-card-label,.center-card-preview,.center-card-details-task,.center-card-reply input,.center-card-body code,.notification-banner-icon,.incoming-call-audio-btn,.call-banner-guidance,.person-call-control,.person-call-banner-collapse,.env-script,.phone-switch-desk,.phone-switcher-start,.button-secondary,.kernel-browser-omnibox):not(:hover,:focus,[aria-pressed=true]) {
  background: var(--mist);
  border-color: var(--edge);
}
${shell} .phone-controls > :not(.phone-switch-edge) {
  border-radius: var(--pane-curve);
  corner-shape: var(--cut, round);
  background: var(--lens);
  color: var(--ink);
  border-color: var(--edge);
  box-shadow: var(--lift) !important;
}
${shell} :is(.create-room-button,.prompt-setting,.agents-search,.command-search,.store-search) {
  border-radius: var(--button-curve);
  corner-shape: var(--cut, round);
}
${shell} .kernel-browser-page[data-has-placeholder="true"],
${shell} .kernel-browser-page-placeholder { background: var(--body-glass); }
${shell} .kernel-browser-page-surface[data-paint-mode="loading"] { background: transparent; }
${shell} .window-header {
  background: var(--window-header-surface);
  border-color: var(--edge);
  box-shadow: var(--glass-shine-top) !important;
}
${shell} .app-view-agent-prompt-input {
  background: var(--card-glass);
  border-radius: var(--button-curve);
  corner-shape: var(--cut, round);
}
${shell} .app-view-agent-prompt-input::placeholder { opacity: 1; color: var(--muted); }
${shell} .window-frame :is(.workflow-stage,.workflow-workbench) { background-color: var(--body-glass); }
${lockedCall} :is(.phone-transcript,.center-card),
${shell} ${cards} {
  border-radius: var(--pane-curve);
  corner-shape: var(--cut, round);
  border-color: var(--edge);
  box-shadow: var(--glass-card-shadow) !important;
}
${lockedCall} :is(.phone-transcript,.center-card):not(:hover,.active,.selected,[aria-checked="true"]),
${shell} ${cards}:not(:hover,.active,.selected,[aria-checked="true"]) {
  background: var(--card-glass);
}
${lockedCall} :is(.button-secondary,.button-danger,.button-success,.button-inverted,.phone-key,.phone-control-btn,.incoming-call-audio-btn),
${shell} ${controls} {
  border-radius: var(--button-curve);
  corner-shape: var(--cut, round);
}
${shell} :is(.files-switch,.workspace-related-header,.phone-sheet-controls,.view-tabs,.kernel-browser-tabstrip,.kernel-browser-toolbar,.kernel-browser-sessionbar,.inner-panel-head,.phone-model-sheet-header,.app-kernel-footer,.app-view-footer,.app-view-agent-controls,.app-view-agent-inline-prompt,.app-view-agent-prompt-form,.dialog-actions:not(:where(.settings-shell,.phone-service-section) *),
    .store-header,.messages-header,.messages-thread-header,.messages-composer,.messages-readonly-bar) {
  background: var(--mist);
  border-color: var(--edge);
  box-shadow: var(--glass-shine-top) !important;
}
${lockedCall} .button-danger[data-solid=true],
${shell} :is(.phone-window,.call-layer,[data-phone-sheet]) .button-danger[data-solid=true] {
  background: var(--call-decline-fill);
  color: var(--call-action-label);
}
${shell} .provider-menu .nav-row.danger { color: var(--glass-danger); }
${shell} :is(.messages-window,.settings-shell,.sim-unlock-popup) button:disabled:not([data-setting-loading]) {
  opacity: 1;
  background: var(--mist);
  color: var(--muted);
  border-color: var(--edge);
  box-shadow: none !important;
}
${shell} .window-frame :is(.kernel-browser-window[data-embedded],.project-view,.feature-view,.files-window,.skills-design,.skills-body,.skills-panel,.vault-design,.tab-subwindow-layout,.room-canvas,.workspace-surface,.workflow-settings,.app-view-agent-pane,.store-window) {
  background: var(--body-glass);
}
${shell} :is(.tab-subwindow,.app-dev-mode-panel,.app-view-agent-pane.placement-floating,.carry-panel) {
  border-radius: var(--pane-curve);
  corner-shape: var(--cut, round);
  background: var(--lens);
  color: var(--ink);
  border-color: var(--edge);
  box-shadow: var(--lift) !important;
}
/* New & late-mounted surfaces: keep glass parity above lazy <style> blocks. */
${shell} :is(.center-view .center-card, .notification-banner) .work-icon-action.work-choice:not(.primary):not(:hover):not(:focus-visible) {
  background: var(--mist);
  border-color: var(--edge);
  border-radius: var(--button-curve);
  corner-shape: var(--cut, round);
  box-shadow: var(--glass-shine-top);
}
${shell} :is(.center-view .center-card, .notification-banner) .work-icon-action.work-choice {
  border-radius: var(--button-curve);
  corner-shape: var(--cut, round);
}
${shell} .view-tab[aria-selected="true"] {
  background: color-mix(in srgb, var(--ink) 8%, var(--card-glass));
  border-color: var(--edge);
  box-shadow: var(--glass-shine-top);
}
${shell} .center-view .machines-tabs {
  padding-block: var(--density-pad-block);
}
${shell} :is(.settings-notif-head, .settings-notif-switch-row + .settings-notif-switch-row) {
  border-color: var(--edge);
}
${shell} .device-switch:not(:checked) {
  background: var(--mist);
  border-color: var(--edge);
  box-shadow: var(--glass-shine-top);
}
${shell} .store-filter-chip[aria-pressed="true"] {
  background: color-mix(in srgb, var(--accent) 16%, var(--mist));
  border-color: var(--accent);
}
${shell} .store-card-icon {
  background: var(--mist);
  border-radius: var(--button-curve);
  corner-shape: var(--cut, round);
}
${shell} .store-verified-check {
  background: color-mix(in srgb, var(--accent) 16%, var(--mist));
}
${host} .person-call-banner-badge {
  background: color-mix(in srgb, var(--status-idle) 18%, var(--mist));
}
${host} .person-call-banner-actions > .person-call-control[aria-pressed="true"] {
  background: color-mix(in srgb, var(--accent) 18%, var(--mist));
  border-color: color-mix(in srgb, var(--accent) 45%, var(--edge));
}
${shell} .prompt-bar[data-dictating="true"] .prompt-box,
${shell} .prompt-bar[data-dictating="true"] .prompt-box:focus-within {
  border-color: var(--edge);
  box-shadow: var(--glass-shine-top), var(--window-shadow) !important;
}
${shell} .prompt-bar .prompt-icon-button[data-dictation-phase="listening"],
${shell} .prompt-bar[data-dictating="true"] [data-action="cancel-dictation"] {
  border-color: var(--edge);
  box-shadow: var(--glass-shine-top);
}
${shell} .dictation-inline {
  border-color: var(--edge);
  box-shadow: var(--glass-shine-top), var(--window-shadow);
}
`
