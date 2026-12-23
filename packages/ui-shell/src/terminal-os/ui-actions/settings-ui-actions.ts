// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// S6 UI actions: Settings, Dictation, Notification Center, Subscriptions, Sources, Skills, Extensions, Provider Usage and Developer Tools.
// Exported separately so shell-ui-actions.ts delegates S6 actions here cleanly without bloating the initial bundle.
import {
  roomAppsResource,
  type DictationProvider,
  type KernelDictation,
  type KernelId,
  type Navigator,
  type NotificationSubscriptionMode,
  type OutlineKernel,
  type OutlineRoom,
  type RoomApp,
} from "@chariox/terminal-domain"
import { UiActionFailure } from "@chariox/terminal-domain/dist/ui-surface/ui-surface-hub.js"
import {
  changeKernelSubscription,
  configureKernelDictation,
  listKernelSubscriptions,
  restartKernelBrowser,
  setInboxAgentMute,
  subscribeAgentToNotificationSource,
  updateInboxCardState,
  type BrowserRestartHost,
} from "@chariox/terminal-domain/dist/data/settings-ui-actions.js"
import { themes } from "@chariox/terminal-os-model"

import type { CarrierMode, LinkCarriers } from "../link-developer-tool.js"
import type { SettingsCommand, SettingsCommandResult } from "./settings-commands.js"
import { resolveInstalledApp, type ShellUiContext } from "./shell-ui-actions.js"

/** Extensions on ShellUiContext used by S6 actions (all optional so existing callers stay compatible). */
export interface SettingsUiContext extends ShellUiContext {
  /** Applies a shell theme id, as Settings > Appearance does. */
  readonly setTheme?: (themeId: string) => void
  /** Browser link host for restarting a machine's browser, as Settings > Apps does. */
  readonly roomBrowser?: BrowserRestartHost
  /** Open kernel link carriers for switching auto/direct/relay mode, as LinkDeveloperTool does. */
  readonly linkCarriers?: LinkCarriers
  /** Dispatches a CustomEvent command to mounted S6 views in the shell document. */
  readonly settingsCommand?: (selector: string, command: SettingsCommand) => Promise<SettingsCommandResult>
  readonly navigator: ShellUiContext["navigator"] & Partial<Pick<Navigator, "dictation" | "forgetKernel" | "undoKernelRemoval">>
}

type Input = Readonly<Record<string, unknown>>
type Value = Readonly<Record<string, unknown>>

const text = (input: Input, key: string): string | undefined => typeof input[key] === "string" ? input[key] as string : undefined
const required = (input: Input, key: string): string => text(input, key) ?? fail("invalid_input", `${key} is required`)
const texts = (input: Input, key: string): readonly string[] | undefined => Array.isArray(input[key]) ? (input[key] as unknown[]).filter((each): each is string => typeof each === "string") : undefined
const same = (a: string, b: string) => a.trim().toLowerCase() === b.trim().toLowerCase()
const listed = (names: readonly string[]) => names.length === 0 ? "none" : names.map(name => `"${name}"`).join(", ")

function fail(code: string, message: string): never {
  throw new UiActionFailure(code, message)
}

function kernelNamed(context: SettingsUiContext, machine: string | undefined): OutlineKernel {
  if (machine === undefined) return context.currentKernel ?? fail("machine_not_found", "No machine is open in this shell")
  return context.outline.find(kernel => kernel.id === machine) ?? context.outline.find(kernel => same(kernel.name, machine))
    ?? fail("machine_not_found", `No machine "${machine}". Machines: ${listed(context.outline.map(kernel => kernel.name))}`)
}

function roomNamed(context: SettingsUiContext, machine: string | undefined, room: string): { readonly kernel: OutlineKernel; readonly entry: OutlineRoom } {
  const kernels = machine === undefined ? context.outline : [kernelNamed(context, machine)]
  const all = kernels.flatMap(kernel => kernel.projects.flatMap(project => project.rooms.map(entry => ({ kernel, entry }))))
  const byId = all.filter(found => found.entry.room.id === room)
  const matches = byId.length > 0 ? byId : all.filter(found => same(found.entry.room.title, room))
  if (matches.length === 1) return matches[0]!
  if (matches.length === 0) fail("room_not_found", `No Room "${room}"${machine ? ` on ${kernels[0]!.name}` : ""}`)
  return fail("ambiguous_room", `Several Rooms are called "${room}": on ${listed(matches.map(found => found.kernel.name))}. Name the machine.`)
}

