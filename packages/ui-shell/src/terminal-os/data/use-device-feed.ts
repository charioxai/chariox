// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { useEffect } from "react"
import { deviceAreasResource, deviceCameraResource, type KernelId, type Navigator, type Resource } from "@chariox/terminal-domain"
import type { DeviceArea } from "@chariox/kernel-client/device"
import { useResource } from "./use-resource.js"

// The Navigator writes snapshots to the store, including the revision used to resume a watch.
export function useDeviceFeed<T>(navigator: Navigator, kernel: KernelId | null, resource: Resource<T, undefined>, area?: DeviceArea, voiceAvailable?: boolean) {
  const view = useResource(resource, kernel, undefined)
  useEffect(() => {
    if (kernel) return navigator.watchKernelResource(kernel, resource, undefined, area ? { area } : {}, () => {})
  }, [navigator, kernel, resource, area, voiceAvailable])
  return kernel && view.state === "data" ? view.data : null
}

/** Live camera state for one machine (powers the desktop/phone camera in-use indicator without polling). */
export function useDeviceCamera(navigator: Navigator, kernel: KernelId | null) {
  const areas = useDeviceFeed(navigator, kernel, deviceAreasResource)
  const available = areas?.some(row => row.area === "camera" && row.availability.state === "available") ? kernel : null
  return useDeviceFeed(navigator, available, deviceCameraResource, "camera")
}
