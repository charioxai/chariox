// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true
import assert from "node:assert/strict"
import test, { type TestContext } from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import { createDataStore, type ClientStorage, type KernelId, type Navigator, type NoteSource, type PersonAssistantRow, type PromptNotesHost, type PromptNotesMount, readPromptDraft, savePromptDraft } from "@chariox/terminal-domain"
import { initialShellState, openWindow, type ShellState } from "@chariox/terminal-os-model"
import { DataProvider } from "./data/data-context.js"
import { PromptBar } from "./prompt-bar.js"
import { NotesOverlay } from "../notes/overlay.js"
import { noteComposer } from "../notes/composer-store.js"
import type { NotesController } from "../notes/controller.js"
import { memoryStorage, mount } from "./shell-test-support.js"
import { SelectedMachineContext } from "./selected-machine.js"

// A note is made and read as a file of the page.
Object.assign(globalThis, { File: window.File, FileReader: window.FileReader })
const kernelId = "k1" as KernelId
const assistant: PersonAssistantRow = { id: "assistant-1", kernel_id: kernelId, name: "Assistant", session_id: "assistant-room", agent_id: "assistant-agent", is_default: true } as unknown as PersonAssistantRow

function workflowState(selectedNodeId: string | null): ShellState {
  const base = initialShellState()
  return openWindow(base, {
    id: "tab-wf",
    kind: "workflow",
    title: "daily_brief",
    kernel: kernelId,
    roomId: "room-1",
    workflowId: "wf-1",
    selectedNodeId,
  })
}

interface Room { readonly phase: "loading" | "ready"; readonly agents: readonly { readonly id: string; readonly name: string; readonly hidden?: boolean }[] | undefined }
const shown: Room = { phase: "ready", agents: [{ id: "agent-1", name: "helperB" }] }
const roomState = () => openWindow(initialShellState(), { id: "tab-room", kind: "room", title: "launch_plan", kernel: kernelId, roomId: "room-1" })

async function render(t: TestContext, { nodeId = null, assistants, state = workflowState(nodeId), room = shown }: { readonly nodeId?: string | null; readonly assistants: readonly PersonAssistantRow[]; readonly state?: ShellState; readonly room?: Room }) {
  const rooms = { byKernel: { [kernelId]: { phase: { state: room.phase }, rooms: room.phase === "ready" ? [{ id: "room-1", title: "launch_plan" }] : [] } } }
  const agents = { [kernelId]: room.agents ? { "room-1": room.agents } : {} }
  const emptyArr = { get: () => [] as const, subscribe: () => () => {} }
  const emptyMap = { get: () => new Map(), subscribe: () => () => {} }
  const navigator = {
    directoryPhase: { get: () => ({ state: "ready" as const }), subscribe: () => () => {} },
    kernels: {
      get: () => ({
        order: [kernelId, "k2"],
        byId: {
          [kernelId]: {
            id: kernelId,
            name: "studio",
            listed: true,
            connectivity: { state: "connected" },
            link: { state: "ready", protocol: 1100 },
          },
          k2: { id: "k2", name: "cedar", listed: true, connectivity: { state: "connected" }, link: { state: "ready", protocol: 1100 } },
        },
      }),
      subscribe: () => () => {},
    },
    rooms: { get: () => rooms, subscribe: () => () => {} },
    agents: { get: () => agents, subscribe: () => () => {} },
    launch: { get: () => ({ byKernel: {} }), subscribe: () => () => {} },
    stops: { turns: emptyArr, ends: emptyArr, stop: async () => {} },
    prompts: {
      workflowNodes: async () => [{ id: "node-1", name: "helperB", agentId: "agent-1" }],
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
      prepare: async () => null,
    },
    usage: { get: () => null, subscribe: () => () => {} },
    requestKernel: async () => ({}),
    watchKernelResource: () => () => {},
  } as unknown as Navigator

  let deps: PromptNotesMount | null = null
  const notes: PromptNotesHost = { mount: mounted => { deps = mounted; return () => {} }, edit: () => {} }
  const store = createDataStore({ principal: "person-1", persistence: null })
  const shell = document.createElement("div")
  shell.className = "shell"
  document.body.append(shell)
  const root = createRoot(shell)
  const storage: ClientStorage = { read: () => undefined, write: () => ({ saved: true }), remove: () => {} } as unknown as ClientStorage
  t.after(async () => {
    await act(async () => { root.unmount() })
    shell.remove()
  })

  await act(async () => {
    root.render(
      <DataProvider store={store}>
        <SelectedMachineContext.Provider value={{ kernel: null, select: () => {} }}>
          <PromptBar
            exposed={false}
            assistants={assistants}
            navigator={navigator}
            state={state}
            storage={storage}
            principal="person-1"
            shellPerson={{ current: { picks: 0, acting: false } }}
            openRoom={async () => {}}
            notify={() => {}}
            openDictationSettings={() => {}}
            openAccounts={() => {}}
            creation={{ begin: () => {}, progress: () => {}, finish: () => {}, fail: () => {}, cancel: () => {} } as never}
            dictationRecorder={undefined}
            capture={undefined}
            notes={notes}
            request={null}
          />
        </SelectedMachineContext.Provider>
      </DataProvider>,
    )
  })
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 20)) })
  const input = shell.querySelector<HTMLTextAreaElement>("[data-prompt-input]")
  assert.ok(input, "PromptBar renders textarea")
  return { shell, input, notes: deps! as PromptNotesMount }
}

