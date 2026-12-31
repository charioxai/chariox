// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
/* The phone's floating window (PhoneFloatingWindow): mini, full screen, or a tab on any edge. */
// Only deduct the part of the keyboard inset the visual viewport already
// excludes. The in-app keyboard overlays that viewport without resizing it.
const viewportLoss = "max(0px, 100dvh - var(--phone-status-height, 0px) - var(--phone-content-height, 100dvh))"
const promptSpace = `calc(var(--phone-prompt-reserve, 0px) - min(var(--phone-keyboard-inset, 0px), ${viewportLoss}))`

export const phoneFloatingStyles = `
.terminal-os .phone-floating {
  transition-property: none;
  position: fixed; z-index: calc(var(--z-toast) * 6 + var(--z-modal));
  color: var(--ink); background: var(--panel);
  border-radius: calc(18 * var(--px)); box-sizing: border-box;
  display: flex; flex-direction: column; overflow: hidden;
  left: max(calc(4 * var(--px)), env(safe-area-inset-left)); right: max(calc(4 * var(--px)), env(safe-area-inset-right));
  top: calc(var(--top-h) + 8 * var(--px));
  height: min(clamp(16rem, 62vw, 21rem), var(--phone-content-height, calc(100dvh - var(--phone-status-height, 0px))) - calc(var(--top-h) + 8 * var(--px)) - max(calc(8 * var(--px)), env(safe-area-inset-bottom), ${promptSpace}));
}
/* The window is a sibling of the Prompt bar, outside .desktop, so it reserves the bar's place itself (the bar's own rules: phone-prompt-styles,
   phone-quick-styles). phone-prompt-space.ts copies the bar's height and keyboard here; nothing goes on .shell, which would restyle every descendant. */
.terminal-os .shell > .phone-floating {
  --phone-prompt-bottom: calc(var(--phone-dock-height, 4rem) + env(safe-area-inset-bottom) + var(--density-radius));
  --phone-prompt-reserve: calc(var(--phone-prompt-bottom) + var(--phone-prompt-height, 3.375rem) + var(--density-radius));
}
.terminal-os .shell[data-phone-window="true"] > .phone-floating { --phone-prompt-bottom: calc(18 * var(--px) + env(safe-area-inset-bottom)); }
.terminal-os .shell > .phone-floating[data-prompt-typing] { --phone-prompt-bottom: calc(max(env(safe-area-inset-bottom), var(--phone-keyboard-inset, 0px)) + var(--density-radius)); }
.terminal-os .shell > .phone-floating[data-prompt-typing="inapp"] { --phone-prompt-bottom: calc(284 * var(--px) + env(safe-area-inset-bottom) + var(--density-radius)); }
.terminal-os .phone-floating[data-mode="mini"], .terminal-os .phone-floating > [data-floating-tab]::before {
  box-shadow: var(--window-shadow) !important;
}
.terminal-os .phone-floating[data-mode="mini"][data-dragging] { box-shadow: none !important; }
.terminal-os .phone-floating:is([data-mode="mini"],[data-mode="full"]) {
  will-change: transform, translate, opacity;
  contain: layout style paint;
}
.terminal-os .phone-floating[data-mode="full"] {
  top: 0; left: 0; right: 0; height: var(--phone-content-height, calc(100dvh - var(--phone-status-height, 0px))); border-radius: 0;
  padding: env(safe-area-inset-top) env(safe-area-inset-right) max(calc(12 * var(--px)), env(safe-area-inset-bottom), ${promptSpace}) env(safe-area-inset-left);
}
@media (max-width: 700px) {
  .terminal-os .shell > .phone-model-sheet-scrim {
    z-index: calc(var(--z-toast) * 6 + var(--z-modal) + 3);
  }
  .terminal-os .shell > .shell-overlay:not(.phone-switcher-layer):not([data-has-phone-sheet="true"]) {
    z-index: calc(var(--z-toast) * 7 + var(--z-sidebar));
  }
}
.terminal-os .shell.variant-a[data-phone-floating-full="true"] > .prompt-bar,
.terminal-os .shell[data-phone-floating-full="true"] > .prompt-bar {
  z-index: calc(var(--z-toast) * 6 + var(--z-modal) + 1);
}
.terminal-os .shell.variant-a[data-phone-floating-full="true"],
.terminal-os .shell[data-phone-floating-full="true"] {
  --phone-dock-height: 0px;
}
.terminal-os .phone-floating:is([data-mode="mini"],[data-mode="left"],[data-mode="right"])[data-dock="bottom"] {
  top: max(calc(var(--top-h) + 12 * var(--px) + var(--touch-target) * 2), var(--phone-content-height, calc(100dvh - var(--phone-status-height, 0px))) - max(calc(12 * var(--px)), env(safe-area-inset-bottom), ${promptSpace}));
  transform: translateY(-100%);
  max-height: max(calc(var(--touch-target) * 2), var(--phone-content-height, calc(100dvh - var(--phone-status-height, 0px))) - max(calc(12 * var(--px)), env(safe-area-inset-bottom), ${promptSpace}) - calc(var(--top-h) + 12 * var(--px)));
}
.terminal-os .phone-floating > header {
  display: flex; flex: none; align-items: center; justify-content: space-between;
  transition-property: none;
  padding: calc(4 * var(--px)) var(--density-gap) 0; touch-action: none; user-select: none;
}
.terminal-os .phone-floating > header button {
  transition-property: color, background-color; appearance: none; color: inherit; background: transparent; border: 0; font: inherit; padding: 0;
  display: flex; justify-content: center; align-items: center; gap: var(--density-gap);
  min-height: var(--touch-target); min-width: var(--touch-target); cursor: var(--cursor-pointer);
}
.terminal-os .phone-floating > header button:focus-visible { outline-offset: calc(-3 * var(--px)); }
.terminal-os .phone-floating > header button > * { pointer-events: none; }
.terminal-os .phone-floating > header .icon { width: calc(19 * var(--px)); height: calc(19 * var(--px)); }
.terminal-os .phone-floating > header:not([data-floating-tab]) > button:is(:first-child, :last-child) .icon {
  padding: calc(7 * var(--px)); box-sizing: content-box; border-radius: 50%; background: var(--chrome);
}
.terminal-os .phone-floating > header button:active { color: var(--accent); cursor: var(--cursor-grabbing); }
.terminal-os .phone-floating > header strong {
  overflow: hidden; white-space: nowrap; text-overflow: ellipsis; font-weight: 500;
}
.terminal-os .phone-floating > .floating-content:not([hidden]) { display: flex; flex-direction: column; flex: 1; min-height: 0; overflow: hidden; }
.terminal-os .phone-floating:is([data-mode="left"],[data-mode="right"],[data-mode="top"],[data-mode="bottom"]) {
  border-radius: 0; background: transparent; overflow: visible;
}
.terminal-os .phone-floating:is([data-mode="left"],[data-mode="right"]) {
  width: var(--touch-target); height: calc(var(--touch-target) * 2);
}
.terminal-os .phone-floating[data-mode="left"] { left: 0; right: auto; }
.terminal-os .phone-floating[data-mode="right"] { right: 0; left: auto; }
.terminal-os .phone-floating:is([data-mode="top"],[data-mode="bottom"]) {
  width: calc(var(--touch-target) * 2); height: var(--touch-target); left: 0; right: 0; margin-inline: auto; transform: none;
}
.terminal-os .phone-floating[data-mode="top"] { top: var(--top-h); }
.terminal-os .phone-floating[data-mode="bottom"] {
  top: auto; bottom: max(env(safe-area-inset-bottom), ${promptSpace});
}
.terminal-os .phone-floating > [data-floating-tab] {
  flex-direction: column; padding: 0; position: relative; isolation: isolate;
}
.terminal-os .phone-floating:is([data-mode="top"],[data-mode="bottom"]) > [data-floating-tab] { flex-direction: row; }
.terminal-os .phone-floating > [data-floating-tab]::before {
  content: ""; position: absolute; inset: 0 calc(12 * var(--px)) 0 0; z-index: calc(0 - var(--z-raised));
  background: color-mix(in srgb, var(--panel) 91%, var(--ink)); border-radius: 0 1rem 1rem 0;
}
.terminal-os .phone-floating[data-mode="right"] > header::before { inset: 0 0 0 calc(12 * var(--px)); border-radius: 1rem 0 0 1rem; }
.terminal-os .phone-floating[data-mode="top"] > header::before { inset: 0 0 calc(12 * var(--px)) 0; border-radius: 0 0 1rem 1rem; }
.terminal-os .phone-floating[data-mode="bottom"] > header::before { inset: calc(12 * var(--px)) 0 0 0; border-radius: 1rem 1rem 0 0; }
.terminal-os .phone-floating[data-mode="right"] .icon-chevron { transform: rotate(180deg); }
.terminal-os .phone-floating[data-mode="top"] .icon-chevron { transform: rotate(90deg); }
.terminal-os .phone-floating[data-mode="bottom"] .icon-chevron { transform: rotate(-90deg); }
.terminal-os .phone-floating > [data-floating-tab] button { padding: 0 calc(12 * var(--px)) 0 0; }
.terminal-os .phone-floating[data-mode="right"] > header button { padding: 0 0 0 calc(12 * var(--px)); }
.terminal-os .phone-floating[data-mode="top"] > header button { padding: 0 0 calc(12 * var(--px)) 0; }
.terminal-os .phone-floating[data-mode="bottom"] > header button { padding: calc(12 * var(--px)) 0 0 0; }

@media (prefers-reduced-motion: no-preference) {
  .terminal-os .phone-floating:not([data-dragging]) {
    transition: translate calc(var(--move-duration, var(--desk-slide-duration)) * 0.75) ease-out, transform calc(var(--move-duration, var(--desk-slide-duration)) * 0.75) ease-out, opacity calc(var(--move-duration, var(--desk-slide-duration)) * 0.75) ease-out;
  }
  .terminal-os .phone-floating[data-mode="mini"]:not([data-dragging]) {
    @starting-style { translate: 0 calc(20 * var(--px)); opacity: 0; }
  }
}
`
