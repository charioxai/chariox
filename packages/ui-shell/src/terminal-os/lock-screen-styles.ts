// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { phoneMediaQuery } from "@chariox/terminal-os-model"
import { phoneTypeScale } from "./phone-type-styles.js"

// Styles for the iOS-style phone & desktop-preview lock screen (Row 1156).
// Lazy-loaded with lock-screen.tsx so the shell's initial bundle stays unchanged.
export const lockScreenStyles = `
.terminal-os .device-lock-screen {
  position: fixed;
  inset: 0;
  z-index: var(--z-lock);
  display: flex;
  flex-direction: column;
  align-items: center;
  justify-content: space-between;
  box-sizing: border-box;
  width: 100%;
  height: 100%;
  padding: calc(var(--density-gap) * 2.5 + env(safe-area-inset-top)) calc(var(--density-gap) * 2.5) calc(var(--density-gap) * 2 + env(safe-area-inset-bottom));
  /* Only the landscape is visible through the frost, even while it loads. */
  background: var(--wall), var(--paper);
  --muted: var(--glass-secondary);
  color: var(--ink);
  overflow-y: auto;
  overscroll-behavior: contain;
  user-select: none;
  touch-action: pan-y;
}
/* It takes the focus as a whole and fills the display: a ring around it says nothing and would draw a line under the status bar. */
.terminal-os .device-lock-screen:focus-visible {
  outline: 0;
}
/* The cover handles swipe-to-unlock directly so horizontal pan never cancels a sideways-starting swipe; only the list pans vertically. */
.terminal-os .device-lock-screen[data-lock-stage="cover"] {
  touch-action: none;
}
.terminal-os .device-lock-screen[data-screen-blanked="true"] {
  background: black;
  overflow: hidden;
  padding: 0;
  contain: strict;
}
.terminal-os .device-lock-screen[data-screen-blanked="true"]::before {
  display: none;
}
/* The veil is for the wallpaper. It starts below the phone's status bar, whose clock and battery it would cover. */
.terminal-os .device-lock-screen::before {
  content: "";
  position: fixed;
  inset: var(--phone-status-height, 0px) 0 0;
  pointer-events: none;
  background: linear-gradient(var(--body-glass), transparent 38%, var(--body-glass));
}
.terminal-os .device-lock-screen[data-lock-talk-shown="true"]::before,
.terminal-os .device-lock-screen[data-lock-stage="pin"]::before,
.terminal-os .device-lock-screen[data-lock-stage="emergency"]::before {
  /* The words are read on the same ground as the passcode page, whatever the wallpaper shows there. */
  background: var(--body-glass);
  backdrop-filter: var(--frost);
  -webkit-backdrop-filter: var(--frost);
}
.terminal-os .device-lock-screen > * {
  position: relative;
  z-index: var(--z-raised);
}

.terminal-os .device-lock-cover {
  width: min(100%, calc(var(--px) * 390));
  flex: 1 1 auto;
  display: flex;
  flex-direction: column;
  align-items: center;
  justify-content: space-between;
  gap: calc(var(--density-gap) * 2.5);
  min-height: 0;
}

.terminal-os .device-lock-hero {
  width: 100%;
  display: grid;
  justify-items: center;
  gap: calc(var(--px) * 6);
  padding-top: calc(var(--density-gap) * 3.5);
  text-align: center;
}
.terminal-os .device-lock-glyph {
  width: calc(var(--px) * 30);
  height: calc(var(--px) * 30);
  display: grid;
  place-items: center;
  border-radius: 50%;
  background: var(--card-glass);
  backdrop-filter: var(--frost);
  -webkit-backdrop-filter: var(--frost);
  border: var(--rule);
  color: var(--ink);
  margin-bottom: calc(var(--px) * 2);
}
.terminal-os .device-lock-screen.device-lock-screen .device-lock-date {
  font-size: var(--display-sm) !important;
  font-weight: 500;
  line-height: 1.25;
  color: var(--ink);
  opacity: 0.88;
  letter-spacing: -0.01em;
}
.terminal-os .device-lock-screen.device-lock-screen .device-lock-time {
  margin: 0;
  font-size: var(--display-xl) !important;
  font-weight: 600;
  line-height: 0.96;
  letter-spacing: -0.03em;
  font-variant-numeric: tabular-nums;
  color: var(--ink);
}

.terminal-os .device-lock-notifications,
.terminal-os .device-lock-notifications-spacer {
  width: 100%;
  margin-top: auto;
  min-height: 0;
}
.terminal-os .device-lock-notifications {
  overflow-y: auto;
  touch-action: pan-y;
  display: flex;
  flex-direction: column;
  gap: calc(var(--density-gap) * 1.125);
  width: calc(100% + var(--px) * 28);
  margin-inline: calc(var(--px) * -14);
  padding: calc(var(--px) * 12) calc(var(--px) * 14);
  box-sizing: border-box;
}
.terminal-os .device-lock-notif-stack {
  position: relative;
  width: 100%;
  margin-top: auto;
  display: flex;
  flex-direction: column;
  gap: calc(var(--density-gap) * 1.125);
}
.terminal-os .device-lock-notif-stack[data-lock-notif-stack="collapsed"] {
  padding-bottom: calc(var(--px) * 14);
}
.terminal-os .device-lock-notif-peek {
  position: absolute;
  left: 50%;
  transform: translateX(-50%);
  pointer-events: none;
  border-radius: calc(var(--px) * 18);
  background: color-mix(in srgb, var(--pane-surface) 88%, var(--paper));
  border: var(--rule);
}
.terminal-os .device-lock-notif-peek-1 {
  bottom: calc(var(--px) * 6);
  width: calc(100% - var(--px) * 18);
  height: calc(var(--px) * 26);
  opacity: 0.78;
}
.terminal-os .device-lock-notif-peek-2 {
  bottom: 0;
  width: calc(100% - var(--px) * 36);
  height: calc(var(--px) * 22);
  opacity: 0.48;
}
.terminal-os .device-lock-notif-stack-top {
  position: relative;
}
.terminal-os .device-lock-notif-stack-head {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: var(--density-gap);
  padding: 0 calc(var(--px) * 4);
}
.terminal-os .device-lock-notif-stack-heading {
  font-weight: 600;
  color: var(--ink);
}
.terminal-os .device-lock-notif-collapse {
  appearance: none;
  min-height: calc(var(--px) * 44);
  padding: 0 calc(var(--density-gap) * 1.5);
  border-radius: calc(var(--px) * 999);
  border: var(--rule);
  background: color-mix(in srgb, var(--frame-surface) 88%, var(--paper));
  color: var(--ink);
  font-weight: 600;
  cursor: var(--cursor-pointer);
  display: inline-flex;
  align-items: center;
  justify-content: center;
}
.terminal-os .device-lock-notif-card {
  appearance: none;
  width: 100%;
  min-height: calc(var(--px) * 60);
  flex-shrink: 0;
  display: flex;
  align-items: center;
  gap: calc(var(--density-gap) * 1.5);
  padding: calc(var(--density-gap) * 1.35) calc(var(--density-gap) * 1.75);
  border-radius: var(--pane-curve);
  corner-shape: var(--cut, round);
  background: var(--card-glass);
  backdrop-filter: var(--frost);
  -webkit-backdrop-filter: var(--frost);
  border: var(--rule);
  box-shadow: var(--glass-menu-shadow);
  color: var(--ink);
  text-align: left;
  cursor: var(--cursor-pointer);
  transition: transform calc(var(--ms) * 120) ease;
}
.terminal-os .device-lock-notif-card:active {
  transform: scale(0.985);
}
@media (prefers-reduced-motion: reduce) {
  .terminal-os .device-lock-notif-card {
    transition: none;
  }
  .terminal-os .device-lock-notif-card:active {
    transform: none;
  }
}
.terminal-os .device-lock-notif-icon {
  flex: none;
  width: calc(var(--px) * 36);
  height: calc(var(--px) * 36);
  border-radius: calc(var(--px) * 10);
  display: grid;
  place-items: center;
  background: var(--card-glass);
  border: var(--rule);
  color: var(--ink);
}
.terminal-os .device-lock-notif-body {
  min-width: 0;
  flex: 1 1 auto;
  display: grid;
  gap: calc(var(--px) * 2);
}
.terminal-os .device-lock-notif-title {
  display: flex;
  align-items: baseline;
  justify-content: space-between;
  gap: var(--density-gap);
  min-width: 0;
  font-weight: 600;
  color: var(--ink);
}
.terminal-os .device-lock-notif-origin-name {
  min-width: 0;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.terminal-os .device-lock-notif-time {
  flex: none;
  font-weight: 500;
  color: var(--muted);
  font-variant-numeric: tabular-nums;
}
.terminal-os .device-lock-notif-sub {
  color: var(--muted);
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.terminal-os .device-lock-cover-bottom {
  width: 100%;
  display: grid;
  gap: calc(var(--density-gap) * 1.5);
  justify-items: center;
  flex-shrink: 0;
}
.terminal-os .device-lock-sound,
.terminal-os .device-lock-sound:active {
  box-sizing: border-box;
  cursor: var(--cursor-default);
  transform: none;
}
/* As far below the notifications as they are from each other: less the cover's gap and the list's own padding. */
.terminal-os .device-lock-notifications + .device-lock-cover-bottom .device-lock-sound {
  margin-top: calc(var(--density-gap) * -1.375 - var(--px) * 12);
}
.terminal-os .device-lock-sound-button {
  flex: none;
}
.terminal-os .device-lock-shortcuts {
  width: 100%;
  display: grid;
  grid-template-columns: calc(var(--px) * 50) minmax(0, 1fr) calc(var(--px) * 50);
  align-items: center;
  justify-items: center;
  gap: var(--density-gap);
  padding-inline: var(--density-gap);
  box-sizing: border-box;
}
.terminal-os .device-lock-shortcut-slot {
  width: calc(var(--px) * 50);
  height: calc(var(--px) * 50);
}
.terminal-os .device-lock-screen.device-lock-screen .device-lock-shortcut {
  width: calc(var(--px) * 50);
  height: calc(var(--px) * 50);
  min-width: calc(var(--px) * 50);
  min-height: calc(var(--px) * 50);
  padding: 0;
  border-radius: 50%;
  display: grid;
  place-items: center;
  background: var(--card-glass);
  backdrop-filter: var(--frost);
  -webkit-backdrop-filter: var(--frost);
  border: var(--rule);
  box-shadow: var(--glass-menu-shadow);
  color: var(--ink);
}
.terminal-os .device-lock-screen.device-lock-screen .device-lock-shortcut-left {
  justify-self: start;
}
.terminal-os .device-lock-screen.device-lock-screen .device-lock-shortcut-right {
  justify-self: end;
}
.terminal-os .device-lock-screen.device-lock-screen .device-lock-shortcut-pill {
  width: auto;
  height: calc(var(--px) * 44);
  min-height: calc(var(--px) * 44);
  padding: 0 calc(var(--density-gap) * 2);
  border-radius: calc(var(--px) * 999);
  display: inline-flex;
  align-items: center;
  justify-content: center;
  gap: var(--density-gap);
  background: var(--card-glass);
  backdrop-filter: var(--frost);
  -webkit-backdrop-filter: var(--frost);
  border: var(--rule);
  box-shadow: var(--glass-menu-shadow);
  color: var(--ink);
  font-weight: 600;
}
.terminal-os .device-lock-screen.device-lock-screen .device-lock-swipe-cue {
  appearance: none;
  border: 0;
  background: transparent;
  padding: calc(var(--density-gap) * 0.75) calc(var(--density-gap) * 2) calc(var(--px) * 4);
  min-height: calc(var(--px) * 44);
  display: grid;
  justify-items: center;
  gap: calc(var(--px) * 8);
  color: var(--ink);
  font-weight: 600;
  cursor: var(--cursor-pointer);
}
.terminal-os .device-lock-home-bar {
  width: calc(var(--px) * 134);
  height: calc(var(--px) * 5);
  border-radius: calc(var(--px) * 999);
  background: color-mix(in srgb, var(--ink) 72%, transparent);
}

/* After a double press of the power key: that the phone is locked, who listens, the words, nothing else of the phone. */
.terminal-os .device-lock-talk {
  width: 100%;
  flex: 1 1 auto;
  min-height: 0;
  display: grid;
  grid-template-rows: auto auto auto auto auto minmax(0, 1fr) auto;
  justify-items: center;
  gap: var(--density-gap);
  text-align: center;
}
.terminal-os .device-lock-talk-top {
  display: flex;
  align-items: center;
  gap: var(--density-gap);
  margin-bottom: calc(var(--density-gap) * 3);
}
.terminal-os .device-lock-talk-top .device-lock-glyph {
  margin: 0;
}
.terminal-os .device-lock-screen.device-lock-screen :is(.device-lock-talk-time, .device-lock-talk-agent, .device-lock-talk-words) {
  font-size: ${phoneTypeScale.title} !important;
}
.terminal-os .device-lock-talk-time {
  font-weight: 600;
  font-variant-numeric: tabular-nums;
}
.terminal-os .device-lock-screen .device-lock-talk-mic {
  width: calc(var(--px) * 84);
  height: calc(var(--px) * 84);
  display: grid;
  place-items: center;
  padding: 0;
  border-radius: 50%;
  background: var(--card-glass);
  border: var(--rule);
  color: var(--ink);
  touch-action: pan-x pan-y;
}
.terminal-os .device-lock-screen .device-lock-talk-mic:enabled {
  background: var(--ink);
  color: var(--paper);
  cursor: var(--cursor-pointer);
}
.terminal-os .device-lock-screen .device-lock-talk-mic:enabled:active {
  background: color-mix(in srgb, var(--ink) 72%, var(--paper));
}
.terminal-os .device-lock-screen.device-lock-screen .device-lock-talk-agent {
  margin: 0;
  max-width: 100%;
  font-weight: 600;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.terminal-os .device-lock-screen .device-lock-talk-meta {
  margin: calc(var(--px) * -10) 0 0;
  max-width: 100%;
  min-width: 0;
  display: inline-flex;
  align-items: center;
  justify-content: center;
  gap: calc(var(--px) * 5);
  color: var(--muted);
}
.terminal-os .device-lock-screen .device-lock-talk-room {
  flex: 0 10000 auto;
  min-width: 0;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.terminal-os .device-lock-screen .device-lock-talk-machine {
  flex: 0 0 auto;
  white-space: nowrap;
}
.terminal-os .device-lock-screen .device-lock-talk-sep {
  flex: 0 0 auto;
  color: var(--muted);
}
.terminal-os .device-lock-screen .device-lock-talk-target {
  margin: calc(var(--density-gap) * 0.5) 0 0;
  max-width: 100%;
  min-width: 0;
  display: flex;
  flex-direction: column;
  align-items: center;
  gap: calc(var(--px) * 2);
  color: var(--muted);
}
.terminal-os .device-lock-screen .device-lock-talk-target-name {
  max-width: 100%;
  color: var(--ink);
  font-weight: 600;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.terminal-os .device-lock-screen .device-lock-talk-target-sub {
  max-width: 100%;
  min-width: 0;
  display: inline-flex;
  align-items: center;
  justify-content: center;
  gap: calc(var(--px) * 5);
}
.terminal-os .device-lock-screen .device-lock-talk-target-room {
  flex: 0 10000 auto;
  min-width: 0;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.terminal-os .device-lock-screen .device-lock-talk-target-machine {
  flex: 0 0 auto;
  white-space: nowrap;
}
.terminal-os .device-lock-talk-status,
.terminal-os .device-lock-talk-words {
  margin: 0;
  max-width: 100%;
  overflow-wrap: anywhere;
}
.terminal-os .device-lock-screen .device-lock-talk-status {
  color: var(--ink);
  min-height: calc(var(--ui-text) * 3);
  font-weight: 600;
}
.terminal-os .device-lock-talk-level {
  display: flex;
  height: calc(var(--px) * 24);
}
.terminal-os .device-lock-talk-text {
  align-self: stretch;
  width: 100%;
  overflow-y: auto;
  touch-action: pan-y;
  display: grid;
  align-content: start;
  gap: calc(var(--density-gap) * 2);
}
.terminal-os .device-lock-screen .device-lock-talk-words {
  color: var(--ink);
  line-height: 1.4;
}
.terminal-os .device-lock-screen .device-lock-talk-text[data-has-answer] > [data-lock-talk-words] {
  color: var(--glass-secondary);
}
.terminal-os .device-lock-talk-hint {
  min-height: calc(var(--ui-text) * 1.5);
}
/* The PIN pad and the emergency dialer can be opened meanwhile: the phone still says that it records. Their own space
   above them stays until they close, so that nothing moves when the listening ends. */
.terminal-os .device-lock-screen[data-lock-talk-room="true"] {
  padding-top: calc(var(--density-gap) * 7.5 + env(safe-area-inset-top));
}
.terminal-os .device-lock-screen > .device-lock-talk-strip {
  position: absolute;
  inset-block-start: calc(var(--density-gap) * 2.5 + env(safe-area-inset-top));
  inset-inline: calc(var(--density-gap) * 2.5);
  display: flex;
  align-items: center;
  justify-content: center;
  gap: var(--density-gap);
  font-weight: 600;
}

/* Stage 2: iOS Passcode / PIN pad */
.terminal-os .device-lock-pin-panel {
  width: min(100%, calc(var(--px) * 340));
  flex: 1 1 auto;
  display: flex;
  flex-direction: column;
  align-items: center;
  justify-content: space-between;
  gap: calc(var(--density-gap) * 1.5);
  padding-block: calc(var(--density-gap) * 2) calc(var(--density-gap) * 0.5);
  text-align: center;
}
.terminal-os .device-lock-pin-head {
  display: grid;
  justify-items: center;
  gap: calc(var(--density-gap) * 1.25);
}
.terminal-os .device-lock-screen.device-lock-screen .device-lock-pin-title {
  margin: 0;
  font-size: var(--display-sm) !important;
  font-weight: 600;
  color: var(--ink);
}
.terminal-os .device-lock-dots {
  display: flex;
  gap: calc(var(--px) * 14);
  justify-content: center;
  align-items: center;
  min-height: calc(var(--px) * 22);
}
.terminal-os .device-lock-dot {
  width: calc(var(--px) * 12);
  height: calc(var(--px) * 12);
  border-radius: 50%;
  border: calc(var(--px) * 1.5) solid color-mix(in srgb, var(--ink) 68%, transparent);
  background: transparent;
  transition: background-color calc(var(--ms) * 120) ease, border-color calc(var(--ms) * 120) ease;
}
.terminal-os .device-lock-dot.filled {
  background: var(--ink);
  border-color: var(--ink);
}
.terminal-os .device-lock-notice {
  margin: 0;
  min-height: calc(var(--ui-text) * 2.6);
  color: var(--muted);
  display: grid;
  place-items: center;
  max-width: 100%;
  overflow-wrap: anywhere;
  font-weight: 500;
}
.terminal-os .device-lock-notice.is-error {
  color: var(--glass-danger);
}
.terminal-os .device-lock-form {
  width: 100%;
  display: grid;
  gap: calc(var(--density-gap) * 1.5);
  justify-items: center;
}
.terminal-os .device-lock-pin-footer {
  width: 100%;
  max-width: calc(var(--px) * 280);
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: var(--density-gap);
}
.terminal-os .device-lock-screen.device-lock-screen .device-lock-text-btn {
  appearance: none;
  border: 0;
  background: transparent;
  min-height: calc(var(--px) * 44);
  padding: 0 var(--density-gap);
  color: var(--ink);
  font-weight: 600;
  cursor: var(--cursor-pointer);
}

/* Stage 3: Emergency Call Dialer */
.terminal-os .device-lock-emergency {
  width: min(100%, calc(var(--px) * 340));
  flex: 1 1 auto;
  display: flex;
  flex-direction: column;
  align-items: center;
  justify-content: space-between;
  gap: calc(var(--density-gap) * 1.5);
  padding-block: calc(var(--density-gap) * 1.5) calc(var(--density-gap) * 0.5);
  text-align: center;
}
.terminal-os .device-lock-emergency-head {
  width: 100%;
  display: grid;
  justify-items: center;
  gap: calc(var(--density-gap) * 0.75);
}
.terminal-os .device-lock-screen.device-lock-screen .device-lock-emergency-number {
  margin: 0;
  min-height: calc(var(--px) * 40);
  font-size: var(--display-lg) !important;
  font-weight: 600;
  font-variant-numeric: tabular-nums;
  letter-spacing: 0.04em;
  color: var(--ink);
}
.terminal-os .device-lock-emergency-pills {
  display: flex;
  align-items: center;
  justify-content: center;
  gap: var(--density-gap);
}
.terminal-os .device-lock-screen.device-lock-screen .device-lock-emergency-pill {
  min-height: var(--touch-target);
  min-width: var(--touch-target);
  padding: 0 calc(var(--density-gap) * 1.75);
  border-radius: calc(var(--px) * 999);
  background: var(--card-glass);
  border: var(--rule);
  color: var(--ink);
  font-weight: 600;
}
.terminal-os .device-lock-emergency-controls {
  display: grid;
  grid-template-columns: calc(var(--px) * 72) calc(var(--px) * 72) calc(var(--px) * 72);
  align-items: center;
  justify-items: center;
  justify-content: center;
  gap: calc(var(--px) * 20);
}
.terminal-os .device-lock-screen.device-lock-screen .device-lock-emergency-controls .device-lock-key-action.device-lock-key-action {
  width: calc(var(--px) * 68);
  height: calc(var(--px) * 68);
  min-width: var(--touch-target);
  min-height: var(--touch-target);
  padding: 0;
  border: 0;
  border-radius: 50%;
  background: transparent;
  box-shadow: none;
  color: var(--ink);
  display: grid;
  place-items: center;
  font-weight: 600;
}
.terminal-os .device-lock-screen.device-lock-screen .device-lock-call-btn {
  grid-column: 2;
  width: calc(var(--px) * 68);
  height: calc(var(--px) * 68);
  min-width: calc(var(--px) * 68);
  min-height: calc(var(--px) * 68);
  padding: 0;
  border-radius: 50%;
  display: grid;
  place-items: center;
}
.terminal-os .device-lock-screen.device-lock-screen .device-lock-call-btn.button-success.button-success[data-solid="true"] {
  background: var(--call-accept-fill);
  color: var(--call-action-label);
}
.terminal-os .device-lock-screen.device-lock-screen .device-lock-call-btn.button-danger.button-danger[data-solid="true"] {
  background: var(--call-decline-fill);
  color: var(--call-action-label);
}
.terminal-os .device-lock-shell-only {
  width: 100%;
  padding: calc(var(--density-gap) * 1.5);
  border: var(--rule);
  border-radius: calc(var(--px) * 16);
  background: var(--card-glass);
  backdrop-filter: var(--frost);
  -webkit-backdrop-filter: var(--frost);
  color: var(--ink);
}
.terminal-os .phone-status-bar[data-locked="true"] {
  background: var(--card-glass);
  backdrop-filter: var(--frost);
  -webkit-backdrop-filter: var(--frost);
}
.terminal-os .phone-status-bar[data-screen-blanked="true"],
.terminal-os[data-lock-blanked="true"] > .phone-status-bar {
  background: black;
  backdrop-filter: none;
  -webkit-backdrop-filter: none;
  box-shadow: none !important;
}
.terminal-os[data-lock-blanked="true"] > .phone-status-bar > * {
  visibility: hidden;
}
.terminal-os[data-lock-blanked="true"] > .phone-home-edge {
  display: none !important;
}
@media ${phoneMediaQuery} {
  .terminal-os .device-lock-screen,
  .terminal-os .phone-status-bar[data-locked="true"] {
    --frost: none;
  }
  .terminal-os .device-lock-screen::before,
  .terminal-os .device-lock-screen[data-lock-talk-shown="true"]::before,
  .terminal-os .device-lock-screen[data-lock-stage="pin"]::before,
  .terminal-os .device-lock-screen[data-lock-stage="emergency"]::before,
  .terminal-os .device-lock-screen.device-lock-screen .device-lock-shortcut,
  .terminal-os .device-lock-screen.device-lock-screen .device-lock-shortcut-pill,
  .terminal-os .device-lock-screen *,
  .terminal-os .phone-status-bar[data-locked="true"] {
    backdrop-filter: none;
    -webkit-backdrop-filter: none;
  }
}
`
