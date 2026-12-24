// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { conversationMaterial } from "./caller-heading.js"
import { callAgentWhyStyles } from "./call-agent-why.js"
import { callVoiceFallbackStyles } from "./call-voice-fallback-banner.js"
import { communicationMaterial } from "../communication-material.js"

// The Phone window shares its Contacts tab with standalone Contacts.
export const phoneProgramStyles = `
${callVoiceFallbackStyles}
${callAgentWhyStyles}
.terminal-os .phone-window { position: relative; display: flex; flex-direction: column; height: 100%; min-height: 0; background: var(--paper); color: var(--ink); }
.terminal-os .phone-tab-badge { position: absolute; top: calc(var(--px) * -6); right: calc(var(--px) * -12); display: inline-grid; place-items: center; min-width: calc(var(--px) * 18); height: calc(var(--px) * 18); padding: 0 calc(var(--px) * 5); border-radius: calc(var(--px) * 999); background: color-mix(in srgb, var(--status-unread) 76%, var(--ink)); color: var(--paper); font-weight: 650; line-height: 1; font-variant-numeric: tabular-nums; }
:root[data-theme="dark"] .terminal-os .phone-tab-badge { background: var(--status-unread); color: var(--paper); }
.terminal-os .phone-error { display: flex; align-items: center; gap: var(--density-gap); margin: var(--density-gap) calc(var(--density-gap) * 2) 0; padding: var(--density-gap) calc(var(--px) * 12); border: var(--px) solid color-mix(in srgb, var(--danger) 36%, var(--line)); border-radius: var(--density-radius); background: color-mix(in srgb, var(--danger) 6%, var(--panel)); color: var(--danger); flex: none; }
.terminal-os .phone-error-text { flex: 1 1 auto; min-width: 0; }
.terminal-os .phone-error-action { flex: 0 0 auto; display: inline-flex; align-items: center; justify-content: center; min-height: calc(var(--px) * 30); padding: 0 calc(var(--px) * 12); border: 0; border-radius: calc(var(--px) * 999); background: var(--danger); color: var(--paper); font: inherit; font-weight: 600; cursor: var(--cursor-pointer); touch-action: manipulation; }
.terminal-os .phone-error-action:disabled { opacity: 0.6; }
.terminal-os .phone-error-dismiss { flex: 0 0 auto; display: inline-grid; place-items: center; width: calc(var(--px) * 24); height: calc(var(--px) * 24); padding: 0; border: 0; border-radius: var(--density-radius); background: transparent; color: inherit; cursor: var(--cursor-pointer); }
.terminal-os .phone-error-dismiss > .icon { width: calc(var(--px) * 14); height: calc(var(--px) * 14); }
.terminal-os .phone-body { flex: 1 1 auto; min-height: 0; overflow: auto; padding: calc(var(--density-gap) * 2) calc(var(--density-gap) * 2) calc(var(--px) * 116); scroll-padding-bottom: calc(var(--px) * 116); display: flex; flex-direction: column; align-items: center; }
.terminal-os .phone-body.phone-body-contacts { overflow: hidden; padding: 0; align-items: stretch; }
.terminal-os .phone-surface { width: 100%; max-width: calc(var(--px) * 420); display: grid; gap: calc(var(--density-gap) * 1.5); }
/* iOS floating liquid-glass bottom pill bar + detached Search button */
.terminal-os .phone-bottom-dock {
  position: absolute;
  left: 0;
  right: 0;
  bottom: calc(var(--px) * 12);
  z-index: var(--z-raised);
  display: flex;
  align-items: center;
  justify-content: center;
  gap: calc(var(--px) * 10);
  padding: 0 calc(var(--px) * 16);
  pointer-events: none;
}
.terminal-os .phone-body-contacts + .phone-bottom-dock,
.terminal-os .phone-body[data-phone-view="recent-detail"] + .phone-bottom-dock {
  position: static;
  flex: none;
  margin-block: calc(var(--px) * 8) calc(var(--px) * 12);
}
.terminal-os .phone-bottom-pill {
  pointer-events: auto;
  display: grid;
  grid-template-columns: repeat(3, minmax(0, 1fr));
  align-items: center;
  gap: calc(var(--px) * 2);
  flex: 1 1 auto;
  max-width: calc(var(--px) * 308);
  padding: calc(var(--px) * 4);
  border: var(--rule);
  border-radius: calc(var(--px) * 999);
  background: color-mix(in srgb, var(--paper) 82%, transparent);
  backdrop-filter: blur(calc(var(--px) * 18));
  box-shadow: var(--window-shadow);
}
:root[data-theme="dark"] .terminal-os .phone-bottom-pill {
  background: color-mix(in srgb, var(--panel) 84%, transparent);
  border-color: color-mix(in srgb, var(--line) 85%, var(--ink) 15%);
  box-shadow: var(--window-shadow);
}
.terminal-os .phone-pill-tab {
  display: grid;
  justify-items: center;
  align-content: center;
  gap: calc(var(--px) * 2);
  min-height: calc(var(--px) * 48);
  padding: calc(var(--px) * 4) calc(var(--px) * 8);
  border: 0;
  border-radius: calc(var(--px) * 999);
  background: transparent;
  color: var(--ink);
  cursor: var(--cursor-pointer);
}
.terminal-os .phone-pill-tab:hover:not(:disabled) {
  background: color-mix(in srgb, var(--surface-hover) 72%, transparent);
}
.terminal-os .phone-pill-tab[aria-selected="true"] {
  background: color-mix(in srgb, var(--surface-selected) 88%, var(--panel));
  color: var(--accent);
}
.terminal-os .phone-pill-tab:focus-visible,
.terminal-os .phone-bottom-search:focus-visible {
  outline: calc(var(--px) * 2) solid var(--pane-focus-border);
  outline-offset: var(--px);
}
.terminal-os .phone-pill-tab-icon {
  position: relative;
  display: inline-grid;
  place-items: center;
}
.terminal-os .phone-pill-tab-icon > .icon {
  width: calc(var(--px) * 20);
  height: calc(var(--px) * 20);
}
.terminal-os .phone-pill-tab-label {
  font-weight: 550;
  line-height: 1.1;
}
.terminal-os .phone-bottom-search {
  pointer-events: auto;
  display: inline-grid;
  place-items: center;
  width: calc(var(--px) * 56);
  height: calc(var(--px) * 56);
  padding: 0;
  border: var(--rule);
  border-radius: 50%;
  background: color-mix(in srgb, var(--paper) 82%, transparent);
  backdrop-filter: blur(calc(var(--px) * 18));
  color: var(--ink);
  box-shadow: var(--window-shadow);
  cursor: var(--cursor-pointer);
  flex: none;
}
:root[data-theme="dark"] .terminal-os .phone-bottom-search {
  background: color-mix(in srgb, var(--panel) 84%, transparent);
  border-color: color-mix(in srgb, var(--line) 85%, var(--ink) 15%);
  box-shadow: var(--window-shadow);
}
.terminal-os .phone-bottom-search[aria-pressed="true"] {
  color: var(--accent);
  background: color-mix(in srgb, var(--surface-selected) 90%, var(--panel));
}
.terminal-os .phone-bottom-search > .icon {
  width: calc(var(--px) * 22);
  height: calc(var(--px) * 22);
}
.terminal-os .phone-dial-display { display: grid; grid-template-columns: minmax(0, 1fr) auto; align-items: center; gap: var(--density-gap); padding: calc(var(--px) * 6) 0; border-bottom: var(--rule); }
.terminal-os .phone-dial-input { width: 100%; min-width: 0; border: 0; background: transparent; color: var(--ink); font: inherit; font-weight: 600; letter-spacing: .02em; font-variant-numeric: tabular-nums; outline: 0; }
.terminal-os .phone-dial-match { color: var(--muted); min-height: calc(var(--px) * 18); }
.terminal-os .phone-dial-actions { display: flex; justify-content: center; gap: calc(var(--px) * 10); padding-top: var(--density-pad-block); }
.terminal-os .shell .phone-dial-actions > button.button-success {
  width: calc(68 * var(--px)); height: calc(68 * var(--px)); padding: 0;
  display: grid; place-items: center; border-radius: 50%; corner-shape: round;
}
.terminal-os .shell .phone-dial-actions > button.button-success .icon { width: calc(30 * var(--px)); height: calc(30 * var(--px)); }
.terminal-os .phone-list-toolbar { display: flex; align-items: center; justify-content: space-between; gap: var(--density-gap); }
.terminal-os .phone-filter-group { display: inline-flex; gap: var(--density-pad-block); }
.terminal-os .phone-filter-group > .phone-tab {
  min-width: calc(44 * var(--px)); min-height: calc(44 * var(--px)); padding: 0 calc(16 * var(--px));
  border: var(--rule); border-radius: var(--button-curve); background: var(--card-glass); color: var(--ink);
  font: inherit; cursor: var(--cursor-pointer);
}
.terminal-os .phone-filter-group > .phone-tab[aria-selected=true] { background: var(--action-fill); color: var(--action-label); }
.terminal-os .phone-search { width: 100%; box-sizing: border-box; min-height: calc(var(--px) * 36); padding: calc(var(--px) * 6) calc(var(--px) * 10); border: var(--rule); border-radius: var(--density-radius); background: var(--panel); color: var(--ink); font: inherit; }
.terminal-os .phone-list { display: grid; gap: calc(var(--px) * 2); }
.terminal-os .phone-row { display: flex; align-items: center; justify-content: space-between; gap: var(--density-gap); min-height: calc(var(--px) * 48); padding: var(--density-gap) 0; border-bottom: var(--rule); }
.terminal-os .phone-row-main { display: grid; gap: calc(var(--px) * 2); min-width: 0; flex: 1 1 auto; }
.terminal-os .phone-row-head { display: flex; flex-wrap: wrap; align-items: baseline; justify-content: space-between; column-gap: var(--density-gap); row-gap: calc(var(--px) * 1); min-width: 0; }
.terminal-os .phone-row-title { font-weight: 550; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; flex: 1 1 auto; min-width: 0; }
.terminal-os .phone-row-title[data-missed="true"] { color: var(--danger); }
.terminal-os .phone-row-sub { color: var(--muted); font-variant-numeric: tabular-nums; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.terminal-os .phone-row > button {
  display: flex; align-items: center; justify-content: center; gap: var(--density-gap);
  background: transparent; padding: 0; border: 0; color: inherit; text-align: start; font: inherit; cursor: var(--cursor-pointer);
}
.terminal-os .phone-redial { flex: 1 1 auto; min-width: 0; align-self: stretch; }
.terminal-os .phone-recent-info { flex: none; width: calc(44 * var(--px)); height: calc(44 * var(--px)); }
.terminal-os .phone-recent-info .icon { width: calc(22 * var(--px)); height: calc(22 * var(--px)); }
.terminal-os .phone-row > button:hover:enabled { background: var(--surface-hover); border-radius: var(--button-curve); }
.terminal-os .phone-row-meta { color: var(--muted); font-variant-numeric: tabular-nums; white-space: nowrap; flex: 0 0 auto; }
.terminal-os .phone-empty { padding: calc(var(--px) * 24) 0; color: var(--muted); text-align: center; }
.terminal-os .phone-detail-card { display: grid; gap: calc(var(--density-gap) * 1.25); padding: calc(var(--px) * 12); border: var(--rule); border-radius: var(--density-radius); background: var(--panel); min-width: 0; overflow-wrap: anywhere; }
.terminal-os .phone-detail-section { display: grid; gap: calc(var(--px) * 4); min-width: 0; }
.terminal-os .phone-detail-label { color: var(--muted); font-weight: 600; }
.terminal-os .phone-detail-text { margin: 0; color: var(--ink); line-height: 1.45; white-space: pre-wrap; overflow-wrap: anywhere; }
.terminal-os .phone-body[data-phone-view="recent-detail"] { padding-bottom: calc(var(--density-gap) * 3); scroll-padding-bottom: calc(var(--density-gap) * 3); }
.terminal-os .phone-recent-detail .phone-transcript { max-height: none; }
.terminal-os .phone-recent-delete { flex: none; margin-inline-start: auto; min-width: calc(44 * var(--px)); min-height: calc(44 * var(--px)); display: grid; place-items: center; color: var(--danger); }
.terminal-os .phone-delete-actions { display: grid; grid-template-columns: repeat(2, minmax(0, 1fr)); gap: var(--density-gap); }
.terminal-os .phone-delete-actions > button { min-height: calc(44 * var(--px)); }
.terminal-os .phone-delete-error { color: var(--danger); }
.terminal-os .phone-body[data-phone-view="incall"] { padding-bottom: calc(24 * var(--px)); }
.terminal-os .phone-body[data-phone-view="incall"]::before { content: ""; flex: 1 0 0; }
.terminal-os .phone-body[data-phone-view="incall"]::after { content: ""; flex: 2 0 0; }
.terminal-os .phone-incall { width: 100%; max-width: calc(var(--px) * 420); display: grid; grid-template-columns: minmax(0, 1fr); gap: calc(var(--density-gap) * 2); align-content: start; }
.terminal-os .phone-incall-head { display: grid; min-width: 0; gap: var(--density-gap); text-align: center; padding-bottom: calc(var(--px) * 12); }
.terminal-os .phone-incall-state { color: var(--muted); font-variant-numeric: tabular-nums; }
.terminal-os .phone-incall-controls { display: grid; justify-items: center; grid-template-columns: repeat(3, minmax(0, 1fr)); gap: calc(var(--px) * 10); }
.terminal-os .phone-control-btn {
  position: relative; display: grid; place-items: center;
  width: min(100%, calc(var(--px) * 76)); aspect-ratio: 1; padding: 0; margin-bottom: calc(1.5em + var(--density-gap));
  border: var(--rule); background: var(--panel); color: var(--ink); font: inherit; cursor: var(--cursor-pointer);
}
.terminal-os .shell .phone-incall .phone-incall-controls .phone-control-btn { border-radius: 50%; corner-shape: round; }
.terminal-os .phone-control-btn > span {
  position: absolute; top: calc(100% + var(--density-gap)); left: 50%; transform: translateX(-50%);
  color: var(--ink); line-height: 1.5; white-space: nowrap;
}
.terminal-os .phone-control-btn:hover:not(:disabled, [aria-pressed="true"]) { background: var(--surface-hover); }
.terminal-os .phone-control-btn[aria-pressed="true"] { border-color: var(--accent); background: var(--accent); color: var(--action-label); }
.terminal-os .phone-control-btn:focus-visible { outline: calc(var(--px) * 2) solid var(--pane-focus-border); outline-offset: var(--px); }
.terminal-os .phone-incall-primary { display: flex; justify-content: center; gap: calc(var(--px) * 10); }
.terminal-os .phone-window .phone-incall-primary > button { flex: 1 1 0; min-width: 0; }
.terminal-os .phone-dtmf-log { color: var(--muted); font-variant-numeric: tabular-nums; text-align: center; min-height: calc(var(--px) * 18); }
@media (max-width: 700px) {
  .terminal-os .phone-bottom-dock { bottom: calc(var(--px) * 12 + var(--prompt-h)); }
  .terminal-os .phone-bottom-dock :is(.phone-pill-tab, .phone-bottom-search) { touch-action: none; }
  /* Scope to the Phone window so the shared button classes cannot shrink touch targets to a desktop row. */
  .terminal-os .phone-window :is(.phone-pill-tab, .phone-bottom-search, .phone-error-dismiss, .phone-error-action, .phone-dial-display button, .phone-list-toolbar button, .phone-row button, input:not([type="checkbox"])) { min-width: calc(var(--px) * 44); min-height: calc(var(--px) * 44); }
  .terminal-os .phone-body { padding: calc(var(--px) * 12) calc(var(--density-gap) * 2) calc(var(--px) * 116 + var(--prompt-h)); scroll-padding-bottom: calc(var(--px) * 116 + var(--prompt-h)); }
  .terminal-os .phone-body[data-phone-view="recent-detail"] { padding: calc(var(--px) * 12) calc(var(--density-gap) * 2) calc(var(--density-gap) * 3); scroll-padding-bottom: calc(var(--density-gap) * 3); }
  .terminal-os .phone-body-contacts + .phone-bottom-dock,
  .terminal-os .phone-body[data-phone-view="recent-detail"] + .phone-bottom-dock { margin-bottom: calc(var(--px) * 12 + max(var(--phone-prompt-reserve, var(--prompt-h)), var(--prompt-h))); }
  .terminal-os .phone-row { min-height: calc(var(--px) * 56); content-visibility: auto; contain-intrinsic-size: auto calc(var(--px) * 56); }
  .terminal-os .phone-control-btn .icon { width: calc(28 * var(--px)); height: calc(28 * var(--px)); }
  /* The visual viewport can shrink independently of the page when the keyboard
     opens or the user zooms. Measure the space left below any audio notice. */
  .terminal-os .call-layer .phone-body[data-phone-view="incall"] { container: conversation / size; }
  .terminal-os .phone-incall[data-has-keypad="true"] { gap: var(--density-gap); }
  .terminal-os .phone-incall[data-has-keypad="true"] .contacts-avatar { width: calc(56 * var(--px)); height: calc(56 * var(--px)); }
}
@container conversation (max-height: 700px) {
  .terminal-os .phone-incall[data-has-keypad="true"] { gap: calc(4 * var(--px)); }
  .terminal-os .phone-incall-head { padding-bottom: 0; gap: calc(4 * var(--px)); }
  .terminal-os .phone-control-btn { width: calc(56 * var(--px)); }
  .terminal-os [data-incall-keypad] .phone-keypad { gap: calc(4 * var(--px)); }
  .terminal-os [data-incall-keypad] .phone-key { min-height: calc(44 * var(--px)); }
}
` + communicationMaterial + conversationMaterial
