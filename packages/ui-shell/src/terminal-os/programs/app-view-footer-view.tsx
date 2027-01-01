// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Trusted Chariox App window footer: renders validated declarative JSON items from the App
// alongside the Chariox-owned Agent Pane toggle, strictly outside the opaque srcdoc iframe.
import { FileInput } from "../../design-system/FileInput.js"
import { AppButton } from "../../design-system/AppButton.js"
import { NavRowButton } from "../../design-system/NavRowButton.js"
import { memo, useRef, useState } from "react"
import { DictationMenu } from "../dictation-menu.js"
import { ActionControl } from "../action-control.js"
import { Icon } from "../icon.js"
import type { AppAgentPaneState } from "./app-view-agent-pane.js"
import { isAgentPaneVisible } from "./app-view-agent-pane.js"
import { AppProjectControls, type AppProjectState } from "./app-project-controls.js"
import type { AppFooterActionEvent, AppFooterState } from "./app-view-footer.js"

export const AppViewFooter = memo(function AppViewFooter({
  footer,
  project,
  agentPane,
  onAction,
  onToggleAgentPane,
  devModeOpen = false,
  onToggleDevMode,
  foldersOpen = false,
  onToggleFolders,
  onOpenFiles,
  fileHandoffBusy = false,
}: {
  readonly footer: AppFooterState
  readonly project?: AppProjectState | undefined
  readonly agentPane: AppAgentPaneState
  readonly onAction: (event: AppFooterActionEvent) => void
  readonly onToggleAgentPane: () => void
  readonly devModeOpen?: boolean
  readonly onToggleDevMode?: () => void
  readonly foldersOpen?: boolean
  readonly onToggleFolders?: () => void
  readonly onOpenFiles?: (files: readonly File[]) => void
  readonly fileHandoffBusy?: boolean
}) {
  const more = useRef<HTMLButtonElement>(null)
  const [menu, setMenu] = useState(false)
  const paneVisible = isAgentPaneVisible(agentPane)
  const fileInputRef = useRef<HTMLInputElement>(null)
  return (
    <footer className="app-kernel-footer app-view-footer" data-app-view-footer data-project={project ? "" : undefined} aria-label="App footer">
      <div className="app-view-footer-items" data-app-view-footer-items>
        {project ? <AppProjectControls project={project} /> : footer.items.map((item, index) => {
          const key = item.id ?? `${item.kind}-${index}`
          if (item.kind === "separator") {
            return <span key={key} className="app-view-footer-sep" role="separator" aria-orientation="vertical" />
          }
          if (item.kind === "status") {
            return (
              <span key={key} className={`app-view-footer-status tone-${item.tone ?? "muted"}`} data-footer-status={item.id ?? String(index)}>
                {item.icon ? <Icon name={item.icon} /> : null}
                <small>{item.text}</small>
              </span>
            )
          }
          if (item.kind === "toggle") {
            return (
              <ActionControl key={key} action="room.app_open"><AppButton
                className={`${item.pressed ? " pressed" : ""}`}
                data-footer-action={item.id}
                aria-pressed={item.pressed}
                disabled={item.disabled}
                onClick={() => onAction({ id: item.id, pressed: !item.pressed })}
              >
                {item.icon ? <Icon name={item.icon} /> : null}
                <span>{item.label}</span>
              </AppButton></ActionControl>
            )
          }
          return (
            <ActionControl key={key} action="room.app_open"><AppButton
              className={`variant-${item.variant ?? "default"}`}
              data-footer-action={item.id}
              disabled={item.disabled}
              onClick={() => onAction({ id: item.id })}
            >
              {item.icon ? <Icon name={item.icon} /> : null}
              <span>{item.label}</span>
            </AppButton></ActionControl>
          )
        })}
      </div>
      <div className="app-view-footer-chrome" data-app-view-footer-chrome>
        {onOpenFiles && <FileInput ref={fileInputRef} multiple hidden data-app-open-files-input aria-label="Open file in App"
          onChange={event => {
            const chosen = Array.from(event.target.files ?? [])
            event.target.value = ""
            if (chosen.length > 0) onOpenFiles(chosen)
          }} />}
        {(onOpenFiles || onToggleFolders) && <AppButton data-action="app-more" ref={more}
          aria-label="More App actions" aria-haspopup="menu" aria-expanded={menu} onClick={() => setMenu(open => !open)}>
          <Icon name="more-vertical" />
        </AppButton>}
        {menu && more.current && <DictationMenu trigger={more.current} label="App actions" close={() => setMenu(false)}>
          {onOpenFiles && <NavRowButton role="menuitem" className="nav-row-primary" data-action="app-open-files"
            disabled={fileHandoffBusy} onClick={() => { setMenu(false); fileInputRef.current?.click() }}>
            <Icon name="file" />{fileHandoffBusy ? "Opening…" : "Open file"}
          </NavRowButton>}
          {onToggleFolders && <NavRowButton role="menuitem" className="nav-row-primary" data-action="toggle-app-folder-grants"
            aria-expanded={foldersOpen} onClick={() => { setMenu(false); onToggleFolders() }}>
            <Icon name="folder" />Folders
          </NavRowButton>}
        </DictationMenu>}
        {onToggleDevMode ? (
          <AppButton
            className={`${devModeOpen ? " pressed" : ""}`}
            data-action="toggle-app-dev-mode"
            aria-pressed={devModeOpen}
            aria-label={devModeOpen ? "Hide Developer Mode" : "Show Developer Mode"}
            onClick={onToggleDevMode}
          >
            <Icon name="code" />
            <span>Dev</span>
          </AppButton>
        ) : null}
        <ActionControl action="panel.open"><AppButton
          className={`app-view-agent-toggle${paneVisible ? " pressed" : ""}`}
          data-action="toggle-app-agent-pane"
          aria-pressed={paneVisible}
          aria-label={paneVisible ? "Hide Agent Pane" : "Show Agent Pane"}
          onClick={onToggleAgentPane}
        >
          <Icon name="agent" />
          <span>Agent</span>
        </AppButton></ActionControl>
      </div>
    </footer>
  )
})
