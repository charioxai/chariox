// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "../../test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import {
  createDataStore, decodeWindowResources, type ContactBookState, type KernelContactsClient, type KernelId, type Navigator, type OutlineKernel,
} from "@chariox/terminal-domain"
import { DataProvider } from "../../data/data-context.js"
import { useContactsData } from "../../data/use-contacts-client.js"
import { contactsProgramStyles } from "./contacts-styles.js"
import { ContactsView } from "./contacts-view.js"
import { ContactsWindow } from "./contacts-window.js"
import { FakeContacts, madeUpContact } from "./fake-contacts.testing.js"

// Contacts is drawn here without its chunk, which loads the window resources' decoders before the first read.
await decodeWindowResources()

const machine = (protocol: number) => ({
  id: "phone-1" as KernelId,
  name: "Test phone",
  machineName: "oneplus6",
  connectivity: { state: "connected", protocol },
  projects: [],
}) as unknown as OutlineKernel

const settle = () => act(async () => { await new Promise(resolve => setTimeout(resolve, 5)) })

/** The Contacts window on `client`, and what its machine tells about its contacts. */
async function mountContacts(t: test.TestContext, client: KernelContactsClient, protocol = 1052) {
  const host = document.createElement("div")
  document.body.append(host)
  const root = createRoot(host)
  t.after(() => { act(() => root.unmount()); host.remove() })
  let tell: (feed: { readonly sequence: number; readonly photos: number; readonly book: ContactBookState }) => void = () => {}
  const navigator = {
    openViewLink: () => { throw new Error("the test's client is used") },
    watchKernelResource: (_kernel: unknown, _resource: unknown, _params: unknown, _feed: unknown, show: typeof tell) => {
      tell = show
      return () => { tell = () => {} }
    },
  } as unknown as Pick<Navigator, "openViewLink" | "watchKernelResource">
  const kernels = [machine(protocol)]
  await act(async () => {
    root.render(
      <DataProvider store={createDataStore({ principal: "person", persistence: null })}>
        <ContactsWindow navigator={navigator} client={client} initial={kernels[0]!.id} kernels={kernels} />
      </DataProvider>,
    )
  })
  await settle()
  const find = <E extends HTMLElement>(selector: string) => {
    const element = host.querySelector<E>(selector)
    assert.ok(element, `missing ${selector} in ${host.textContent}`)
    return element
  }
  return {
    host,
    find,
    click: async (selector: string) => {
      await act(async () => find(selector).click())
      await settle()
    },
    type: async (selector: string, value: string) => {
      const input = find<HTMLInputElement>(selector)
      await act(async () => {
        Object.getOwnPropertyDescriptor(Object.getPrototypeOf(input), "value")!.set!.call(input, value)
        input.dispatchEvent(new window.Event("input", { bubbles: true }))
      })
    },
    tell: async (sequence: number, book: ContactBookState = { state: "no_address_book" }, photos = 0) => {
      await act(async () => tell({ sequence, photos, book }))
      await settle()
    },
  }
}

const names = (host: HTMLElement) => [...host.querySelectorAll("[data-phone-contact] .contacts-row-name")].map(row => row.textContent)

test("the list has every contact of every page once, and reads again when its machine says they changed", async t => {
  const contacts = Array.from({ length: 25 }, (_, index) => madeUpContact(`c-${index}`, `Person ${String(index).padStart(2, "0")}`))
  const client = new FakeContacts(contacts)
  client.pageSize = 10
  const { host, tell } = await mountContacts(t, client)
  assert.deepEqual(names(host), contacts.map(contact => contact.name))
  assert.deepEqual(client.log, ["list:0", "list:10", "list:20"])
  await tell(1)
  client.contacts = [...contacts.slice(1), madeUpContact("c-new", "Added elsewhere")]
  await tell(1)
  assert.equal(client.log.length, 3, "nothing changed, so nothing is read")
  await tell(2)
  assert.equal(names(host).length, 25)
  assert.ok(names(host).includes("Added elsewhere") && !names(host).includes("Person 00"))
})

