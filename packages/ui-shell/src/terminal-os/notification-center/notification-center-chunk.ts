// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { withWindowDecoders } from "../data/window-decoders.js"
import { withPressStyles } from "../press-ready.js"

type NotificationCenter = typeof import("./notification-center-window.js")

let chunk: Promise<NotificationCenter> | undefined
let loaded: NotificationCenter | undefined
let injected: (() => Promise<NotificationCenter>) | null = null

/**
 * The Notification center, its tables and its data hooks open only from the sidebar or a card, so a cold load does not carry them. A failed fetch
 * (a dropped link, a deploy that replaced the chunk) is forgotten, so the next use fetches again.
 */
export const loadNotificationCenter = () => chunk ??= withWindowDecoders((injected ?? withPressStyles(() => import("./notification-center-window.js")))()).then(
  module => loaded = module,
  error => { chunk = undefined; throw error },
)

export const readyNotificationCenter = () => loaded

export function setNotificationCenterImportForTests(load: (() => Promise<NotificationCenter>) | null): void { injected = load; chunk = undefined; loaded = undefined }
