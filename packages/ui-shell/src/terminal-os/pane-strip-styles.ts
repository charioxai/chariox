// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The Room's strip of agent panes, its handles, the Overview and the footer controls that move the view.
// An agent row with a visible ⋮ menu trigger hides its state under the pointer, focus or open menu and pauses its hidden spinner there:
// one turning while hidden leaves the compositor and re-layers the whole page every frame (a pinned agents panel keeps the clicked row
// focused, which put Room switches over their budget). Rows without a visible ⋮ trigger (Assistants, pending rows, and collapsed Room
// sidebars) keep their state visible and their working spinner running.
// The strip, its panes, their frames in the Room's Overview and the small overview move in one time, over within 200 ms of the press.
const slideTime = "min(var(--move-duration, var(--desk-slide-duration)), calc(var(--ms) * 140))"
export const paneStripStyles = `
.terminal-os .workspace-surface > .room-strip { width: 100%; height: 100%; }
.terminal-os .room-strip { position: relative; overflow: hidden; background: var(--desktop); overscroll-behavior: contain; touch-action: pan-y; }
.terminal-os .strip-inner { position: relative; width: 100%; height: 100%; transform-origin: 0 0; will-change: transform; transition: transform ${slideTime} cubic-bezier(.2, 0, 0, 1); }
.terminal-os .strip-still .strip-inner { transition: none; }
.terminal-os .strip-pane { position: absolute; left: 0; top: 0; display: grid; min-width: 0; min-height: 0; transition: transform ${slideTime} cubic-bezier(.2, 0, 0, 1), width ${slideTime} cubic-bezier(.2, 0, 0, 1), height ${slideTime} cubic-bezier(.2, 0, 0, 1), opacity calc(var(--ms) * 160) ease; }
.terminal-os .strip-still .strip-pane { transition: none; }
/* Skip style/layout/paint for panes out of view during initial Room open (strip-still) and continuously on phone viewports. */
.terminal-os .room-strip.strip-still:not(.strip-over) > .strip-inner > .strip-pane[data-out-of-view] { content-visibility: hidden; }
@media (max-width: 700px) { .terminal-os .room-strip:not(.strip-over) > .strip-inner > .strip-pane[data-out-of-view] { content-visibility: hidden; } }
.terminal-os .strip-pane > .agent-pane { min-height: 0; }
.terminal-os .strip-pane.dragging-src { opacity: .35; }
.terminal-os .strip-pane .agent-head { cursor: var(--cursor-grab); }
.terminal-os .strip-over .strip-pane { pointer-events: none; }
.terminal-os .strip-over .agent-pane, .terminal-os .strip-over .agent-pane.pane-active { border-color: transparent; box-shadow: none !important; }
.terminal-os .strip-single .agent-pane.pane-active, .terminal-os .strip-full .agent-pane.pane-active { border-width: var(--px); margin: 0; border-color: var(--line); box-shadow: none !important; transform: none; }
.terminal-os .room-canvas .agent-pane.pane-active:only-child { border-width: var(--px); margin: 0; border-color: var(--line); box-shadow: none !important; }
.terminal-os .strip-handles { display: contents; }
.terminal-os .col-handle { position: absolute; z-index: calc(var(--z-dropdown) + 5); width: calc(var(--px) * 9); cursor: var(--cursor-col-resize); touch-action: none; }
.terminal-os .col-handle::after { content: ""; position: absolute; left: calc(var(--px) * 3); top: 50%; width: calc(var(--px) * 3); height: calc(var(--px) * 36); margin-top: calc(var(--px) * -18); border-radius: calc(var(--px) * 2); background: var(--muted); opacity: 0; transition: opacity calc(var(--ms) * 120) ease; }
.terminal-os .col-handle:hover::after, .terminal-os .col-handle.active::after { opacity: .6; }
.terminal-os .row-handle { position: absolute; z-index: calc(var(--z-dropdown) + 5); height: calc(var(--px) * 9); cursor: var(--cursor-row-resize); touch-action: none; }
.terminal-os .row-handle::after { content: ""; position: absolute; top: calc(var(--px) * 3); left: 50%; height: calc(var(--px) * 3); width: calc(var(--px) * 36); margin-left: calc(var(--px) * -18); border-radius: calc(var(--px) * 2); background: var(--muted); opacity: 0; transition: opacity calc(var(--ms) * 120) ease; }
.terminal-os .row-handle:hover::after, .terminal-os .row-handle.active::after { opacity: .6; }
.terminal-os .snap-tip { position: absolute; z-index: calc(var(--z-dropdown) + 20); padding: calc(var(--density-pad-block) / 2) var(--density-pad-inline); border-radius: var(--density-radius); background: var(--ink); color: var(--paper); pointer-events: none; }
.terminal-os .drop-ind { position: absolute; z-index: calc(var(--z-dropdown) + 15); pointer-events: none; border-radius: var(--density-radius); transition: left calc(var(--ms) * 100) ease, top calc(var(--ms) * 100) ease, width calc(var(--ms) * 100) ease, height calc(var(--ms) * 100) ease; }
.terminal-os .drop-ind.stack { border: calc(var(--px) * 2) solid var(--accent); background: color-mix(in srgb, var(--accent) 12%, transparent); }
.terminal-os .drop-ind.stack.bad { border-color: var(--danger); background: color-mix(in srgb, var(--danger) 10%, transparent); }
.terminal-os .drop-ind.column { width: var(--density-pad-block); margin-left: calc(var(--density-pad-block) / -2); background: var(--accent); border-radius: calc(var(--px) * 2); }
.drag-ghost { position: fixed; z-index: calc(var(--z-toast) * 5); display: flex; align-items: center; height: var(--density-row); padding: 0 calc(var(--density-gap) * 1.5); border: var(--rule); border-color: var(--accent, currentColor); border-radius: var(--density-radius); background: var(--panel, Canvas); color: var(--ink, CanvasText); white-space: nowrap; pointer-events: none; }
.terminal-os .strip-overview-layer { position: absolute; inset: 0; z-index: calc(var(--z-sidebar) + 2); }
.terminal-os .ov-tile { position: absolute; box-sizing: border-box; border: var(--rule); border-color: color-mix(in srgb, var(--line) 84%, var(--ink)); border-radius: var(--density-radius); box-shadow: var(--window-shadow) !important; cursor: var(--cursor-pointer); touch-action: none; transition: left ${slideTime} cubic-bezier(.2, 0, 0, 1), width ${slideTime} cubic-bezier(.2, 0, 0, 1), border-color calc(var(--ms) * 120) ease, transform calc(var(--ms) * 120) ease; }
.terminal-os .ov-tile:hover { border-color: color-mix(in srgb, var(--ink) 40%, var(--line)); transform: translateY(calc(var(--px) * -2)); }
.terminal-os .ov-tile.cur { border: calc(var(--px) * 2) solid var(--accent); box-shadow: var(--window-shadow) !important; }
.terminal-os .ov-tile.cur.stacked { border-color: transparent; box-shadow: none !important; }
.terminal-os .ov-focus { position: absolute; box-sizing: border-box; border: calc(var(--px) * 2) solid var(--accent); border-radius: var(--density-radius); background: color-mix(in srgb, var(--accent) 6%, transparent); pointer-events: none; transition: left ${slideTime} cubic-bezier(.2, 0, 0, 1), width ${slideTime} cubic-bezier(.2, 0, 0, 1); }
.terminal-os .ov-label { position: absolute; display: flex; align-items: center; gap: var(--density-pad-block); height: calc(var(--px) * 20); overflow: hidden; color: var(--muted); font-weight: 500; white-space: nowrap; pointer-events: none; transition: left ${slideTime} cubic-bezier(.2, 0, 0, 1); }
.terminal-os .ov-label .provider-icon { width: var(--nav-compact-icon-size); height: var(--nav-compact-icon-size); flex: none; }
.terminal-os .ov-label.cur { color: var(--ink); font-weight: 600; }
.terminal-os .room-footer-panes { display: flex; flex: 0 0 auto; align-items: center; gap: calc(var(--density-pad-block) / 2); min-width: 0; }
.terminal-os .room-footer-step { width: var(--density-row-compact); height: var(--density-row-compact); }
.terminal-os .room-footer-step[data-action="room-panes-previous"] .icon { transform: scaleX(-1); }
.terminal-os .room-minimap { position: relative; flex: 0 0 var(--prompt-h); width: var(--prompt-h); height: calc(var(--density-gap) * 2); margin-inline: var(--density-gap); border-radius: calc(var(--density-radius) / 2); background: color-mix(in srgb, var(--ink) 5%, transparent); cursor: var(--cursor-pointer); touch-action: none; user-select: none; }
@container room-footer (max-width: 560px) { .terminal-os .room-footer-field[data-room-name] { display: none; } .terminal-os .room-minimap { margin-inline: var(--density-pad-block); } }
.terminal-os .mm-col { position: absolute; top: calc(var(--px) * 3); bottom: calc(var(--px) * 3); display: flex; flex-direction: column; gap: calc(var(--density-pad-block) / 2); transition: left ${slideTime} ease, width ${slideTime} ease; }
.terminal-os .mm-pane { flex: 1 1 0; min-height: calc(var(--px) * 2); border-radius: calc(var(--px) * 2); background: color-mix(in srgb, var(--muted) 56%, transparent); }
.terminal-os .mm-pane.focus { background: var(--accent); }
.terminal-os .mm-view { position: absolute; top: 0; bottom: 0; border: calc(var(--px) * 1.5) solid color-mix(in srgb, var(--ink) 56%, var(--line)); border-radius: calc(var(--density-radius) / 2); background: color-mix(in srgb, var(--accent) 12%, transparent); pointer-events: none; transition: left ${slideTime} ease, width ${slideTime} ease; }
.terminal-os .mm-edge { position: absolute; top: calc(50% - var(--px) * 12); height: calc(var(--px) * 24); width: calc(var(--px) * 24); cursor: var(--cursor-col-resize); pointer-events: auto; touch-action: none; outline: none; }
.terminal-os .mm-edge.left { left: calc(var(--px) * -12); }
.terminal-os .mm-edge.right { right: calc(var(--px) * -12); }
.terminal-os .mm-edge::after { content: ""; position: absolute; top: var(--tooltip-offset); bottom: var(--tooltip-offset); left: calc(var(--px) * 11); width: var(--px); background: transparent; }
.terminal-os .mm-edge:hover::after, .terminal-os .mm-edge:focus-visible::after { left: calc(var(--px) * 10); width: calc(var(--px) * 3); border-radius: calc(var(--px) * 1.5); background: var(--accent); }
.terminal-os .mm-edge[aria-disabled="true"] { cursor: inherit; pointer-events: none; }
@media (pointer: coarse) { .terminal-os .mm-edge { top: calc(50% - var(--px) * 19); height: calc(var(--px) * 38); } .terminal-os .mm-edge::after { top: calc(var(--px) * 12); bottom: calc(var(--px) * 12); } }
@container room-footer (max-width: 480px) { .terminal-os .room-window-footer:not([data-sub-agents-footer]) { gap: var(--density-pad-block); } .terminal-os .room-window-footer:not([data-sub-agents-footer]) .room-footer-context { gap: var(--density-pad-block); } .terminal-os .room-window-footer:not([data-sub-agents-footer]) .room-minimap { margin-inline: calc(var(--density-pad-block) / 2); } .terminal-os .room-window-footer:not([data-sub-agents-footer]) .room-footer-field[data-room-kernel], .terminal-os .room-window-footer:not([data-sub-agents-footer]) .room-agent-summary, .terminal-os .room-window-footer:not([data-sub-agents-footer]) .room-footer-fullscreen { display: none; } }
@media (max-width: 700px) {
  .terminal-os .room-window-footer:not([data-sub-agents-footer]) :is(.room-footer-step, .pane-action) { min-width: var(--touch-target); min-height: var(--touch-target); width: var(--touch-target); height: var(--touch-target); }
  .terminal-os .room-shell.inner-panel-collapsed, .terminal-os .workflow-shell.inner-panel-collapsed { grid-template-columns: calc(var(--touch-target) + var(--size-4) * 2 + var(--px)) minmax(0, 1fr) !important; }
  .terminal-os .inner-panel-collapsed .inner-panel-head { min-height: calc(var(--touch-target) + var(--density-pad-block) * 2); height: auto; padding-block: var(--density-pad-block); }
  .terminal-os .inner-panel-collapsed .inner-panel-head-actions { margin-left: 0; }
  .terminal-os .inner-panel-collapsed :is(.inner-panel-head button, .inner-panel-tabs .nav-row, .room-hidden > .nav-row) { min-width: var(--touch-target); min-height: var(--touch-target); }
  .terminal-os .inner-panel-collapsed :is(.inner-panel-tabs .nav-row, .room-hidden > .nav-row) { justify-content: center; gap: 0; padding-inline: 0; }
  .terminal-os .inner-panel-collapsed .inner-panel-tabs .nav-row.view-visible { padding-inline-end: calc(var(--px) * 2); }
  .terminal-os .inner-panel-collapsed .room-section-items { padding-inline: var(--size-4); }
}
.terminal-os .room-hidden .nav-row-count { margin-left: auto; }
.terminal-os .room-agent-item { position: relative; display: grid; }
/* A touched row looks chosen before the finger lifts: drawing the pane and the Prompt bar for its agent takes a phone long enough to see. */
.terminal-os .room-agent-item > .room-agent-row[data-pressed] { background: var(--surface-selected); color: var(--ink); transition: none; }
.terminal-os .room-agent-menu-trigger { position: absolute; top: calc(var(--px) * 3); right: var(--density-pad-inline); display: grid; width: calc(var(--px) * 20); height: calc(var(--px) * 20); padding: 0; place-items: center; border: 0; border-radius: var(--density-radius); background: transparent; color: var(--muted); opacity: 0; pointer-events: none; cursor: var(--cursor-pointer); }
.terminal-os .room-agent-menu-trigger .icon { width: var(--nav-compact-icon-size); height: var(--nav-compact-icon-size); }
.terminal-os .room-agent-item:is(:hover, :focus-within, .menu-open) .room-agent-menu-trigger { opacity: 1; pointer-events: auto; }
.terminal-os .room-agent-item.has-agent-menu:is(:hover, :focus-within, .menu-open) .room-agent-state { visibility: hidden; }
.terminal-os .room-agent-item.has-agent-menu:is(:hover, :focus-within, .menu-open) .room-agent-state .agent-dot { animation-play-state: paused; }
.terminal-os .room-agent-menu-trigger:hover, .terminal-os .room-agent-menu-trigger[aria-expanded="true"] { background: var(--surface-hover); color: var(--ink); }
.terminal-os .room-agent-item.menu-open > .room-agent-row { background: var(--surface-hover); color: var(--ink); }
.terminal-os .inner-panel-collapsed .room-agent-row { position: relative; width: 100%; min-height: var(--touch-target); height: var(--touch-target); grid-template-columns: auto auto; grid-template-rows: auto auto; align-content: center; justify-content: center; align-items: center; justify-items: center; column-gap: calc(var(--px) * 3); row-gap: calc(var(--density-pad-block) / 2); padding: var(--density-pad-block) calc(var(--px) * 2); border: var(--rule); border-color: color-mix(in srgb, var(--line) 58%, transparent); border-radius: var(--density-radius); background: color-mix(in srgb, var(--panel) 65%, transparent); transition: background calc(var(--ms) * 120) ease, border-color calc(var(--ms) * 120) ease; }
.terminal-os .inner-panel-collapsed .room-agent-row:hover { border-color: color-mix(in srgb, var(--line) 90%, var(--ink)); background: var(--surface-hover); }
.terminal-os .inner-panel-collapsed .room-agent-row:is(.active, [data-pressed]) { border-color: var(--accent); background: color-mix(in srgb, var(--accent) 12%, var(--surface-selected)); outline: 0; }
.terminal-os .inner-panel-collapsed .room-agent-row .compact-item-initial { grid-column: 1; grid-row: 1; display: block; font-weight: 600; line-height: 1.25; color: var(--ink); }
.terminal-os .inner-panel-collapsed .room-agent-row[data-status="idle"] .compact-item-initial { grid-column: 1 / -1; }
.terminal-os .inner-panel-collapsed .room-agent-content, .terminal-os .inner-panel-collapsed .room-agent-primary { display: contents; }
.terminal-os .inner-panel-collapsed .room-agent-primary > strong, .terminal-os .inner-panel-collapsed .room-agent-state time, .terminal-os .inner-panel-collapsed .room-agent-worktree, .terminal-os .inner-panel-collapsed .room-agent-route, .terminal-os .inner-panel-collapsed .room-agent-menu-trigger { display: none; }
.terminal-os .inner-panel-collapsed .room-agent-state { position: static; grid-column: 2; grid-row: 1; width: auto; height: auto; display: grid; grid-template-columns: auto; place-items: center; }
.terminal-os .inner-panel-collapsed .room-agent-row[data-status="idle"] .room-agent-state { display: none; }
.terminal-os .inner-panel-collapsed .room-agent-state .agent-dot { grid-area: 1 / 1; outline: 0; }
.terminal-os .inner-panel-collapsed .room-agent-item.has-agent-menu:is(:hover, :focus-within, .menu-open) .room-agent-state { visibility: visible; }
.terminal-os .inner-panel-collapsed .room-agent-item.has-agent-menu:is(:hover, :focus-within, .menu-open) .room-agent-state .agent-dot { animation-play-state: running; }
.terminal-os .inner-panel-collapsed .room-agent-secondary { grid-column: 1 / -1; grid-row: 2; display: grid; grid-template-columns: auto; justify-content: center; }
.terminal-os .room-agent-menu .agent-option-row { grid-template-columns: minmax(0, 1fr) var(--nav-compact-icon-size); cursor: var(--cursor-pointer); text-align: left; }
.terminal-os .room-agent-menu .agent-option-row > span { color: var(--ink); }
.terminal-os .room-agent-menu .agent-option-row > .icon { width: var(--nav-compact-icon-size); height: var(--nav-compact-icon-size); justify-self: end; }
.terminal-os .agent-details-actions .agent-option-row { grid-template-columns: minmax(0, 1fr) var(--nav-compact-icon-size); }
.terminal-os .agent-details-actions .agent-option-row > span { color: var(--ink); }
.terminal-os .agent-details-actions .agent-option-row > .icon { width: var(--nav-compact-icon-size); height: var(--nav-compact-icon-size); justify-self: end; }
.terminal-os .room-agent-menu .agent-option-row:hover, .terminal-os .room-agent-menu .agent-option-row[aria-expanded="true"] { background: var(--surface-hover); }
`
