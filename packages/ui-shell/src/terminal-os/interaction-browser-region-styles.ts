// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Lazy styles for InteractionBrowserRegion (only loaded when an interaction embeds a live browser region).
export const interactionBrowserRegionStyles = `
.terminal-os .interaction-browser-region { min-width: 0; margin: var(--ap-kind) 0; }
.terminal-os .interaction-browser-address { display: flex; align-items: center; justify-content: space-between; gap: var(--density-gap); margin-bottom: calc(var(--density-pad-block) * 1.5); }
.terminal-os .interaction-browser-address span { min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.terminal-os .interaction-browser-address button { flex: none; border: var(--rule); border-radius: calc(var(--density-pad-block) * 1.5); padding: var(--density-pad-block) var(--density-pad-inline); background: var(--panel); color: var(--ink); font: inherit; }
.terminal-os .interaction-region-crop { position: relative; isolation: isolate; overflow: auto; overscroll-behavior: contain; width: 100%; border: var(--rule); border-radius: calc(var(--density-pad-block) * 1.5); }
/* Row 1330: a phone lays its Tab out at the screen width, so the page window spans the whole sheet and cuts nothing off. */
.terminal-os .browser-region-popup[data-phone-sheet] .interaction-message { position: relative; z-index: var(--z-raised); }
.terminal-os .browser-region-popup[data-phone-sheet] .interaction-browser-region { margin: 0; }
.terminal-os .browser-region-popup[data-phone-sheet] .interaction-browser-address { position: relative; z-index: var(--z-raised); margin-bottom: calc(var(--density-gap) * 1.5); }
.terminal-os .browser-region-popup[data-phone-sheet] .interaction-region-crop { width: 100vw; margin-inline-start: calc(50% - 50vw); border-inline: 0; border-radius: 0; }
.terminal-os .browser-region-popup[data-phone-sheet] .interaction-browser-address button,
.terminal-os .browser-region-popup[data-phone-sheet] .dialog-actions button { min-height: var(--touch-target); min-width: var(--touch-target); padding-inline: var(--density-pad-inline); }
@media (max-width: 700px) {
  .terminal-os .interaction-browser-address button { min-height: var(--touch-target); min-width: var(--touch-target); }
}
.terminal-os .interaction-region-status { position: absolute; inset: 0; display: grid; place-content: center; margin: 0; padding: calc(var(--density-gap) * 2); color: var(--muted); text-align: center; z-index: var(--z-raised); pointer-events: none; }
.terminal-os .interaction-region-scroll { position: relative; overflow: clip; }
.terminal-os .interaction-region-page { position: absolute; left: 0; top: 0; transform-origin: top left; }
.terminal-os .interaction-region-page .kernel-browser-page-surface { position: relative; width: 100%; height: 100%; }
`

export function ensureInteractionBrowserRegionStyles() {
  if (typeof document === "undefined" || document.getElementById("chariox-interaction-browser-region-styles")) return
  const style = document.createElement("style")
  style.id = "chariox-interaction-browser-region-styles"
  style.textContent = interactionBrowserRegionStyles
  document.head.append(style)
}
