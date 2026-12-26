// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
export const workflowStylesPart004 = `.workflow-queue-create,
.workflow-queue-row {display: grid;grid-template-columns: minmax(0, 1fr) calc(var(--px)*64) auto;gap: var(--density-radius);align-items: center;}
.workflow-queue-row {grid-template-columns: minmax(0, 1fr) calc(var(--px)*54) auto auto auto auto;border: var(--px) solid color-mix(in srgb, var(--line) 70%, transparent);border-radius: var(--agent-pane-radius);padding: var(--tooltip-pad-inline);background: color-mix(in srgb, var(--surface-selected) 48%, transparent);}
.workflow-queue-create input,
.workflow-queue-row input:not([type="checkbox"]),
.workflow-queued-prompt-row select,
.workflow-queued-prompt-row textarea {min-width: 0;box-sizing: border-box;border: var(--px) solid color-mix(in srgb, var(--line) 72%, transparent);border-radius: calc(var(--px)*3);padding: var(--density-radius) var(--tooltip-pad-inline);color: var(--text);background: color-mix(in srgb, var(--surface-selected) 72%, transparent);font: var(--ui-text-small)/1.35 var(--ui-font);}
.workflow-queue-list,
.workflow-queue-prompts {display: grid;gap: var(--density-gap);}
.workflow-console {position: relative;z-index: var(--z-overlay);display: grid;justify-items: stretch;min-width: 0;border-top: var(--px) solid color-mix(in srgb, var(--line) 72%, transparent);color: var(--muted);background: var(--chrome);pointer-events: auto;font-family: var(--ui-font);}
.workflow-console-body {display: grid;width: 100%;height: min(70dvh, calc(var(--px)*260));min-height: var(--workflow-panel-w);grid-template-columns: minmax(0, 1fr);border-top: var(--px) solid color-mix(in srgb, var(--line) 72%, transparent);border-bottom: 0;border-radius: 0;background: var(--panel);box-shadow: none;pointer-events: auto;overflow: hidden;}
.workflow-console-row {display: block;min-width: 0;border: 0;border-bottom: var(--px) solid color-mix(in srgb, var(--line) 42%, transparent);border-radius: 0;padding: 0;color: var(--muted);background: transparent;font: var(--ui-text-small)/1.35 var(--ui-font);}
.workflow-console-row[open] {background: var(--surface-selected);}`
