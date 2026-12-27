// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The agent's pointer and ring over the shell and its pill in the top bar; colours map the kernel's Actor names to registry tokens.
const actorTokens = {
  blue: "pane-ansi-blue",
  cyan: "pane-ansi-cyan",
  green: "pane-ansi-green",
  amber: "status-waiting",
  orange: "warning",
  rose: "terminal-prompt",
  violet: "pane-ansi-magenta",
  slate: "muted",
} as const

export const agentPresenceStyles = `
.ui-agent-layer { position: fixed; inset: 0; z-index: calc(var(--z-toast) * 21474830); pointer-events: none; }
.ui-agent-layer .kernel-browser-agent-pointer { position: fixed; transition: left calc(var(--ms) * 450) ease-in-out, top calc(var(--ms) * 450) ease-in-out, opacity calc(var(--ms) * 200); }
.ui-agent-ring { --pointer: var(--terminal-prompt); position: fixed; border: calc(var(--px)*2) solid var(--pointer); border-radius: calc(var(--px)*8); box-shadow: 0 0 0 3px color-mix(in srgb, var(--pointer) 22%, transparent); pointer-events: none; }
.terminal-os .system-bar .ui-agent-pill { --pointer: var(--terminal-prompt); flex: none; display: inline-flex; align-items: center; gap: calc(var(--px)*6); max-width: none; padding: 0 calc(var(--px)*10); }
.terminal-os .system-bar .ui-agent-pill .system-window-label { overflow: visible; white-space: nowrap; text-overflow: clip; }
.terminal-os .phone-agent-presence { position: fixed; inset: calc(var(--px) * 52 + env(safe-area-inset-top)) calc(var(--px)*8) auto; z-index: calc(var(--z-toast) * 21474830 - 1); display: flex; justify-content: center; pointer-events: none; }
.terminal-os .phone-agent-presence .ui-agent-pill { --pointer: var(--terminal-prompt); display: inline-flex; align-items: center; gap: calc(var(--px)*6); max-width: calc(100vw - calc(var(--px)*24)); min-height: calc(var(--px)*28); padding: 0 calc(var(--px)*10); border: var(--rule); border-radius: calc(var(--px)*999); background: color-mix(in srgb, var(--chrome) 96%, transparent); color: var(--ink); box-shadow: var(--window-shadow); backdrop-filter: none; }
.terminal-os .phone-agent-presence .ui-agent-pill .system-window-label { overflow: hidden; white-space: nowrap; text-overflow: ellipsis; }
.ui-agent-pill .ui-agent-dot { width: calc(var(--px)*7); height: calc(var(--px)*7); border-radius: 50%; background: var(--pointer); flex: none; }
.ui-agent-pill { --pointer: var(--terminal-prompt); }
@media (max-width: 700px) {
  .ui-agent-layer [data-below-header="true"] .kernel-browser-agent-pointer span { margin-top: calc(var(--density-row) + var(--density-gap)); }
}
${Object.entries(actorTokens).map(([colour, token]) => `.ui-agent-ring[data-color="${colour}"], .ui-agent-pill[data-color="${colour}"] { --pointer: var(--${token}); }`).join("\n")}
`
