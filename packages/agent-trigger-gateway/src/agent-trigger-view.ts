import { renderTranscriptHtml, renderTerminalEntriesByTurn, renderFreeformTranscriptEntry, type TerminalOutputEntry, type TerminalTurnState } from "@chariox/transcript-view"
import type { Conversation } from "./agent-trigger-conversation.js"
import { unconfirmedHtml } from "./agent-trigger-unconfirmed.js"
import { orderedEntries, reconcileSnapshot } from "./agent-trigger-live.js"
import { setMarkdownWorkspaceImageLoader } from "@chariox/transcript-view/markdown/markdown-images"
import { AgentTriggerImages } from "./agent-trigger-images.js"
import { pageHint, takesMessages } from "./agent-trigger-state.js"

/** Where a page reads and sends; an error's message is what the visitor reads. */
export type TriggerPageSource = {
  earlier(before: number): Promise<Conversation>
  picture(promptId: string, image: number): Promise<Blob | null>
  /** Tells what became of it. */
  send(prompt: string): Promise<string>
  resend(promptId: string): Promise<void>
  /** The words for a closed message box are for somebody who does not own the agent. */
  stranger?: boolean
}
export type TriggerPageView = { show(value: Conversation): void; unreachable(why: string): void }

export function showTriggerPage(source: TriggerPageSource): TriggerPageView {
  const output = document.querySelector<HTMLElement>("#conversation")!
  const status = document.querySelector<HTMLElement>("#status")!
  const offlineHint = document.querySelector<HTMLElement>("#offline-hint")!
  const notice = document.querySelector<HTMLElement>("#notice")!
  const unconfirmed = document.querySelector<HTMLElement>("#unconfirmed")!
  const form = document.querySelector<HTMLFormElement>("form")!
  const input = document.querySelector<HTMLTextAreaElement>("#prompt")!
  const send = document.querySelector<HTMLButtonElement>("#send")!
  const more = document.querySelector<HTMLButtonElement>("#history-more")!
  const live = { entries: new Map<string, TerminalOutputEntry>(), turns: new Map<string, TerminalTurnState>() }
  const { turns } = live
  const pictures = new Map<string, Conversation["pictures"][number]>()
  const expanded = new Set<string>()
  let nextBefore: number | null = null, earlierShown = false
  const escapeHtml = (value: string) => value.replace(/[&<>"']/g, char => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" })[char]!)
  function render() {
    const atBottom = output.scrollHeight - output.scrollTop - output.clientHeight < 60
    const scrollTop = output.scrollTop
    output.innerHTML = renderTerminalEntriesByTurn(orderedEntries(live), {
      turns, expandedEntryKeys: expanded, turnActions: false, escapeHtml, renderEntry: entry => renderFreeformTranscriptEntry(entry, { expandedEntryKeys: expanded }),
      renderTranscriptHtml,
    })
    output.scrollTop = atBottom ? output.scrollHeight : scrollTop
  }
  function apply(value: Conversation, older = false) {
    reconcileSnapshot(live, value)
    workspaceImages.refresh(turns.values())
    for (const picture of value.pictures) pictures.set(picture.reference, picture)
    earlierShown ||= older
    if (older || !earlierShown) nextBefore = value.nextBefore
    more.hidden = nextBefore === null
    if (!older) {
      document.querySelector("h1")!.textContent = value.alias
      document.title = `${value.alias} — Chariox`
      unconfirmed.innerHTML = unconfirmedHtml(value.unconfirmed)
      status.textContent = !value.enabled ? "trigger disabled" : !value.online ? "agent offline" : value.activity
    }
    offlineHint.textContent = pageHint(value, source.stranger)
    offlineHint.hidden = !offlineHint.textContent
    input.disabled = send.disabled = !takesMessages(value)
    render()
  }
  const workspaceImages = new AgentTriggerImages(async reference => {
    const picture = pictures.get(reference)
    if (!picture) return { kind: "unavailable", message: "image unavailable" }
    const blob = await source.picture(picture.prompt_id, picture.image)
    if (!blob) return { kind: "unavailable", message: "image unavailable" }
    return { kind: "loaded", src: URL.createObjectURL(blob), sizeBytes: blob.size }
  })
  setMarkdownWorkspaceImageLoader(workspaceImages.load)
  window.addEventListener("pagehide", event => { if (!event.persisted) workspaceImages.clear() })
  output.addEventListener("click", event => {
    const target = (event.target as Element).closest<HTMLElement>("[data-freeform-turn-toggle], [data-freeform-blob-toggle]")
    if (!target) return
    if (target.hasAttribute("data-freeform-turn-toggle")) {
      const turnId = target.closest<HTMLElement>("[data-turn-key]")?.dataset.turnKey
      if (turnId && turns.has(turnId)) { const turn = turns.get(turnId)!; turn.expanded = !turn.expanded }
    } else {
      const key = target.closest<HTMLElement>("[data-entry-key]")?.dataset.entryKey
      if (key) { if (expanded.has(key)) expanded.delete(key); else expanded.add(key) }
    }
    render()
  })
  unconfirmed.addEventListener("click", async event => {
    const button = (event.target as Element).closest<HTMLButtonElement>("[data-resend]")
    if (!button) return
    button.disabled = true
    try {
      await source.resend(button.dataset.resend!)
      notice.textContent = "Message sent again."
    } catch (error) { notice.textContent = error instanceof Error ? error.message : String(error); button.disabled = false }
  })
  more.addEventListener("click", async () => {
    if (nextBefore === null) return
    more.disabled = true
    try { apply(await source.earlier(nextBefore), true) }
    catch (error) { notice.textContent = error instanceof Error ? error.message : String(error) }
    finally { more.disabled = false }
  })
  form.addEventListener("submit", async event => {
    event.preventDefault()
    if (!input.value.trim()) return
    send.disabled = true
    try {
      const outcome = await source.send(input.value)
      input.value = ""; notice.textContent = `Message ${outcome}.`
    } catch (error) { notice.textContent = error instanceof Error ? error.message : String(error) }
    finally { send.disabled = input.disabled }
  })
  let shown = false
  return {
    show(value) {
      apply(value)
      if (!shown) output.scrollTop = output.scrollHeight
      shown = true
    },
    unreachable(why) { status.textContent = why; input.disabled = send.disabled = true },
  }
}
