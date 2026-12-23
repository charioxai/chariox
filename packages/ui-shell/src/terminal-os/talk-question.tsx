// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 1409: a phone asks its person once whether a double press of the power button may talk to their agent while the
// phone is locked. Settings → Lock screen changes the answer.
import { memo, useState } from "react"
import type { KernelId, Navigator } from "@chariox/terminal-domain"

import { useDeviceLock } from "./data/use-device-lock.js"
import { useHeadStyle, warmHeadStyle } from "./head-style.js"
import { Overlay } from "./overlay.js"
import { uninstallAppConfirmStyles } from "./uninstall-app-confirm-styles.js"
import { talkWhileLockedRisk } from "./talk-while-locked.js"

warmHeadStyle("uninstall-app-confirm", uninstallAppConfirmStyles)

const TalkQuestion = memo(function TalkQuestion({ navigator, kernelId }: { readonly navigator: Navigator; readonly kernelId: KernelId }) {
  useHeadStyle("uninstall-app-confirm", uninstallAppConfirmStyles)
  const lock = useDeviceLock(navigator, kernelId, false)
  const [error, setError] = useState<string | null>(null)
  const [later, setLater] = useState(false)
  if (later) return null
  const answer = async (on: boolean) => {
    setError(null)
    const result = await lock.setTalkWhileLocked(on)
    if (!result.ok) setError(result.refusal?.message ?? "That did not work.")
  }
  return (
    <Overlay label="Talk while locked" className="app-popup uninstall-app-popup short-sheet" layer="app-popup-layer uninstall-app-popup-layer" deferFocus="after-transition" onClose={() => setLater(true)}>
      <div className="app-popup-body" data-talk-question>
        <p className="uninstall-app-title">Talk to your agent while the phone is locked?</p>
        <p className="uninstall-app-note">Press the power button twice and speak. {talkWhileLockedRisk}</p>
        {error ? <p className="uninstall-app-error" role="alert">{error}</p> : null}
        <div className="dialog-actions">
          <button type="button" className="button-secondary" data-action="talk-while-locked-off" disabled={lock.busy} onClick={() => { void answer(false) }}>Leave off</button>
          <button type="button" className="button-inverted" data-action="talk-while-locked-on" disabled={lock.busy} onClick={() => { void answer(true) }}>Turn on</button>
        </div>
      </div>
    </Overlay>
  )
})

export default TalkQuestion
