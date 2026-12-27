// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
export const workflowStylesPart001 = `.workflow-stage {display: grid;min-width: 0;height: 100%;min-height: 0;grid-template-rows: auto minmax(0, 1fr) auto auto;gap: 0;padding: 0;background:
radial-gradient(circle, color-mix(in srgb, var(--ink) 22%, transparent) var(--px), transparent calc(var(--px)*1.3)) 0 0 / calc(var(--ui-text-small) * 2) calc(var(--ui-text-small) * 2),
radial-gradient(ellipse at 50% 28%, color-mix(in srgb, var(--accent) 5%, transparent), transparent 44rem),
var(--page);overflow: hidden;}
.workflow-run-controls button,
.workflow-inspector button,
.workflow-console button,
.workflow-sidebar-workflow-item {border: var(--px) solid color-mix(in srgb, var(--line) 78%, transparent);border-radius: calc(var(--px)*3);color: var(--text);background: color-mix(in srgb, var(--surface-selected) 72%, transparent);font-family: var(--ui-font);font-size: var(--ui-text-small);}
.workflow-run-controls {display: inline-flex;flex: 0 1 auto;min-width: 0;gap: var(--ap-gap-small);align-items: center;}
.workflow-run-controls button {display: inline-flex;width: calc(var(--px)*30);height: calc(var(--px)*28);align-items: center;justify-content: center;padding: 0;cursor: var(--cursor-pointer);}
.workflow-run-controls button svg {width: var(--ap-text);height: var(--ap-text);fill: none;stroke: currentColor;stroke-linecap: round;stroke-linejoin: round;stroke-width: 2;}
.workflow-run-controls button:disabled,
.workflow-run-endpoint-menu > summary[aria-disabled="true"] {opacity: 0.45;cursor: var(--cursor-not-allowed);}`
