// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The page behind a card link, `/s/<kernel>/<interaction>`: the card alone, over the owner's Cloud sign-in.
// A Vault value request is followed among the kernel's prompts like any client and answered with the value,
// which travels only in the end-to-end encrypted answer. Any other card is found in the Room that holds it
// and answered there, so the owner can answer a card a sub-agent raised at any depth from its link.
// Nothing here draws an error: a link that cannot be used, for whatever reason, is the one calm card.
import { memo, useEffect, useId, useMemo, useRef, useState, useSyncExternalStore } from "react"
import { ActionButton } from "../design-system/ActionButton.js"
import { createRoot } from "react-dom/client"
import { flushSync } from "react-dom"

import { answerLinkedRoomCard, approvalCountdown, followLinkedRoomCard, type KernelId, type LinkedRoomCard, type Navigator, type PasskeyPopupEntry } from "@chariox/terminal-domain"
import { exceedsVaultSecretLimit } from "@chariox/terminal-domain/passkeys/passkey-prompts"
import type { PersonLook } from "@chariox/terminal-os-model"
import { loadShellFonts } from "./fonts.js"
import { InteractionCards } from "./lazy-surfaces.js"
import type { InteractionActions } from "./interaction-stripes.js"
import { Overlay } from "./overlay.js"
import { createPasskeyHub, type PasskeyHub } from "./data/passkey-hub.js"
import { SecretKeyInput } from "./secret-key-input.js"
import { mountShellSheets } from "./shell-sheets.js"
import { paintLook } from "./theme-paint.js"
import { reportUiError } from "./ui-error.js"
import { useStore } from "./use-store.js"

/** How long a kernel may take to list its prompts before the link counts as not active. */
const LISTING_GRACE_MS = 15_000

export type SecretPageOptions = {
  readonly navigator: Navigator
  readonly kernelId: KernelId
  readonly interactionId: string
  /** The person's look as this browser keeps it for the first paint. */
  readonly look: PersonLook
}

export function startSecretPage(document: Document, options: SecretPageOptions): () => void {
  const app = document.getElementById("app")
  if (!app) throw new Error("The Chariox document has no #app element to mount the secret page in")
  // Not a copy: rules that come after the page has opened (press-ready.ts) must still reach it.
  const unmountSheets = mountShellSheets(document)
  loadShellFonts(document.fonts)
  const root = document.createElement("div")
  root.className = "terminal-os"
  root.setAttribute("data-ui", "os")
  paintLook(root, options.look)
  // There is no top bar and no Prompt bar on this page: the card is all of it.
  root.style.setProperty("--top-h", "0px")
  root.style.setProperty("--prompt-h", "0px")
  const shell = document.createElement("div")
  shell.className = "shell"
  root.append(shell)
  app.replaceChildren(root)
  app.inert = false
  app.removeAttribute("aria-hidden")
  document.documentElement.dataset.terminalBoot = "ready"
  document.querySelector("[data-terminal-boot-placeholder]")?.remove()
  document.querySelector("[data-terminal-loading-delay]")?.remove()
  const reactRoot = createRoot(shell)
  flushSync(() => reactRoot.render(<SecretPage {...options} />))
  return () => { reactRoot.unmount(); root.remove(); unmountSheets() }
}

type Sending = "idle" | "sending" | "done" | "failed"

