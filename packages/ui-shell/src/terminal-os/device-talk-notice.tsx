// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 2544 + Row 3065: brief inline notice for kernel-owned press-to-talk refusals ("Talk is already open.",
// "Finish the call to talk.") rendered inside the top bar or active call screen (never floating fixed over content).
import { memo } from "react"
import { useHeadStyle, warmHeadStyle } from "./head-style.js"

export const deviceTalkNoticeStyles = `
.terminal-os .device-talk-notice {
  display: inline-flex;
  align-items: center;
  justify-content: center;
  max-width: 100%;
  min-width: 0;
  overflow: hidden;
  white-space: nowrap;
  text-overflow: ellipsis;
  color: var(--ink);
  font-weight: 500;
  line-height: 1.3;
  text-align: center;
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
  return (
    <span
      className="device-talk-notice"
      role="status"
      aria-live="polite"
      data-device-talk-notice
    >
      {message}
    </span>
  )
})
