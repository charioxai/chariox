// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 2544: brief top-edge pill for kernel-owned press-to-talk refusals ("Talk is already open.",
// "Finish the call to talk.") on the open screen or over an active call. Never blocks or covers bottom End keys.
import { memo, useRef, useState } from "react"
import { createPortal } from "react-dom"
import { useHeadStyle, warmHeadStyle } from "./head-style.js"
import { useTopLayerPopover } from "./programs/phone/call-layer.js"

export const deviceTalkNoticeStyles = `
.terminal-os .device-talk-notice {
  position: fixed;
  inset: auto;
  top: calc(var(--system-row-h, var(--size-28)) + var(--density-gap, var(--size-8)) * 1.5);
  left: 50%;
  transform: translateX(-50%);
  margin: 0;
  padding: calc(var(--density-gap, var(--size-8)) * 1.1) calc(var(--density-gap, var(--size-8)) * 2);
  width: max-content;
  max-width: min(calc(var(--px) * 340), calc(100vw - var(--density-gap, var(--size-8)) * 4));
  border-radius: var(--radius-999);
  border: var(--px) solid var(--line, var(--talk-notice-line));
  background: var(--panel, var(--talk-notice-panel));
  color: var(--ink, var(--talk-notice-ink));
  font-weight: 600;
  line-height: 1.3;
  text-align: center;
  box-shadow: var(--talk-notice-shadow);
  z-index: calc(var(--z-toast, 900) * 10);
  pointer-events: none;
}
`

warmHeadStyle("device-talk-notice", deviceTalkNoticeStyles)

export const DeviceTalkNotice = memo(function DeviceTalkNotice({
  message,
}: {
  readonly message: string
}) {
  useHeadStyle("device-talk-notice", deviceTalkNoticeStyles)
  const home = useRef<HTMLDivElement>(null)
  const panelRef = useRef<HTMLDivElement>(null)
  const [host] = useState(() => document.createElement("div"))
  useTopLayerPopover(home, panelRef, host)
  return (
    <>
      <div ref={home} style={{ display: "contents" }} />
      {createPortal(
        <div
          ref={panelRef}
          popover="manual"
          className="device-talk-notice"
          role="status"
          aria-live="polite"
          data-device-talk-notice
        >
          {message}
        </div>,
        host,
      )}
    </>
  )
})
