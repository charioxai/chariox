// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "../../test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import { createDataStore, decodeWindowResources, type KernelContactsClient, type KernelId, type OutlineKernel } from "@chariox/terminal-domain"
import { DataProvider } from "../../data/data-context.js"
import { useContactsData } from "../../data/use-contacts-client.js"
import { contactsProgramStyles } from "./contacts-styles.js"
import { ContactsView } from "./contacts-view.js"
import { ContactsWindow } from "./contacts-window.js"

// Contacts is drawn here without its chunk, which loads the window resources' decoders before the first read.
await decodeWindowResources()

const testKernel = {
  id: "phone-1" as KernelId,
  name: "Test phone",
  machineName: "oneplus6",
  connectivity: { state: "connected", protocol: 1041 },
  projects: [],
} as unknown as OutlineKernel

async function flush(): Promise<void> {
  await act(async () => {
    await new Promise(resolve => setTimeout(resolve, 0))
  })
}

/** A Contacts client whose list request the kernel refuses; the window asks nothing else in these states. */
const failingListClient = (failure: Error) => ({
  kernelId: testKernel.id,
  list: async () => { throw failure },
}) as unknown as KernelContactsClient

function kernelFailure(message: string, code: string): Error {
  return Object.assign(new Error(message), { code })
}

async function renderListState(client: KernelContactsClient): Promise<{ readonly text: string; readonly unmount: () => void }> {
  const host = document.createElement("div")
  document.body.append(host)
  const root = createRoot(host)
  await act(async () => {
    root.render(
      <DataProvider store={createDataStore({ principal: "person", persistence: null })}>
        <ContactsWindow client={client} initial={testKernel.id} kernels={[testKernel]} />
      </DataProvider>,
    )
  })
  await flush()
  const box = host.querySelector("[data-phone-contacts-unavailable]")
  return {
    text: box?.textContent ?? "",
    unmount: () => { act(() => root.unmount()); host.remove() },
  }
}

test("Row 1145: a machine with no address book shows a clean no-address-book state, never the kernel's wording", async () => {
  const absent = await renderListState(failingListClient(kernelFailure(
    "This machine has no address book: evolution-data-server is not installed for the kernel's user. That is normal for a server; contacts are kept on a phone or a desktop.",
    "contacts_absent",
  )))
  try {
    assert.equal(absent.text, "This machine has no address book.")
  } finally {
    absent.unmount()
  }
  // A kernel running without a desktop session has no D-Bus session bus, so no address book either.
  const noSession = await renderListState(failingListClient(kernelFailure("This machine has no D-Bus session bus.", "device_bus_unavailable")))
  try {
    assert.equal(noSession.text, "This machine has no address book.")
  } finally {
    noSession.unmount()
  }
})

test("Row 1145: a refused list request reads as contacts that could not load, not as request-validation text", async () => {
  const refused = await renderListState(failingListClient(kernelFailure(
    "A list holds 1 to 200 contacts. Send a limit in that range, and a query to narrow the list.",
    "contacts_limit_invalid",
  )))
  try {
    assert.equal(refused.text, "Could not load contacts.")
  } finally {
    refused.unmount()
  }
})

/** The Phone's list after a contact was opened from a call: Back at the left, the menu button at the right. */
function ListWithBack({ client }: { readonly client: KernelContactsClient }) {
  const data = useContactsData(undefined, testKernel.id, [testKernel], client)
  return <div className="contacts-window"><ContactsView data={data} mode="phone-tab" onBack={() => {}} /></div>
}

/** The page's markup with the list drawn and the three-dot menu open. */
async function openMenuMarkup(withBack: boolean): Promise<string> {
  const client = {
    kernelId: testKernel.id,
    list: async () => ({ contacts: [{ id: "c1", name: "Anna Example", phones: [], emails: [] }], total: 1 }),
  } as unknown as KernelContactsClient
  const host = document.createElement("div")
  document.body.append(host)
  const root = createRoot(host)
  await act(async () => {
    root.render(
      <DataProvider store={createDataStore({ principal: "person", persistence: null })}>
        {withBack ? <ListWithBack client={client} /> : <ContactsWindow client={client} initial={testKernel.id} kernels={[testKernel]} />}
      </DataProvider>,
    )
  })
  await flush()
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
        if (process.env.CONTACTS_MENU_PICTURES && (width === 360 || width === 270)) {
          await page.screenshot({ path: `${process.env.CONTACTS_MENU_PICTURES}/${side}-${look}-${width}.png` })
        }
      }
      await page.close()
    }
  }
  assert.deepEqual(outside, [])
})