const SecretPage = memo(function SecretPage({ navigator, kernelId, interactionId }: SecretPageOptions) {
  const hub = useMemo<PasskeyHub>(() => createPasskeyHub({ openLink: navigator.openViewLink }), [navigator])
  useEffect(() => hub.retain(kernelId), [hub, kernelId])
  const popups = useStore(hub.state)
  const directory = useStore(navigator.directoryPhase)
  const kernelPresent = useSyncExternalStore(
    navigator.kernels.subscribe,
    () => Boolean(navigator.kernels.get().byId[kernelId]),
  )
  const machine = useSyncExternalStore(
    navigator.kernels.subscribe,
    () => {
      const entry = navigator.kernels.get().byId[kernelId]
      return entry?.machineName ?? entry?.name ?? "your machine"
    },
  )
  const live = popups.entries.find(item => item.prompt.interactionId === interactionId && item.prompt.kind === "vault_secret" && item.origin === kernelId)
  // The form stays through a connection that is recovering, so the value being typed is not lost; Send waits for the prompt to be listed again.
  const held = useRef<{ entry: PasskeyPopupEntry; remainingMs: number | null } | null>(null)
  if (live) held.current = { entry: live, remainingMs: live.remainingMs ?? held.current?.remainingMs ?? null }
  const entry = held.current?.entry
  const confirmed = live?.confirmed === true
  // Once the kernel has listed its prompts, a listing without this link's Vault request means the link is not active.
  const listed = popups.listed?.includes(kernelId) === true
  const [sending, setSending] = useState<Sending>("idle")
  // The field holds a value over the limit: it is kept as typed and Send waits until it is shorter.
  const [overLimit, setOverLimit] = useState(false)
  const [listingOver, setListingOver] = useState(false)
  useEffect(() => {
    const timer = setTimeout(() => setListingOver(true), LISTING_GRACE_MS)
    return () => clearTimeout(timer)
  }, [])
  const input = useRef<HTMLInputElement>(null)
  const roomCard = useLinkedRoomCard(navigator, kernelId, interactionId)
  const secretId = useId()
  const [answeredHere, setAnsweredHere] = useState(false)
  // Every state is a card of the same dialog; the page is blank only while the kernel is still listing.
  if (sending === "done") {
    return <Card label="Secret received" quiet><p className="interaction-message">Received by {machine}. You can close this page.</p></Card>
  }
  // A Room card stays while its Room shows it, also after an answer the kernel asked again for (a wrong passphrase);
  // "Answered" only once this page answered it and the Room no longer holds it.
  if (!entry && roomCard !== null && roomCard !== "absent") {
    return <RoomCard linked={roomCard} answer={async (linked, choiceId, reply, username) => { await answerLinkedRoomCard(linked, choiceId, reply, username); setAnsweredHere(true) }} />
  }
  if (!entry && answeredHere && roomCard === "absent") {
    return <Card label="Answered" quiet><p className="interaction-message">Your answer reached {machine}. You can close this page.</p></Card>
  }
  const unreachable = directory.state === "ready" && !kernelPresent
  if (sending === "failed" || (!live && sending === "idle" && (unreachable || (listed && roomCard === "absent") || (listingOver && !entry)))) {
    return <Card label="Link expired" quiet><p className="interaction-message">This link is no longer active. Ask the agent for a new one.</p></Card>
  }
  if (!entry) return null
  const prompt = entry.prompt
  const answer = async (choiceId: string, value?: string) => {
    if (sending === "sending" || !live) return
    setSending("sending")
    try {
      await live.answer(choiceId, value ? { secret: value } : undefined)
      setSending(choiceId === prompt.approveChoiceId ? "done" : "failed")
    } catch (failure) {
      reportUiError("secret-page.answer", failure)
      setSending("idle")
    }
  }
  return (
    <Card label="Value for the Vault">
      <p className="interaction-message">{prompt.message}</p>
      <p className="passkey-popup-meta" role="timer">{approvalCountdown(held.current?.remainingMs)}</p>
      <form className="passkey-popup-form" onSubmit={event => {
        event.preventDefault()
        if (!confirmed) return
        // Keep the unsaved draft in the field until the kernel acknowledges it.
        let value: string | undefined = input.current?.value
        if (value && exceedsVaultSecretLimit(value)) return
        if (value) void answer(prompt.approveChoiceId, value)
        value = undefined
      }}>
        <div className="work-editor-field"><label htmlFor={secretId}>Secret</label><SecretKeyInput id={secretId} inputRef={input} autoComplete="off" disabled={sending === "sending"} dataAttributes={{ "data-autofocus": "", "data-secret-input": "" }} onChange={event => setOverLimit(exceedsVaultSecretLimit(event.currentTarget.value))} /></div>
        <p role="status" className="passkey-popup-meta">{sending === "sending" ? "Waiting for the machine…" : ""}</p>
        <div className="dialog-actions">
          <ActionButton kind="secondary" disabled={sending === "sending" || !confirmed} data-secret-cancel onClick={() => { void answer(prompt.refuseChoiceId) }}>Cancel</ActionButton>
          <ActionButton kind="inverted" type="submit" disabled={sending === "sending" || overLimit || !confirmed} data-secret-send>Send</ActionButton>
        </div>
      </form>
    </Card>
  )
})

/** The card the link names in the Rooms of its kernel that ask for the person: null while they are read, "absent" when none holds it. */
function useLinkedRoomCard(navigator: Navigator, kernelId: KernelId, interactionId: string): LinkedRoomCard | "absent" | null {
  const [found, setFound] = useState<LinkedRoomCard | "absent" | null>(null)
  useEffect(() => followLinkedRoomCard(navigator, kernelId, interactionId, setFound), [navigator, kernelId, interactionId])
  return found
}

/** A Room card answered from its link, drawn as its Room draws it, as the Room shows it now. */
const RoomCard = memo(function RoomCard({ linked, answer }: { readonly linked: LinkedRoomCard; readonly answer: (linked: LinkedRoomCard, choiceId: string, reply?: string, username?: string) => Promise<void> }) {
  const actions = useMemo<InteractionActions>(() => ({
    answer: (_card, choiceId, reply, _files, username) => answer(linked, choiceId, reply, username),
    sudo: async () => { throw new Error("A sudo window is changed in its Room.") },
    // This page shows no passkey prompt: a choice that needs the passkey says so on the card.
    passkey: () => false,
  }), [linked, answer])
  return <Card label={linked.card.title || "Agent needs your action"}><InteractionCards roomId={linked.room.roomId} interactions={[linked.card]} actions={actions} /></Card>
})

const Card = memo(function Card({ label, children, quiet = false }: { readonly label: string; readonly children: React.ReactNode; readonly quiet?: boolean }) {
  // A card with nothing to type in has nothing to focus: the dialog gives its focus back rather than draw a ring.
  useEffect(() => { if (quiet) (document.activeElement as HTMLElement | null)?.blur() }, [quiet])
  // Escape and a click outside close nothing here: the page is the popup.
  return <Overlay label={label} className="app-popup passkey-popup" layer="app-popup-layer" dismissible={false} onClose={() => {}}><div className="app-popup-body">{children}</div></Overlay>
})
