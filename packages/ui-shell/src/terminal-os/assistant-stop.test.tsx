// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { fireEvent } from "@testing-library/react"
import type { AssistantView, KernelEntry, KernelRequest } from "@chariox/terminal-domain"
import { initialShellState, openWindow } from "@chariox/terminal-os-model"
import { openProgram } from "./programs/open-program.js"
import { FakeKernel, id, memoryStorage, mount } from "./shell-test-support.js"

const assistant = (n: number): AssistantView => ({
  assistant_id: `asst-${n}`,
  name: `Helper ${n}`,
  provider: "claude",
  is_default: n === 1,
  thread: { session_id: `hidden-${n}`, agent_id: `helper-${n}` },
  created_at_ms: n,
  activity: n === 1 ? "idle" : "working",
})

const stop = '[data-prompt-bar] [data-action="stop-turn"]'
const send = '[data-prompt-bar] [data-action="send-prompt"]'
const tick = () => act(async () => { await new Promise(resolve => setTimeout(resolve, 20)) })

// Both pages see the same inventory. Only cancelling the submitted turn makes it idle.
class AssistantKernel extends FakeKernel {
  override async send<T>(request: KernelRequest): Promise<T> {
    const reply = await super.send<T>(request)
    const submitting = "SubmitPrompt" in request
    if (!submitting && !("CancelActivePrompt" in request)) return reply
    const target = (request.SubmitPrompt ?? request.CancelActivePrompt) as {
      session_id: string; target_agent_id: string; expected_prompt_id?: string
    }
    if (!submitting && target.expected_prompt_id !== this.activePrompt) return reply
    this.assistants = this.assistants.map(row =>
      row.thread.session_id === target.session_id && row.thread.agent_id === target.target_agent_id
        ? { ...row, activity: submitting ? "working" : "idle" }
        : row)
    this.emit({ event: "room_list_rows_changed", inventory_version: submitting ? "v-working" : "v-idle", assistants: this.assistants })
    return reply
  }
}

for (const width of [1440, 390]) {
  for (const scenario of ["second window", "reload", "beside a Room", "two working assistants", "second machine"]) {
    test(`Row 2951: Stop the named assistant from ${scenario} at ${width}px`, async t => {
      const first = new AssistantKernel(id("k1"))
      const host = scenario === "second machine" ? new AssistantKernel(id("k2")) : first
      const kernels = host === first ? [first] : [first, host]
      const entries: KernelEntry[] = kernels.map(({ kernelId }) => ({ kernelId, displayName: String(kernelId), issuer: "cloud", presence: "online" }))
      host.assistants = [assistant(1)]
      host.startedPromptId = "prompt-1"
      if (scenario === "two working assistants") host.assistants.push(assistant(2))
      if (scenario === "beside a Room") first.working = true
      // Identical thread ids on another machine must never route Stop there.
      if (host !== first) first.assistants = [{ ...assistant(1), is_default: false, activity: "working" }]
      for (const kernel of kernels) kernel.setStatus({ state: "ready", protocol: 1041 })

      const key = `${host.kernelId}/asst-1`
      const spinner = width === 390
        ? `[data-assistant-footer-name] .agent-dot.working`
        : `[data-assistant-item="${key}"] .agent-dot.working`
      const desktop = scenario === "beside a Room"
        ? openWindow(initialShellState(), { id: "", kind: "room", title: "Release", kernel: "k1", roomId: "room-1" })
        : initialShellState()
      const shell = openProgram(desktop, { programId: "assistants", kernelId: null, assistantKey: key })
      let workingAt: number | undefined
      let stopAt: number | undefined
      const open = async (observe: boolean, storage = memoryStorage()) => {
        const page = await mount(t, {
          compact: width === 390, entries, kernels, storage, shell,
          beforeStart: ({ doc }) => {
            const win = doc.defaultView!
            Object.defineProperty(win, "innerWidth", { value: width })
            if (!observe) return
            const observer = new win.MutationObserver(() => {
              if (stopAt !== undefined || !doc.querySelector(spinner)) return
              workingAt ??= performance.now()
              if (doc.querySelector(stop + ":enabled")) stopAt = performance.now()
            })
            observer.observe(doc.body, { childList: true, attributes: true, subtree: true })
            t.after(() => observer.disconnect())
          },
        })
        await tick()
        assert.equal(page.doc.querySelector("[data-prompt-bar]")?.getAttribute("data-composer-recipient"), `assistant:${key}`)
        return page
      }

      const sender = await open(false)
      const viewer = scenario === "reload" ? null : await open(true)
      assert.equal((viewer ?? sender).doc.querySelector(stop), null, "another working target does not enable Stop")
      const input = sender.doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")!
      await act(async () => {
        fireEvent.focus(input)
        input.value = "Check status"
        fireEvent.input(input)
      })
      await sender.click(send)
      await tick()
      assert.equal(host.requests.filter(request => "SubmitPrompt" in request).length, 1)
      assert.equal(host.assistants[0]?.activity, "working")
      if (!viewer) await sender.dispose()
      const page = viewer ?? await open(true, sender.storage)
      await tick()
      assert.ok(page.doc.querySelector(spinner), "the assistant shows Working")
      assert.ok(workingAt !== undefined)
      while (stopAt === undefined && performance.now() - workingAt < 1000) await tick()
      assert.ok(stopAt !== undefined, "Stop appears beside Working")
      assert.ok(stopAt - workingAt < 1000)
      t.diagnostic(`Working to Stop: ${(stopAt - workingAt).toFixed(1)} ms`)
      await page.click(stop)
      await tick()
      const cancellations = kernels.flatMap(kernel => kernel.requests.filter(r => "CancelActivePrompt" in r).map(r => {
        const target = r.CancelActivePrompt as { session_id: string; target_agent_id: string }
        return [kernel.kernelId, target.session_id, target.target_agent_id]
      }))
      assert.deepEqual(cancellations, [[host.kernelId, "hidden-1", "helper-1"]])
      assert.equal(host.assistants[0]?.activity, "idle")
      assert.equal(page.doc.querySelector(spinner), null)
      assert.ok(page.doc.querySelector(send))
      if (scenario === "two working assistants") {
        if (width === 390) await page.click('[data-action="toggle-assistants-panel"]')
        assert.ok(page.doc.querySelector('[data-assistant-item="k1/asst-2"] .agent-dot.working'))
      }
      await page.dispose()
    })
  }
}

