// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import { fireEvent } from "@testing-library/react"
import { createDataStore, type ClientStorage, type KernelId, type Navigator } from "@chariox/terminal-domain"
import { initialShellState, openWindow, type ShellState } from "@chariox/terminal-os-model"
import type { CaptureDeps } from "../screenshot/overlay.js"
import { originalImage } from "../screenshot/editor/version.js"
import { DataProvider } from "./data/data-context.js"
import { subscribePromptDraftChanges } from "./data/prompt-draft-events.js"
import { PromptBar } from "./prompt-bar.js"
import { SelectedMachineContext } from "./selected-machine.js"
import { FakeKernel, id, memoryStorage, mount } from "./shell-test-support.js"

type Shell = Awaited<ReturnType<typeof mount>>

const inputOf = (shell: Shell) => shell.doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")!
const sendButtonOf = (shell: Shell) => shell.doc.querySelector<HTMLButtonElement>("[data-prompt-bar] [data-action='send-prompt']")
const settle = async (rounds = 5) => {
  for (let i = 0; i < rounds; i++) {
    await act(async () => { await new Promise(resolve => setTimeout(resolve, 15)) })
  }
}

interface ControlledRead {
  readonly file: Blob
  readonly succeed: (dataUrl?: string) => void
  readonly fail: () => void
}

function installControlledFileReader(t: test.TestContext) {
  const Original = globalThis.FileReader
  const pending: ControlledRead[] = []
  class ControlledFileReader {
    result: string | null = null
    onload: (() => void) | null = null
    onerror: (() => void) | null = null
    readAsDataURL(file: Blob) {
      pending.push({
        file,
        succeed: (dataUrl = "data:text/plain;base64,aGVsbG8=") => {
          this.result = dataUrl
          this.onload?.()
        },
        fail: () => {
          this.onerror?.()
        },
      })
    }
  }
  globalThis.FileReader = ControlledFileReader as unknown as typeof FileReader
  t.after(() => { globalThis.FileReader = Original })
  return pending
}

function submitRequests(kernel: FakeKernel) {
  return kernel.requests
    .filter((req): req is { SubmitPrompt: { session_id: string; target_agent_id: string; prompt: string; attachments?: readonly { filename?: string | null; contents_base64?: string | null }[] } } => "SubmitPrompt" in req)
    .map(req => req.SubmitPrompt)
}

function pasteFiles(area: HTMLTextAreaElement, files: readonly File[]) {
  const event = new area.ownerDocument.defaultView!.Event("paste", { bubbles: true, cancelable: true })
  Object.defineProperty(event, "clipboardData", { value: { files } })
  area.dispatchEvent(event)
}

function pressEnter(area: HTMLTextAreaElement) {
  const ViewKey = area.ownerDocument.defaultView!.KeyboardEvent
  area.dispatchEvent(new ViewKey("keydown", { key: "Enter", bubbles: true, cancelable: true }))
}

test("row 3026: pasting a file and pressing Enter immediately sends once with the file, keeps follow-up typing separate, and ignores a second Enter", async t => {
  const shell = await mount(t)
  shell.kernel.startedPromptId = "p-1"
  const reads = installControlledFileReader(t)
  await act(async () => { shell.kernel.setStatus({ state: "ready", protocol: 1051 }) })
  await shell.openRoom()
  await settle()

  const area = inputOf(shell)
  await act(async () => {
    fireEvent.focus(area)
    area.value = "first with file"
    fireEvent.input(area)
  })
  await act(async () => {
    pasteFiles(area, [new File(["hello"], "big.bin", { type: "application/octet-stream" })])
  })
  assert.equal(reads.length, 1, "file read started")

  // Press Enter immediately while FileReader is still in flight.
  await act(async () => { pressEnter(area) })
  assert.equal(submitRequests(shell.kernel).length, 0, "must not send text without its file")
  assert.equal(area.value, "", "composer clears immediately so follow-up typing stays separate")
  assert.equal(sendButtonOf(shell)?.getAttribute("aria-busy"), "true", "send button reports busy while waiting for file read")
  assert.ok(shell.doc.querySelector("[data-prompt-bar] [role='status']") === null, "no new status notice while waiting")

  // A second Enter on the empty composer must not send twice.
  await act(async () => { pressEnter(area) })

  // Typing after Enter stays as the next message and is NOT merged into the first send.
  await act(async () => {
    area.value = "second message later"
    fireEvent.input(area)
  })

  // Finish reading the file.
  await act(async () => { reads[0]!.succeed("data:application/octet-stream;base64,aGVsbG8=") })
  await settle()

  const sent = submitRequests(shell.kernel)
  assert.equal(sent.length, 1, "Enter counts: sends exactly once when file read finishes")
  assert.equal(sent[0]!.prompt, "first with file")
  assert.equal(sent[0]!.target_agent_id, "agent-1")
  assert.deepEqual(sent[0]!.attachments?.map(a => a.filename), ["big.bin"])
  assert.equal(area.value, "second message later", "text typed after Enter remains untouched for the next message")
  assert.equal(sendButtonOf(shell)?.getAttribute("aria-busy"), null, "busy clears after send")
})

test("row 3026: clicking Send while a file-only picker attachment is reading queues and sends once with the file", async t => {
  const shell = await mount(t)
  shell.kernel.startedPromptId = "p-1"
  const reads = installControlledFileReader(t)
  await act(async () => { shell.kernel.setStatus({ state: "ready", protocol: 1051 }) })
  await shell.openRoom()
  await settle()

  const picker = shell.doc.querySelector<HTMLInputElement>("[data-prompt-bar] input[type=file]")!
  await act(async () => {
    fireEvent.change(picker, { target: { files: [new File(["data"], "picked.pdf", { type: "application/pdf" })] } })
  })
  assert.equal(reads.length, 1)

  const button = sendButtonOf(shell)!
  assert.equal(button.disabled, false, "Send button must stay enabled for a file-only read in progress")
  await act(async () => { button.click() })
  assert.equal(submitRequests(shell.kernel).length, 0)
  assert.equal(sendButtonOf(shell)?.getAttribute("aria-busy"), "true")

  await act(async () => { reads[0]!.succeed("data:application/pdf;base64,ZGF0YQ==") })
  await settle()

  const sent = submitRequests(shell.kernel)
  assert.equal(sent.length, 1)
  assert.equal(sent[0]!.prompt, "")
  assert.deepEqual(sent[0]!.attachments?.map(a => a.filename), ["picked.pdf"])
})