const note = { quote: "Execution history", comment: "Why is this empty?", source: { kind: "panel" as const } }

test("row 3404: a note in a workflow without a chosen step says it goes to the machine's assistant, and is sent there", async t => {
  let deps: PromptNotesMount | null = null
  const shell = await mount(t, {
    shell: openWindow(initialShellState(), { id: "", kind: "workflow", title: "Review", kernel: "k1", roomId: "room-1", workflowId: "w1" }),
    promptNotes: { mount: mounted => { deps = mounted; return () => {} }, edit: () => {} },
    beforeStart: ({ kernel }) => {
      kernel.assistants = [{ assistant_id: "asst-1", name: "Helper", provider: "claude", model: "claude-sonnet-4-6", is_default: true, default_since_ms: 1, thread: { session_id: "hidden-1", agent_id: "helper-agent" }, created_at_ms: 1, activity: "idle" }]
    },
  })
  const pageFile = globalThis.File
  Object.assign(globalThis, { File: shell.doc.defaultView!.File })
  t.after(async () => { Object.assign(globalThis, { File: pageFile }) })
  const settle = () => act(async () => { await new Promise(resolve => setTimeout(resolve, 120)) })
  const input = () => shell.doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")!
  shell.kernel.startedPromptId = "prompt-1"
  await act(async () => { shell.kernel.setStatus({ state: "ready", protocol: 1041 }) })
  await settle()
  const notes = deps! as PromptNotesMount
  assert.match(input().placeholder, /Select a node of the Workflow/, "the prompt itself has nobody to send to")
  assert.equal(notes.recipient?.(), "No step is chosen. This note goes to Helper on studio.")
  await act(async () => { await notes.attach(note) })
  await settle()
  assert.equal(shell.doc.querySelectorAll("[data-attachment-tile][data-kind='note']").length, 1, "the note is in the prompt")
  assert.equal(input().placeholder, "Ask Helper…", "the prompt shows who gets it")
  assert.equal(notes.recipient?.(), null)
  await shell.click('[data-action="send-prompt"]')
  await settle()
  const sent = shell.kernel.requests.filter(request => "SubmitPrompt" in request)
  assert.equal(sent.length, 1)
  assert.match(JSON.stringify(sent[0]), /helper-agent/)
})

