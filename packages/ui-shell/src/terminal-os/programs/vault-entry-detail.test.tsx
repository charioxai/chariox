// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import { JSDOM } from "jsdom"
import type { OutlineKernel, VaultEntriesModel, VaultEntry } from "@chariox/terminal-domain"
import { vaultEntries, vaultUseBinding } from "@chariox/terminal-domain/vault"
import { VaultEntryDetail } from "./vault-entry-detail.js"
import { VaultSecretTable, type VaultEntryAction } from "./vault-secret-table.js"
import { VaultUnreadableDetail } from "./vault-unreadable-detail.js"
import { vaultStyles } from "./vault-styles.js"

test("Row 1697: pressing Replace on a Vault entry offers Cancel beside Save and exits replace mode cleanly", async t => {
  const dom = new JSDOM("<!doctype html><html><body><div id='app'></div></body></html>", { url: "https://chariox.test/", pretendToBeVisual: true })
  const win = dom.window, doc = win.document
  const names = ["window", "document", "HTMLElement", "Node", "Element", "IS_REACT_ACT_ENVIRONMENT"] as const
  const prev = names.map(name => (globalThis as Record<string, unknown>)[name])
  Object.assign(globalThis, { window: win, document: doc, HTMLElement: win.HTMLElement, Node: win.Node, Element: win.Element, IS_REACT_ACT_ENVIRONMENT: true })
  const root = createRoot(doc.querySelector("#app")!)
  t.after(async () => {
    await act(async () => root.unmount())
    Object.assign(globalThis, Object.fromEntries(names.map((name, i) => [name, prev[i]])))
    win.close()
  })

  let replaceCalls = 0
  const model = {
    replace: async () => { replaceCalls += 1; return { ok: true } },
    update: async () => ({ ok: true }),
    delete: async () => ({ ok: true }),
    refresh: async () => {},
    activity: async () => [],
    reveal: async () => ({ ok: false, message: "unused" }),
  } as unknown as VaultEntriesModel

  const entry: VaultEntry = {
    id: "vault-entry-1",
    name: "API token",
    kind: "API key",
    usage: "CI",
    hosts: [],
    uses: [],
    creator: null,
    provider: null,
    roomId: null,
    createdAt: null,
    updatedAt: null,
    vaultKey: "k1",
    ownerCreated: true,
    commandVariable: null,
    editableUse: null,
    paymentCard: null,
  }
  const kernel = { projects: [] } as unknown as OutlineKernel

  await act(async () => root.render(<VaultEntryDetail entry={entry} model={model} kernel={kernel} busy={false} onLocked={() => {}} />))

  const replaceBtn = doc.querySelector<HTMLButtonElement>("[data-vault-replace]")
  assert.ok(replaceBtn, "Replace button is visible before editing")
  await act(async () => replaceBtn.click())

  const input = doc.querySelector<HTMLInputElement>("[data-vault-replacement]")
  assert.ok(input, "replacement input opens after clicking Replace")
  const saveBtn = doc.querySelector<HTMLButtonElement>("[data-vault-replace-form] button[type='submit']")
  const cancelBtn = doc.querySelector<HTMLButtonElement>("[data-vault-replace-cancel]")
  assert.equal(saveBtn?.textContent?.trim(), "Save")
  assert.ok(cancelBtn, "Cancel button must appear beside Save during Replace")
  assert.equal(cancelBtn.textContent?.trim(), "Cancel")
  assert.equal(doc.querySelector<HTMLButtonElement>("[data-vault-copy]")?.disabled, true)

  input.value = "draft-secret"
  await act(async () => cancelBtn.click())

  assert.equal(doc.querySelector("[data-vault-replacement]"), null, "Cancel leaves replace mode")
  assert.ok(doc.querySelector("[data-vault-replace]"), "Replace button returns after Cancel")
  assert.equal(doc.querySelector<HTMLButtonElement>("[data-vault-copy]")?.disabled, false, "Copy button is re-enabled after Cancel")
  assert.equal(replaceCalls, 0, "Cancel never saves the draft value")
})