function agentOf(entry: OutlineRoom, agent: string): string {
  const found = entry.agents.find(candidate => candidate.id === agent || candidate.agentRef === agent)
    ?? entry.agents.find(candidate => same(candidate.name ?? "", agent))
  return found?.id ?? fail("agent_not_found", `No agent "${agent}" in Room "${entry.room.title}". Agents: ${listed(entry.agents.map(candidate => candidate.name ?? candidate.id))}`)
}

async function dispatch(context: SettingsUiContext, selector: string, command: SettingsCommand): Promise<SettingsCommandResult> {
  if (!context.settingsCommand) return { ok: false, code: "surface_unavailable", message: "Settings command dispatch is unavailable in this shell." }
  return context.settingsCommand(selector, command)
}

const notOnScreenYet = (result: SettingsCommandResult) => !result.ok && (result.code === "surface_not_open" || result.code === "not_applicable")

/** A command for a view this call has just opened. Settings loads as its own chunk and draws the section after it opens, so the command
 *  goes again on each change to the page until a view takes it; after 5 s it fails with what the page said last. */
async function dispatchToOpened(context: SettingsUiContext, selector: string, command: SettingsCommand): Promise<SettingsCommandResult> {
  let last = await dispatch(context, selector, command)
  const root = context.root?.() as (ParentNode & Node) | undefined
  const Observer = (root?.ownerDocument ?? root as Document | undefined)?.defaultView?.MutationObserver
  if (!notOnScreenYet(last) || !root || !Observer) return last
  return new Promise(resolve => {
    let done = false, sending = false
    const finish = () => { if (done) return; done = true; observer.disconnect(); clearTimeout(timer); resolve(last) }
    const observer = new Observer(() => {
      if (sending || done) return
      sending = true
      void dispatch(context, selector, command).then(result => { sending = false; last = result; if (!notOnScreenYet(result)) finish() })
    })
    observer.observe(root, { childList: true, subtree: true })
    const timer = setTimeout(finish, 5_000)
  })
}

async function dispatchRequired(context: SettingsUiContext, selector: string, command: SettingsCommand): Promise<Value> {
  const result = await dispatch(context, selector, command)
  if (!result.ok) fail(result.code, result.message)
  return result.detail ?? { kind: command.kind }
}

function tomorrowMorningMs(now: number): number {
  const next = new Date(now)
  next.setDate(next.getDate() + 1)
  next.setHours(8, 0, 0, 0)
  return next.getTime()
}

function readRoomApps(context: SettingsUiContext, kernel: OutlineKernel, roomId: string): Promise<readonly RoomApp[]> {
  return new Promise((resolve, reject) => {
    let stop: (() => void) | null = null, done = false, inCall = true, shownInCall = 0
    const finish = (settle: () => void) => { if (done) return; done = true; clearTimeout(timer); stop?.(); settle() }
    const timer = setTimeout(() => finish(() => reject(new UiActionFailure("machine_unreachable", `${kernel.name} did not list its Apps within 10 seconds.`))), 10_000)
    const watching = context.navigator.watchKernelResource(kernel.id, roomAppsResource as never, { roomId } as never, { session_id: roomId }, value => {
      if (inCall && ++shownInCall < 2) return
      finish(() => resolve(value as readonly RoomApp[]))
    })
    inCall = false
    if (done) watching(); else stop = watching
  })
}