test("row 3026: moving to another agent while reading still delivers to the recipient that stood at Enter", async t => {
  const kernel = new FakeKernel(id("k1"))
  kernel.startedPromptId = "p-1"
  kernel.moreAgents = ["agent-2"]
  const shell = await mount(t, { kernels: [kernel] })
  const reads = installControlledFileReader(t)
  await act(async () => { kernel.setStatus({ state: "ready", protocol: 1051 }) })
  await shell.openRoom()
  await settle()

  const area = inputOf(shell)
  await act(async () => {
    fireEvent.focus(area)
    area.value = "for agent 1 only"
    fireEvent.input(area)
    pasteFiles(area, [new File(["x"], "a1.txt", { type: "text/plain" })])
  })
  assert.equal(reads.length, 1)
  await act(async () => { pressEnter(area) })

  // Switch focus to agent-2 before the read completes.
  const panes = [...shell.doc.querySelectorAll<HTMLElement>("[data-room-pane]")]
  assert.ok(panes.length >= 2, "two agent panes visible")
  const pane2Terminal = panes[1]!.querySelector<HTMLElement>(".agent-terminal") ?? panes[1]!
  await act(async () => { fireEvent.focus(pane2Terminal); pane2Terminal.click() })
  await settle()

  await act(async () => { reads[0]!.succeed("data:text/plain;base64,eA==") })
  await settle()

  const sent = submitRequests(kernel)
  assert.equal(sent.length, 1)
  assert.equal(sent[0]!.target_agent_id, "agent-1", "must deliver to the original recipient at Enter")
  assert.equal(sent[0]!.prompt, "for agent 1 only")
  assert.deepEqual(sent[0]!.attachments?.map(a => a.filename), ["a1.txt"])
})

test("row 3026: when reading fails nothing is sent, prior text and attachments stay, and one plain sentence is shown", async t => {
  const shell = await mount(t)
  shell.kernel.startedPromptId = "p-1"
  const reads = installControlledFileReader(t)
  await act(async () => { shell.kernel.setStatus({ state: "ready", protocol: 1051 }) })
  await shell.openRoom()
  await settle()

  const area = inputOf(shell)
  // First attach a small file that succeeds.
  await act(async () => {
    pasteFiles(area, [new File(["ok"], "kept.txt", { type: "text/plain" })])
  })
  await act(async () => { reads[0]!.succeed("data:text/plain;base64,b2s=") })
  await settle()

  await act(async () => {
    fireEvent.focus(area)
    area.value = "keep my text"
    fireEvent.input(area)
    pasteFiles(area, [new File(["bad"], "broken.bin", { type: "application/octet-stream" })])
  })
  assert.equal(reads.length, 2)
  await act(async () => { pressEnter(area) })

  await act(async () => { reads[1]!.fail() })
  await settle()

  assert.equal(submitRequests(shell.kernel).length, 0, "must send nothing when file read fails")
  assert.equal(area.value, "keep my text", "typed text must be restored")
  assert.match(shell.doc.querySelector("[data-prompt-bar]")?.textContent ?? "", /kept\.txt/, "prior attachment must stay")
  assert.match(shell.doc.body.textContent ?? "", /Could not read broken\.bin\. Select it again\./, "must show one plain sentence")
})

test("row 3026: drag-and-drop and screenshot capture + immediate Enter send once with the attachment", async t => {
  let mountedCapture: CaptureDeps | null = null
  const shell = await mount(t, {
    promptCapture: {
      mount: deps => { mountedCapture = deps; return () => { mountedCapture = null } },
      start: () => false,
      edit: async () => {},
      original: originalImage,
    },
  })
  shell.kernel.startedPromptId = "p-1"
  const reads = installControlledFileReader(t)
  await act(async () => { shell.kernel.setStatus({ state: "ready", protocol: 1051 }) })
  await shell.openRoom()
  await settle()

  // 1) Drag-and-drop directly onto the Prompt bar + immediate Enter in the same turn.
  const bar = shell.doc.querySelector<HTMLElement>("[data-prompt-bar]")!
  const area = inputOf(shell)
  const dropEvent = new shell.doc.defaultView!.Event("drop", { bubbles: true, cancelable: true })
  Object.defineProperty(dropEvent, "dataTransfer", {
    value: { types: ["Files"], files: [new File(["drop"], "dropped.txt", { type: "text/plain" })] },
  })
  await act(async () => {
    bar.dispatchEvent(dropEvent)
    pressEnter(area)
  })
  assert.equal(reads.length, 1, "drop starts reading immediately")
  await act(async () => { reads[0]!.succeed("data:text/plain;base64,ZHJvcA==") })
  await settle()

  let sent = submitRequests(shell.kernel)
  assert.equal(sent.length, 1)
  assert.deepEqual(sent[0]!.attachments?.map(a => a.filename), ["dropped.txt"])

  // 2) Screenshot capture begin + immediate Enter BEFORE finish() runs.
  const capture = mountedCapture as CaptureDeps | null
  assert.ok(capture?.begin)
  const pending = capture.begin({ width: 200, height: 100 }, () => {})
  await act(async () => {
    area.value = "see screenshot"
    fireEvent.input(area)
    pressEnter(area)
  })
  assert.equal(area.value, "", "composer clears on Enter while capture is pending")

  const png = new File([new Uint8Array([137, 80, 78, 71])], "shot.png", { type: "image/png" })
  const finishPromise = pending.finish(png, "chariox-terminal://screenshot/1", () => {})
  await settle(2)
  assert.equal(reads.length, 2)
  await act(async () => {
    reads[1]!.succeed("data:image/png;base64,iVBORw0KGgo=")
    await finishPromise
  })
  await settle()

  sent = submitRequests(shell.kernel)
  assert.equal(sent.length, 2)
  assert.equal(sent[1]!.prompt, "see screenshot")
  assert.deepEqual(sent[1]!.attachments?.map(a => a.filename), ["shot.png"])
})

test("row 3026: long text paste followed immediately by Enter sends the full text once without double-sending", async t => {
  const shell = await mount(t)
  shell.kernel.startedPromptId = "p-1"
  await act(async () => { shell.kernel.setStatus({ state: "ready", protocol: 1051 }) })
  await shell.openRoom()
  await settle()

  const area = inputOf(shell)
  const longText = `START-${"lorem ipsum dolor sit amet ".repeat(2500)}END`
  await act(async () => {
    fireEvent.focus(area)
    area.value = longText
    // Dispatch input + two rapid Enters in the SAME synchronous tick before React re-renders.
    fireEvent.input(area)
    pressEnter(area)
    pressEnter(area)
  })
  await settle()

  const sent = submitRequests(shell.kernel)
  assert.equal(sent.length, 1, "must send once even when Enter fires before React commits the paste render")
  assert.equal(sent[0]!.prompt, longText)
  assert.equal(area.value, "")
})