test("Row 2989: revealing a site sign-in Vault entry shows and copies username separately from password and clears both on hide", async t => {
  const dom = new JSDOM("<!doctype html><html><body><div id='app'></div></body></html>", { url: "https://chariox.test/", pretendToBeVisual: true })
  const win = dom.window, doc = win.document
  const copied: string[] = []
  Object.defineProperty(win.navigator, "clipboard", {
    configurable: true,
    value: { writeText: async (text: string) => { copied.push(text) } },
  })
  const names = ["window", "document", "HTMLElement", "Node", "Element", "IS_REACT_ACT_ENVIRONMENT"] as const
  const prev = names.map(name => (globalThis as Record<string, unknown>)[name])
  Object.assign(globalThis, { window: win, document: doc, HTMLElement: win.HTMLElement, Node: win.Node, Element: win.Element, IS_REACT_ACT_ENVIRONMENT: true })
  const root = createRoot(doc.querySelector("#app")!)
  t.after(async () => {
    await act(async () => root.unmount())
    Object.assign(globalThis, Object.fromEntries(names.map((name, i) => [name, prev[i]])))
    win.close()
  })

  const model = {
    replace: async () => ({ ok: true }),
    update: async () => ({ ok: true }),
    delete: async () => ({ ok: true }),
    refresh: async () => {},
    activity: async () => [],
    reveal: async () => ({ ok: true, value: "s3cret-pass", username: "octocat@example.com" }),
  } as unknown as VaultEntriesModel

  const entry: VaultEntry = {
    id: "vault-entry-signin",
    name: "GitHub",
    kind: "Password",
    usage: "github.com",
    hosts: ["github.com"],
    uses: [],
    creator: null,
    provider: null,
    roomId: null,
    createdAt: null,
    updatedAt: null,
    vaultKey: "k-gh",
    ownerCreated: true,
    commandVariable: null,
    editableUse: null,
    paymentCard: null,
  }
  const kernel = { projects: [] } as unknown as OutlineKernel

  await act(async () => root.render(<VaultEntryDetail entry={entry} model={model} kernel={kernel} busy={false} onLocked={() => {}} />))
  assert.equal(doc.querySelector("[data-vault-saved-username]"), null, "username row stays hidden before reveal")

  const revealBtn = doc.querySelector<HTMLButtonElement>("[data-vault-reveal]")!
  await act(async () => revealBtn.click())

  const userInput = doc.querySelector<HTMLInputElement>("[data-vault-saved-username]")
  const passInput = doc.querySelector<HTMLInputElement>("[data-vault-saved-value]")
  assert.ok(userInput, "username row appears on reveal for site sign-in entries")
  assert.equal(userInput.value, "octocat@example.com")
  assert.equal(passInput?.value, "s3cret-pass")

  const copyUserBtn = doc.querySelector<HTMLButtonElement>("[data-vault-copy-username]")!
  const copyPassBtn = doc.querySelector<HTMLButtonElement>("[data-vault-copy]")!
  await act(async () => copyUserBtn.click())
  await act(async () => copyPassBtn.click())
  assert.deepEqual(copied, ["octocat@example.com", "s3cret-pass"])

  // Hiding clears both DOM fields (including the retained username node).
  await act(async () => revealBtn.click())
  assert.equal(doc.querySelector("[data-vault-saved-username]"), null)
  assert.equal(userInput.value, "", "retained username node must be cleared on hide")
  assert.equal(passInput?.value, "", "retained password node must be cleared on hide")

  // Visibility change clears both retained DOM nodes.
  await act(async () => revealBtn.click())
  const userBeforeVis = doc.querySelector<HTMLInputElement>("[data-vault-saved-username]")!
  const passBeforeVis = doc.querySelector<HTMLInputElement>("[data-vault-saved-value]")!
  assert.equal(userBeforeVis.value, "octocat@example.com")
  assert.equal(passBeforeVis.value, "s3cret-pass")
  Object.defineProperty(doc, "visibilityState", { configurable: true, value: "hidden" })
  await act(async () => { doc.dispatchEvent(new win.Event("visibilitychange")) })
  assert.equal(userBeforeVis.value, "", "retained username node must be cleared on visibilitychange")
  assert.equal(passBeforeVis.value, "", "retained password node must be cleared on visibilitychange")
  Object.defineProperty(doc, "visibilityState", { configurable: true, value: "visible" })

  // Direct unmount while revealed clears both retained DOM nodes without clicking hide first.
  await act(async () => revealBtn.click())
  const userBeforeUnmount = doc.querySelector<HTMLInputElement>("[data-vault-saved-username]")!
  const passBeforeUnmount = doc.querySelector<HTMLInputElement>("[data-vault-saved-value]")!
  assert.equal(userBeforeUnmount.value, "octocat@example.com")
  assert.equal(passBeforeUnmount.value, "s3cret-pass")
  await act(async () => root.unmount())
  assert.equal(userBeforeUnmount.value, "", "retained username node must be cleared on direct unmount")
  assert.equal(passBeforeUnmount.value, "", "retained password node must be cleared on direct unmount")
})

