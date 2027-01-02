// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { phoneMaterial } from "./phone-material.js"
import { phoneQuickStyles } from "./phone-quick-styles.js"
import { phoneServiceStyles } from "./phone-service-styles.js"
import { phoneTypeStyles } from "./phone-type-styles.js"
export const phoneShellStyles = phoneServiceStyles + phoneTypeStyles + phoneQuickStyles + phoneMaterial + `
@media (max-width: 700px) {
  html, body, .terminal-os, .terminal-os .shell { touch-action: pan-x pan-y; overscroll-behavior: none; }
  .terminal-os :where(button, a, input, textarea, select, [role="button"], [role="tab"], [role="menuitem"]) { touch-action: pan-x pan-y; }
  .terminal-os .screenshot-kernel-browser-surface { touch-action: none; }
  /* Suppress Chromium's grey tap-highlight overlay so GestureShowPress does not force a full paint/layerize before click. */
  .terminal-os { -webkit-tap-highlight-color: transparent; }
  /* The kiosk supplies the cutout height in CSS pixels. Keep the two groups clear of the center and rounded corners. */
  .terminal-os .phone-status-bar { flex: none; display: flex; justify-content: space-between; align-items: center; padding-inline: calc(24 * var(--px)) calc(14 * var(--px)); background: var(--chrome); color: var(--ink); font-weight: 600; font-variant-numeric: tabular-nums; position: relative; z-index: var(--z-raised); }
  /* OnePlus 6: each wing is 357/1080 of the panel. Reserve 8px by the cutout and 14px by the corner.
     Pack from the right in priority order. Data arrows, then mute, wrap out of view first. */
  .terminal-os .phone-status-bar > div { width: calc(33vw - var(--size-22)); height: var(--size-20); overflow: hidden; display: flex; flex-flow: row-reverse wrap; align-content: start; align-items: center; gap: var(--size-8) var(--size-4); }
  .terminal-os .phone-status-bar > div > * { flex: none; }
  .terminal-os .phone-status-bar span { display: flex; align-items: center; gap: calc(2 * var(--px)); line-height: calc(20 * var(--px)); }
  .terminal-os .phone-status-bar .phone-status-left { gap: var(--density-gap); max-width: calc(33vw - var(--density-gap) * 2); overflow: hidden; }
  .terminal-os .phone-status-bar .phone-sim-badge { font-weight: 500; color: var(--muted); white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
  .terminal-os .phone-status-bar .calendar-clock { appearance: none; background: none; border: 0; padding: 0; font: inherit; color: inherit; cursor: var(--cursor-pointer); min-width: calc(44 * var(--px)); height: var(--phone-status-height); }
  .terminal-os .phone-status-bar .status-time { gap: calc(4 * var(--px)); white-space: nowrap; flex: none; }
  /* A SIM action shares the left side of the cutout. Keep both lines visible. */
  .terminal-os .phone-status-bar .phone-status-left[data-has-sim-badge="true"] { gap: calc(2 * var(--px)); }
  .terminal-os .phone-status-left[data-has-sim-badge="true"] .status-time { flex-direction: column; gap: 0; line-height: 1.05; }
  .terminal-os .phone-status-bar .phone-sim-action { appearance: none; background: none; border: 0; padding: 0; font: inherit; color: var(--accent); cursor: var(--cursor-pointer); }
  .terminal-os .phone-sim-notice {
    flex: none; min-height: var(--touch-target); background: var(--lens); color: var(--ink);
    text-align: start; align-content: center; padding-inline: var(--density-pad-inline); border: 0; border-bottom: var(--rule);
  }
  .terminal-os .phone-status-bar path { fill: none; stroke: currentColor; stroke-width: 1.7; stroke-linecap: round; stroke-linejoin: round; }
  .terminal-os .phone-vault-request { display: flex; flex: none; align-items: center; justify-content: space-between; gap: var(--density-gap); padding: var(--density-pad-block) var(--density-pad-inline); background: var(--chrome); color: var(--ink); }
  .terminal-os .phone-vault-request button.button-inverted { min-height: var(--touch-target); flex: none; }
  /* Make the area below the bar the containing block for fixed panels, menus and their sticky controls. */
  .terminal-os[data-phone-status-bar="true"] > .shell,
  .terminal-os > .phone-status-bar + .shell { contain: layout; flex: 1; min-height: 0; height: auto; }
  .terminal-os[data-phone-status-bar="true"] { display: flex; flex-direction: column; }
  /* Native dialogs and popovers escape the shell into the browser's top layer. Keep the visual viewport offset. */
  .terminal-os[data-phone-status-bar="true"] :is(dialog[open]:modal, dialog.phone-quick[data-leaving]) {
    margin-top: var(--phone-status-height); max-height: var(--phone-content-height, calc(100dvh - var(--phone-status-height)));
  }
  .terminal-os[data-phone-status-bar="true"] dialog:is(:modal, [data-leaving])::backdrop { top: var(--phone-status-height); }
  .terminal-os[data-phone-status-bar="true"] .center-view:popover-open { margin-top: var(--phone-status-height); }
  .terminal-os[data-phone-status-bar="true"] > :is(.phone-model-sheet-scrim, .device-lock-screen, .device-lock-wait) { top: var(--phone-status-height); }
  .terminal-os[data-phone-status-bar="true"] > .device-lock-screen::before { top: var(--phone-status-height); }
  .terminal-os[data-phone-status-bar="true"] > .device-lock-screen { height: auto; }
  /* A stopped modem is said on the locked phone too, between the bar and the lock screen. */
  .terminal-os[data-phone-status-bar="true"] > [data-modem-stopped] ~ .device-lock-screen,
  .terminal-os[data-phone-status-bar="true"] > [data-modem-stopped] ~ .device-lock-screen::before { top: calc(var(--phone-status-height) + var(--touch-target)); }
  .terminal-os .shell.variant-a { --phone-dock-height: 4rem; --dock-column: 0px; --dock-room: 0px; --top-h: calc(var(--touch-target) + env(safe-area-inset-top)); --system-row-h: var(--top-h); }
  .terminal-os .shell.variant-a, .terminal-os .shell.variant-a[data-has-toast="true"] {
    grid-template: "system" 0px "desktop" minmax(0, 1fr) "prompt" auto / minmax(0, 1fr);
  }
  .terminal-os .shell.variant-a[data-local-restarted="true"] {
    grid-template: "system" 0px "notice" auto "desktop" minmax(0, 1fr) "prompt" auto / minmax(0, 1fr);
  }
  .terminal-os .shell[data-phone-window="true"][data-local-restarted="true"] > .local-restarted-notice { margin-top: calc(60 * var(--px) + env(safe-area-inset-top)); }
  .terminal-os .shell:not([data-phone-window="true"])[data-local-restarted="true"] > .local-restarted-notice { margin-top: var(--system-row-h); }
  .terminal-os .shell[data-local-restarted="true"] .window-body { padding-top: var(--density-gap); }
  .terminal-os .phone-controls > .reload-notice { position: absolute; top: 0; bottom: 0; left: var(--reload-notice-left, 0px); right: var(--reload-notice-right, 0px); z-index: var(--z-lifted); height: var(--touch-target); gap: var(--size-2); padding: 0 var(--size-4) 0 var(--size-8); justify-content: space-between; text-align: left; background: var(--panel); }
  .terminal-os[data-look] .shell .phone-controls > .reload-notice { background: var(--panel); }
  .terminal-os .phone-controls > .reload-notice .reload-notice-tail { flex: 0 0 auto; }
  .terminal-os .phone-controls > .reload-notice .reload-notice-actions { gap: var(--size-1); }
  .terminal-os .phone-controls > .reload-notice .window-tab-action { padding: 0 var(--size-4); }
  .terminal-os .phone-controls > .reload-notice .window-tab-action[aria-label="Dismiss notification"] { min-width: var(--size-20); width: var(--size-20); padding: 0; }
  .terminal-os .phone-controls[data-reload-notice="true"] > .phone-window-title { visibility: hidden; }
  .terminal-os .phone-controls[data-reload-notice="true"] .phone-status-group > :not(.phone-more-trigger) { visibility: hidden; }
  .terminal-os[data-look] .shell .phone-controls[data-reload-notice="true"] > .phone-status-group,
  .terminal-os .phone-controls[data-reload-notice="true"] > .phone-status-group { background: transparent !important; border-color: transparent !important; box-shadow: none !important; backdrop-filter: none !important; pointer-events: none; }
  .terminal-os[data-look] .shell .phone-controls[data-reload-notice="true"] > .phone-status-group > .phone-more-trigger,
  .terminal-os .phone-controls[data-reload-notice="true"] > .phone-status-group > .phone-more-trigger { pointer-events: auto; height: var(--touch-target); border: var(--rule); border-radius: calc(22 * var(--px)); background: var(--panel); box-shadow: var(--window-shadow) !important; }
  .terminal-os .phone-bar > .reload-notice { position: absolute; top: env(safe-area-inset-top); bottom: 0; left: var(--reload-notice-left, var(--density-pad-block)); right: var(--reload-notice-right, calc(var(--touch-target) + var(--density-gap))); z-index: var(--z-lifted); gap: var(--size-2); padding: 0 var(--size-4) 0 var(--size-8); justify-content: space-between; text-align: left; background: var(--chrome); }
  .terminal-os .phone-bar[data-reload-notice="true"] > :not(.reload-notice):not([data-phone-local="desk-more"]) { visibility: hidden; }
  .terminal-os .phone-bar > .phone-top-notice { position: absolute; top: env(safe-area-inset-top); bottom: 0; left: max(var(--density-radius), env(safe-area-inset-left)); right: calc(max(var(--density-radius), env(safe-area-inset-right)) + var(--touch-target) * 2 + var(--density-pad-block)); z-index: var(--z-lifted); display: flex; align-items: center; min-width: 0; padding: 0 var(--density-pad-block) 0 var(--density-pad-inline); border: 0; border-radius: 0; background: transparent; color: var(--ink); text-align: left; cursor: var(--cursor-pointer); appearance: none; box-sizing: border-box; pointer-events: auto; }
  .terminal-os .phone-bar > .phone-top-notice :is(.ui-agent-pill span, .device-talk-notice) { font-weight: 400; }
  .terminal-os .phone-bar[data-has-right-ext="true"] > .phone-top-notice { right: calc(max(var(--density-radius), env(safe-area-inset-right)) + var(--touch-target) * 3 + var(--density-pad-block)); }
  .terminal-os .phone-bar[data-phone-top-notice] > :not(.phone-top-notice):not(.reload-notice):not([data-phone-local="desk-more"]):not([data-action="window-switcher"]):not(.top-bar-account-button) { visibility: hidden; }
  .terminal-os .phone-bar[data-reload-notice="true"] > .phone-top-notice { visibility: hidden; }
  .terminal-os .phone-controls > .phone-top-notice { position: absolute; top: 0; bottom: 0; left: 0; right: calc(var(--touch-target) + var(--density-pad-block)); z-index: var(--z-lifted); display: flex; align-items: center; justify-content: center; min-width: 0; height: var(--touch-target); padding: 0 var(--density-pad-inline); background: var(--panel); color: var(--ink); text-align: center; cursor: var(--cursor-pointer); appearance: none; box-sizing: border-box; pointer-events: auto; }
  .terminal-os .phone-controls > .phone-top-notice :is(.ui-agent-pill span, .device-talk-notice) { font-weight: 600; }
  .terminal-os[data-look] .shell .phone-controls > .phone-top-notice { background: var(--panel); }
  .terminal-os .phone-controls[data-has-menu-trigger="true"] > .phone-top-notice { left: calc(var(--touch-target) + var(--density-pad-block)); }
  .terminal-os .phone-controls[data-folded] > .phone-top-notice { left: calc(var(--touch-target) + var(--density-pad-block)); right: 0; }
  .terminal-os .phone-controls[data-folded][data-has-menu-trigger="true"] > .phone-top-notice { left: calc(var(--touch-target) * 2 + var(--density-pad-block) * 2); }
  .terminal-os .phone-controls[data-phone-top-notice] > .phone-window-title { visibility: hidden; }
  .terminal-os .phone-controls[data-phone-top-notice] .phone-status-group > :not(.phone-more-trigger) { visibility: hidden; }
  .terminal-os[data-look] .shell .phone-controls[data-phone-top-notice] > .phone-status-group,
  .terminal-os .phone-controls[data-phone-top-notice] > .phone-status-group { background: transparent !important; border-color: transparent !important; box-shadow: none !important; backdrop-filter: none !important; pointer-events: none; }
  .terminal-os[data-look] .shell .phone-controls[data-phone-top-notice] > .phone-status-group > .phone-more-trigger,
  .terminal-os .phone-controls[data-phone-top-notice] > .phone-status-group > .phone-more-trigger { position: absolute; top: 0; right: 0; width: var(--touch-target); height: var(--touch-target); pointer-events: auto; border: var(--rule); border-radius: calc(22 * var(--px)); background: var(--panel); box-shadow: var(--window-shadow) !important; }
  .terminal-os .phone-controls[data-reload-notice="true"] > .phone-top-notice { visibility: hidden; }
  .terminal-os .shell.variant-a[data-phone-window="true"] { background: var(--panel); }
  .terminal-os .shell > .toast { align-items: center; padding-block: var(--density-pad-block); }
  .terminal-os .shell > .toast .window-tab-action { min-width: var(--touch-target); height: var(--touch-target); }
  .terminal-os .phone-controls { position: absolute; z-index: var(--z-chrome); inset: max(var(--size-8), env(safe-area-inset-top)) max(var(--size-8), env(safe-area-inset-right)) auto max(var(--size-8), env(safe-area-inset-left)); display: flex; align-items: center; gap: var(--density-pad-block); pointer-events: none; }
  .terminal-os .phone-controls > :not(.phone-switch-edge) { pointer-events: auto; height: var(--touch-target); border: var(--rule); border-radius: calc(22 * var(--px)); background: color-mix(in srgb, var(--panel) 96%, transparent); backdrop-filter: none; box-shadow: var(--window-shadow) !important; }
  .terminal-os .phone-menu-trigger { flex: 0 0 var(--touch-target); }
  .terminal-os .phone-window-title { flex: 0 1 auto; justify-self: center; display: inline-flex; align-items: center; justify-content: center; width: auto; min-width: calc(var(--density-gap) * 5 + var(--density-pad-block)); max-width: 100%; padding: 0 var(--density-gap); text-align: center; color: var(--ink); }
  /* The title takes the room that is left: a new title is cut with dots and never pushes a button. */
  .terminal-os .phone-controls:not([data-folded]) .phone-window-title { flex: 1 1 0; min-width: clamp(calc(var(--touch-target) + var(--density-gap)), var(--phone-title-need, calc(var(--touch-target) * 2)), clamp(calc(var(--touch-target) + var(--density-gap)), calc(45vw - var(--touch-target) * 2), calc(var(--touch-target) * 2))); }
  /* Dynamic titles (Rooms, workflows) keep a steady width matching main's room so retitling moves no button; fixed program names ask for their measured need up to the same room. */
  .terminal-os .phone-controls:not([data-folded], [data-tight]) .phone-window-title { min-width: max(calc(var(--touch-target) + var(--density-gap)), calc(100% - var(--touch-target) * 2 - var(--density-pad-block) * 2 - var(--px) * 104)); }
  .terminal-os .phone-controls[data-has-menu-trigger="true"]:not([data-folded], [data-tight]) .phone-window-title { min-width: max(calc(var(--touch-target) + var(--density-gap)), calc(100% - var(--touch-target) * 3 - var(--density-pad-block) * 3 - var(--px) * 104)); }
  .terminal-os .phone-controls[data-fixed-title="true"]:not([data-folded], [data-tight]) .phone-window-title { min-width: clamp(calc(var(--touch-target) + var(--density-gap)), var(--phone-title-need, calc(var(--touch-target) * 2)), max(calc(var(--touch-target) + var(--density-gap)), calc(100% - var(--touch-target) * 2 - var(--density-pad-block) * 2 - var(--px) * 104))); }
  .terminal-os .phone-controls[data-fixed-title="true"][data-has-menu-trigger="true"]:not([data-folded], [data-tight]) .phone-window-title { min-width: clamp(calc(var(--touch-target) + var(--density-gap)), var(--phone-title-need, calc(var(--touch-target) * 2)), max(calc(var(--touch-target) + var(--density-gap)), calc(100% - var(--touch-target) * 3 - var(--density-pad-block) * 3 - var(--px) * 104))); }
  .terminal-os .phone-window-title > * { min-width: 0; white-space: nowrap; overflow: hidden; text-overflow: ellipsis; line-height: 1.33; }
  .terminal-os .phone-window-title strong { font-weight: 600; }
  .terminal-os .phone-status-group { flex: 0 1 auto; min-width: 0; display: flex; align-items: center; padding: 0 calc(var(--px) * 2); }
  .terminal-os .phone-status-group[data-shrink="true"] { flex: 0 1 auto; }
  .terminal-os .phone-status-group .bar-button { flex: 0 0 auto; display: grid; place-items: center; border-radius: 50%; }
  .terminal-os :is(.phone-bar, .phone-status-group) .machine-chip { margin: 0; width: auto; min-width: 0; min-height: var(--touch-target); flex: 0 1 auto; }
  .terminal-os .phone-status-group .machine-chip { gap: calc(var(--px) * 4); padding-inline: calc(var(--px) * 4) calc(var(--px) * 2); }
  .terminal-os .phone-status-group .machine-chip > .kernel-status-dot { margin-inline: 0; }
  .terminal-os .phone-status-group .machine-chip > .icon { width: calc(var(--px) * 12); height: calc(var(--px) * 12); }
  .terminal-os .phone-controls[data-has-menu-trigger="true"] .phone-window-title { padding: 0 calc(var(--density-pad-block) * 1.5); }
  .terminal-os :is(.phone-bar, .phone-status-group) .machine-chip[data-connectivity-state] .machine-chip-status { color: var(--muted); font-weight: 500; }
  .terminal-os :is(.phone-bar, .phone-status-group) .machine-chip[data-connectivity-state="offline"] { flex: 0 0 auto; }
  .terminal-os .phone-status-group[data-offline="true"] { flex: 0 0 auto; }
  .terminal-os .phone-working-count { display: grid; place-items: center; min-width: calc(var(--density-gap) * 3); height: calc(var(--density-gap) * 3); border: calc(var(--density-pad-block) / 2) solid var(--status-idle); border-radius: 50%; font-weight: 600; font-variant-numeric: tabular-nums; }
  .terminal-os .phone-working-count[data-unreachable="true"] { border-color: var(--muted); color: var(--muted); }
  .terminal-os .phone-controls .bar-button { width: var(--touch-target); height: var(--touch-target); }
  .terminal-os .phone-controls .phone-status-group > .bar-button { width: calc(36 * var(--px)); }
  /* The narrowest phones: on the Desk the machine gives up its empty edges, so its name stays. */
  @media (max-width: 340px) {
    .terminal-os .phone-controls:not([data-folded], [data-tight]) .phone-window-title { min-width: max(calc(var(--touch-target) + var(--density-gap)), calc(100% - var(--touch-target) * 2 - var(--density-pad-block) * 2 - var(--px) * 83)); }
    .terminal-os .phone-controls[data-has-menu-trigger="true"]:not([data-folded], [data-tight]) .phone-window-title { min-width: max(calc(var(--touch-target) + var(--density-gap)), calc(100% - var(--touch-target) * 3 - var(--density-pad-block) * 3 - var(--px) * 83)); }
    .terminal-os .phone-controls[data-fixed-title="true"]:not([data-folded], [data-tight]) .phone-window-title { min-width: clamp(calc(var(--touch-target) + var(--density-gap)), var(--phone-title-need, calc(var(--touch-target) * 2)), max(calc(var(--touch-target) + var(--density-gap)), calc(100% - var(--touch-target) * 2 - var(--density-pad-block) * 2 - var(--px) * 83))); }
    .terminal-os .phone-controls[data-fixed-title="true"][data-has-menu-trigger="true"]:not([data-folded], [data-tight]) .phone-window-title { min-width: clamp(calc(var(--touch-target) + var(--density-gap)), var(--phone-title-need, calc(var(--touch-target) * 2)), max(calc(var(--touch-target) + var(--density-gap)), calc(100% - var(--touch-target) * 3 - var(--density-pad-block) * 3 - var(--px) * 83))); }
    .terminal-os .phone-bar .machine-chip { gap: calc(var(--px) * 4); padding-inline: calc(var(--px) * 4) calc(var(--px) * 2); }
    .terminal-os .phone-bar .machine-chip > .kernel-status-dot { margin-inline: 0; }
    .terminal-os .phone-bar .machine-chip > .icon { width: calc(var(--px) * 12); height: calc(var(--px) * 12); }
  }
  .terminal-os .phone-more-trigger svg { transform: rotate(90deg); }
  .terminal-os .phone-controls .phone-switch-edge { position: fixed; top: calc(3.5rem + env(safe-area-inset-top)); right: 0; width: 1rem; height: 5rem; background: transparent; border: 0; border-radius: 0; box-shadow: none !important; backdrop-filter: none; pointer-events: auto; touch-action: none; }
  .terminal-os .desktop-home, .terminal-os .dock { contain: layout style; }
  .terminal-os .shell[data-phone-window="true"] > .desktop > .desktop-home[inert]:not([data-home-dragging="true"]) { content-visibility: hidden; }
  .terminal-os .shell[data-phone-window="true"] > .desktop > .desktop-home[inert][data-home-dragging="true"] { visibility: visible; opacity: 1; }
  .terminal-os .shell > .desktop > .window-layer > .window-frame[data-home-dragging="true"] { will-change: transform, opacity; }
  .terminal-os .phone-controls[data-home-dragging="true"] { will-change: opacity; }
  .terminal-os .desktop-icon-grid { justify-content: center; grid-auto-rows: 1fr; }
  .terminal-os .desktop-icon-grid .desktop-tile { height: auto; padding-block: 0; padding-inline: 0; grid-template-rows: calc(80 * var(--px)) auto; }
  .terminal-os .desktop-home .desktop-tile-caption { padding-inline: 0; }
  /* Keep every phone desk icon caption on one consistent pill line within its grid cell. */
  .terminal-os .shell .desktop-home .desktop-tile-caption > strong { display: block; box-sizing: border-box; max-width: 100%; margin-inline: 0; padding-inline: var(--density-pad-block); line-height: 1.15; white-space: nowrap; text-overflow: ellipsis; }
  .terminal-os .desktop-home .desktop-tile-star:focus { top: -50px; width: var(--touch-target); height: var(--touch-target); border-radius: 50%; background: var(--panel); color: var(--ink); }
  .terminal-os .desktop-home .desktop-tile-star:not(:focus) { opacity: 0; pointer-events: none; }
  .terminal-os .desktop-home .desktop-favorite-tile .desktop-tile-caption { padding-inline: calc(var(--px) * 2); }
  .terminal-os .desktop-home .desktop-favorite-tile .desktop-tile-caption > strong { width: auto; }
  .terminal-os :is(.apps-launcher-grid, .project-room-grid) .desktop-tile-caption { align-items: start; min-height: 0; padding-inline: 0; }
  .terminal-os .shell :is(.apps-launcher-grid, .project-room-grid) .desktop-tile-caption > strong { box-sizing: border-box; max-width: 100%; margin-inline: 0; padding-inline: var(--density-pad-block); }
  .terminal-os .apps-launcher-sheet .apps-launcher-grid { grid-template-columns: repeat(3, minmax(0, 1fr)); }
  .terminal-os .shell .desktop-home {
    top: var(--system-row-h);
    bottom: var(--phone-prompt-reserve, 4rem);
    padding-bottom: var(--density-gap);
    scroll-padding-bottom: var(--density-gap);
  }
  .terminal-os .shell[data-local-restarted="true"] > .desktop > .desktop-home { top: 0; }
  .terminal-os .shell .window-frame :is(.room-shell[data-room-window],[data-window-id] .agent-terminal,.project-view,.settings-view,.skills-page,.files-list,.files-icons,.files-column,.vault-credentials-page,.vault-table-scroll,.room-section-items,.extensions-window,.workspace-extensions) {
    padding-bottom: var(--phone-prompt-reserve, 4rem); scroll-padding-bottom: var(--phone-prompt-reserve, 4rem);
  }
  /* Row 3093: .room-shell already reserves --phone-prompt-reserve below .room-window-footer; zero it inside the Room so Browser, App, Workflow, Files and Terminal panes end right at the Room footer with no empty strip. */
  .terminal-os .shell .window-frame .room-shell[data-room-window] > :not(.room-window-footer) {
    --phone-prompt-reserve: 0px;
  }
  .terminal-os .shell .window-body > .extensions-window { flex: 1; min-height: 0; overflow: auto; box-sizing: border-box; }
  .terminal-os .shell .window-body { box-sizing: border-box; padding-top: calc(calc(60 * var(--px)) + env(safe-area-inset-top)); scroll-padding-block: calc(calc(60 * var(--px)) + env(safe-area-inset-top)) var(--phone-prompt-reserve, calc(64 * var(--px))); }
  .terminal-os .shell .window-body::after { content: ""; position: absolute; inset: auto 0 0; height: calc(var(--density-gap) * 5); background: linear-gradient(transparent, var(--panel) 85%); pointer-events: none; }
  .terminal-os :is(.phone-controls, .phone-bar) [data-action="window-switcher"],
  .terminal-os :is(.phone-controls, .phone-bar) [data-machine-chip],
  .terminal-os .phone-controls :is([data-window-start], [data-phone-window-menu], .phone-more-trigger),
  .terminal-os .phone-bar :is([data-action="desk-overview"], .bar-button[aria-label="More"]) { touch-action: none; }
  /* Opaque fixed .phone-switcher-layer covers the viewport; only hide floating chrome so .desktop never invalidates on open/close. */
  .terminal-os .shell > :is(.prompt-bar, .dock)[data-phone-switcher="true"] { opacity: 0; }
  .terminal-os :is(.phone-controls,.phone-bar)[inert] { opacity: 0; }
  /* The input bar keeps a layer of its own: joined to the desktop's layer it changes that layer's size, and the whole desktop is drawn again on each opening and closing. */
  .terminal-os .shell > .prompt-bar { will-change: opacity; }
  .terminal-os .phone-switcher-layer { inset: 0; padding: 0; background: color-mix(in srgb, var(--desktop) 95%, var(--ink) 5%); backdrop-filter: none; animation: none; contain: strict; will-change: opacity; }
  /* While a finger rests on the switcher trigger (touchstart -> touchend), pre-rasterize the switcher in place at opacity 0.001 so Chromium does not occlusion-cull its tiles before lift (Row 1394). */
  .terminal-os .phone-switcher-layer[data-phone-prewarm="true"] { opacity: 0.001; pointer-events: none; transition: none; }
  .terminal-os .phone-switcher-layer[data-phone-prewarm="true"] .phone-cards { transform: scale(1.08); transition: none; }
  .terminal-os .phone-switcher { width: 100%; height: 100%; min-width: 0; overflow: clip; }
  .terminal-os .phone-switcher-surface { position: relative; display: flex; flex-direction: column; justify-content: center; align-items: center; width: 100%; height: 100%; padding-bottom: calc(var(--density-gap) * 2 + env(safe-area-inset-bottom)); box-sizing: border-box; }
  .terminal-os .phone-cards { position: relative; display: flex; gap: 4vw; width: 100%; box-sizing: border-box; overflow: auto hidden; padding: 5vh 14vw; scroll-snap-type: x mandatory; scrollbar-width: none; touch-action: pan-x; }
  .terminal-os .phone-cards:empty { display: none; }
  .terminal-os .phone-switcher-empty { margin: calc(var(--density-gap) * 2) 0; color: var(--muted); text-align: center; }
  .terminal-os .phone-cards[data-dragging] { scroll-snap-type: none; }
  .terminal-os .phone-card { position: relative; display: flex; flex-direction: column; gap: var(--density-gap); flex: 0 0 72vw; height: 68dvh; scroll-snap-align: center; contain: layout style; will-change: transform, translate, opacity; transition: translate var(--move-duration) ease-out, opacity var(--move-duration) ease-out; }
  .terminal-os .phone-card[data-swiping-up="true"] { transition: none; }
  .terminal-os .phone-card-head { display: flex; align-items: center; gap: var(--density-gap); min-width: 0; padding-inline: var(--density-pad-block); text-align: left; }
  .terminal-os .phone-card-icon { display: grid; place-items: center; flex: none; width: var(--density-row); height: var(--density-row); border: var(--rule); border-radius: var(--density-radius); background: var(--panel); color: var(--ink); }
  .terminal-os .phone-card-icon .icon { width: var(--nav-compact-icon-size); height: var(--nav-compact-icon-size); }
  .terminal-os .phone-card-title { display: flex; align-items: baseline; gap: var(--density-gap); min-width: 0; color: var(--ink); }
  .terminal-os .phone-card-title strong { font-weight: 600; white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
  .terminal-os .phone-card-title small { color: var(--muted); white-space: nowrap; }
  .terminal-os .phone-card-screen { position: relative; flex: 1; min-height: 0; border: var(--rule); border-radius: calc(var(--density-gap) * 2 + var(--density-pad-block)); overflow: hidden; contain: layout style paint; background: var(--paper); }
  .terminal-os .phone-card-preview { position: absolute; inset: 0; display: grid; place-items: center; overflow: hidden; contain: strict; background: var(--desktop); text-align: start; }
  .terminal-os .phone-card-preview[data-has-preview="true"] > .icon { display: none; }
  .terminal-os .phone-card-preview > div { position: absolute; inset: 0 auto auto 0; width: 100vw; height: 90dvh; transform-origin: top left; transform: scale(.72); pointer-events: none; }
  .terminal-os .phone-card-open { position: absolute; inset: 0; display: grid; place-items: center; width: 100%; padding: 0; border: 0; background: transparent; color: var(--muted); }
  .terminal-os .phone-switch-desk, .terminal-os .phone-switcher-start { display: inline-flex; gap: var(--density-gap); align-items: center; min-height: var(--touch-target); border: var(--rule); border-radius: calc(22 * var(--px)); padding: 0 calc(var(--density-gap) * 2); background: var(--panel); color: var(--ink); font-weight: 500; }
  .terminal-os .phone-switcher-totals { gap: var(--density-gap); font-variant-numeric: tabular-nums; }
  .terminal-os .phone-switcher-totals .zero strong { color: var(--muted); }
  .terminal-os .room-card-state.working, .terminal-os .agent-dot.working { animation: room-card-spin calc(var(--ms) * 960) linear infinite; will-change: transform; }
  .terminal-os .room-agent-summary-item.zero .room-card-state.working, .terminal-os .phone-switcher-totals .zero .room-card-state.working { border-color: color-mix(in srgb, var(--muted) 48%, transparent); animation: none; will-change: auto; }
  /* Endless indicators move at the screen's own rate: transform and opacity only, so they run beside the page and never wait for it. */
  .terminal-os .freeform-blob-title[data-running="true"] { display: inline-block; }
  .terminal-os .shell .files-transfer-spinner,
  .terminal-os .shell .store-progress-ring[data-indeterminate="true"],
  .terminal-os .workspace-panel-button-spinner,
  .terminal-os .extension-row[aria-busy="true"] .extension-row-main .extension-row-name::after,
  .terminal-os .kernel-browser-tab-loading-bar,
  .terminal-os .kernel-browser-tab-loading-spinner,
  .terminal-os .shell .workspace-app-view .app-view-progress.is-indeterminate .app-view-progress-bar { will-change: transform; }
  .terminal-os .phone-switch-desk .icon { width: var(--nav-compact-icon-size); height: var(--nav-compact-icon-size); color: var(--muted); transform: rotate(180deg); }
  .terminal-os .phone-switch-desk { position: absolute; top: max(var(--size-8), env(safe-area-inset-top)); left: max(var(--size-8), env(safe-area-inset-left)); }
  .terminal-os .phone-agents-backdrop { position: fixed; inset: 0; z-index: var(--z-modal); background: var(--sheet-shade); backdrop-filter: none; contain: strict; will-change: opacity; }
  .terminal-os .shell.variant-a .agents-panel[data-phone-start-panel] { position: fixed; inset: calc(var(--system-row-h) + env(safe-area-inset-top)) calc(var(--px) * -1) 0; width: auto; height: auto; z-index: var(--z-sheet); border: var(--rule); border-bottom-color: transparent !important; border-radius: calc(var(--density-gap) * 2) calc(var(--density-gap) * 2) 0 0; background: var(--panel); box-shadow: none !important; padding: calc(var(--density-gap) * 2) env(safe-area-inset-right) env(safe-area-inset-bottom) env(safe-area-inset-left); contain: layout style paint; will-change: transform; --panel-compact: 100%; --agent-col: calc(100% - var(--touch-target)); }
  .terminal-os .shell.variant-a .agents-panel[data-phone-start-panel]:is([inert], [data-under-sheet]) { z-index: var(--z-modal); }
  .terminal-os .shell.variant-a .agents-panel[data-phone-start-panel]::before { content: ""; position: absolute; top: var(--density-gap); left: 50%; transform: translateX(-50%); width: calc(var(--density-row) + var(--density-gap)); height: var(--density-pad-block); border-radius: var(--density-pad-block); background: color-mix(in srgb, var(--muted) 42%, transparent); }
  .terminal-os .agents-panel[data-phone-start-panel] .agents-filters-compact { width: 100%; }
  /* Row 1577: keep each agent row's options trigger visible and tappable on touch phones where there is no hover. */
  .terminal-os .agents-panel[data-phone-start-panel] .agents-row ~ .room-agent-menu-trigger { left: auto; right: var(--density-pad-block); top: 50%; transform: translateY(-50%); width: var(--touch-target); height: var(--touch-target); opacity: 1; pointer-events: auto; }
  .terminal-os .agents-panel[data-phone-start-panel] .room-agent-item.has-agent-menu > .assistant-menu-row { padding-inline-end: calc(var(--touch-target) + var(--density-pad-block)); }
  .terminal-os .agents-panel[data-phone-start-panel] .assistant-menu-row ~ .room-agent-menu-trigger { left: auto; right: var(--density-pad-block); top: 50%; transform: translateY(-50%); width: var(--touch-target); height: var(--touch-target); opacity: 1; pointer-events: auto; }
  .terminal-os .agents-panel[data-phone-start-panel] .room-agent-item:is(:hover, :focus-within, .menu-open) .room-agent-state { visibility: visible; }
  .terminal-os .agents-panel[data-phone-start-panel] .room-agent-state .agent-dot.idle,
  .terminal-os .phone-assistant-menu .room-agent-state .agent-dot.idle { display: inline-block; background: var(--status-idle); }
  .terminal-os .agents-panel[data-phone-start-panel] [data-start-back] { touch-action: none; }
  .terminal-os .agents-panel[data-phone-start-panel] [data-start-back] { min-width: var(--touch-target); min-height: var(--touch-target); }
  .terminal-os .agents-panel[data-phone-start-panel] [data-start-back] .icon { transform: rotate(180deg); }
  .terminal-os .agents-panel[data-phone-start-panel] .agents-search { height: auto; min-height: var(--touch-target); }
  .terminal-os .agents-panel[data-phone-start-panel] .agents-search input { min-height: var(--touch-target); height: 100%; }
  .terminal-os .agents-panel[data-phone-start-panel] :is(.agents-filter, .agents-new-room, .assistants-machine-chip) { height: auto; min-height: var(--touch-target); }
  .terminal-os .apps-launcher-sheet[data-phone-sheet] > .command-search { height: auto; min-height: var(--touch-target); }
  .terminal-os .apps-launcher-sheet[data-phone-sheet] > .command-search input { min-height: var(--touch-target); height: 100%; }
  .terminal-os .agents-panel[data-phone-start-panel] .agents-section-action { width: var(--touch-target); height: var(--touch-target); min-width: var(--touch-target); min-height: var(--touch-target); }
  .terminal-os .agents-panel[data-phone-start-panel] .agents-section-header { height: auto; min-height: var(--touch-target); }
  .terminal-os .agents-panel[data-phone-start-panel] .agents-section-toggle { min-height: var(--touch-target); padding-inline-end: var(--density-gap); }
  .terminal-os .agents-panel[data-phone-start-panel] .agents-item { content-visibility: auto; contain-intrinsic-size: auto calc(var(--px) * 60); }
  .terminal-os .shell > .provider-menu { z-index: var(--z-menu); }
  .terminal-os .phone-room-menu-list { min-height: 0; overflow: auto; overscroll-behavior: contain; }
  .terminal-os .phone-room-menu .nav-row { width: 100%; min-height: var(--touch-target); height: auto; white-space: normal; overflow-wrap: anywhere; }
  .terminal-os .phone-bar { position: absolute; inset: 0 0 auto; height: var(--system-row-h); z-index: var(--z-chrome); display: flex; align-items: center; padding: env(safe-area-inset-top) max(var(--density-radius), env(safe-area-inset-right)) 0 max(var(--density-radius), env(safe-area-inset-left)); background: var(--chrome); border-bottom: var(--rule); }
  .terminal-os .phone-bar .bar-button { display: flex; align-items: center; justify-content: center; gap: var(--density-radius); min-width: var(--touch-target); height: var(--touch-target); flex: none; }
  .terminal-os .phone-bar .bar-button .icon, .terminal-os .phone-controls .bar-button .icon { width: calc(var(--touch-target) / 2); height: calc(var(--touch-target) / 2); }
  .terminal-os .phone-bar .bar-button[data-action="desk-overview"] { flex: 1 1 0; min-width: min-content; justify-content: start; width: auto; }
  .terminal-os .phone-bar .bar-button.top-bar-account-button { flex: none; min-width: var(--touch-target); width: var(--touch-target); justify-content: center; padding: 0; }
  .terminal-os .phone-bar .top-bar-account-avatar { width: calc(28 * var(--px)); height: calc(28 * var(--px)); }
  .terminal-os .phone-bar .bar-button > span { overflow: hidden; white-space: nowrap; text-overflow: ellipsis; }
  /* Touch Chrome can keep hover on a button or nav row after returning from a window or tapping across views. */
  @media (hover: none) {
    .terminal-os .phone-bar .bar-button:hover,
    .terminal-os .nav-row:not(.active):not(.details-expanded):hover { background: transparent; }
  }
  .terminal-os .phone-bar-menu { position: fixed; z-index: var(--z-menu); overflow: auto; max-width: calc(100vw - 1rem); min-width: min(15.625rem, 85vw); }
  .terminal-os .phone-bar-menu button { min-height: var(--touch-target); width: 100%; }
  .terminal-os .phone-bar-menu :is(.machine-chip, [data-window-start]) { display: flex; align-items: center; gap: var(--density-gap); margin: 0; max-width: none; }
  .terminal-os .phone-bar .provider-usage-menu { position: fixed; top: var(--system-row-h); right: var(--density-radius); left: auto; max-width: calc(100vw - var(--overlay-scrollbar-gutter)); }
  .terminal-os .shell > .dock { inset: auto 0 0; flex-direction: row; align-items: center; gap: 0.25rem; width: auto; height: calc(var(--phone-dock-height) + env(safe-area-inset-bottom)); padding: 0 max(0.25rem, env(safe-area-inset-right)) env(safe-area-inset-bottom) max(0.25rem, env(safe-area-inset-left)); background: var(--chrome); border-top: var(--rule); transform: none; transition: transform var(--move-duration) cubic-bezier(.22, 1, .36, 1); }
  .terminal-os .shell[data-phone-window="true"] > .dock { transform: translate3d(0, 100%, 0); opacity: 0; pointer-events: none; }
  /* The lock covers the page: nothing under it is styled, laid out, painted or animated, or can take focus. inert would restyle every element at each lock and unlock. */
  .terminal-os .shell[data-shell-locked="true"] { content-visibility: hidden; }
  .terminal-os .shell[data-phone-window="true"] > .dock:not([data-home-dragging="true"]) { content-visibility: hidden; }
  .terminal-os .dock-edge, .terminal-os .shell .window-resize-handle, .terminal-os .shell .inner-panel-width-splitter, .terminal-os .shell .desktop-tile-separator, .terminal-os .shell .window-header, .terminal-os .agents-panel :is([data-action="pin-panel"],[data-action="panel-width"]) { display: none; }
  /* Beat desktop textarea resize rules (.ui-textarea.ui-textarea, .room-setup-row textarea, and lazy program styles) regardless of stylesheet order. */
  .terminal-os textarea:is(textarea, .ui-textarea.ui-textarea) { resize: none; }
  /* Preserve minimized phone windows' cached layout tree via content-visibility:hidden so switching back skips full layout reconstruction. */
  .terminal-os .shell .window-frame[hidden]:not([data-has-app-view]) { display: flex; content-visibility: hidden; visibility: hidden; pointer-events: none; }
  /* While a finger rests on a Desk app tile (touchstart -> touchend), pre-rasterize its hidden window behind Desk at 0.001 opacity so frame 1 is GPU-warm on lift (Row 1394). */
  .terminal-os .shell .window-frame[hidden][data-phone-prewarm="true"]:not([data-has-app-view]) { content-visibility: visible; visibility: visible; opacity: 0.001; will-change: transform, opacity; }
  .terminal-os .shell .window-frame[data-has-app-view][hidden] { display: flex; visibility: hidden; pointer-events: none; }
  .terminal-os .dock .dock-list { flex-direction: row; }
  .terminal-os .dock .dock-list[data-dock-kept] { flex: 1; min-width: 0; gap: 0; overflow: auto hidden; overscroll-behavior-x: contain; }
  .terminal-os .dock .dock-list[data-dock-kept] > .dock-row { flex: 0 0 25%; display: flex; justify-content: center; }
  .terminal-os .dock .dock-tile { touch-action: pan-x; -webkit-touch-callout: none; }
  .terminal-os .dock .dock-divider { position: relative; flex: 0 0 0; width: 0; height: var(--density-row); margin: 0; background: transparent; }
  .terminal-os .dock .dock-divider::before { content: ""; position: absolute; inset: 0 auto 0 0; border-left: var(--rule); }
  .terminal-os .dock .dock-drop-gap { display: none; }
  .terminal-os .dock .dock-open-mark { left: 50%; top: auto; bottom: -0.1875rem; width: var(--text-fade-width); height: 0.1875rem; transform: translateX(-50%); }
  .terminal-os .dock .dock-bottom { gap: var(--density-pad-block); padding-left: var(--density-pad-block); border-left: var(--rule); }
  .terminal-os .dock-bottom .dock-row { margin: 0; }
  .terminal-os .dock .dock-start { display: flex; align-items: center; width: auto; min-height: var(--touch-target); padding: var(--density-pad-block) var(--density-gap); }
  .terminal-os .dock .dock-totals { grid-template-columns: repeat(2, auto); column-gap: var(--density-gap); }
  .terminal-os .desktop-home { padding: calc(var(--density-gap) * 2) var(--density-pad-inline); }
  .terminal-os :is(.desktop-home .desktop-icon-grid, .project-room-grid) { grid-template-columns: repeat(3, minmax(0, 1fr)); justify-items: center; gap: calc(6 * var(--px)) var(--density-gap); }
  .terminal-os .apps-launcher-grid { grid-template-columns: repeat(3, minmax(0, 1fr)); justify-items: center; gap: calc(var(--density-gap) * 2) var(--density-gap); padding: var(--density-gap) var(--density-pad-inline) calc(var(--density-gap) * 2); }
  .terminal-os :is(.desktop-home, .project-room-grid) .desktop-tile { width: 100%; padding-inline: 0; }
  /* A sixth row needs smaller squares so its labels clear the composer at rest. */
  .terminal-os .desktop-icon-grid[data-dense="true"] .desktop-tile { grid-template-rows: calc(60 * var(--px)) auto; }
  .terminal-os .desktop-icon-grid[data-dense="true"] .desktop-icon-bubble { width: calc(60 * var(--px)); height: calc(60 * var(--px)); }
  .terminal-os .shell .agents-panel { z-index: var(--z-modal); inset: var(--system-row-h) 0 calc(var(--phone-dock-height) + env(safe-area-inset-bottom)); width: auto; }
  .terminal-os .shell[data-phone-window="true"] > .agents-panel-host > .agents-panel { top: 0; bottom: env(safe-area-inset-bottom); }
  .terminal-os .shell.variant-a[data-phone-window="true"] > .agents-panel-host > .agents-panel[data-phone-start-panel] { top: env(safe-area-inset-top); }
  .terminal-os .shell .window-layer { --desktop-tile-gap: 0px; }
  .terminal-os .shell .window-frame { min-width: 0; min-height: 0; border: 0; border-radius: 0; }
  .terminal-os .session-flyout-panel[aria-label="Calendar"] :is(.bar-button, .nav-row) { height: auto; min-height: var(--touch-target); }
  .terminal-os .session-flyout-panel[aria-label="Calendar"] .bar-button { min-width: var(--touch-target); }
  .terminal-os .shell .agent-head.finding { height: auto; max-height: none; min-height: calc(var(--touch-target) + var(--density-pad-block) * 2); }
  .terminal-os .agent-head .command-search.pane-find { height: auto; min-height: var(--touch-target); }
  .terminal-os .pane-find input { min-height: var(--touch-target); }
  .terminal-os .ds-toast[data-undo-delete] .window-tab-action { min-height: var(--touch-target); min-width: var(--touch-target); }
  .terminal-os [data-sub-agents-stripe] :is(.work-copy, .work-icon-action) { height: auto; min-height: var(--touch-target); }
  .terminal-os [data-sub-agents-stripe] .work-icon-action { min-width: var(--touch-target); }
  .terminal-os .agent-work-item[data-work-choice="true"] { grid-template-columns: auto minmax(0, 1fr); row-gap: var(--size-4); }
  .terminal-os .agent-work-item[data-work-choice="true"] .work-actions { grid-column: 1 / -1; flex-wrap: wrap; justify-content: flex-end; }
  .terminal-os .agent-work-item[data-usage-limit-stripe] .work-actions button { height: auto; min-height: var(--touch-target); }
  .terminal-os .agent-usage-menu .agent-usage-alert-input { min-height: var(--touch-target); }
  .terminal-os .agent-usage-menu .agent-usage-alert-btn { min-height: var(--touch-target); min-width: var(--touch-target); }
}
@media (max-width: 700px) and (prefers-reduced-motion: no-preference) {
  @keyframes phone-window-enter {
    from { opacity: 0.01; transform: translate3d(0, calc(16 * var(--px)), 0) scale(0.95); }
    to { opacity: 1; transform: translate3d(0, 0, 0) scale(1); }
  }
  .terminal-os .shell[data-phone-window="true"]:not([data-phone-resized="true"]) > .desktop > .window-layer > .window-frame:not([hidden]) {
    animation: phone-window-enter var(--move-duration) cubic-bezier(.22, 1, .36, 1) backwards;
  }
  .terminal-os .phone-switcher-layer { transition: opacity var(--move-duration) cubic-bezier(.22, 1, .36, 1); }
  .terminal-os .phone-agents-backdrop { transition: opacity var(--move-duration) ease-out; }
  .terminal-os .phone-cards { will-change: transform; transition: transform var(--move-duration) cubic-bezier(.22, 1, .36, 1); }
  /* .phone-switcher-layer is opaque, so fading the 4 shell layers beneath it only burns per-frame invalidation work. */
  .terminal-os .shell.variant-a .agents-panel[data-phone-start-panel] { will-change: transform, opacity; animation: phone-sheet-comes var(--move-duration) cubic-bezier(.22, 1, .36, 1); transition: transform var(--move-duration) cubic-bezier(.22, 1, .36, 1); }
  @keyframes phone-start-leaves { to { transform: translate3d(0, 100dvh, 0); } }
  @keyframes phone-start-shade-leaves { to { opacity: 0; } }
  .terminal-os .shell .agents-panel-host > [data-leaving] { pointer-events: none; }
  .terminal-os .shell.variant-a .agents-panel[data-phone-start-panel][data-leaving] { transition: none; animation: phone-start-leaves var(--move-duration) cubic-bezier(0.3, 0.2, 0.6, 0.9) forwards; }
  .terminal-os .shell .phone-agents-backdrop[data-leaving] { transition: none; animation: phone-start-shade-leaves var(--move-duration) cubic-bezier(0.3, 0.2, 0.6, 0.9) forwards; }
  @keyframes phone-switcher-leaves { to { opacity: 0; } }
  .terminal-os .shell .shell-overlay.phone-switcher-layer[data-leaving] .phone-cards { transition: none; }
  .terminal-os .shell .shell-overlay.phone-switcher-layer[data-leaving] { pointer-events: none; transition: none; animation: phone-switcher-leaves var(--move-duration) ease-out forwards; }
  @starting-style {
    .terminal-os :is(.phone-switcher-layer, .phone-agents-backdrop) { opacity: 0; }
    .terminal-os .phone-cards { transform: scale(1.08); }
  }
}
@media (max-width: 700px) and (prefers-reduced-motion: reduce) {
  .terminal-os .shell[data-phone-window="true"] > .desktop > .window-layer > .window-frame:not([hidden]) { animation: none; }
  .terminal-os .shell > .dock, .terminal-os .phone-card, .terminal-os .phone-cards, .terminal-os .phone-switcher-layer, .terminal-os .phone-agents-backdrop, .terminal-os .shell.variant-a .agents-panel[data-phone-start-panel] { transition: none; }
  .terminal-os .phone-card[data-origin], .terminal-os .phone-switcher-layer { animation: none; }
  .terminal-os .room-card-state.working, .terminal-os .agent-dot.working { animation: none; will-change: auto; }
  /* Even a sub-millisecond transition paints the unpositioned menu for one frame. */
  .terminal-os :is(.phone-bar-menu, [data-phone-sheet]) { transition-property: none; }
}
`
