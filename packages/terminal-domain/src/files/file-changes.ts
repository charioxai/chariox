// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { kernelResourcesSentinel, type KernelLink } from "../platform/kernel-link.js"
import { retryDelayAfter, withRetryJitter } from "@chariox/kernel-transport/retry-delays"
import { parseStat, statRequest } from "./requests.js"

/** A link that is still connecting, ready or winning its own connection back; any other state is final for that link. */
const recoverable = (link: KernelLink): boolean => {
  const state = link.status().state
  return state === "connecting" || state === "ready" || state === "reconnecting"
}

/** The longest pause between attempts, so a window follows its machine again within seconds of the relay accepting sockets. */
const longestPauseMs = 5_000

/** How many paths the kernel takes in one watch set. */
const watchLimit = 64

/** How long a set of paths beyond the limit keeps its place, before the next paths of the queue take it. */
const rotationMs = 5_000

/** The folder that holds `path`, or null at the root. */
const parentOf = (path: string): string | null => {
  const cut = path.lastIndexOf("/")
  return cut < 0 || path === "/" ? null : cut === 0 ? "/" : path.slice(0, cut)
}

/** One bounded watch set on a dedicated link of one machine. Every native invalidation (including
 * a fresh subscription after reconnect) resyncs the existing data resources. A link that failed for good
 * is replaced by a new one, which gets the whole watch set again. While a registration keeps failing, the next
 * attempt waits for its pause (growing, jittered): folders the person opens meanwhile join the set that attempt sends.
 * The kernel refuses a whole set that names a path that is gone: that path is watched through the folder that held it
 * (its return is seen there) and the other paths keep their watch; the first event of that folder sends the set again, which watches the
 * path itself once it is back. The folder that held it is watched when the registration is answered, so what that folder cannot report is what happened
 * before: the registration then looks for each of those paths itself. The one thing no watch reports is a link whose target is gone: the kernel watches only the
 * registered paths, so the target's return (anywhere on the machine) touches neither the link nor its folder. A link that stays dangling after a registration
 * is looked at itself, one stat at a time after a growing pause, until it resolves again (then the set is sent again) or nobody watches it. Paths beyond the kernel's limit take turns for the places, so each is read again within a bounded time. */
export class FileChanges {
  private readonly paths = new Map<string, Set<() => void>>()
  /** Paths beyond the kernel's limit that the last registration did not watch: they read again when they get a place. */
  private readonly waiting = new Set<string>()
  /** Paths the kernel refused as gone and that stand in for through their folder: an event of that folder tries them again. */
  private readonly substituted = new Set<string>()
  private rotation: ReturnType<typeof setTimeout> | undefined
  /** The pause before the substituted links that are still dangling are looked at again. */
  private revalidation: ReturnType<typeof setTimeout> | undefined
  private revalidations = 0
  private sending: Promise<void> = Promise.resolve()
  private revision = 0
  private failures = 0
  private nativeWatchErrorLogged = false
  private closed = false
  private retry: ReturnType<typeof setTimeout> | undefined
  private link: KernelLink
  private stopEvents: () => void
  constructor(private readonly open: () => KernelLink) {
    this.link = open()
    this.stopEvents = this.listen(this.link)
  }

  private scheduleRetry(): void {
    if (this.closed || this.retry !== undefined) return
    this.retry = setTimeout(() => { this.retry = undefined; this.replaceLostLink(); this.send() }, withRetryJitter(Math.min(retryDelayAfter(++this.failures), longestPauseMs)))
  }

