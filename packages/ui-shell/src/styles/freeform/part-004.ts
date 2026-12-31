// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
export const freeformStylesPart004 = `.freeform-icon-button,
.freeform-send-button,
.freeform-cycle-button {display: inline-flex;align-items: center;justify-content: center;border: var(--px) solid transparent;padding: 0;font-family: var(--ui-font);cursor: var(--cursor-pointer);}
.freeform-icon-button svg,
.freeform-send-button svg {width: calc(var(--px)*18);height: calc(var(--px)*18);}
.freeform-send-button {width: calc(var(--px)*38);height: var(--top-h);border-color: color-mix(in srgb, var(--action-fill) 72%, var(--line));border-radius: var(--agent-pane-radius);color: var(--action-label);background: var(--action-fill);transition: background var(--desk-slide-duration), box-shadow var(--desk-slide-duration), border-color var(--desk-slide-duration);}
.freeform-send-button:hover {background: var(--ink);box-shadow: var(--window-shadow);}
.freeform-send-button[data-mode="stop"] {border-color: color-mix(in srgb, var(--danger) 72%, var(--line));background: var(--danger);}
.freeform-send-button[data-mode="stop"]:hover {background: color-mix(in srgb, var(--danger) 82%, var(--text));}
@keyframes terminalStatusPulse {0%, 100% { opacity: 1; }
50% { opacity: 0.38; }}
h1,
h2,
h3,
p {margin-top: 0;}
.eyebrow {margin: 0 0 calc(var(--px)*14);color: var(--accent);font-family: var(--ui-font);font-size: var(--ui-text-small);font-weight: 700;letter-spacing: 0;text-transform: uppercase;}
h2 {margin-bottom: calc(var(--px)*18);font-family: var(--ui-font);font-size: calc(var(--px)*64);font-weight: 520;line-height: 0.96;letter-spacing: 0;overflow-wrap: anywhere;}
h3 {margin-bottom: var(--density-gap);font-family: var(--ui-font);font-size: var(--ui-text);letter-spacing: 0;}
p {color: var(--muted);line-height: 1.55;}
.button {display: inline-flex;min-height: calc(var(--px)*42);align-items: center;justify-content: center;border: var(--rule);border-radius: var(--agent-pane-radius);padding: 0 calc(var(--px)*16);cursor: var(--cursor-pointer);color: var(--text);background: transparent;font-family: var(--ui-font);font-size: var(--ui-text);font-weight: 700;transition: transform var(--desk-slide-duration), border-color var(--desk-slide-duration), background var(--desk-slide-duration);}
.button:hover {transform: translateY(calc(var(--px)*-1));border-color: var(--line);}
.button.primary {border-color: var(--action-fill);color: var(--action-label);background: var(--action-fill);}
.button.ghost {color: var(--text);}
.button.danger {border-color: color-mix(in srgb, var(--danger) 86%, var(--line));color: var(--action-label);background: var(--danger);}
.terminal-screen {display: grid;align-content: start;gap: calc(var(--px)*16);min-height: calc(var(--px)*318);padding: calc(var(--ui-text-small) * 2);font-family: var(--ui-font);font-size: var(--ui-text);}
.terminal-screen p {display: flex;gap: var(--ap-kind);margin: 0;color: var(--text);opacity: 0;transform: translateY(var(--density-gap));animation: terminalLine calc(var(--ms)*520) ease-out forwards;animation-delay: calc(var(--line-index) * var(--desk-slide-duration) + var(--desk-slide-duration));}
.terminal-screen strong {color: var(--accent);}`
