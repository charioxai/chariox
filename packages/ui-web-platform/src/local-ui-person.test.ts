// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import test from "node:test"
import assert from "node:assert/strict"
import type { ClientStorage } from "@chariox/terminal-domain"
import type { openBrowserKernelLink } from "./browser-kernel-link.js"
import { localUiPerson } from "./local-ui-person.js"
import { connectLocalUi } from "./local-ui-session.js"

/** One device's browser: each `open` is the page after a (re)load, with the account its kernel is signed in to. */
function device(t: test.TestContext) {
  const stored = new Map<string, string>()
  const localStorage = { getItem: (key: string) => stored.get(key) ?? null, setItem: (key: string, value: string) => { stored.set(key, value) } }
  const location = new URL("http://127.0.0.1:44123/terminal?local_ui=1&kiosk=1")
  t.mock.method(globalThis, "fetch", async () => Response.json({
    kernel_id: "phone", daemon_public_key: "key", endpoint_epoch: "first", ws_url: "ws://127.0.0.1:44123/v1/browser", cloud_origin: null,
  }))
  const links = { opened: 0, closed: 0 }
  return {
    links,
    async open(account: string | null | Error) {
      const openLink = (() => {
        links.opened++
        return {
          send: async (request: object) => {
            assert.deepEqual(request, { CloudRelayStatus: null })
            if (account instanceof Error) throw account
            return { CloudRelayStatus: { profile: account === null ? null : { user_id: account, email: "person@example.test" } } }
          },
          close: async () => { links.closed++ },
        }
      }) as unknown as typeof openBrowserKernelLink
      const { identity } = await connectLocalUi({ defaultView: { location, localStorage, sessionStorage: localStorage } } as unknown as Document, openLink)
      const person = await identity.principal()
      assert.equal(identity.lastPrincipal(), person)
      assert.equal(await identity.principal(), person)
      // The name is all the page's stores (prompts, prompt history, windows, records) tell people apart by.
      return { person, prompt: { get text() { return stored.get(`prompt:${person}`) ?? "" }, set text(value: string) { stored.set(`prompt:${person}`, value) } } }
    },
  }
}

test("the next person who signs in on the device sees no prompt text of the one before, who finds it again", async t => {
  const phone = device(t)
  // Typed before anyone signed in: it stays with the first account, as do pages stored before accounts were told apart.
  const never = await phone.open(new Error("a kernel without an account refuses the question"))
  assert.equal(never.person, "local-ui:phone")
  never.prompt.text = "typed before the sign-in"
  const first = await phone.open("user-a")
  assert.equal(first.prompt.text, "typed before the sign-in")
  first.prompt.text = "the first person's"
  assert.equal((await phone.open(null)).prompt.text, "the first person's", "signed out, the device is still theirs")

  const second = await phone.open("user-b")
  assert.equal(second.prompt.text, "", "nothing of the first person")
  second.prompt.text = "the second person's"
  assert.equal((await phone.open(null)).prompt.text, "the second person's")

  assert.equal((await phone.open("user-a")).prompt.text, "the first person's", "the first person's text came back")
  assert.equal((await phone.open("user-c")).prompt.text, "")
  assert.equal((await phone.open("user-b")).prompt.text, "the second person's")
  assert.deepEqual(phone.links, { opened: 8, closed: 8 }, "each page asked once and closed its connection")
})

function browser(people?: string) {
  const stored = new Map<string, string>(people ? [["chariox.os.v1.local-people:phone", people]] : [])
  const storage: ClientStorage = {
    read: key => { const value = stored.get(key.name); return value === undefined ? undefined : key.parse(value) },
    write: (key, value) => { stored.set(key.name, key.serialize(value)); return { saved: true } },
  }
  return { stored, storage }
}
const settle = () => new Promise(resolve => setTimeout(resolve, 5))

