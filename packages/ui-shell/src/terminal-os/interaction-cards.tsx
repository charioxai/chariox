// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { formatCommandApprovalSummary, parseCommandApproval, type ParsedCommandApproval } from "@chariox/kernel-client/command-approval"
import { runtimeCardCopy } from "@chariox/kernel-client/runtime-card-copy"
import { runtimeCardClass } from "@chariox/kernel-client/runtime-card-types"
// What a provider run waits on the person for, a permission prompt or a question, as a card in the agent's
// transcript under the work it asks about. The kernel owns each one, so every client of the Room (and the TUI)
// sees the same card and the first answer closes it.
import { memo, useEffect, useLayoutEffect, useMemo, useRef, useState, type ComponentProps, type ReactNode } from "react"
import { ChunkLoadFailed } from "./chunk-load-failed.js"
import { deferredChunk, useDeferredChunk } from "./deferred-chunk.js"
import { reportUiError } from "./ui-error.js"
import { copyWording, customReplyProblem, isBlockedWorkDecision, isStoppedWork, sanitizeExternalFileName, sudoCardContent, vaultUnlockDurationKey, type RoomInteraction, type RoomInteractionChoice, type VaultUnlockDuration, type VaultUnlockOptions } from "@chariox/terminal-domain"
import { appInstallNoticeSummary, appInstallSummary } from "@chariox/terminal-domain/passkeys/app-install"
import { resolveAccessCardCopy, splitAccessRequester } from "./access-card-copy.js"
import { formatRecentTimestamp } from "./recent-timestamp.js"
import { ActionControl } from "./action-control.js"
import { interactionCardStyles } from "./interaction-card-styles.js"
import { formatLocaleDateTime } from "./locale-format.js"
import { useMinuteNow } from "./minute-tick.js"
import type { InteractionActions } from "./interaction-stripes.js"
import { cancelPhoneField } from "./phone-sheet.js"
import { Overlay } from "./overlay.js"
import { installInteractionCardStyles } from "./shell-sheets.js"

installInteractionCardStyles(interactionCardStyles)
import { useCompact } from "./use-compact.js"
import type { InteractionBrowser } from "./interaction-browser-region.js"
import { VaultUnlockForm } from "./vault-unlock-form.js"
import { PaymentDetail } from "./payment-approval-card.js"
import { AppConfirmationDetail, AppConfirmationSummary, hasAppConfirmationSummary } from "./app-confirmation-card.js"
import { CommandApprovalBody } from "./command-approval-body.js"
import { readPromptFiles } from "./prompt-attachments.js"

const interactionBrowserRegion = deferredChunk("interaction-browser-region.load", () => import("./interaction-browser-region.js"))
type InteractionBrowserRegionProps = ComponentProps<typeof import("./interaction-browser-region.js")["InteractionBrowserRegion"]>

const DeferredInteractionBrowserRegion = memo(function DeferredInteractionBrowserRegion(props: InteractionBrowserRegionProps) {
  const state = useDeferredChunk(interactionBrowserRegion)
  if (state === "loading") return null
  if (state === "failed") return <ChunkLoadFailed message="Browser view did not load." />
  return <state.InteractionBrowserRegion {...props} />
})

// A task the kernel stopped is no question: nobody asked anything, the person may resume it.
const kindLabel = (interaction: RoomInteraction) => isStoppedWork(interaction) ? "Stopped" : interaction.cardType === "kernel_access_grant" ? "Access" : interaction.kind === "permission" ? "Permission" : "Question"

// A title that ends its sentence ("Allow Claude to run a command?") is followed by the message, not by a colon.
const joined = (title: string, message: string) => `${title}${/[?.!]$/.test(title) ? " " : ": "}${message}`
/** Command approval parsed from the shared provider format (OpenCode, Codex, Claude, watched processes). */
const commandApprovalOf = (interaction: RoomInteraction): ParsedCommandApproval | null =>
  interaction.kind === "permission"
  && !interaction.appConfirmation
  && !interaction.appInstall
  && !interaction.payment
  && interaction.cardType !== "sudo_task_approval"
  && !interaction.sudoRequest
    ? parseCommandApproval(interaction.message)
    : null

/** The card's words: the file a request is about is named by its name, first unless the title already says it; the full path stays in the tooltip and the popup. */
/** The kernel names the asking agent and its purpose in the title of a machine request (#1701); the detail shows it above the quoted question. */
const isMachineRequest = (interaction: RoomInteraction) => interaction.id.startsWith("machine-acquisition-")

export function cardText(interaction: RoomInteraction): string {
  // A blocked task's card says what happened in its own words; the stripe's kind already says what it is.
  if (isBlockedWorkDecision(interaction)) return interaction.message
  if (interaction.appInstall) return appInstallNoticeSummary(interaction.appInstall).oneLine
  if (interaction.cardType === "sudo_task_approval" || interaction.sudoRequest) {
    const sudo = sudoCardContent({ title: interaction.title, message: interaction.message, sudoRequest: interaction.sudoRequest })
    return sudo.request ? `${sudo.title} · ${sudo.request}` : sudo.title
  }
  const approval = commandApprovalOf(interaction)
  if (approval) {
    const summary = formatCommandApprovalSummary(approval)
    return interaction.title ? joined(interaction.title, summary) : summary
  }
  const text = interaction.title ? joined(interaction.title, interaction.message) : interaction.message
  const path = /\bFile:\s*(\S+)/.exec(interaction.message)?.[1]
  if (!path) return text
  const name = path.split("/").filter(Boolean).at(-1) ?? path
  const title = (interaction.title || interaction.message).replace(path, name)
  return title.includes(name) ? title : `${name} · ${title}`
}

