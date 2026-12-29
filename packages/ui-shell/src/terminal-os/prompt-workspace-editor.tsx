// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// In-place editor and directory suggestions for the Prompt bar's workspace chip; loads when clicked (lazy-surfaces.tsx).
import { MenuChoice } from "../design-system/MenuChoice.js"
import { memo, useRef, useState } from "react"
import { createPortal } from "react-dom"
import type { AgentRef, Navigator } from "@chariox/terminal-domain"

import { Icon } from "./icon.js"
import { reportUiError } from "./ui-error.js"
import { useChoiceMenu } from "./use-choice-menu.js"
import { useWorkspaceDirectories } from "./use-workspace-directories.js"

const createDirectory = "create-directory"

export const PromptWorkspaceEditor = memo(function PromptWorkspaceEditor({ navigator, agent, workspace, cancel }: {
  readonly navigator: Navigator
  readonly agent: AgentRef
  readonly workspace: string
  readonly cancel: () => void
}) {
  const [typed, setTyped] = useState(workspace)
  const field = useRef<HTMLInputElement | null>(null)
  const menu = useRef<HTMLDivElement>(null)
  const { directories, status } = useWorkspaceDirectories(navigator, agent.kernelId, typed, true, "prompt-workspace.directories")
  const path = typed.trim()
  const checked = status?.kernel === agent.kernelId && status.path === typed
  const options = [...new Set(directories.filter(Boolean))].map(value => ({ value, label: value }))
  if (checked && !status.exists && path) options.push({ value: createDirectory, label: `Create directory: ${path}` })
  useChoiceMenu(field.current, menu, cancel, options.length, "auto", false)
  const move = (to: string, create: boolean) => {
    if (to === workspace && !create) { cancel(); return }
    // The new workspace shows at once; a refusal (one during a turn, say) brings back where the agent is and the pane says so.
    cancel()
    void navigator.prompts.setWorkspace(agent, to, create).catch(error => reportUiError("prompt-workspace.move", error))
  }
  return <span className="prompt-setting prompt-setting-workspace editing" data-prompt-config-field="workspace">
    <Icon name="folder" />
    <input ref={field} autoFocus aria-label="Workspace path" value={typed} size={Math.max(8, workspace.length)}
      onChange={event => setTyped(event.target.value)}
      onBlur={event => { if (!menu.current?.contains(event.relatedTarget as Node | null)) cancel() }}
      onKeyDown={event => {
        if (event.key !== "Enter" && event.key !== "Escape") return
        // The field's own keys: neither reaches the Prompt bar or closes anything around it.
        event.preventDefault(); event.stopPropagation()
        if (event.key === "Escape") cancel()
        else if (checked && status.exists) move(path, false)
      }} />
    {options.length ? createPortal(<div ref={menu} className="provider-menu agent-option-submenu prompt-option-submenu" role="menu" aria-label="Choose workspace"><div className="agent-option-choices">
      {options.map(option => <MenuChoice key={option.value} role="menuitemradio" aria-checked={option.value === workspace} data-value={option.value} data-tooltip={option.label} data-tooltip-overflow="span" className={`${option.value === workspace ? " selected" : ""}`}
        onClick={() => move(option.value === createDirectory ? path : option.value, option.value === createDirectory)}><span>{option.label}</span></MenuChoice>)}
    </div></div>, field.current?.closest(".shell") ?? document.body) : null}
  </span>
})