/** Runs one S6 action, or returns null when `action` does not belong to S6. */
export async function runSettingsUiAction(context: SettingsUiContext, action: string, input: Input): Promise<Value | null> {
  switch (action) {
    case "settings.theme": {
      const theme = required(input, "theme")
      const match = themes.find(entry => entry.id === theme || same(entry.name, theme))
      if (!match) fail("invalid_theme", `No theme "${theme}". Themes: ${listed(themes.map(entry => entry.id))}`)
      if (context.setTheme) {
        context.setTheme(match.id)
        return { theme: match.id, name: match.name }
      }
      const result = await dispatch(context, "[data-settings-window]", { kind: "setTheme", theme: match.id })
      if (!result.ok) fail(result.code, result.message)
      return { theme: match.id, name: match.name }
    }

    case "settings.add_machine": {
      const what = required(input, "action")
      if (what === "pair") fail("person_only", "Pairing a kernel with a pairing link or relay client token requires the person.")
      const open = what === "open"
      if (!open) return dispatchRequired(context, "[data-settings-window]", { kind: "addMachine", open })
      context.openSettings("machines")
      const result = await dispatchToOpened(context, "[data-settings-window]", { kind: "addMachine", open })
      if (!result.ok) fail(result.code, result.message)
      return result.detail ?? { kind: "addMachine" }
    }

    case "account.sign_in":
    case "account.cancel_sign_in":
    case "account.sign_out": {
      const what = action.slice("account.".length) as "sign_in" | "cancel_sign_in" | "sign_out"
      const mounted = await dispatch(context, "[data-cloud-account]", { kind: "cloudAccount", action: what })
      if (mounted.ok) return mounted.detail ?? { action: what }
      if (!notOnScreenYet(mounted)) fail(mounted.code, mounted.message)
      context.openSettings("machines")
      const result = await dispatchToOpened(context, "[data-cloud-account]", { kind: "cloudAccount", action: what })
      if (!result.ok) fail(result.code, result.message)
      return result.detail ?? { action: what }
    }

    case "settings.kernel": {
      const what = required(input, "action") as "remove" | "confirm_remove" | "cancel_remove" | "undo_remove" | "retry"
      const machine = text(input, "machine")
      const confirm = input.confirm === true
      const kernel = machine !== undefined ? kernelNamed(context, machine) : undefined
      const mounted = await dispatch(context, "[data-settings-window], [data-settings-kernel-inventory]", { kind: "kernel", action: what, ...(kernel ? { kernelId: kernel.id } : {}), ...(confirm ? { confirm: true } : {}) })
      if (mounted.ok) return mounted.detail ?? { action: what, ...(kernel ? { machine: kernel.name } : {}) }
      // Only without an open machine list: a removal the list has tried and failed is not started again behind it.
      if (notOnScreenYet(mounted) && what === "remove" && confirm && kernel && context.navigator.forgetKernel) {
        const result = await context.navigator.forgetKernel(kernel.id)
        if (!result.changed) fail("kernel_remove_failed", result.reason)
        return { action: "remove", machine: kernel.name, removed: true }
      }
      fail(mounted.code, mounted.message)
    }

    case "settings.restart_browser": {
      const kernel = kernelNamed(context, text(input, "machine"))
      if (kernel.shared) fail("shared_machine", `"${kernel.name}" is a shared machine; its browser cannot be restarted here.`)
      const mounted = await dispatch(context, "[data-settings-apps]", { kind: "restartBrowser", kernelId: kernel.id })
      if (mounted.ok) return { machine: kernel.name, restarted: true }
      if (!context.roomBrowser) fail("browser_restart_unavailable", "Browser restart is unavailable in this shell.")
      const outcome = await restartKernelBrowser(context.roomBrowser, kernel.id)
      if (!outcome.ok) fail(outcome.code, outcome.reason)
      return { machine: kernel.name, restarted: true }
    }

    case "dictation.configure": {
      const what = required(input, "action")
      if (what === "unlock_vault" || what === "save_key") {
        fail("person_only", "Unlocking the Vault and saving dictation API keys require the person.")
      }
      const kernel = kernelNamed(context, text(input, "machine"))
      const serviceArg = text(input, "service")
      if (what === "set_service" && !serviceArg) fail("invalid_input", "service is required when action is set_service")
      const service: DictationProvider | null = serviceArg === "none" ? null : serviceArg as DictationProvider
      const mounted = await dispatch(context, "[data-dictation-settings]", {
        kind: "dictation",
        action: what as "set_service" | "download_model",
        kernelId: kernel.id,
        ...(what === "set_service" ? { service } : {}),
      })
      if (mounted.ok) return { machine: kernel.name, action: what, ...(mounted.detail ?? {}) }
      const dictation: KernelDictation | undefined = context.navigator.dictation
      if (!dictation) fail("dictation_unavailable", "Dictation settings are unavailable in this shell.")
      const outcome = await configureKernelDictation(dictation, kernel.id, what as "set_service" | "download_model", service)
      if (!outcome.ok) fail(outcome.code, outcome.reason)
      return { machine: kernel.name, action: what, ...(outcome.detail ?? {}) }
    }

    case "notifications.view": {
      if (input.retry === true) {
        return dispatchRequired(context, '[data-notification-center-load="failed"]', { kind: "notificationsView", retry: true })
      }
      const tab = text(input, "tab") as "inbox" | "subscriptions" | "sources" | undefined
      const grouped = typeof input.grouped === "boolean" ? input.grouped : undefined
      if (tab === undefined && grouped === undefined) fail("invalid_input", "Provide tab, grouped or retry.")
      return dispatchRequired(context, "[data-notification-center]", {
        kind: "notificationsView",
        ...(tab !== undefined ? { tab } : {}),
        ...(grouped !== undefined ? { grouped } : {}),
      })
    }

    case "notifications.card": {
      const what = required(input, "action") as "mark_read" | "mark_unread" | "mark_all_read" | "snooze_hour" | "snooze_tomorrow" | "mute" | "unmute" | "open_in_room" | "read_detail" | "close_detail"
      const cardId = text(input, "card_id")
      const machine = text(input, "machine")
      const kernel = machine !== undefined ? kernelNamed(context, machine) : undefined
      if (what === "read_detail" || what === "close_detail") {
        return dispatchRequired(context, "[data-notice-card]", { kind: "notificationsCard", action: what, ...(cardId ? { cardId } : {}) })
      }
      const mounted = await dispatch(context, "[data-notification-center], [data-notice-card]", {
        kind: "notificationsCard",
        action: what,
        ...(cardId ? { cardId } : {}),
        ...(kernel ? { kernelId: kernel.id } : {}),
      })
      if (mounted.ok) return mounted.detail ?? { action: what, ...(cardId ? { card_id: cardId } : {}) }
      if (what === "open_in_room") {
        const room = text(input, "room")
        if (room) {
          const found = roomNamed(context, machine, room)
          context.openers.openRoom(found.kernel, found.entry)
          return { action: "open_in_room", room: found.entry.room.title, machine: found.kernel.name }
        }
        fail(mounted.code, mounted.message)
      }
      if (what === "mute" || what === "unmute") {
        const room = text(input, "room"), agent = text(input, "agent")
        if (!room || !agent) fail(mounted.code, mounted.message)
        const found = roomNamed(context, machine, room)
        const agentId = agentOf(found.entry, agent)
        const outcome = await setInboxAgentMute(context.navigator, found.kernel.id, found.entry.room.id, agentId, what === "mute")
        if (!outcome.ok) fail(outcome.code, outcome.reason)
        return { action: what, room: found.entry.room.title, agent: agentId, muted: what === "mute" }
      }
      if (cardId && (what === "mark_read" || what === "mark_unread" || what === "snooze_hour" || what === "snooze_tomorrow")) {
        const targetKernel = kernel ?? kernelNamed(context, undefined)
        const change = what === "mark_read" ? { read: true }
          : what === "mark_unread" ? { read: false }
          : what === "snooze_hour" ? { snoozeUntilMs: Date.now() + 3_600_000 }
          : { snoozeUntilMs: tomorrowMorningMs(Date.now()) }
        const outcome = await updateInboxCardState(context.navigator, targetKernel.id, [cardId], change)
        if (!outcome.ok) fail(outcome.code, outcome.reason)
        return { action: what, card_id: cardId, machine: targetKernel.name }
      }
      fail(mounted.code, mounted.message)
    }

    case "notifications.subscription": {
      const what = required(input, "action") as "inspect" | "close_inspector" | "pause" | "resume" | "test" | "set_mode" | "change_subscriber" | "remove" | "open_turn"
      const subscriptionId = text(input, "subscription_id")
      const machine = text(input, "machine")
      const kernel = machine !== undefined ? kernelNamed(context, machine) : undefined
      const mode = text(input, "mode") as NotificationSubscriptionMode | undefined
      const agentId = text(input, "agent")
      const occurrenceId = text(input, "occurrence_id")
      if (what === "set_mode" && !mode) fail("invalid_input", "mode is required when action is set_mode")
      if (what === "change_subscriber" && !agentId) fail("invalid_input", "agent is required when action is change_subscriber")
      const mounted = await dispatch(context, "[data-notification-center], [data-subscriptions-view]", {
        kind: "notificationsSubscription",
        action: what,
        ...(subscriptionId ? { subscriptionId } : {}),
        ...(kernel ? { kernelId: kernel.id } : {}),
        ...(mode ? { mode } : {}),
        ...(agentId ? { agentId } : {}),
        ...(occurrenceId ? { occurrenceId } : {}),
      })
      if (mounted.ok) return mounted.detail ?? { action: what, ...(subscriptionId ? { subscription_id: subscriptionId } : {}) }
      if (what === "inspect" || what === "close_inspector" || what === "open_turn" || !subscriptionId) {
        fail(mounted.code, mounted.message)
      }
      const targetKernel = await resolveSubscriptionKernel(context, kernel, subscriptionId)
      const change = what === "set_mode" ? { action: "set_mode" as const, mode: mode! }
        : what === "change_subscriber" ? { action: "change_subscriber" as const, agentId: agentId! }
        : { action: what }
      const outcome = await changeKernelSubscription(context.navigator, targetKernel.id, subscriptionId, change)
      if (!outcome.ok) fail(outcome.code, outcome.reason)
      return { machine: targetKernel.name, ...(outcome.detail ?? { subscription_id: subscriptionId, action: what }) }
    }

    case "notifications.source": {
      const what = required(input, "action") as "new" | "example" | "start" | "cancel" | "send_change" | "turn_on" | "discard"
      const prompt = text(input, "prompt")
      const example = text(input, "example")
      const machine = text(input, "machine")
      const name = text(input, "name")
      const subscribers = texts(input, "subscribers")
      const selector = what === "new" ? "[data-notification-center]"
        : what === "example" || what === "start" ? "[data-source-create]"
        : what === "send_change" || what === "turn_on" || what === "discard" ? "[data-source-build]"
        : "[data-source-create], [data-source-build], [data-notification-center]"
      return dispatchRequired(context, selector, {
        kind: "notificationsSource",
        action: what,
        ...(prompt !== undefined ? { prompt } : {}),
        ...(example !== undefined ? { example } : {}),
        ...(machine !== undefined ? { machine } : {}),
        ...(name !== undefined ? { name } : {}),
        ...(subscribers !== undefined ? { subscribers } : {}),
      })
    }

    case "notifications.subscribe_source": {
      const { kernel, entry } = roomNamed(context, text(input, "machine"), required(input, "room"))
      const agentId = agentOf(entry, required(input, "agent"))
      const source = required(input, "source")
      const outcome = await subscribeAgentToNotificationSource(context.navigator, kernel.id, entry.room.id, agentId, source)
      if (!outcome.ok) fail(outcome.code, outcome.reason)
      return { machine: kernel.name, room: entry.room.title, ...(outcome.detail ?? { agent: agentId, source }) }
    }

    case "extensions.open_app": {
      const appQuery = required(input, "app")
      const machine = text(input, "machine")
      const requestedKernel = machine !== undefined ? kernelNamed(context, machine) : null
      try {
        const found = await resolveInstalledApp(context, appQuery, machine)
        const mounted = await dispatch(context, "[data-extensions-window]", {
          kind: "extensionsOpenApp",
          app: found.installationId,
          kernelId: found.kernel.id,
        })
        if (mounted.ok) return { opened: found.name, appId: found.appId, installationId: found.installationId, machine: found.kernel.name }
        if (!context.openAppView) fail("app_open_unavailable", "App windows are unavailable in this shell.")
        context.openAppView(found.kernel.id, found.installationId, found.name, found.windowMode)
        return { opened: found.name, appId: found.appId, installationId: found.installationId, machine: found.kernel.name }
      } catch (desktopError) {
        if (desktopError instanceof UiActionFailure && (desktopError.code === "ambiguous_app" || desktopError.code === "machine_not_found")) {
          throw desktopError
        }
        const candidateKernels = requestedKernel ? [requestedKernel] : context.outline
        const roomMatches: { readonly kernel: OutlineKernel; readonly app: RoomApp }[] = []
        for (const kernel of candidateKernels) {
          const room = kernel.projects.flatMap(project => project.rooms)[0]
          if (!room) continue
          const apps = await readRoomApps(context, kernel, room.room.id)
          const byId = apps.filter(app => app.installationId === appQuery)
          const matches = byId.length > 0 ? byId : apps.filter(app => same(app.name, appQuery))
          for (const app of matches) roomMatches.push({ kernel, app })
        }
        if (roomMatches.length === 0) {
          const mounted = await dispatch(context, "[data-extensions-window]", {
            kind: "extensionsOpenApp",
            app: appQuery,
            ...(requestedKernel ? { kernelId: requestedKernel.id } : {}),
          })
          if (mounted.ok) return mounted.detail ?? { opened: appQuery }
          throw desktopError
        }
        if (roomMatches.length > 1) {
          const machines = [...new Set(roomMatches.map(match => match.kernel.name))]
          fail(
            "ambiguous_app",
            machines.length > 1
              ? `Several machines have "${appQuery}": ${listed(machines)}. Name the machine.`
              : `Several Apps are called "${appQuery}"; name one by installation id.`,
          )
        }
        const { kernel, app } = roomMatches[0]!
        const mounted = await dispatch(context, "[data-extensions-window]", {
          kind: "extensionsOpenApp",
          app: app.installationId,
          kernelId: kernel.id,
        })
        if (mounted.ok) return { opened: app.name, installationId: app.installationId, machine: kernel.name }
        if (!context.openAppView) fail("app_open_unavailable", "App windows are unavailable in this shell.")
        context.openAppView(kernel.id, app.installationId, app.name)
        return { opened: app.name, installationId: app.installationId, machine: kernel.name }
      }
    }

    case "skills.view": {
      const tab = text(input, "tab") as "chariox" | "project" | "providers" | undefined
      const what = text(input, "action") as "inspect" | "close_detail" | undefined
      const skill = text(input, "skill")
      const provider = text(input, "provider")
      if (tab === undefined && what === undefined) fail("invalid_input", "Provide tab or action (inspect / close_detail).")
      if (what === "inspect" && !skill) fail("invalid_input", "skill is required when action is inspect.")
      return dispatchRequired(context, "[data-skills-window]", {
        kind: "skillsView",
        ...(tab ? { tab } : {}),
        ...(what ? { action: what } : {}),
        ...(skill ? { skill } : {}),
        ...(provider ? { provider } : {}),
      })
    }

    case "skills.manage": {
      const what = required(input, "action")
      return dispatchRequired(context, "[data-skills-window]", { kind: "skillsManage", action: what, input })
    }

    case "skills.review": {
      const what = required(input, "action") as "confirm" | "cancel"
      return dispatchRequired(context, "[data-skills-window]", { kind: "skillsReview", action: what })
    }

    case "provider.usage": {
      const provider = text(input, "provider")
      const open = typeof input.open === "boolean" ? input.open : undefined
      return dispatchRequired(context, ".system-providers", {
        kind: "providerUsage",
        ...(provider !== undefined ? { provider } : {}),
        ...(open !== undefined ? { open } : {}),
      })
    }

    case "developer.inspector": {
      const target = required(input, "target") as "app" | "link"
      const what = required(input, "action") as "close"
      const selector = target === "app" ? "[data-app-developer-tool]" : "[data-link-developer-tool]"
      return dispatchRequired(context, selector, { kind: "developerInspector", target, action: what })
    }

    case "developer.link_carrier": {
      const kernel = kernelNamed(context, text(input, "machine"))
      const mode = required(input, "mode") as CarrierMode
      if (context.linkCarriers) {
        await context.linkCarriers.setMode(kernel.id, mode)
        return { machine: kernel.name, mode }
      }
      return dispatchRequired(context, "[data-link-developer-tool]", { kind: "developerLinkCarrier", kernelId: kernel.id, mode })
    }

    default:
      return null
  }
}

