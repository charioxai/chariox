// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The agent's workspace in the Prompt bar's setting line. A click edits the path in place via the lazy PromptWorkspaceEditor.
import { SettingButton } from "../design-system/SettingButton.js"
import { memo, useCallback, useState } from "react"
import type { AgentRef, Navigator } from "@chariox/terminal-domain"

import { FitName } from "./fit-name.js"
import { Icon } from "./icon.js"
import { PromptWorkspaceEditor } from "./lazy-surfaces.js"

export const PromptWorkspace = memo(function PromptWorkspace({ navigator, agent, workspace, disabled, opened }: { readonly navigator: Navigator; readonly agent: AgentRef; readonly workspace: string; readonly disabled: boolean; readonly opened: () => void }) {
  const [editing, setEditing] = useState(false)
  const cancel = useCallback(() => setEditing(false), [])
  const label = `Workspace: ${workspace}`
  const name = workspace.replace(/\/+$/, "").split("/").at(-1) || workspace
  // The chip keeps its place and width while the field is open: the field floats over it, so no other chip moves.
  const chip = (placeholder: boolean) => placeholder
    ? <span className="prompt-setting prompt-setting-workspace" aria-hidden="true"><Icon name="folder" /><FitName>{name}</FitName></span>
    : <SettingButton className="prompt-setting-workspace" data-prompt-config-field="workspace" data-tooltip={label} aria-label={label} disabled={disabled} onClick={() => { opened(); setEditing(true) }}><Icon name="folder" /><FitName>{name}</FitName></SettingButton>
  if (!editing) return <span className="prompt-setting-slot prompt-workspace-slot">{chip(false)}</span>
  return <span className="prompt-setting-slot prompt-workspace-slot">
    {chip(true)}
    <PromptWorkspaceEditor navigator={navigator} agent={agent} workspace={workspace} cancel={cancel} />
  </span>
})
