// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Shared call voice-fallback banner (Row 1364): surfaces CallAudit.voice_fallback on live
// agent calls (full-screen phone call, desktop/remote call banner, PhoneInCall) and recent
// call detail with a direct "Fix in Settings → Voice" action.
import { ActionButton } from "../../../design-system/ActionButton.js"
export const callVoiceFallbackStyles = `
.terminal-os .call-voice-fallback {
  box-sizing: border-box;
  width: 100%;
  max-width: calc(var(--px) * 420);
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  justify-content: space-between;
  gap: var(--density-gap);
  padding: calc(var(--density-gap) * 1.15) calc(var(--density-pad-inline) * 1.1);
  border: var(--rule);
  border-color: color-mix(in srgb, var(--accent) 36%, var(--line));
  border-radius: var(--density-radius);
  background: color-mix(in srgb, var(--accent) 8%, var(--panel));
  color: var(--ink);
  text-align: start;
}
.terminal-os .call-voice-fallback-copy {
  flex: 1 1 calc(var(--px) * 180);
  min-width: 0;
  display: grid;
  gap: calc(var(--density-pad-block) * 0.5);
}
.terminal-os .call-voice-fallback-title {
  display: block;
  color: var(--ink);
  font-weight: 600;
  line-height: 1.3;
}
.terminal-os .call-voice-fallback-reason {
  display: block;
  color: var(--muted);
  line-height: 1.35;
  overflow-wrap: anywhere;
}
.terminal-os .call-voice-fallback-action {
  flex: 0 0 auto;
  min-height: var(--density-row-compact);
  white-space: nowrap;
}
.terminal-os [data-agent-call-fullscreen] .call-voice-fallback-action,
.terminal-os .phone-incall .call-voice-fallback-action {
  min-height: var(--touch-target, calc(var(--px) * 44));
}
`

export function CallVoiceFallbackBanner({
  voiceFallback,
  onOpenVoiceSettings,
}: {
  readonly voiceFallback?: string | null | undefined
  readonly onOpenVoiceSettings?: (() => void) | undefined
}) {
  const reason = voiceFallback?.trim()
  if (!reason) return null
  return (
    <div className="call-voice-fallback" role="status" data-call-voice-fallback>
      <div className="call-voice-fallback-copy">
        <strong className="call-voice-fallback-title">Using the phone voice</strong>
        <small className="call-voice-fallback-reason" data-call-voice-fallback-reason>{reason}</small>
      </div>
      {onOpenVoiceSettings ? (
        <ActionButton
          kind="secondary" className="call-voice-fallback-action"
          data-action="fix-call-voice-settings"
          onClick={onOpenVoiceSettings}
        >
          Fix in Settings → Voice
        </ActionButton>
      ) : null}
    </div>
  )
}
