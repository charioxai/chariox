import type { Conversation } from "./agent-trigger-conversation.js"
import { showTriggerPage } from "./agent-trigger-view.js"

// The page of the local gateway: it reads and sends through the server that served it.
const base = document.querySelector<HTMLElement>("main[data-trigger-base]")!.dataset.triggerBase!
const csrf = document.querySelector<HTMLMetaElement>('meta[name="csrf-token"]')?.content
const csrfHeaders: Record<string, string> = csrf ? { "x-csrf-token": csrf } : {}
const post = async (path: string, body: unknown, refused: string) => {
  const response = await fetch(base + path, { method: "POST", headers: { "Content-Type": "application/json", Accept: "application/json", ...csrfHeaders }, body: JSON.stringify(body) })
  const result = await response.json() as { error?: string; outcome?: string }
  if (!response.ok) throw Error(result.error ?? refused)
  return result
}
const view = showTriggerPage({
  async earlier(before) {
    const response = await fetch(`${base}history?before=${before}`)
    if (!response.ok) throw Error("History is unavailable; retry shortly.")
    return await response.json() as Conversation
  },
  async picture(promptId, image) {
    const response = await fetch(`${base}workspace-image?prompt_id=${encodeURIComponent(promptId)}&image=${image}`, { headers: csrfHeaders })
    return response.ok ? response.blob() : null
  },
  async send(prompt) { return (await post("send", { prompt }, "The message was not accepted.")).outcome ?? "accepted" },
  async resend(promptId) { await post("resend", { prompt_id: promptId }, "The message was not sent again.") },
})
view.show(JSON.parse(document.querySelector("#initial-conversation")!.textContent!) as Conversation)
const events = new EventSource(base + "events")
events.addEventListener("conversation", event => view.show(JSON.parse((event as MessageEvent).data)))
events.addEventListener("offline", () => view.unreachable("agent offline"))
events.onerror = () => { document.querySelector<HTMLElement>("#status")!.textContent = "Reconnecting…" }