/** A Vault unlock question offers durations as choices and takes its passphrase in the popup. */
function vaultUnlockOptions(interaction: RoomInteraction): VaultUnlockOptions | null {
  const offered = interaction.choices.filter(choice => choice.unlock !== null)
  if (!interaction.customChoice?.secret || offered.length === 0) return null
  return { durations: offered.map(choice => choice.unlock!), default: (offered.find(choice => choice.style === "primary") ?? offered[0]!).unlock! }
}

/** The choice the request leads with: the one the kernel marks primary; a permission or a payment with none leads with its first answer that is not a refusal. */
const leadingChoice = (interaction: RoomInteraction) => (interaction.choices.find(choice => choice.style === "primary") ?? (interaction.kind === "permission" || interaction.payment ? interaction.choices.find(choice => choice.style !== "danger") : undefined))?.id

// The kernel's limits on the files an App asks for (apps/kernel durable_state/app_file_grants.rs): checked here to say so before the bytes travel.
const MAX_APP_FILES = 8
const MAX_APP_FILE_BYTES = 512 * 1024
// The kernel accepts one answer of at most this many bytes in all.
const MAX_APP_TOTAL_BYTES = 512 * 1024

/** The words a refused answer shows: what the kernel said, or what to do next. */
// The kernel's own sentence, without the relay's wrapping or its code (those stay in the log): never raw error text on screen.
const refusal = (error: unknown) => {
  const sentence = error instanceof Error ? error.message.replace(/\s*\(code=[^)]*\)\s*$/, "").replace(/^local transport `[^`]*` failed:\s*/, "").trim() : ""
  return sentence || "The machine did not take your answer. Try again."
}

/** The browser's own file chooser answers an App's or agent's request for files; the button is the gesture that opens it. */
export const ChooseFilesButton = memo(function ChooseFilesButton({ disabled, compact = true, multiple = true, accept, label, onChosen }: { readonly disabled: boolean; readonly compact?: boolean; readonly multiple?: boolean; readonly accept?: readonly string[]; readonly label?: string; readonly onChosen: (files: readonly File[]) => void }) {
  const input = useRef<HTMLInputElement>(null)
  const text = label ?? (multiple ? "Choose files" : "Choose file")
  const acceptAttr = accept && accept.length > 0 ? accept.join(",") : undefined
  return (
    <>
      <ActionControl action="interaction.answer"><button type="button" className={compact ? "work-icon-action work-choice primary" : "button-inverted"} data-action="choose-files" disabled={disabled} onClick={() => input.current?.click()}>{text}</button></ActionControl>
      <input ref={input} type="file" multiple={multiple} accept={acceptAttr} hidden data-choose-files-input aria-label={text} onChange={event => { const files = Array.from(event.target.files ?? []); event.target.value = ""; onChosen(files) }} />
    </>
  )
})

/** The word on the button beside a typed answer: a folder is approved, on every screen; any other answer is sent. */
export const replyWord = (interaction: RoomInteraction) => interaction.folderPick ? interaction.customChoice?.label : undefined

/** A question's free-text answer ("Something else") on the card itself, as the old UI had it: the person answers without opening the request. A secret reply stays in the popup. */
export const InlineReply = memo(function InlineReply({ custom, primary, disabled, word = "Send", className = "work-inline-reply", onSend }: { readonly custom: NonNullable<RoomInteraction["customChoice"]>; readonly primary: boolean; readonly disabled: boolean; readonly word?: string | undefined; readonly className?: string; readonly onSend: (reply: string) => void }) {
  const [reply, setReply] = useState("")
  // The kernel counts a reply's characters, so the field has no length attribute that would count UTF-16 units.
  const tooShort = reply.trim().length === 0 || customReplyProblem(custom, reply) !== null
  const submitReply = () => { if (!disabled && !tooShort) onSend(reply) }
  return (
    <form className={className} data-inline-reply onSubmit={event => { event.preventDefault(); submitReply() }}>
      <input type="text" autoComplete="off" value={reply} aria-label={custom.label || "Your answer"} title={custom.description} placeholder={custom.placeholder || custom.label || undefined} disabled={disabled} onInput={event => setReply(event.currentTarget.value)} />
      <ActionControl action="interaction.answer"><button type="submit" className={`work-icon-action work-choice${primary ? " primary" : ""}`} data-action="reply-interaction-inline" disabled={disabled || tooShort}>{word}</button></ActionControl>
    </form>
  )
})

/** What a request asks, apart from where its page region currently is: a request the kernel changed under the same id differs. */
const requestSignature = (interaction: RoomInteraction) => JSON.stringify([interaction.requestedAtMs, interaction.kind, interaction.level, interaction.title, interaction.message, interaction.choices.map(choice => [choice.id, choice.label]), interaction.customChoice, interaction.payment ?? null, interaction.appConfirmation ?? null, interaction.appInstall?.requestId ?? null, interaction.filePick?.operationId ?? null, interaction.fileRequest ?? null])

export interface InteractionCardRenderContext {
  readonly interaction: RoomInteraction
  readonly failed: string | null
  readonly now: number
  readonly pending: boolean
  readonly onRead: () => void
  readonly onSend: (choice: { readonly id: string; readonly requiresPasskey?: boolean; readonly unlock?: VaultUnlockDuration | null }, reply?: string) => void
  readonly onChooseFiles: (files: readonly File[]) => void
}

/**
 * Every request is a folded stripe in the pane's work stack: its kind and the start of its words, with its answers on the stripe.
 * Stripes pile up; the words open the request whole as a popup over the pane.
 */
export const InteractionCards = memo(function InteractionCards({ roomId, interactions: allInteractions, actions, askedBy, agentName, roomTitle, machineName, held = false, menu, renderCard }: { readonly roomId: string; readonly interactions: readonly RoomInteraction[]; readonly actions: InteractionActions; readonly askedBy?: (interaction: RoomInteraction) => string | null; readonly agentName?: string; readonly roomTitle?: string; readonly machineName?: string; readonly held?: boolean
  readonly menu?: (interaction: RoomInteraction) => ReactNode
  /** Lazy-loaded custom card renderer (used by the Notification center tiled canvas). */
  readonly renderCard?: (context: InteractionCardRenderContext) => ReactNode }) {
  const interactions = useMemo(() => allInteractions.filter(interaction => runtimeCardClass(interaction.cardType ?? "") !== undefined), [allInteractions])
  const [reading, setReading] = useState<{ id: string; requestedAtMs: number; signature: string } | null>(null)
  const read = (interaction: RoomInteraction) => setReading({ id: interaction.id, requestedAtMs: interaction.requestedAtMs, signature: requestSignature(interaction) })
  const [pending, setPending] = useState<string | null>(null)
  const [problem, setProblem] = useState<{ readonly id: string; readonly text: string } | null>(null)
  // UI-OPTIMISTIC-01: an answered request leaves at once and stays gone until the kernel drops it; a refusal brings it back with the reason.
  // What is hidden is the request as it was answered: one the kernel sends again under the same id, changed, shows and can be answered.
  const [answered, setAnswered] = useState<ReadonlyMap<string, string>>(() => new Map())
  const listed = interactions.map(interaction => `${interaction.id}\t${requestSignature(interaction)}`).join("\n")
  useEffect(() => { setAnswered(rows => { const now = new Set(listed.split("\n")); const kept = [...rows].filter(([id, signature]) => now.has(`${id}\t${signature}`)); return kept.length === rows.size ? rows : new Map(kept) }) }, [listed])
  // A request's age reads in minutes at the finest, so a minute's tick is enough to keep it true.
  const ownerDocRef = useRef<Document | null>(null)
  const shown = interactions.filter(interaction => answered.get(interaction.id) !== requestSignature(interaction))
  const shownKey = shown.map(interaction => interaction.id).join("|")
  useLayoutEffect(() => {
    const doc = ownerDocRef.current ?? (typeof document !== "undefined" ? document : null)
    const view = doc?.defaultView ?? null
    if (!doc || !view) return
    const notify = () => {
      const activeView = doc.defaultView
      const EventCtor = activeView?.Event ?? (typeof Event !== "undefined" ? Event : null)
      if (activeView && EventCtor) doc.dispatchEvent(new EventCtor("chariox:interaction-cards-layout"))
    }
    notify()
    const raf = typeof view.requestAnimationFrame === "function" ? view.requestAnimationFrame(notify) : 0
    return () => {
      if (raf && typeof view.cancelAnimationFrame === "function") view.cancelAnimationFrame(raf)
      // Defer cleanup notice past React unmount removal so listeners see the card gone from the DOM.
      queueMicrotask(notify)
      if (typeof view.requestAnimationFrame === "function") view.requestAnimationFrame(notify)
    }
  }, [shownKey])
  const waiting = interactions.length > 0
  const now = useMinuteNow(waiting)
  const detail = shown.find(interaction => interaction.id === reading?.id && (interaction.kind === "choice" && !interaction.payment && !interaction.appConfirmation ? interaction.requestedAtMs === reading.requestedAtMs : requestSignature(interaction) === reading.signature))
  useEffect(() => { if (!detail) setReading(null) }, [detail])
  if (shown.length === 0) return null
  // A decision a sub-agent holds shows in its room agent's pane, so its card says in its own words who asks.
  const who = (interaction: RoomInteraction) => { const name = askedBy?.(interaction); return name ? `${name} · ` : "" }
  const asker = (interaction: RoomInteraction) => askedBy?.(interaction) ?? agentName ?? "An agent"
  const answerInteraction = async (interaction: RoomInteraction, choice: { readonly id: string; readonly requiresPasskey?: boolean; readonly unlock?: VaultUnlockDuration | null }, reply?: string, username?: string) => {
    setProblem(null)
    if (choice.requiresPasskey) {
      if (!actions.passkey(roomId, interaction.id)) setProblem({ id: interaction.id, text: "This approval needs your Chariox passkey, and this browser did not receive its prompt. Approve it from a terminal that shows the passkey prompt." })
      return
    }
    setPending(interaction.id)
    // An approval that is the act itself (a Vault unlock, a sign-in save, a payment, files, a folder) keeps its card until the answer is in.
    const leaves = !("unlock" in choice && choice.unlock) && !interaction.payment && !interaction.filePick && !(interaction.folderPick && reply !== undefined) && !interaction.hostAction && !interaction.fileExport && !(interaction.customChoice?.username && choice.id === interaction.customChoice.id)
    if (leaves) { setAnswered(rows => new Map([...rows, [interaction.id, requestSignature(interaction)]])); setReading(null) }
    // The kernel removes an answered card; an acknowledgement alone must not close a same-id retry.
    // Accept and Save are the offered act itself: the dedicated request hands the payload to this client, which does it.
    try {
      if (choice.id === "accept_host_action" && actions.acceptHostAction) await actions.acceptHostAction(interaction)
      else if (choice.id === "save_file" && actions.saveFile) await actions.saveFile(interaction)
      else await actions.answer(interaction, choice.id, reply, undefined, username)
      if (!leaves && interaction.customChoice?.username && choice.id === interaction.customChoice.id) setReading(null)
    } catch (error) {
      setAnswered(rows => { const next = new Map(rows); next.delete(interaction.id); return next })
      reportUiError("interaction.answer", error)
      setProblem({ id: interaction.id, text: "unlock" in choice && choice.unlock ? copyWording.unlock.unavailable : refusal(error) })
    } finally { setPending(null) }
  }
  const chooseFiles = async (interaction: RoomInteraction, files: readonly File[]) => {
    setProblem(null)
    if (files.length === 0) return
    setPending(interaction.id)
    try {
      const maxFiles = interaction.fileRequest && !interaction.fileRequest.multiple ? 1 : MAX_APP_FILES
      if (files.length > maxFiles) throw new Error(maxFiles === 1 ? "Choose only one file." : `Choose at most ${maxFiles} files.`)
      const sanitized = files.map(file => {
        const name = sanitizeExternalFileName(file.name)
        if (!name) throw new Error("One of the selected files has an invalid name.")
        return { file, name }
      })
      const large = sanitized.find(({ file }) => file.size > MAX_APP_FILE_BYTES)
      if (large) throw new Error(`${large.name} is larger than ${MAX_APP_FILE_BYTES / 1024} KB. Choose smaller files.`)
      const total = files.reduce((sum, file) => sum + file.size, 0)
      if (total > MAX_APP_TOTAL_BYTES) throw new Error(`These files are ${Math.ceil(total / 1024)} KB together. Choose files that add up to at most ${MAX_APP_TOTAL_BYTES / 1024} KB.`)
      const read = await readPromptFiles(files)
      if (interaction.fileRequest) {
        await actions.answer(
          interaction,
          "files",
          undefined,
          sanitized.map(({ file, name }, at) => ({
            name,
            contents_base64: read[at]!.contents_base64!,
            ...(file.type ? { mime_type: file.type } : {}),
          })),
        )
        setReading(null)
      } else {
        await actions.grantFiles!(interaction, sanitized.map(({ name }, at) => ({ name, contentsBase64: read[at]!.contents_base64! })))
      }
    } catch (error) {
      reportUiError("interaction.grantFiles", error)
      setProblem({ id: interaction.id, text: refusal(error) })
    } finally { setPending(null) }
  }
  return (
    <>
      {shown.map(interaction => {
        const failed = problem?.id === interaction.id ? problem.text : null
        if (renderCard) {
          return renderCard({
            interaction,
            failed,
            now,
            pending: pending === interaction.id,
            onRead: () => read(interaction),
            onSend: (choice, reply) => { void answerInteraction(interaction, choice, reply) },
            onChooseFiles: files => { void chooseFiles(interaction, files) },
          })
        }
        const unlock = vaultUnlockOptions(interaction)
        const tabId = interaction.browserTabId ?? interaction.browserRegion?.tab_id
        const confirming = interaction.appConfirmation
        const hasInlinePreview = Boolean(confirming && hasAppConfirmationSummary(confirming))
        const baseConfirmTitle = confirming ? interaction.title : ""
        const subAsker = askedBy?.(interaction) ?? null
        const confirmTitle = confirming && subAsker && !baseConfirmTitle.includes(subAsker) ? `${subAsker} · ${baseConfirmTitle}` : baseConfirmTitle
        const commandApproval = commandApprovalOf(interaction)
        const commandText = commandApproval
          ? `${who(interaction)}${interaction.title ? joined(interaction.title, formatCommandApprovalSummary(commandApproval)) : formatCommandApprovalSummary(commandApproval)}`
          : null
        const label = confirming ? confirmTitle : interaction.payment ? `${asker(interaction)} wants to pay` : `${who(interaction)}${interaction.title || kindLabel(interaction)}`
        const words = confirming ? confirmTitle : interaction.payment ? `${asker(interaction)} wants to pay at ${interaction.payment.origin.replace(/^https:\/\//, "")}` : commandApproval ? null : `${who(interaction)}${cardText(interaction)}`
        const kind = confirming ? "Confirm" : interaction.payment ? "Payment" : kindLabel(interaction)
        const time = formatRecentTimestamp(interaction.requestedAtMs, now)
        const hasFileChooser = Boolean((interaction.filePick && actions.grantFiles) || interaction.fileRequest)
        const visibleChoices = interaction.choices.filter(choice => (!unlock || choice.unlock === null) && !(choice.id === "choose_files" && interaction.filePick && actions.grantFiles) && !(choice.id === "files" && interaction.fileRequest))
        const leading = leadingChoice(interaction)

        const shortenedMessage = !interaction.appInstall && words !== null && !words.includes(interaction.message)
        const hasInlineReply = Boolean(interaction.customChoice && !unlock && !interaction.customChoice.secret)
        const hasWorkChoice = Boolean(
          (interaction.kind === "choice" && !unlock && tabId && actions.showPage)
          || hasFileChooser
          || visibleChoices.length > 0
          || (!unlock && !confirming && visibleChoices.length === 0)
          || interaction.customChoice,
        )
        return (
          <article key={interaction.id} ref={el => { if (el) ownerDocRef.current = el.ownerDocument }} className="agent-work-item" data-interaction-id={interaction.id} data-interaction-level={interaction.level} data-work-choice={hasWorkChoice ? "true" : undefined} data-has-inline-reply={hasInlineReply ? "true" : undefined} data-has-inline-preview={hasInlinePreview ? "true" : undefined} data-vault-unlock-card={unlock ? true : undefined} data-vault-payment-card={interaction.payment ? true : undefined} data-app-confirmation-card={confirming ? true : undefined} aria-label={label} aria-busy={pending === interaction.id}>
            <span className="work-kind">{kind}</span>
            <ActionControl action="interaction.answer"><button type="button" className="work-copy" data-action="read-interaction" title={shortenedMessage ? interaction.message : undefined} data-tooltip={!shortenedMessage ? (words ?? commandText ?? `${who(interaction)}${joined(interaction.title, interaction.message)}`) : undefined} data-tooltip-overflow={!shortenedMessage ? "span" : undefined} aria-label={`${words ?? commandText ?? `${who(interaction)}${joined(interaction.title, interaction.message)}`}. Read it`} onClick={() => read(interaction)}>
              <span role={failed ? "alert" : undefined}>{failed ?? words ?? (commandApproval ? <>{who(interaction)}{interaction.title ? `${interaction.title} ` : ""}<code className="inline">{commandApproval.command}</code>{commandApproval.extra ? ` · ${commandApproval.extra}` : ""}</> : null)}</span>
            </button></ActionControl>
            {confirming ? <AppConfirmationSummary confirmation={confirming} /> : null}
            <span className="work-actions">
              {time ? <time className="work-countdown" title={`Asked ${formatLocaleDateTime(interaction.requestedAtMs)}`}>{time}</time> : null}
              {interaction.kind === "choice" && !unlock && tabId && actions.showPage ? <ActionControl action="browser.tab_show"><button type="button" className="work-icon-action work-choice" data-action="show-page" disabled={!!interaction.browserRoom && (actions.browser?.room?.roomId!==interaction.browserRoom.session_id || !actions.browser?.host.openRoom)} onClick={() => actions.showPage!(tabId, interaction.browserRegion?.tab_id === tabId ? { interactionId: interaction.id, generation: interaction.browserRegion.generation } : undefined)}>Show page</button></ActionControl> : null}
              {hasFileChooser ? <ChooseFilesButton disabled={pending === interaction.id} multiple={interaction.fileRequest ? interaction.fileRequest.multiple : true} accept={interaction.fileRequest?.accept} onChosen={files => { void chooseFiles(interaction, files) }} /> : null}
              {visibleChoices.map(choice => (
                <ActionControl key={choice.id} action="interaction.answer"><button type="button" className={`work-icon-action work-choice${choice.style === "danger" ? " work-delete danger" : choice.id === leading ? " primary" : ""}`} data-choice-id={choice.id} title={choice.description && choice.description !== choice.label ? choice.description : undefined} aria-description={choice.description} disabled={pending === interaction.id} onClick={() => { void answerInteraction(interaction, choice) }}>{choice.label}</button></ActionControl>
              ))}
              {!unlock && !confirming && visibleChoices.length === 0 ? <ActionControl key="cancel" action="interaction.answer"><button type="button" className="work-icon-action work-choice" data-choice-id="cancel" disabled={pending === interaction.id} onClick={() => { void answerInteraction(interaction, { id: "cancel" }) }}>{runtimeCardCopy.Question.dismiss_label}</button></ActionControl> : null}
              {interaction.customChoice && (unlock || interaction.customChoice.secret) ? (() => { const actionLabel = unlock ? "Unlock" : interaction.customChoice.username ? signInActionLabel(interaction.customChoice.username.action) : interaction.customChoice.label; return <ActionControl action="interaction.answer"><button type="button" className={`work-icon-action work-choice${!unlock && leading === undefined ? " primary" : ""}`} data-action="reply-interaction" title={interaction.customChoice.description && interaction.customChoice.description !== actionLabel ? interaction.customChoice.description : undefined} aria-description={interaction.customChoice.description} disabled={pending === interaction.id} onClick={() => read(interaction)}>{actionLabel}</button></ActionControl> })() : null}
              {interaction.customChoice && !unlock && !interaction.customChoice.secret ? <InlineReply key={interaction.id} custom={interaction.customChoice} word={replyWord(interaction)} primary={leading === undefined} disabled={pending === interaction.id} onSend={reply => { void answerInteraction(interaction, { id: interaction.customChoice!.id }, reply) }} /> : null}
              {menu?.(interaction)}
            </span>
          </article>
        )
      })}
      {detail ? <InteractionDetail key={detail.id} browser={actions.browser} interaction={detail} asker={asker(detail)} askedByName={askedBy?.(detail) ?? null} room={roomTitle || null} machine={machineName || null} pending={held || pending === detail.id} problem={problem?.id === detail.id ? problem.text : null} noDanger={Boolean(renderCard)} onChoose={(choice, reply, username) => { void answerInteraction(detail, choice, reply, username) }} onClose={() => setReading(null)} {...((actions.grantFiles && detail.filePick) || detail.fileRequest ? { onFiles: (files: readonly File[]) => { void chooseFiles(detail, files) } } : {})} {...(actions.inspectConfirmationInput ? { onInspectFullInput: () => actions.inspectConfirmationInput!(detail) } : {})} /> : null}
    </>
  )
})