test("a device nobody signed in to opens without waiting for its kernel", async () => {
  const { stored, storage } = browser()
  let answer: (account: string) => void = () => {}
  let reloads = 0
  const person = await localUiPerson({ kernelId: "phone", storage, account: () => new Promise(resolve => { answer = resolve }), reload: () => { reloads++ }, waitMs: 60_000 })
  assert.equal(person, "local-ui:phone")
  answer("user-a")
  await settle()
  assert.equal(reloads, 0, "the first account keeps the name")
  assert.deepEqual([...stored.values()], ['{"first":"user-a","current":"user-a"}'])
})

test("a kernel that names another person after the page opened opens the page anew, once", async () => {
  for (const [account, saves, expected] of [["user-b", true, 1], ["user-a", true, 0], [null, true, 0], ["user-b", false, 0]] as const) {
    const { storage } = browser('{"first":"user-a","current":"user-a"}')
    let answer: (account: string | null) => void = () => {}
    let reloads = 0
    const deps = { kernelId: "phone", storage: saves ? storage : { ...storage, write: () => ({ saved: false as const, reason: "full" }) }, reload: () => { reloads++ }, waitMs: 1 }
    assert.equal(await localUiPerson({ ...deps, account: () => new Promise(resolve => { answer = resolve }) }), "local-ui:phone")
    answer(account)
    await settle()
    assert.equal(reloads, expected, `${account}, saved: ${saves}`)
    if (expected) assert.equal(await localUiPerson({ ...deps, account: async () => account, waitMs: 60_000 }), "local-ui:phone:user-b")
  }
})

test("a stored value nobody can read counts as nobody signed in yet", async () => {
  for (const people of ["{", "null", '{"first":"user-a"}']) {
    assert.equal(await localUiPerson({ kernelId: "phone", storage: browser(people).storage, account: async () => null, reload: () => {} }), "local-ui:phone")
  }
})

test("asking who is signed in leaves the account's other machines to the page's own connection", async t => {
  t.mock.method(globalThis, "fetch", async () => Response.json({
    kernel_id: "phone", daemon_public_key: "key", endpoint_epoch: "first", ws_url: "ws://127.0.0.1:44123/v1/browser", cloud_origin: "https://cloud.example.test",
  }))
  const machines = { machines: [{ machine_id: "studio", display_name: "Studio", presence: "online", kernels: [{ kernel_id: "studio-kernel" }] }], offline_machines: [] }
  for (const askedFirst of [true, false]) {
    const links: { asked: string[]; closed: boolean }[] = []
    const openLink = (() => {
      const link = { asked: [] as string[], closed: false }
      links.push(link)
      return {
        send: async (request: object) => {
          const name = Object.keys(request)[0]!
          link.asked.push(name)
          return name === "CloudRelayStatus" ? { CloudRelayStatus: { profile: { user_id: "user-a" } } } : { RemoteMachinesListed: machines }
        },
        status: () => ({ state: "ready" }),
        onStatus: () => () => {},
        onEvent: () => () => {},
        close: async () => { link.closed = true },
      }
    }) as unknown as typeof openBrowserKernelLink
    const location = new URL("http://127.0.0.1:44123/terminal?local_ui=1&kiosk=1")
    const { identity, directory, openKernelLink, localKernelId } = await connectLocalUi({ defaultView: { location } } as unknown as Document, openLink)
    if (askedFirst) await identity.principal()
    openKernelLink(localKernelId)
    if (!askedFirst) await identity.principal()
    await new Promise(resolve => setTimeout(resolve, 0))
    const question = links[askedFirst ? 0 : 1]!, own = links[askedFirst ? 1 : 0]!
    assert.deepEqual(question, { asked: ["CloudRelayStatus"], closed: true })
    assert.deepEqual(own, { asked: ["ListRemoteMachines"], closed: false })
    assert.deepEqual((await directory.list()).map(entry => entry.kernelId), ["phone", "studio-kernel"])
  }
})
