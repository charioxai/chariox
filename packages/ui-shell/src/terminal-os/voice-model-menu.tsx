// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// First-use voice setup menu anchored above the Prompt bar mute control, mirroring DictationModelMenu.
import { NavRowButton } from "../design-system/NavRowButton.js"
import { memo, useEffect, useRef, useState } from "react"
import type { KernelId } from "@chariox/terminal-domain"
import { followVoiceModel, type KernelVoice, type VoiceModelView } from "@chariox/terminal-domain/voice"

import { DictationMenu } from "./dictation-menu.js"
import { reportUiError } from "./ui-error.js"

export const VoiceModelMenu = memo(function VoiceModelMenu({ voice, kernelId, close, ready, chosen, settings, trigger }: {
  readonly trigger: HTMLElement
  readonly voice: KernelVoice
  readonly kernelId: KernelId
  readonly close: () => void
  readonly ready: () => void
  readonly chosen: () => void
  readonly settings: () => void
}) {
  const [view, setView] = useState<VoiceModelView>({ kind: "checking" })
  const [sizeBytes, setSizeBytes] = useState<number | null>(null)
  const [localSupported, setLocalSupported] = useState(true)
  const size = useRef(0)
  const downloading = useRef(false)
  const follow = useRef<ReturnType<typeof followVoiceModel> | null>(null)
  const callbacks = useRef({ close, ready, chosen, settings })
  callbacks.current = { close, ready, chosen, settings }

  useEffect(() => {
    let stopped = false
    const next = followVoiceModel({
      calls: {
        status: async () => {
          const status = await voice.status(kernelId)
          if (!stopped) {
            size.current = status.modelSizeBytes
            setSizeBytes(status.modelSizeBytes)
            setLocalSupported(status.localSupported)
          }
          return status
        },
        downloadModel: async () => {
          await voice.setService(kernelId, "local")
          return voice.downloadModel(kernelId)
        },
      },
      onView: value => {
        if (value.kind === "downloading") {
          downloading.current = true
          setView(value)
        } else if (value.kind === "ready") {
          if (downloading.current) {
            callbacks.current.ready()
            callbacks.current.close()
          } else {
            setView({ kind: "ask", sizeBytes: size.current })
          }
        } else {
          setView(value)
        }
      },
      onError: error => {
        downloading.current = false
        reportUiError("voice.model", error)
        setView({ kind: "failed", reason: error instanceof Error ? error.message : String(error) })
      },
    })
    follow.current = next
    return () => { stopped = true; next.stop() }
  }, [voice, kernelId])

  const sizeLabel = sizeBytes === null ? "" : ` (~${Math.round(sizeBytes / 1_048_576)} MiB)`

  return (
    <DictationMenu trigger={trigger} label="Voice setup" close={close} busy={view.kind === "checking" || view.kind === "downloading"}>
      {view.kind === "downloading" ? <p className="menu-status-note" role="status">Downloading local voice {view.percent}%</p> : null}
      {view.kind !== "downloading" ? <>
        {localSupported ? <NavRowButton
          className="nav-row-primary"
          role="menuitem"
          data-action="download-voice-model"
          disabled={sizeBytes === null || view.kind === "checking"}
          onClick={() => {
            if (downloading.current) return
            downloading.current = true
            setView({ kind: "checking" })
            callbacks.current.chosen()
            follow.current?.agree()
          }}
        >
          <span>Download local voice{sizeLabel}</span>
        </NavRowButton> : null}
        <NavRowButton
          className="nav-row-primary"
          role="menuitem"
          data-action="voice-settings"
          onClick={() => {
            callbacks.current.chosen()
            callbacks.current.settings()
          }}
        >
          <span>Voice settings</span>
        </NavRowButton>
      </> : null}
      <NavRowButton className="nav-row-primary" role="menuitem" data-action="close-voice-model" onClick={close}>
        <span>{view.kind === "downloading" ? "Hide" : "Not now"}</span>
      </NavRowButton>
    </DictationMenu>
  )
})
