// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
/** Row 1905: the kernel answers at most 32 requests at a time on one connection and refuses the rest (target_backpressure).
 * A Browser read (the next change of a page copy, the next frame, the next state) stays open until there is something to say,
 * up to 20 s when the page hangs. A few hanging Tabs filled all places that way, and a click, an address or a new Tab was
 * refused. Reads therefore share part of the places; everything a person does finds the others free. */
const READ_PLACES = 24
/** Page copies that already wait for an answer share this many; the rest is for a copy that has no question open yet. */
const COPY_PLACES = 16

type Command = { op?: unknown; subscription_id?: unknown; command?: Command }
type Read = { readonly copy: string | null; readonly commandId: string }

/** The read a request is, or null for a request that is no read. */
function streamRead(request: unknown, commandId: string): Read | null {
  const outer = (request as { KernelBrowser?: { command?: Command } } | null)?.KernelBrowser?.command
  const command = outer?.op === "room" ? outer.command : outer
  if (command?.op === "mirror_next") return { copy: String(command.subscription_id), commandId }
  return command?.op === "display_next" || command?.op === "state_wait" ? { copy: null, commandId } : null
}

export class BrowserKernelStreamReads {
  private readonly open = new Set<Read>()
  private readonly waiting: Array<{ read: Read; start(): void }> = []

  /** `lost`: this read went out on a connection that is gone, so it holds no place on the present one. */
  constructor(private readonly lost: (commandId: string) => boolean) {}

  /** Runs a read once there is a place for it; anything else runs at once. */
  run<T>(request: unknown, commandId: string, signal: AbortSignal | undefined, send: () => Promise<T>): Promise<T> {
    const read = streamRead(request, commandId)
    if (!read) return send()
    const sent = (): Promise<T> => { this.open.add(read); return send().finally(() => { this.open.delete(read); this.next() }) }
    if (this.admits(read)) return sent()
    return new Promise<T>((resolve, reject) => {
      const entry = { read, start: () => { signal?.removeEventListener("abort", cancel); sent().then(resolve, reject) } }
      // A cancelled read leaves the queue; the sender itself refuses it before anything is written.
      const cancel = () => { this.waiting.splice(this.waiting.indexOf(entry), 1); send().then(resolve, reject) }
      this.waiting.push(entry)
      signal?.addEventListener("abort", cancel, { once: true })
    })
  }

  private admits(read: Read): boolean {
    let open = 0, copies = 0, own = false
    for (const other of this.open) {
      if (this.lost(other.commandId)) continue
      open++
      if (other.copy !== null) copies++
      if (other.copy !== null && other.copy === read.copy) own = true
    }
    return open < READ_PLACES && (read.copy === null || !own || copies < COPY_PLACES)
  }

  private next(): void {
    for (let at = 0; at < this.waiting.length;) {
      const entry = this.waiting[at]!
      if (this.admits(entry.read)) { this.waiting.splice(at, 1); entry.start() } else at++
    }
  }
}