async function resolveSubscriptionKernel(context: SettingsUiContext, explicit: OutlineKernel | undefined, subscriptionId: string): Promise<OutlineKernel> {
  if (explicit) return explicit
  const matches: OutlineKernel[] = []
  await Promise.all(context.outline.map(async kernel => {
    try {
      const rows = await listKernelSubscriptions(context.navigator, kernel.id)
      if (rows.some(row => row.subscriptionId === subscriptionId)) matches.push(kernel)
    } catch {
      // Unreachable kernels are skipped when no machine was named.
    }
  }))
  if (matches.length === 1) return matches[0]!
  if (matches.length === 0) fail("subscription_not_found", `No notification subscription "${subscriptionId}" found on any connected machine.`)
  return fail("ambiguous_subscription", `Subscription "${subscriptionId}" exists on multiple machines; name the machine.`)
}

/** The shell control id for the pointer & ring for S6 actions, or null if not an S6 action. */
export function settingsUiControl(action: string, _input: Input, focusedWindowId: string | null = null): string | null {
  switch (action) {
    case "account.sign_in":
    case "account.cancel_sign_in":
    case "account.sign_out":
    case "settings.theme":
    case "settings.add_machine":
    case "settings.kernel":
    case "settings.restart_browser":
    case "dictation.configure":
    case "extensions.open_app":
    case "skills.view":
    case "skills.manage":
    case "skills.review":
      return "dock:settings"
    case "notifications.view":
    case "notifications.card":
    case "notifications.subscription":
    case "notifications.source":
      return "dock:notifications"
    case "notifications.subscribe_source":
      return "dock:menu"
    case "developer.inspector":
    case "developer.link_carrier":
      return focusedWindowId ? `window:${focusedWindowId}` : null
    case "provider.usage":
      return null
    default:
      return null
  }
}
