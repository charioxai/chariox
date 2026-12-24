// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
/** Row 1905: the kernel answers at most 32 requests at a time on one connection and refuses the rest (target_backpressure).
 * A Browser read (the next change of a page copy, the next frame, the next state) stays open until there is something to say,
 * up to 20 s when the page hangs. A few hanging Tabs filled all places that way, and a click, an address or a new Tab was
 * refused. Reads therefore share part of the places; everything a person does finds the others free. */
const READ_PLACES = 24
/** Page copies that already wait for an answer share this many; the rest is for a copy that has no question open yet. */
const COPY_PLACES = 16
/** A copy's flush, resend and reset end the questions it has open, so they never wait for the places those hold. A copy has at
 * most one of each open; past this many reads they wait too, and a person's actions keep the last places. */
const URGENT_PLACES = 28

type Command = { op?: unknown; subscription_id?: unknown; after_sequence?: unknown; flush?: unknown; resend?: unknown; command?: Command }
type Read = { readonly copy: string | null; readonly commandId: string; readonly flush: boolean; readonly urgent: boolean; /** Asked before its copy's flush, and not sent yet. */ outdated: boolean }

/** The read a request is, or null for a request that is no read. */
function streamRead(request: unknown, commandId: string): Read | null {
  const outer = (request as { KernelBrowser?: { command?: Command } } | null)?.KernelBrowser?.command
  const command = outer?.op === "room" ? outer.command : outer
  if (command?.op === "mirror_next") {
    const flush = command.flush === true
    return { copy: String(command.subscription_id), commandId, flush, urgent: flush || command.resend === true || command.after_sequence === 0, outdated: false }
  }
  return command?.op === "display_next" || command?.op === "state_wait" ? { copy: null, commandId, flush: false, urgent: false, outdated: false } : null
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
    // A flush ends only what the kernel already has. What its copy still has waiting here goes one at a time from then on: a
    // hidden page that hangs would fill the places again. A new question means the page is seen and asks at full pace.
    if (read.copy !== null && (read.flush || !read.urgent)) {
      const behind = this.waiting.filter(({ read: other }) => other.copy === read.copy && !other.urgent && other.outdated !== read.flush)
      for (const { read: other } of behind) other.outdated = read.flush
      if (!read.flush && behind.length) this.next() // they were asked first
    }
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
    if (read.urgent) return open < URGENT_PLACES
    return open < READ_PLACES && (read.copy === null || !own || !read.outdated && copies < COPY_PLACES)
  }

  private next(): void {
    for (let at = 0; at < this.waiting.length;) {
      const entry = this.waiting[at]!
      if (this.admits(entry.read)) { this.waiting.splice(at, 1); entry.start() } else at++
    }
  }
}
