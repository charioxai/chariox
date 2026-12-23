// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { memo, useEffect, useLayoutEffect, useRef } from "react"
import type { CallTranscriptLine } from "@chariox/terminal-domain"
import { useHeadStyle, warmHeadStyle } from "../../head-style.js"

const transcriptStyles = `
.terminal-os .phone-transcript { display: grid; align-content: start; text-align: start; min-height: 0; min-width: 0; overflow-wrap: anywhere; gap: calc(var(--px) * 6); padding: calc(var(--px) * 10) calc(var(--px) * 12); border: var(--rule); border-radius: var(--density-radius); background: var(--panel); max-height: calc(var(--px) * 180); overflow: auto; overscroll-behavior: contain; }
.terminal-os .phone-transcript-line { display: grid; grid-template-columns: calc(var(--px) * 56) minmax(0, 1fr); gap: var(--density-gap); line-height: 1.4; }
.terminal-os .phone-transcript-speaker { color: var(--muted); font-weight: 600; }
`
warmHeadStyle("phone-call-transcript", transcriptStyles)

const speakerLabel: Readonly<Record<CallTranscriptLine["speaker"], string>> = { caller: "Caller", agent: "Agent", person_instruction: "To agent", note: "Note" }

export const CallTranscript = memo(function CallTranscript({ lines, label = "Live call transcript" }: { readonly lines: readonly CallTranscriptLine[]; readonly label?: string }) {
  useHeadStyle("phone-call-transcript", transcriptStyles)
  const log = useRef<HTMLDivElement>(null)
  const hasLines = lines.length > 0
  useLayoutEffect(() => {
    const element = log.current
    if (!element) return
    element.scrollTop = element.scrollHeight
  }, [lines])
  useEffect(() => {
    const element = log.current
    if (!element || typeof ResizeObserver !== "function") return
    // A handover request can shorten the visible log without adding any speech; reuse one observer across lines.
    const observer = new ResizeObserver(() => {
      if (!element.closest("[hidden]") && element.clientHeight > 0) element.scrollTop = element.scrollHeight
    })
    observer.observe(element)
    return () => observer.disconnect()
  }, [hasLines])
  if (!lines.length) return null
  return (
    <div ref={log} className="phone-transcript" role="log" aria-label={label} data-call-transcript>
      {lines.map(line => (
        <div key={line.seq} className="phone-transcript-line">
          <span className="phone-transcript-speaker">{speakerLabel[line.speaker]}</span>
          <span>{line.text}</span>
        </div>
      ))}
    </div>
  )
})
