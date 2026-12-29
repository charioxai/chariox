// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Where the phone prompt sits: above the Dock on the Desk, at the bottom while a window is open, above the keyboard while typing.
// The card itself (+, settings pill, speaker, microphone, Send) is laid out by the shared prompt styles; this sheet adds only what a
// phone needs on top of them: the folded "Show prompt" pill and touch-sized attachment removal.
export const phonePromptStyles = `
@media (max-width: 700px) {
  .terminal-os .shell > .desktop {
    --phone-prompt-reserve: calc(var(--phone-dock-height, 4rem) + env(safe-area-inset-bottom) + var(--density-radius) + var(--phone-prompt-height, 3.375rem) + var(--density-radius));
  }
  .terminal-os .shell > .desktop > .window-layer {
    --phone-prompt-reserve: calc(env(safe-area-inset-bottom) + var(--density-radius) + var(--phone-prompt-height, 3.375rem) + var(--density-radius));
  }
  .terminal-os .shell > .desktop[data-phone-folded-handle="true"] > .window-layer {
    --phone-prompt-reserve: calc(var(--px) * 20 + env(safe-area-inset-bottom));
  }
  /* content-visibility: hidden is non-inherited (avoids ~98-node dock recalcs on prompt focus/blur) while excluding the hidden dock from Tab focus and the accessibility tree. */
  .terminal-os .shell > .dock[data-phone-typing="true"] { transform: translate3d(0, 110%, 0); opacity: 0; content-visibility: hidden; transition: none; }
  .terminal-os .shell > .prompt-bar {
    position: fixed; grid-area: auto; top: auto; bottom: 0;
    left: max(var(--density-gap), env(safe-area-inset-left)); right: max(var(--density-gap), env(safe-area-inset-right)); width: auto; height: auto;
    padding: 0; --prompt-desk-place: translateY(calc(-1 * (var(--phone-dock-height, 4rem) + env(safe-area-inset-bottom) + var(--density-radius)))); transform: var(--prompt-desk-place);
    contain: layout style;
    transition: transform var(--move-duration) cubic-bezier(.22, 1, .36, 1);
  }
  .terminal-os .shell[data-phone-window="true"] > .prompt-bar {
    transform: translateY(calc(-1 * (env(safe-area-inset-bottom) + var(--density-radius))));
  }
  .terminal-os .shell > .prompt-bar[data-phone-typing="true"] {
    transform: translate3d(0, calc(-1 * (max(env(safe-area-inset-bottom), var(--phone-keyboard-inset, 0px)) + var(--density-radius))), 0);
    transition: none;
  }
  .terminal-os .shell > .prompt-bar[data-phone-typing="true"][data-inapp-keyboard="true"],
  .terminal-os .shell[data-inapp-keyboard="true"] > .prompt-bar[data-unlocked-talk] {
    transform: translate3d(0, calc(-1 * (var(--px) * 284 + env(safe-area-inset-bottom) + var(--density-radius))), 0);
    transition: transform var(--move-duration) cubic-bezier(.22, 1, .36, 1);
  }
  /* Row 1070: typing above the keyboard, the access and effort summary is hidden and gives its width to the model name; it keeps its height, so the chip does not move. */
  .terminal-os .shell .prompt-bar[data-phone-typing="true"] .phone-model-summary { visibility: hidden; pointer-events: none; flex: none; width: 0; }
  .terminal-os .shell .prompt-bar[data-phone-folded="true"] { left: auto; flex-direction: row; align-items: center; gap: var(--density-gap); }
  .terminal-os .shell > .prompt-bar[data-phone-folded="true"]:not([data-phone-folded-voice="true"]) { left: 0; right: 0; height: calc(var(--px) * 20); justify-content: center; background: transparent; border: 0; box-shadow: none; pointer-events: none; }
  .terminal-os .shell[data-phone-window="true"] > .prompt-bar[data-phone-folded="true"]:not([data-phone-folded-voice="true"]) { transform: none; height: calc(var(--px) * 20 + env(safe-area-inset-bottom)); padding-bottom: env(safe-area-inset-bottom); box-sizing: border-box; justify-content: center; background: transparent; border: 0; box-shadow: none; pointer-events: none; }
  .terminal-os .shell .prompt-bar[data-phone-folded="true"] > :not(.phone-show-prompt, .phone-folded-voice, style) { display: none; }
  .terminal-os .phone-show-prompt { min-height: var(--touch-target); padding-inline: 0.875rem; border: var(--rule); border-radius: 1rem; background: var(--panel); color: var(--ink); box-shadow: var(--window-shadow); }
  /* Intentional bottom-edge grabber exception (like an OS home indicator): hit box stays strictly 96 by 20 centered with no upward reach into page content (Browser/AppView/list rows can have tappable controls right above the strip, Row 2535). Shares the bottom strip with Home: tap unfolds, pull-up goes Home. */
  .terminal-os .prompt-bar[data-phone-folded="true"]:not([data-phone-folded-voice="true"]) > .phone-show-prompt { pointer-events: auto; display: inline-flex; align-items: center; justify-content: center; width: calc(var(--px) * 96); height: calc(var(--px) * 20); min-height: 0; padding: 0; border: 0; border-radius: 0; background: transparent; color: transparent; font-size: 0; line-height: 0; box-shadow: none; cursor: var(--cursor-pointer); touch-action: none; }
  .terminal-os .prompt-bar[data-phone-folded="true"]:not([data-phone-folded-voice="true"]) > .phone-show-prompt::before { content: ""; display: block; width: calc(var(--px) * 40); height: calc(var(--px) * 4); border-radius: calc(var(--px) * 999); background: color-mix(in srgb, var(--ink) 28%, transparent); }
  .terminal-os .prompt-bar[data-phone-folded="true"]:not([data-phone-folded-voice="true"]) > .phone-show-prompt:is(:active, [data-pressed])::before { background: color-mix(in srgb, var(--ink) 44%, transparent); }
  .terminal-os .prompt-bar[data-phone-folded="true"]:not([data-phone-folded-voice="true"]) > .phone-show-prompt > .phone-show-prompt-label { display: none; }
  .terminal-os .phone-folded-voice { display: inline-flex; align-items: center; gap: var(--density-gap); min-height: var(--touch-target); padding-inline: 0.875rem; border: var(--rule); border-radius: 1rem; background: color-mix(in srgb, var(--accent) 16%, var(--panel)); color: var(--accent); border-color: color-mix(in srgb, var(--accent) 40%, transparent); box-shadow: var(--window-shadow); cursor: var(--cursor-pointer); white-space: nowrap; }
  .terminal-os .phone-folded-voice .icon { width: var(--size-20); height: var(--size-20); flex: 0 0 auto; }
  .terminal-os .phone-folded-voice-end { font-weight: 600; }
  .terminal-os .phone-folded-voice[data-voice-state="connecting"], .terminal-os .phone-folded-voice[data-voice-state="reconnecting"] { animation: voice-talk-pulse calc(var(--desk-slide-duration) * 4) ease-in-out infinite; }
  .terminal-os .phone-folded-voice[data-voice-state="thinking"] { background: color-mix(in srgb, var(--accent) 20%, var(--panel)); border-color: var(--accent); animation: voice-talk-pulse calc(var(--desk-slide-duration) * 5) ease-in-out infinite; }
  .terminal-os .phone-folded-voice[data-voice-state="speaking"] { background: var(--accent); color: var(--paper); border-color: var(--accent); }
  .terminal-os .phone-folded-voice[data-voice-state="speaking"][data-voice-speaker="muted"] { background: color-mix(in srgb, var(--accent) 16%, var(--panel)); color: var(--accent); border-color: color-mix(in srgb, var(--accent) 44%, transparent); }
  .terminal-os .phone-folded-voice[data-voice-state="speaking"][data-voice-speaker="on"] .voice-bar { transform-box: fill-box; transform-origin: center; animation: voice-talk-wave calc(var(--ms) * 760) ease-in-out infinite; }
  .terminal-os .phone-folded-voice[data-voice-state="speaking"][data-voice-speaker="on"] .voice-bar-1 { animation-delay: var(--motion-0); }
  .terminal-os .phone-folded-voice[data-voice-state="speaking"][data-voice-speaker="on"] .voice-bar-2 { animation-delay: var(--motion-120); }
  .terminal-os .phone-folded-voice[data-voice-state="speaking"][data-voice-speaker="on"] .voice-bar-3 { animation-delay: calc(var(--motion-120) * 2); }
  .terminal-os .phone-folded-voice[data-voice-state="speaking"][data-voice-speaker="on"] .voice-bar-4 { animation-delay: var(--motion-140); }
  .terminal-os .phone-folded-voice[data-voice-state="speaking"][data-voice-speaker="on"] .voice-bar-5 { animation-delay: calc(var(--ms) * 40); }
  .terminal-os .prompt-bar .prompt-file-tile { width: 6.375rem; grid-template-columns: 3.5rem var(--touch-target); }
  .terminal-os .prompt-bar .prompt-file-name { right: var(--touch-target); pointer-events: none; }
  .terminal-os .prompt-bar .prompt-file-remove { position: static; grid-column: 2; width: var(--touch-target); height: var(--touch-target); opacity: 1; }
  .terminal-os .dictation-dismiss { min-height: var(--touch-target); min-width: var(--touch-target); }
}
`