test("row 3404: the words and files already in the prompt go along with the note", async t => {
  let deps: PromptNotesMount | null = null
  const storage = memoryStorage()
  savePromptDraft(storage, "person-1", "none", { text: "Compare it with last week", attachments: [{ url: "data:text/plain;base64,YXBwbGVz", filename: "apples.txt", mime: "text/plain" }] })
  const shell = await mount(t, {
    storage,
    shell: openWindow(initialShellState(), { id: "", kind: "workflow", title: "Review", kernel: "k1", roomId: "room-1", workflowId: "w1" }),
    promptNotes: { mount: mounted => { deps = mounted; return () => {} }, edit: () => {} },
    beforeStart: ({ kernel }) => {
      kernel.assistants = [{ assistant_id: "asst-1", name: "Helper", provider: "claude", model: "claude-sonnet-4-6", is_default: true, default_since_ms: 1, thread: { session_id: "hidden-1", agent_id: "helper-agent" }, created_at_ms: 1, activity: "idle" }]
    },
  })
  const pageFile = globalThis.File
  Object.assign(globalThis, { File: shell.doc.defaultView!.File })
  t.after(async () => { Object.assign(globalThis, { File: pageFile }) })
  const settle = () => act(async () => { await new Promise(resolve => setTimeout(resolve, 120)) })
  const input = () => shell.doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")!
  shell.kernel.startedPromptId = "prompt-1"
  await act(async () => { shell.kernel.setStatus({ state: "ready", protocol: 1041 }) })
  await settle()
  assert.equal(input().value, "Compare it with last week")
  await act(async () => { await deps!.attach(note) })
  await settle()
  assert.equal(input().placeholder, "Ask Helper…")
  assert.equal(input().value, "Compare it with last week", "the words stay in the prompt")
  assert.equal(shell.doc.querySelectorAll("[data-attachment-tile]").length, 2, "the file stays beside the note")
  await shell.click('[data-action="send-prompt"]')
  await settle()
  const sent = shell.kernel.requests.filter(request => "SubmitPrompt" in request)
  assert.equal(sent.length, 1)
  assert.match(JSON.stringify(sent[0]), /helper-agent/)
  assert.match(JSON.stringify(sent[0]), /Compare it with last week/)
  assert.match(JSON.stringify(sent[0]), /apples\.txt/)
  assert.deepEqual(readPromptDraft(storage, "person-1", "none"), { text: "", attachments: [] }, "nothing stays behind for the next place without an agent")
})

test("row 3404: the line names the assistant's own machine, not the workflow's", async t => {
  const { notes } = await render(t, { assistants: [{ ...assistant, name: "Helper", kernel_id: "k2" as KernelId }] })
  assert.equal(notes.recipient?.(), "No step is chosen. This note goes to Helper on cedar.")
})

test("row 3404: nobody can receive a note in a workflow without a step and without an assistant", async t => {
  const { shell, notes } = await render(t, { assistants: [] })
  assert.equal(notes.nobody?.(), true)
  await act(async () => { await assert.rejects(notes.attach(note), /Choose a step/) })
  assert.equal(shell.querySelectorAll("[data-attachment-tile][data-kind='note']").length, 0, "no note is left in a prompt that belongs to nobody")
})

test("row 3404: nobody can receive a note while a Room loads or hides its agents", async t => {
  for (const room of [{ phase: "loading", agents: undefined }, { phase: "ready", agents: [{ id: "agent-1", name: "helperB", hidden: true }, { id: "agent-2", name: "helperC", hidden: true }] }] satisfies Room[]) {
    const { shell, notes } = await render(t, { assistants: [], state: roomState(), room })
    assert.equal(notes.nobody?.(), true, room.phase)
    await act(async () => { await assert.rejects(notes.attach(note), /Nobody can receive this note now/) })
    assert.equal(shell.querySelectorAll("[data-attachment-tile][data-kind='note']").length, 0, room.phase)
  }
})

test("row 3404: the overlay hears when a loading Room has its agent, and the note goes there", async t => {
  let deps: PromptNotesMount | null = null, told = 0
  const shell = await mount(t, {
    shell: openWindow(initialShellState(), { id: "", kind: "room", title: "Release", kernel: "k1", roomId: "room-1" }),
    promptNotes: { mount: mounted => { deps = mounted; return () => {} }, edit: () => {} },
  })
  const pageFile = globalThis.File
  Object.assign(globalThis, { File: shell.doc.defaultView!.File })
  t.after(async () => { Object.assign(globalThis, { File: pageFile }) })
  const settle = () => act(async () => { await new Promise(resolve => setTimeout(resolve, 120)) })
  await settle()
  const notes = deps! as PromptNotesMount, stop = notes.onTarget!(() => { told++ })
  assert.equal(notes.nobody?.(), true, "the Room is not there yet")
  await act(async () => { shell.kernel.setStatus({ state: "ready", protocol: 1041 }) })
  await settle()
  assert.equal(notes.nobody?.(), false)
  assert.ok(told > 0, "the overlay hears that somebody is there now")
  assert.ok(notes.shownName?.(), "and can say who")
  await act(async () => { await notes.attach(note) })
  await settle()
  assert.equal(shell.doc.querySelectorAll("[data-attachment-tile][data-kind='note']").length, 1, "the note is in the prompt that is shown")
  stop()
})

