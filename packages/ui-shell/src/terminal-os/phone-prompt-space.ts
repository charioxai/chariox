// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
/** Copies the Prompt bar's height and keyboard onto a window beside it in `.shell`, while that window is there, so its styles can stay
 * clear of the bar. They are kept off `.shell`: typing must not restyle the whole page (row 1365). */
export function followPromptBar(panel: HTMLElement | null): (() => void) | undefined {
  const bar = panel?.closest(".shell")?.querySelector<HTMLElement>(":scope > .prompt-bar"), view = panel?.ownerDocument.defaultView
  if (!panel || !bar || !view) return undefined
  const set = (name: string, value: string) => {
    if (panel.style.getPropertyValue(name) === value) return
    if (value) panel.style.setProperty(name, value)
    else panel.style.removeProperty(name)
  }
  const keyboard = () => {
    const typing = bar.dataset.phoneTyping !== "true" ? undefined : bar.dataset.inappKeyboard === "true" ? "inapp" : "native"
    if (panel.dataset.promptTyping !== typing) {
      if (typing) panel.dataset.promptTyping = typing
      else delete panel.dataset.promptTyping
    }
    set("--phone-keyboard-inset", bar.style.getPropertyValue("--phone-keyboard-inset"))
  }
  keyboard()
  const attributes = new view.MutationObserver(keyboard)
  attributes.observe(bar, { attributes: true, attributeFilter: ["data-phone-typing", "data-inapp-keyboard", "style"] })
  // The first report comes before the window is painted, so opening it forces no layout.
  const size = typeof view.ResizeObserver === "function" ? new view.ResizeObserver(entries => {
    const block = entries.at(-1)?.borderBoxSize?.[0]?.blockSize
    if (block) set("--phone-prompt-height", Math.round(block) + "px")
  }) : null
  size?.observe(bar, { box: "border-box" })
  return () => { attributes.disconnect(); size?.disconnect() }
}