test("row 3026: first-default-assistant ensure path sends once with the file when Enter is pressed while reading", async t => {
  const kernel = new FakeKernel(id("k1"))
  kernel.startedPromptId = "p-1"
  const shell = await mount(t, { kernels: [kernel] })
  const reads = installControlledFileReader(t)
  await act(async () => { kernel.setStatus({ state: "ready", protocol: 1051 }) })
  await settle()

  const bar = shell.doc.querySelector<HTMLElement>("[data-prompt-bar]")!
  const area = inputOf(shell)
  assert.equal(bar.dataset.composerRecipient, "initial:k1", "starts on first default assistant")

  await act(async () => {
    fireEvent.focus(area)
    area.value = "hello assistant"
    fireEvent.input(area)
    pasteFiles(area, [new File(["doc"], "brief.md", { type: "text/markdown" })])
  })
  assert.equal(reads.length, 1)
  await act(async () => { pressEnter(area) })
  assert.equal(area.value, "")

  await act(async () => { reads[0]!.succeed("data:text/markdown;base64,ZG9j") })
  await settle(8)

  const sent = submitRequests(kernel)
  assert.equal(sent.length, 1, "assistant receives the prompt once file read finishes")
  assert.equal(sent[0]!.prompt, "hello assistant")
  assert.deepEqual(sent[0]!.attachments?.map(a => a.filename), ["brief.md"])
})

test("row 3026: New Room creation finishing while attachment is still reading sends the first prompt once reading ends", async t => {
  const kernel = new FakeKernel(id("k1"))
  kernel.startedPromptId = "p-1"
  let releaseCreate!: () => void
  kernel.createGate = new Promise<void>(resolve => { releaseCreate = resolve })
  const shell = await mount(t, { kernels: [kernel] })
  const reads = installControlledFileReader(t)
  // Protocol 1040 has no initial assistant fallback so desktop Enter starts a New Room.
  await act(async () => { kernel.setStatus({ state: "ready", protocol: 1040 }) })
  await settle()

  const area = inputOf(shell)
  await act(async () => {
    fireEvent.focus(area)
    area.value = "start room with file"
    fireEvent.input(area)
    pasteFiles(area, [new File(["spec"], "spec.txt", { type: "text/plain" })])
  })
  assert.equal(reads.length, 1)
  await act(async () => { pressEnter(area) })
  await settle(2)

  // If creation was started or queued, finish read and release room creation.
  await act(async () => {
    releaseCreate()
    reads[0]!.succeed("data:text/plain;base64,c3BlYw==")
  })
  await settle(8)

  const sent = submitRequests(kernel)
  assert.equal(sent.length, 1, "new room receives the first prompt with its attachment")
  assert.equal(sent[0]!.prompt, "start room with file")
  assert.deepEqual(sent[0]!.attachments?.map(a => a.filename), ["spec.txt"])
})

test("row 3026: Undo of a deleted agent while reading lets the queued send complete; staying deleted restores instead of sending", async t => {
  const kernel = new FakeKernel(id("k1"))
  kernel.startedPromptId = "p-1"
  const shell = await mount(t, { kernels: [kernel] })
  const reads = installControlledFileReader(t)
  await act(async () => { kernel.setStatus({ state: "ready", protocol: 1051 }) })
  await shell.openRoom()
  await settle()

  const area = inputOf(shell)
  // Case A: delete + Undo before FileReader finishes -> sends normally.
  await act(async () => {
    fireEvent.focus(area)
    area.value = "after undo"
    fireEvent.input(area)
    pasteFiles(area, [new File(["u"], "undo.txt", { type: "text/plain" })])
  })
  await act(async () => { pressEnter(area) })
  await act(async () => {
    shell.navigator.prompts.deleteAgentWithUndo({ kernelId: kernel.kernelId, sessionId: "room-1", agentId: "agent-1" })
  })
  await act(async () => {
    shell.navigator.prompts.undoDelete({ kernelId: kernel.kernelId, sessionId: "room-1", agentId: "agent-1" })
  })
  await act(async () => { reads[0]!.succeed("data:text/plain;base64,dQ==") })
  await settle()

  let sent = submitRequests(kernel)
  assert.equal(sent.length, 1)
  assert.equal(sent[0]!.prompt, "after undo")
  assert.deepEqual(sent[0]!.attachments?.map(a => a.filename), ["undo.txt"])

  // Case B: delete WITHOUT Undo when FileReader finishes -> must NOT send; restores draft with attachment.
  await act(async () => {
    fireEvent.focus(area)
    area.value = "do not send deleted"
    fireEvent.input(area)
    pasteFiles(area, [new File(["d"], "stay.txt", { type: "text/plain" })])
  })
  await act(async () => { pressEnter(area) })
  await act(async () => {
    shell.navigator.prompts.deleteAgentWithUndo({ kernelId: kernel.kernelId, sessionId: "room-1", agentId: "agent-1" })
  })
  await act(async () => { reads[1]!.succeed("data:text/plain;base64,ZA==") })
  await settle()

  sent = submitRequests(kernel)
  assert.equal(sent.length, 1, "must not submit to a pending-deleted agent")
  // Undo now brings focus back with the restored draft + attachment.
  await act(async () => {
    shell.navigator.prompts.undoDelete({ kernelId: kernel.kernelId, sessionId: "room-1", agentId: "agent-1" })
  })
  await settle()
  assert.equal(inputOf(shell).value, "do not send deleted", "restored text returns when Undo brings agent back")
  assert.match(shell.doc.querySelector("[data-prompt-bar]")?.textContent ?? "", /stay\.txt/, "read attachment is preserved in restored draft")
})

