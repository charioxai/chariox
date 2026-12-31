// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The layout of an agent's instructions: their row in the options and their editor. Its layer stacks above the carried panels, like
// the Delete agent question. Every line keeps its place, so nothing moves while the text loads, grows too long or is saved.
export const agentInstructionsStyles = `
.terminal-os .agent-instructions-value { min-width: 0; max-width: calc(var(--density-gap) * 20); overflow: hidden; text-overflow: ellipsis; }
.terminal-os .agent-instructions-layer { z-index: var(--z-sheet); inset: 0; }
@media (max-width: 700px) { .terminal-os .shell > .shell-overlay.agent-instructions-layer:not([inert]):not([data-under-sheet]) { z-index: var(--z-menu); } }
.terminal-os .ui-textarea.agent-instructions-text { resize: none; }
.terminal-os .agent-instructions-popup small { color: var(--muted); }
.terminal-os .agent-instructions-state { display: grid; grid-template-columns: minmax(0, 1fr) auto; gap: var(--density-gap); min-height: 2lh; }
.terminal-os .agent-instructions-state > :last-child { font-variant-numeric: tabular-nums; }
.terminal-os .agent-instructions-popup .agent-instructions-state[data-failed] { color: var(--danger); }
.terminal-os .agent-instructions-save { min-width: calc(var(--density-gap) * 10); }
`
