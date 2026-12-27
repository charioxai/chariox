// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
export const phoneQuickStyles = `
@media (max-width: 700px) {
  /* The Dock already represents the Desk. Windows hide it, leaving the edge below the prompt free. */
  .terminal-os .phone-home-edge { display: none; }
  .terminal-os[data-phone-status-bar="true"] > .shell[data-phone-window="true"] > .prompt-bar:not([data-phone-typing="true"]),
  .terminal-os > .phone-status-bar + .shell[data-phone-window="true"] > .prompt-bar:not([data-phone-typing="true"]) {
    transform: translate3d(0, calc(-1 * (calc(18 * var(--px)) + env(safe-area-inset-bottom))), 0);
  }
  /* With the phone home edge present, keep the folded handle strictly above it and reserve room for both so page content stays clear while the bottom edge belongs to Home. */
  .terminal-os[data-phone-status-bar="true"] > .shell[data-phone-window="true"] > .prompt-bar[data-phone-folded="true"]:not([data-phone-folded-voice="true"]):not([data-phone-typing="true"]),
  .terminal-os > .phone-status-bar + .shell[data-phone-window="true"] > .prompt-bar[data-phone-folded="true"]:not([data-phone-folded-voice="true"]):not([data-phone-typing="true"]) {
    transform: translate3d(0, calc(-1 * (calc(18 * var(--px)) + env(safe-area-inset-bottom))), 0);
    height: calc(var(--px) * 20);
    padding-bottom: 0;
  }
  .terminal-os[data-phone-status-bar="true"] > .shell > .desktop[data-phone-folded-handle="true"] > .window-layer,
  .terminal-os > .phone-status-bar + .shell > .desktop[data-phone-folded-handle="true"] > .window-layer {
    --phone-prompt-reserve: calc(var(--px) * 38 + env(safe-area-inset-bottom));
  }
  .terminal-os:is([data-phone-window="true"], [data-phone-overlay="true"]) > .phone-home-edge:not([data-field-focused="true"]):not([data-phone-typing="true"]) {
    display: grid; place-items: center; position: fixed; inset: auto 0 0; height: calc(calc(16 * var(--px)) + env(safe-area-inset-bottom)); z-index: var(--z-raised);
  }
  .terminal-os[data-phone-overlay="true"] > .phone-home-edge:not([data-field-focused="true"]):not([data-phone-typing="true"]) {
    z-index: calc(var(--z-toast) * 7 + var(--z-sidebar) + 20);
  }
  .terminal-os :is(.phone-status-bar, .phone-home-edge, .quick-grip) { touch-action: none; user-select: none; }
  /* A slow pull on a sheet's grip or its Back row must not mark the word there. */
  .terminal-os :is(.phone-sheet-controls, .phone-model-sheet-grabber, .phone-model-sheet-header) { user-select: none; -webkit-user-select: none; -webkit-touch-callout: none; }
  .terminal-os .phone-home-edge::after, .terminal-os .quick-grip::after {
    content: ""; height: calc(4 * var(--px)); width: 28%; max-width: calc(118 * var(--px)); border-radius: calc(9 * var(--px)); background: var(--muted);
  }
  .terminal-os dialog.phone-quick {
    position: fixed; inset: 0 0 auto; margin: 0; padding: 0; color: var(--ink); background: transparent; width: 100%; max-width: none; height: var(--phone-content-height, calc(100dvh - var(--phone-status-height, 0px)));
    border: 0; font: inherit; outline: none; overscroll-behavior: contain; touch-action: none;
  }
  .terminal-os dialog.phone-quick::backdrop { background: var(--sheet-shade); }
  .terminal-os .quick-panel { background: var(--chrome); border-bottom: var(--rule); border-radius: 0 0 calc(24 * var(--px)) calc(24 * var(--px)); box-shadow: none; contain: layout style paint; will-change: transform; }
  .terminal-os .quick-body { display: grid; padding: calc(14 * var(--px)) calc(16 * var(--px)) 0; gap: calc(12 * var(--px)); }
  .terminal-os .phone-status-bar .phone-battery { width: calc(14 * var(--px)); }
  .terminal-os .quick-battery .phone-battery { width: calc(24 * var(--px)); height: calc(24 * var(--px)); }
  .terminal-os .quick-battery { display: flex; align-items: center; gap: calc(8 * var(--px)); padding-inline: calc(4 * var(--px)); font-variant-numeric: tabular-nums; }
  .terminal-os .quick-tiles { display: grid; grid-template-columns: repeat(2, minmax(0, 1fr)); gap: calc(10 * var(--px)); }
  .terminal-os .quick-tile.ds-button {
    display: flex; align-items: center; justify-content: flex-start; text-align: left; gap: calc(10 * var(--px)); height: auto; min-height: calc(72 * var(--px));
    padding: calc(10 * var(--px)) calc(12 * var(--px)); background: var(--panel); border: var(--rule); border-radius: calc(18 * var(--px)); color: var(--ink);
    font-weight: 600; white-space: normal; line-height: 1.3; user-select: none; -webkit-touch-callout: none;
  }
  .terminal-os .quick-tile-slot { min-height: calc(72 * var(--px)); visibility: hidden; pointer-events: none; }
  .terminal-os .quick-tile > svg { flex: none; }
  .terminal-os .quick-tile[aria-checked=true] { background: var(--accent-soft); border-color: color-mix(in srgb, var(--accent) 45%, var(--line)); }
  .terminal-os .quick-tile[aria-checked=true] svg { color: var(--accent); }
  .terminal-os .quick-tile:last-child:nth-child(odd) { grid-column: 1/-1; }
  .terminal-os .quick-tile small { display: block; font-weight: 400; color: var(--muted); }
  :root[data-theme="dark"] .terminal-os .quick-tile[aria-checked=true] {
    background: color-mix(in srgb, var(--accent) 82%, var(--ink)); color: var(--on-accent); border-color: var(--accent);
  }
  :root[data-theme="dark"] .terminal-os .quick-tile[aria-checked=true] small { color: inherit; }
  :root[data-theme="dark"] .terminal-os .quick-tile[aria-checked=true] svg { color: color-mix(in srgb, var(--accent) 18%, var(--on-accent)); }
  .terminal-os .device-switch-row { padding: 0 var(--density-pad-inline); }
  .terminal-os .device-switch-row label { min-height: var(--touch-target); justify-content: space-between; }
  .terminal-os .device-switch { appearance: none; display: inline-flex; align-items: center; box-sizing: border-box; width: calc(var(--density-row-compact) + var(--density-gap) * 2); height: calc(var(--density-row-compact) - var(--density-pad-block)); padding: calc(var(--density-pad-block) / 2); margin: 0; border: var(--rule); border-radius: var(--density-row-compact); background: var(--panel); flex: 0 0 auto; }
  .terminal-os .device-switch::before { content: ""; height: 100%; aspect-ratio: 1; border-radius: 50%; background: var(--muted); }
  .terminal-os .device-switch:checked { justify-content: flex-end; background: var(--accent); border-color: var(--accent); }
  .terminal-os .device-switch:checked::before { background: var(--paper); }
  .terminal-os .device-switch:disabled { opacity: 0.5; }
  .terminal-os .quick-level { display: grid; grid-template-columns: auto 1fr auto; align-items: center; column-gap: calc(10 * var(--px)); padding: calc(10 * var(--px)) calc(14 * var(--px)) 0; background: var(--panel); border-radius: calc(18 * var(--px)); font-variant-numeric: tabular-nums; }
  .terminal-os .quick-level input[type=range] { grid-column: 1/-1; width: 100%; min-height: var(--touch-target); margin: 0; accent-color: var(--accent); }
  .terminal-os .quick-grip { height: calc(28 * var(--px)); display: grid; place-items: center; }
  .terminal-os .quick-grip::after { width: var(--touch-target); }
}
@media (max-width: 700px) and (prefers-reduced-motion: no-preference) {
  .terminal-os dialog.phone-quick::backdrop { transition: opacity var(--move-duration) ease-out; }
  @keyframes phone-quick-comes { 0% { opacity: 0.01; transform: none; } 0.1% { opacity: 1; transform: translate3d(0, -100%, 0); } }
  .terminal-os .quick-panel { will-change: transform, opacity; animation: phone-quick-comes var(--move-duration) cubic-bezier(.22, 1, .36, 1); transition: transform var(--move-duration) cubic-bezier(.22, 1, .36, 1); }
  .terminal-os dialog.phone-quick[data-leaving], .terminal-os dialog.phone-quick[data-leaving]::backdrop, .terminal-os dialog.phone-quick[data-leaving] .quick-panel { transition: none; }
  .terminal-os dialog.phone-quick[data-leaving] { pointer-events: none; animation: phone-quick-stays var(--move-duration) forwards; }
  .terminal-os dialog.phone-quick[data-leaving]::backdrop { animation: phone-quick-shade-leaves var(--move-duration) ease-out forwards; }
  .terminal-os dialog.phone-quick[data-leaving] .quick-panel { animation: phone-quick-leaves var(--move-duration) cubic-bezier(.32, .72, 0, 1) forwards; }
  @keyframes phone-quick-stays { from, to { opacity: 1; } }
  @keyframes phone-quick-shade-leaves { to { opacity: 0; } }
  @keyframes phone-quick-leaves { to { transform: translate3d(0, -100%, 0); } }
  @starting-style {
    .terminal-os dialog.phone-quick::backdrop { opacity: 0; }
  }
}
@media (max-width: 700px) and (max-height: 570px) {
  .terminal-os dialog.phone-quick { touch-action: pan-y; }
  .terminal-os .quick-level input { touch-action: none; }
}
`
