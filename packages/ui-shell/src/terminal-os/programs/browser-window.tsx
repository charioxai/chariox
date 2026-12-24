// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The main Browser program (dock, side panel): shows only the person's own Tabs (row 871).
import { memo, useMemo, type ComponentProps } from "react"
import type { KernelId, Navigator } from "@chariox/terminal-domain"
import type { ShellState } from "@chariox/terminal-os-model"

import type { RoomBrowserHost } from "@chariox/ui-web-platform/room-browser-host"
import { ChunkLoadFailed } from "../chunk-load-failed.js"
import { useDeferredChunk } from "../deferred-chunk.js"
import { Overlay } from "../overlay.js"
import { useCompact } from "../use-compact.js"
import { ActionControl } from "../action-control.js"
import { LoadingMark } from "../loading-mark.js"
import { roomBrowserChunk } from "../room-browser-chunk.js"
import { PlaceholderView } from "./program-window.js"
import type { ShowRequest } from "./open-program.js"

type RoomBrowserProps = ComponentProps<typeof import("../room-browser.js")["default"]>

const RoomBrowserSlot = memo(function RoomBrowserSlot(props: RoomBrowserProps) {
  const state = useDeferredChunk(roomBrowserChunk)
  if (state === "loading") return <LoadingMark />
  if (state === "failed") return <div className="workflow-settings" data-chunk-failed><ChunkLoadFailed message="This view did not load." /></div>
  const RoomBrowser = state.default
  return <RoomBrowser {...props} />
})

type BrowserWindowProps = { readonly navigator: Navigator; readonly host: RoomBrowserHost | undefined; readonly shell: ShellState; readonly title: string; readonly focused: boolean; readonly visible?: boolean; readonly compact?: boolean; readonly show: ShowRequest | null; readonly shown: (nonce: number) => void; readonly onNewRoom: () => void }

/** The window follows the selected machine: `kernelId` is that machine, null while the person has none. */
export const BrowserWindow = memo(function BrowserWindow({ kernelId, ...props }: BrowserWindowProps & { readonly kernelId: KernelId | null }) {
  if (kernelId === null) return <PlaceholderView icon="browser" title={props.title} line="No machines online" data-browser-window />
  return <MachineBrowser key={kernelId} kernelId={kernelId} {...props} />
})

const MachineBrowser = memo(function MachineBrowser({ navigator, host, kernelId, title, focused, visible = true, compact, show, shown }: BrowserWindowProps & { readonly kernelId: KernelId }) {
  // The request sits in the shell state, which is copied at every edit: the Browser sees one request, not one per copy.
  const request = useMemo(
    () => show,
    [show && "tabId" in show ? show.tabId : undefined, show && "url" in show ? show.url : undefined, show?.nonce],
  )
  if (!host) return <PlaceholderView icon="browser" title={title} line="" data-browser-window />
  return <section className="workspace-surface workspace-browser" data-browser-window data-browser-kernel={kernelId} data-browser-owner="person">
    <RoomBrowserSlot host={host} navigator={navigator} kernelId={kernelId} roomId={null} ownerScope="person" name={title} agents={[]} focused={focused} visible={visible} suspendWhenHidden={compact} showTab={request} onShown={shown} />
  </section>
})
