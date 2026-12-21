// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
export type RoomDisplayVideoDecoder = Pick<VideoDecoder,
  "close" | "configure" | "decode" | "decodeQueueSize" | "state"
  | "addEventListener" | "removeEventListener"
>

type Timer = number | ReturnType<typeof globalThis.setTimeout>
type Timers = {
  readonly setTimeout: (callback: () => void, delayMs: number) => Timer
  readonly clearTimeout: (timer: Timer) => void
}

// delivery bursts are backpressure, not lost AVC
// references. Wait for capacity without dropping a dependent delta.
export function waitForDisplayDecoderSlot(
  decoder: RoomDisplayVideoDecoder,
  signal: AbortSignal,
  timers: Timers,
): Promise<boolean> {
  if (signal.aborted || decoder.state === "closed") return Promise.resolve(false)
  if (decoder.decodeQueueSize < 8) return Promise.resolve(true)
  return new Promise((resolve, reject) => {
    let settled = false
    let timer: Timer | null = null
    const finish = (ready: boolean, error?: Error): void => {
      if (settled) return
      settled = true
      const pendingTimer = timer
      timer = null
      if (pendingTimer !== null) timers.clearTimeout(pendingTimer)
      decoder.removeEventListener("dequeue", check)
      signal.removeEventListener("abort", cancel)
      error ? reject(error) : resolve(ready)
    }
    const cancel = (): void => finish(false)
    const check = (): void => {
      if (signal.aborted || decoder.state === "closed") finish(false)
      else if (decoder.decodeQueueSize < 8) finish(true)
    }
    decoder.addEventListener("dequeue", check)
    signal.addEventListener("abort", cancel, { once: true })
    check()
    if (!settled) timer = timers.setTimeout(() => finish(false, new Error("Room display decoder stalled")), 1_500)
  })
}