// CancelActivePrompt resolves BEFORE the idle inventory event arrives (real kernel order), so Stop enters "accepted".
class DeferredIdleAssistantKernel extends AssistantKernel {
  private nextPrompt = 1
  override async send<T>(request: KernelRequest): Promise<T> {
    if ("SubmitPrompt" in request) {
      const id = `prompt-${this.nextPrompt++}`
      this.startedPromptId = id
      this.activePrompt = id
      return super.send<T>(request)
    }
    if (!("CancelActivePrompt" in request)) return super.send<T>(request)
    this.requests.push(request)
    const target = request.CancelActivePrompt as { session_id: string; target_agent_id: string; expected_prompt_id?: string }
    const promptId = this.activePrompt
    const cancelled = promptId !== null && target.expected_prompt_id === promptId
    const reply = {
      PromptCancelled: {
        cancellation: {
          prompt: { id: promptId ?? "prompt-1", target_agent_id: target.target_agent_id, status: "Cancelling" },
          started_next: null,
        },
      },
    } as T
    if (cancelled) {
      this.activePrompt = null
      queueMicrotask(() => {
        this.assistants = this.assistants.map(row =>
          row.thread.session_id === target.session_id && row.thread.agent_id === target.target_agent_id
            ? { ...row, activity: "idle" }
            : row)
        this.emit({ event: "room_list_rows_changed", inventory_version: `v-idle-${this.nextPrompt}`, assistants: this.assistants })
      })
    }
    return reply
  }
}

for (const width of [1440, 390]) {
  for (const remote of [false, true]) {
    test(`Row 2951: fresh prompts after Stop restore Stop (1st, 2nd, 3rd) on ${remote ? "second machine" : "local machine"} at ${width}px`, async t => {
      const first = new DeferredIdleAssistantKernel(id("k1"))
      const host = remote ? new DeferredIdleAssistantKernel(id("k2")) : first
      const kernels = remote ? [first, host] : [first]
      const entries: KernelEntry[] = kernels.map(({ kernelId }) => ({ kernelId, displayName: String(kernelId), issuer: "cloud", presence: "online" }))
      host.assistants = [assistant(1)]
      if (remote) first.assistants = [{ ...assistant(1), is_default: false, activity: "working" }]
      for (const kernel of kernels) kernel.setStatus({ state: "ready", protocol: 1041 })

      const key = `${host.kernelId}/asst-1`
      const spinner = width === 390
        ? `[data-assistant-footer-name] .agent-dot.working`
        : `[data-assistant-item="${key}"] .agent-dot.working`
      const shell = openProgram(initialShellState(), { programId: "assistants", kernelId: null, assistantKey: key })
      const page = await mount(t, {
        compact: width === 390, entries, kernels, storage: memoryStorage(), shell,
        beforeStart: ({ doc }) => { Object.defineProperty(doc.defaultView!, "innerWidth", { value: width }) },
      })
      await tick()

      for (const round of [1, 2, 3]) {
        const input = page.doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")!
        await act(async () => {
          fireEvent.focus(input)
          input.value = `Fresh prompt round ${round}`
          fireEvent.input(input)
        })
        await page.click(send)
        await tick()
        assert.ok(page.doc.querySelector(spinner), `round ${round}: assistant shows Working`)
        assert.ok(page.doc.querySelector(stop + ":enabled"), `round ${round}: Stop is back instead of staying Send`)
        await page.click(stop)
        await tick()
        assert.equal(host.assistants[0]?.activity, "idle", `round ${round}: Stop returned assistant to idle`)
        assert.ok(page.doc.querySelector(send), `round ${round}: Send returns after Stop`)
      }
      assert.equal(host.requests.filter(r => "CancelActivePrompt" in r).length, 3, "all three Stops reached the target machine")
      if (remote) assert.equal(first.requests.filter(r => "CancelActivePrompt" in r).length, 0, "other machine was never stopped")
      await page.dispose()
    })
  }
}