test("row 3026: reload during reading recovers the Enter'd draft text via holdUnsentPrompt", async t => {
  const storage = memoryStorage()
  const kernel1 = new FakeKernel(id("k1"))
  const shell1 = await mount(t, { kernels: [kernel1], storage })
  const reads = installControlledFileReader(t)
  await act(async () => { kernel1.setStatus({ state: "ready", protocol: 1051 }) })
  await shell1.openRoom()
  await settle()

  const area1 = inputOf(shell1)
  await act(async () => {
    fireEvent.focus(area1)
    area1.value = "survive reload while reading"
    fireEvent.input(area1)
    pasteFiles(area1, [new File(["r"], "reload.bin", { type: "application/octet-stream" })])
  })
  assert.equal(reads.length, 1)
  await act(async () => { pressEnter(area1) })
  assert.equal(area1.value, "")

  // Simulate reload before FileReader finishes: mount a fresh shell sharing the same storage.
  const kernel2 = new FakeKernel(id("k1"))
  const shell2 = await mount(t, { kernels: [kernel2], storage })
  await act(async () => { kernel2.setStatus({ state: "ready", protocol: 1051 }) })
  await shell2.openRoom()
  await settle()

  assert.equal(inputOf(shell2).value, "survive reload while reading", "reload during reading must recover the typed prompt")
  assert.equal(submitRequests(kernel2).length, 0, "reload recovery never auto-dispatches")
})

test("row 3026: existing assistant target sends once with file even after switching away while reading", async t => {
  const kernel = new FakeKernel(id("k1"))
  kernel.startedPromptId = "p-1"
  kernel.assistants = [{
    assistant_id: "asst-1",
    name: "Chief",
    provider: "codex",
    model: "demo-model",
    is_default: true,
    default_since_ms: 1_797_240_000_000,
    thread: { session_id: "asst-session-1", agent_id: "asst-agent-1" },
    created_at_ms: 1_797_240_000_000,
  }]
  const shell = await mount(t, { kernels: [kernel] })
  const reads = installControlledFileReader(t)
  await act(async () => { kernel.setStatus({ state: "ready", protocol: 1051 }) })
  await settle()

  const area = inputOf(shell)
  await act(async () => {
    fireEvent.focus(area)
    area.value = "assistant note"
    fireEvent.input(area)
    pasteFiles(area, [new File(["memo"], "memo.txt", { type: "text/plain" })])
  })
  assert.equal(reads.length, 1)
  await act(async () => { pressEnter(area) })
  assert.equal(area.value, "")

  // Switch to Room 1 before FileReader finishes.
  await shell.openRoom()
  await settle(2)

  await act(async () => { reads[0]!.succeed("data:text/plain;base64,bWVtbw==") })
  await settle()

  const sent = submitRequests(kernel)
  assert.equal(sent.length, 1)
  assert.equal(sent[0]!.session_id, "asst-session-1")
  assert.equal(sent[0]!.target_agent_id, "asst-agent-1")
  assert.equal(sent[0]!.prompt, "assistant note")
  assert.deepEqual(sent[0]!.attachments?.map(a => a.filename), ["memo.txt"])
})

test("row 3026: workflow node target sends once with file when Enter is pressed while reading", async t => {
  ;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true
  const reads = installControlledFileReader(t)
  const kernelId = "k1" as KernelId
  const submitted: Array<{ target: unknown; prompt: string; attachments: readonly { filename?: string | null }[] }> = []
  const emptyArr = { get: () => [] as const, subscribe: () => () => {} }
  const emptyMap = { get: () => new Map(), subscribe: () => () => {} }
  const navigator = {
    directoryPhase: { get: () => ({ state: "ready" as const }), subscribe: () => () => {} },
    kernels: {
      get: () => ({
        order: [kernelId],
        byId: {
          [kernelId]: { id: kernelId, name: "studio", listed: true, connectivity: { state: "connected" }, link: { state: "ready", protocol: 1100 } },
        },
      }),
      subscribe: () => () => {},
    },
    rooms: {
      get: () => ({ byKernel: { [kernelId]: { phase: { state: "ready" }, rooms: [{ id: "room-1", title: "launch" }] } } }),
      subscribe: () => () => {},
    },
    agents: {
      get: () => ({ [kernelId]: { "room-1": [{ id: "agent-1", name: "runner" }] } }),
      subscribe: () => () => {},
    },
    launch: { get: () => ({ byKernel: {} }), subscribe: () => () => {} },
    stops: { turns: emptyArr, ends: emptyArr, stop: async () => {} },
    prompts: {
      workflowNodes: async () => [{ id: "node-1", name: "Step 1", agentId: "agent-1" }],
      submit: async (target: unknown, prompt: string, attachments: readonly { filename?: string | null }[], dispatched?: () => void) => {
        dispatched?.()
        submitted.push({ target, prompt, attachments })
      },
      configuration: async () => null,
      configurationSnapshot: () => null,
      withPendingSettings: (_a: unknown, c: unknown) => c,
      pending: emptyArr,
      pendingDeletes: emptyArr,
      failures: emptyArr,
      settingRefusals: emptyArr,
      queueChanges: emptyArr,
      configurationChanges: { get: () => null, subscribe: () => () => {} },
      pendingSettings: emptyMap,
      afterTurn: emptyMap,
      removedNow: () => false,
      dismissFailure: () => {},
      fail: () => {},
    },
    usage: { get: () => null, subscribe: () => () => {} },
    requestKernel: async () => ({}),
    watchKernelResource: () => () => {},
  } as unknown as Navigator

  const state: ShellState = openWindow(initialShellState(), {
    id: "tab-wf",
    kind: "workflow",
    title: "daily_brief",
    kernel: kernelId,
    roomId: "room-1",
    workflowId: "wf-1",
    selectedNodeId: "node-1",
  })
  const store = createDataStore({ principal: "person-1", persistence: null })
  const container = document.createElement("div")
  container.className = "shell"
  document.body.append(container)
  const root = createRoot(container)
  const values = new Map<string, string>()
  const storage: ClientStorage = {
    read: key => (values.has(key.name) ? key.parse(values.get(key.name)!) : undefined),
    write: (key, value) => { values.set(key.name, key.serialize(value)); return { saved: true } },
  }
  t.after(async () => {
    await act(async () => { root.unmount() })
    container.remove()
  })

  await act(async () => {
    root.render(
      <DataProvider store={store}>
        <SelectedMachineContext.Provider value={{ kernel: null, select: () => {} }}>
          <PromptBar
            exposed={false}
            navigator={navigator}
            state={state}
            storage={storage}
            principal="person-1"
            shellPerson={{ current: { picks: 0, acting: false } }}
            openRoom={async () => {}}
            notify={() => {}}
            openAccounts={() => {}}
            openDictationSettings={() => {}}
            creation={{ begin: () => {}, progress: () => {}, finish: () => {}, fail: () => {}, cancel: () => {} } as never}
            dictationRecorder={undefined}
            capture={undefined}
            notes={undefined}
            request={null}
          />
        </SelectedMachineContext.Provider>
      </DataProvider>,
    )
  })
  await settle(2)

  const area = container.querySelector<HTMLTextAreaElement>("[data-prompt-input]")!
  await act(async () => {
    fireEvent.focus(area)
    area.value = "run step 1"
    fireEvent.input(area)
    pasteFiles(area, [new File(["cfg"], "config.json", { type: "application/json" })])
  })
  assert.equal(reads.length, 1)
  await act(async () => { pressEnter(area) })
  assert.equal(area.value, "")

  await act(async () => { reads[0]!.succeed("data:application/json;base64,Y2Zn") })
  await settle()

  assert.equal(submitted.length, 1)
  assert.equal(submitted[0]!.prompt, "run step 1")
  assert.deepEqual(submitted[0]!.attachments.map(a => a.filename), ["config.json"])
})

