// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Sub-agent popup, inheritance tree, single-pane focus highlight and reduced sub-view footer rules.
// Kept separate from prototype-styles.ts and styles.ts; sets no font-size or capture-refused properties.
export const subAgentStyles = `
.terminal-os .sub-agents-popup { width: min(calc(var(--px) * 760), calc(100vw - var(--size-28))); background: var(--panel); }
.terminal-os [data-sub-agents-card] .project-tree-item,
.terminal-os [data-sub-agents-card] .project-tree-row,
.terminal-os [data-sub-agents-card] .sub-agent-footer { border-top: 0; border-bottom: 0; }
.terminal-os [data-sub-agents-card] .sub-agent-entry { border-radius: var(--density-radius); }
.terminal-os [data-sub-agents-card] .sub-agent-entry:hover,
.terminal-os [data-sub-agents-card] .sub-agent-entry:focus-within { background: var(--surface-hover); }
.terminal-os [data-sub-agents-card] .sub-agent-entry > .project-tree-row.nav-row:hover,
.terminal-os [data-sub-agents-card] .sub-agent-entry > .project-tree-row.nav-row:focus-within { background: transparent; }
.terminal-os [data-sub-agents-card] .project-tree-row .tree-name { color: var(--ink); opacity: 1; }
.terminal-os [data-sub-agents-card] .project-tree-row[data-dimmed] .tree-name,
.terminal-os [data-sub-agents-card] .project-tree-row[data-dimmed] .project-session-count { opacity: 1; }
.terminal-os [data-sub-agents-card] .project-session-count { display: inline-flex; align-items: center; justify-content: flex-end; min-width: var(--size-16); }
.terminal-os [data-sub-agents-card] .agent-dot.idle,
.terminal-os [data-sub-agent-tree] .agent-dot.idle { display: inline-block; background: var(--status-idle); }
.terminal-os [data-sub-agents-card] .sub-agent-footer { position: relative; overflow: hidden; padding: 0 var(--size-7) var(--size-6); min-width: 0; color: var(--muted); }
.terminal-os [data-sub-agents-card] .sub-agent-config-line { display: block; min-width: 0; overflow: hidden; white-space: nowrap; color: var(--muted); }
.terminal-os [data-sub-agents-card] .sub-agent-footer :is(.prompt-settings, .prompt-settings-full) { flex-wrap: nowrap; width: max-content; max-width: none; overflow: visible; height: auto; gap: var(--size-2); }
.terminal-os [data-sub-agents-card] .sub-agent-footer .prompt-setting,
.terminal-os [data-sub-agents-card] .sub-agent-footer .prompt-setting:disabled { flex: 0 0 auto; max-width: none; overflow: visible; color: var(--muted); opacity: 1; padding: 0 var(--size-4); cursor: var(--cursor-default); }
.terminal-os [data-sub-agents-card] .sub-agent-footer .prompt-setting:first-child { padding-left: 0; }
.terminal-os [data-sub-agents-card] .sub-agent-footer .prompt-setting span { overflow: visible; text-overflow: clip; white-space: nowrap; }
.terminal-os [data-sub-agents-card] .sub-agent-footer::after { content: ""; position: absolute; top: 0; right: 0; bottom: 0; width: calc(var(--px) * 36); background: linear-gradient(to right, transparent, var(--panel)); pointer-events: none; }
.terminal-os [data-sub-agents-card] .sub-agent-entry:hover .sub-agent-footer::after,
.terminal-os [data-sub-agents-card] .sub-agent-entry:focus-within .sub-agent-footer::after { background: linear-gradient(to right, transparent, var(--surface-hover)), linear-gradient(to right, transparent, var(--panel)); border-bottom-right-radius: var(--density-radius); }
.terminal-os [data-sub-agents-card] .sub-agent-reason { margin: 0; padding: 0 var(--size-7) var(--size-4); color: var(--muted); }

/* Sub-agent view: a selected sub-agent pane keeps the focused frame even when only one pane is open (not in Overview). */
.terminal-os .workspace-sub-agents .room-strip.strip-single:not(.strip-over) .agent-pane.pane-active {
  border: var(--rule);
  border-color: var(--pane-focus-border);
  border-width: var(--line-2);
  margin: -1px;
  background: var(--pane-active-surface);
  box-shadow: var(--pane-active-shadow) !important;
  transform: translateY(var(--size-1));
}

/* Sub-agent header path: keep every ancestor step clickable and shrinkable on narrow panes. */
.terminal-os .agent-head .agent-path-step { display: inline-flex; align-items: baseline; min-width: 0; flex: 0 1 auto; }
.terminal-os .agent-head .agent-path-link { min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }

/* Sub-agent inheritance tree in the Room left panel. */
.terminal-os .sub-agent-tree,
.terminal-os .sub-agent-tree ul { margin: 0; padding: 0; list-style: none; }
.terminal-os .sub-agent-tree ul.sub-agent-tree-children { margin: calc(var(--density-pad-block) / 2) 0 calc(var(--density-pad-block) / 2) var(--size-13); padding: 0 0 0 var(--density-gap); border-left: var(--rule); }
.terminal-os .sub-agent-tree-item { min-width: 0; }
.terminal-os .sub-agent-tree-row { display: grid; grid-template-columns: minmax(0, 1fr) auto; align-items: center; gap: var(--size-2); min-height: var(--density-row-compact); padding: 0 var(--size-2) 0 0; }
.terminal-os .sub-agent-tree-open { display: flex; min-width: 0; width: 100%; align-items: center; gap: var(--size-6); min-height: var(--density-row-compact); padding: var(--size-2) var(--size-6); border: 0; border-radius: var(--density-radius); background: transparent; color: var(--ink); text-align: left; cursor: var(--cursor-pointer); }
.terminal-os .sub-agent-tree-open:hover { background: var(--surface-hover); color: var(--ink); }
.terminal-os .sub-agent-tree-open.active,
.terminal-os .sub-agent-tree-open.active:hover { background: var(--surface-selected); color: var(--ink); }
.terminal-os .sub-agent-tree-name { min-width: 0; flex: 1 1 auto; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; color: var(--ink); }
.terminal-os .sub-agent-tree-root > .sub-agent-tree-row .sub-agent-tree-name { font-weight: 500; }
.terminal-os .sub-agent-tree-state { display: inline-flex; flex: 0 0 auto; align-items: center; justify-content: center; width: var(--size-14); height: var(--size-14); }
.terminal-os .sub-agent-tree-toggle { display: grid; width: var(--size-20); height: var(--size-20); padding: 0; place-items: center; border: 0; border-radius: var(--density-radius); background: transparent; color: var(--muted); cursor: var(--cursor-pointer); }
.terminal-os .sub-agent-tree-toggle:hover,
.terminal-os .sub-agent-tree-toggle:focus-visible { background: var(--surface-hover); color: var(--ink); }
.terminal-os .sub-agent-tree-toggle .icon { width: var(--size-12); height: var(--size-12); transition: transform var(--motion-120) ease; }
.terminal-os .sub-agent-tree-toggle.expanded .icon { transform: rotate(90deg); }
.terminal-os .inner-panel-collapsed .sub-agent-tree ul.sub-agent-tree-children { margin-left: 0; padding-left: 0; border-left: 0; }
.terminal-os .inner-panel-collapsed .sub-agent-tree-item + .sub-agent-tree-item,
.terminal-os .inner-panel-collapsed .sub-agent-tree ul.sub-agent-tree-children { margin-top: var(--density-pad-block); }
.terminal-os .inner-panel-collapsed .sub-agent-tree-row { grid-template-columns: minmax(0, 1fr); padding: 0; }
.terminal-os .inner-panel-collapsed .sub-agent-tree-toggle,
.terminal-os .inner-panel-collapsed .sub-agent-tree-name { display: none; }
.terminal-os .inner-panel-collapsed .sub-agent-tree-open { position: relative; min-height: calc(var(--px) * 36); justify-content: center; align-items: center; gap: calc(var(--px) * 3); padding: var(--size-2) calc(var(--px) * 2); border: var(--line-1) solid transparent; }
.terminal-os .inner-panel-collapsed .sub-agent-tree-open.active { border-color: color-mix(in srgb, var(--accent) 42%, var(--line)); }
.terminal-os .inner-panel-collapsed .sub-agent-tree-open .compact-item-initial { display: block; font-weight: 600; color: var(--ink); }
.terminal-os .inner-panel-collapsed .sub-agent-tree-state { position: static; width: auto; height: auto; }

/* Reduced 7-item footer on the Sub-agents sub-view. */
.terminal-os .room-window-footer[data-sub-agents-footer] { justify-content: flex-start; }
.terminal-os .room-window-footer[data-sub-agents-footer] .room-agent-summary { margin-left: auto; }
@media (max-width: 700px) {
  .terminal-os .sub-agents-popup { box-sizing: border-box; max-width: calc(100vw - var(--density-gap) * 2); overflow-x: hidden; }
  .terminal-os .sub-agents-popup > header > .window-action { min-width: var(--touch-target); min-height: var(--touch-target); }
  .terminal-os [data-sub-agents-card] .project-tree-item + .project-tree-item { margin-top: calc(var(--density-gap) * 1.5); padding-top: calc(var(--density-gap) * 1.5); border-top: var(--rule); }
  .terminal-os [data-sub-agents-card] .project-tree-row { padding-inline-end: var(--size-7); }
  .terminal-os [data-sub-agents-card] .project-tree-actions { margin-left: auto; }
  .terminal-os [data-sub-agents-card] .project-session-count { order: 2; }
  .terminal-os [data-sub-agents-card] span.project-disclosure[aria-hidden="true"] { display: none; }
  .terminal-os [data-sub-agents-card] [data-action="move-sub-agent"] > .icon { visibility: visible; opacity: 1; }
  .terminal-os [data-sub-agents-card] .sub-agent-footer { padding: 0 var(--size-7) var(--size-4); }
  .terminal-os [data-sub-agents-card] .sub-agent-config-line { white-space: normal; }
  .terminal-os [data-sub-agents-card] .sub-agent-footer :is(.prompt-settings, .prompt-settings-full) { flex-wrap: wrap; width: 100%; max-width: 100%; row-gap: var(--size-2); }
  .terminal-os [data-sub-agents-card] .sub-agent-footer .prompt-setting,
  .terminal-os [data-sub-agents-card] .sub-agent-footer .prompt-setting:disabled { max-width: 100%; min-width: 0; }
  .terminal-os [data-sub-agents-card] .sub-agent-footer .prompt-setting span { overflow: hidden; text-overflow: ellipsis; }
  .terminal-os [data-sub-agents-card] .sub-agent-footer::after { display: none; }
}
`

const installedDocs = new WeakSet<Document>()

/** Installs the sub-agent styles lazily on first use of the popup or Sub-agents sub-view. */
export function installSubAgentStyles(doc: Document | null | undefined = typeof document === "undefined" ? null : document): void {
  if (!doc?.head || installedDocs.has(doc)) return
  if (doc.head.querySelector("style[data-sub-agent-styles]")) { installedDocs.add(doc); return }
  const sheet = doc.createElement("style")
  sheet.setAttribute("data-sub-agent-styles", "")
  sheet.textContent = subAgentStyles
  doc.head.append(sheet)
  installedDocs.add(doc)
}
