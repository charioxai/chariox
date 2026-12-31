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
.ui-agent-layer { position: fixed; inset: 0; z-index: var(--z-drag); pointer-events: none; }
.ui-agent-layer .kernel-browser-agent-pointer { position: fixed; transition: left calc(var(--ms) * 450) ease-in-out, top calc(var(--ms) * 450) ease-in-out, opacity var(--motion-200); }
.ui-agent-ring { position: fixed; border: var(--line-2) solid var(--terminal-prompt); border-radius: var(--radius-8); outline: var(--size-3) solid color-mix(in srgb, var(--terminal-prompt) 22%, transparent); pointer-events: none; }
.terminal-os .system-bar .ui-agent-pill { flex: none; display: inline-flex; align-items: center; gap: var(--size-6); max-width: none; padding: 0 var(--size-10); }
.terminal-os .system-bar .ui-agent-pill .system-window-label { overflow: visible; white-space: nowrap; text-overflow: clip; }
.terminal-os .phone-top-notice .ui-agent-pill { display: inline-flex; align-items: center; gap: var(--size-6); max-width: 100%; min-width: 0; padding: 0; border: 0; background: transparent; color: var(--ink); box-shadow: none; backdrop-filter: none; }
.terminal-os .phone-top-notice .ui-agent-pill .system-window-label { display: inline-flex; align-items: baseline; flex: 0 1 auto; min-width: 0; max-width: 100%; overflow: hidden; }
.terminal-os .phone-top-notice .ui-agent-pill .ui-agent-names { flex: 0 1 auto; min-width: 0; overflow: hidden; white-space: nowrap; text-overflow: ellipsis; }
.terminal-os .phone-top-notice .ui-agent-pill .ui-agent-verb { flex: 0 0 auto; white-space: pre; }
.ui-agent-pill .ui-agent-dot { width: var(--size-7); height: var(--size-7); border-radius: 50%; background: var(--terminal-prompt); flex: none; }
@media (max-width: 700px) {
  .ui-agent-layer [data-below-header="true"] .kernel-browser-agent-pointer span { margin-top: calc(var(--density-row) + var(--density-gap)); }
}
${Object.entries(actorTokens).map(([colour, token]) => `.ui-agent-ring[data-color="${colour}"] { border-color: var(--${token}); outline-color: color-mix(in srgb, var(--${token}) 22%, transparent); }\n.ui-agent-pill[data-color="${colour}"] .ui-agent-dot { background: var(--${token}); }`).join("\n")}
`
