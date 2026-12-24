import { AgentTriggerVisitorClient, VisitorRequestRefused, type VisitorTicket } from "@chariox/kernel-client/agent-trigger-visitor-client"
import { showTriggerPage } from "./agent-trigger-view.js"
import { readAgainMs, VisitorPages, type VisitorMemory } from "./agent-trigger-visitor-pages.js"

// The page of a public address: it reads and sends through the relay to the agent's machine itself. The server that served
// it gives out the ticket and learns no message.
const base = document.querySelector<HTMLElement>("main[data-trigger-base]")!.dataset.triggerBase!
const ticket = async (publicKeyThumbprint: string): Promise<VisitorTicket> => {
  const response = await fetch(`${base}ticket`, { method: "POST", headers: { "Content-Type": "application/json", Accept: "application/json" }, body: JSON.stringify({ publicKeyThumbprint }) })
  if (response.ok) return await response.json() as VisitorTicket
  throw new VisitorRequestRefused(String(response.status), response.status === 429 ? "Too many visitors at the moment. Try again shortly." : response.status === 503 ? "The agent's machine cannot be reached now." : undefined)
}
const key = `chariox-visitor:${base}`
// Without storage (a private window may refuse it) the visitor is a new one after a reload.
const memory: VisitorMemory = {
  get() { try { return localStorage.getItem(key) } catch { return null } },
  set(value) { try { localStorage.setItem(key, value) } catch { return } },
}
const pages = new VisitorPages(new AgentTriggerVisitorClient(ticket), memory)
let timer: ReturnType<typeof setTimeout> | undefined, reading = false, again = false
const view = showTriggerPage({
  stranger: true,
  earlier: before => pages.earlier(before),
  picture: (promptId, image) => pages.picture(promptId, image),
  async send(prompt) { const outcome = await pages.send(prompt); void read(); return outcome },
  async resend(promptId) { await pages.resend(promptId); void read() },
})
async function read(): Promise<void> {
  if (reading) { again = true; return }
  clearTimeout(timer)
  if (document.hidden) return
  reading = true
  let next = readAgainMs("unreachable")
  try {
    const conversation = await pages.newest()
    view.show(conversation)
    next = readAgainMs(conversation.activity)
  } catch (error) { view.unreachable(error instanceof Error ? error.message : String(error)) }
  reading = false
  if (again) { again = false; void read(); return }
  timer = setTimeout(() => { void read() }, next)
}
document.addEventListener("visibilitychange", () => { if (!document.hidden) void read() })
void read()