test("Contacts list wrapper marks data-has-index-rail only when sections render", async t => {
  const emptyClient = new FakeContacts([])
  const emptyView = await mountContacts(t, emptyClient)
  const emptyWrap = emptyView.find<HTMLElement>(".contacts-list-wrap")
  assert.equal(emptyWrap.getAttribute("data-has-index-rail"), null, "empty list must not reserve right-edge index rail padding")
  assert.equal(emptyView.host.querySelector("[data-contacts-index-rail]"), null)

  const populatedClient = new FakeContacts([madeUpContact("c-1", "Ada Lovelace")])
  const populatedView = await mountContacts(t, populatedClient)
  const populatedWrap = populatedView.find<HTMLElement>(".contacts-list-wrap")
  assert.equal(populatedWrap.getAttribute("data-has-index-rail"), "true", "populated list reserves right-edge index rail padding")
  assert.ok(populatedView.host.querySelector("[data-contacts-index-rail]"))
})

test("a change told while the list is read is read right after it", async t => {
  const client = new FakeContacts([madeUpContact("c-1", "Ana")])
  const { host, tell } = await mountContacts(t, client)
  await tell(1)
  const waiting: (() => void)[] = []
  const list = client.list.bind(client)
  client.list = async offset => {
    const page = await list(offset)
    await new Promise<void>(resolve => waiting.push(resolve))
    return page
  }
  await tell(2)
  client.contacts = [madeUpContact("c-1", "Ana"), madeUpContact("c-2", "Bea")]
  await tell(3)
  await tell(4)
  assert.equal(waiting.length, 1, "one read at a time")
  await act(async () => waiting[0]!())
  await settle()
  assert.equal(waiting.length, 2)
  await act(async () => waiting[1]!())
  await settle()
  assert.deepEqual(names(host), ["Ana", "Bea"])
  assert.equal(waiting.length, 2)
})

test("an edit sends the contact as it was opened, and keeps what the editor does not show", async t => {
  const opened = madeUpContact("c-1", "Ana", {
    phones: [{ number: "+1 555 0105", label: "mobile" }], aliases: ["Anita"], handles: [{ namespace: "example.chat", value: "ana1" }], photo: "a".repeat(64),
  })
  const client = new FakeContacts([opened])
  const { host, click, type, tell } = await mountContacts(t, client)
  await tell(1)
  await click("[data-phone-contact=c-1]")
  assert.match(host.textContent!, /also called.*Anita/)
  await click("[data-action=contacts-detail-edit]")
  // Another machine adds a number while the editor is open.
  client.contacts = [{ ...opened, phones: [...opened.phones, { number: "+1 555 0106" }] }]
  await tell(2)
  await type("[data-contact-field=name]", "Ana García")
  await click("[data-action=contacts-editor-save]")
  assert.equal(client.edits.length, 1)
  const [{ was, now }] = client.edits as [typeof client.edits[0]]
  assert.deepEqual(was, opened)
  assert.equal(now.name, "Ana García")
  assert.deepEqual([now.phones, now.aliases, now.handles, now.photo], [opened.phones, opened.aliases, opened.handles, opened.photo])
  await click("[data-action=contact-detail-favorite]")
  assert.deepEqual([client.edits[1]!.was.favorite, client.edits[1]!.now.favorite], [false, true])
})

