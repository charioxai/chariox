// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Top-of-screen notification banner styles (Row 1226 / plan §17.5).
// Lazy-injected when a banner mounts; uses only registered design tokens so light/dark and DPR 1/2 stay crisp.
export const notificationBannerStyles = `
@keyframes notification-banner-slide-in {
  from { opacity: 0; transform: translate3d(0, calc(var(--px) * -18), 0); }
  to { opacity: 1; transform: translate3d(0, 0, 0); }
}
@keyframes notification-banner-slide-out {
  to { opacity: 0; transform: translate3d(0, calc(var(--px) * -18), 0); }
}
.terminal-os .notification-banner-layer {
  position: fixed;
  z-index: var(--z-toast);
  top: calc(var(--system-row-h) + var(--density-gap) * 1.25);
  right: calc(var(--density-gap) * 1.5);
  left: auto;
  width: min(calc(var(--px) * 392), calc(100vw - var(--density-gap) * 3));
  pointer-events: none;
  animation: notification-banner-slide-in var(--move-duration, calc(var(--ms) * 180)) cubic-bezier(0.2, 0.8, 0.2, 1) both;
}
.terminal-os .shell > .notification-banner-layer {
  position: absolute;
  width: min(calc(var(--px) * 392), calc(100% - var(--density-gap) * 3));
}
.terminal-os .notification-banner-layer[data-compact="true"] {
  top: calc(max(var(--phone-status-height, 0px), env(safe-area-inset-top, 0px)) + var(--system-row-h, 0px) + var(--density-gap));
  left: var(--density-gap);
  right: var(--density-gap);
  width: min(calc(var(--px) * 392), calc(100% - var(--density-gap) * 2));
  margin-inline: auto;
  animation: notification-banner-slide-in var(--move-duration, calc(var(--ms) * 180)) cubic-bezier(0.2, 0.8, 0.2, 1) both;
}
.terminal-os .notification-banner {
  pointer-events: auto;
  display: grid;
  grid-template-columns: minmax(0, 1fr) auto;
  align-items: start;
  gap: var(--density-gap);
  padding: calc(var(--density-gap) * 1.25) calc(var(--density-gap) * 1.5);
  border: var(--rule);
  border-color: color-mix(in srgb, var(--line) 82%, var(--ink));
  border-radius: calc(var(--density-radius) * 1.25);
  background: var(--paper);
  color: var(--ink);
  box-shadow: var(--window-shadow) !important;
}
.terminal-os .notification-banner-body {
  display: grid;
  grid-template-columns: auto minmax(0, 1fr);
  align-items: start;
  gap: calc(var(--density-gap) * 1.25);
  min-width: 0;
  padding: 0;
  border: 0;
  background: transparent;
  color: inherit;
  font: inherit;
  text-align: left;
  cursor: var(--cursor-pointer);
}
.terminal-os .notification-banner-body:focus-visible {
  outline: calc(var(--px) * 2) solid var(--accent);
  outline-offset: calc(var(--px) * 2);
  border-radius: calc(var(--density-radius) * 0.75);
}
.terminal-os .notification-banner-icon {
  width: calc(var(--px) * 32);
  height: calc(var(--px) * 32);
  display: grid;
  place-items: center;
  border: var(--rule);
  border-radius: calc(var(--density-radius) * 0.85);
  background: var(--panel);
  color: var(--ink);
  flex: 0 0 auto;
  overflow: hidden;
}
.terminal-os .notification-banner-app-icon {
  width: 100%;
  height: 100%;
  object-fit: cover;
  display: block;
}
.terminal-os .notification-banner-app-icon.app-icon-monochrome {
  width: 72%;
  height: 72%;
}
.terminal-os .notification-banner-copy {
  display: grid;
  gap: calc(var(--px) * 2);
  min-width: 0;
}
.terminal-os .notification-banner-origin {
  display: flex;
  flex-wrap: wrap;
  align-items: baseline;
  column-gap: calc(var(--density-gap) * 1.2);
  row-gap: calc(var(--px) * 1);
  min-width: 0;
  overflow: hidden;
  line-height: 1.25;
}
.terminal-os .notification-banner-sender {
  color: var(--ink);
  font-weight: 600;
  flex: 0 0 auto;
  max-width: 100%;
  overflow-wrap: anywhere;
}
.terminal-os .notification-banner-machine {
  position: relative;
  color: var(--muted);
  flex: 0 1 auto;
  min-width: 0;
  max-width: 100%;
}
.terminal-os .notification-banner-machine > span {
  display: block;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
/* The dot stands in the gap before the name, so it is outside the line when the name begins one. */
.terminal-os .notification-banner-machine::before {
  content: "·" / "";
  position: absolute;
  right: 100%;
  width: calc(var(--density-gap) * 1.2);
  text-align: center;
}
.terminal-os .notification-banner-answers {
  grid-column: 1 / -1;
  display: flex;
  gap: calc(var(--density-gap) * 0.75);
}
/* The answers look as they do on the card in the notification center. */
.terminal-os .notification-banner .work-icon-action.work-choice {
  display: inline-flex;
  align-items: center;
  justify-content: center;
  width: auto;
  height: var(--density-row-compact);
  padding: 0 calc(var(--density-pad-inline) + var(--density-pad-block) / 4);
  border-radius: calc(var(--density-radius) * 0.75);
}
.terminal-os .notification-banner .work-icon-action.work-choice.primary {
  border-color: var(--ink);
  background: var(--ink);
  color: var(--paper);
}
.terminal-os .notification-banner .work-icon-action.work-choice.primary:is(:hover, :focus-visible) {
  background: color-mix(in srgb, var(--ink) 85%, var(--paper));
  color: var(--paper);
  opacity: 1;
}
.terminal-os .notification-banner-layer[data-compact="true"] .work-icon-action.work-choice {
  min-height: var(--touch-target);
  flex: 1 1 0;
}
.terminal-os .notification-banner-title {
  color: var(--ink);
  font-weight: 600;
  line-height: 1.3;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.terminal-os .notification-banner-preview {
  color: var(--muted);
  line-height: 1.35;
  display: -webkit-box;
  -webkit-box-orient: vertical;
  -webkit-line-clamp: 2;
  overflow: hidden;
}
.terminal-os .notification-banner-close {
  width: var(--density-row-compact);
  height: var(--density-row-compact);
  min-width: var(--density-row-compact);
  display: grid;
  place-items: center;
  padding: 0;
  border: var(--rule);
  border-color: transparent;
  border-radius: calc(var(--density-radius) * 0.75);
  background: transparent;
  color: var(--muted);
  cursor: var(--cursor-pointer);
}
.terminal-os .notification-banner-layer[data-compact="true"] .notification-banner-close {
  width: var(--touch-target);
  height: var(--touch-target);
  min-width: var(--touch-target);
}
.terminal-os .notification-banner-close:hover,
.terminal-os .notification-banner-close:focus-visible {
  background: var(--surface-hover);
  color: var(--ink);
  outline: 0;
}
.terminal-os .notification-banner-layer[data-leaving] {
  pointer-events: none;
  animation: notification-banner-slide-out var(--move-duration, calc(var(--ms) * 180)) cubic-bezier(0.3, 0.2, 0.6, 0.9) both;
}
.terminal-os .notification-banner-layer[data-leaving] .notification-banner {
  pointer-events: none;
}
@media (prefers-reduced-motion: reduce) {
  .terminal-os .notification-banner-layer,
  .terminal-os .notification-banner-layer:is([data-compact="true"], [data-leaving]) {
    animation: none;
  }
}
`
