// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// What an App does without being opened, or as its owner: one plain line each, the same in every client's install question.

import { runtimeCardCopy } from "./runtime-card-copy.js"

const copy = runtimeCardCopy.app_install

const isRecord = (value: unknown): value is Record<string, unknown> => typeof value === "object" && value !== null && !Array.isArray(value)
const isText = (value: unknown): value is string => typeof value === "string" && value.trim().length > 0
const texts = (value: unknown): string[] => Array.isArray(value) ? value.filter(isText) : []

// Only Chariox's own generators get a short name; any other keeps its full id, so none can pass as a known service.
const generatorNames: ReadonlyMap<string, string> = new Map([
  ["dev.chariox.github", "GitHub"],
  ["dev.chariox.gitlab", "GitLab"],
  ["dev.chariox.linear", "Linear"],
  ["dev.chariox.slack", "Slack"],
])

/** The lines for `schedules`, `eventRouting`, `workspace` and `harnesses` of a signed manifest's capabilities. */
export function appAccessLines(capabilities: Readonly<Record<string, unknown>>): string[] {
  const lines: string[] = []
  if (isRecord(capabilities["schedules"])) lines.push(copy.runs_on_schedule)
  const routing = capabilities["eventRouting"]
  if (isRecord(routing) && isText(routing["generator"])) {
    const generator = routing["generator"].trim()
    lines.push(copy.receives_events.replace("{service}", () => generatorNames.get(generator) ?? generator))
  }
  if (isRecord(capabilities["workspace"])) lines.push(copy.workspace_push)
  const harnesses = capabilities["harnesses"]
  const providers = isRecord(harnesses) ? texts(harnesses["providers"]) : []
  if (providers.length > 0) lines.push(copy.runs_agents.replace("{providers}", () => providers.join(", ")))
  return lines
}