test("two contacts that may be one stay two until the person says so", async t => {
  const [ana, short, bea] = [
    madeUpContact("c-1", "Ana García", { phones: [{ number: "+1 555 0105" }] }),
    madeUpContact("c-2", "Ana", { phones: [{ number: "+1 555 0105" }] }),
    madeUpContact("c-3", "Bea", { phones: [{ number: "+1 555 0105" }] }),
  ] as const
  const client = new FakeContacts([ana, short, bea])
  client.open = [{ one: ana, other: short }, { one: ana, other: bea }]
  const { host, find, click } = await mountContacts(t, client)
  assert.equal(names(host).length, 3)
  assert.match(find("[data-action=contacts-open-pairs]").textContent!, /2 possible duplicates/)
  await click("[data-action=contacts-open-pairs]")
  assert.equal(host.querySelectorAll("[data-contact-pair]").length, 2)
  await click("[data-action=contact-pair-same]")
  await click("[data-action=contact-pair-apart]")
  assert.deepEqual(client.log.filter(entry => entry.startsWith("pair:")), ["pair:c-1:c-2:true", "pair:c-1:c-3:false"])
  assert.match(host.textContent!, /No possible duplicates/)
  await click("[data-action=contacts-pairs-back]")
  assert.deepEqual(names(host), ["Ana García", "Bea"])
  assert.equal(host.querySelector("[data-action=contacts-open-pairs]"), null)
})