test("row 3026: a second message sent while the first file is still reading queues strictly behind the first message", async t => {
  const shell = await mount(t)
  shell.kernel.startedPromptId = "p-1"
  const reads = installControlledFileReader(t)
  await act(async () => { shell.kernel.setStatus({ state: "ready", protocol: 1051 }) })
  await shell.openRoom()
  await settle()

  const area = inputOf(shell)
  await act(async () => {
    fireEvent.focus(area)
    area.value = "msg 1 with file"
    fireEvent.input(area)
    pasteFiles(area, [new File(["one"], "one.bin", { type: "application/octet-stream" })])
  })
  await act(async () => { pressEnter(area) })

  // Type AND send message 2 while message 1's file is still reading.
  await act(async () => {
    area.value = "msg 2 plain"
    fireEvent.input(area)
    pressEnter(area)
  })
  await settle(2)
  assert.equal(submitRequests(shell.kernel).length, 0, "msg 2 must wait behind msg 1 in sends order")

  // Finish reading message 1's file -> msg 1 leaves first, then msg 2.
  await act(async () => { reads[0]!.succeed("data:application/octet-stream;base64,b25l") })
  await settle()

  const sent = submitRequests(shell.kernel)
  assert.equal(sent.length, 2)
  assert.equal(sent[0]!.prompt, "msg 1 with file")
  assert.deepEqual(sent[0]!.attachments?.map(a => a.filename), ["one.bin"])
  assert.equal(sent[1]!.prompt, "msg 2 plain")
  assert.deepEqual(sent[1]!.attachments ?? [], [])
})

test("row 3026: New Room dialog Create Room while reading hands off through creatingRoom and sends once reading ends", async t => {
  const kernel = new FakeKernel(id("k1"))
  kernel.startedPromptId = "p-1"
  const shell = await mount(t, { kernels: [kernel] })
  const reads = installControlledFileReader(t)
  await act(async () => { kernel.setStatus({ state: "ready", protocol: 1040 }) })
  await settle()

  // Open the New Room dialog via the New Room prompt settings button, type + attach a file, click Create Room while reading.
  const openBtn = shell.doc.querySelector<HTMLButtonElement>("[data-prompt-bar] [data-action='open-new-room'], [data-prompt-bar] .prompt-settings button")
  if (openBtn) {
    await act(async () => { openBtn.click() })
    await settle(2)
  }
  const area = inputOf(shell)
  await act(async () => {
    fireEvent.focus(area)
    area.value = "dialog room prompt"
    fireEvent.input(area)
    pasteFiles(area, [new File(["d"], "dialog.txt", { type: "text/plain" })])
  })
  assert.equal(reads.length, 1)

  const createBtn = shell.doc.querySelector<HTMLButtonElement>("[data-action='create-room'], .new-room-dialog button[type='submit']")
  if (createBtn && !createBtn.disabled) {
    await act(async () => { createBtn.click() })
  } else {
    await act(async () => { pressEnter(area) })
  }
  await settle(4)
  assert.equal(submitRequests(kernel).length, 0, "must wait for file read even if CreateSession already finished")

  await act(async () => { reads[0]!.succeed("data:text/plain;base64,ZA==") })
  await settle(6)

  const sent = submitRequests(kernel)
  assert.equal(sent.length, 1)
  assert.equal(sent[0]!.prompt, "dialog room prompt")
  assert.deepEqual(sent[0]!.attachments?.map(a => a.filename), ["dialog.txt"])
})

test("row 3026: Enter while reading shows prompt and filename in transcript immediately and hands off in place", async t => {
  const shell = await mount(t)
  shell.kernel.startedPromptId = "p-1"
  const reads = installControlledFileReader(t)
  await act(async () => { shell.kernel.setStatus({ state: "ready", protocol: 1051 }) })
  await shell.openRoom()
  await settle()

  const area = inputOf(shell)
  await act(async () => {
    fireEvent.focus(area)
    area.value = "inspect this 20MB archive"
    fireEvent.input(area)
    pasteFiles(area, [new File(["archive"], "big-20mb.bin", { type: "application/octet-stream" })])
  })
  assert.equal(reads.length, 1)
  await act(async () => { pressEnter(area) })
  await settle(2)

  // Before FileReader finishes, the prompt + filename + "sending…" already stand in the transcript.
  const pendingEl = shell.doc.querySelector<HTMLElement>("[data-pending-prompt]")
  assert.ok(pendingEl, "staged pending prompt must appear in the transcript immediately on Enter while reading")
  const stagedId = pendingEl.getAttribute("data-pending-prompt")
  assert.match(pendingEl.textContent ?? "", /inspect this 20MB archive/)
  assert.match(pendingEl.textContent ?? "", /big-20mb\.bin/)
  assert.match(pendingEl.textContent ?? "", /sending…/)
  assert.equal(submitRequests(shell.kernel).length, 0)

  // Once FileReader finishes, the same pending id hands off cleanly to submit without duplicates.
  await act(async () => { reads[0]!.succeed("data:application/octet-stream;base64,YXJjaGl2ZQ==") })
  await settle(2)

  const sent = submitRequests(shell.kernel)
  assert.equal(sent.length, 1)
  assert.equal(sent[0]!.prompt, "inspect this 20MB archive")
  assert.deepEqual(sent[0]!.attachments?.map(a => a.filename), ["big-20mb.bin"])
  const pendingRows = shell.navigator.prompts.pending.get()
  assert.ok(pendingRows.length <= 1, "must never duplicate the pending row on hand-off")
  if (pendingRows.length === 1) assert.equal(pendingRows[0]!.id, stagedId, "submit reuses staged pending id in place")
})

