// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The device feeds a page reads from its first paint: which areas a machine has (Settings, the status bar) and its camera (the in-use
// indicator). The other areas' readers load with the windows that show them (device-area-readers.ts, data/window-resources.ts).
import { deviceAreas } from "@chariox/kernel-client/device"
import type {
  CameraActivity, CameraAgentPolicy, CameraCaptureMode, CameraDeletedItem, CameraDevice, CameraFacing, CameraFlashMode,
  CameraMediaItem, CameraMediaKind, CameraResolution, CameraSettings, CameraState, LocationState, DeviceArea, DeviceAreaStatus,
} from "@chariox/kernel-client/device"
import { mergeValue } from "../data/merge.js"
import { defineResource, noParams } from "../data/resource.js"
import { flag, fromFeedOrStored, given, isRecord, listOf, oneOf, optional, whole, words, type Read } from "../data/sanitize.js"

const deviceArea = oneOf<DeviceArea>(...deviceAreas)

/** Every area the kernel lists that this client knows. An area a newer kernel adds has no panel here and is left out. */
export const deviceAreasOf: Read<readonly DeviceAreaStatus[]> = value => {
  const areas = listOf(value, (entry): DeviceAreaStatus | null | undefined => {
    if (!isRecord(entry) || !words(entry.area) || !isRecord(entry.availability)) return undefined
    const { state, service, reason } = entry.availability
    if (state !== "available" && state !== "absent") return undefined
    if (!deviceArea(entry.area)) return null
    if (state === "available") return words(service) ? { area: entry.area, availability: { state, service } } : undefined
    return words(reason) ? { area: entry.area, availability: { state, reason } } : undefined
  })?.filter(entry => entry !== null)
  return areas?.length ? areas : undefined
}


const cameraFacing = oneOf<CameraFacing>("back", "front", "external")
const cameraFlashMode = oneOf<CameraFlashMode>("off", "auto", "on", "torch")
const cameraCaptureMode = oneOf<CameraCaptureMode>("photo", "video")
const cameraAgentPolicy = oneOf<CameraAgentPolicy>("allow", "ask", "deny")
const cameraMediaKind = oneOf<CameraMediaKind>("photo", "video")
const cameraResolutionOf: Read<CameraResolution> = value =>
  isRecord(value) && whole(value.width) && whole(value.height)
    ? { width: value.width, height: value.height }
    : undefined