const signInActionLabel = (action: "save" | "sign_in" | undefined): string =>
  action === "sign_in" ? runtimeCardCopy.credential_secret.sign_in_action : runtimeCardCopy.credential_secret.save_action

const signInBindingHost = (siteOrigin: string | undefined): string | null => {
  if (!siteOrigin) return null
  try {
    const parsed = new URL(siteOrigin)
    return parsed.host || siteOrigin
  } catch {
    return siteOrigin
  }
}

const InteractionDetail = memo(function InteractionDetail({ browser, interaction, asker, askedByName = null, room, machine, pending, problem, noDanger = false, onChoose, onFiles, onInspectFullInput, onClose }: { readonly browser?: InteractionBrowser; readonly interaction: RoomInteraction; readonly asker: string; readonly askedByName?: string | null; readonly room: string | null; readonly machine: string | null; readonly pending: boolean; readonly problem: string | null; readonly noDanger?: boolean; readonly onChoose: (choice: RoomInteractionChoice | { readonly id: string; readonly requiresPasskey?: false }, reply?: string, username?: string) => void; readonly onFiles?: (files: readonly File[]) => void; readonly onInspectFullInput?: () => Promise<string>; readonly onClose: () => void }) {
  const compact = useCompact()
  const unlock = vaultUnlockOptions(interaction)
  const custom = unlock ? null : interaction.customChoice
  const signIn = Boolean(custom?.secret && custom.username)
  const signInHost = signIn ? signInBindingHost(custom?.username?.siteOrigin) : null
  const [username, setUsername] = useState(() => custom?.username?.value ?? "")
  const [reply, setReply] = useState("")
  const [validation, setValidation] = useState<{ readonly field: "username" | "password"; readonly text: string } | null>(null)
  const usernameInput = useRef<HTMLInputElement>(null)
  const passwordInput = useRef<HTMLInputElement>(null)
  const describedChoices = [...interaction.choices, ...(custom ? [custom] : [])].filter(choice => choice.description)
  const requesterInfo = interaction.requester ? splitAccessRequester(interaction.requester) : null
  const showAccessOrigin = interaction.cardType === "kernel_access_grant" || requesterInfo !== null
  const resolved = showAccessOrigin
    ? resolveAccessCardCopy(interaction.title ?? undefined, interaction.message, machine ?? undefined)
    : { title: interaction.title ?? undefined, message: interaction.message }
  // The kernel counts a reply's characters, so the field has no length attribute that would count UTF-16 units.
  const tooShort = custom !== null && (reply.trim().length === 0 || customReplyProblem(custom, reply) !== null)
  const submitSignIn = () => {
    if (!custom || pending) return
    const trimmedUser = username.trim()
    if (!trimmedUser) {
      const label = (custom.username?.label || runtimeCardCopy.credential_secret.username_label).toLowerCase()
      setValidation({ field: "username", text: runtimeCardCopy.credential_secret.missing_field_error.replace("{field}", () => label) })
      usernameInput.current?.focus()
      return
    }
    // Rule 12: existing site passwords can be any non-empty length; only an empty box is refused.
    if (!reply.length) {
      const label = (custom.label || runtimeCardCopy.credential_secret.password_label).toLowerCase()
      setValidation({ field: "password", text: runtimeCardCopy.credential_secret.missing_field_error.replace("{field}", () => label) })
      passwordInput.current?.focus()
      return
    }
    setValidation(null)
    onChoose({ id: custom.id }, reply, trimmedUser)
  }
  const hasBrowserRegion = Boolean(interaction.browserRegion && browser)
  const appInstallNotice = interaction.appInstall ? appInstallNoticeSummary(interaction.appInstall) : null
  const appInstallDetail = interaction.appInstall ? appInstallSummary(interaction.appInstall) : null
  const sudo = (interaction.cardType === "sudo_task_approval" || interaction.sudoRequest)
    ? sudoCardContent({ title: interaction.title, message: interaction.message, sudoRequest: interaction.sudoRequest, sessionAlias: room })
    : null
  const sudoLabels = sudo ? [room ?? sudo.room, machine].filter((value): value is string => Boolean(value)) : []
  const commandApproval = commandApprovalOf(interaction)
  return (
    <Overlay label={appInstallNotice ? appInstallNotice.heading : sudo ? sudo.title : (resolved.title || kindLabel(interaction))} className={hasBrowserRegion ? "app-popup work-editor-popup browser-region-popup" : "app-popup work-editor-popup"} layer={hasBrowserRegion ? "app-popup-layer browser-region-popup-layer" : "app-popup-layer"} deferFocus={compact ? "after-transition" : false} onClose={onClose}>
      <div data-interaction-detail={interaction.id} data-signin-card={signIn ? "true" : undefined}>
        <div className="app-popup-body">
          {showAccessOrigin && machine ? <p className="passkey-popup-meta" data-interaction-target-machine><strong>{runtimeCardCopy.kernel_access_grant.target_machine_label}:</strong> {machine}</p> : null}
          {isMachineRequest(interaction) && interaction.title ? <p className="interaction-message">{interaction.title}</p> : null}
          {appInstallNotice && appInstallDetail ? <>
            <h3 className="app-install-heading" data-app-install-heading>{appInstallNotice.heading}</h3>
            {appInstallDetail.detail ? <p className="passkey-popup-meta">{appInstallDetail.detail}</p> : null}
            <ul className="passkey-popup-meta" data-app-install-access>{appInstallDetail.access.map(line => <li key={line}>{line}</li>)}</ul>
            {appInstallDetail.data ? <p className="passkey-popup-meta" data-app-install-data>{appInstallDetail.data}</p> : null}
          </> : interaction.appConfirmation ? <AppConfirmationDetail confirmation={interaction.appConfirmation} asker={asker} title={askedByName && !interaction.title.includes(askedByName) ? `${askedByName} · ${interaction.title}` : interaction.title} {...(onInspectFullInput ? { onInspectFullInput } : {})} /> : interaction.payment ? <PaymentDetail payment={interaction.payment} asker={asker} room={room} /> : sudo ? <>
            <p className="sudo-card-title" data-sudo-title>{sudo.title}</p>
            {sudoLabels.length > 0 ? <div className="sudo-card-labels" data-sudo-labels>{sudoLabels.map(value => <small key={value} className="sudo-card-label">{value}</small>)}</div> : null}
            {sudo.request ? <p className="interaction-message" data-sudo-request>{sudo.request}</p> : null}
            {sudo.policy || sudo.fullTask ? (
              <details className="sudo-card-details" data-sudo-details>
                <summary>Details</summary>
                {sudo.policy ? <p className="passkey-popup-meta" data-sudo-policy>{sudo.policy}</p> : null}
                {sudo.fullTask ? <pre className="interaction-message">{sudo.fullTask}</pre> : null}
              </details>
            ) : null}
          </> : commandApproval ? <CommandApprovalBody approval={commandApproval} /> : signIn ? <>
            {resolved.title ? <h3 className="signin-card-title" data-signin-title>{resolved.title}</h3> : null}
            <p className="signin-card-subtitle" data-signin-subtitle>{signInHost ? runtimeCardCopy.credential_secret.vault_binding_subtitle.replace("{host}", () => signInHost) : resolved.message}</p>
          </> : <p className="interaction-message">{resolved.message}</p>}
          {requesterInfo ? <div className="passkey-popup-requester" data-interaction-requester>
            {machine && interaction.cardType === "kernel_access_grant" ? <p className="passkey-popup-meta">{runtimeCardCopy.kernel_access_grant.origin_machine_label}: {machine}</p> : null}
            <p className="passkey-popup-meta">{requesterInfo.summary}</p>
            {requesterInfo.details.length > 0 ? <details className="passkey-popup-details" data-interaction-requester-details>
              <summary>{runtimeCardCopy.kernel_access_grant.details_label}</summary>
              {requesterInfo.details.map(line => <p key={line} className="passkey-popup-meta">{line}</p>)}
            </details> : null}
          </div> : null}
          {interaction.browserRegion && browser ? <DeferredInteractionBrowserRegion region={interaction.browserRegion} roomBinding={interaction.browserRoom} browser={browser} onOpenFullTab={tabId => { browser.openFullTab(tabId, interaction.browserRegion!.generation, interaction.id, interaction.browserRoom ? { binding: interaction.browserRoom, region: interaction.browserRegion! } : undefined); onClose() }} /> : null}
          {unlock ? <VaultUnlockForm options={unlock} label={interaction.customChoice!.label} action="Unlock" busy={pending} notice={problem} onUnlock={(passphrase, duration) => {
            const choice = interaction.choices.find(item => item.unlock && vaultUnlockDurationKey(item.unlock) === vaultUnlockDurationKey(duration))
            if (choice) onChoose(choice, passphrase)
          }}>
            {interaction.choices.filter(choice => choice.unlock === null).map(choice => <ActionControl key={choice.id} action="interaction.answer"><button type="button" className={!noDanger && choice.style === "danger" ? "button-danger" : "button-secondary"} data-choice-id={choice.id} disabled={pending} onClick={() => onChoose(choice)}>{choice.label}</button></ActionControl>)}
          </VaultUnlockForm> : null}
          {custom && signIn ? (
            <>
              <label className="work-editor-field"><span>{custom.username!.label}</span>
                <input ref={usernameInput} className="ui-input" type="text" autoComplete="username" autoCapitalize="none" autoCorrect="off" spellCheck={false} data-autofocus={!compact && !custom.username!.value ? true : undefined} data-signin-username aria-invalid={validation?.field === "username" || undefined} aria-label={custom.username!.label} value={username} placeholder={custom.username!.placeholder || runtimeCardCopy.credential_secret.username_placeholder} disabled={pending} onKeyDown={event => { if (cancelPhoneField(event, () => setUsername(""))) return; if (event.key === "Enter" && !event.nativeEvent.isComposing) { event.preventDefault(); passwordInput.current?.focus() } }} onInput={event => { setUsername(event.currentTarget.value); if (validation?.field === "username") setValidation(null) }} />
                {validation?.field === "username" ? <span className="interaction-field-error" role="alert" data-signin-username-error>{validation.text}</span> : null}
              </label>
              <label className="work-editor-field"><span>{custom.label || runtimeCardCopy.credential_secret.password_label}</span>
                <input ref={passwordInput} className="ui-input" type="password" autoComplete="current-password" data-autofocus={!compact && custom.username!.value ? true : undefined} data-signin-password aria-invalid={validation?.field === "password" || undefined} aria-label={custom.label || runtimeCardCopy.credential_secret.password_label} value={reply} placeholder={custom.placeholder || runtimeCardCopy.credential_secret.password_placeholder} disabled={pending} onKeyDown={event => { if (cancelPhoneField(event, () => setReply(""))) return; if (event.key === "Enter" && !event.nativeEvent.isComposing) { event.preventDefault(); submitSignIn() } }} onInput={event => { setReply(event.currentTarget.value); if (validation?.field === "password") setValidation(null) }} />
                {validation?.field === "password" ? <span className="interaction-field-error" role="alert" data-signin-password-error>{validation.text}</span> : null}
              </label>
            </>
          ) : custom ? (
            <label className="work-editor-field">{custom.secret ? <span>{custom.label}</span> : null}
              {custom.secret
                ? <input className="ui-input" data-autofocus type="password" onKeyDown={event => { cancelPhoneField(event, () => setReply("")) }} aria-label={custom.label} autoComplete="off" value={reply} placeholder={custom.placeholder} onInput={event => setReply(event.currentTarget.value)} />
                // Enter sends the reply and Shift+Enter breaks the line; Esc stays with the popup.
                : <textarea className="ui-textarea" rows={4} autoFocus value={reply} aria-label={custom.label || "Your answer"} placeholder={custom.placeholder || custom.label || undefined} onInput={event => setReply(event.currentTarget.value)} onKeyDown={event => { if (cancelPhoneField(event, () => setReply(""))) return; if (event.key === "Enter" && !event.shiftKey && !event.nativeEvent.isComposing) { event.preventDefault(); if (!pending && !tooShort) onChoose({ id: custom.id }, reply) } }} />}
            </label>
          ) : null}
          {describedChoices.length ? <dl className="interaction-message">
            {describedChoices.map(choice => <div key={choice.id}><dt>{choice.label}</dt><dd>{choice.description}</dd></div>)}
          </dl> : null}
          {!unlock && problem ? <p className="interaction-problem" role="alert">{problem}</p> : null}
          {!unlock ? <div className="dialog-actions">
            {(interaction.filePick || interaction.fileRequest) && onFiles ? <ChooseFilesButton disabled={pending} compact={false} multiple={interaction.fileRequest ? interaction.fileRequest.multiple : true} accept={interaction.fileRequest?.accept} onChosen={onFiles} /> : null}
            {interaction.choices.filter(choice => !(choice.id === "choose_files" && interaction.filePick && onFiles) && !(choice.id === "files" && interaction.fileRequest && onFiles)).map(choice => <ActionControl key={choice.id} action="interaction.answer"><button key={choice.id} type="button" data-choice-id={choice.id} disabled={pending} className={!noDanger && !signIn && choice.style === "danger" ? "button-danger" : choice.style === "primary" ? "button-inverted" : "button-secondary"} onClick={() => onChoose(choice)}>{choice.label}</button></ActionControl>)}
            {!interaction.appConfirmation && interaction.choices.filter(choice => !(choice.id === "choose_files" && interaction.filePick && onFiles) && !(choice.id === "files" && interaction.fileRequest && onFiles)).length === 0 ? <ActionControl action="interaction.answer"><button type="button" data-choice-id="cancel" disabled={pending} className="button-secondary" onClick={() => onChoose({ id: "cancel" })}>{runtimeCardCopy.Question.dismiss_label}</button></ActionControl> : null}
            {custom && signIn ? <ActionControl action="interaction.answer"><button type="button" className="button-inverted" data-signin-submit disabled={pending} onClick={submitSignIn}>{signInActionLabel(custom.username?.action)}</button></ActionControl>
              : custom ? <ActionControl action="interaction.answer"><button type="button" className="button-inverted" disabled={pending || tooShort} onClick={() => onChoose({ id: custom.id }, reply)}>{custom.label || "Send"}</button></ActionControl> : null}
          </div> : null}
        </div>
      </div>
    </Overlay>
  )
})