function extractBlock(css: string, header: string): string {
  const start = css.indexOf(header)
  assert.notEqual(start, -1, `missing stylesheet block: ${header}`)
  const open = css.indexOf("{", start)
  assert.notEqual(open, -1, `missing opening brace for ${header}`)
  let depth = 0
  for (let i = open; i < css.length; i++) {
    if (css[i] === "{") depth += 1
    else if (css[i] === "}") {
      depth -= 1
      if (depth === 0) return css.slice(open + 1, i)
    }
  }
  assert.fail(`unclosed stylesheet block: ${header}`)
}

test("Row 2989: revealed Username row uses its own two-column track (field + natural Copy width) across desktop, narrow window, and phone", async t => {
  const dom = new JSDOM("<!doctype html><html><head></head><body><div class='terminal-os'><div id='app'></div></div></body></html>", { url: "https://chariox.test/", pretendToBeVisual: true })
  const win = dom.window, doc = win.document
  const style = doc.createElement("style")
  style.textContent = vaultStyles
  doc.head.appendChild(style)
  const names = ["window", "document", "HTMLElement", "Node", "Element", "IS_REACT_ACT_ENVIRONMENT"] as const
  const prev = names.map(name => (globalThis as Record<string, unknown>)[name])
  Object.assign(globalThis, { window: win, document: doc, HTMLElement: win.HTMLElement, Node: win.Node, Element: win.Element, IS_REACT_ACT_ENVIRONMENT: true })
  const root = createRoot(doc.querySelector("#app")!)
  t.after(async () => {
    await act(async () => root.unmount())
    Object.assign(globalThis, Object.fromEntries(names.map((name, i) => [name, prev[i]])))
    win.close()
  })

  const model = {
    replace: async () => ({ ok: true }),
    update: async () => ({ ok: true }),
    delete: async () => ({ ok: true }),
    refresh: async () => {},
    activity: async () => [],
    reveal: async () => ({ ok: true, value: "Demo-Pass-94", username: "demo-user" }),
  } as unknown as VaultEntriesModel

  const entry: VaultEntry = {
    id: "vault-entry-signin-layout",
    name: "Demo Portal login",
    kind: "Browser credential",
    usage: "http://127.0.0.1:40601",
    hosts: ["127.0.0.1"],
    uses: ["browser"],
    creator: null,
    provider: null,
    roomId: null,
    createdAt: null,
    updatedAt: null,
    vaultKey: "k-demo",
    ownerCreated: false,
    commandVariable: null,
    editableUse: null,
    paymentCard: null,
  }
  const kernel = { projects: [] } as unknown as OutlineKernel

  await act(async () => root.render(<VaultEntryDetail entry={entry} model={model} kernel={kernel} busy={false} onLocked={() => {}} />))
  await act(async () => doc.querySelector<HTMLButtonElement>("[data-vault-reveal]")!.click())

  const usernameRow = doc.querySelector<HTMLElement>("[data-vault-username-row]")
  const copyUserBtn = doc.querySelector<HTMLButtonElement>("[data-vault-copy-username]")
  const copyPassBtn = doc.querySelector<HTMLButtonElement>("[data-vault-copy]")
  assert.ok(usernameRow, "username row rendered after reveal")
  assert.ok(copyUserBtn, "username Copy button rendered")
  assert.ok(copyPassBtn, "password Copy button rendered")

  // Desktop (> 704px): Username row gets field + natural-width Copy button, never the 1-icon eye-button track.
  assert.equal(
    win.getComputedStyle(usernameRow).gridTemplateColumns,
    "minmax(0, 1fr) auto",
    "desktop username row must give field 1fr and Copy its natural auto width",
  )
  // Username Copy button shares the exact primary action fill/border/label styling with Password Copy.
  assert.equal(win.getComputedStyle(copyUserBtn).background, win.getComputedStyle(copyPassBtn).background)
  assert.equal(win.getComputedStyle(copyUserBtn).color, win.getComputedStyle(copyPassBtn).color)
  assert.equal(win.getComputedStyle(copyUserBtn).border, win.getComputedStyle(copyPassBtn).border)

  // Narrow Vault window at 1440px (@container max-width: 704px): override must also keep minmax(0, 1fr) auto after .vault-secret-line.
  const narrow704 = extractBlock(vaultStyles, "@container (max-width: 704px)")
  const baseSecretLineIdx = narrow704.indexOf(".vault-secret-line {")
  const usernameNarrowMatch = /\.terminal-os\s+\.vault-secret-line\[data-vault-username-row\]\s*\{[^}]*grid-template-columns:\s*minmax\(0,\s*1fr\)\s+auto\s*;/.exec(narrow704)
  assert.ok(usernameNarrowMatch, "@container (max-width: 704px) must set minmax(0, 1fr) auto for [data-vault-username-row]")
  assert.ok(usernameNarrowMatch.index > baseSecretLineIdx, "username row override must come after .vault-secret-line in @container (max-width: 704px)")

  // Very narrow window (<= 560px) and phone (<= 700px): Username row stays a two-column grid (field + natural Copy).
  const narrow560 = extractBlock(vaultStyles, "@container (max-width: 560px)")
  assert.match(
    narrow560,
    /\.terminal-os\s+\.vault-secret-line\[data-vault-username-row\]\s*\{[^}]*display:\s*grid\s*;[^}]*grid-template-columns:\s*minmax\(0,\s*1fr\)\s+auto\s*;/,
    "@container (max-width: 560px) must keep [data-vault-username-row] as a two-column grid",
  )
  const phone700 = extractBlock(vaultStyles, "@media (max-width: 700px)")
  assert.match(
    phone700,
    /\.terminal-os\s+\.vault-phone-detail\s+\.vault-secret-line\[data-vault-username-row\]\s*\{[^}]*display:\s*grid\s*;[^}]*grid-template-columns:\s*minmax\(0,\s*1fr\)\s+auto\s*;/,
    "@media (max-width: 700px) phone detail must keep [data-vault-username-row] as a two-column grid",
  )
})

