// SPDX-License-Identifier: AGPL-3.0-only
export const phoneTerminalStyles = `
@media (max-width: 700px) {
  .terminal-os .workspace-terminal-window { box-sizing: border-box;  }
  .terminal-os .workspace-terminal .room-terminal-screens { grid-row: 2; }
  .terminal-os .shell > .phone-bar-host:has(> .phone-controls [data-phone-window-menu]) ~ .desktop [data-terminal-window] .phone-terminal-chooser { display: none; }
  .terminal-os .shell > .phone-bar-host:has(> .phone-controls [data-phone-window-menu]) ~ .desktop [data-terminal-window] .workspace-terminal { grid-template-rows: minmax(0, 1fr) auto; }
  .terminal-os .shell > .phone-bar-host:has(> .phone-controls [data-phone-window-menu]) ~ .desktop [data-terminal-window] .room-terminal-screens { grid-row: 1; }
  .terminal-os .workspace-terminal > [data-terminal-footer] { display: none; }
  .terminal-os .room-terminal-screens > .terminal-screen > .room-terminal-surface { inset-inline: calc(var(--density-gap) * 2); }
  .terminal-os .phone-terminal-chooser { min-height: var(--touch-target); }
  .terminal-os .phone-terminal-sessions .room-view-header, .terminal-os .phone-terminal-sessions .room-view-tabs { display: flex; flex-direction: column; align-items: stretch; height: auto; overflow: visible; }
  .terminal-os .phone-terminal-sessions .window-tab { width: 100%; max-width: none; }
  .terminal-os .phone-terminal-sessions :is(button,.window-tab), .terminal-os .phone-terminal-confirm button { min-height: var(--touch-target); height: auto; }
  .terminal-os .phone-terminal-sessions .window-tab-action { display: flex; min-width: var(--touch-target); }
  .terminal-os .phone-terminal-sessions .window-tab-main { flex: 1; }
  .terminal-os .phone-terminal-confirm .desk-delete-confirmation { position: static; transform: none; width: auto; }
  .terminal-os .phone-terminal-keys { display: none; position: absolute; inset: auto max(var(--density-gap),env(safe-area-inset-right)) max(var(--terminal-keyboard,0px),var(--phone-prompt-reserve,4rem)) max(var(--density-gap),env(safe-area-inset-left)); gap: var(--density-pad-block); height: var(--touch-target); align-items: stretch; }
  .terminal-os .phone-terminal-keys button { flex: 1; min-width: 0; font-family: var(--ui-font); font-weight: 500; background: color-mix(in srgb, var(--panel) 94%, var(--ink) 6%); color: var(--ink); border: var(--rule); border-radius: calc(var(--density-radius) + var(--density-pad-block)); }
  .terminal-os .phone-terminal-keys button:active { background: var(--surface-selected); }
  .terminal-os .phone-terminal-keys [aria-pressed=true] { background: var(--ink); color: var(--panel); border-color: var(--ink); }
  .terminal-os .terminal-screen:focus-within > .phone-terminal-keys { display: flex; }
  .terminal-os .terminal-screen:not([hidden]):focus-within > .room-terminal-surface { bottom: calc(var(--touch-target) + var(--density-gap) + max(var(--terminal-keyboard,0px),var(--phone-prompt-reserve,4rem))); }
}`
