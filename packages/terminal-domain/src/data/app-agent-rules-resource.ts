// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 1769: the agents a person answered "Always for this agent" for, per App. The switches themselves are part of the App's
// installation record (app-dev-mode-resource.ts), so the list and its popup never differ.
import type { AppActionLabel, AppAgentException, AppAgentGroup, AppAgentSwitch } from "@chariox/kernel-client/kernel-types"
import { mergeValue } from "./merge.js"
import { defineResource, installationParams, noParams } from "./resource.js"

const isRecord = (value: unknown): value is Record<string, unknown> => typeof value === "object" && value !== null && !Array.isArray(value)
const isText = (value: unknown): value is string => typeof value === "string" && value.length > 0
const isSwitch = (value: unknown): value is AppAgentSwitch => value === "allow" || value === "ask" || value === "off"
const labelNames: readonly AppActionLabel[] = ["private", "reaches_people", "spends", "permanent", "security"]

/** The groups a kernel lists for an App; an entry that is not one is left out. */
export function readAppAgentGroups(value: unknown): readonly AppAgentGroup[] {
  if (!Array.isArray(value)) return []
  return value.flatMap((entry): AppAgentGroup[] => {
    if (!isRecord(entry) || !isText(entry.id) || !isText(entry.name) || (entry.does !== "read" && entry.does !== "change") || !isSwitch(entry.start) || !isSwitch(entry.value)) return []
    const labels = Array.isArray(entry.labels) ? labelNames.filter(label => (entry.labels as unknown[]).includes(label)) : []
    return [{ id: entry.id, name: entry.name, does: entry.does, ...(labels.length > 0 ? { labels } : {}), start: entry.start, value: entry.value }]
  })
}

function readExceptions(value: unknown): readonly AppAgentException[] | undefined {
  if (!Array.isArray(value)) return undefined
  return value.flatMap((entry): AppAgentException[] => {
    if (!isRecord(entry) || !isText(entry.exception_id) || !isText(entry.group) || !isText(entry.agent_id)) return []
    const scope: Record<string, string | null> = {}
    if (isRecord(entry.scope)) for (const [field, named] of Object.entries(entry.scope)) if (named === null || typeof named === "string") scope[field] = named
    return [{
      exception_id: entry.exception_id, group: entry.group, agent_id: entry.agent_id,
      agent_name: typeof entry.agent_name === "string" ? entry.agent_name : "",
      ...(Object.keys(scope).length > 0 ? { scope } : {}),
      created_at_ms: typeof entry.created_at_ms === "number" ? entry.created_at_ms : 0,
      uses: typeof entry.uses === "number" ? entry.uses : 0,
      ...(typeof entry.last_used_ms === "number" ? { last_used_ms: entry.last_used_ms } : {}),
    }]
  })
}

/** Reads the kernel's `AppAgentRules` answer (to the list or a change); anything else is not one. */
export function appAgentExceptionsFromReply(reply: unknown): readonly AppAgentException[] | undefined {
  return isRecord(reply) && isRecord(reply.AppAgentRules) ? readExceptions(reply.AppAgentRules.exceptions) : undefined
}

export const appAgentExceptionsResource = defineResource<readonly AppAgentException[], { readonly installationId: string }>({
  name: "app.agent_exceptions", scope: "kernel", params: installationParams, cache: "memory", maxBytes: 64 * 1024, schema: 1, revision: "kernel-request", feed: null,
  owners: ["settings"],
  sanitize: readExceptions,
  merge: mergeValue,
})

/** Row 1628: what agents' texts stand under in place of an App; no installation can have this id. */
export const agentTextsId = "chariox:texts"

function switchFromRules(value: unknown): AppAgentSwitch | undefined {
  if (!isRecord(value) || value.installation_id !== agentTextsId) return undefined
  return readAppAgentGroups(value.groups).find(group => group.id === "send")?.value
}

/** Whether agents may send texts from this machine, from the same answer an App's switches come in. */
export function agentTextsSwitchFromReply(reply: unknown): AppAgentSwitch | undefined {
  return isRecord(reply) ? switchFromRules(reply.AppAgentRules) : undefined
}

export const agentTextsSwitchResource = defineResource<AppAgentSwitch, undefined>({
  name: "messages.agent_texts", scope: "kernel", params: noParams, cache: "memory", maxBytes: 64, schema: 1, revision: "kernel-feed", feed: "agent_texts",
  owners: ["settings"],
  sanitize: value => isSwitch(value) ? value : switchFromRules(value),
  merge: mergeValue,
})
