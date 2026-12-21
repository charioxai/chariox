// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import type { KernelId, KernelLink, KernelRequest } from "../platform/kernel-link.js"

/** A kernel link that answers Dictation commands from a script and records every command. */
export function dictationLink(answer: (command: Record<string, unknown>) => unknown): { link: KernelLink; commands: Record<string, unknown>[]; closed: () => boolean } {
  const commands: Record<string, unknown>[] = []
  let closed = false
  const link: KernelLink = {
    kernelId: "kernel-a" as KernelId,
    async send<T>(request: KernelRequest) {
      const command = (request.Dictation as { command: Record<string, unknown> }).command
      commands.push(command)
      return answer(command) as T
    },
    onEvent: () => () => {},
    async watchRoomList() {},
    async watchResources() { return [] },
    async watchSession() {},
    async unwatchSession() {},
    status: () => ({ state: "ready", protocol: 603 }),
    onStatus: () => () => {},
    async close() { closed = true },
  }
  return { link, commands, closed: () => closed }
}

export const statusReply = (model: Record<string, unknown>) => ({ Dictation: { result: { event: "status", status: { configured: true, service: "local", vault_key: null, key_state: "not_required", model_id: "m", model_size_bytes: 59_707_625, model, languages: ["en"], auto_detect: false, languages_chosen: false } } } })
