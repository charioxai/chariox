// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import type { KernelEventRecord } from "../platform/kernel-link.js"
import { PasskeyPromptRegistry, passkeyPromptKey, type PasskeyPopupState, type PasskeyPromptClient } from "./passkey-prompt-registry.js"
import { sudoCardContent } from "./passkey-prompts.js"

// PCD-12: two clients approve the same passkey card; the kernel answers the second with PASSKEY_ALREADY_ANSWERED.
// First answer wins, so that refusal is the race's normal outcome and the transport must not log it as a failure.
test("a passkey answer that another client already gave is an expected answer that closes the popup", async () => {
  const handlers = new Set<(event: KernelEventRecord) => void>()
  const sends: { readonly expected: boolean }[] = []
  const client: PasskeyPromptClient = {
    localDaemonProtocolVersion: 1006,
    onKernelEvent: handler => { handlers.add(handler as (event: KernelEventRecord) => void); return () => { handlers.delete(handler as (event: KernelEventRecord) => void) } },
    onClose: () => () => {},
    send: async <T>(request: Record<string, unknown>, options?: { readonly expectedFailure?: (message: string, code?: string | null) => boolean }): Promise<T> => {
      if ("GetDaemonHealth" in request) return { DaemonHealth: { now_ms: 1 } } as T
      if (!("RespondToInteraction" in request)) return {} as T
      const message = "local transport `critical approval` failed: PASSKEY_ALREADY_ANSWERED: already answered"
      sends.push({ expected: options?.expectedFailure?.(message, "local_transport_error") === true })
      throw new Error(message)
    },
  }
  let state: PasskeyPopupState = { entries: [], focus: null }
  const registry = new PasskeyPromptRegistry(next => { state = next })
  registry.bind(client, "k1")
  for (const handler of handlers) handler({ event: "passkey_prompts_changed", kernel_now_ms: 1, prompts: [{
    kind: "critical_approval", session_id: "room", interaction_id: "card", title: "Approve one action", message: "agent-1 asks to run AliasSession",
    approve_choice_id: "approve", refuse_choice_id: "cancel", requested_at_ms: 1, expires_at_ms: 9_999_999_999_999,
  }] } as KernelEventRecord)
  const entry = state.entries.find(candidate => candidate.prompt.interactionId === "card")
  assert.ok(entry, "the popup is listed")
  await assert.rejects(entry.answer("approve", { passkey: "passkey" }), /PASSKEY_ALREADY_ANSWERED/)
  assert.deepEqual(sends, [{ expected: true }])
  assert.equal(state.entries.some(candidate => candidate.prompt.interactionId === "card"), false, "the popup closes")
})

test("row 884: kernel-access prompts with the same interaction id on two kernels do not collide and show targets the chosen kernel", async () => {
  const makeClient = (answeredOn: string[]) => {
    const handlers = new Set<(event: KernelEventRecord) => void>()
    const client: PasskeyPromptClient = {
      localDaemonProtocolVersion: 1012,
      onKernelEvent: handler => { handlers.add(handler as (event: KernelEventRecord) => void); return () => { handlers.delete(handler as (event: KernelEventRecord) => void) } },
      onClose: () => () => {},
      send: async <T>(request: Record<string, unknown>): Promise<T> => {
        if ("GetDaemonHealth" in request) return { DaemonHealth: { now_ms: 1 } } as T
        if ("RespondToInteraction" in request) {
          const answer = request.RespondToInteraction as { interaction_id: string; choice_id: string }
          answeredOn.push(`${answer.interaction_id}:${answer.choice_id}`)
          return { KernelAccessDecisionResponded: { interaction_id: answer.interaction_id } } as T
        }
        return {} as T
      },
    }
    const emit = (message: string) => {
      for (const handler of handlers) handler({
        event: "passkey_prompts_changed",
        kernel_now_ms: 1,
        prompts: [{
          kind: "access_grant",
          session_id: "kernel-access",
          interaction_id: "ka-1",
          title: "Agent kernel access",
          message,
          approve_choice_id: "approve",
          refuse_choice_id: "refuse",
          requested_at_ms: 1,
          expires_at_ms: 9_999_999_999_999,
          term: { minutes: 30 },
          max_lifetime_minutes: 1440,
          requester: { executable: "/opt/codex", pid: 42, process_start_id: "9", process_exec_version: 0, provider_harness: "codex" },
        }],
      } as KernelEventRecord)
    }
    return { client, emit }
  }
  const answeredK1: string[] = [], answeredK2: string[] = []
  const k1 = makeClient(answeredK1), k2 = makeClient(answeredK2)
  let state: PasskeyPopupState = { entries: [], focus: null }
  const registry = new PasskeyPromptRegistry(next => { state = next })
  const release1 = registry.bind(k1.client, "k1")
  const release2 = registry.bind(k2.client, "k2")
  try {
    k1.emit("Codex on studio wants access")
    k2.emit("Codex on laptop wants access")

    assert.equal(state.entries.length, 2, "both kernels' kernel-access prompts stay listed")
    assert.deepEqual(state.entries.map(entry => entry.origin).sort(), ["k1", "k2"])
    assert.notEqual(
      passkeyPromptKey({ sessionId: "kernel-access", interactionId: "ka-1" }, "k1"),
      passkeyPromptKey({ sessionId: "kernel-access", interactionId: "ka-1" }, "k2"),
    )

    assert.equal(registry.show("kernel-access", "ka-1", "k2"), true)
    assert.equal(state.focus?.key, passkeyPromptKey({ sessionId: "kernel-access", interactionId: "ka-1" }, "k2"))
    assert.equal(registry.show("kernel-access", "ka-1", "k1"), true)
    assert.equal(state.focus?.key, passkeyPromptKey({ sessionId: "kernel-access", interactionId: "ka-1" }, "k1"))
    assert.equal(registry.show("kernel-access", "ka-1", "k3"), false)

    const entry1 = state.entries.find(entry => entry.origin === "k1")!
    await entry1.answer("refuse")
    assert.deepEqual(answeredK1, ["ka-1:refuse"])
    assert.deepEqual(answeredK2, [])
    assert.deepEqual(state.entries.map(entry => entry.origin), ["k2"], "answering k1 leaves k2's prompt active")
  } finally {
    release1()
    release2()
  }
})

