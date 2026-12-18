import type { AssistantsRequest } from "./kernel-types-assistants.js"

export const assistantsMinimumProtocolVersion = 1040

export function assistantsRequest(action: AssistantsRequest): { Assistants: AssistantsRequest } {
  return { Assistants: action }
}
