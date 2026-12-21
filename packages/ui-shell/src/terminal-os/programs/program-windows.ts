// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The windows that are not a Room and that a cold page draws only when the shell remembers one open (about 135 KB): their own chunk
// (programs/program-windows-chunk.tsx), loaded with the first such window or once the shell is idle.
import type { DataStore, Navigator } from "@chariox/terminal-domain"
import { FilesRegistry } from "@chariox/terminal-domain/files"
import { closeAccountRegistry } from "./account-registry.js"

export { detectFormat } from "@chariox/terminal-domain/files"
export { accountRegistryFor } from "./account-registry.js"
export { EnvironmentWindow } from "../environment-window.js"
export { MachinesWindow } from "../machines/machines-window.js"
export { FilesWindow } from "./files/files-window.js"
export { VaultWindow } from "./vault-window.js"
export { ExtensionsWindow } from "./extensions-window.js"
export { AppViewWindow } from "./app-view-window.js"
export { TerminalWindow } from "./terminal-window.js"
export { SkillsWindow } from "./skills-window.js"
export { ProjectWindow } from "../project-window.js"
export { BrowserWindow } from "./browser-window.js"
export { PhoneWindow } from "./phone/phone-window.js"
export { MessagesWindow } from "./messages/messages-window.js"
export { ContactsWindow } from "./contacts/contacts-window.js"
export { StoreWindow } from "./store-window.js"
export { AssistantsWindow } from "../assistants/assistants-window.js"
export { selectTabAssistant } from "../assistants/assistant-actions.js"
export { NotificationCenterView } from "../notification-center/notification-center-view.js"
export { NewWorkflowCanvas } from "../workflows/new-workflow-canvas.js"

// Kept while the shell lives (closed on TerminalOs unmount), so Settings → Accounts shows each kernel's last list at once
// and Files keeps active transfers across window closes, without pulling either domain into the cold Room bundle.
const filesRegistries = new WeakMap<Navigator, FilesRegistry>()

export function filesRegistryFor(navigator: Navigator, data: DataStore): FilesRegistry {
  let registry = filesRegistries.get(navigator)
  if (!registry) {
    registry = new FilesRegistry(navigator, { data })
    filesRegistries.set(navigator, registry)
  }
  return registry
}

export function closeShellRegistries(navigator: Navigator): void {
  closeAccountRegistry(navigator)
  const files = filesRegistries.get(navigator)
  if (files) {
    filesRegistries.delete(navigator)
    files.close()
  }
}
