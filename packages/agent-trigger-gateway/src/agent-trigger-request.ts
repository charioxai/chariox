const isObject = (value: unknown): value is Record<string, unknown> => typeof value === "object" && value !== null && !Array.isArray(value)
const isEmpty = (value: unknown) => value === null || value === undefined || value === "" || (typeof value === "object" && Object.keys(value).length === 0)

/** A request as the person who sent it reads it: its text and its fields. */
export function requestText(input: unknown): string {
  if (typeof input === "string") return input
  if (!isObject(input)) return input === null || input === undefined ? "" : JSON.stringify(input, null, 2)
  // A webhook arrives with its headers; the request is its body, or its query when it has none.
  if (isObject(input.headers) && "body" in input && "query" in input) return requestText(isEmpty(input.body) ? input.query : input.body)
  const { prompt, ...rest } = input
  const message = typeof prompt === "string" ? prompt : undefined
  const fields = Object.entries(message === undefined ? input : rest).map(([name, value]) => `${name}: ${typeof value === "string" ? value : JSON.stringify(value)}`).join("\n")
  return [message, fields].filter(Boolean).join("\n\n")
}