test("row 2989: Vault Use display hides only https://, keeps http:// visible, exposes full origin on hover, and never breaks mid-word", async t => {
  const dom = new JSDOM("<!doctype html><html><head></head><body><div class='terminal-os'><div id='app'></div></div></body></html>", { url: "https://chariox.test/", pretendToBeVisual: true })
  const win = dom.window as unknown as Window & typeof globalThis
  const doc = win.document
  const styleEl = doc.createElement("style")
  styleEl.textContent = vaultStyles
  doc.head.append(styleEl)
  const prevWindow = globalThis.window, prevDocument = globalThis.document, prevNode = globalThis.Node, prevHTMLElement = globalThis.HTMLElement, prevHTMLInputElement = globalThis.HTMLInputElement
  Object.assign(globalThis, { window: win, document: doc, Node: win.Node, HTMLElement: win.HTMLElement, HTMLInputElement: win.HTMLInputElement })
  const host = doc.getElementById("app")!
  const root = createRoot(host)
  t.after(async () => {
    await act(async () => root.unmount())
    Object.assign(globalThis, { window: prevWindow, document: prevDocument, Node: prevNode, HTMLElement: prevHTMLElement, HTMLInputElement: prevHTMLInputElement })
    dom.window.close()
  })

  const longHost = "very-long-subdomain-for-release-verification.portal.example.com"
  const entries = vaultEntries({
    CredentialsListed: {
      credentials: [
        {
          id: "cred-https-long",
          description: "Demo Portal",
          source: { type: "vault", key: "k-demo" },
          injection: { kind: "browser" },
          allowed_uses: ["browser"],
          allowed_hosts: [longHost],
          metadata: { created_by_kind: "owner_password", use_binding: vaultUseBinding("Password", `https://${longHost}`) },
        },
        {
          id: "cred-https-local",
          description: "Local HTTPS",
          source: { type: "vault", key: "k-https-local" },
          injection: { kind: "browser" },
          allowed_uses: ["browser"],
          allowed_hosts: ["localhost:8080"],
          metadata: { created_by_kind: "owner_password", use_binding: vaultUseBinding("Password", "https://localhost:8080") },
        },
        {
          id: "cred-http-local",
          description: "Local HTTP",
          source: { type: "vault", key: "k-http-local" },
          injection: { kind: "browser" },
          allowed_uses: ["browser"],
          allowed_hosts: ["localhost:8080"],
          metadata: { created_by_kind: "owner_password", use_binding: vaultUseBinding("Password", "http://localhost:8080") },
        },
        {
          id: "cred-env-https",
          description: "Cloudflare Token",
          source: { type: "vault", key: "k-cf" },
          injection: { kind: "env" },
          allowed_uses: ["command"],
          allowed_hosts: [],
          metadata: { created_by_kind: "owner_command", use_binding: vaultUseBinding("Command secret", "https://api.cloudflare.com", "CLOUDFLARE_API_TOKEN") },
        },
        {
          id: "cred-stdin-http",
          description: "Local Stdin",
          source: { type: "vault", key: "k-stdin" },
          injection: { kind: "stdin" },
          allowed_uses: ["command"],
          allowed_hosts: [],
          metadata: { created_by_kind: "owner_command", use_binding: vaultUseBinding("Command secret", "http://127.0.0.1:8080") },
        },
      ],
    },
  })

  // Stored VaultEntry.usage always retains the full canonical origin for downstream callers.
  assert.equal(entries[0]!.usage, `https://${longHost}`)
  assert.equal(entries[1]!.usage, "https://localhost:8080")
  assert.equal(entries[2]!.usage, "http://localhost:8080")
  assert.equal(entries[3]!.usage, "CLOUDFLARE_API_TOKEN for https://api.cloudflare.com")
  assert.equal(entries[4]!.usage, "stdin for http://127.0.0.1:8080")

  const kernel = { projects: [] } as unknown as OutlineKernel
  const model = {
    reveal: async () => ({ ok: true as const, value: "pw", username: "user" }),
    replace: async () => ({ ok: true as const }),
    update: async () => ({ ok: true as const }),
    activity: async () => ({ ok: true as const, entries: [] }),
    delete: async () => ({ ok: true as const }),
  } as unknown as VaultEntriesModel

  await act(async () => root.render(<VaultEntryDetail entry={entries[0]!} model={model} kernel={kernel} busy={false} onLocked={() => {}} />))
  const useEl = doc.querySelector<HTMLElement>("[data-vault-use-value]")
  assert.ok(useEl, "detail Use value element rendered with data-vault-use-value")
  assert.equal(useEl.textContent, longHost)
  assert.equal(useEl.getAttribute("title"), `https://${longHost}`, "full canonical origin exposed on hover")
  const cs = win.getComputedStyle(useEl)
  assert.equal(cs.whiteSpace, "nowrap", "detail Use value never wraps mid-word")
  assert.equal(cs.overflow, "hidden", "detail Use value clips overflow cleanly")
  assert.equal(cs.textOverflow, "ellipsis", "detail Use value ends with ellipsis when too long")
  assert.match(vaultStyles, /\[data-vault-table\]\s+\.vault-use-cell\s*\{[^}]*overflow:\s*hidden;[^}]*text-overflow:\s*ellipsis;[^}]*white-space:\s*nowrap;/, "table Use cell truncates with ellipsis instead of breaking mid-word")

  await act(async () => root.render(<VaultEntryDetail entry={entries[2]!} model={model} kernel={kernel} busy={false} onLocked={() => {}} />))
  const httpUseEl = doc.querySelector<HTMLElement>("[data-vault-use-value]")!
  assert.equal(httpUseEl.textContent, "http://localhost:8080", "http:// stays visible in Vault detail")
  assert.equal(httpUseEl.getAttribute("title"), "http://localhost:8080")

  await act(async () => root.render(<VaultSecretTable entries={entries} kernel={kernel} expanded={null} choose={() => {}} detail={() => null} close={() => {}} />))
  const cells = [...doc.querySelectorAll<HTMLElement>("td.vault-use-cell")]
  assert.deepEqual(
    cells.map(cell => [cell.textContent, cell.getAttribute("title")]),
    [
      [longHost, `https://${longHost}`],
      ["localhost:8080", "https://localhost:8080"],
      ["http://localhost:8080", "http://localhost:8080"],
      ["CLOUDFLARE_API_TOKEN for api.cloudflare.com", "CLOUDFLARE_API_TOKEN for https://api.cloudflare.com"],
      ["stdin for http://127.0.0.1:8080", "stdin for http://127.0.0.1:8080"],
    ],
  )
  const phoneMetas = [...doc.querySelectorAll<HTMLElement>(".vault-phone-meta")]
  assert.equal(phoneMetas[1]!.textContent, "Password · localhost:8080")
  assert.equal(phoneMetas[1]!.getAttribute("title"), "https://localhost:8080")
  assert.equal(phoneMetas[2]!.textContent, "Password · http://localhost:8080")
  assert.equal(phoneMetas[2]!.getAttribute("title"), "http://localhost:8080")
})

