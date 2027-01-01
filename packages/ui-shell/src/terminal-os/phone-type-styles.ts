// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 1070: the phone type scale. A phone is read at arm's length on a ~412 CSS px wide
// screen, so the shell's two sizes (UI rule 7) read larger there: MAIN 16px with 1.5 line height for reading text, the
// prompt field 17px (never under 16, or a phone browser zooms into it), sub text and meta 14px, and 12px only for
// captions and badges. Titles read 20px, large titles 24px. Touch targets are at least 44px. The desktop is unchanged:
// this sheet loads with the phone UI and applies only below the phone breakpoint. A person's own Appearance values still
// win (they are painted on the shell itself). Each caption names its container: the sub text list's own selectors are that specific.
import { phoneTypeScale } from "@chariox/terminal-os-model/dist/tokens/registry.js"

export { phoneTypeScale }
const s = phoneTypeScale
export const phoneTypeStyles = `
@media (max-width: 700px) {
  .terminal-os {
    --ui-text: ${s.text}; --ui-text-small: ${s.small};
    --ap-text: ${s.text}; --ap-small: ${s.small}; --ap-meta: ${s.small};
    --ap-chrome: ${s.small}; --ap-chrome-small: ${s.small}; --ap-kind: ${s.caption};
  }
  /* Phone font floor: keep readable >= 16px main / >= 14px sub text even when a smaller desktop override is painted on .terminal-os, while honoring larger user font sizes. */
  .terminal-os > :is(.shell, .device-lock-screen, dialog.call-layer) {
    --ui-text: max(var(--ui-text-user, ${s.text}), ${s.text});
    --ui-text-small: max(var(--ui-text-small-user, ${s.small}), ${s.small});
  }
  .terminal-os .prompt-composer[data-composer-collapsed="true"]::placeholder,
  .terminal-os .quick-tile.ds-button, .terminal-os dialog.phone-quick { font-size: var(--ui-text); }
  .terminal-os .quick-tile small, .terminal-os .phone-status-bar { font-size: var(--ui-text-small); }
  .terminal-os :is(.shell, .device-lock-screen, dialog.call-layer), .terminal-os .shell .agent-terminal.ap { line-height: ${s.lineHeight}; }
  .terminal-os .shell .prompt-bar textarea { font-size: ${s.prompt} !important; }
  .terminal-os .shell :is(.app-tile-badge[data-tile-badge], .dock-start .dock-totals, .bar-button .phone-working-count, .nav-row-action .nav-row-count) { font-size: ${s.caption} !important; }
  .terminal-os .shell .phone-window-title strong { font-size: ${s.title} !important; line-height: 1.2; }
  .terminal-os .shell h2:not(.incoming-call-screen-caller, :is(.agent-pane, .carry-panel, .center-talk) *) { font-size: ${s.titleLarge} !important; line-height: 1.2; }
  .terminal-os .shell .prompt-bar :is(.prompt-box, .prompt-settings) button,
  .terminal-os .shell .dock :is(button, a) { min-width: ${s.target}; min-height: ${s.target}; }
  .terminal-os .shell .prompt-bar .phone-model-trigger-name[data-fit-scale] { font-size: calc(var(--ui-text) * var(--phone-model-name-scale, 1)) !important; }
}
`

// The passcode and emergency pads share the lock display scale wherever the pad opens.
export const pinKeypadTypeStyles = `
.terminal-os :is(.shell, .device-lock-screen) .device-lock-keypad .device-lock-key-digit { font-size: var(--display-md) !important; }
.terminal-os :is(.shell, .device-lock-screen) .device-lock-keypad .device-lock-key-letters { font-size: var(--ui-text-small) !important; }
`
