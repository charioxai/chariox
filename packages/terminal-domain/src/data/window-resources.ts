// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The resources only windows show (docs/CLIENT_DATA_PLANE.md 4.6). Each is registered like every other resource, with its cache policy,
// revision source and feed, but its decoder is not in the first-paint bundle: a window that shows one awaits `decodeWindowResources()`
// before its first read, and the store keeps what was remembered or fed for one until its decoder is in.
import type { AirplaneState, BluetoothState, DeviceNotificationsState, DisplayState, MobileState, PowerState, SoundState, WifiState } from "@chariox/kernel-client/device"
import type { StoreAppDetail, StoreCatalogListing } from "../app-store.js"
import type { Contact, ContactsFeed } from "../contacts/contact-resources.js"
import type { NotificationSubscriptions } from "../notification-center/notification-subscriptions.js"
import type { CallSnapshot } from "../phone/kernel-phone.js"
import { defineWindowResource, noParams } from "./resource.js"

const decoders = () => import("./window-resource-decoders.js")
const deviceAreas = () => decoders().then(module => module.deviceAreaDecoders)

export const deviceWifiResource = defineWindowResource<WifiState, undefined>({
  name: "device.wifi", scope: "kernel", params: noParams, cache: "memory", maxBytes: 64 * 1024, schema: 1,
  revision: "kernel-feed", feed: "device_area", owners: ["settings"],
  decoder: () => deviceAreas().then(decoders => decoders.wifi),
})
export const deviceBluetoothResource = defineWindowResource<BluetoothState, undefined>({
  name: "device.bluetooth", scope: "kernel", params: noParams, cache: "memory", maxBytes: 64 * 1024, schema: 1,
  revision: "kernel-feed", feed: "device_area", owners: ["settings"],
  decoder: () => deviceAreas().then(decoders => decoders.bluetooth),
})
export const deviceMobileResource = defineWindowResource<MobileState, undefined>({
  name: "device.mobile", scope: "kernel", params: noParams, cache: "memory", maxBytes: 8 * 1024, schema: 1,
  revision: "kernel-feed", feed: "device_area", owners: ["settings"],
  decoder: () => deviceAreas().then(decoders => decoders.mobile),
})
export const deviceSoundResource = defineWindowResource<SoundState, undefined>({
  name: "device.sound", scope: "kernel", params: noParams, cache: "memory", maxBytes: 32 * 1024, schema: 1,
  revision: "kernel-feed", feed: "device_area", owners: ["settings"],
  decoder: () => deviceAreas().then(decoders => decoders.sound),
})
export const deviceDisplayResource = defineWindowResource<DisplayState, undefined>({
  name: "device.display", scope: "kernel", params: noParams, cache: "memory", maxBytes: 4 * 1024, schema: 1,
  revision: "kernel-feed", feed: "device_area", owners: ["settings"],
  decoder: () => deviceAreas().then(decoders => decoders.display),
})
export const devicePowerResource = defineWindowResource<PowerState, undefined>({
  name: "device.power", scope: "kernel", params: noParams, cache: "memory", maxBytes: 4 * 1024, schema: 1,
  revision: "kernel-feed", feed: "device_area", owners: ["settings"],
  decoder: () => deviceAreas().then(decoders => decoders.power),
})
export const deviceAirplaneResource = defineWindowResource<AirplaneState, undefined>({
  name: "device.airplane", scope: "kernel", params: noParams, cache: "memory", maxBytes: 1024, schema: 1,
  revision: "kernel-feed", feed: "device_area", owners: ["settings"],
  decoder: () => deviceAreas().then(decoders => decoders.airplane),
})
export const deviceNotificationsResource = defineWindowResource<DeviceNotificationsState, undefined>({
  name: "device.notifications", scope: "kernel", params: noParams, cache: "memory", maxBytes: 1024, schema: 1,
  revision: "kernel-feed", feed: "device_area", owners: ["settings"],
  decoder: () => deviceAreas().then(decoders => decoders.notifications),
})

/** Memory-only contacts list for one kernel, shared across Contacts, Phone, and Messages; never persisted to browser storage. */
export const contactsListResource = defineWindowResource<readonly Contact[], undefined>({
  name: "contacts.list", scope: "kernel", params: noParams, cache: "memory", maxBytes: 8 * 1024 * 1024, schema: 1,
  revision: "kernel-feed", feed: "person_contacts", owners: ["contacts", "phone", "messages"],
  decoder: () => decoders().then(module => module.contactsListDecoder),
})

/** Moves with every change of the person's contacts, and says how it stands with the phone's own address book. Memory only. */
export const contactsFeedResource = defineWindowResource<ContactsFeed, undefined>({
  name: "person_contacts", scope: "kernel", params: noParams, cache: "memory", maxBytes: 1024, schema: 1,
  revision: "kernel-feed", feed: "person_contacts", owners: ["contacts", "phone", "messages"],
  decoder: () => decoders().then(module => module.contactsFeedDecoder),
})

/** Memory-only call log for one kernel, as the Phone window shows it; never persisted to local browser storage. */
export const phoneHistoryResource = defineWindowResource<readonly CallSnapshot[], undefined>({
  name: "phone.history", scope: "kernel", params: noParams, cache: "memory", maxBytes: 128 * 1024, schema: 1, revision: "kernel-feed", feed: "room_list",
  owners: ["phone"],
  decoder: () => decoders().then(module => module.phoneHistoryDecoder),
})

/** One kernel's subscriptions and the workflows the person answers for, as the Subscriptions tab last read them. The kernel moves its
 *  Inbox revision with every change, and the tab lists again then; a remembered list stays shown while the machine reconnects. */
export const personSubscriptionsResource = defineWindowResource<NotificationSubscriptions, undefined>({
  name: "person_subscriptions", scope: "kernel", params: noParams, cache: "persist", maxBytes: 256 * 1024, schema: 1, revision: "kernel-poll", feed: null,
  owners: ["notifications"],
  decoder: () => decoders().then(module => module.personSubscriptionsDecoder),
})

const storeAppParams = { encode: (params: { readonly appId: string }) => JSON.stringify([params.appId]) }

export const storeCatalogResource = defineWindowResource<StoreCatalogListing, undefined>({
  name: "kernel.store.catalog", scope: "kernel", params: noParams, cache: "persist", maxBytes: 256 * 1024, schema: 1, revision: "kernel-request", feed: null,
  owners: ["store"],
  decoder: () => decoders().then(module => module.storeCatalogDecoder),
})

export const storeAppDetailResource = defineWindowResource<StoreAppDetail, { readonly appId: string }>({
  name: "kernel.store.app", scope: "kernel", params: storeAppParams, cache: "persist", maxBytes: 64 * 1024, limit: 24, schema: 1, revision: "kernel-request", feed: null,
  owners: ["store"],
  decoder: () => decoders().then(module => module.storeAppDetailDecoder),
})

export const windowResources = [
  contactsListResource, contactsFeedResource, personSubscriptionsResource, phoneHistoryResource,
  deviceWifiResource, deviceBluetoothResource, deviceMobileResource, deviceSoundResource, deviceDisplayResource, devicePowerResource,
  deviceAirplaneResource, deviceNotificationsResource, storeCatalogResource, storeAppDetailResource,
] as const

/** Loads the decoder of every window resource; a window that shows one draws once this settled, so its first read has the remembered data. */
export async function decodeWindowResources(): Promise<void> {
  await Promise.all(windowResources.map(resource => resource.windowDecoder.load()))
}