test("the window says how it stands with the phone's address book, and offers the way back", async t => {
  const client = new FakeContacts([madeUpContact("c-1", "Ana")])
  const { host, find, click, tell } = await mountContacts(t, client)
  await tell(1, { state: "not_taken_over" })
  assert.match(find("[data-contacts-book]").textContent!, /both stay the same from then on/)
  assert.ok(!client.log.includes("take_book_over"), "nothing begins before the person says so")
  await click("[data-action=contacts-book-add]")
  await tell(1, { state: "taking_over" })
  assert.equal(find("[data-contacts-book]").textContent, "Adding the contacts of this phone's address book…")
  await tell(1, { state: "take_over_failed" })
  assert.match(find("[data-contacts-book]").textContent!, /They are all still in it/)
  await click("[data-action=contacts-book-retry]")
  assert.equal(host.querySelector("[data-contacts-book]"), null, "nothing is said while both are the same")
  await tell(2, { state: "many_gone", since_ms: 1, known: 40, gone: 31 })
  assert.match(find("[data-contacts-book]").textContent!, /31 of 40 contacts are gone from this phone's address book/)
  await click("[data-action=contacts-book-lost]")
  await click("[data-action=contacts-menu]")
  await click("[data-action=contacts-book-put-back]")
  assert.ok(!client.log.includes("put_book_back"), "the person is asked first")
  assert.match(find("[data-contacts-put-back-confirm]").textContent!, /The contacts here stay/)
  await click("[data-action=contacts-book-confirm-put-back]")
  assert.equal(host.querySelector("[data-contacts-put-back-confirm]"), null)
  await click("[data-action=contacts-menu]")
  await click("[data-action=contacts-book-take-over]")
  assert.deepEqual(client.log.filter(entry => entry.includes("book")), ["take_book_over", "take_book_over", "answer_book_gone:false", "put_book_back", "take_book_over"])
  assert.doesNotMatch(host.textContent!, /kernel/i)
})

test("reopening Contacts draws the remembered address-book notice on the first frame without waiting for the view link", async t => {
  const store = createDataStore({ principal: "person", persistence: null })
  const kernels = [machine(1052)]
  const client = new FakeContacts([])
  const watchedKernels: string[] = []
  let tell: (feed: { readonly sequence: number; readonly photos: number; readonly book: ContactBookState }) => void = () => {}
  const navigator = {
    openViewLink: () => ({ send: () => new Promise(() => {}), close: async () => {} }),
    watchKernelResource: (kernelId: string, _resource: unknown, _params: unknown, _feed: unknown, show: typeof tell) => {
      watchedKernels.push(kernelId)
      tell = show
      return () => { tell = () => {} }
    },
  } as unknown as Pick<Navigator, "openViewLink" | "watchKernelResource">

  // First open: populate the shared store via the feed, then unmount (close window).
  const host = document.createElement("div")
  document.body.append(host)
  const root = createRoot(host)
  t.after(() => { act(() => root.unmount()); host.remove() })
  await act(async () => {
    root.render(
      <DataProvider store={store}>
        <ContactsWindow navigator={navigator} client={client} initial={kernels[0]!.id} kernels={kernels} />
      </DataProvider>,
    )
  })
  await act(async () => tell({ sequence: 1, photos: 0, book: { state: "not_taken_over" } }))
  await settle()
  assert.ok(host.querySelector("[data-contacts-book='not_taken_over']"), "first open displays notice")
  await act(async () => root.render(null))

  // Second open with a pending view link (no injected client yet): the remembered notice and empty list must render on frame 1
  // without flashing "Connect a machine" or "Loading contacts…", and the feed watch must start immediately on kernelId.
  watchedKernels.length = 0
  await act(async () => {
    root.render(
      <DataProvider store={store}>
        <ContactsWindow navigator={navigator} initial={kernels[0]!.id} kernels={kernels} />
      </DataProvider>,
    )
  })
  assert.ok(host.querySelector("[data-contacts-book='not_taken_over']"), "reopened Contacts must keep remembered book notice on frame 1")
  assert.equal(host.querySelector("[data-contacts-disconnected]"), null, "reopened Contacts must not flash disconnected placeholder")
  assert.ok(host.querySelector("[data-phone-contacts-empty]"), "reopened Contacts must keep remembered empty state instead of flashing Loading contacts")
  assert.deepEqual(watchedKernels, [kernels[0]!.id], "feed watch must start immediately on kernelId before openViewLink resolves")
})

test("a photo is read once however often it is shown, and the initials are there until it is", async t => {
  const create = URL.createObjectURL, revoke = URL.revokeObjectURL
  let made = 0
  const given: string[] = []
  URL.createObjectURL = () => `blob:test/${++made}`
  URL.revokeObjectURL = url => { given.push(url) }
  t.after(() => { URL.createObjectURL = create; URL.revokeObjectURL = revoke })
  const client = new FakeContacts([madeUpContact("c-1", "Ana", { photo: "a".repeat(64), favorite: true }), madeUpContact("c-2", "Bea")])
  let arrive = () => {}
  const photo = client.photo.bind(client)
  client.photo = async sha256 => {
    await new Promise<void>(resolve => { arrive = resolve })
    return photo(sha256)
  }
  const { host, find, click } = await mountContacts(t, client)
  assert.equal(find("[data-phone-contact=c-1] .contacts-avatar").textContent, "A")
  await act(async () => arrive())
  await settle()
  assert.equal(find("[data-phone-contact=c-1] img").getAttribute("src"), "blob:test/1")
  await click("[data-phone-contact=c-1]")
  assert.equal(host.querySelector(".contacts-detail-hero img")?.getAttribute("src"), "blob:test/1")
  assert.deepEqual(client.log.filter(entry => entry.startsWith("photo:")), ["photo:a"])
  assert.deepEqual(given, [])
})

test("a photo that reaches the machine after its contact replaces the initials", async t => {
  const create = URL.createObjectURL
  let made = 0
  URL.createObjectURL = () => `blob:test/${++made}`
  t.after(() => { URL.createObjectURL = create })
  const client = new FakeContacts([
    madeUpContact("c-1", "Ana", { photo: "a".repeat(64) }),
    madeUpContact("c-2", "Bea", { photo: "b".repeat(64) }),
  ])
  const here = new Set(["b".repeat(64)])
  const photo = client.photo.bind(client)
  client.photo = async sha256 => {
    const bytes = await photo(sha256)
    if (!here.has(sha256)) throw new Error("The photo is not on this machine.")
    return bytes
  }
  const asked = () => client.log.filter(entry => entry.startsWith("photo:"))
  const { host, find, tell } = await mountContacts(t, client)
  await tell(1)
  assert.equal(find("[data-phone-contact=c-1] .contacts-avatar").textContent, "A")
  const before = asked().length
  await tell(1)
  assert.equal(asked().length, before, "nothing came, so nothing is asked for")
  here.add("a".repeat(64))
  await tell(1, undefined, 1)
  assert.ok(host.querySelector("[data-phone-contact=c-1] img"), "the photo is there")
  assert.deepEqual(asked().slice(before), ["photo:a"], "only the missing one is read again")
  assert.equal(client.log.filter(entry => entry.startsWith("list:")).length, 1, "the list did not change")
})

test("a machine from before the person's own contacts is asked for nothing and says it needs an update", async t => {
  const client = new FakeContacts([madeUpContact("c-1", "Ana")])
  const { host } = await mountContacts(t, client, 1051)
  assert.deepEqual(client.log, [])
  assert.match(host.textContent!, /Update Chariox on this machine to see your contacts here/)
})

test("Row 1145: a refused list request reads as contacts that could not load, not as request-validation text", async t => {
  const client = new FakeContacts([])
  client.list = async () => {
    throw Object.assign(new Error("A list holds 1 to 2000 contacts. Send a limit in that range."), { code: "contacts_limit_invalid" })
  }
  const { find } = await mountContacts(t, client)
  assert.equal(find("[data-phone-contacts-unavailable]").textContent, "Could not load contacts.")
})

/** The Phone's list after a contact was opened from a call: Back at the left, the menu button at the right. */
function ListWithBack({ client }: { readonly client: KernelContactsClient }) {
  const kernel = machine(1052)
  const data = useContactsData(undefined, kernel.id, [kernel], client)
  return <div className="contacts-window"><ContactsView data={data} mode="phone-tab" onBack={() => {}} /></div>
}

/** The page's markup with the list drawn and the three-dot menu open. */
async function openMenuMarkup(withBack: boolean): Promise<string> {
  const client = new FakeContacts([madeUpContact("c-1", "Anna Example")])
  const kernel = machine(1052)
  const host = document.createElement("div")
  document.body.append(host)
  const root = createRoot(host)
  await act(async () => {
    root.render(
      <DataProvider store={createDataStore({ principal: "person", persistence: null })}>
        {withBack ? <ListWithBack client={client} /> : <ContactsWindow client={client} initial={kernel.id} kernels={[kernel]} />}
      </DataProvider>,
    )
  })
  await settle()
  const button = host.querySelector<HTMLButtonElement>("[data-action='contacts-menu']")
  assert.ok(button, "the list has its menu button")
  assert.equal(button.closest(".contacts-header-left") === null, withBack, "the button stands where this page has it")
  await act(async () => { button.click() })
  assert.ok(host.querySelector(".contacts-menu-popover"), "the menu is open")
  const markup = host.innerHTML
  act(() => root.unmount())
  host.remove()
  return markup
}

test("Row 2250: the whole menu of Contacts stays inside the window, whichever side its button stands on", async t => {
  const { existsSync } = await import("node:fs")
  const chromePath = [process.env.CHROME_PATH, "/usr/bin/google-chrome", "/usr/bin/google-chrome-stable", "/usr/bin/chromium"]
    .find((path): path is string => Boolean(path && existsSync(path)))
  if (!chromePath) {
    if (process.env.REQUIRE_BROWSER_TESTS === "1" || process.env.CI === "true") assert.fail("Chrome binary required")
    t.skip("no Chrome binary found")
    return
  }
  const { stylesheet } = await import("../../../styles.js")
  const { terminalOsStyles } = await import("../../styles.js")
  const { materialStyles } = await import("../../material-styles.js")
  const { phoneShellStyles } = await import("../../phone-shell-styles.js")
  const { themeById, themeDeclarations, tokenDeclarations } = await import("@chariox/terminal-os-model")
  const pages = [["left", await openMenuMarkup(false)], ["right", await openMenuMarkup(true)]] as const
  const { chromium } = await import("playwright-core")
  const browser = await chromium.launch({ headless: true, executablePath: chromePath, args: ["--no-sandbox", "--disable-dev-shm-usage"] })
  t.after(async () => { await browser.close() })

  const outside: string[] = []
  for (const look of ["opal-light", "opal-dark"] as const) {
    const vars = themeDeclarations(themeById(look)!).map(([key, value]) => `--${key}:${value};`).join("")
    for (const [side, markup] of pages) {
      const page = await browser.newPage({ viewport: { width: 540, height: 640 }, deviceScaleFactor: 2 })
      await page.setContent(`<!doctype html><html data-theme="${look === "opal-dark" ? "dark" : "light"}"><head><meta charset="utf-8">
        <style>${stylesheet}${terminalOsStyles}${materialStyles}${phoneShellStyles}${contactsProgramStyles}
        :root, .terminal-os { ${tokenDeclarations()}${vars} }
        html, body, .terminal-os, .shell { margin: 0; width: 100%; height: 100%; overflow: hidden; }</style></head>
        <body><div class="terminal-os" data-look="${look}"><div class="shell variant-a" data-phone-window="true"><div class="window-body" style="grid-area:desktop;height:100%;box-sizing:border-box;">${markup}</div></div></div></body></html>`)
      for (const width of [270, 320, 360, 412, 480, 540]) {
        await page.setViewportSize({ width, height: 640 })
        const box = await page.evaluate(() => {
          const rect = (selector: string) => {
            const { left, right, top, bottom } = document.querySelector(selector)!.getBoundingClientRect()
            return { left, right, top, bottom }
          }
          const items = [...document.querySelectorAll<HTMLElement>(".contacts-menu-item")]
          return {
            window: rect(".contacts-window"),
            menu: rect(".contacts-menu-popover"),
            button: rect("[data-action='contacts-menu']"),
            // What a finger reaches at both ends of each entry: a clipped or covered end answers with something else.
            reached: items.every(item => {
              const { left, right, top, bottom } = item.getBoundingClientRect()
              return [left + 6, right - 6].every(x => item.contains(document.elementFromPoint(x, (top + bottom) / 2)))
            }),
            entries: items.length,
          }
        })
        assert.equal(box.entries, 2)
        assert.ok(box.window.right - box.window.left > width - 40, "the window is as wide as the screen")
        assert.ok(box.menu.top >= box.button.bottom, "the menu stands below its button")
        const whole = box.menu.left >= box.window.left && box.menu.right <= box.window.right && box.menu.bottom <= box.window.bottom
        if (!whole || !box.reached) outside.push(`${side} button, ${look}, ${width} px: menu ${Math.round(box.menu.left)} to ${Math.round(box.menu.right)}`)
      }
      await page.close()
    }
  }
  assert.deepEqual(outside, [])
})

test("Row 2463: Contacts search asks the kernel matcher and shows misheard and accent-stripped matches", async t => {
  const joaquin = madeUpContact("c-1", "Joaquín Morales", { phones: [{ number: "+34600000104" }] })
  const tuukka = madeUpContact("c-2", "Tuukka Korhonen", { phones: [{ number: "+35840000105" }] })
  const client = new FakeContacts([joaquin, tuukka])
  client.searchHandler = query => {
    if (query === "Hoakin" || query === "Joaquin") return [joaquin]
    if (query === "Tuka") return [tuukka]
    return []
  }
  const { host, click, type } = await mountContacts(t, client)
  await click("[data-action='contacts-open-search']")
  await type(".contacts-search-input", "Hoakin")
  await settle()
  assert.deepEqual(names(host), ["Joaquín Morales"])
  assert.ok(client.log.includes("search:Hoakin"))

  await type(".contacts-search-input", "Tuka")
  await settle()
  assert.deepEqual(names(host), ["Tuukka Korhonen"])
  assert.ok(client.log.includes("search:Tuka"))
})
