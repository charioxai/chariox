// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Room-tile flyouts copied from the frozen prototype styles.css:1179-1406.
// The prototype mounts detached flyouts outside .shell, so its uniform text reset does not apply.
export const projectFlyoutStyles = `
.terminal-os .sidebar-session-flyout {position: fixed; top: 0; left: 0; z-index: 230; width: 0; height: 0; pointer-events: none; font-synthesis: none;}
.terminal-os .sidebar-session-flyout :is(.session-detail-row > strong, .agent-option-row strong, .session-branch-mark) {font-weight: 600 !important;}
.terminal-os .sidebar-session-flyout .session-branch-entry > strong {font-weight: 700 !important;}
.terminal-os .sidebar-session-flyout .session-flyout-node > strong { font-weight: 500 !important;}
.terminal-os .sidebar-session-flyout .agent-option-row .icon {width: var(--nav-compact-icon-size); height: var(--nav-compact-icon-size); transition: transform 120ms ease;}
.terminal-os .session-flyout-secondary {width: 214px;}
.terminal-os .session-flyout-tertiary {width: 232px;}
.terminal-os .session-flyout-primary.session-flyout-positioned {transition: top 140ms ease, left 140ms ease;}
.terminal-os .session-flyout-primary.session-flyout-updating > * {animation: session-flyout-content-update 120ms ease-out both;}
@keyframes session-flyout-enter {
  from { opacity: 0; transform: translateX(-3px); }
  to { opacity: 1; transform: translateX(0); }
}
@keyframes session-flyout-content-update {
  from { opacity: .72; transform: translateY(1px); }
  to { opacity: 1; transform: translateY(0); }
}
.terminal-os .session-flyout-details {padding: var(--density-pad-block);}
.terminal-os .session-detail-row {display: grid; min-height: var(--density-row-compact); grid-template-columns: minmax(0, 1fr) minmax(0, 1.35fr); align-items: center; gap: var(--density-gap); padding: calc(var(--density-pad-block) / 2) var(--density-pad-inline); border-radius: var(--density-radius);}
.terminal-os .session-detail-row > span {display: flex; min-width: 0; align-items: center; gap: var(--density-pad-block); color: var(--muted);}
.terminal-os .session-detail-row .icon {width: var(--nav-compact-icon-size); height: var(--nav-compact-icon-size);}
.terminal-os .session-detail-row > strong {overflow: hidden; font-weight: 600; text-align: right; text-overflow: ellipsis; white-space: nowrap;}
.terminal-os .session-preview-metadata {border-bottom: var(--rule);}
.terminal-os .session-flyout-groups, .terminal-os .session-flyout-list {padding: var(--density-pad-block);}
.terminal-os .session-flyout-actions {display: grid; padding: var(--density-pad-block); border-top: var(--rule);}
.terminal-os .session-flyout-action {display: grid; width: 100%; min-height: var(--density-row); grid-template-columns: 16px minmax(0, 1fr); align-items: center; gap: var(--density-gap); padding: var(--density-pad-block) var(--density-pad-inline); border: 0; border-radius: var(--density-radius); background: transparent; color: inherit; cursor: pointer; text-align: left;}
.terminal-os .session-flyout-action:hover, .terminal-os .session-flyout-action:focus-visible {outline: 0; background: var(--surface-hover);}
.terminal-os .session-flyout-action .icon {width: var(--nav-compact-icon-size); height: var(--nav-compact-icon-size); color: var(--muted);}
.terminal-os .session-flyout-action > span {overflow: hidden; text-overflow: ellipsis; white-space: nowrap;}
.terminal-os .session-flyout-node, .terminal-os .session-branch-entry {display: grid; width: 100%; min-height: var(--density-row); grid-template-columns: 16px minmax(0, 1fr) auto 12px; align-items: center; gap: var(--density-gap); padding: var(--density-pad-block) var(--density-pad-inline); border: 0; border-radius: var(--density-radius); background: transparent; color: inherit; text-align: left;}
.terminal-os .session-flyout-node {cursor: default;}
.terminal-os .session-flyout-node:hover, .terminal-os .session-flyout-node:focus-visible, .terminal-os .session-agent-entry:hover, .terminal-os .session-agent-entry:focus-visible {outline: 0; background: var(--surface-hover);}
.terminal-os .session-flyout-node.flyout-expanded, .terminal-os .session-agent-entry.flyout-expanded {outline: 0; background: var(--surface-selected); color: var(--ink);}
.terminal-os .session-flyout-node .icon, .terminal-os .session-branch-entry .icon {width: var(--nav-compact-icon-size); height: var(--nav-compact-icon-size); color: var(--muted);}
.terminal-os .session-flyout-node > span, .terminal-os .session-branch-entry > strong {overflow: hidden; text-overflow: ellipsis; white-space: nowrap;}
.terminal-os .session-flyout-node > strong {color: var(--muted); font-weight: 500; font-variant-numeric: tabular-nums;}
.terminal-os .session-branch-entry {grid-template-columns: 20px minmax(0, 1fr); margin-bottom: var(--density-pad-block); padding-bottom: var(--density-gap); border-bottom: var(--rule); border-radius: 0;}
.terminal-os .session-branch-mark {display: grid; width: 20px; height: 20px; place-items: center; border-radius: calc(var(--density-radius) - var(--density-pad-block) / 2); background: var(--surface-selected); color: var(--muted); font-weight: 600;}
.terminal-os .session-agent-entry {grid-template-columns: 14.4px minmax(0, 1fr) var(--nav-compact-icon-size) 12px; cursor: default;}
.terminal-os .session-agent-entry .provider-icon {width: var(--nav-compact-icon-size); height: var(--nav-compact-icon-size); opacity: .72; transition: opacity 120ms ease;}
.terminal-os .session-agent-entry:is(:hover, :focus-visible, .flyout-expanded) .provider-icon {opacity: 1;}
.terminal-os .session-agent-status {display: grid; place-items: center;}
.terminal-os .session-agent-status .agent-dot {margin: 0;}
.terminal-os .session-tree-row.flyout-expanded, .terminal-os .project-room-tile.flyout-expanded { background: var(--surface-hover); color: var(--ink); }
`
