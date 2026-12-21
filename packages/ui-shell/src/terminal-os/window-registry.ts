// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Every window the shell can show, by kind. The reload-stability drill has a scenario for each key (scripts/reload-stability/scenarios.mjs), and each
// resource names the windows that show it (packages/terminal-domain/src/data/resources.ts), so a window cannot land without its reload case or its data.
import type { WindowTab } from "@chariox/terminal-os-model"

import { featureId } from "./programs/open-program.js"

export type WindowKey = "sidebar" | "room" | "workflow" | "project" | "environment" | "machines" | "files" | "vault" | "terminal" | "extensions" | "skills" | "browser" | "machine-chip" | "phone" | "messages" | "assistants" | "contacts" | "store" | "app-view" | "settings" | "new-room" | "program" | "notifications" | "agents-panel"

/** `pendingSlice`: the slice of docs/CLIENT_DATA_PLANE.md that brings the window's data onto the layer; until then the window owns no resource. */
export const windowRegistry: Readonly<Record<WindowKey, { readonly label: string; readonly pendingSlice?: string }>> = {
  sidebar: { label: "Sidebar" },
  room: { label: "Room" },
  workflow: { label: "Workflow" },
  project: { label: "Project" },
  environment: { label: "Environment" },
  machines: { label: "Machines" },
  files: { label: "Files" },
  vault: { label: "Vault" },
  terminal: { label: "Terminal" },
  // Extensions and Skills are Settings sections now; they keep their reload cases and data owners.
  extensions: { label: "Extensions", pendingSlice: "S4" },
  skills: { label: "Skills" },
  browser: { label: "Browser", pendingSlice: "S7" },
  phone: { label: "Phone" },
  messages: { label: "Messages" },
  contacts: { label: "Contacts" },
  store: { label: "Store" },
  assistants: { label: "Assistants" },
  "app-view": { label: "App" },
  settings: { label: "Settings" },
  "new-room": { label: "New room" },
  "machine-chip": { label: "Machine chip" },
  program: { label: "Program tab", pendingSlice: "S4" },
  notifications: { label: "Notification center" },
  "agents-panel": { label: "Agents panel" },
}

/** The window a tab shows. A tab missing what its window needs (a kernel, a Project) is a program tab, as the shell has always drawn it. */
export function windowKeyOf(tab: WindowTab): WindowKey {
  if (tab.kind === "room" || tab.kind === "workflow") return tab.kind
  if (tab.kind === "project" && typeof tab.kernel === "string" && (typeof tab.projectId === "string" || tab.projectId === null)) return "project"
  if (tab.kind === "environment" && typeof tab.kernel === "string" && typeof tab.projectId === "string") return "environment"
  if (tab.kind === "app-view" && typeof tab.kernel === "string" && typeof tab.installationId === "string") return "app-view"
  const feature = featureId(tab)
  if (feature === "machines" || feature === "files" || feature === "vault" || feature === "terminal" || feature === "browser" || feature === "store" || feature === "settings" || feature === "notifications") return feature
  if (feature === "phone" || feature === "messages" || feature === "contacts" || feature === "assistants") return feature
  return "program"
}
