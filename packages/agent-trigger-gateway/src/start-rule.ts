/** What sharing services and advertisers add to a link: it says where the visitor came from and asks nothing. */
const LINK_ORIGIN = /^(utm_.+|fbclid|gclid|gbraid|wbraid|dclid|msclkid|twclid|ttclid|li_fat_id|igshid|igsh|mc_cid|mc_eid|_ga|_gl)$/i

const queryOf = (url: string) => new URLSearchParams(url.includes("?") ? url.slice(url.indexOf("?") + 1) : "")

/** Whether the query carries the question itself. */
export const asksPrompt = (url: string): boolean => Boolean(queryOf(url).get("prompt")?.trim())

/** Whether the query asks for something: its prompt, or without one any value that is not blank and not only the link's origin. `declared` names are inputs whatever they are called. */
export function asksSomething(url: string, declared: object = {}): boolean {
  const query = queryOf(url)
  if (query.has("prompt")) return asksPrompt(url)
  return [...query].some(([name, value]) => value.trim() !== "" && (Object.hasOwn(declared, name) || !LINK_ORIGIN.test(name)))
}

/** Whether the query asks for something only where the trigger declares one of its names: on its own it is a link's origin. */
export const asksIfDeclared = (url: string): boolean => !asksSomething(url) && asksSomething(url, Object.fromEntries(queryOf(url)))

/** A browser fetches the address ahead: nobody has opened it yet. */
export function isPrefetch(request: { method: string; headers: Record<string, string | string[] | undefined> }): boolean {
  return request.method === "GET" && String(request.headers["sec-purpose"] ?? request.headers.purpose ?? "").toLowerCase().includes("prefetch")
}

/** The answer to a prefetch of an address that starts work. Not a 2xx: the browser drops it and asks again when the visitor opens the address. */
export const PREFETCH_REFUSAL = { status: 503, headers: { "cache-control": "no-store" }, body: { error: "open this address to start it" } }

type Reply = { code(status: number): Reply; headers(headers: Record<string, string>): Reply; send(body: unknown): unknown }
export const refusePrefetch = (reply: unknown): unknown =>
  (reply as Reply).code(PREFETCH_REFUSAL.status).headers(PREFETCH_REFUSAL.headers).send(PREFETCH_REFUSAL.body)
