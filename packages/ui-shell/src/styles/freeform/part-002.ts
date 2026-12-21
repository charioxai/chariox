// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
export const freeformStylesPart002 = `.freeform-agent-output header {display: none;min-width: 0;align-items: center;gap: var(--tooltip-pad-inline);overflow: hidden;color: var(--muted);font-size: var(--ui-text-small);line-height: 1.2;white-space: nowrap;}
.freeform-tool-output {width: 100%;border-left: 0;padding: 0;white-space: normal;}
.freeform-tool-output header {display: flex;margin-bottom: 0;}
.freeform-agent-output header span {overflow: hidden;text-overflow: ellipsis;}
.freeform-tool-chip {flex: 0 0 auto;border: 0;border-radius: 0;padding: 0;color: var(--text);background: transparent;font-weight: 700;text-transform: none;}
.freeform-tool-status {color: var(--muted);text-transform: uppercase;}
.freeform-tool-body {display: block;}
.freeform-tool-body > * {margin: 0;}
.freeform-tool-body > * + * {margin-top: 0;}
.freeform-tool-body p {margin: 0;white-space: pre-wrap;}
.freeform-tool-code,
.freeform-terminal-code,
.freeform-code-block {align-self: flex-start;width: max-content;max-width: 100%;min-width: 0;margin: 0;}
.freeform-tool-code figcaption,
.freeform-terminal-code figcaption,
.freeform-code-block figcaption {margin: 0;color: var(--muted);font-size: var(--ui-text-small);line-height: 1.22;}
.freeform-tool-code pre,
.freeform-terminal-code pre,
.freeform-code-block pre {margin: 0;overflow-x: auto;overflow-y: hidden;border: var(--rule);border-radius: var(--ap-gap-small);padding: calc(var(--px)*3);color: var(--text);background: color-mix(in srgb, var(--surface-selected) 64%, transparent);font: inherit;line-height: 1.22;scrollbar-width: none;white-space: pre;}
.freeform-terminal-code {width: max-content;max-width: 100%;position: relative;border: var(--rule);border-radius: var(--ap-gap-small);background: color-mix(in srgb, var(--page) 88%, var(--panel) 12%);overflow: hidden;}
.freeform-terminal-code figcaption {padding: var(--density-pad-block) var(--ap-gap-small) 0;color: color-mix(in srgb, var(--accent) 64%, var(--text));background: transparent;text-align: right;text-transform: lowercase;}
.freeform-terminal-code pre {border: 0;border-radius: 0;padding: var(--density-pad-block) var(--ap-gap-small);background: transparent;scrollbar-width: thin;}
.freeform-tool-code code,
.freeform-terminal-code code,
.freeform-code-block code {border-radius: 0;padding: 0;color: inherit;background: transparent;}
.freeform-tool-code pre::-webkit-scrollbar,
.freeform-code-block pre::-webkit-scrollbar {display: none;width: 0;height: 0;}
.freeform-terminal-code pre::-webkit-scrollbar {height: var(--density-radius);}
.freeform-terminal-code pre::-webkit-scrollbar-thumb {border-radius: calc(var(--px)*594);background: color-mix(in srgb, var(--muted) 46%, transparent);}
.freeform-tool-patch {display: block;}
.freeform-tool-table {width: 100%;margin: 0;border-collapse: collapse;color: var(--text);}
.freeform-tool-table th,
.freeform-tool-table td {border-bottom: var(--px) solid color-mix(in srgb, var(--line) 52%, transparent);padding: var(--density-pad-block) var(--ap-gap-small);text-align: left;}`
