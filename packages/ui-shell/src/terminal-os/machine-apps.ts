// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The Apps installed on the person's machines: each machine's own list, read from its resource feed. The Desktop shows only the selected machine's.
import { useEffect, useMemo, useState } from "react"
import { desktopAppsResource, isSystemAppId, SYSTEM_APP_IDS, type AppLinkPattern, type AppWindowMode, type DesktopApp, type KernelId, type Navigator, type OutlineKernel } from "@chariox/terminal-domain"

export { isSystemAppId, SYSTEM_APP_IDS }

const toBase64Url = (value: string): string => {
  const bytes = new TextEncoder().encode(value)
  let binary = ""
  for (const byte of bytes) binary += String.fromCharCode(byte)
  return btoa(binary).replace(/\+/g, "-").replace(/\//g, "_").replace(/=+$/g, "")
}

/** Person-doc-safe dock identifier (`[A-Za-z0-9_-]+`) for an installed App on a machine. */
export const installedAppDockId = (kernelId: KernelId, installationId: string): string =>
  `app_${toBase64Url(`${kernelId}\0${installationId}`)}`

export const isInstalledAppDockId = (id: string): boolean => id.startsWith("app_")

import { useOptionalHolders } from "./data/use-resource.js"

export interface MachineAppEntry {
  readonly key: string
  readonly kernelId: KernelId
  readonly kernelName: string
  readonly installationId: string
  readonly appId: string
  readonly name: string
  readonly icon: string | null
  /** Current installation generation, used to fence UninstallApp requests. */
  readonly generation?: string
  /** Manifest `ui.windowMode`: focus existing window (`single`, default) or open another window (`multiple`). */
  readonly windowMode?: AppWindowMode
  /** Manifest `ui.links` deep-link route & external HTTPS URL matchers. */
  readonly links?: readonly AppLinkPattern[]
  /** Installation channel (`dev` vs `release`) for Room-scoped deep-link resolution. */
  readonly channel?: "dev" | "release"
  /** Originating Room ID for `dev` installations. */
  readonly devRoomId?: string | null
}

export function useMachineApps(navigator: Navigator, kernels: readonly OutlineKernel[]): readonly MachineAppEntry[] {
  const remembered = useOptionalHolders(desktopAppsResource)
  const [byKernel, setByKernel] = useState<ReadonlyMap<KernelId, readonly DesktopApp[]>>(new Map())
  const kernelIds = kernels.map(kernel => kernel.id).join("\n")
  useEffect(() => {
    const stops = kernelIds.split("\n").filter(Boolean).map(kernelId => navigator.watchKernelResource(kernelId as KernelId, desktopAppsResource, undefined, {}, apps => setByKernel(previous => previous.get(kernelId as KernelId) === apps ? previous : new Map(previous).set(kernelId as KernelId, apps))))
    return () => { for (const stop of stops) stop() }
  }, [navigator, kernelIds])
  return useMemo(() => {
    const appsByKernel = new Map<KernelId, readonly DesktopApp[]>()
    for (const holder of remembered) if (holder.kernel) appsByKernel.set(holder.kernel, holder.data)
    for (const [id, apps] of byKernel) appsByKernel.set(id, apps)
    return kernels.flatMap(kernel => (appsByKernel.get(kernel.id) ?? []).map(app => ({
      key: `app:${kernel.id}:${app.installationId}`,
      kernelId: kernel.id,
      kernelName: kernel.name,
      installationId: app.installationId,
      appId: app.appId,
      name: app.name,
      icon: app.icon,
      ...(app.generation ? { generation: app.generation } : {}),
      ...(app.windowMode ? { windowMode: app.windowMode } : {}),
      ...(app.links ? { links: app.links } : {}),
      ...(app.channel ? { channel: app.channel } : {}),
      ...(app.devRoomId ? { devRoomId: app.devRoomId } : {}),
    })))
  }, [kernels, remembered, byKernel])
}