test("row 3026: read failure or storage quota refusal clears staged pending row and restores draft", async t => {
  let blockAllWrites = false
  const baseStorage = memoryStorage()
  const storage: ReturnType<typeof memoryStorage> = {
    ...baseStorage,
    write: (key, value) => {
      if (blockAllWrites) return { saved: false, reason: "QuotaExceededError" }
      return baseStorage.write(key, value)
    },
  }
  const kernel = new FakeKernel(id("k1"))
  const shell = await mount(t, { kernels: [kernel], storage })
  const reads = installControlledFileReader(t)
  await act(async () => { kernel.setStatus({ state: "ready", protocol: 1051 }) })
  await shell.openRoom()
  await settle()

  const area = inputOf(shell)
  // 1) FileReader error clears staged pending row and restores typed text.
  await act(async () => {
    fireEvent.focus(area)
    area.value = "will fail read"
    fireEvent.input(area)
    pasteFiles(area, [new File(["x"], "broken.bin", { type: "application/octet-stream" })])
  })
  await act(async () => { pressEnter(area) })
  await settle(2)
  assert.ok(shell.doc.querySelector("[data-pending-prompt]"), "staged row visible while reading")
  await act(async () => { reads[0]!.fail() })
  await settle(2)
  assert.ok(shell.doc.querySelector("[data-pending-prompt]") === null, "read failure must clear staged pending row")
  assert.equal(inputOf(shell).value, "will fail read")

  // 2) Full storage quota failure on holdUnsentPrompt (even text-only blocked) after FileReader succeeds clears staged pending row and restores draft + attachment.
  await act(async () => {
    area.value = "too big for localStorage"
    fireEvent.input(area)
    pasteFiles(area, [new File(["ABCD"], "huge.bin", { type: "application/octet-stream" })])
  })
  await act(async () => { pressEnter(area) })
  await settle(2)
  assert.ok(shell.doc.querySelector("[data-pending-prompt]"), "staged row visible while reading large file")
  blockAllWrites = true
  await act(async () => { reads[1]!.succeed("data:application/octet-stream;base64,QUJDRA==") })
  await settle(2)
  assert.ok(shell.doc.querySelector("[data-pending-prompt]") === null, "storage refusal must clear staged pending row")
  assert.equal(inputOf(shell).value, "too big for localStorage")
  assert.match(shell.doc.querySelector("[data-prompt-bar]")?.textContent ?? "", /huge\.bin/)
})

test("row 3026: first-assistant ensure refusal while reading restores cleared draft, attachment, and follow-up text", async t => {
  const kernel = new FakeKernel(id("k1"))
  const origSend = kernel.send.bind(kernel)
  kernel.send = (async <T,>(request: Record<string, unknown>): Promise<T> => {
    if ("Assistants" in request && (request.Assistants as { action?: string }).action === "ensure_default") {
      throw new Error("No provider is signed in")
    }
    return origSend<T>(request)
  }) as FakeKernel["send"]
  const shell = await mount(t, { kernels: [kernel] })
  const reads = installControlledFileReader(t)
  await act(async () => { kernel.setStatus({ state: "ready", protocol: 1051 }) })
  await settle(2)

  const area = inputOf(shell)
  await act(async () => {
    fireEvent.focus(area)
    area.value = "first assistant draft"
    fireEvent.input(area)
    pasteFiles(area, [new File(["ok"], "first.txt", { type: "text/plain" })])
  })
  assert.equal(reads.length, 1)
  await act(async () => { pressEnter(area) })
  assert.equal(area.value, "", "composer clears on Enter while reading")
  await act(async () => {
    area.value = "typed after enter"
    fireEvent.input(area)
  })

  await act(async () => { reads[0]!.succeed("data:text/plain;base64,b2s=") })
  await settle(6)

  assert.equal(submitRequests(kernel).length, 0)
  assert.match(inputOf(shell).value, /first assistant draft/)
  assert.match(inputOf(shell).value, /typed after enter/)
  assert.match(shell.doc.querySelector("[data-prompt-bar]")?.textContent ?? "", /first\.txt/)
})

test("row 3026: first-default-assistant creation while reading preserves follow-up text typed after Enter", async t => {
  const kernel = new FakeKernel(id("k1"))
  kernel.startedPromptId = "p-1"
  const shell = await mount(t, { kernels: [kernel] })
  const reads = installControlledFileReader(t)
  await act(async () => { kernel.setStatus({ state: "ready", protocol: 1051 }) })
  await settle(2)

  const area = inputOf(shell)
  await act(async () => {
    fireEvent.focus(area)
    area.value = "first prompt with file"
    fireEvent.input(area)
    pasteFiles(area, [new File(["hello"], "first-file.txt", { type: "text/plain" })])
  })
  assert.equal(reads.length, 1)
  await act(async () => { pressEnter(area) })
  assert.equal(area.value, "")
  await act(async () => {
    area.value = "follow-up kept after assistant created"
    fireEvent.input(area)
  })

  await act(async () => { reads[0]!.succeed("data:text/plain;base64,aGVsbG8=") })
  await settle(6)

  const sent = submitRequests(kernel)
  assert.equal(sent.length, 1)
  assert.equal(sent[0]!.prompt, "first prompt with file")
  assert.deepEqual(sent[0]!.attachments?.map(a => a.filename), ["first-file.txt"])
  assert.equal(inputOf(shell).value, "follow-up kept after assistant created", "follow-up typed after Enter must hand off to the newly created default assistant")
})

