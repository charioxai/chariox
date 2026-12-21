// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
export const workflowStylesPart005 = `.workflow-run-summary p,
.workflow-run-facts,
.workflow-run-output,
.workflow-run-failure {margin: 0;}
.workflow-run-output,
.workflow-run-failure {max-height: calc(var(--px)*220);overflow: auto;padding: var(--ap-gap);border: var(--rule);border-radius: var(--tooltip-radius);background: var(--panel);color: var(--text);font: var(--ui-text-small)/1.5 var(--font-mono);white-space: pre-wrap;}
.github-link {display: inline-flex;align-items: center;gap: var(--tooltip-pad-inline);}
.feature-stack {display: grid;gap: var(--ap-kind);min-width: min(calc(var(--px)*360), 100%);}
.feature-stack-row {display: flex;align-items: center;gap: var(--ap-kind);border: var(--rule);border-radius: var(--agent-pane-radius);padding: calc(var(--px)*14) calc(var(--px)*16);background: color-mix(in srgb, var(--panel) 84%, transparent);color: var(--text);}
.terminal-guide {display: grid;grid-template-columns: minmax(0, 0.8fr) minmax(calc(var(--px)*360), 1fr);gap: calc(var(--px)*28);align-items: stretch;}
.terminal-guide-copy {display: flex;flex-direction: column;justify-content: center;}
.terminal-guide-copy h2 {margin: calc(var(--px)*14) 0 var(--ap-gap);max-width: calc(var(--px)*760);}
.terminal-guide-copy p {max-width: calc(var(--px)*680);}
.react-flow-preview {min-height: calc(var(--px)*360);border: var(--rule);border-radius: var(--agent-pane-radius);overflow: hidden;background: var(--panel);}
.react-flow-preview .react-flow__node {border: var(--rule);border-radius: var(--agent-pane-radius);background: var(--panel);color: var(--text);font-family: var(--font-mono);font-size: var(--ui-text-small);}
.react-flow-preview .react-flow__handle {background: var(--accent);}`
