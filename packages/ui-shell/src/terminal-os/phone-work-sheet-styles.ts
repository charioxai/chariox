// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
export const phoneWorkSheetStyles = `
@media (max-width: 700px) {
  dialog.ds-modal[data-has-phone-sheet="true"] {
    inset: 0; box-sizing: border-box; margin: 0; padding: 0; width: 100%; max-width: none; max-height: none; height: 100dvh;
  }
  dialog.ds-modal > .ds-modal-inner[data-phone-sheet] {
    box-sizing: border-box; width: 100%; max-width: none; height: var(--phone-sheet-height,100dvh); max-height: none;
    overflow: auto; overscroll-behavior: contain; border-radius: 0;
    padding: env(safe-area-inset-top) max(0.75rem,env(safe-area-inset-right)) env(safe-area-inset-bottom) max(0.75rem,env(safe-area-inset-left));
  }
  .ds-modal .phone-sheet-controls button { display: flex; align-items: center; min-height: var(--touch-target); gap: 0.375rem; background: transparent; color: inherit; border: 0; }
  .ds-modal .phone-sheet-controls .icon { width: 1.125rem; transform: rotate(180deg); }
  .hosted-phone-links { display: grid; }
  .hosted-phone-links a { display: flex; align-items: center; min-height: var(--touch-target); }
  .terminal-os .shell-overlay[data-has-phone-sheet="true"] {
    inset: 0; padding: 0; display: block; backdrop-filter: none; animation: none;
    z-index: var(--z-sheet);
  }
  .terminal-os .shell-overlay[data-has-phone-sheet="true"][data-phone-sheet-nested="true"]:not([inert], [data-under-sheet]) {
    z-index: var(--z-menu);
  }
  /* The line has the same width on all four sides, or Chromium draws every picture of the rounded sheet in up to three extra passes. Only the top
   * is seen: the sides stand just outside the screen and the bottom has no color. */
  .terminal-os .shell .shell-overlay > [data-phone-sheet], .terminal-os .shell :is(.provider-menu,.session-flyout-panel)[data-phone-sheet] {
    position: fixed; inset: var(--phone-sheet-top, 0px) calc(var(--px) * -1) auto !important; z-index: var(--z-sheet);
    box-sizing: border-box; display: block; width: calc(100% + var(--px) * 2) !important; height: var(--phone-sheet-height, calc(100dvh - var(--phone-status-height, 0px)));
    max-width: none; max-height: var(--phone-sheet-height, calc(100dvh - var(--phone-status-height, 0px))) !important; margin: 0; border: var(--rule); border-bottom-color: transparent !important; border-radius: calc(var(--density-gap) * 2) calc(var(--density-gap) * 2) 0 0;
    background: var(--panel); color: var(--ink); overflow: auto; overscroll-behavior: contain; box-shadow: none !important;
    padding: env(safe-area-inset-top) max(0.625rem,env(safe-area-inset-right)) env(safe-area-inset-bottom) max(0.625rem,env(safe-area-inset-left));
    transform: translateZ(0); contain: layout style paint;
  }
  /* Every bottom-sheet menu sits on --z-menu above its --z-sheet shade; any covered lower sheet or menu drops to --z-sheet. */
  .terminal-os .shell .shell-overlay[data-phone-sheet-nested="true"]:not([inert], [data-under-sheet]) > [data-phone-sheet],
  .terminal-os .shell :is(.provider-menu,.session-flyout-panel)[data-phone-sheet][data-phone-sheet-nested="true"]:not([inert], [data-under-sheet]),
  .terminal-os .shell :is(.provider-menu,.session-flyout-panel)[role=menu][data-phone-sheet]:not([inert], [data-under-sheet]) {
    z-index: var(--z-menu);
  }
  /* Phone sheets must stay 100% opaque even when a look defines translucent --lens/--mist or PhoneBar is not mounted. */
  .terminal-os[data-look] .shell .shell-overlay[data-has-phone-sheet="true"] > [data-phone-sheet],
  .terminal-os[data-look] .shell .shell-overlay > [data-phone-sheet],
  .terminal-os[data-look] .shell :is(.provider-menu,.session-flyout-panel)[data-phone-sheet],
  .terminal-os[data-look] dialog.ds-modal[data-has-phone-sheet="true"],
  .terminal-os[data-look] .shell [data-phone-sheet] > .phone-sheet-controls {
    background: var(--tint, var(--panel));
    backdrop-filter: none;
    -webkit-backdrop-filter: none;
  }
  /* An approval stands above notices. A sheet that opens over it puts it out of reach and keeps its own place on top. */
  .terminal-os .shell > .shell-overlay.passkey-popup-layer:not([inert]):not([inert] *):not([data-under-sheet]):not([data-under-sheet] *),
  .terminal-os .shell-overlay.passkey-popup-layer[data-has-phone-sheet="true"]:not([inert], [inert] *, [data-under-sheet], [data-under-sheet] *),
  .terminal-os .shell .shell-overlay.passkey-popup-layer:not([inert], [inert] *, [data-under-sheet], [data-under-sheet] *) > [data-phone-sheet] {
    z-index: var(--z-approval);
  }
  .terminal-os .passkey-popup[data-phone-sheet] [data-action="reload-after-failed-chunk"] {
    min-height: var(--touch-target); width: 100%; justify-self: stretch;
  }
  /* Align short lists to the visible bottom, including above a raised keyboard. */
  .terminal-os .shell :is(.shell-overlay > :is(.short-sheet,.phone-machine-detail),.provider-menu[role=menu])[data-phone-sheet] {
    bottom: calc(100% - var(--phone-sheet-height, 100%) - var(--phone-sheet-top, 0px)) !important;
    height: fit-content; margin-top: auto; transform: translateZ(0); padding-block: 0 max(var(--density-pad-inline), env(safe-area-inset-bottom));
    border-bottom-left-radius: 0; border-bottom-right-radius: 0;
  }
  /* Even a one-action sheet covers a window's reply row above the floating prompt. */
  .terminal-os :is(.short-sheet,.provider-menu[role=menu])[data-phone-sheet][data-phone-window-sheet="true"] {
    min-height: min(var(--phone-sheet-height, 100dvh), calc(var(--phone-prompt-reserve, 4.5rem) + var(--touch-target) + 3 * var(--density-gap)));
  }
  .terminal-os .shell .provider-menu[role=menu][data-phone-sheet] { box-shadow: none !important; }
  .terminal-os .shell .provider-menu[role=menu][data-phone-sheet][data-sheet-dragging], .terminal-os[data-look] .shell .shell-overlay > [data-phone-sheet][data-sheet-dragging], .terminal-os[data-look] .shell :is(.provider-menu,.session-flyout-panel)[data-phone-sheet][data-sheet-dragging], .terminal-os .shell [data-phone-sheet][data-sheet-dragging] { box-shadow: none !important; }
  .terminal-os .shell .phone-menu-scrim { position: fixed; inset: 0; z-index: var(--z-sheet); pointer-events: auto; background: var(--sheet-shade); transform: translateZ(0); contain: strict; }
  .terminal-os .shell .shell-overlay[data-has-phone-sheet="true"] { background: transparent; }
  /* Draw the shade on its own pseudo-element so open/close/drag fades animate compositor-only opacity without making the sheet see-through or repainting background-color across the whole screen (row 2476). */
  .terminal-os .shell .shell-overlay[data-has-phone-sheet="true"]::before {
    content: ""; position: fixed; inset: 0; pointer-events: none;
    background: var(--sheet-shade); will-change: opacity;
  }
  .terminal-os .short-sheet[data-phone-sheet] .ui-input.ui-input.ui-input { height: auto; min-height: var(--touch-target); }
  .terminal-os .short-sheet[data-phone-sheet] .dialog-actions { display: grid; grid-template-columns: repeat(2, minmax(0, 1fr)); }
  .terminal-os .phone-sheet-controls { position: sticky; top: 0; display: flex; align-items: center; min-height: var(--touch-target); padding-top: var(--density-pad-inline); z-index: var(--z-lifted); background: var(--panel); touch-action: none; }
  .terminal-os .phone-sheet-controls[data-has-back="true"]::before { content: ""; position: absolute; top: var(--density-radius); left: calc(50% - 1.125rem); width: 2.25rem; height: var(--density-pad-block); background: color-mix(in srgb, var(--muted) 42%, transparent); border-radius: var(--density-pad-block); }
  .terminal-os .phone-sheet-controls:not([data-has-back="true"]) { display: none; }
  .terminal-os [data-wait-detail] .ap-step-row { display: flex; align-items: center; justify-content: space-between; gap: var(--density-gap); }
  .terminal-os [data-wait-detail] .ap-wait-stop { min-width: var(--touch-target); min-height: var(--touch-target); }
  .terminal-os [data-sub-agents-card] .project-tree-row { height: auto; min-height: var(--touch-target); }
  .terminal-os [data-sub-agents-card] .project-tree-open { height: auto; min-height: var(--touch-target); }
  .terminal-os [data-sub-agents-card] .project-tree-open .tree-name { white-space: normal; overflow-wrap: anywhere; }
  .terminal-os [data-sub-agents-card] .project-disclosure, .terminal-os [data-sub-agents-card] .nav-row { min-height: var(--touch-target); }
  .terminal-os [data-sub-agents-card] .project-disclosure { min-width: var(--touch-target); }
  .terminal-os [data-sub-agents-card] .project-session-list .project-session-list { padding-inline-start: 0; }
  .terminal-os .phone-sheet-controls .icon { transform: rotate(180deg); }
  .terminal-os [data-work-detail] { overflow-wrap: anywhere; }
  .terminal-os [data-work-detail] .work-actions { display: flex; flex-wrap: wrap; gap: var(--density-radius); }
  .terminal-os .pane-work-status { min-height: var(--touch-target); padding-block: 0; }
  .terminal-os .pane-work-status > .work-copy, .terminal-os .pane-work-status > [data-ui-action] > .work-copy { min-height: var(--touch-target); justify-content: space-between; gap: var(--density-gap); padding: 0; }
  .terminal-os .pane-work-status .work-copy > .icon { flex: 0 0 auto; width: var(--ap-icon); height: var(--ap-icon); color: var(--muted); }
  .terminal-os [data-phone-sheet] .dialog-actions > button { min-height: var(--touch-target); }
  .terminal-os [data-phone-sheet] .machines-launch-check { min-height: var(--touch-target); }
  .terminal-os .phone-sheet-controls button { display: flex; align-items: center; gap: var(--density-pad-inline); min-height: var(--touch-target); padding: 0 var(--density-pad-inline) 0 var(--density-pad-block); border: 0; color: var(--muted); background: transparent; font-weight: 500; }
  .terminal-os .phone-sheet-controls .icon { width: var(--nav-compact-icon-size); height: var(--nav-compact-icon-size); color: var(--muted); }
  .terminal-os [data-phone-sheet] :is(.agent-option-choices,.app-popup-body) { max-height: none; overflow: visible; }
  /* New Room keeps its Create Room footer pinned in view while setup rows scroll above it (row 2997). */
  .terminal-os .shell .shell-overlay > .new-room-popup[data-phone-sheet] { display: flex; flex-direction: column; overflow: hidden; padding-bottom: 0; }
  .terminal-os .new-room-popup[data-phone-sheet] > .phone-sheet-controls { flex: 0 0 auto; }
  .terminal-os .new-room-popup[data-phone-sheet] > [data-new-room] { display: flex; flex-direction: column; flex: 1 1 auto; min-height: 0; overflow: hidden; padding: 0; gap: 0; }
  /* Apps Launcher on phone keeps its tile grid filling the sheet so filtering never resizes it. */
  .terminal-os .shell .shell-overlay > .apps-launcher-sheet[data-phone-sheet] { display: flex; flex-direction: column; overflow: hidden; }
  .terminal-os .apps-launcher-sheet[data-phone-sheet] > :is(.phone-sheet-controls, .command-search) { flex: 0 0 auto; }
  .terminal-os .apps-launcher-sheet[data-phone-sheet] > .apps-launcher-grid { flex: 1 1 auto; min-height: 0; grid-auto-rows: auto; align-content: start; overflow: auto; }
  .terminal-os .new-room-popup[data-phone-sheet] .new-room-scroll { flex: 1 1 auto; min-height: 0; overflow: auto; overscroll-behavior: contain; padding: calc(var(--density-gap) * 1.25) calc(var(--density-gap) * 2); }
  .terminal-os .new-room-popup[data-phone-sheet] .new-room-actions { flex: 0 0 auto; padding: var(--density-gap) calc(var(--density-gap) * 2) max(calc(var(--density-gap) * 2), env(safe-area-inset-bottom)); border-top: var(--rule); }
  .terminal-os .new-room-popup[data-phone-sheet] .room-setup-row { min-height: var(--touch-target); }
  .terminal-os .new-room-popup[data-phone-sheet] .create-room-button { height: auto; min-height: var(--touch-target); }
  .terminal-os .new-room-popup[data-phone-sheet] .new-room-retry { min-height: var(--touch-target); min-width: var(--touch-target); display: inline-flex; align-items: center; justify-content: center; }
  .terminal-os [data-phone-sheet] :is(.nav-row,.agent-option-choice,.work-icon-action,.work-editor-actions button,.work-editor-delete,.work-editor-save,[data-work-detail] .work-actions button) { min-height: var(--touch-target); height: auto; white-space: normal; overflow-wrap: anywhere; }
  .terminal-os .nav-row-trailing-action { min-width: var(--touch-target); min-height: var(--touch-target); width: var(--touch-target); height: var(--touch-target); }
  .terminal-os :is(.voice-calls-active-row, [data-calls-number] > .nav-row, .room-hidden-row > .nav-row-primary, .room-view-closable > .nav-row-primary, .status-row.settings-account-body, .nav-row-action.settings-kernel > :is(.status-row, .agent-option-choice)) { padding-inline-end: calc(var(--touch-target) + var(--density-pad-inline) * 2); }
  .terminal-os [data-phone-sheet] [data-work-detail] .work-icon-action { min-width: var(--touch-target); }
  .terminal-os [data-phone-sheet] [data-work-detail] [data-action="edit-queued-prompt"] { width: auto; justify-items: start; }
  .terminal-os [data-phone-sheet] [data-work-detail] .work-actions .button-ghost.button-compact { min-width: var(--touch-target); justify-content: flex-start; padding-inline: 0 var(--density-pad-inline); border-inline-start-width: 0; }
  .terminal-os [data-phone-sheet] .agent-option-choice span:not(.machine-name-suffix) { white-space: normal; }
  /* The invite's access rights take the whole width, so their lines stay short and Create link stays in view. */
  .terminal-os [data-phone-sheet] [data-room-invite] .agent-option-choices { grid-column: 1 / -1; }
  /* Skip off-screen card layout/paint and drop multi-card shadows in phone overview sheets (Rooms/Workflows/Desks). */
  .terminal-os .overview-sheet[data-phone-sheet] .overview-grid > .window-card { content-visibility: auto; contain-intrinsic-size: auto calc(var(--px) * 280); box-shadow: none !important; }
  /* A sheet stands unseen in its place for its first picture: what is on it is then drawn before it moves. Below the edge of the screen it would be
   * drawn while it comes up, and the graphics thread would miss pictures of the movement. Both properties stay announced: a layer that changes its kind
   * at the end is drawn once more. */
  @keyframes phone-sheet-comes { 0% { opacity: 0.01; transform: none; } 0.1% { opacity: 1; transform: translate3d(0, var(--sheet-way, 100dvh), 0); } }
  @keyframes phone-sheet-leaves { to { transform: translate3d(0, var(--sheet-way, 100dvh), 0); } }
  @keyframes phone-shade-leaves { to { opacity: 0; } }
  @keyframes phone-shade-comes { from { opacity: 0; } }
  @keyframes phone-dialog-stays { from, to { opacity: 1; } }
  @keyframes phone-dialog-shade-leaves { to { opacity: 0; } }
  @media (prefers-reduced-motion: no-preference) {
    /* A dialog can stand outside the shell, where the length of a movement has no name. */
    dialog.ds-modal > .ds-modal-inner[data-phone-sheet] { will-change: transform, opacity; animation: phone-sheet-comes var(--move-duration, var(--motion-260)) cubic-bezier(0.22, 1, 0.36, 1); }
    dialog.ds-modal:not([data-leaving]) > .ds-modal-inner[data-phone-sheet]:not([data-sheet-dragging]) {
      transition: transform var(--move-duration, var(--motion-260)) cubic-bezier(0.22, 1, 0.36, 1);
    }
    dialog.ds-modal[data-leaving] { display: grid; pointer-events: none; animation: phone-dialog-stays var(--move-duration, var(--motion-260)) forwards; }
    dialog.ds-modal[data-leaving]::backdrop { animation: phone-dialog-shade-leaves var(--move-duration, var(--motion-260)) cubic-bezier(0.3, 0.2, 0.6, 0.9) forwards; }
    dialog.ds-modal[data-leaving] > .ds-modal-inner[data-phone-sheet] { animation: phone-sheet-leaves var(--move-duration, var(--motion-260)) cubic-bezier(0.3, 0.2, 0.6, 0.9) forwards; }
    .terminal-os .shell :is(.shell-overlay > :is(.short-sheet,.phone-machine-detail),.provider-menu[role=menu])[data-phone-sheet] {
      will-change: transform; --sheet-way: 100%;
    }
    .terminal-os .shell :is(.shell-overlay > :is(.short-sheet,.phone-machine-detail),.provider-menu[role=menu])[data-phone-sheet]:not([data-sheet-dragging]) {
      transition: transform var(--move-duration) cubic-bezier(0.22, 1, 0.36, 1);
    }
    /* A full-height sheet comes up from below like a short one, from the edge of the screen even while the keyboard makes it shorter; closed, every
     * sheet goes down again (phone-leave.ts). */
    .terminal-os .shell :is(.shell-overlay > *, .session-flyout-panel, .provider-menu)[data-phone-sheet] { will-change: transform, opacity; animation: phone-sheet-comes var(--move-duration) cubic-bezier(0.22, 1, 0.36, 1); }
    .terminal-os .shell :is(.shell-overlay > *, .session-flyout-panel, .provider-menu)[data-phone-sheet]:not([data-sheet-dragging]) {
      transition: transform var(--move-duration) cubic-bezier(0.22, 1, 0.36, 1);
    }
    /* The shade behind a sheet fades on ::before with compositor-only opacity so the sheet stays opaque and Chromium never repaints a full-screen background-color animation (row 2476). */
    .terminal-os .shell .shell-overlay[data-has-phone-sheet="true"]:not(.phone-switcher-layer, [data-leaving])::before { animation: phone-shade-comes var(--move-duration) cubic-bezier(0.22, 1, 0.36, 1) backwards; }
    /* Put back for its way out, a sheet must not come in once more. */
    .terminal-os .shell [data-leaving], .terminal-os .shell [data-leaving] > * { transition: none !important; }
    .terminal-os .shell [data-leaving], .terminal-os .shell [data-leaving] > * { pointer-events: none; }
    /* Hold the leaving overlay for leaveMoving's animationend on layer while ::before fades with compositor-only opacity. */
    .terminal-os .shell .shell-overlay[data-has-phone-sheet="true"][data-leaving] { animation: phone-dialog-stays var(--move-duration) forwards; }
    .terminal-os .shell .shell-overlay[data-has-phone-sheet="true"][data-leaving]::before { animation: phone-shade-leaves var(--move-duration) cubic-bezier(0.3, 0.2, 0.6, 0.9) forwards; }
    .terminal-os .shell .phone-menu-scrim[data-leaving] { animation: phone-shade-leaves var(--move-duration) cubic-bezier(0.3, 0.2, 0.6, 0.9) forwards; }
    .terminal-os .shell .shell-overlay[data-has-phone-sheet="true"][data-sheet-dismissing]::before { animation: phone-shade-leaves var(--motion-140) linear forwards; }
    .terminal-os .shell :is(.shell-overlay[data-leaving] > *, [data-leaving])[data-phone-sheet] { animation: phone-sheet-leaves var(--move-duration) cubic-bezier(0.3, 0.2, 0.6, 0.9) forwards; }
    .terminal-os .shell .phone-menu-scrim { will-change: opacity; }
    .terminal-os .shell .phone-menu-scrim:not([data-sheet-dragging]) {
      transition: opacity var(--move-duration) ease-out;
      @starting-style { opacity: 0; }
    }
  }
}
`
