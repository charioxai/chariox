// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The Prompt bar's collapsed configuration menu (prompt-settings.tsx): drawn after a click on its compact button, so its code loads then (or
// with the idle prefetch) and not with the first paint.
import { MenuRow } from "../design-system/MenuRow.js"
import { memo, useRef } from "react"
import { createPortal } from "react-dom"
import { AgentSettingRows } from "./agent-setting-rows.js"
import type { AgentSettings } from "./agent-settings.js"
import { Icon } from "./icon.js"
import { useChoiceMenu } from "./use-choice-menu.js"
import { useCompact } from "./use-compact.js"
import { useFastTouchTap } from "./use-fast-touch-tap.js"

/** `substitutes`: how many fallback substitutes the agent has, or null when it cannot have any. */
export const PromptOptionsMenu = memo(function PromptOptionsMenu({ settings, assistantMode = false, trigger, substitutes, close, openSubstitutes }: {
  readonly settings: AgentSettings
  readonly assistantMode?: boolean
  readonly trigger: HTMLElement
  readonly substitutes: number | null
  readonly close: () => void
  readonly openSubstitutes: () => void
}) {
  const menu = useRef<HTMLDivElement>(null)
  const compact = useCompact()
  useChoiceMenu(trigger, menu, close)
  useFastTouchTap(menu, compact, ".agent-option-row", ".provider-menu, .agent-option-list")
  return createPortal(<div ref={menu} className="provider-menu agent-options-menu prompt-options-menu" role="menu" aria-label="Prompt configuration"><div className="agent-option-list"><AgentSettingRows settings={settings} prompt menu assistantMode={assistantMode} />{substitutes !== null ? <MenuRow role="menuitem" data-action="open-substitutes" onClick={openSubstitutes}><span>{substitutes ? `Substitutes (${substitutes})` : "Substitutes"}</span><Icon name="return" /></MenuRow> : null}</div></div>, trigger.closest(".shell")!)
})