test("row 3026: accepted queued-behind-read send emits immediate continuity clear unless a newer send took over", async t => {
  const shell = await mount(t)
  shell.kernel.startedPromptId = "p-1"
  const reads = installControlledFileReader(t)
  await act(async () => { shell.kernel.setStatus({ state: "ready", protocol: 1051 }) })
  await shell.openRoom()
  await settle()

  const events: Array<{ readonly draftId: string; readonly text: string; readonly attachments: number; readonly immediate: boolean }> = []
  const unsub = subscribePromptDraftChanges((_principal, draftId, draft, immediate) => {
    events.push({ draftId, text: draft.text, attachments: draft.attachments.length, immediate: immediate === true })
  }, () => ({ text: "", attachments: [] }))
  t.after(unsub)

  const area = inputOf(shell)
  await act(async () => {
    fireEvent.focus(area)
    area.value = "clear continuity after read"
    fireEvent.input(area)
    pasteFiles(area, [new File(["c"], "clear.txt", { type: "text/plain" })])
  })
  await act(async () => { pressEnter(area) })
  events.length = 0

  await act(async () => { reads[0]!.succeed("data:text/plain;base64,Yw==") })
  await settle(4)

  const clearEvent = events.find(e => e.immediate && e.text === "" && e.attachments === 0)
  assert.ok(clearEvent, "accepted queued-behind-read send must emit immediate empty continuity clear so reload does not restore sent text")

  // Second case: if a newer send already took over `sends.current`, the first send's acceptance must NOT emit an empty clear over it.
  await act(async () => {
    area.value = "first while reading"
    fireEvent.input(area)
    pasteFiles(area, [new File(["1"], "one.txt", { type: "text/plain" })])
  })
  await act(async () => { pressEnter(area) })
  await act(async () => {
    area.value = "second queued behind first"
    fireEvent.input(area)
    pressEnter(area)
  })
  events.length = 0
  let releaseSecondSubmit!: () => void
  const origSend = shell.kernel.send.bind(shell.kernel)
  let submitCount = 0
  shell.kernel.send = (async <T,>(request: Record<string, unknown>): Promise<T> => {
    if ("SubmitPrompt" in request) {
      submitCount += 1
      if (submitCount === 2) await new Promise<void>(resolve => { releaseSecondSubmit = resolve })
    }
    return origSend<T>(request)
  }) as FakeKernel["send"]

  await act(async () => { reads[1]!.succeed("data:text/plain;base64,MQ==") })
  await settle(4)
  assert.equal(submitCount, 2, "second send is now in flight")
  assert.equal(events.some(e => e.immediate && e.text === "" && e.attachments === 0), false, "first send must not emit continuity clear while second send holds sends.current")

  releaseSecondSubmit()
  await settle(4)
  assert.equal(events.some(e => e.immediate && e.text === "" && e.attachments === 0), true, "second send emits immediate continuity clear once accepted")
})

test("row 3026: pending prompt draws the same sent file tile above text from millisecond 0 (no jump)", async t => {
  const shell = await mount(t)
  shell.kernel.startedPromptId = "p-1"
  const reads = installControlledFileReader(t)
  await act(async () => { shell.kernel.setStatus({ state: "ready", protocol: 1051 }) })
  await shell.openRoom()
  await settle()

  const area = inputOf(shell)
  await act(async () => {
    fireEvent.focus(area)
    area.value = "check tile layout"
    fireEvent.input(area)
    pasteFiles(area, [new File([new Uint8Array(1024 * 1024)], "report.txt", { type: "text/plain" })])
  })
  await act(async () => { pressEnter(area) })
  await settle(2)

  const pendingEl = shell.doc.querySelector<HTMLElement>("[data-pending-prompt]")!
  assert.ok(pendingEl, "pending prompt renders immediately")
  const section = pendingEl.querySelector<HTMLElement>(".freeform-user-prompt")!
  const strip = section.querySelector<HTMLElement>('.freeform-attachment-strip[data-context="sent"]')
  assert.ok(strip, "non-image attachment renders inside .freeform-attachment-strip[data-context='sent'] within .freeform-user-prompt")
  const paragraph = section.querySelector("p")!
  assert.ok(Boolean(strip.compareDocumentPosition(paragraph) & Node.DOCUMENT_POSITION_FOLLOWING), "attachment strip must stand above the prompt text")
  assert.equal(strip.querySelector(".freeform-attachment-file")?.textContent, "TXT")
  assert.match(strip.textContent ?? "", /report\.txt/)
  assert.match(strip.textContent ?? "", /1\.0 MB/)
  assert.ok(pendingEl.querySelector("small") === null, "must not draw legacy small inline filename beside text")
  reads[0]!.succeed("data:text/plain;base64,QQ==")
  await settle(2)
})

test("row 3026: very first Assistant prompt while reading is visible on screen from millisecond 0 before ensure resolves", async t => {
  const kernel = new FakeKernel(id("k1"))
  kernel.startedPromptId = "p-1"
  let releaseEnsure!: () => void
  const origSend = kernel.send.bind(kernel)
  kernel.send = (async <T,>(request: Record<string, unknown>): Promise<T> => {
    if ("Assistants" in request && (request.Assistants as { action?: string }).action === "ensure_default") {
      await new Promise<void>(resolve => { releaseEnsure = resolve })
    }
    return origSend<T>(request)
  }) as FakeKernel["send"]
  const shell = await mount(t, { kernels: [kernel] })
  const reads = installControlledFileReader(t)
  await act(async () => { kernel.setStatus({ state: "ready", protocol: 1051 }) })
  await settle(2)

  const area = inputOf(shell)
  await act(async () => {
    fireEvent.focus(area)
    area.value = "first ever assistant message"
    fireEvent.input(area)
    pasteFiles(area, [new File(["hello"], "first.txt", { type: "text/plain" })])
  })
  await act(async () => { pressEnter(area) })
  await settle(1)

  // Before EITHER ensure_default OR FileReader completes, the sent prompt + file tile must already be visible.
  const visiblePending = shell.doc.querySelector<HTMLElement>("[data-pending-prompt]")
  assert.ok(visiblePending, "very first Assistant prompt must be visible from millisecond 0 before ensure or FileReader completes")
  assert.match(visiblePending.textContent ?? "", /first ever assistant message/)
  assert.match(visiblePending.textContent ?? "", /first\.txt/)
  assert.match(visiblePending.textContent ?? "", /sending…/)

  // After FileReader completes, ensure_default is still in flight; the pending prompt must STAY visible until ensure resolves.
  await act(async () => { reads[0]!.succeed("data:text/plain;base64,aGVsbG8=") })
  await settle(4)
  assert.ok(shell.doc.querySelector("[data-pending-prompt]"), "pending prompt stays visible while ensure_default is in flight")
  assert.equal(submitRequests(kernel).length, 0)

  releaseEnsure()
  await settle(6)

  const sent = submitRequests(kernel)
  assert.equal(sent.length, 1)
  assert.equal(sent[0]!.prompt, "first ever assistant message")
  assert.deepEqual(sent[0]!.attachments?.map(a => a.filename), ["first.txt"])
  assert.ok(shell.doc.querySelector("[data-unanchored-pending]") === null, "unanchored preview clears once accepted")
})