test("row 1164: detached roomless app_install prompt (session_id empty) is admitted from feed and answered via AnswerUserDomainInteraction", async () => {
  const handlers = new Set<(event: KernelEventRecord) => void>()
  const sent: Record<string, unknown>[] = []
  const client: PasskeyPromptClient = {
    localDaemonProtocolVersion: 1040,
    onKernelEvent: handler => {
      handlers.add(handler as (event: KernelEventRecord) => void)
      return () => { handlers.delete(handler as (event: KernelEventRecord) => void) }
    },
    onClose: () => () => {},
    send: async <T>(request: Record<string, unknown>): Promise<T> => {
      if ("GetDaemonHealth" in request) return { DaemonHealth: { now_ms: 10 } } as T
      sent.push(request)
      if ("AnswerUserDomainInteraction" in request) {
        return { UserDomainInteractionAnswered: { interaction_id: "app_install_store_1" } } as T
      }
      return {} as T
    },
  }
  let state: PasskeyPopupState = { entries: [], focus: null }
  const registry = new PasskeyPromptRegistry(next => { state = next })
  const release = registry.bind(client, "k1")
  try {
    for (const handler of handlers) {
      handler({
        event: "passkey_prompts_changed",
        kernel_now_ms: 10,
        prompts: [{
          kind: "app_install",
          session_id: "",
          interaction_id: "app_install_store_1",
          title: "Install App",
          message: "Install Todo with the declared capabilities?",
          approve_choice_id: "approve",
          refuse_choice_id: "decline",
          requested_at_ms: 10,
          expires_at_ms: 9_999_999_999_999,
          app_install: {
            request_id: "store-req-1",
            operation: "install",
            review: {
              appId: "com.chariox.todo",
              version: "2.0.0",
              publisherId: "com.chariox",
              packageDigest: "sha256:abc",
              capabilities: {},
            },
          },
        }],
      } as KernelEventRecord)
    }

    const entry = state.entries.find(candidate => candidate.prompt.interactionId === "app_install_store_1")
    assert.ok(entry, "detached roomless app_install prompt must reach the popup registry")
    assert.equal(entry.prompt.sessionId, "")
    assert.equal(entry.prompt.kind, "app_install")

    await entry.answer("approve")
    assert.equal(sent.length, 1)
    assert.deepEqual(sent[0], {
      AnswerUserDomainInteraction: {
        interaction_id: "app_install_store_1",
        choice_id: "approve",
        passkey: null,
        passkey_remember_minutes: null,
      },
    })
    assert.equal(state.entries.some(candidate => candidate.prompt.interactionId === "app_install_store_1"), false)
  } finally {
    release()
  }
})

