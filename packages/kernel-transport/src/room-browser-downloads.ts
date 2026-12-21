// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
// The first local protocol whose kernel takes a Room-scoped Browser command (`KernelBrowser` op `room`, naming the Room it acts for)
// and feeds that Room's finished downloads (`downloads_wait`, `reveal_download`): Landing 14, local 1015. A kernel below it rejects those
// commands, so the web sends the plain Browser commands and shows no download notice.
export const roomBrowserDownloadsMinimumProtocol = 1015
export const kernelSpeaksRoomBrowserDownloads = (protocol: number | null | undefined): boolean => (protocol ?? 0) >= roomBrowserDownloadsMinimumProtocol
