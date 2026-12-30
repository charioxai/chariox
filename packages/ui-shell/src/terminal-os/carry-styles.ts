// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Carried agent token and floating panel rules: loaded lazily with carry-pane.tsx on the first carry.
import { carryBatteryModeStyles } from "./battery-mode.js"
import { hiddenAreas } from "./hidden-animation-styles.js"

export const carryStyles = `
.terminal-os .carry-layer {
  position: fixed;
  /* 500: above the dock (150), its edge (160) and the agents panel (140) the agent is carried across; its options menus sit at 510/520. */
  z-index: calc(var(--z-toast) * 5);
  inset: 0;
  pointer-events: none;
}

.terminal-os .carry-token {
  position: fixed;
  display: grid;
  width: calc(var(--top-h) + var(--density-pad-block) / 2);
  height: calc(var(--top-h) + var(--density-pad-block) / 2);
  place-items: center;
  border: var(--rule);
  border-color: color-mix(in srgb, var(--ink) 34%, var(--line));
  border-radius: 50%;
  background: color-mix(in srgb, var(--panel) 88%, transparent);
  box-shadow: var(--window-shadow);
  backdrop-filter: blur(calc(var(--density-gap) * 2));
  transform: translateZ(0);
  transition: left calc(var(--desk-slide-duration) / 6) linear, top calc(var(--desk-slide-duration) / 6) linear, box-shadow calc(var(--desk-slide-duration) / 2) ease;
  pointer-events: auto;
  cursor: var(--cursor-pointer);
}

.terminal-os .carry-token::before {
  position: absolute;
  display: none;
  width: calc(var(--density-row) + var(--ui-text));
  height: calc(var(--density-row) + var(--ui-text));
  border: var(--rule);
  border-color: color-mix(in srgb, var(--accent) 24%, transparent);
  border-radius: 50%;
  content: "";
}

.terminal-os .carry-token.working::before {
  display: block;
  border-top-color: var(--accent);
  animation: room-card-spin calc(var(--desk-slide-duration) * 5.4) linear infinite;
}

.terminal-os .carry-token .provider-icon {
  width: var(--nav-icon-size);
  height: var(--nav-icon-size);
}

.terminal-os .carry-token-tail {
  position: absolute;
  top: calc(var(--density-row) + var(--ui-text));
  left: 50%;
  padding: calc(var(--density-pad-block) / 2) var(--tooltip-offset);
  border-radius: var(--density-pad-block);
  background: color-mix(in srgb, var(--ink) 78%, transparent);
  color: var(--paper);
  line-height: 1;
  opacity: .76;
  transform: translateX(-50%);
  transition: opacity calc(var(--desk-slide-duration) / 2) ease;
  white-space: nowrap;
}

.terminal-os .carry-token-close {
  position: absolute;
  top: calc(var(--tooltip-offset) * -1);
  right: calc(var(--tooltip-offset) * -1);
  display: grid;
  width: var(--nav-compact-icon-size);
  height: var(--nav-compact-icon-size);
  place-items: center;
  padding: 0;
  border: var(--rule);
  border-radius: 50%;
  background: var(--panel);
  color: var(--muted);
  opacity: 0;
  transition: opacity calc(var(--desk-slide-duration) / 2) ease;
  cursor: var(--cursor-pointer);
}
.terminal-os .carry-token-close .icon { width: var(--density-gap); height: var(--density-gap); }
.terminal-os .carry-token:hover .carry-token-close, .terminal-os .carry-token:focus-within .carry-token-close { opacity: 1; }

.terminal-os .carry-panel {
  position: fixed;
  display: grid;
  container-name: agent-pane;
  container-type: inline-size;
  min-width: min(var(--workflow-settings-width), calc(100vw - var(--density-gap) * 2.5));
  max-height: calc(100vh - var(--density-gap) * 2.5);
  min-height: min(var(--room-panel-w), calc(100vh - var(--density-gap) * 2.5));
  grid-template-rows: auto minmax(0, 1fr) auto;
  overflow: hidden;
  border: var(--rule);
  border-color: color-mix(in srgb, var(--ink) 42%, var(--line));
  border-radius: var(--agent-pane-radius);
  background: color-mix(in srgb, var(--panel) 92%, transparent);
  box-shadow: var(--window-shadow);
  backdrop-filter: blur(calc(var(--density-gap) * 3)) saturate(1.15);
  pointer-events: auto;
}

.terminal-os .carry-panel.entering {
  animation: carry-panel-arrive calc(var(--desk-slide-duration) * 0.6) cubic-bezier(.2, .75, .2, 1) both;
}

.terminal-os .carry-panel.dragging {
  opacity: .78;
  box-shadow: var(--window-shadow);
  transform: scale(1.006);
}

.terminal-os .carry-panel.resizing {
  animation: none;
  user-select: none;
}

.terminal-os .carry-panel.maximized {
  border-radius: 0;
  animation: none;
}

.terminal-os .carry-resize-handle {
  /* 30, over the carried panel's own content. */
  z-index: calc(var(--z-dropdown) + var(--z-sidebar));
}

@keyframes carry-panel-arrive {
  from { opacity: 0; transform: scale(.96) translateY(var(--tooltip-offset)); }
}

${hiddenAreas} .carry-token.working::before { animation-play-state: paused !important; }
@media (max-width: 700px) {
  .terminal-os[data-look] .carry-token { backdrop-filter: none; -webkit-backdrop-filter: none; }
  .terminal-os .carry-token.working::before { will-change: transform; }
  .terminal-os .carry-panel .carry-panel-head { height: auto; min-height: calc(var(--touch-target) + var(--density-pad-block)); }
  .terminal-os .carry-panel .carry-panel-head button { width: auto; height: auto; min-width: var(--touch-target); min-height: var(--touch-target); }
}
${carryBatteryModeStyles.trim()}
`