  private listen(link: KernelLink): () => void {
    return link.onEvent(event => {
      // A new binding of the feed's subscription starts with no watch set: it is sent again.
      if (event.event === "transport_resumed" && (event as { readonly session_id?: unknown }).session_id === kernelResourcesSentinel) { this.send(); return }
      // The machine ended the feed subscription after reconnect; reopen it with the watch set after a pause.
      if (event.event === "transport_subscription_dropped" && (event as { readonly session_id?: unknown }).session_id === kernelResourcesSentinel) {
        if (this.paths.size > 0) this.scheduleRetry()
        return
      }
      const change = event as unknown as {
        event: string
        resource?: string
        revision?: string
        body?: { snapshot?: { data?: { resync?: boolean; paths?: unknown; error?: string | null } } }
      }
      if (change.event !== "kernel_resource_changed" || change.resource !== "file_changes") return
      const data = change.body?.snapshot?.data
      if (data?.error) {
        if (!this.nativeWatchErrorLogged) {
          this.nativeWatchErrorLogged = true
          console.warn("Files native watch ended", data.error)
        }
        this.scheduleRetry()
      } else {
        this.nativeWatchErrorLogged = false
        this.failures = 0
      }
      // The initial event of a registration (sequence 0) always resyncs every watched path.
      const isInitial = Boolean(change.revision?.endsWith(":0"))
      const rawPaths = data?.resync === false && !data.error && !isInitial && Array.isArray(data.paths)
        ? data.paths.filter((item): item is string => typeof item === "string" && item.length > 0)
        : null
      const scopedPaths = rawPaths && rawPaths.length > 0 ? new Set(rawPaths) : null
      if (scopedPaths) {
        for (const path of scopedPaths) {
          const callbacks = this.paths.get(path)
          if (callbacks) for (const changed of [...callbacks]) changed()
        }
      } else {
        for (const callbacks of this.paths.values()) for (const changed of [...callbacks]) changed()
      }
      if (!this.substituted.size) return
      // The initial event of a registration (sequence 0) reports no change: the registration itself looked for what came back before its watch.
      if (isInitial) return
      if (scopedPaths) {
        let touchesSubstituted = false
        for (const sub of this.substituted) {
          let at: string | null = sub
          while (at !== null && this.substituted.has(at)) at = parentOf(at)
          if (at !== null && scopedPaths.has(at)) {
            touchesSubstituted = true
            const callbacks = this.paths.get(sub)
            if (callbacks) for (const changed of [...callbacks]) changed()
          }
        }
        if (!touchesSubstituted) return
      }
      this.changed()
    })
  }

  /** Called when the pause after a failed registration is over: a link that cannot recover is replaced, so the attempt has a connection to use. */
  private replaceLostLink(): void {
    if (recoverable(this.link)) return
    this.stopEvents()
    void this.link.close()
    this.link = this.open()
    this.stopEvents = this.listen(this.link)
  }

  watch(path: string, changed: () => void): () => void {
    if (this.closed) throw Error("The Files watch was closed.")
    let callbacks = this.paths.get(path)
    const isNewPath = !callbacks
    if (!callbacks) {
      callbacks = new Set()
      this.paths.set(path, callbacks)
      if (this.paths.size > watchLimit) {
        console.warn(`Files watches more than ${watchLimit} paths on one machine: ${path} takes turns with the others for a place.`)
        this.waiting.add(path)
      }
    }
    callbacks.add(changed)
    if (isNewPath) this.changed()
    return () => {
      callbacks.delete(changed)
      if (!callbacks.size && this.paths.get(path) === callbacks) { this.paths.delete(path); this.waiting.delete(path); this.substituted.delete(path); this.changed() }
    }
  }

  /** The kernel dropped the watch set: it goes out again at once, and its first event has every window read what changed meanwhile. */
  renew(): void {
    if (!this.closed && this.paths.size) this.send()
  }

  /** The watch set changed: it goes out now, unless an attempt is waiting out its pause, which sends the set as it is by then. */
  private changed(): void {
    if (this.retry === undefined) this.send()
  }

  private send(): void {
    clearTimeout(this.retry)
    this.retry = undefined
    this.stopRevalidating()
    const revision = ++this.revision
    this.sending = this.sending.catch(() => {}).then(async () => {
      if (this.closed || revision !== this.revision) return
      const all = [...this.paths.keys()]
      const watched = all.slice(0, watchLimit)
      await this.register(watched, revision)
      if (!this.nativeWatchErrorLogged) this.failures = 0
      // A path that waited for a place missed what changed meanwhile: it reads again once it is watched.
      for (const path of watched) if (this.waiting.delete(path)) for (const changed of [...this.paths.get(path) ?? []]) changed()
      for (const path of all.slice(watchLimit)) this.waiting.add(path)
      this.rotate(all.length - watchLimit)
    }).catch(error => {
      // The data layer retains its last view. Transport recovery rebinds the
      // watch set; reads never fall back to a polling timer.
      console.warn("Files watch registration failed", error)
      if (this.closed || revision !== this.revision) return
      this.retry = setTimeout(() => { this.retry = undefined; this.replaceLostLink(); this.send() }, withRetryJitter(Math.min(retryDelayAfter(++this.failures), longestPauseMs)))
    })
  }

