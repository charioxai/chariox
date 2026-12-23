// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// A read of a kernel that stalls can lose its answer for good (the control socket is replaced while the request is out). A read
// that waits for ever keeps its single flight taken, so nothing reads that part again; a bounded one fails and goes on the pauses.
import type { KernelLink, KernelRequest } from "../platform/kernel-link.js"

/** How long a read waits for the kernel before it counts as failed. */
export const answerWaitMs = 15_000

/** `link.send` that rejects when no answer comes within `answerWaitMs`; `schedule` runs `run` after `delayMs` and returns what cancels it. */
export function boundedSend(link: Pick<KernelLink, "send">, schedule: (run: () => void, delayMs: number) => () => void): KernelLink["send"] {
  return (<T>(request: KernelRequest) => new Promise<T>((resolve, reject) => {
    const cancel = schedule(() => reject(new Error("The machine did not answer in time.")), answerWaitMs)
    link.send<T>(request, { timeoutMs: answerWaitMs }).then(answer => { cancel(); resolve(answer) }, error => { cancel(); reject(error) })
  })) as KernelLink["send"]
}
