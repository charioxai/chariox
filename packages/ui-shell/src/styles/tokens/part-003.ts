// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
export const tokenStylesPart003 = `gap: calc(var(--px)*14);align-items: end;overflow: hidden;font-family: var(--ui-font);}
.workspace-panel-tabs button {border: 0;border-bottom: calc(var(--px)*2) solid transparent;border-radius: 0;padding: var(--density-pad-block) 0 var(--density-pad-inline);color: var(--muted);background: transparent;font-family: inherit;font-size: var(--ui-text);cursor: pointer;}
.workspace-panel-tabs button:hover,
.workspace-panel-tabs button[aria-current="page"] {border-bottom-color: var(--text);color: var(--text);}
.workspace-panel-tabs .workspace-panel-refresh {justify-self: end;border: 0;padding: var(--px) 0 var(--density-pad-inline);font-size: var(--ui-text);}
.workspace-panel-compare-row {display: flex;min-width: 0;align-items: center;gap: var(--tooltip-pad-inline);color: var(--muted);font-family: var(--ui-font);font-size: var(--ui-text-small);}
.workspace-panel-compare-icon,
.workspace-panel-chevron {display: inline-flex;width: var(--nav-compact-icon-size);height: var(--nav-compact-icon-size);color: var(--muted);}
.workspace-panel-compare-icon svg,
.workspace-panel-chevron {width: 100%;height: 100%;fill: none;stroke: currentColor;stroke-linecap: round;stroke-linejoin: round;stroke-width: 1.8;}
.workspace-panel-compare-row button {padding: var(--density-pad-block) var(--ap-gap-small);font-size: var(--ui-text-small);}
.workspace-panel-compare-button {display: inline-grid;grid-template-columns: minmax(0, auto) calc(var(--px)*14);gap: var(--ap-gap-small);align-items: center;line-height: 1;}
.workspace-panel-compare-button span {min-width: 0;overflow: hidden;text-overflow: ellipsis;white-space: nowrap;}
.workspace-panel-spacer {flex: 1 1 auto;}
.workspace-repo-truncated-row {color: var(--muted);}`
