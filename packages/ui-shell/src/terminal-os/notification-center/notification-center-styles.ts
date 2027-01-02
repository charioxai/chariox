// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The Notification center lays out a tiled canvas of uniform-height cards (header / title / scrollable message / actions),
// standard prototype tokens, two type sizes inherited from prototype-styles.ts, zero red anywhere, and one-row card buttons.
export const notificationCenterStyles = `
.terminal-os .center-view .machines-tabs .window-action { width:var(--density-row-compact); height:var(--density-row-compact); margin-bottom:var(--density-pad-block); border:var(--rule); border-color:transparent; border-radius:var(--density-radius); background:transparent; color:var(--muted); }
.terminal-os .center-view .machines-tabs .window-action:hover { background:var(--surface-hover); color:var(--ink); }
.terminal-os .center-view .machines-tabs .window-action .icon { width:var(--nav-compact-icon-size); height:var(--nav-compact-icon-size); }
.terminal-os .center-view > .placeholder-view { flex:1 1 auto; min-height:0; background:transparent; }
.terminal-os .center-view .inventory-table-scroll > .placeholder-view { min-height:0; padding:calc(var(--density-gap) * 6) calc(var(--density-gap) * 3); background:transparent; }
.terminal-os .center-view .placeholder-view > strong { color:var(--ink); font-weight:500; }
.terminal-os .center-view .machines-tabs .window-action[aria-pressed="true"] { background:var(--surface-selected); color:var(--ink); }
.terminal-os .center-list { display:grid; align-content:start; gap:calc(var(--density-gap) * 2.25); min-width:0; }
.terminal-os .center-filters { display:flex; flex-wrap:nowrap; align-items:center; gap:calc(var(--density-gap) * 1.25); min-width:0; }
.terminal-os .center-filter-menu-button { display:inline-flex; align-items:center; gap:calc(var(--density-pad-block) * 0.75); flex:0 1 auto; min-width:0; max-width:50%; height:var(--density-row-compact); padding:0 var(--density-pad-inline); border:0; border-radius:var(--density-radius); background:transparent; color:var(--muted); font:inherit; white-space:nowrap; }
.terminal-os .center-filter-menu-button:hover, .terminal-os .center-filter-menu-button:focus-visible, .terminal-os .center-filter-menu-button[aria-expanded="true"] { background:var(--surface-hover); color:var(--ink); outline:0; }
.terminal-os .center-filter-menu-button.is-filtered { color:var(--ink); font-weight:500; }
.terminal-os .center-filter-menu-label { min-width:0; overflow:hidden; text-overflow:ellipsis; white-space:nowrap; }
.terminal-os .center-filter-chevron { width:var(--nav-compact-icon-size); height:var(--nav-compact-icon-size); flex:0 0 auto; transform:rotate(90deg); color:var(--muted); }
.terminal-os .center-filter-option { display:flex; align-items:center; gap:var(--density-gap); }
.terminal-os .center-filter-option > span { flex:1 1 auto; min-width:0; overflow:hidden; text-overflow:ellipsis; white-space:nowrap; }
.terminal-os .center-filter-pill { display:inline-flex; align-items:center; height:var(--density-row-compact); padding:0 var(--density-pad-inline); border:var(--rule); border-radius:var(--density-radius); background:var(--panel); color:var(--muted); font:inherit; white-space:nowrap; }
.terminal-os .center-filter-pill:hover, .terminal-os .center-filter-pill:focus-visible { background:var(--surface-hover); color:var(--ink); outline:0; }
.terminal-os .center-filter-pill.is-active { border-color:var(--ink); background:var(--surface-selected); color:var(--ink); font-weight:500; }
.terminal-os .center-section-actions { display:inline-flex; align-items:center; gap:calc(var(--density-gap) * 0.75); }
.terminal-os .center-group-header { display:flex; align-items:center; justify-content:space-between; gap:var(--density-gap); min-width:0; }
.terminal-os .center-origin-badge { display:flex; flex-direction:column; gap:calc(var(--density-pad-block) * 0.35); min-width:0; width:100%; }
.terminal-os .center-origin-head { display:inline-flex; max-width:100%; align-items:center; gap:calc(var(--density-pad-block) * 0.75); min-width:0; }
.terminal-os .center-origin-icon { width:var(--nav-compact-icon-size); height:var(--nav-compact-icon-size); flex:0 0 auto; color:var(--muted); }
.terminal-os .center-origin-app-icon { border-radius:calc(var(--density-radius) / 2); object-fit:cover; display:block; }
.terminal-os .center-origin-label { color:var(--ink); font-weight:600; min-width:0; overflow:hidden; text-overflow:ellipsis; white-space:nowrap; }
.terminal-os .center-origin-context { display:inline-flex; align-items:center; gap:calc(var(--density-pad-block) * 0.75); min-width:0; color:var(--muted); line-height:1.3; }
.terminal-os .center-origin-room { flex:0 0 auto; max-width:100%; min-width:0; overflow:hidden; text-overflow:ellipsis; white-space:nowrap; color:var(--muted); }
.terminal-os .center-origin-context[data-has-machine="true"] .center-origin-room { max-width:calc(100% - var(--density-gap) * 8); }
.terminal-os .center-origin-sep { flex:0 0 auto; color:var(--muted); opacity:0.65; }
.terminal-os .center-origin-machine-wrap { display:inline-flex; align-items:center; gap:calc(var(--density-pad-block) * 0.6); min-width:0; flex:0 1 auto; }
.terminal-os .center-origin-machine-wrap .kernel-status-dot { width:calc(var(--density-pad-block) * 1.75); height:calc(var(--density-pad-block) * 1.75); flex:0 0 auto; margin:0; }
.terminal-os .center-origin-machine { color:var(--muted); font-weight:400; min-width:0; overflow:hidden; text-overflow:ellipsis; white-space:nowrap; }
.terminal-os .center-list .workflow-settings-section { display:grid; gap:var(--density-gap); min-width:0; }
.terminal-os .center-list .workflow-settings-section > header { display:flex; align-items:center; justify-content:space-between; gap:var(--density-gap); min-height:var(--density-row-compact); margin-bottom:0; color:var(--muted); }
.terminal-os .center-card-grid { display:grid; grid-template-columns:repeat(auto-fill, minmax(calc(var(--workflow-settings-width) - var(--top-h)), 1fr)); gap:calc(var(--density-gap) * 1.5); align-items:stretch; min-width:0; }
.terminal-os .center-group-section { display:grid; gap:var(--density-gap); min-width:0; }
.terminal-os .center-group { margin:var(--density-pad-block) 0 0; color:var(--ink); line-height:1.3; }
.terminal-os .center-group-section:first-child .center-group { margin-top:0; }
.terminal-os .center-card { display:flex; flex-direction:column; min-width:0; padding:calc(var(--density-gap) * 1.5); border:var(--rule); border-radius:var(--density-radius); background:var(--panel); color:var(--ink); }
.terminal-os .center-card-grid > .center-card { display:grid; grid-template-rows:calc(var(--ui-text) * 3.1) minmax(calc(var(--ui-text) * 1.45), auto) minmax(0, 1fr) auto; row-gap:var(--density-gap); height:calc(var(--ui-text) * 16.5); min-height:calc(var(--ui-text) * 16.5); max-height:calc(var(--ui-text) * 16.5); overflow:hidden; margin-bottom:0; }
.terminal-os .center-card-grid > .center-card:is([data-command-approval-card="true"], [data-has-inline-reply="true"]) { grid-template-rows:minmax(calc(var(--ui-text) * 2.65), auto) minmax(calc(var(--ui-text) * 1.3), auto) minmax(0, 1fr) auto; row-gap:calc(var(--density-gap) * 0.5); padding:calc(var(--density-gap) * 1.25) calc(var(--density-gap) * 1.5); }
.terminal-os .center-card-grid > .center-card:is([data-command-approval-card="true"], [data-has-inline-reply="true"]) > .center-card-head { min-height:calc(var(--ui-text) * 2.65); }
.terminal-os .center-card-grid > .center-card[data-has-inline-reply="true"] > .center-card-message { line-height:1.4; }
.terminal-os .center-card-grid > .center-card:is([data-command-approval-card="true"], [data-has-inline-reply="true"]) > .center-card-foot { padding-top:0; gap:var(--density-pad-block); }
.terminal-os .center-card-grid > .center-card[data-body-empty="true"] { grid-template-rows:calc(var(--ui-text) * 3.1) minmax(0, 1fr) auto; }
.terminal-os .center-card:hover { border-color:var(--pane-focus-border); background:var(--surface-hover); }
.terminal-os .center-card-head { display:flex; flex-direction:column; justify-content:flex-start; gap:calc(var(--density-pad-block) / 2); min-width:0; min-height:calc(var(--ui-text) * 3.1); }
.terminal-os .center-card-top { display:flex; align-items:flex-start; justify-content:space-between; gap:var(--density-gap); min-height:calc(var(--density-gap) * 2.5); }
.terminal-os .center-card-top[data-has-origin-badge="true"] { display:grid; grid-template-columns:minmax(0, 1fr) auto; align-items:center; column-gap:var(--density-gap); row-gap:calc(var(--density-pad-block) * 0.35); }
.terminal-os .center-card-top[data-has-origin-badge="true"] > .center-card-kind,
.terminal-os .center-card-top[data-has-origin-badge="true"] .center-origin,
.terminal-os .center-card-top[data-has-origin-badge="true"] .center-origin-badge { display:contents; }
.terminal-os .center-card-top[data-has-origin-badge="true"] .center-origin-head { grid-column:1; grid-row:1; }
.terminal-os .center-card-top[data-has-origin-badge="true"] > .center-card-meta { grid-column:2; grid-row:1; justify-self:end; }
.terminal-os .center-card-top[data-has-origin-badge="true"] .center-origin-context { grid-column:1 / -1; grid-row:2; display:flex; width:100%; }
.terminal-os .center-card-kind { display:flex; flex:1 1 0; max-width:100%; flex-wrap:wrap; align-items:flex-start; gap:calc(var(--density-gap) * 0.75); min-width:0; }
.terminal-os .center-card .work-kind { color:var(--muted); font-weight:400; line-height:1.2; overflow:hidden; text-overflow:ellipsis; white-space:nowrap; }
.terminal-os .center-card-meta { display:inline-flex; align-items:center; gap:calc(var(--density-pad-block) / 2); flex:0 0 auto; margin-right:calc(var(--density-pad-block) * -1); }
.terminal-os .center-card-time { color:var(--muted); font-variant-numeric:tabular-nums; line-height:1; white-space:nowrap; padding-right:calc(var(--density-pad-block) / 2); }
.terminal-os .center-card .center-origin { display:block; width:100%; min-width:0; max-width:100%; color:var(--ink); line-height:1.35; }
.terminal-os .center-card-labels { display:flex; flex-wrap:wrap; gap:calc(var(--density-pad-block) * 1.25); margin-top:calc(var(--density-pad-block) / 2); min-width:0; }
.terminal-os .center-card-label { display:inline-flex; align-items:center; max-width:100%; padding:calc(var(--density-pad-block) / 4) calc(var(--density-pad-block) * 1.5); border:var(--rule); border-radius:calc(var(--density-radius) * 0.75); background:color-mix(in srgb, var(--desktop) 55%, var(--panel)); color:var(--muted); line-height:1.35; overflow:hidden; text-overflow:ellipsis; white-space:nowrap; }
.terminal-os .center-card-body { display:block; width:100%; min-width:0; margin:0; padding:0; border:0; border-radius:calc(var(--density-radius) / 2); background:transparent; color:var(--ink); font:inherit; text-align:left; line-height:1.45; overflow-wrap:anywhere; }
.terminal-os .center-card-title { display:-webkit-box; -webkit-line-clamp:2; -webkit-box-orient:vertical; overflow:hidden; font-weight:500; white-space:normal; overflow-wrap:anywhere; align-self:start; }
.terminal-os .center-card-message { position:relative; min-width:0; min-height:0; overflow-y:auto; overscroll-behavior:contain; scrollbar-width:none; color:var(--ink); line-height:1.48; overflow-wrap:anywhere; text-align:left; }
.terminal-os .center-card-message::-webkit-scrollbar { display:none; }
.terminal-os .center-card-message[data-scrollable="true"] { padding-right:calc(var(--density-pad-block) * 2.5); }
.terminal-os .center-card-scroll-rail { display:none; pointer-events:none; position:sticky; top:0; float:right; width:var(--density-pad-block); height:var(--scroll-rail-h, 0px); margin-right:calc(var(--density-pad-block) * -2); margin-bottom:calc(var(--scroll-rail-h, 0px) * -1); border-radius:var(--density-radius); background:color-mix(in srgb, var(--muted) 18%, transparent); }
.terminal-os .center-card-message[data-overflow-bottom="true"] > .center-card-scroll-rail { display:block; }
.terminal-os .center-card-scroll-thumb { display:block; width:100%; height:var(--scroll-thumb-h, 35%); transform:translate3d(0, var(--scroll-thumb-y, 0px), 0); border-radius:var(--density-radius); background:color-mix(in srgb, var(--muted) 62%, transparent); }
.terminal-os .center-card-message[data-overflow-bottom="true"] { -webkit-mask-image:linear-gradient(to bottom, var(--ink) calc(100% - var(--density-gap) * 3), transparent 100%); mask-image:linear-gradient(to bottom, var(--ink) calc(100% - var(--density-gap) * 3), transparent 100%); }
.terminal-os .center-card-message[data-overflow-top="true"] { -webkit-mask-image:linear-gradient(to bottom, transparent 0%, var(--ink) calc(var(--density-gap) * 3)); mask-image:linear-gradient(to bottom, transparent 0%, var(--ink) calc(var(--density-gap) * 3)); }
.terminal-os .center-card-message[data-overflow-top="true"][data-overflow-bottom="true"] { -webkit-mask-image:linear-gradient(to bottom, transparent 0%, var(--ink) calc(var(--density-gap) * 3), var(--ink) calc(100% - var(--density-gap) * 3), transparent 100%); mask-image:linear-gradient(to bottom, transparent 0%, var(--ink) calc(var(--density-gap) * 3), var(--ink) calc(100% - var(--density-gap) * 3), transparent 100%); }
.terminal-os .center-card-note { display:block; color:var(--ink); white-space:pre-wrap; overflow-wrap:anywhere; }
.terminal-os .center-card-note.has-inline-code code { padding:calc(var(--density-pad-block) / 4) var(--tooltip-radius); border:var(--rule); border-radius:calc(var(--density-radius) / 2); background:var(--paper); color:var(--ink); word-break:break-word; }
.terminal-os .center-card-command-approval { display:grid; grid-template-columns:minmax(0, 1fr); gap:var(--density-pad-block); min-width:0; }
.terminal-os .center-card-command { min-width:0; max-width:100%; }
.terminal-os .center-card-command-approval .ap-code { margin:0; }
.terminal-os .center-card-approval-meta { display:grid; grid-template-columns:auto minmax(0, 1fr); gap:var(--density-gap); align-items:baseline; min-width:0; }
.terminal-os .center-card-approval-label { color:var(--muted); font-weight:500; white-space:nowrap; }
.terminal-os .center-card-approval-value { min-width:0; color:var(--ink); white-space:pre-wrap; overflow-wrap:anywhere; }
.terminal-os .center-card-sudo-body { display:flex; flex-direction:column; gap:var(--density-pad-block); }
.terminal-os .center-card-sudo-title { display:block; color:var(--ink); font-weight:600; line-height:1.35; }
.terminal-os .center-card-sudo-request { display:block; color:var(--ink); line-height:1.45; white-space:normal; overflow-wrap:anywhere; }
.terminal-os .center-card-details { margin-top:var(--density-gap); color:var(--muted); line-height:1.45; }
.terminal-os .center-card-details summary { cursor:var(--cursor-pointer); color:var(--muted); user-select:none; }
.terminal-os .center-card-details summary:hover, .terminal-os .center-card-details summary:focus-visible { color:var(--ink); outline:0; }
.terminal-os .center-card-details-policy { margin:var(--density-pad-block) 0 0; color:var(--muted); overflow-wrap:anywhere; }
.terminal-os .center-card-details-task { margin:var(--density-pad-block) 0 0; padding:var(--density-gap); border:var(--rule); border-radius:calc(var(--density-radius) * 0.75); background:var(--paper); color:var(--ink); font:inherit; white-space:pre-wrap; overflow-wrap:anywhere; }
.terminal-os button.center-card-body { cursor:var(--cursor-pointer); }
.terminal-os button.center-card-body:focus-visible { outline:calc(var(--density-pad-block) / 4) solid var(--pane-focus-border); outline-offset:calc(var(--density-pad-block) / 2); }
.terminal-os .center-card-body span { display:inline; color:inherit; white-space:normal; overflow:visible; text-overflow:clip; line-height:inherit; }
.terminal-os .center-card-body.has-inline-code { line-height:1.7; }
.terminal-os .center-card-body code { padding:calc(var(--density-pad-block) / 4) var(--tooltip-radius); border:var(--rule); border-radius:calc(var(--density-radius) / 2); background:var(--paper); color:var(--ink); word-break:break-word; }
.terminal-os .center-card-preview { display:grid; grid-template-columns:minmax(calc(var(--density-row) * 2), auto) minmax(0, 1fr); gap:calc(var(--density-pad-block) / 2) var(--density-gap); margin:0; padding:var(--density-gap); border:var(--rule); border-radius:calc(var(--density-radius) * 0.75); background:var(--paper); color:var(--ink); }
.terminal-os .center-card-preview > div { display:grid; grid-column:1 / -1; grid-template-columns:subgrid; align-items:baseline; }
.terminal-os .center-card-preview dt { color:var(--muted); white-space:nowrap; }
.terminal-os .center-card-preview dd { margin:0; color:var(--ink); white-space:pre-wrap; overflow-wrap:anywhere; }
.terminal-os .center-list section[aria-label="For your information"] .center-card.is-read :is(.center-card-body, .center-card-message, .center-card-note) { color:var(--muted); }
.terminal-os .center-card-foot { margin-top:auto; padding-top:var(--density-pad-block); display:flex; flex-direction:column; gap:calc(var(--density-gap) * 0.75); min-width:0; }
.terminal-os .center-card-foot.is-empty { padding-top:0; }
.terminal-os .center-card-reply { display:flex; flex-wrap:nowrap; align-items:center; gap:calc(var(--density-gap) * 0.75); min-width:0; margin:0; }
.terminal-os .center-card-reply input { flex:1 1 0; min-width:0; height:var(--density-row-compact); padding:0 var(--density-pad-inline); border:var(--rule); border-radius:calc(var(--density-radius) * 0.75); background:var(--paper); color:var(--ink); font:inherit; }
.terminal-os .center-card-reply input:focus { border-color:var(--pane-focus-border); outline:0; }
.terminal-os .center-card-reply input::placeholder { color:color-mix(in srgb, var(--muted) 78%, transparent); }
.terminal-os .center-card-reply > .work-icon-action.work-choice { flex:0 0 auto; }
.terminal-os .center-card-actions { display:flex; flex-wrap:nowrap; align-items:center; gap:calc(var(--density-gap) * 0.75); min-width:0; }
.terminal-os .center-view .center-card .work-icon-action.work-choice { display:inline-flex; align-items:center; justify-content:center; width:auto; height:var(--density-row-compact); padding:0 calc(var(--density-pad-inline) + var(--density-pad-block) / 4); border:var(--rule); border-radius:calc(var(--density-radius) * 0.75); background:var(--panel); color:var(--ink); white-space:nowrap; text-decoration:none; }
.terminal-os .center-card-actions > .work-icon-action.work-choice { flex:0 1 auto; min-width:0; max-width:100%; overflow:hidden; text-overflow:ellipsis; }
.terminal-os .center-view .center-card .work-icon-action.work-choice:hover, .terminal-os .center-view .center-card .work-icon-action.work-choice:focus-visible { background:var(--surface-hover); color:var(--ink); }
.terminal-os .center-view .center-card .work-icon-action.work-choice.primary { border-color:var(--ink); background:var(--ink); color:var(--paper); }
.terminal-os .center-view .center-card .work-icon-action.work-choice.primary:hover, .terminal-os .center-view .center-card .work-icon-action.work-choice.primary:focus-visible { background:color-mix(in srgb, var(--ink) 85%, var(--paper)); color:var(--paper); }
.terminal-os .center-menu-divider { margin:var(--density-pad-block) 0; border:0; border-top:var(--rule); }
.terminal-os .center-split { display:flex; min-height:0; flex:1 1 auto; gap:calc(var(--density-gap) * 1.5); }
.terminal-os .center-split > .inventory-table-scroll { flex:1 1 auto; min-width:0; }
.terminal-os .center-view .inventory-table { min-width:0; }
.terminal-os .center-view [data-inventory-table] tbody tr > :is(th, td:first-child) { color:var(--ink); font-weight:500; }
.terminal-os .center-view [data-inventory-table] tbody tr > td:nth-child(5) { font-variant-numeric:tabular-nums; }
.terminal-os .center-view [data-inventory-table] .window-action { color:color-mix(in srgb, var(--ink) 80%, var(--muted)); }
.terminal-os .center-view .machines-status-paused { color:var(--muted); }
.terminal-os .center-view [data-inventory-table] tbody tr[aria-selected="true"] > :is(th, td:first-child) { font-weight:600; }
.terminal-os .center-view tr[data-select] { cursor:var(--cursor-pointer); }
.terminal-os .center-row-open { display:block; width:100%; padding:0; border:0; background:transparent; color:inherit; font:inherit; text-align:left; cursor:var(--cursor-pointer); }
.terminal-os .center-row-open:focus-visible { outline:calc(var(--density-pad-block) / 2) solid var(--accent); outline-offset:calc(var(--density-pad-block) / 2); border-radius:var(--density-pad-block); }
.terminal-os .center-inspector { position:static; flex:0 0 var(--workflow-settings-width); width:var(--workflow-settings-width); height:auto; align-self:stretch; border:var(--rule); border-radius:var(--density-radius); }
.terminal-os .center-inspector .workflow-settings-section:first-child { margin-top:0; padding-top:0; }
.terminal-os .center-inspector .workflow-settings-section:first-child > header { color:var(--ink); font-weight:600; }
.terminal-os .center-text { margin:0; line-height:1.45; }
.terminal-os .center-text + .center-trace { margin-top:calc(var(--density-gap) * 1.5); padding-top:calc(var(--density-gap) * 1.25); border-top:var(--rule); }
.terminal-os .center-trace { display:grid; gap:var(--density-gap); margin:0; padding:0; list-style:none; }
.terminal-os .center-trace li { display:grid; grid-template-columns:calc(var(--density-gap) * 6) minmax(0, 1fr) auto; gap:calc(var(--density-gap) * 1.25); align-items:start; }
.terminal-os .center-trace time { color:var(--muted); font-variant-numeric:tabular-nums; }
.terminal-os .center-trace strong { display:block; font-weight:500; }
.terminal-os .center-trace small { display:block; color:var(--muted); }
.terminal-os .center-view .workflow-settings-actions { display:flex; flex-wrap:wrap; justify-content:flex-end; gap:var(--density-gap); margin-top:calc(var(--density-gap) * 1.5); padding-top:calc(var(--density-gap) * 1.25); border-top:var(--rule); }
.terminal-os .center-view .workflow-settings-actions .button-inverted { height:var(--density-row-compact); min-height:var(--density-row-compact); border-radius:var(--density-radius); }
@container (max-width: 704px) {
  .terminal-os .center-split { flex-direction:column; gap:calc(var(--density-gap) * 1.5); }
  .terminal-os .center-split[data-has-inspector="true"] > .inventory-table-scroll { flex:0 1 auto; max-height:44%; }
  .terminal-os .center-view [data-inventory-table] > tbody > tr { --center-value-gap:calc(var(--density-pad-inline) * 2 + var(--size-6)); flex-wrap:wrap; align-items:center; gap:var(--density-pad-block) var(--center-value-gap); padding:var(--density-gap) var(--density-pad-inline); border-radius:var(--density-radius); overflow:clip; }
  .terminal-os .center-view [data-inventory-table] > tbody > tr > :is(th, td:first-child) { display:block; flex:1 1 0; order:0; min-width:0; padding:0; border:0; color:var(--ink); font-weight:500; }
  .terminal-os .center-view [data-inventory-table] > tbody > tr > th > .phone-service-row { padding:0; }
  .terminal-os .center-view [data-inventory-table] > tbody > tr[aria-selected="true"] > :is(th, td:first-child) { font-weight:600; }
  .terminal-os .center-view [data-inventory-table] > tbody > tr > td:last-child { display:flex; align-items:center; flex:0 0 auto; order:1; margin-left:calc(var(--density-gap) - var(--center-value-gap)); padding:0; border:0; }
  .terminal-os .center-view [data-inventory-table] > tbody > tr > td:nth-child(2):not(:last-child) { display:block; flex:1 0 100%; order:2; padding:0; border:0; color:var(--muted); }
  .terminal-os .center-view [data-inventory-table] > tbody > tr > td:nth-child(n+3):not(:last-child) { position:relative; display:inline-flex; align-items:baseline; gap:var(--density-gap); order:3; padding:0; border:0; color:var(--muted); line-height:1.45; }
  /* The dot stands in the middle of the gap before its value. The gap is wider than the row's padding on both sides of the dot, so the dot of a value that starts a line lies outside the row, which cuts it off. */
  .terminal-os .center-view [data-inventory-table] > tbody > tr > td:nth-child(n+4):not(:last-child)::before { content:"·"; position:absolute; right:100%; width:var(--center-value-gap); text-align:center; opacity:0.65; }
  .terminal-os .center-inspector { flex:0 0 auto; width:100%; min-width:0; max-width:100%; height:auto; align-self:stretch; }
}
@container (max-width: 544px) {
  .terminal-os .center-card-grid { grid-template-columns:minmax(0, 1fr); column-gap:calc(var(--density-gap) * 1.25); }
  .terminal-os .center-card { padding:calc(var(--density-gap) * 1.5) calc(var(--density-gap) * 1.75); }
  .terminal-os .center-view .center-card .work-icon-action.work-choice, .terminal-os .center-card-reply input { height:calc(var(--top-h) + var(--density-pad-block) / 2); }
}
.terminal-os .center-filters .center-group-toggle { margin-left:auto; flex:0 0 auto; width:var(--density-row-compact); height:var(--density-row-compact); border:var(--rule); border-color:transparent; border-radius:var(--density-radius); background:transparent; color:var(--muted); }
.terminal-os .center-filters .center-group-toggle:hover, .terminal-os .center-filters .center-group-toggle:focus-visible { background:var(--surface-hover); color:var(--ink); }
.terminal-os .center-filters .center-group-toggle[aria-pressed="true"] { background:var(--surface-selected); color:var(--ink); }
.terminal-os .center-filters .center-group-toggle .icon { width:var(--nav-compact-icon-size); height:var(--nav-compact-icon-size); }
@media (max-width: 700px) {
  .terminal-os .center-view .machines-tabs .window-action,
  .terminal-os .center-filters .center-group-toggle {
    width:var(--touch-target);
    height:var(--touch-target);
    min-width:var(--touch-target);
    min-height:var(--touch-target);
  }
  .terminal-os .center-filter-menu-button,
  .terminal-os .center-filter-pill {
    min-height:var(--touch-target);
    height:auto;
  }
  .terminal-os .shell .provider-menu.center-filter-menu[data-phone-sheet] {
    inset:auto calc(var(--px) * -1) 0 !important;
    height:auto;
    max-height:75dvh !important;
    padding-bottom:max(var(--density-gap), env(safe-area-inset-bottom));
  }
  /* Single-column phone lists have no sibling column to align via subgrid; use independent flex cards with content-visibility:auto. */
  .terminal-os .center-card-grid {
    display:flex;
    flex-direction:column;
    gap:calc(var(--density-gap) * 1.25);
  }
  .terminal-os .center-card-grid > .center-card {
    display:flex;
    flex-direction:column;
    gap:var(--density-gap);
    height:calc(var(--ui-text) * 17.5);
    min-height:calc(var(--ui-text) * 17.5);
    max-height:calc(var(--ui-text) * 17.5);
    overflow:hidden;
    margin-bottom:0;
    content-visibility:auto;
    contain-intrinsic-size:auto calc(var(--ui-text) * 17.5);
    contain:layout style;
  }
  .terminal-os .center-card-grid > .center-card:is([data-command-approval-card="true"], [data-has-inline-reply="true"]) {
    gap:calc(var(--density-gap) * 0.5);
    padding:calc(var(--density-gap) * 1.25) calc(var(--density-gap) * 1.75);
  }
  .terminal-os .center-card-grid > .center-card > .center-card-head,
  .terminal-os .center-card-grid > .center-card > .center-card-title,
  .terminal-os .center-card-grid > .center-card > .center-card-foot {
    flex:0 0 auto;
  }
  .terminal-os .center-card-grid > .center-card > button.center-card-title {
    min-height:var(--touch-target);
    box-sizing:border-box;
  }
  .terminal-os .center-view .center-card :is(.work-icon-action.work-choice, .button-danger),
  .terminal-os .center-card-reply input {
    min-height:var(--touch-target);
    height:auto;
  }
  .terminal-os .center-card-grid > .center-card > .center-card-message {
    flex:1 1 0;
    min-height:0;
    max-height:none;
  }
  .terminal-os .center-view .center-row-open {
    display:flex;
    align-items:center;
    min-height:var(--touch-target);
  }
  .terminal-os .center-view [data-inventory-table] .window-action,
  .terminal-os .center-view .center-card-meta .window-action,
  .terminal-os .center-inspector .workflow-inspector-head .window-action {
    width:var(--touch-target);
    height:var(--touch-target);
    min-width:var(--touch-target);
    min-height:var(--touch-target);
  }
  .terminal-os .center-view .center-card .work-icon-action.work-choice,
  .terminal-os .center-view .center-card .center-card-reply input {
    height:auto;
    min-height:var(--touch-target);
    box-sizing:border-box;
  }
  .terminal-os .center-view :is(.center-group-header, .center-section-actions, .workflow-settings-actions) :is(button.button-secondary.button-secondary, button.button-inverted.button-inverted),
  .terminal-os .center-inspector :is(.workflow-settings-actions button.button-secondary.button-secondary, .workflow-settings-actions button.button-inverted.button-inverted, .center-trace button.button-secondary.button-secondary) {
    height:auto;
    min-height:var(--touch-target);
  }
}
`
