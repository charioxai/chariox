// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Desktop hidden prompt area & Spotlight-style pointer-anchored floating prompt (Row 2924).
// Pure Chariox tokens, zero ad-hoc font-size declarations (TS1 two-type-size compliant).
import { PROMPT_FLOATING_ATTACHMENT_SELECTOR } from "./floating-prompt.js"

export const floatingPromptStyles = `
/* Collapse ONLY the bottom prompt grid row to 0px while keeping --prompt-h intact so .room-minimap, .overview-empty, and .key-binding never shrink. */
.terminal-os .shell.prompt-hidden.variant-a {
  grid-template: "system system" var(--system-row-h) "dock desktop" minmax(0, 1fr) "dock prompt" 0px / var(--dock-column) minmax(0, 1fr);
}
.terminal-os .shell.prompt-hidden.variant-a[data-local-restarted="true"] {
  grid-template: "system system" var(--system-row-h) "dock notice" auto "dock desktop" minmax(0, 1fr) "dock prompt" 0px / var(--dock-column) minmax(0, 1fr);
}
.terminal-os .shell.prompt-hidden .agents-panel:not(.pinned),
.terminal-os .shell.prompt-hidden .agents-panel[data-width="expanded"] {
  bottom: calc(var(--density-gap) * 2);
}
/* Keep ALL window footers (Room, Assistants, App views) clear of the bottom-right restore tab without shrinking minimaps. */
.terminal-os .shell.prompt-hidden .app-kernel-footer {
  padding-right: calc(var(--density-pad-inline) + calc(52 * var(--px)));
}
.terminal-os .shell.prompt-hidden[data-hidden-has-stop="true"] .app-kernel-footer {
  padding-right: calc(var(--density-pad-inline) + calc(122 * var(--px)));
}
/* Narrow the top-edge resize handle's right inset so it never collides with the top-right hide chevron. */
.terminal-os .prompt-bar .prompt-resize-handle {
  right: calc(48 * var(--px));
}
/* Floating hide button at the top-right edge of the docked desktop prompt box. */
.terminal-os .prompt-bar .prompt-hide-toggle {
  position: absolute;
  top: calc(-13 * var(--px));
  right: calc(10 * var(--px));
  z-index: calc(var(--z-raised) + 2);
  display: inline-flex;
  align-items: center;
  justify-content: center;
  width: calc(26 * var(--px));
  height: calc(26 * var(--px));
  padding: 0;
  border: var(--rule);
  border-color: color-mix(in srgb, var(--line) 82%, var(--ink));
  border-radius: var(--radius-999);
  background: var(--panel);
  color: var(--muted);
  cursor: var(--cursor-pointer);
  box-shadow: 0 2px 6px color-mix(in srgb, var(--ink) 10%, transparent) !important;
  transition: color var(--motion-120) ease, background-color var(--motion-120) ease, border-color var(--motion-120) ease;
}
.terminal-os .prompt-bar .prompt-hide-toggle:hover,
.terminal-os .prompt-bar .prompt-hide-toggle:focus-visible {
  color: var(--ink);
  background: var(--paper);
  border-color: color-mix(in srgb, var(--line) 58%, var(--ink));
}
.terminal-os .prompt-bar .prompt-hide-toggle .icon,
.terminal-os .prompt-restore-toggle .icon {
  width: calc(15 * var(--px));
  height: calc(15 * var(--px));
}
/* Bottom-right dock for restore tab (+ optional Stop pill while an agent is working): 20px left of right edge so scrollbars stay clear. */
.terminal-os .prompt-hidden-corner {
  position: fixed;
  right: calc(20 * var(--px));
  bottom: 0;
  z-index: 120;
  display: inline-flex;
  align-items: flex-end;
  gap: var(--size-6);
  pointer-events: none;
}
.terminal-os .prompt-restore-toggle {
  pointer-events: auto;
  display: inline-flex;
  align-items: center;
  justify-content: center;
  width: calc(34 * var(--px));
  height: calc(22 * var(--px));
  padding: 0;
  border: var(--rule);
  border-bottom: 0;
  border-color: color-mix(in srgb, var(--line) 82%, var(--ink));
  border-radius: var(--radius-8) var(--radius-8) 0 0;
  background: var(--panel);
  color: var(--muted);
  cursor: var(--cursor-pointer);
  box-shadow: 0 -2px 8px color-mix(in srgb, var(--ink) 10%, transparent) !important;
  transition: height var(--motion-120) ease, color var(--motion-120) ease, background-color var(--motion-120) ease;
}
.terminal-os .prompt-restore-toggle:hover,
.terminal-os .prompt-restore-toggle:focus-visible {
  height: calc(26 * var(--px));
  color: var(--ink);
  background: var(--paper);
  border-color: color-mix(in srgb, var(--line) 58%, var(--ink));
}
.terminal-os .prompt-hidden-stop {
  pointer-events: auto;
  display: inline-flex;
  align-items: center;
  gap: var(--size-5);
  height: calc(24 * var(--px));
  padding: 0 var(--size-9);
  border: var(--rule);
  border-bottom: 0;
  border-color: color-mix(in srgb, var(--ink) 28%, var(--line));
  border-radius: var(--radius-8) var(--radius-8) 0 0;
  background: var(--ink);
  color: var(--paper);
  font-weight: 500;
  cursor: var(--cursor-pointer);
  box-shadow: 0 -2px 8px color-mix(in srgb, var(--ink) 14%, transparent) !important;
}
.terminal-os .prompt-hidden-stop .icon {
  width: calc(12 * var(--px));
  height: calc(12 * var(--px));
}
.terminal-os .prompt-hidden-stop:hover,
.terminal-os .prompt-hidden-stop:focus-visible {
  opacity: 0.92;
}
/* While hidden on desktop, detach the single PromptBar from the grid so it occupies zero layout height without display:none/inert (keeping NewRoomDialog/MachinePrompt/stop confirmation live). */
.terminal-os .prompt-bar[data-desktop-hidden="true"] {
  grid-area: auto;
  position: fixed;
  inset: 0;
  z-index: 160;
  padding: 0;
  border: 0;
  background: transparent;
  backdrop-filter: none;
  pointer-events: none;
}
/* Hidden & idle: hide .prompt-box completely (paired with inert) while keeping the single PromptBar mounted for NewRoomDialog/MachinePrompt. */
.terminal-os .prompt-bar[data-desktop-hidden="true"][data-desktop-floating="false"] > .prompt-box {
  display: none;
}
.terminal-os .prompt-bar[data-desktop-hidden="true"][data-desktop-floating="false"] > .prompt-bar-note {
  position: fixed;
  right: calc(64 * var(--px));
  bottom: calc(6 * var(--px));
  margin: 0;
  padding: var(--size-4) var(--size-8);
  border: var(--rule);
  border-radius: var(--density-radius);
  background: var(--panel);
  pointer-events: auto;
  box-shadow: var(--window-shadow) !important;
}
/* Hidden & floating (Spotlight mode): fixed origin computed once on first letter; grows sideways from fixed left and downward (or upward near bottom edge). */
.terminal-os .prompt-bar[data-desktop-hidden="true"][data-desktop-floating="true"] > .prompt-box {
  position: fixed;
  left: var(--fp-left, 50%);
  top: var(--fp-top, auto);
  bottom: var(--fp-bottom, auto);
  width: var(--fp-width, calc(390 * var(--px)));
  max-width: var(--fp-max-width, min(calc(560 * var(--px)), calc(100vw - var(--dock-room, 64px) - calc(28 * var(--px)))));
  min-width: min(calc(390 * var(--px)), var(--fp-max-width, calc(390 * var(--px))));
  max-height: var(--fp-max-height, calc(100vh - var(--system-row-h) - calc(48 * var(--px))));
  margin: 0;
  pointer-events: auto;
  border-color: color-mix(in srgb, var(--accent) 44%, var(--line));
  border-radius: calc(16 * var(--px));
  background: var(--panel);
  box-shadow: var(--window-shadow) !important;
}
.terminal-os .prompt-bar[data-desktop-hidden="true"][data-desktop-floating="true"] > .prompt-box:focus-within {
  border-color: var(--accent);
}
/* Single shared floating rule for all direct prompt attachments (skill picker, dictation banner): viewport-clamped and always clickable. */
.terminal-os .prompt-bar[data-desktop-hidden="true"][data-desktop-floating="true"] > :is(${PROMPT_FLOATING_ATTACHMENT_SELECTOR}) {
  position: fixed;
  left: var(--fp-left, 50%);
  right: auto;
  width: var(--fp-width, calc(390 * var(--px)));
  max-width: var(--fp-max-width, min(calc(560 * var(--px)), calc(100vw - var(--dock-room, 64px) - calc(28 * var(--px)))));
  top: auto;
  bottom: calc(100vh - var(--fp-box-top, 50vh) + var(--density-gap));
  max-height: min(calc(var(--px) * 240), max(calc(var(--px) * 96), calc(var(--fp-box-top, 50vh) - var(--fp-top-inset, 44px) - calc(var(--px) * 12))));
  margin: 0;
  pointer-events: auto;
  z-index: calc(var(--z-dropdown) + 20);
}
.terminal-os .prompt-bar[data-desktop-hidden="true"][data-desktop-floating="true"][data-desktop-floating-attachment-side="below"] > :is(${PROMPT_FLOATING_ATTACHMENT_SELECTOR}) {
  top: calc(var(--fp-box-bottom, 50vh) + var(--density-gap));
  bottom: auto;
  max-height: min(calc(var(--px) * 240), max(calc(var(--px) * 96), calc(100vh - var(--fp-box-bottom, 50vh) - calc(var(--px) * 24))));
}
.terminal-os .prompt-bar[data-desktop-hidden="true"][data-desktop-floating="true"] .prompt-resize-handle {
  display: none;
}
.terminal-os .prompt-bar .prompt-bar-note.prompt-bar-error {
  color: var(--danger);
  font-weight: 500;
}
/* Floating control row: whole or not at all; long names end with an ellipsis while mic and send always stay whole. */
.terminal-os .prompt-bar[data-desktop-hidden="true"][data-desktop-floating="true"] .prompt-controls {
  gap: var(--size-4);
}
.terminal-os .prompt-bar[data-desktop-hidden="true"][data-desktop-floating="true"] .prompt-controls-settings {
  flex: 1 1 0;
  min-width: 0;
  gap: var(--size-6);
  overflow: hidden;
}
.terminal-os .prompt-bar[data-desktop-hidden="true"][data-desktop-floating="true"] .prompt-toolbar {
  flex: 0 0 auto;
}
.terminal-os .prompt-bar[data-desktop-hidden="true"][data-desktop-floating="true"] .prompt-recipient {
  flex: 0 0 auto;
  min-width: 0;
  max-width: 7.6em;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
  color: var(--ink);
  font-weight: 600;
  padding-inline-start: 0;
}
.terminal-os .prompt-bar[data-desktop-hidden="true"][data-desktop-floating="true"][data-desktop-floating-wide="true"] .prompt-recipient {
  max-width: 12em;
}
.terminal-os .prompt-bar[data-desktop-hidden="true"][data-desktop-floating="true"] .prompt-settings:not(.prompt-settings-new-room) {
  width: auto;
  flex: 1 1 0;
  min-width: 0;
  overflow: hidden;
}
.terminal-os .prompt-bar[data-desktop-hidden="true"][data-desktop-floating="true"] .prompt-settings:not(.prompt-settings-new-room) .prompt-settings-full {
  position: static !important;
  visibility: visible !important;
  pointer-events: auto !important;
  display: flex !important;
  flex-wrap: nowrap;
  align-items: center;
  gap: var(--size-4);
  width: auto;
  max-width: 100%;
  min-width: 0;
}
.terminal-os .prompt-bar[data-desktop-hidden="true"][data-desktop-floating="true"] .prompt-settings:not(.prompt-settings-new-room) .prompt-settings-collapsed {
  display: none !important;
}
.terminal-os .prompt-bar[data-desktop-hidden="true"][data-desktop-floating="true"] .prompt-settings:not(.prompt-settings-new-room) .prompt-setting {
  padding: 0 var(--size-4);
  gap: var(--size-4);
}
.terminal-os .prompt-bar[data-desktop-hidden="true"][data-desktop-floating="true"] .prompt-settings:not(.prompt-settings-new-room) .prompt-setting-model {
  flex: 0 1 auto;
  min-width: 0;
  max-width: 100%;
  overflow: hidden;
}
.terminal-os .prompt-bar[data-desktop-hidden="true"][data-desktop-floating="true"] .prompt-settings:not(.prompt-settings-new-room) .prompt-setting-model > span {
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
  min-width: 0;
}
.terminal-os .prompt-bar[data-desktop-hidden="true"][data-desktop-floating="true"] .prompt-settings:not(.prompt-settings-new-room) .prompt-setting-effort {
  flex: 0 0 auto;
  max-width: none;
}
.terminal-os .prompt-bar[data-desktop-hidden="true"][data-desktop-floating="true"] :is(.prompt-setting-account, .prompt-setting-worktree, .prompt-workspace-slot, .prompt-setting-permission, .prompt-setting-mode, .prompt-setting-access, .prompt-setting-substitutes) {
  display: none !important;
}
/* Machine name only when the floating prompt is wide enough to show it whole. */
.terminal-os .prompt-bar[data-desktop-hidden="true"][data-desktop-floating="true"][data-desktop-floating-wide="false"] .prompt-setting-kernel {
  display: none !important;
}
.terminal-os .prompt-bar[data-desktop-hidden="true"][data-desktop-floating="true"][data-desktop-floating-wide="true"] .prompt-setting-kernel {
  flex: 0 1 auto;
  max-width: 9em;
  overflow: hidden;
}
/* Hide idle read-aloud and live-talk buttons when narrow; keep read-aloud visible whenever unmuted or speaking. */
.terminal-os .prompt-bar[data-desktop-hidden="true"][data-desktop-floating="true"][data-desktop-floating-wide="false"] .prompt-toolbar > [data-action="toggle-mute"].muted:not([data-speaking="true"]),
.terminal-os .prompt-bar[data-desktop-hidden="true"][data-desktop-floating="true"][data-desktop-floating-wide="false"] .prompt-toolbar > [data-action="toggle-voice-conversation"]:not(.active) {
  display: none;
}
@media (prefers-reduced-motion: reduce) {
  .terminal-os .prompt-bar .prompt-hide-toggle,
  .terminal-os .prompt-restore-toggle {
    transition: none;
  }
}
`