const cameraDeviceOf: Read<CameraDevice> = value => {
  if (!isRecord(value) || !words(value.id) || !words(value.name) || !cameraFacing(value.facing)) return undefined
  const resolutions = listOf(value.resolutions, cameraResolutionOf)
  if (!resolutions || !flag(value.has_flash) || !whole(value.min_zoom_tenths) || !whole(value.max_zoom_tenths) || !whole(value.rotation_degrees)) return undefined
  return {
    id: value.id,
    name: value.name,
    facing: value.facing,
    resolutions,
    has_flash: value.has_flash,
    min_zoom_tenths: value.min_zoom_tenths,
    max_zoom_tenths: value.max_zoom_tenths,
    rotation_degrees: value.rotation_degrees,
  }
}
const cameraSettingsOf: Read<CameraSettings> = value => {
  if (!isRecord(value) || !optional(value.camera_id, words) || !cameraFlashMode(value.flash)) return undefined
  const resolution = value.resolution === undefined ? undefined : cameraResolutionOf(value.resolution)
  if (value.resolution !== undefined && resolution === undefined) return undefined
  if (!whole(value.timer_seconds) || !whole(value.zoom_tenths) || !cameraCaptureMode(value.mode)) return undefined
  return {
    ...given("camera_id", value.camera_id),
    ...given("resolution", resolution),
    flash: value.flash,
    timer_seconds: value.timer_seconds,
    zoom_tenths: value.zoom_tenths,
    mode: value.mode,
  }
}
const cameraActivityOf: Read<CameraActivity> = value => {
  if (!isRecord(value) || !flag(value.in_use) || !flag(value.recording) || !flag(value.viewfinder_open)) return undefined
  if (!optional(value.active_camera_id, words) || !optional(value.actor, words) || !optional(value.since_ms, whole)) return undefined
  return {
    in_use: value.in_use,
    recording: value.recording,
    viewfinder_open: value.viewfinder_open,
    ...given("active_camera_id", value.active_camera_id),
    ...given("actor", value.actor),
    ...given("since_ms", value.since_ms),
  }
}
const cameraMediaItemOf: Read<CameraMediaItem> = value => {
  if (!isRecord(value) || !words(value.path) || !words(value.name) || !cameraMediaKind(value.kind) || !words(value.mime_type)) return undefined
  if (!whole(value.size_bytes) || !whole(value.created_at_ms) || !whole(value.width) || !whole(value.height)) return undefined
  if (!optional(value.duration_ms, whole) || !optional(value.camera_id, words) || !optional(value.facing, cameraFacing)) return undefined
  return {
    path: value.path,
    name: value.name,
    kind: value.kind,
    mime_type: value.mime_type,
    size_bytes: value.size_bytes,
    created_at_ms: value.created_at_ms,
    width: value.width,
    height: value.height,
    ...given("duration_ms", value.duration_ms),
    ...given("camera_id", value.camera_id),
    ...given("facing", value.facing),
  }
}
const cameraDeletedItemOf: Read<CameraDeletedItem> = value => {
  if (!isRecord(value) || !words(value.path) || !words(value.name) || !cameraMediaKind(value.kind) || !whole(value.deleted_at_ms)) return undefined
  return { path: value.path, name: value.name, kind: value.kind, deleted_at_ms: value.deleted_at_ms }
}
export const cameraStateOf: Read<CameraState> = value => {
  const raw = isRecord(value) && value.kind === "state" && isRecord(value.state) ? value.state : value
  if (!isRecord(raw) || !whole(raw.revision) || !words(raw.save_dir)) return undefined
  const cameras = listOf(raw.cameras, cameraDeviceOf)
  const settings = cameraSettingsOf(raw.settings)
  const active = cameraActivityOf(raw.active)
  const gallery = listOf(raw.gallery, cameraMediaItemOf)
  const deleted = listOf(raw.deleted, cameraDeletedItemOf)
  const policy = isRecord(raw.policy) && cameraAgentPolicy(raw.policy.allow_agents) ? { allow_agents: raw.policy.allow_agents } : undefined
  if (!cameras || !settings || !active || !gallery || !deleted || !policy) return undefined
  return { revision: raw.revision, cameras, settings, active, policy, save_dir: raw.save_dir, gallery, deleted }
}

export const deviceAreasResource = defineResource<readonly DeviceAreaStatus[], undefined>({
  name: "device.areas", scope: "kernel", params: noParams, cache: "persist", maxBytes: 8 * 1024, schema: 1,
  revision: "kernel-feed", feed: "device_areas", owners: ["settings"],
  sanitize: fromFeedOrStored("areas", "areas", deviceAreasOf), merge: mergeValue,
})
export const deviceCameraResource = defineResource<CameraState, undefined>({
  name: "device.camera", scope: "kernel", params: noParams, cache: "memory", maxBytes: 64 * 1024, schema: 1,
  revision: "kernel-feed", feed: "device_area", owners: ["settings", "app-view"],
  sanitize: fromFeedOrStored("camera", "camera", cameraStateOf), merge: mergeValue,
})

// Keep the shared status feed free of coordinates, even if a point response is passed in.
export const locationStateOf: Read<LocationState> = value => {
  if (!isRecord(value)) return undefined
  const { enabled, allow_agents, in_use, tracking, actor, interval_s, issue } = value
  if (!flag(enabled) || !flag(allow_agents) || !flag(in_use) || !flag(tracking)) return undefined
  if (actor !== null && !words(actor) || issue !== null && !words(issue) || interval_s !== null && !whole(interval_s)) return undefined
  return { enabled, allow_agents, in_use, tracking, actor, interval_s, issue }
}

export const deviceLocationResource = defineResource<LocationState, undefined>({
  name: "device.location", scope: "kernel", params: noParams, cache: "memory", maxBytes: 4 * 1024, schema: 1,
  revision: "kernel-feed", feed: "device_area", owners: ["settings"],
  sanitize: fromFeedOrStored("location", "location", locationStateOf), merge: mergeValue,
})