test("Row 3274: an entry the machine cannot read shows its name and one sentence, and offers Replace and Delete", async t => {
  const dom = new JSDOM("<!doctype html><html><body><div id='app'></div></body></html>", { url: "https://chariox.test/", pretendToBeVisual: true })
  const win = dom.window, doc = win.document
  const names = ["window", "document", "HTMLElement", "Node", "Element", "IS_REACT_ACT_ENVIRONMENT"] as const
  const prev = names.map(name => (globalThis as Record<string, unknown>)[name])
  Object.assign(globalThis, { window: win, document: doc, HTMLElement: win.HTMLElement, Node: win.Node, Element: win.Element, IS_REACT_ACT_ENVIRONMENT: true })
  const root = createRoot(doc.querySelector("#app")!)
  t.after(async () => {
    await act(async () => root.unmount())
    Object.assign(globalThis, Object.fromEntries(names.map((name, i) => [name, prev[i]])))
    win.close()
  })
  const entries = vaultEntries({ CredentialsListed: {
    credentials: [{ id: "good", description: "Good entry", source: { type: "vault", key: "good" }, injection: { kind: "browser" } }],
    unreadable: [{ id: "damaged", name: "Mail password", message: "One sentence." }],
  } })
  let action: string | undefined, closed = 0
  const requests: unknown[] = []
  const model = {
    delete: async (id: string) => { requests.push(["delete", id]); return requests.length === 1 ? { ok: false, message: "Not now." } : { ok: true } },
    replaceUnreadable: async (id: string, secret: unknown) => { requests.push(["replace", id, secret]); return { ok: true } },
    refresh: async () => {},
  } as unknown as VaultEntriesModel
  const show = (expanded: string | null, wanted: VaultEntryAction) => act(async () => root.render(<VaultSecretTable entries={entries} kernel={{ id: "kernel", projects: [] } as unknown as OutlineKernel} expanded={expanded} choose={(_, chosen) => { action = chosen }} close={() => {}} detail={entry => <VaultUnreadableDetail key={wanted} entry={entry} model={model} initialAction={wanted} busy={false} close={() => { closed += 1 }} />} />))
  await show(null, "delete")
  const row = doc.querySelector("[data-vault-unreadable=damaged]")!
  assert.equal(row.querySelector("th span")!.textContent, "Mail password")
  assert.equal(row.querySelector("td")!.textContent, "One sentence.")
  assert.equal(row.querySelectorAll("button").length, 1)
  assert.equal(doc.querySelectorAll("[data-vault-detail]").length, 0)
  assert.equal(doc.querySelectorAll("[data-vault-entry=good]").length, 1)
  const press = (selector: string) => act(async () => { doc.querySelector<HTMLElement>(selector)!.click() })
  for (const wanted of ["replace", "delete"]) {
    await press("[data-vault-menu=damaged]")
    assert.deepEqual([...doc.querySelectorAll<HTMLButtonElement>("[data-vault-entry-action]")].map(item => [item.dataset.vaultEntryAction, item.disabled]), [["replace", false], ["delete", false]])
    await press(`[data-vault-entry-action=${wanted}]`)
    assert.equal(action, wanted)
  }

  await show("damaged", "delete")
  assert.match(doc.querySelector("[data-vault-delete-form]")!.textContent!, /Delete Mail password from the Vault\?.*set aside.*Stays in the Vault/)
  await press("[data-vault-delete-confirm]")
  assert.equal(doc.querySelector("[role=alert]")!.textContent, "Not now.")
  assert.equal(closed, 0)
  await press("[data-vault-delete-confirm]")
  assert.equal(closed, 1)
  assert.deepEqual(requests, [["delete", "damaged"], ["delete", "damaged"]])

  await show("damaged", "replace")
  assert.equal(doc.querySelector<HTMLInputElement>("[data-vault-new-form] input[name=name]")!.value, "Mail password")

  // A row that opens again after the Vault was locked and unlocked offers both and starts neither.
  await show("damaged", "details")
  assert.equal(doc.querySelectorAll("[data-vault-new-form], [data-vault-delete-form]").length, 0)
  await press("[data-vault-detail] [data-vault-delete]")
  assert.equal(doc.querySelectorAll("[data-vault-delete-form]").length, 1)
})
