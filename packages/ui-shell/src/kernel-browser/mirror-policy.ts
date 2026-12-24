// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { browserMirror2MinimumProtocolVersion } from "../kernel/browser-mirror2.js"
import { webFeatureMinimumProtocolVersion } from "@chariox/kernel-transport/web-feature-protocol"

/** protocol 503 kernels stream author-CSS snapshots and compact deltas, take committed control state, resend lost packets and give each frame document its own fragment. */
export function supportsBrowserMirror2(protocol: number | undefined): boolean {
  return Number.isInteger(protocol) && protocol! >= browserMirror2MinimumProtocolVersion
}

/** protocol 530: the band takes middle/right clicks and Tab drags, and the kernel
 * Chrome window's popups (menus, omnibox dropdown, extension popups) are streamed. */
export function supportsBrowserChromePopups(protocol: number | undefined): boolean {
  return Number.isInteger(protocol) && protocol! >= 530
}
/** Protocol 920: the kernel reads the cursor the page shows at a point (`pointer_cursor`). */
export function supportsPointerCursor(protocol: number | undefined): boolean {
  return Number.isInteger(protocol) && protocol! >= 920
}
/** Protocol 540: the kernel keeps the omnibox list's stream warm and a state read re-reads the list. */
export function supportsWarmOmniboxList(protocol: number | undefined): boolean {
  return Number.isInteger(protocol) && protocol! >= 540
}

export function browserDeviceScaleFactor(): 1 | 2 {
  return typeof devicePixelRatio === "number" && devicePixelRatio >= 2 ? 2 : 1
}

/** allocated 629 keeps mirror/video attachments while the owned page resizes. */
export function supportsBrowserLiveResize(protocol:number|undefined):boolean {
  return Number.isInteger(protocol)&&protocol!>=webFeatureMinimumProtocolVersion
}

/** Row 502 / 1264 (protocol 1040): native Chromium tab muting (`op: "mute"`). */
export const browserMuteMinimumProtocol = 1040
export function supportsBrowserMute(protocol: number | undefined): boolean {
  return Number.isInteger(protocol) && protocol! >= browserMuteMinimumProtocol
}
