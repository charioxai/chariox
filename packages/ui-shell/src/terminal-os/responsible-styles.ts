// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The responsible picker and its row in the workflow panel: the notification source menu's rows, indented by machine, project, Room and agent.
export const responsibleStyles = `
.terminal-os .workflow-responsible-menu { width: calc(var(--px) * 304); max-height: min(calc(var(--px) * 416), calc(100vh - var(--density-gap) * 3)); padding: var(--density-pad-block); overflow-y: auto; overscroll-behavior: contain; }
.terminal-os .workflow-responsible-menu .nav-row { display: flex; align-items: center; gap: var(--density-gap); min-height: var(--density-row-compact); padding-right: var(--density-pad-inline); border-radius: var(--density-radius); }
.terminal-os .workflow-responsible-menu .nav-row.active { background: var(--surface-selected); color: var(--ink); font-weight: 600 !important; }
.terminal-os .workflow-responsible-menu .nav-row .provider-icon { width: var(--nav-compact-icon-size); height: var(--nav-compact-icon-size); flex: 0 0 auto; }
.terminal-os .workflow-responsible-menu .nav-row > span { min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.terminal-os .workflow-responsible-menu .nav-row > small { flex: 0 0 auto; margin-left: auto; color: var(--muted); }
.terminal-os .responsible-machine { display: flex; align-items: center; gap: var(--density-pad-block); padding: var(--density-gap) var(--density-pad-inline) var(--density-pad-block); margin-top: var(--density-pad-block); border-top: var(--rule); color: var(--ink); font-weight: 600; }
.terminal-os .responsible-machine:first-child { margin-top: 0; border-top: 0; padding-top: var(--density-pad-block); }
.terminal-os .responsible-machine > small { margin-left: auto; color: var(--muted); font-weight: 400; }
.terminal-os .responsible-project { padding: var(--density-pad-block) var(--density-pad-inline) calc(var(--density-pad-block) / 2) calc(var(--px) * 20); color: var(--muted); font-weight: 500; }
.terminal-os .responsible-room { padding-left: calc(var(--px) * 28); }
.terminal-os .responsible-room > .icon { width: var(--nav-compact-icon-size); height: var(--nav-compact-icon-size); flex: 0 0 auto; color: var(--muted); }
.terminal-os .responsible-agent { padding-left: calc(var(--px) * 40); }
.terminal-os .responsible-more { padding-left: calc(var(--px) * 28); color: var(--muted); }
.terminal-os .workflow-responsible-row { margin-bottom: var(--density-gap); border: var(--rule); border-color: color-mix(in srgb, var(--line) 86%, var(--ink)); background: var(--panel); }
.terminal-os .workflow-responsible-row > span:first-child { min-width: 0; flex: 0 1 auto; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.terminal-os .workflow-responsible-row > small { min-width: 0; flex: 1 1 0; margin-left: auto; overflow: hidden; color: var(--muted); text-align: right; text-overflow: ellipsis; white-space: nowrap; }
.terminal-os .workflow-responsible-row > .icon { width: var(--nav-compact-icon-size); height: var(--nav-compact-icon-size); flex: 0 0 auto; margin-left: auto; }
.terminal-os .workflow-responsible-row > small + .icon { margin-left: 0; }
@media (max-width: 700px) {
  .terminal-os .workflow-responsible-menu .nav-row,
  .terminal-os .workflow-responsible-row { min-height: var(--touch-target); height: auto; }
}
`