test("row 3404: the words being written stay when who gets the note changes or goes away, and the line says so", async t => {
  Object.assign(globalThis, { innerWidth: 1440, innerHeight: 900, addEventListener: window.addEventListener.bind(window), removeEventListener: window.removeEventListener.bind(window) })
  const frozen = { quote: "Execution history", source: { kind: "panel" as const }, box: null }
  const listeners = new Set<() => void>()
  const controller = { selection: { box_css: null } as object | null, composing: false, error: null, subscribe: (listener: () => void) => { listeners.add(listener); return () => { listeners.delete(listener) } }, compose: async () => { controller.composing = true }, frozen: () => controller.composing ? frozen : null, cancel: () => { controller.composing = false } }
  let line: string | null = null, binding = "helperB", shownName = "helperB", nobody = false, changed = () => {}
  const sent: string[] = []
  const host = document.createElement("div"), root = createRoot(host)
  document.body.append(host)
  t.after(async () => { await act(async () => { noteComposer.close(); root.unmount() }); host.remove() })
  await act(async () => { root.render(<NotesOverlay controller={controller as unknown as NotesController} surface={() => ({ window: { kind: "panel", window_id: "w" }, page: { width: 10, height: 10 }, rendered: null }) as never}
    attach={async given => { if (nobody) throw new Error("Nobody can receive this note now."); sent.push(given.comment) }} recipient={() => line} nobody={() => nobody} binding={() => binding} shownName={() => shownName} onTarget={listener => { changed = listener; return () => {} }} />) })
  await act(async () => { host.querySelector<HTMLButtonElement>(".notes-bubble")!.click() })
  const field = () => host.querySelector<HTMLTextAreaElement>("textarea")
  const says = () => host.querySelector("[data-note-recipient]")?.textContent ?? null
  const press = (key: string) => act(async () => { field()!.dispatchEvent(new window.KeyboardEvent("keydown", { key, bubbles: true })); await new Promise(resolve => setTimeout(resolve, 10)) })
  assert.equal(says(), null, "the prompt already shows who gets it")
  await act(async () => { Object.getOwnPropertyDescriptor(window.HTMLTextAreaElement.prototype, "value")!.set!.call(field(), "Why is this empty?"); field()!.dispatchEvent(new window.Event("input", { bubbles: true })) })
  // What the controller does when its target changes: the marked text is retired.
  const move = (next: () => void) => act(async () => { next(); controller.composing = false; controller.selection = null; for (const listener of [...listeners]) listener(); changed() })
  await move(() => { nobody = true; binding = "none" })
  assert.equal(field()?.value, "Why is this empty?", "the receiver went away: the words stay")
  assert.equal(says(), "Nobody can receive this note now. Your words are kept.")
  await press("Enter")
  assert.equal(field()?.value, "Why is this empty?", "a send that nobody can take keeps them too")
  assert.deepEqual(sent, [])
  await move(() => { nobody = false; binding = "assistant"; shownName = "Helper" })
  assert.equal(says(), "This note now goes to Helper.")
  await move(() => { line = "No step is chosen. This note goes to Helper on studio." })
  assert.equal(says(), line)
  assert.equal(field()?.value, "Why is this empty?")
  await press("Enter")
  assert.deepEqual(sent, ["Why is this empty?"])
  assert.equal(field(), null, "sent, the field closes")
})

