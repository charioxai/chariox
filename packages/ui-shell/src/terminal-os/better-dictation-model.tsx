// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// On a phone: the better speech model beside the small one, what it needs, and the way back.
import { useState } from "react"
import type { DictationBetterModel } from "@chariox/terminal-domain"

import { ActionControl } from "./action-control.js"
import { Icon } from "./icon.js"

const megabytes = (bytes: number) => `${Math.round(bytes / 1_048_576)} MiB`
const gigabytes = (bytes: number) => `${(Math.ceil(bytes / 100_000_000) / 10).toFixed(1)} GB`

export function BetterDictationModel({ better, busy, download, use }: {
  readonly better: DictationBetterModel
  readonly busy: boolean
  /** Resolves with true when the phone is not on Wi-Fi and the person has to agree to mobile data. */
  readonly download: (mobileData: boolean) => Promise<boolean>
  readonly use: (on: boolean) => void
}) {
  const [askMobileData, setAskMobileData] = useState(false)
  const start = (mobileData: boolean) => { void download(mobileData).then(setAskMobileData) }
  if (better.model.state === "downloading") {
    const { receivedBytes, totalBytes } = better.model
    // All of it is there: unpacking takes minutes on a phone.
    const now = receivedBytes >= totalBytes ? "Unpacking the better model, this takes a few minutes." : `Downloading the better model — ${Math.floor(receivedBytes * 100 / Math.max(1, totalBytes))}%.`
    return <div className="status-row" role="status"><Icon name="mic" /><span>{now} The small one works until then.</span></div>
  }
  if (better.model.state === "ready") {
    if (better.inUse && !better.smallModelReady) return <div className="status-row" role="status"><Icon name="mic" /><span>Using the better model</span></div>
    return <>
      <div className="status-row" role="status"><Icon name="mic" /><span>{better.inUse ? "Using the better model" : "Using the small model"}</span></div>
      <ActionControl action="dictation.configure"><button type="button" className="nav-row nav-row-primary" data-action="change-dictation-model" disabled={busy} onClick={() => use(!better.inUse)}><span>{better.inUse ? "Use the small model" : "Use the better model"}</span></button></ActionControl>
    </>
  }
  return <>
    <p className="menu-status-note" data-better-model-note>A better model makes about half as many mistakes. It needs {gigabytes(better.freeBytesNeeded)} of free space, and {gigabytes(better.memoryBytes)} of memory while it listens. Parakeet v3 by NVIDIA, licence CC BY 4.0.</p>
    {better.model.state === "failed" ? <div className="status-row" role="alert"><span>{better.model.reason}</span></div> : null}
    {askMobileData ? <div className="status-row" role="alert"><span>This phone is not on Wi-Fi.</span></div> : null}
    <ActionControl action="dictation.configure"><button type="button" className="nav-row nav-row-primary" data-action="download-better-dictation-model" disabled={busy} onClick={() => start(askMobileData)}><Icon name="mic" /><span>{askMobileData ? `Download over mobile data (${megabytes(better.sizeBytes)})` : `Download the better model (${megabytes(better.sizeBytes)})`}</span></button></ActionControl>
  </>
}
