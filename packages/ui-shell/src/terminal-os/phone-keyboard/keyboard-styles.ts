// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Flat, high-contrast, GPU-composited in-app phone keyboard styles.
// Strictly uses design-token registry tokens (0 design-tokens hits), zero font-size declarations
// (inherits --ui-text and uses <small> for --ui-text-small), and zero backdrop-filter.
// The sign-in page shows this keyboard without the shell's styles, so its movements name their length a second time.

import { structure } from "@chariox/terminal-os-model"

/** How long the keyboard moves where the shell names no movement time, and a change that waits for its end but takes no time itself. */
const slide = structure["motion-260"], atOnce = structure["motion-0"]

export const phoneKeyboardStyles = `
.terminal-os .shell[data-inapp-keyboard="true"][data-inapp-keyboard-scope="window"] > .desktop > .window-layer,
.terminal-os .shell[data-inapp-keyboard="true"][data-inapp-keyboard-scope="window"] > .desktop > .desktop-home {
  bottom: calc(var(--px) * 284 + env(safe-area-inset-bottom));
}
.terminal-os .shell[data-inapp-keyboard="true"][data-inapp-keyboard-scope="window"] .shell-overlay,
.terminal-os .shell[data-inapp-keyboard="true"][data-inapp-keyboard-scope="browser"] .shell-overlay,
.terminal-os .shell.variant-a[data-inapp-keyboard="true"][data-inapp-keyboard-scope="window"] .agents-panel[data-phone-start-panel] {
  bottom: calc(var(--px) * 284 + env(safe-area-inset-bottom));
}
.terminal-os .shell[data-inapp-keyboard="true"][data-inapp-keyboard-scope="window"] .shell-overlay > [data-phone-sheet],
.terminal-os .shell[data-inapp-keyboard="true"][data-inapp-keyboard-scope="browser"] .shell-overlay > [data-phone-sheet],
.terminal-os .shell[data-inapp-keyboard="true"][data-inapp-keyboard-scope="window"] :is(.provider-menu, .session-flyout-panel)[data-phone-sheet]:not(.provider-menu[role="menu"]) {
  bottom: calc(var(--px) * 284 + env(safe-area-inset-bottom)) !important;
  height: auto !important;
  max-height: calc(100dvh - (var(--px) * 284 + env(safe-area-inset-bottom))) !important;
}
.terminal-os .shell[data-inapp-keyboard="true"][data-inapp-keyboard-scope="window"] .provider-menu[role="menu"][data-phone-sheet] {
  max-height: calc(100dvh - (var(--px) * 284 + env(safe-area-inset-bottom))) !important;
}
dialog.ds-modal[data-phone-kbd-open="true"] > .ds-modal-inner[data-phone-sheet] {
  align-self: start;
  height: calc(100% - calc(var(--px) * 284 + env(safe-area-inset-bottom)));
  max-height: calc(100% - calc(var(--px) * 284 + env(safe-area-inset-bottom)));
}
.terminal-os .shell[data-inapp-keyboard="true"][data-inapp-keyboard-scope="terminal"] .phone-terminal-keys {
  bottom: calc(var(--px) * 285 + env(safe-area-inset-bottom) + var(--density-gap));
}
.terminal-os .shell[data-inapp-keyboard="true"][data-inapp-keyboard-scope="terminal"] .terminal-screen:not([hidden]):focus-within > .room-terminal-surface {
  bottom: calc(var(--touch-target) + var(--density-gap) * 2 + var(--px) * 285 + env(safe-area-inset-bottom));
}
.terminal-os .shell[data-inapp-keyboard="true"][data-inapp-keyboard-scope="window"] .messages-composer {
  padding-bottom: var(--density-gap);
}
.phone-inapp-kbd,
.phone-inapp-kbd:popover-open {
  position: fixed;
  inset: auto 0 0 0;
  width: 100%;
  max-width: none;
  height: auto;
  margin: 0;
  z-index: calc(var(--z-toast) * 9 + var(--z-modal));
  display: flex;
  flex-direction: column;
  padding: calc(var(--px) * 4) calc(var(--px) * 3) max(calc(var(--px) * 6), env(safe-area-inset-bottom));
  box-sizing: border-box;
  background: var(--chrome);
  border: 0;
  border-top: var(--rule);
  color: var(--ink);
  user-select: none;
  -webkit-user-select: none;
  touch-action: none;
  contain: layout paint style;
  will-change: transform, opacity;
  transform: translate3d(0, 0, 0);
  transition: transform var(--move-duration, ${slide}) cubic-bezier(.22, 1, .36, 1);
}
/* Avoid toggling inherited pointer-events across all ~135 keyboard key nodes; transform + clip-path keep the hidden deck unclickable.
 * A clip that comes from none does not move over time: without allow-discrete it cuts the keys away at once and the way down is not seen. */
.phone-inapp-kbd[hidden] {
  display: flex;
  opacity: 0;
  clip-path: inset(100% 0 0 0);
  transform: translate3d(0, 100%, 0);
  transition: transform var(--move-duration, ${slide}) cubic-bezier(.22, 1, .36, 1), opacity ${atOnce} linear var(--move-duration, ${slide}), clip-path ${atOnce} linear var(--move-duration, ${slide}) allow-discrete;
}
@keyframes phone-kbd-leaves { from { transform: translate3d(0, 0, 0); } from, 99.9% { opacity: 1; clip-path: none; } }
/* At the pace of the dialog, or a gap opens between the two. */
dialog[data-leaving][data-phone-kbd-open] > .phone-inapp-kbd[hidden] { animation: phone-kbd-leaves var(--move-duration, ${slide}) cubic-bezier(0.3, 0.2, 0.6, 0.9); }
@media (prefers-reduced-motion: reduce) { .phone-inapp-kbd, .phone-inapp-kbd[hidden] { transition: none; } }
.phone-inapp-kbd-strip {
  display: flex;
  align-items: center;
  gap: calc(var(--px) * 4);
  height: calc(var(--px) * 36);
  padding: 0 calc(var(--px) * 4) calc(var(--px) * 4);
  box-sizing: border-box;
  overflow: hidden;
}
.phone-inapp-kbd-suggestions {
  flex: 1 1 auto;
  min-width: 0;
  display: flex;
  align-items: center;
  gap: calc(var(--px) * 6);
  overflow: hidden;
}
.phone-inapp-kbd-chip {
  flex: 1 1 0;
  min-width: 0;
  height: calc(var(--px) * 30);
  padding: 0 var(--density-pad-inline);
  border: var(--rule);
  border-radius: var(--density-radius);
  background: var(--panel);
  color: var(--ink);
  font-weight: 500;
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
  display: inline-flex;
  align-items: center;
  justify-content: center;
  cursor: var(--cursor-pointer);
}
.phone-inapp-kbd-chip[data-undo="true"] {
  background: var(--surface-selected);
  border-color: var(--accent);
  color: var(--ink);
  font-weight: 600;
}
.phone-inapp-kbd-paste {
  flex: none;
  min-width: calc(var(--px) * 68);
  height: calc(var(--px) * 30);
  padding: 0 var(--density-pad-inline);
  border: var(--rule);
  border-radius: var(--density-radius);
  background: var(--panel);
  color: var(--ink);
  font-weight: 500;
  white-space: nowrap;
  display: inline-flex;
  align-items: center;
  justify-content: center;
  gap: calc(var(--px) * 4);
  cursor: var(--cursor-pointer);
}
.phone-inapp-kbd-paste .icon {
  width: calc(var(--px) * 14);
  height: calc(var(--px) * 14);
  flex: none;
}
.phone-inapp-kbd-dismiss {
  flex: none;
  width: calc(var(--px) * 36);
  height: calc(var(--px) * 30);
  padding: 0;
  border: 0;
  border-radius: var(--density-radius);
  background: transparent;
  color: var(--muted);
  display: grid;
  place-items: center;
  cursor: var(--cursor-pointer);
}
.phone-inapp-kbd-grid {
  position: relative;
  display: flex;
  flex-direction: column;
  gap: calc(var(--px) * 6);
  height: calc(var(--px) * 238);
  box-sizing: border-box;
}
.phone-inapp-kbd-row {
  position: relative;
  flex: 1 1 0;
  min-height: calc(var(--px) * 52);
  width: 100%;
}
.phone-inapp-kbd-key {
  position: absolute;
  top: 0;
  bottom: 0;
  margin: 0;
  padding: 0 calc(var(--px) * 2);
  box-sizing: border-box;
  border: var(--rule);
  border-radius: var(--density-radius);
  background: var(--panel);
  color: var(--ink);
  font-weight: 500;
  display: flex;
  align-items: center;
  justify-content: center;
  pointer-events: none;
}
.phone-inapp-kbd-key[data-kind="fn"] {
  background: var(--surface-selected);
  color: var(--ink);
}
.phone-inapp-kbd-key[data-kind="enter"] {
  background: var(--action-fill);
  border-color: var(--action-fill);
  color: var(--action-label);
  font-weight: 600;
}
.phone-inapp-kbd-key[data-active="true"],
.phone-inapp-kbd-key[data-pressed="true"] {
  background: var(--accent);
  border-color: var(--accent);
  color: var(--action-label);
}
.phone-inapp-kbd-key[data-pressed="true"] {
  transform: translate3d(0, calc(var(--px) * -2), 0);
}
.phone-inapp-kbd-key .icon {
  width: var(--nav-icon-size);
  height: var(--nav-icon-size);
}
.phone-inapp-kbd-accents {
  position: absolute;
  z-index: var(--z-raised);
  display: flex;
  gap: calc(var(--px) * 4);
  padding: calc(var(--px) * 4);
  border: var(--rule);
  border-radius: var(--density-radius);
  background: var(--panel);
  box-shadow: var(--window-shadow);
  transform: translate3d(-50%, -100%, 0);
}
.phone-inapp-kbd-accent {
  min-width: calc(var(--px) * 38);
  height: var(--touch-target);
  padding: 0 var(--density-pad-inline);
  border: 0;
  border-radius: var(--density-radius);
  background: transparent;
  color: var(--ink);
  font-weight: 600;
  display: grid;
  place-items: center;
}
.phone-inapp-kbd-accent[data-selected="true"] {
  background: var(--accent);
  color: var(--action-label);
}
`
