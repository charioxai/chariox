// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Opening an agent at a conversation line (Landing 18): the Room opens on the agent at its latest turns, and when the matching
// line is among what the pane shows, it scrolls there and is marked for a moment. Paging the pane to any history position needs
// the kernel's "outline around sequence", which comes with the kernel agents query (Landing 19).
const waitMs = 5_000
/** The newest reveal asked of each Room window (its root); a reveal that is no longer the newest stops looking. */
const latest = new WeakMap<Document | Element, number>()
const activeCleanup = new WeakMap<Document | Element, () => void>()
const markTimers = new WeakMap<HTMLElement, number>()
const markMs = 2_400
/** Characters of the line kept on each side of the searched text: enough to tell the line from others that hold the same text. */
const contextChars = 20

function escapeAttr(value: string): string {
  return typeof CSS !== "undefined" && typeof CSS.escape === "function" ? CSS.escape(value) : value.replace(/["\\]/g, "\\$&")
}

/** The line a hit names, inside its own entry: the one whose history sequences (`data-seq`, room-transcript.tsx) hold the hit's sequence.
 *  The newest line in it that holds the text, else the entry itself. Another entry with the same text is never it (a repeat, or a live
 *  line not yet joined to its history row). */
function findLine(root: Document | Element, agentId: string, needle: string, sequence: number): HTMLElement | null {
  if (!Number.isSafeInteger(sequence) || sequence < 0) return null
  const own = root.querySelector<HTMLElement>(`[data-strip-pane="${escapeAttr(agentId)}"]`)?.querySelector<HTMLElement>(`[data-seq~="${sequence}"]`)
  if (!own) return null
  const showText = own.ownerDocument.defaultView?.NodeFilter?.SHOW_TEXT ?? 4
  const walker = own.ownerDocument.createTreeWalker(own, showText)
  const wanted = needle.toLowerCase()
  let newest: HTMLElement | null = null
  for (let node = walker.nextNode(); node; node = walker.nextNode()) {
    const block = node.parentElement?.closest<HTMLElement>("p, li, pre, td, blockquote, h1, h2, h3, h4, [class*='prompt']")
    if (block && block !== own && own.contains(block) && block.textContent?.toLowerCase().includes(wanted)) newest = block
  }
  return newest ?? own
}

/** The part of the line around the searched text: lines that only start alike (a prompt asked again with a new word) stay apart. */
function needleOf(line: string, query: string): string {
  const text = line.replace(/^…/, "").trim()
  const at = text.toLowerCase().indexOf(query.toLowerCase())
  return at < 0 ? text : text.slice(Math.max(0, at - contextChars), at + query.length + contextChars).trim()
}

/** `root` is the Room window the hit was sent to (another window may show the same agent). `sequence` is the hit's history sequence (`AgentSearchHit.sequence`), the row its line was stored as. A hit restored from storage has
 *  no `line` (conversation text is never stored): the searched text in that row's entry then marks it. */
export function revealLine(root: Document | Element, agentId: string, line: string | undefined, query: string, sequence: number): void {
  // The newest hit asked of a Room window is the one it goes to: an older one still waiting for its entry stops immediately.
  activeCleanup.get(root)?.()
  activeCleanup.delete(root)
  const request = (latest.get(root) ?? 0) + 1
  latest.set(root, request)
  const needle = line === undefined ? query.trim() : needleOf(line, query.trim())
  if (!needle || ("isConnected" in root && !root.isConnected)) return
  const doc = root.ownerDocument ?? (root as Document)
  const view = doc.defaultView
  if (!view) return

  let rafId: number | null = null
  let observer: MutationObserver | null = null
  let deadlineTimer: number | null = null
  const cleanup = () => {
    if (rafId !== null) { view.cancelAnimationFrame(rafId); rafId = null }
    if (observer) { observer.disconnect(); observer = null }
    if (deadlineTimer !== null) { view.clearTimeout(deadlineTimer); deadlineTimer = null }
    if (activeCleanup.get(root) === cleanup) activeCleanup.delete(root)
  }
  activeCleanup.set(root, cleanup)

  const check = (): boolean => {
    if (latest.get(root) !== request || ("isConnected" in root && !root.isConnected)) {
      cleanup()
      return true
    }
    const found = findLine(root, agentId, needle, sequence)
    if (!found) return false
    cleanup()
    const prior = markTimers.get(found)
    if (prior !== undefined) view.clearTimeout(prior)
    if (doc.visibilityState !== "hidden" && !found.closest("[hidden], [aria-hidden='true'], [data-phone-off-desk='true'], [data-phone-retained-hidden='true']")) {
      found.scrollIntoView?.({ block: "center" })
    }
    found.classList.add("agents-found")
    const timer = view.setTimeout(() => {
      if (markTimers.get(found) === timer) {
        markTimers.delete(found)
        found.classList.remove("agents-found")
      }
    }, markMs)
    markTimers.set(found, timer)
    return true
  }

  const scheduleCheck = () => {
    if (rafId !== null) return
    rafId = view.requestAnimationFrame(() => {
      rafId = null
      check()
    })
  }

  // Wait for DOM mutations instead of spinning at 60 FPS for 5 seconds when the target line has not mounted yet.
  rafId = view.requestAnimationFrame(() => {
    rafId = null
    if (check()) return
    const ObserverCtor = view.MutationObserver ?? (typeof MutationObserver !== "undefined" ? MutationObserver : null)
    if (!ObserverCtor) { cleanup(); return }
    const target = root === doc ? doc.body : root
    if (!target) { cleanup(); return }
    observer = new ObserverCtor(scheduleCheck)
    observer.observe(target, { childList: true, subtree: true })
    deadlineTimer = view.setTimeout(cleanup, waitMs)
  })
}
