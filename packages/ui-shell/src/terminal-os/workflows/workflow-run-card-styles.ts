// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Responsive token-driven layout for Workflow Runs detail cards so catalog provenance and long IDs wrap cleanly without column overlap.
export const workflowRunCardStyles = `.terminal-os .workflow-run-card dl, .terminal-os .workflow-code-facts {
  grid-template-columns: repeat(auto-fit, minmax(min(calc(var(--density-gap) * 18), 100%), 1fr));
}
.terminal-os .workflow-run-card dl > div, .terminal-os .workflow-code-facts > div {
  align-content: start;
  min-width: 0;
}
.terminal-os .workflow-run-card dd, .terminal-os .workflow-code-facts dd {
  overflow-wrap: anywhere;
}`
