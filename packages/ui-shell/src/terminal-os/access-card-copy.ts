// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { kernelAccessRequesterLabels, type KernelAccessRequester } from "@chariox/terminal-domain"

const ACCESS_TITLE_MACHINE = /^((?:Extend )?(?:Agent )?[Aa]ccess to )(.+)$/

/** Reconcile a kernel-emitted OS hostname in an access card's title/origin prefix with
 * the authoritative machine display name shown in the UI, without mutating Reason text. */
export function resolveAccessCardCopy(
  title: string | undefined,
  message: string,
  machineName: string | undefined,
): { readonly title: string | undefined; readonly message: string } {
  const target = machineName?.trim()
  if (!target) return { title, message }
  const match = title ? ACCESS_TITLE_MACHINE.exec(title) : null
  const kernelMachine = match?.[2]?.trim()
  if (!kernelMachine || kernelMachine === target) return { title, message }
  const nextTitle = `${match![1]}${target}`
  const reasonIndex = message.indexOf(" Reason: ")
  const head = reasonIndex === -1 ? message : message.slice(0, reasonIndex)
  const tail = reasonIndex === -1 ? "" : message.slice(reasonIndex)
  const nextHead = head
    .replace(` on ${kernelMachine} `, ` on ${target} `)
    .replace(` on ${kernelMachine}:`, ` on ${target}:`)
    .replace(` to ${kernelMachine} `, ` to ${target} `)
  return { title: nextTitle, message: `${nextHead}${tail}` }
}

/** Split verified requester labels into the human-facing summary (program + PID) and
 * raw OS internals (quoted executable path, process start / exec version) for disclosure. */
export function splitAccessRequester(requester: KernelAccessRequester): {
  readonly summary: string
  readonly details: readonly string[]
} {
  const lines = kernelAccessRequesterLabels(requester)
  return { summary: lines[0] ?? "", details: lines.slice(1) }
}
