import { renderTranscriptHtml, renderTerminalEntriesByTurn, renderFreeformTranscriptEntry, type TerminalOutputEntry, type TerminalTurnState } from "@chariox/transcript-view"
import type { Conversation } from "./agent-trigger-conversation.js"
import { unconfirmedHtml } from "./agent-trigger-unconfirmed.js"
import { orderedEntries, reconcileSnapshot } from "./agent-trigger-live.js"
import { setMarkdownWorkspaceImageLoader } from "@chariox/transcript-view/markdown/markdown-images"
import { mathRenderedEvent } from "@chariox/transcript-view/markdown/math-render"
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
export type TriggerPageView = { show(value: Conversation): void; status(words: string): void; unreachable(why: string): void }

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
  let nextBefore: number | null = null, earlierShown = false, drawn = "", activity = ""
  /** What the last button did, shown until its answer is there; or why it did nothing. */
  let answerDue = false, sending = false, unreachableShown = false
  const tell = (words: string, taken = false) => { notice.textContent = words; answerDue = taken; unreachableShown = false }
  const tellWhy = (error: unknown) => tell(error instanceof Error ? error.message : String(error))
  const escapeHtml = (value: string) => value.replace(/[&<>"']/g, char => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" })[char]!)
  const conversation = () => renderTerminalEntriesByTurn(orderedEntries(live), {
    turns, expandedEntryKeys: expanded, turnActions: false, compactMeta: true, escapeHtml, renderEntry: entry => renderFreeformTranscriptEntry(entry, { expandedEntryKeys: expanded }),
    renderTranscriptHtml,
  })
  const setStatus = (words: string) => { status.textContent = words; status.hidden = !words }
  const resizePrompt = () => {
    if (!input.style) return
    input.style.height = "auto"
    if (input.scrollHeight > 0) input.style.height = `${Math.min(input.scrollHeight, 180)}px`
  }
  function render() {
    const atBottom = output.scrollHeight - output.scrollTop - output.clientHeight < 60
    const scrollTop = output.scrollTop
    const html = conversation()
    // The page reads again every second: what looks the same stays, with the words somebody has selected in it.
    if (html === drawn) return
    output.innerHTML = drawn = html
    output.scrollTop = atBottom ? output.scrollHeight : scrollTop
  }
  function apply(value: Conversation, older = false) {
    reconcileSnapshot(live, value)
    if (workspaceImages.refresh(turns.values())) drawn = ""
    for (const picture of value.pictures) pictures.set(picture.reference, picture)
    earlierShown ||= older
    if (older || !earlierShown) nextBefore = value.nextBefore
    more.hidden = nextBefore === null
    if (!older) {
      document.querySelector("h1")!.textContent = value.alias
      document.title = `${value.alias} — Chariox`
      unconfirmed.innerHTML = unconfirmedHtml(value.unconfirmed)
      if (answerDue && activity !== "idle" && value.activity === "idle") tell("")
      if (unreachableShown && value.enabled && value.online) tell("")
      activity = value.activity
      setStatus(!value.enabled || !value.online ? "Not reachable" : value.activity === "idle" ? "" : "Writing...")
    }
    offlineHint.textContent = pageHint(value, source.stranger)
    offlineHint.hidden = !offlineHint.textContent
    input.disabled = !takesMessages(value)
    send.disabled = sending || input.disabled
    render()
  }
  const workspaceImages = new AgentTriggerImages(async reference => {
    const picture = pictures.get(reference)
    if (!picture) return { kind: "unavailable", message: "image unavailable" }
    let blob: Blob | null
    try {
      blob = await source.picture(picture.prompt_id, picture.image)
    } catch {
      // Transient read failure: clear drawn so the next read tries again.
      drawn = ""
      return { kind: "unavailable", message: "image unavailable" }
    }
    // Null means the picture can never be shown (missing, >8 MB, or not an image): keep drawn so polls do not clear selection.
    if (!blob) return { kind: "unavailable", message: "image unavailable" }
    return { kind: "loaded", src: URL.createObjectURL(blob), sizeBytes: blob.size }
  })
  setMarkdownWorkspaceImageLoader(workspaceImages.load)
  window.addEventListener("pagehide", event => { if (!event.persisted) workspaceImages.clear() })
  // A formula put itself in the place of its source; that is no reason to draw everything again.
  output.addEventListener(mathRenderedEvent, () => { drawn = conversation() })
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
      tell("Message sent again.", true)
    } catch (error) { tellWhy(error); button.disabled = false }
  })
  more.addEventListener("click", async () => {
    if (nextBefore === null) return
    more.disabled = true
    try { apply(await source.earlier(nextBefore), true) }
    catch (error) { tellWhy(error) }
    finally { more.disabled = false }
  })
  input.addEventListener("input", resizePrompt)
  input.addEventListener("keydown", event => {
    const keyEvent = event as KeyboardEvent
    if (keyEvent.key === "Enter" && !keyEvent.shiftKey && !keyEvent.isComposing) {
      event.preventDefault()
      form.requestSubmit?.()
    }
  })
  form.addEventListener("submit", async event => {
    event.preventDefault()
    if (sending || !input.value.trim()) return
    sending = true
    send.disabled = true
    try {
      const outcome = await source.send(input.value)
      input.value = ""; resizePrompt(); tell(`Message ${outcome}.`, true)
    } catch (error) { tellWhy(error) }
    finally { sending = false; send.disabled = input.disabled }
  })
  let shown = false
  return {
    show(value) {
      apply(value)
      if (!shown) output.scrollTop = output.scrollHeight
      shown = true
    },
    status: setStatus,
    unreachable(why) {
      setStatus("Not reachable")
      if (why && why !== "Not reachable" && why !== "agent offline") { tell(why); unreachableShown = true }
      input.disabled = send.disabled = true
    },
  }
}
