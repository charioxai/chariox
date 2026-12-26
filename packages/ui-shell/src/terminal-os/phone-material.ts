// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Some sheets live beside the shell in the top layer. Use the same materials
// there, keeping the transparent host clear and frosting only its panel.
const host = ".terminal-os[data-look]"
const shell = host + " .shell.variant-a"

export const phoneMaterial = `
@media (max-width: 700px) {
  /* Row 1365 Phase 2: phone disables live backdrop-filter/filter blur (Adreno 630 Freedreno GPU readback stalls)
     and uses high-contrast flat Opal surfaces instead. */
  .terminal-os { --frost: none; }
  ${host} {
    --frost: none;
    --mist: var(--panel);
    --glass: var(--panel);
    --lens: var(--panel);
    --card-glass: var(--panel);
    --body-glass: var(--paper);
  }
  ${host}:not([data-look="opal-light"], [data-look="opal-dark"]) {
    --mist: var(--tint, var(--paper));
    --glass: var(--tint, var(--panel));
    --lens: var(--tint, var(--panel));
  }
  ${host} > .phone-status-bar {
    background: var(--chrome);
    box-shadow: var(--glass-edge-bottom);
  }
  ${host} :is(.quick-panel,.phone-model-sheet) {
    background: var(--glass);
    border-color: var(--edge);
    border-radius: var(--pane-curve);
    corner-shape: var(--cut, round);
    box-shadow: none !important;
    backdrop-filter: none;
  }
  ${host} .quick-panel { border-top-left-radius: 0; border-top-right-radius: 0; }
  ${host} .phone-model-sheet { border-bottom-left-radius: 0; border-bottom-right-radius: 0; }
  ${host} :is(.quick-level,.quick-tile.ds-button,.phone-model-sheet-card) {
    border-radius: var(--pane-curve);
    corner-shape: var(--cut, round);
    box-shadow: var(--glass-shine-top) !important;
  }
  ${host} :is(.quick-level,.quick-tile.ds-button:not([aria-checked=true]),.phone-model-sheet-card) {
    background: var(--card-glass);
    border-color: var(--edge);
  }
  ${host} :is(.phone-model-sheet-header,.phone-model-sheet-section-label,.phone-model-sheet-close) {
    background: var(--mist);
    border-color: var(--edge);
  }
  ${shell} .settings-shell .nav-row-count { color: color-mix(in srgb, var(--ink) 35%, var(--glass-secondary)); }
  ${shell} .app-view-footer-chrome .app-view-footer-btn { min-height: var(--touch-target); min-width: var(--touch-target); justify-content: center; }
  ${shell} .app-view-footer-chrome .icon { width: var(--nav-icon-size); height: var(--nav-icon-size); }
  ${shell} :is(.settings-shell,.shell-overlay) :is(input,textarea)::placeholder { color: var(--muted); opacity: 1; }
  ${shell} :is(.carry-panel,.app-view-agent-pane.placement-floating) {
    --phone-prompt-reserve: var(--density-gap);
    --muted: var(--glass-secondary);
    background: var(--lens);
    backdrop-filter: none;
  }
  ${shell} .agents-panel[data-phone-start-panel] { background: var(--lens); border-radius: var(--pane-curve); }
  /* Match with [data-look] so backdrop-filter: none strictly beats lazy <head> stylesheets appended after phoneMaterial. */
  ${host} :is(
    .phone-agents-backdrop,
    .phone-controls > :not(.phone-switch-edge),
    .phone-switcher-layer,
    .phone-agent-presence .ui-agent-pill,
    .appearance-phone-scrim,
    .customize-pick-bar,
    .app-popup-layer,
    .window-list-overlay,
    .phone-bottom-pill,
    .phone-bottom-search,
    .shell-overlay
  ) { backdrop-filter: none; -webkit-backdrop-filter: none; }
  .terminal-os .shell .desktop-icon-bubble { transition: none; }
  .terminal-os[data-look] .shell[data-phone-window="true"] { background: var(--wall), var(--desktop); }
  .terminal-os[data-look] .shell .window-frame:not([data-floating]) { backdrop-filter: none; }
  ${shell} .phone-switcher-layer { background: var(--body-glass); backdrop-filter: none; }
  ${shell} .phone-switcher { background: transparent; box-shadow: none !important; backdrop-filter: none; }
  .terminal-os[data-look] .shell .phone-controls > :not(.phone-switch-edge) { background: var(--glass); }
  .terminal-os .shell .agents-panel[data-phone-start-panel] .room-agent-state[data-has-time="true"] {
    grid-template-columns: auto var(--density-gap);
    gap: var(--density-gap);
  }
  .terminal-os .shell .agents-panel[data-phone-start-panel] .room-agent-state time { grid-column: 1; }
  .terminal-os .shell .agents-panel[data-phone-start-panel] .room-agent-state[data-has-time="true"] .agent-dot { grid-column: 2; }
  ${shell} .settings-shell > :is(.inner-panel,.room-workspace),
  ${shell} [data-files-viewer] { background: var(--body-glass); }
  ${shell} :is(.phone-card-screen,.phone-card-icon,.settings-phone-action,.phone-browser-page-row:not([data-selected])) {
    background: var(--card-glass);
    border-color: var(--edge);
    border-radius: var(--pane-curve);
    corner-shape: var(--cut, round);
  }
  ${shell} :is(.phone-browser-url-blob,.phone-browser-history,.phone-browser-tabs-blob,.phone-browser-sheet-actions button:not(.phone-browser-new-tab)) {
    background: var(--card-glass);
    border-color: var(--edge);
    border-radius: var(--button-curve);
    corner-shape: var(--cut, round);
  }
  ${shell} :is(.phone-terminal-keys button,.phone-browser-sheet-actions button) {
    border-radius: var(--button-curve);
    corner-shape: var(--cut, round);
  }
  ${shell} .phone-terminal-keys button:not([aria-pressed=true]) {
    background: var(--lens);
    border-color: var(--edge);
  }
  ${host} :is(.quick-panel,.phone-model-sheet,.settings-shell,.center-view,.phone-switcher,.shell-overlay) {
    --muted: var(--glass-secondary);
  }
  ${shell} :is(.view-tabs, .settings-shell .inner-panel-head) {
    background: transparent;
    border-inline: 0;
    box-shadow: none !important;
  }
  /* Paint Room/Assistant pane corner-shape on ::after over opaque --body-glass so .agent-pane
     never clips scrolling transcripts with a non-round corner-shape clip-mask RenderPass. */
  ${shell} .room-workspace .agent-pane {
    corner-shape: round;
    border-radius: 0;
    border-width: 0;
    padding: var(--px);
    box-shadow: none !important;
  }
  ${shell} .room-workspace .agent-pane.pane-active {
    padding: var(--line-2);
  }
  ${shell} .room-workspace :is(.strip-single, .strip-full, .assistants-thread-host) .agent-pane.pane-active,
  ${shell} .window-frame:not(.focused) .room-workspace .agent-pane.pane-active {
    padding: var(--px);
  }
  ${shell} .room-workspace .agent-pane > .agent-head {
    /* Apply the full shorthand (never calc()) so multi-value and elliptical / --pane-curve tokens stay valid. */
    border-radius: var(--agent-pane-radius);
    border-bottom-left-radius: 0;
    border-bottom-right-radius: 0;
    corner-shape: var(--cut, round);
  }
  /* !important on box-shadow overrides prototype-styles.ts's global .terminal-os *::after box-shadow: none !important reset. */
  ${shell} .room-workspace .agent-pane::after {
    content: "";
    position: absolute;
    inset: 0;
    box-sizing: border-box;
    pointer-events: none;
    z-index: calc(var(--z-raised) + 4);
    border: var(--rule);
    border-radius: var(--agent-pane-radius);
    corner-shape: var(--cut, round);
    box-shadow: 0 0 0 calc(var(--px) * 36) var(--body-glass) !important;
  }
  ${shell} .room-workspace .agent-pane.pane-active::after {
    border: var(--line-2) solid var(--pane-focus-border);
  }
  ${shell} .room-workspace :is(.strip-single, .strip-full, .assistants-thread-host) .agent-pane.pane-active::after,
  ${shell} .window-frame:not(.focused) .room-workspace .agent-pane.pane-active::after {
    border: var(--rule);
  }
  ${shell} .room-workspace .strip-over .agent-pane::after,
  ${shell} .window-frame:not(.focused) .room-workspace .strip-over .agent-pane.pane-active::after,
  ${shell} .room-workspace :is(.strip-single, .strip-full, .assistants-thread-host).strip-over .agent-pane.pane-active::after {
    border-color: transparent;
  }
  ${shell} .phone-floating :is(.assistants-thread-host, .agent-pane, .agent-pane.pane-active, .agent-terminal.ap, .ap-body) {
    --ap-surface: var(--panel);
    background: transparent;
  }
  ${shell} .phone-floating > header:not([data-floating-tab]) {
    border-bottom: var(--rule);
    border-bottom-color: var(--edge);
  }
}
`
