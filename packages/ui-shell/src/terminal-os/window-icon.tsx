// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import type { WindowTab } from "@chariox/terminal-os-model"
import { createContext, memo, useContext } from "react"

import { AppIconArtwork } from "./app-icon.js"
import { Icon } from "./icon.js"
import type { MachineAppEntry } from "./machine-apps.js"
import { windowIcon } from "./window-title.js"

const appKey = (kernel: unknown, installation: unknown) => `${String(kernel)}:${String(installation)}`

/** The installed Apps' own icons, the same ones the dock and the launcher show. */
export const WindowAppIcons = createContext<ReadonlyMap<string, string>>(new Map())
export const windowAppIcons = (apps: readonly Pick<MachineAppEntry, "kernelId" | "installationId" | "icon">[]): ReadonlyMap<string, string> =>
  new Map(apps.flatMap(app => app.icon ? [[appKey(app.kernelId, app.installationId), app.icon] as const] : []))

/** What a window shows of its kind: an App its own icon, everything else its glyph. An App without an icon keeps the glyph. */
export const WindowIcon = memo(function WindowIcon({ tab }: { readonly tab: WindowTab }) {
  const icons = useContext(WindowAppIcons)
  const app = tab.kind === "app-view" ? icons.get(appKey(tab.kernel, tab.installationId)) : undefined
  return app ? <AppIconArtwork className="icon window-app-icon" src={app} /> : <Icon name={windowIcon(tab)} />
})
