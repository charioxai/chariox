// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
import { integratedProtocolVersion } from "./integrated-protocol-version.js"
// Staging union: only multidomain paths depend on local protocol 443.
export const multidomainMinimumProtocol = 443

// coordinator491 pins the shared tab provenance/activity projection.
export const agentBrowserTabsMinimumProtocol = integratedProtocolVersion

// bounded canvas key modifiers on the integration line.
export const browserKeyboardModifiersMinimumProtocol = 517

// coordinator-allocated portable Browser header; 567 remains supported.
export const browserHeaderMinimumProtocol = 577

// Shared JavaScript dialogs are visible and answerable on the kernel browser.
export const browserDialogMinimumProtocol = 630

// A parked Browser state read (`state_wait`) exists from local protocol 556.
export const browserStateWaitMinimumProtocol = 556

// A person's "Show tab" (a card's button, Follow agent) makes Chrome itself show the Tab (protocol 986).
export const browserShowTabMinimumProtocol = 986

// The Room-scoped Browser command minimum (local 1015) is shared with the Room window.
export { kernelSpeaksRoomBrowserDownloads, roomBrowserDownloadsMinimumProtocol } from "./room-browser-downloads.js"

// Row 871: kernel-enforced Room vs Person Tab ownership, scoped StateWait, and DisplayFocus (protocol 1041).
export const browserRoomOwnershipMinimumProtocol = 1041

// Row 3011: background prewarm marks mirror_subscribe/display_subscribe with `prefetch: true` (protocol 1135).
export const browserPrefetchMinimumProtocol = 1135