test("row 3026: attachment exceeding browser localStorage quota keeps text recovery and still delivers the file to the kernel", async t => {
  const baseStorage = memoryStorage()
  const storage: ReturnType<typeof memoryStorage> = {
    ...baseStorage,
    write: (key, value) => {
      const serialized = key.serialize(value)
      // Simulate Chromium's ~5 MB localStorage quota rejecting an oversized attachment payload while accepting plain text.
      if (serialized.includes("T1ZFUlNJWkVE")) return { saved: false, reason: "QuotaExceededError" }
      return baseStorage.write(key, value)
    },
  }
  const kernel = new FakeKernel(id("k1"))
  kernel.startedPromptId = "p-1"
  const shell = await mount(t, { kernels: [kernel], storage })
  const reads = installControlledFileReader(t)
  await act(async () => { kernel.setStatus({ state: "ready", protocol: 1051 }) })
  await shell.openRoom()
  await settle()

  const area = inputOf(shell)
  await act(async () => {
    fireEvent.focus(area)
    area.value = "send oversized 20mb file"
    fireEvent.input(area)
    pasteFiles(area, [new File(["OVERSIZED"], "archive-20mb.bin", { type: "application/octet-stream" })])
  })
  await act(async () => { pressEnter(area) })
  await act(async () => { reads[0]!.succeed("data:application/octet-stream;base64,T1ZFUlNJWkVE") })
  await settle(4)

  const sent = submitRequests(kernel)
  assert.equal(sent.length, 1, "oversized attachment exceeding localStorage quota must still send to the kernel")
  assert.equal(sent[0]!.prompt, "send oversized 20mb file")
  assert.deepEqual(sent[0]!.attachments?.map(a => a.filename), ["archive-20mb.bin"])
  assert.equal(shell.navigator.prompts.failures.get().length, 0, "no bogus 'Try again' failure card when attachment only exceeded localStorage")
})

test("row 3026: synchronous submit refusal after clearing restores both attachment and visible textarea value", async t => {
  const kernel = new FakeKernel(id("k1"))
  const origSend = kernel.send.bind(kernel)
  kernel.send = (async <T,>(request: Record<string, unknown>): Promise<T> => {
    if ("SubmitPrompt" in request) {
      throw new Error("Prompt and attachments exceed the 12 MiB relay request limit. Attach smaller files or use file.transfer.")
    }
    return origSend<T>(request)
  }) as FakeKernel["send"]
  const shell = await mount(t, { kernels: [kernel] })
  const reads = installControlledFileReader(t)
  await act(async () => { kernel.setStatus({ state: "ready", protocol: 1051 }) })
  await shell.openRoom()
  await settle()

  const area = inputOf(shell)
  await act(async () => {
    fireEvent.focus(area)
    area.value = "keep this text on 12MiB refusal"
    fireEvent.input(area)
    pasteFiles(area, [new File(["big"], "over-limit.bin", { type: "application/octet-stream" })])
  })
  await act(async () => { reads[0]!.succeed("data:application/octet-stream;base64,Ymln") })
  await settle(2)

  // Press Enter after file is already read so deliver() clears textarea.value = "" and submit() rejects in the same batch.
  await act(async () => { pressEnter(area) })
  await settle(2)

  assert.equal(inputOf(shell).value, "keep this text on 12MiB refusal", "visible uncontrolled textarea value must be restored after same-batch submit refusal")
  assert.match(shell.doc.querySelector("[data-prompt-bar]")?.textContent ?? "", /over-limit\.bin/)
})

test("row 3026: oversized attachment refusal shows plain 8 MB wording and never marks the pane header Error", async t => {
  const kernel = new FakeKernel(id("k1"))
  const origSend = kernel.send.bind(kernel)
  kernel.send = (async <T,>(request: Record<string, unknown>): Promise<T> => {
    if ("SubmitPrompt" in request) {
      throw new Error("Prompt and attachments exceed the 12 MiB relay request limit. Attach smaller files or use file.transfer.")
    }
    return origSend<T>(request)
  }) as FakeKernel["send"]
  const shell = await mount(t, { kernels: [kernel] })
  const reads = installControlledFileReader(t)
  await act(async () => { kernel.setStatus({ state: "ready", protocol: 1051 }) })
  await shell.openRoom()
  await settle()

  const area = inputOf(shell)
  await act(async () => {
    fireEvent.focus(area)
    area.value = "too big file"
    fireEvent.input(area)
    pasteFiles(area, [new File(["big"], "video-20mb.bin", { type: "application/octet-stream" })])
  })
  await act(async () => { pressEnter(area) })
  await act(async () => { reads[0]!.succeed("data:application/octet-stream;base64,Ymln") })
  await settle(4)

  const bodyText = shell.doc.body.textContent ?? ""
  assert.match(bodyText, /This file is too large to send with a prompt\. Files up to 8 MB total work\./, "notice uses plain words with 8 MB total limit")
  assert.doesNotMatch(bodyText, /12 MiB|relay request limit|file\.transfer/i, "notice never exposes internal protocol limits or command names")
  const header = shell.doc.querySelector<HTMLElement>(".agent-head")
  assert.ok(header, "agent pane header exists")
  assert.doesNotMatch(header.textContent ?? "", /\bError\b/, "client-side size refusal must not mark a healthy agent header as Error")
  assert.ok(header.querySelector('[data-status="error"]') === null, "agent dot must stay healthy when only the page refused to send")
  assert.equal(inputOf(shell).value, "too big file")
})

test("row 3026: promised 8 MB total fits comfortably inside the real 12 MiB ciphertext limit even across several files", () => {
  const maxCiphertextBytes = 12 * 1024 * 1024
  // 4 files x 2 MiB = 8 MiB (8,388,608 raw bytes > 8,000,000 decimal MB) plus a 64 KB prompt and metadata.
  const twoMiBBase64Len = Math.ceil((2 * 1024 * 1024) / 3) * 4
  const attachments = Array.from({ length: 4 }, (_, index) => ({
    url: `chariox-web-native://prompt/file-${index}.bin`,
    mime: "application/octet-stream",
    filename: `part-${index}-archive.bin`,
    contents_base64: "A".repeat(twoMiBBase64Len),
  }))
  const request = {
    command_id: "cmd-00000000-0000-0000-0000-000000000001",
    request: {
      SubmitPrompt: {
        session_id: "session-1234567890",
        attachment_id: "attach-1234567890",
        target_agent_id: "agent-1234567890",
        prompt: "x".repeat(64 * 1024),
        attachments,
      },
    },
  }
  const ciphertextBytes = new TextEncoder().encode(JSON.stringify(request)).byteLength + 16
  assert.ok(ciphertextBytes <= maxCiphertextBytes, `4 x 2 MiB + 64 KB prompt (${ciphertextBytes} B) must fit inside 12 MiB (${maxCiphertextBytes} B)`)
})
