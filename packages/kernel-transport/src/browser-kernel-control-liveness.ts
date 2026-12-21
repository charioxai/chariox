// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
export type ControlLivenessTimer = {
  setTimeout(callback: () => void, delayMs: number): number
  clearTimeout(timerId: number): void
}

export type BrowserKernelControlLivenessDeps = {
  /** Creation time of the oldest control request still waiting for its answer, or null. */
  readonly oldestPendingAtMs: () => number | null
  /** A small request answered over the same control socket. */
  readonly probe: () => Promise<unknown>
  /** The socket is lost: close it and recover its pending requests. */
  readonly lost: (reason: string) => void
  readonly now?: () => number
  readonly timer?: ControlLivenessTimer
  readonly silenceMs?: number
}

const defaultSilenceMs = 6_000
// A probe stuck behind a large response on a busy phone link is not a dead
// socket: it is lost only when the whole link stays quiet this long, or when
// the probe itself times out.
const probeLinkSilenceMs = 8_000
export const controlLivenessProbeTimeoutMs = 30_000

/**
 * a phone that changes network keeps its old socket open but dead.
 * Nothing closes it, so control requests on it would wait their full timeout
 * (a session start sat on "Creating session" with the kernel long done). While
 * a control request has heard nothing for a while, one small probe asks the
 * kernel over the same socket; when the probe goes unanswered while nothing
 * arrives on any socket either, the socket is lost and the client recovers its
 * requests on a new one.
 */
const defaultControlLivenessTimer: ControlLivenessTimer = {
  setTimeout: (callback, delayMs) => globalThis.setTimeout(callback, delayMs) as unknown as number,
  clearTimeout: (timerId) => globalThis.clearTimeout(timerId),
}

export class BrowserKernelControlLiveness {
  private timerId: number | null = null
  private lastInboundAtMs = 0
  private lastLinkInboundAtMs = 0
  private probe: { readonly sentAtMs: number; readonly deadlineMs: number } | null = null

  constructor(private readonly deps: BrowserKernelControlLivenessDeps) {}

  /** A control request was written: watch it. */
  noteRequest(): void {
    this.arm()
  }

  /** Anything received on the control socket proves it is alive. */
  noteInbound(): void {
    const now = this.now()
    this.lastInboundAtMs = now
    this.lastLinkInboundAtMs = now
  }

  /** Anything received on any socket of the client proves the link still carries data. */
  noteLinkInbound(): void {
    this.lastLinkInboundAtMs = this.now()
  }

  /** Proactively probes an open control socket (e.g. on visibility resume), even while idle. */
  probeNow(deadlineMs = 2_500): void {
    if (this.probe) return
    this.sendProbe(deadlineMs)
    this.arm(deadlineMs)
  }

  stop(): void {
    if (this.timerId !== null) this.timer.clearTimeout(this.timerId)
    this.timerId = null
    this.probe = null
  }

  private arm(delayMs = this.silenceMs / 2): void {
    if (this.timerId !== null) return
    this.timerId = this.timer.setTimeout(() => {
      this.timerId = null
      this.check()
    }, delayMs)
  }

  private check(): void {
    const probe = this.probe
    if (probe) {
      if (this.now() - Math.max(probe.sentAtMs, this.lastLinkInboundAtMs) >= probe.deadlineMs) this.lose(probe)
      else this.arm(Math.min(this.silenceMs / 2, probe.deadlineMs))
      return
    }
    const oldest = this.deps.oldestPendingAtMs()
    if (oldest === null) return
    this.arm()
    const now = this.now()
    const quietSince = Math.max(oldest, this.lastInboundAtMs)
    if (now - quietSince < this.silenceMs) return
    this.sendProbe(probeLinkSilenceMs, now)
  }

  private sendProbe(deadlineMs: number, sentAtMs = this.now()): void {
    const sent = { sentAtMs, deadlineMs }
    this.probe = sent
    this.deps.probe().then(
      () => { if (this.probe === sent) this.probe = null; this.noteInbound() },
      (error: unknown) => {
        if (this.probe !== sent || !isProbeTimeout(error)) return
        // The probe waited behind bulk replies: bytes that arrived on this socket after it was sent prove the
        // socket lives. Retire the probe; the next quiet spell sends a fresh one.
        if (this.lastInboundAtMs > sent.sentAtMs && this.now() - this.lastInboundAtMs < sent.deadlineMs) { this.probe = null; return }
        this.lose(sent)
      },
    )
  }

  private lose(probe: { readonly sentAtMs: number }): void {
    if (this.probe !== probe) return
    this.probe = null
    this.deps.lost("kernel did not answer on the control socket")
  }

  private get silenceMs(): number { return this.deps.silenceMs ?? defaultSilenceMs }
  private get timer(): ControlLivenessTimer {
    return this.deps.timer ?? defaultControlLivenessTimer
  }
  private now(): number { return this.deps.now?.() ?? Date.now() }
}

function isProbeTimeout(error: unknown): boolean {
  return error instanceof Error && error.message === "kernel request timed out"
}
