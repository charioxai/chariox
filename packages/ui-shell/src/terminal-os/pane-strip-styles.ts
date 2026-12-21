// SPDX-License-Identifier: AGPL-3.0-only
// The Room's strip of agent panes, its handles, the Overview and the footer controls that move the view.
// An agent row under the pointer, focused or with its menu open hides its state for the ⋮ and stops a working spinner there: one turning while
// hidden leaves the compositor and re-layers the whole page every frame (a pinned agents panel keeps the clicked row focused, which put Room
// switches over their budget).
export const paneStripStyles = `
.terminal-os .workspace-surface > .room-strip { width: 100%; height: 100%; }
.terminal-os .room-strip { position: relative; overflow: hidden; background: var(--desktop); overscroll-behavior: contain; touch-action: pan-y; }
.terminal-os .strip-inner { position: relative; width: 100%; height: 100%; transform-origin: 0 0; will-change: transform; transition: transform var(--desk-slide-duration) cubic-bezier(.2, 0, 0, 1); }
.terminal-os .strip-still .strip-inner { transition: none; }
.terminal-os .strip-pane { position: absolute; display: grid; min-width: 0; min-height: 0; transition: left 200ms cubic-bezier(.2, 0, 0, 1), top 200ms cubic-bezier(.2, 0, 0, 1), width 200ms cubic-bezier(.2, 0, 0, 1), height 200ms cubic-bezier(.2, 0, 0, 1), opacity 160ms ease; }
.terminal-os .strip-still .strip-pane { transition: none; }
/* Skip style/layout/paint for off-screen inert panes during initial Room open (strip-still) and continuously on phone viewports. */
.terminal-os .room-strip.strip-still:not(.strip-over) > .strip-inner > .strip-pane[inert] { content-visibility: hidden; }
@media (max-width: 700px) { .terminal-os .room-strip:not(.strip-over) > .strip-inner > .strip-pane[inert] { content-visibility: hidden; } }
.terminal-os .strip-pane > .agent-pane { min-height: 0; }
.terminal-os .strip-pane.dragging-src { opacity: .35; }
.terminal-os .strip-pane .agent-head { cursor: grab; }
.terminal-os .strip-over .strip-pane { pointer-events: none; }
.terminal-os .strip-over .agent-pane, .terminal-os .strip-over .agent-pane.pane-active { border-color: transparent; box-shadow: none !important; }
.terminal-os .strip-single .agent-pane.pane-active, .terminal-os .strip-full .agent-pane.pane-active { border-width: 1px; margin: 0; border-color: var(--line); box-shadow: none !important; transform: none; }
.terminal-os .room-canvas .agent-pane.pane-active:only-child { border-width: 1px; margin: 0; border-color: var(--line); box-shadow: none !important; }
.terminal-os .strip-handles { display: contents; }
.terminal-os .col-handle { position: absolute; z-index: 25; width: 9px; cursor: col-resize; touch-action: none; }
.terminal-os .col-handle::after { content: ""; position: absolute; left: 3px; top: 50%; width: 3px; height: 36px; margin-top: -18px; border-radius: 2px; background: var(--muted); opacity: 0; transition: opacity 120ms ease; }
.terminal-os .col-handle:hover::after, .terminal-os .col-handle.active::after { opacity: .6; }
.terminal-os .row-handle { position: absolute; z-index: 25; height: 9px; cursor: row-resize; touch-action: none; }
.terminal-os .row-handle::after { content: ""; position: absolute; top: 3px; left: 50%; height: 3px; width: 36px; margin-left: -18px; border-radius: 2px; background: var(--muted); opacity: 0; transition: opacity 120ms ease; }
.terminal-os .row-handle:hover::after, .terminal-os .row-handle.active::after { opacity: .6; }
.terminal-os .snap-tip { position: absolute; z-index: 40; padding: calc(var(--density-pad-block) / 2) var(--density-pad-inline); border-radius: var(--density-radius); background: var(--ink); color: var(--paper); pointer-events: none; }
.terminal-os .drop-ind { position: absolute; z-index: 35; pointer-events: none; border-radius: var(--density-radius); transition: left 100ms ease, top 100ms ease, width 100ms ease, height 100ms ease; }
.terminal-os .drop-ind.stack { border: 2px solid var(--accent); background: color-mix(in srgb, var(--accent) 12%, transparent); }
.terminal-os .drop-ind.stack.bad { border-color: var(--danger); background: color-mix(in srgb, var(--danger) 10%, transparent); }
.terminal-os .drop-ind.column { width: var(--density-pad-block); margin-left: calc(var(--density-pad-block) / -2); background: var(--accent); border-radius: 2px; }
.drag-ghost { position: fixed; z-index: 500; display: flex; align-items: center; height: var(--density-row); padding: 0 calc(var(--density-gap) * 1.5); border: var(--rule); border-color: var(--accent, currentColor); border-radius: var(--density-radius); background: var(--panel, Canvas); color: var(--ink, CanvasText); white-space: nowrap; pointer-events: none; }
.terminal-os .strip-overview-layer { position: absolute; inset: 0; z-index: 12; }
.terminal-os .ov-tile { position: absolute; box-sizing: border-box; border: var(--rule); border-color: color-mix(in srgb, var(--line) 84%, var(--ink)); border-radius: var(--density-radius); box-shadow: var(--window-shadow) !important; cursor: pointer; touch-action: none; transition: left var(--desk-slide-duration) cubic-bezier(.2, 0, 0, 1), width var(--desk-slide-duration) cubic-bezier(.2, 0, 0, 1), border-color 120ms ease, transform 120ms ease; }
.terminal-os .ov-tile:hover { border-color: color-mix(in srgb, var(--ink) 40%, var(--line)); transform: translateY(-2px); }
.terminal-os .ov-tile.cur { border: 2px solid var(--accent); box-shadow: var(--window-shadow) !important; }
.terminal-os .ov-tile.cur.stacked { border-color: transparent; box-shadow: none !important; }
.terminal-os .ov-focus { position: absolute; box-sizing: border-box; border: 2px solid var(--accent); border-radius: var(--density-radius); background: color-mix(in srgb, var(--accent) 6%, transparent); pointer-events: none; transition: left 200ms cubic-bezier(.2, 0, 0, 1), width 200ms cubic-bezier(.2, 0, 0, 1); }
.terminal-os .ov-label { position: absolute; display: flex; align-items: center; gap: var(--density-pad-block); height: 20px; overflow: hidden; color: var(--muted); font-weight: 500; white-space: nowrap; pointer-events: none; transition: left 200ms cubic-bezier(.2, 0, 0, 1); }
.terminal-os .ov-label .provider-icon { width: var(--nav-compact-icon-size); height: var(--nav-compact-icon-size); flex: none; }
.terminal-os .ov-label.cur { color: var(--ink); font-weight: 600; }
.terminal-os .room-footer-panes { display: flex; flex: 0 0 auto; align-items: center; gap: calc(var(--density-pad-block) / 2); min-width: 0; }
.terminal-os .room-footer-step { width: var(--density-row-compact); height: var(--density-row-compact); }
.terminal-os .room-footer-step[data-action="room-panes-previous"] .icon { transform: scaleX(-1); }
.terminal-os .room-minimap { position: relative; flex: 0 0 76px; width: 76px; height: 16px; margin-inline: var(--density-gap); border-radius: calc(var(--density-radius) / 2); background: color-mix(in srgb, var(--ink) 5%, transparent); cursor: pointer; touch-action: none; user-select: none; }
@container room-footer (max-width: 560px) { .terminal-os .room-footer-field[data-room-name] { display: none; } .terminal-os .room-minimap { margin-inline: var(--density-pad-block); } }
.terminal-os .mm-col { position: absolute; top: 3px; bottom: 3px; display: flex; flex-direction: column; gap: calc(var(--density-pad-block) / 2); transition: left 160ms ease, width 160ms ease; }
.terminal-os .mm-pane { flex: 1 1 0; min-height: 2px; border-radius: 2px; background: color-mix(in srgb, var(--muted) 56%, transparent); }
.terminal-os .mm-pane.focus { background: var(--accent); }
.terminal-os .mm-view { position: absolute; top: 0; bottom: 0; border: 1.5px solid color-mix(in srgb, var(--ink) 56%, var(--line)); border-radius: calc(var(--density-radius) / 2); background: color-mix(in srgb, var(--accent) 12%, transparent); pointer-events: none; transition: left 160ms ease, width 160ms ease; }
.terminal-os .mm-edge { position: absolute; top: calc(50% - 12px); height: 24px; width: 24px; cursor: col-resize; pointer-events: auto; touch-action: none; outline: none; }
.terminal-os .mm-edge.left { left: -12px; }
.terminal-os .mm-edge.right { right: -12px; }
.terminal-os .mm-edge::after { content: ""; position: absolute; top: 5px; bottom: 5px; left: 11px; width: 1px; background: transparent; }
.terminal-os .mm-edge:hover::after, .terminal-os .mm-edge:focus-visible::after { left: 10px; width: 3px; border-radius: 1.5px; background: var(--accent); }
.terminal-os .mm-edge[aria-disabled="true"] { cursor: inherit; pointer-events: none; }
@media (pointer: coarse) { .terminal-os .mm-edge { top: calc(50% - 19px); height: 38px; } .terminal-os .mm-edge::after { top: 12px; bottom: 12px; } }
@container room-footer (max-width: 480px) { .terminal-os .room-window-footer:not([data-sub-agents-footer]) { gap: var(--density-pad-block); } .terminal-os .room-window-footer:not([data-sub-agents-footer]) .room-footer-context { gap: var(--density-pad-block); } .terminal-os .room-window-footer:not([data-sub-agents-footer]) .room-minimap { margin-inline: calc(var(--density-pad-block) / 2); } .terminal-os .room-window-footer:not([data-sub-agents-footer]) .room-agent-summary, .terminal-os .room-window-footer:not([data-sub-agents-footer]) .room-footer-fullscreen { display: none; } }
.terminal-os .room-hidden .nav-row-count { margin-left: auto; }
.terminal-os .room-agent-item { position: relative; display: grid; }
.terminal-os .room-agent-menu-trigger { position: absolute; top: 3px; right: var(--density-pad-inline); display: grid; width: 20px; height: 20px; padding: 0; place-items: center; border: 0; border-radius: var(--density-radius); background: transparent; color: var(--muted); opacity: 0; pointer-events: none; cursor: pointer; }
.terminal-os .room-agent-menu-trigger .icon { width: var(--nav-compact-icon-size); height: var(--nav-compact-icon-size); }
.terminal-os .room-agent-item:is(:hover, :focus-within, .menu-open) .room-agent-menu-trigger { opacity: 1; pointer-events: auto; }
.terminal-os .room-agent-item:is(:hover, :focus-within, .menu-open) .room-agent-state { visibility: hidden; }
.terminal-os .room-agent-item:is(:hover, :focus-within, .menu-open) .room-agent-state .agent-dot { animation-play-state: paused; }
.terminal-os .room-agent-menu-trigger:hover, .terminal-os .room-agent-menu-trigger[aria-expanded="true"] { background: var(--surface-hover); color: var(--ink); }
.terminal-os .room-agent-item.menu-open > .room-agent-row { background: var(--surface-hover); color: var(--ink); }
.terminal-os .inner-panel-collapsed .room-agent-row { position: relative; width: 100%; min-height: 44px; height: 44px; grid-template-rows: auto auto; align-content: center; justify-items: center; gap: calc(var(--density-pad-block) / 2); padding: var(--density-pad-block) 0; border: var(--rule); border-color: color-mix(in srgb, var(--line) 58%, transparent); border-radius: var(--density-radius); background: color-mix(in srgb, var(--panel) 65%, transparent); transition: background 120ms ease, border-color 120ms ease; }
.terminal-os .inner-panel-collapsed .room-agent-row:hover { border-color: color-mix(in srgb, var(--line) 90%, var(--ink)); background: var(--surface-hover); }
.terminal-os .inner-panel-collapsed .room-agent-row.active { border-color: var(--accent); background: color-mix(in srgb, var(--accent) 12%, var(--surface-selected)); outline: 0; }
.terminal-os .inner-panel-collapsed .room-agent-row .compact-item-initial { display: block; font-weight: 600; line-height: 1.25; color: var(--ink); }
.terminal-os .inner-panel-collapsed .room-agent-content, .terminal-os .inner-panel-collapsed .room-agent-primary { display: contents; }
.terminal-os .inner-panel-collapsed .room-agent-primary > strong, .terminal-os .inner-panel-collapsed .room-agent-state time, .terminal-os .inner-panel-collapsed .room-agent-worktree, .terminal-os .inner-panel-collapsed .room-agent-route, .terminal-os .inner-panel-collapsed .room-agent-menu-trigger { display: none; }
.terminal-os .inner-panel-collapsed .room-agent-state { position: absolute; top: var(--density-pad-block); right: var(--density-pad-block); width: auto; height: auto; display: grid; grid-template-columns: auto; place-items: center; }
.terminal-os .inner-panel-collapsed .room-agent-state .agent-dot { grid-area: 1 / 1; outline: 2px solid var(--paper); }
.terminal-os .inner-panel-collapsed .room-agent-item:is(:hover, :focus-within, .menu-open) .room-agent-state { visibility: visible; }
.terminal-os .inner-panel-collapsed .room-agent-secondary { display: grid; grid-template-columns: auto; justify-content: center; }
.terminal-os .room-agent-menu .agent-option-row { grid-template-columns: minmax(0, 1fr) var(--nav-compact-icon-size); cursor: pointer; text-align: left; }
.terminal-os .room-agent-menu .agent-option-row > span { color: var(--ink); }
.terminal-os .room-agent-menu .agent-option-row > .icon { width: var(--nav-compact-icon-size); height: var(--nav-compact-icon-size); justify-self: end; }
.terminal-os .agent-details-actions .agent-option-row { grid-template-columns: minmax(0, 1fr) var(--nav-compact-icon-size); }
.terminal-os .agent-details-actions .agent-option-row > span { color: var(--ink); }
.terminal-os .agent-details-actions .agent-option-row > .icon { width: var(--nav-compact-icon-size); height: var(--nav-compact-icon-size); justify-self: end; }
.terminal-os .room-agent-menu .agent-option-row:hover, .terminal-os .room-agent-menu .agent-option-row[aria-expanded="true"] { background: var(--surface-hover); }
`