/** The note field over a marked text, with who can receive it, what is marked and where it stands in the hands of the test. */
async function noteField(t: TestContext) {
  Object.assign(globalThis, { innerWidth: 1440, innerHeight: 900, addEventListener: window.addEventListener.bind(window), removeEventListener: window.removeEventListener.bind(window) })
  const listeners = new Set<() => void>(), sent: string[] = []
  const now = { nobody: false, quote: "", source: { kind: "panel" } as NoteSource }
  const controller = { selection: null as object | null, composing: false, error: null, subscribe: (listener: () => void) => { listeners.add(listener); return () => { listeners.delete(listener) } }, compose: async () => { controller.composing = true }, frozen: () => controller.composing ? { quote: now.quote, source: now.source, box: null } : null, cancel: () => { controller.composing = false; controller.selection = null } }
  const host = document.createElement("div"), root = createRoot(host)
  document.body.append(host)
  t.after(async () => { await act(async () => { noteComposer.close(); noteComposer.unsent.clear(); root.unmount() }); host.remove() })
  await act(async () => { root.render(<NotesOverlay controller={controller as unknown as NotesController} surface={() => ({ window: { kind: "panel", window_id: "w" }, page: { width: 10, height: 10 }, rendered: null }) as never}
    attach={async given => { if (now.nobody) throw new Error("Nobody can receive this note now."); sent.push(given.comment) }} nobody={() => now.nobody} binding={() => "agent"} />) })
  const field = () => host.querySelector<HTMLTextAreaElement>("textarea")
  const open = async (marked: string) => {
    now.quote = marked
    await act(async () => { controller.selection = { box_css: null }; for (const listener of [...listeners]) listener() })
    await act(async () => { host.querySelector<HTMLButtonElement>(".notes-bubble")!.click() })
    return field()!.value
  }
  const type = (words: string) => act(async () => { Object.getOwnPropertyDescriptor(window.HTMLTextAreaElement.prototype, "value")!.set!.call(field(), words); field()!.dispatchEvent(new window.Event("input", { bubbles: true })) })
  const press = (key: string) => act(async () => { field()!.dispatchEvent(new window.KeyboardEvent("keydown", { key, bubbles: true })); await new Promise(resolve => setTimeout(resolve, 10)) })
  const outside = () => act(async () => { document.body.dispatchEvent(new window.Event("pointerdown", { bubbles: true })) })
  return { now, sent, field, open, type, press, outside }
}

test("row 3404: a press outside the note field keeps the typed words for that mark; sending and Escape drop them", async t => {
  const { now, sent, field, open, type, press, outside } = await noteField(t)
  now.nobody = true
  assert.equal(await open("Execution history"), "")
  await type("Why is this empty?")
  await press("Enter")
  await outside()
  assert.equal(field(), null, "a press outside closes the field")
  now.nobody = false
  assert.equal(await open("Another line"), "", "other marked text has its own words")
  await outside()
  assert.equal(await open("Execution history"), "Why is this empty?", "the words stand there again")
  await press("Enter")
  assert.deepEqual(sent, ["Why is this empty?"])
  assert.equal(await open("Execution history"), "", "sent words do not come back")
  await type("Never mind")
  await press("Escape")
  assert.equal(await open("Execution history"), "", "Escape drops them")
})

test("row 3404: words of a closed note field are found again when the page has changed its own title", async t => {
  const { now, open, type, outside } = await noteField(t)
  now.source = { kind: "kernel_browser", title: "Inbox (1)", url: "https://mail.example/", document_id: "d1", prefix: "Hello ", suffix: " today" }
  await open("lunch")
  await type("Say yes")
  await outside()
  now.source = { ...now.source, title: "Inbox (2)" }
  assert.equal(await open("lunch"), "Say yes", "a counter in the title is no other mark")
  await outside()
  now.source = { ...now.source, url: "https://other.example/" }
  assert.equal(await open("lunch"), "", "the same words on another page have their own")
})

test("row 3404: with a chosen step the note goes to the step, as the prompt already says", async t => {
  const { shell, input, notes } = await render(t, { nodeId: "node-1", assistants: [assistant] })
  assert.equal(input.placeholder, "Message helperB…")
  assert.equal(notes.recipient?.(), null)
  await act(async () => { await notes.attach(note) })
  assert.equal(shell.querySelector<HTMLTextAreaElement>("[data-prompt-input]")!.placeholder, "Message helperB…")
  assert.equal(shell.querySelectorAll("[data-attachment-tile][data-kind='note']").length, 1)
})