  /** Paths beyond the limit get their turn: the first of the queue go behind the others, which gives their places to the paths that waited. */
  private rotate(overflow: number): void {
    clearTimeout(this.rotation)
    this.rotation = undefined
    if (overflow <= 0 || this.closed) return
    this.rotation = setTimeout(() => {
      this.rotation = undefined
      for (const path of [...this.paths.keys()].slice(0, overflow)) { const callbacks = this.paths.get(path)!; this.paths.delete(path); this.paths.set(path, callbacks) }
      this.changed()
    }, rotationMs)
  }

  /** Registers `watched`; a path the kernel names as gone is replaced by the folder that held it, so the other paths keep their watch.
   * Once the folders that hold gone paths are watched, a path that exists by then came back where nothing could report it (they were not watched yet):
   * it is registered itself. A path the kernel refuses although it exists fails the registration, which is tried again after its pause. */
  private async register(watched: readonly string[], revision: number): Promise<void> {
    const placed = (): string[] => {
      const paths = new Set<string>()
      for (const path of watched) {
        let at: string | null = path
        while (at !== null && this.substituted.has(at)) at = parentOf(at)
        if (at !== null) paths.add(at)
      }
      return [...paths]
    }
    const back = new Set<string>()
    this.substituted.clear()
    let paths = placed()
    for (;;) {
      const refused = await this.link.watchResources(paths.length ? [{ resource: "file_changes", params: { paths }, known_revision: null }] : [])
      if (!refused.length) {
        if (!this.substituted.size) return
        const { returned, dangling } = await this.probe()
        if (!returned.length) { if (dangling.length && revision === this.revision) this.revalidate(); return }
        for (const path of returned) { this.substituted.delete(path); back.add(path) }
        paths = placed()
        continue
      }
      const gone = paths.filter(path => refused.some(item => item.message.includes(`cannot watch ${path}:`)))
      if (!gone.length || gone.some(path => back.has(path)) || this.closed || revision !== this.revision) throw Error(refused.map(item => item.message).join("; "))
      for (const path of gone) this.substituted.add(path)
      paths = placed()
    }
  }

  /** The substituted paths that exist now, and those that are links whose target is gone. The kernel's stat follows a link and falls back to the link itself when its target is gone: a link that is still a link is dangling, and the kernel would refuse it. */
  private async probe(): Promise<{ returned: string[]; dangling: string[] }> {
    if (!this.substituted.size) return { returned: [], dangling: [] }
    const paths = [...this.substituted]
    const found = await Promise.all(paths.map(async path => parseStat(await this.link.send(statRequest(path)))))
    return {
      returned: paths.filter((_, index) => found[index] !== null && found[index]!.kind !== "symlink"),
      dangling: paths.filter((_, index) => found[index]?.kind === "symlink"),
    }
  }

  /** Looks at the dangling links again after a pause, without touching the watch set: only a link that resolves again sends the set, which watches it itself. */
  private revalidate(): void {
    clearTimeout(this.revalidation)
    this.revalidation = setTimeout(() => {
      this.revalidation = undefined
      this.probe().then(({ returned, dangling }) => {
        if (this.closed) return
        if (returned.length) this.changed()
        else if (dangling.length) this.revalidate()
      }, () => { if (!this.closed && this.substituted.size) this.revalidate() })
    }, withRetryJitter(Math.min(retryDelayAfter(++this.revalidations), longestPauseMs)))
  }

  private stopRevalidating(): void {
    clearTimeout(this.revalidation)
    this.revalidation = undefined
    this.revalidations = 0
  }

  close(): void {
    this.closed = true
    clearTimeout(this.retry)
    clearTimeout(this.rotation)
    this.stopRevalidating()
    this.stopEvents()
    this.paths.clear()
    void this.link.close()
  }
}
