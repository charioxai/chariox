// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The first microphone click offers setup once for this kernel and device. Later changes belong in Settings.
export { DictationBanner } from "./dictation-banner.js"
export { DictationWaveform } from "./dictation-waveform.js"
import { NavRowButton } from "../design-system/NavRowButton.js"
import { memo, useEffect, useRef, useState } from "react"
import type { KernelDictation, KernelId } from "@chariox/terminal-domain"
import { followDictationModel, type DictationModelView } from "@chariox/terminal-domain/dictation"

import { DictationMenu } from "./dictation-menu.js"
import { loaderDelayMs } from "./programs/files/delayed-loading-mark.js"

import { reportUiError } from "./ui-error.js"

export const DictationModelMenu = memo(function DictationModelMenu({ dictation, kernelId, close, ready, chosen, settings, trigger }: { readonly trigger: HTMLElement; readonly dictation: KernelDictation; readonly kernelId: KernelId; readonly close: () => void; readonly ready: () => void; readonly chosen: () => void; readonly settings: () => void }) {
  const [view, setView] = useState<DictationModelView>({ kind: "checking" })
  const [lateCheck, setLateCheck] = useState(false)
  const [sizeBytes, setSizeBytes] = useState<number | null>(null)
  useEffect(() => {
    if (view.kind !== "checking") { setLateCheck(false); return }
    const timer = setTimeout(() => setLateCheck(true), loaderDelayMs)
    return () => clearTimeout(timer)
  }, [view.kind])
  const size = useRef(0), downloading = useRef(false)
  const follow = useRef<ReturnType<typeof followDictationModel> | null>(null)
  const callbacks = useRef({ close, ready, chosen, settings })
  callbacks.current = { close, ready, chosen, settings }
  useEffect(() => {
    let stopped = false
    const next = followDictationModel({
      calls: {
        status: async () => { const status = await dictation.status(kernelId); if (!stopped) { size.current = status.modelSizeBytes; setSizeBytes(status.modelSizeBytes) }; return status },
        downloadModel: async () => { await dictation.setService(kernelId, "local"); return dictation.downloadModel(kernelId) },
      },
      onView: value => {
        if (value.kind === "ready") {
          if (downloading.current) { callbacks.current.ready(); callbacks.current.close() }
          else setView({ kind: "ask", sizeBytes: size.current })
        } else setView(value)
      },
      onError: error => { downloading.current = false; reportUiError("dictation.model", error); setView({ kind: "failed", reason: error instanceof Error ? error.message : String(error) }) },
    })
    follow.current = next
    return () => { stopped = true; next.stop() }
  }, [dictation, kernelId])
  return <DictationMenu trigger={trigger} label="Dictation setup" close={close} busy={view.kind === "checking" || view.kind === "downloading"}>
    {view.kind === "downloading" ? <p className="menu-status-note" role="status">Downloading dictation model {view.percent}%</p> : null}
    {view.kind !== "downloading" ? <>
      <NavRowButton className="nav-row-primary" role="menuitem" data-action="download-dictation-model" disabled={sizeBytes === null || view.kind === "checking"} onClick={() => { if (downloading.current) return; downloading.current = true; setView({ kind: "checking" }); callbacks.current.chosen(); follow.current?.agree() }}><span>On this machine{sizeBytes === null ? view.kind === "checking" && lateCheck ? " (checking the size…)" : "" : ` (downloads ${Math.round(sizeBytes / 1_048_576)} MiB)`}</span></NavRowButton>
      <NavRowButton className="nav-row-primary" role="menuitem" data-action="dictation-services" onClick={() => { callbacks.current.chosen(); callbacks.current.settings() }}><span>Use OpenAI or ElevenLabs…</span></NavRowButton>
    </> : null}
    <NavRowButton className="nav-row-primary" role="menuitem" data-action="close-dictation-model" onClick={close}><span>{view.kind === "downloading" ? "Hide" : "Not now"}</span></NavRowButton>
  </DictationMenu>
})