test("row 1161: sudoCardContent projects the kernel's registered title, request line, Room label and Details policy", () => {
  const ownerSudo = sudoCardContent({
    title: "agent-1 asks to run one request with sudo",
    message: "Sudo lets agent-1 run privileged commands on this machine for this request, until the work ends, the window runs out or you revoke it. You still answer any other approval cards.\n\nAgent: agent-1\nRoom: staging_ops\nRequest: Inspect the live release queue and confirm the staging deployment window.",
    sudoRequest: {
      requester_name: "You",
      agent_name: "agent-1",
      session_name: "staging_ops",
      task_summary: "Inspect the live release queue and confirm the staging deployment window.",
      task: "Inspect the live release queue and confirm the staging deployment window.",
      grant_id: null,
      terminal_id: "t1",
    },
  })
  assert.equal(ownerSudo.title, "agent-1 asks to run one request with sudo")
  assert.equal(ownerSudo.request, "Inspect the live release queue and confirm the staging deployment window.")
  assert.equal(ownerSudo.fullTask, null)
  assert.equal(ownerSudo.room, "staging_ops")
  assert.equal(ownerSudo.policy, "Sudo lets agent-1 run privileged commands on this machine for this request, until the work ends, the window runs out or you revoke it. You still answer any other approval cards.")

  const externalMultiline = sudoCardContent({
    title: "Claude Code asks to run one request with sudo",
    message: "Sudo lets Reviewer run privileged commands on this machine for this request's first turn only, until that turn ends, the window runs out or you revoke it. You still answer any other approval cards.\n\nAgent: Reviewer\nRoom: Payments\nRequest: Check release",
    sudoRequest: {
      requester_name: "Claude Code",
      agent_name: "Reviewer",
      session_name: "Payments",
      task_summary: "Check release",
      task: "Check release\nLine 2 of the request",
      grant_id: "g1",
      terminal_id: "t2",
    },
  })
  assert.equal(externalMultiline.title, "Claude Code asks to run one request with sudo")
  assert.equal(externalMultiline.request, "Check release")
  assert.equal(externalMultiline.fullTask, "Check release\nLine 2 of the request")
  assert.equal(externalMultiline.room, "Payments")
  assert.match(externalMultiline.policy ?? "", /Sudo lets Reviewer run privileged commands on this machine/)
})

test("kernel-scoped vault_secret and access_grant prompts skip GetSessionState for synthetic kernel-access", async () => {
  const handlers = new Set<(event: KernelEventRecord) => void>()
  const requests: Record<string, unknown>[] = []
  const client: PasskeyPromptClient = {
    localDaemonProtocolVersion: 1040,
    onKernelEvent: handler => { handlers.add(handler as (event: KernelEventRecord) => void); return () => { handlers.delete(handler as (event: KernelEventRecord) => void) } },
    onClose: () => () => {},
    send: async <T>(request: Record<string, unknown>): Promise<T> => {
      requests.push(request)
      if ("GetDaemonHealth" in request) return { DaemonHealth: { now_ms: 1 } } as T
      return {} as T
    },
  }
  let state: PasskeyPopupState = { entries: [], focus: null }
  const registry = new PasskeyPromptRegistry(next => { state = next })
  const release = registry.bind(client, "k1")
  try {
    for (const handler of handlers) handler({
      event: "passkey_prompts_changed",
      kernel_now_ms: 1,
      prompts: [
        {
          kind: "vault_secret",
          session_id: "kernel-access",
          interaction_id: "vs-1",
          title: "Join AB1411?",
          message: "Save password for AB1411.",
          approve_choice_id: "secret",
          refuse_choice_id: "cancel",
          requested_at_ms: 1,
          expires_at_ms: 9_999_999_999_999,
        },
        {
          kind: "access_grant",
          session_id: "kernel-access",
          interaction_id: "ka-2",
          title: "Agent kernel access",
          message: "Codex wants access",
          approve_choice_id: "approve",
          refuse_choice_id: "refuse",
          requested_at_ms: 2,
          expires_at_ms: 9_999_999_999_999,
          requester: { executable: "/opt/codex", pid: 42, process_start_id: "9", process_exec_version: 0 },
        },
      ],
    } as KernelEventRecord)
    assert.equal(state.entries.length, 2)
    for (const entry of state.entries) await entry.loadContext?.()
    assert.deepEqual(
      requests.filter(request => "GetSessionState" in request),
      [],
      "kernel-scoped prompts must never query GetSessionState(\"kernel-access\")",
    )
  } finally {
    release()
  }
})
