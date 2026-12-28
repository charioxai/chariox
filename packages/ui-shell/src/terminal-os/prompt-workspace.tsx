// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The agent's workspace in the Prompt bar's setting line. A click edits the path in place, as New Room's Workspace row does,
// with the directories the kernel suggests; choosing one moves the agent there at once (UI-OPTIMISTIC-01), and a refusal is said in the
// agent's pane.
import { SettingButton } from "../design-system/SettingButton.js"
import { MenuChoice } from "../design-system/MenuChoice.js"
import { memo, useRef, useState } from "react"
import { createPortal } from "react-dom"
import type { AgentRef, Navigator } from "@chariox/terminal-domain"

import { FitName } from "./fit-name.js"
import { Icon } from "./icon.js"
import { reportUiError } from "./ui-error.js"
import { useChoiceMenu } from "./use-choice-menu.js"
import { useWorkspaceDirectories } from "./use-workspace-directories.js"

const createDirectory = "create-directory"

export const PromptWorkspace = memo(function PromptWorkspace({ navigator, agent, workspace, disabled, opened }: { readonly navigator: Navigator; readonly agent: AgentRef; readonly workspace: string; readonly disabled: boolean; readonly opened: () => void }) {
  const [typed, setTyped] = useState<string | null>(null)
  const field = useRef<HTMLInputElement | null>(null)
  const menu = useRef<HTMLDivElement>(null)
  const editing = typed !== null
  const { directories, status } = useWorkspaceDirectories(navigator, agent.kernelId, typed ?? "", editing, "prompt-workspace.directories")
  const path = typed?.trim() ?? ""
  const checked = status?.kernel === agent.kernelId && status.path === typed
  const options = [...new Set(directories.filter(Boolean))].map(value => ({ value, label: value }))
  if (checked && !status.exists && path) options.push({ value: createDirectory, label: `Create directory: ${path}` })
  const cancel = () => setTyped(null)
  useChoiceMenu(editing ? field.current : null, menu, cancel, options.length, "auto", false)
  const move = (to: string, create: boolean) => {
    if (to === workspace && !create) { cancel(); return }
    // The new workspace shows at once; a refusal (one during a turn, say) brings back where the agent is and the pane says so.
    cancel()
    void navigator.prompts.setWorkspace(agent, to, create).catch(error => reportUiError("prompt-workspace.move", error))
  }
  const label = `Workspace: ${workspace}`
  const name = workspace.replace(/\/+$/, "").split("/").at(-1) || workspace
  // The chip keeps its place and width while the field is open: the field floats over it, so no other chip moves.
  const chip = (placeholder: boolean) => placeholder
    ? <span className="prompt-setting prompt-setting-workspace" aria-hidden="true"><Icon name="folder" /><FitName>{name}</FitName></span>
    : <SettingButton className="prompt-setting-workspace" data-prompt-config-field="workspace" data-tooltip={label} aria-label={label} disabled={disabled} onClick={() => { opened(); setTyped(workspace) }}><Icon name="folder" /><FitName>{name}</FitName></SettingButton>
  if (!editing) return <span className="prompt-setting-slot prompt-workspace-slot">{chip(false)}</span>
  return <span className="prompt-setting-slot prompt-workspace-slot">
  {chip(true)}
  <span className="prompt-setting prompt-setting-workspace editing" data-prompt-config-field="workspace">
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
  </span>
})
