import { renderTranscriptHtml, renderTerminalEntriesByTurn, renderFreeformTranscriptEntry, type TerminalOutputEntry, type TerminalTurnState } from "@chariox/transcript-view"
import type { Conversation } from "./agent-trigger-client.js"
import { unconfirmedHtml } from "./agent-trigger-unconfirmed.js"
import { orderedEntries, reconcileSnapshot } from "./agent-trigger-live.js"
import { setMarkdownWorkspaceImageLoader } from "@chariox/transcript-view/markdown/markdown-images"
import { AgentTriggerImages } from "./agent-trigger-images.js"
import { pageHint, takesMessages } from "./agent-trigger-state.js"
const main = document.querySelector<HTMLElement>("main[data-trigger-base]")!
const base = main.dataset.triggerBase!
const csrf = document.querySelector<HTMLMetaElement>('meta[name="csrf-token"]')?.content
const csrfHeaders: Record<string, string> = csrf ? { "x-csrf-token": csrf } : {}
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
    unconfirmed.innerHTML = unconfirmedHtml(value.unconfirmed)
    status.textContent = !value.enabled ? "trigger disabled" : !value.online ? "agent offline" : value.activity
  }
  offlineHint.textContent = pageHint(value)
  offlineHint.hidden = !offlineHint.textContent
  input.disabled = send.disabled = !takesMessages(value)
  render()
}
const workspaceImages = new AgentTriggerImages(async reference => {
  const picture = pictures.get(reference)
  if (!picture) return { kind: "unavailable", message: "image unavailable" }
  const response = await fetch(`${base}workspace-image?prompt_id=${encodeURIComponent(picture.prompt_id)}&image=${picture.image}`, { headers: csrfHeaders })
  if (!response.ok) return { kind: "unavailable", message: "image unavailable" }
  const blob = await response.blob()
  return { kind: "loaded", src: URL.createObjectURL(blob), sizeBytes: blob.size }
})
setMarkdownWorkspaceImageLoader(workspaceImages.load)
window.addEventListener("pagehide", event => { if (!event.persisted) workspaceImages.clear() })
apply(JSON.parse(document.querySelector("#initial-conversation")!.textContent!) as Conversation)
output.scrollTop = output.scrollHeight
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
    const response = await fetch(`${base}resend`, { method: "POST", headers: { "Content-Type": "application/json", Accept: "application/json", ...csrfHeaders }, body: JSON.stringify({ prompt_id: button.dataset.resend }) })
    if (!response.ok) throw Error(((await response.json()) as { error?: string }).error ?? "The message was not sent again.")
    notice.textContent = "Message sent again."
  } catch (error) { notice.textContent = error instanceof Error ? error.message : String(error); button.disabled = false }
})
more.addEventListener("click", async () => {
  if (nextBefore === null) return
  more.disabled = true
  try { const response = await fetch(`${base}history?before=${nextBefore}`); if (!response.ok) throw Error("History is unavailable; retry shortly."); apply(await response.json(), true) }
  catch (error) { notice.textContent = String(error) }
  finally { more.disabled = false }
})
form.addEventListener("submit", async event => {
  event.preventDefault()
  if (!input.value.trim()) return
  send.disabled = true
  try {
    const response = await fetch(`${base}send`, { method: "POST", headers: { "Content-Type": "application/json", Accept: "application/json", ...csrfHeaders }, body: JSON.stringify({ prompt: input.value }) })
    const result = await response.json() as { error?: string; outcome?: string }
    if (!response.ok) throw Error(result.error ?? "The message was not accepted.")
    input.value = ""; notice.textContent = `Message ${result.outcome ?? "accepted"}.`
  } catch (error) { notice.textContent = error instanceof Error ? error.message : String(error) }
  finally { send.disabled = input.disabled }
})
const events = new EventSource(base + "events")
events.addEventListener("conversation", event => apply(JSON.parse((event as MessageEvent).data)))
events.addEventListener("offline", () => { status.textContent = "agent offline"; input.disabled = send.disabled = true })
events.onerror = () => { status.textContent = "Reconnecting…" }
