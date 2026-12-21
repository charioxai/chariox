// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
export const workflowStylesPart002 = `

/* The labelled deploy button keeps its text on one line; the row wraps instead. */

.workflow-trigger-row {
  gap: var(--tooltip-pad-inline);
  cursor: var(--cursor-default);
}

.workflow-empty-copy,
.workflow-inspector p {
  margin: 0;
  color: var(--muted);
  font-family: var(--ui-font);
  font-size: var(--ui-text-small);
  line-height: 1.45;
}

.workflow-inspector-body {
  display: grid;
  min-height: 0;
  align-content: start;
  gap: var(--density-gap);
  overflow: auto;
  padding: var(--ap-chrome-small);
  scrollbar-color: color-mix(in srgb, var(--accent) 38%, transparent) transparent;
  scrollbar-gutter: stable;
  scrollbar-width: thin;
}

.workflow-inspector-body:has(.workflow-console-trace-pane) {
  grid-template-rows: auto minmax(0, 1fr);
  align-content: stretch;
  overflow: hidden;
}

`
