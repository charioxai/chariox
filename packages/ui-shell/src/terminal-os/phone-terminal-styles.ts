// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
export const phoneTerminalStyles = `
@media (max-width: 700px) {
  .terminal-os .workspace-terminal-window { box-sizing: border-box;  }
  .terminal-os .workspace-terminal .room-terminal-screens { grid-row: 2; }
  .terminal-os .shell > .phone-bar-host ~ .desktop [data-terminal-window] .phone-terminal-chooser { display: none; }
  .terminal-os .shell > .phone-bar-host ~ .desktop [data-terminal-window] .workspace-terminal { grid-template-rows: minmax(0, 1fr) auto; }
  .terminal-os .shell > .phone-bar-host ~ .desktop [data-terminal-window] .room-terminal-screens { grid-row: 1; }
  .terminal-os .workspace-terminal > [data-terminal-footer] { display: none; }
  .terminal-os .room-terminal-screens > .terminal-screen > .room-terminal-surface { inset-inline: calc(var(--density-gap) * 2); }
  .terminal-os .phone-terminal-chooser { min-height: var(--touch-target); }
  .terminal-os .phone-terminal-sessions .room-view-header, .terminal-os .phone-terminal-sessions .room-view-tabs { display: flex; flex-direction: column; align-items: stretch; height: auto; overflow: visible; }
  .terminal-os .phone-terminal-sessions .window-tab { width: 100%; max-width: none; }
  .terminal-os .phone-terminal-sessions :is(button,.window-tab), .terminal-os .phone-terminal-confirm button { min-height: var(--touch-target); height: auto; }
  .terminal-os .phone-terminal-sessions .window-tab-action { display: flex; min-width: var(--touch-target); }
  .terminal-os .phone-terminal-sessions .window-tab-main { flex: 1; }
  .terminal-os .phone-terminal-confirm .desk-delete-confirmation { position: static; transform: none; width: auto; }
  .terminal-os .phone-terminal-keys { display: flex; position: absolute; inset: auto max(var(--density-gap),env(safe-area-inset-right)) max(calc(var(--terminal-keyboard,0px) + var(--density-gap)),var(--phone-prompt-reserve,4rem)) max(var(--density-gap),env(safe-area-inset-left)); gap: var(--density-pad-block); height: var(--touch-target); align-items: stretch; z-index: var(--z-raised); font-family: var(--ui-font); }
  .terminal-os .phone-terminal-keys button[data-terminal-key] { flex: 1; min-width: 0; display: inline-flex; align-items: center; justify-content: center; font-family: var(--ui-font); font-weight: 500; background: color-mix(in srgb, var(--panel) 94%, var(--ink) 6%); color: var(--ink); border: var(--rule); border-radius: calc(var(--density-radius) + var(--density-pad-block)); touch-action: manipulation; }
  .terminal-os .phone-terminal-keys button[data-terminal-key] .icon { width: calc(var(--px) * 18); height: calc(var(--px) * 18); }
  .terminal-os .phone-terminal-keys button[data-terminal-key]:active { background: var(--surface-selected); }
  .terminal-os .phone-terminal-keys button[data-terminal-key][aria-pressed=true] { background: var(--ink); color: var(--panel); border-color: var(--ink); }
  .terminal-os .phone-terminal-keys[data-terminal-dictating="true"] { height: auto; min-height: var(--touch-target); }
  .terminal-os .phone-terminal-keys > .dictation-inline { flex: 1 1 auto; min-width: 0; box-sizing: border-box; }
  .terminal-os .phone-terminal-keys > .dictation-error { position: absolute; left: 0; right: 0; bottom: calc(100% + var(--density-gap)); z-index: var(--z-dropdown); background: var(--lens, var(--panel)); box-shadow: var(--window-shadow); }
  .terminal-os .terminal-screen:not([hidden])[data-terminal-keys="true"] > .room-terminal-surface { bottom: calc(var(--touch-target) + var(--density-gap) + max(calc(var(--terminal-keyboard,0px) + var(--density-gap)),var(--phone-prompt-reserve,4rem))); }
}`
