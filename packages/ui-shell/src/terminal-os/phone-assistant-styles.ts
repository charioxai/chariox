// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
/** The assistant in the phone's floating window: its switcher, its menu and its thread. */
export const phoneAssistantStyles = `
.terminal-os .phone-assistant-menu {
  transition-property: none;
  position: fixed; z-index: var(--z-menu);
  color: var(--ink); background: var(--panel); box-shadow: var(--window-shadow) !important;
  border: var(--rule); width: min(18rem, 92vw); border-radius: 1rem; padding: var(--density-gap); overflow: auto; overscroll-behavior: contain;
  box-sizing: border-box;
}
.terminal-os .phone-assistant > header .assistant-switch { flex: 1; cursor: var(--cursor-grab); padding-inline: var(--density-gap); }
.terminal-os .phone-assistant > header .icon-down { width: 1rem; color: var(--muted); flex: none; }
.terminal-os .phone-assistant .assistant-thread .assistants-thread-host { display: flex; flex-direction: column; min-height: 0; flex: 1; padding: 0; }
.terminal-os .phone-assistant .assistant-thread .agent-pane.pane-active {
  flex: 1; min-height: 0; margin: 0; border: 0; border-radius: 0; background: var(--panel); box-shadow: none !important; transform: none;
}
.terminal-os .phone-assistant .assistant-thread .agent-terminal.ap {
  --ap-surface: var(--panel);
  background: var(--panel);
  padding-inline: calc(10 * var(--px)); padding-bottom: var(--density-gap); scroll-padding-bottom: var(--density-gap);
}
.terminal-os .phone-assistant .assistant-thread .agent-head:not(.finding), .terminal-os .phone-assistant .carry-agent-action { display: none; }
.terminal-os .phone-assistant-menu button {
  transition-property: color, background-color; appearance: none; color: inherit; background: transparent; border: 0; font: inherit;
  cursor: var(--cursor-pointer); min-height: var(--touch-target);
  display: grid; grid-template-columns: minmax(0, 1fr); gap: 0; text-align: left; align-items: center;
  width: 100%; padding: var(--density-gap) var(--density-pad-inline); border-radius: var(--density-radius);
}
.terminal-os .phone-assistant-menu strong { overflow: hidden; white-space: nowrap; text-overflow: ellipsis; font-weight: 500; }
.terminal-os .phone-assistant-menu button:is(:hover,:focus-visible,[aria-checked="true"]) { background: var(--accent-soft); }
.terminal-os .room-agent-primary.assistant-name { grid-template-columns: auto minmax(0, 1fr); }
.terminal-os .assistant-name > .assistant-identity { grid-column: 2; display: flex; align-items: baseline; min-width: 0; overflow: hidden; }
.terminal-os .assistant-name > .assistant-identity > strong { flex: 0 1 auto; min-width: 0; overflow: hidden; white-space: nowrap; text-overflow: ellipsis; font-weight: 500; }
.terminal-os .assistant-name > .assistant-identity > .assistant-room { flex: 0 10000 auto; min-width: 0; overflow: hidden; white-space: nowrap; text-overflow: ellipsis; color: var(--muted); font-weight: 400; }
.terminal-os .phone-assistant-menu .assistant-name { grid-template-columns: calc(var(--density-pad-block) * 5) minmax(0, 1fr); row-gap: 0; }
.terminal-os .phone-assistant-menu .room-agent-state { display: flex; width: auto; justify-content: center; }
.terminal-os [data-pane-size="mini"] :is(.ap-jump-up, .ap-clock, .ap-wait-reason, .ap-wait-row) { display: none; }
`
