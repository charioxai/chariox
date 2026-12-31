import type { TriggerDelivery } from "@chariox/kernel-client/kernel-types"
import {
  BoxRenderable,
  MouseButton,
  TextAttributes,
  TextRenderable,
} from "@opentui/core"
import { setTimeout as startTimeout } from "node:timers"

import type {
  AgentInstance,
  RuntimeInteraction,
} from "./cli-types.js"
import { formatCommandApprovalLines, parseCommandApproval } from "@chariox/kernel-client/command-approval"
import { providerLoginLines } from "@chariox/kernel-client/provider-login-projection"
import { customChoiceLine } from "./interaction-custom-choice-render.js"
import type { ProviderLoginStripState } from "./provider-login-interaction-controller.js"
import { renderProviderLoginStrip } from "./provider-login-strip-renderer.js"
import {
  queuedPromptActionLabel,
  queuedPromptActionState,
  queuedPromptMetaLabel,
  queuedPromptTitleLabel,
} from "@chariox/kernel-client/queued-prompt-controls"
import { triggerPromptOriginLabel, type AgentTriggerStripItem } from "@chariox/kernel-client/agent-trigger-state"
import type { QueuedPromptStripItem } from "@chariox/kernel-client/queued-prompt-strip-state"
import type { QueuedJob } from "@chariox/kernel-client/queued-jobs"
import { theme } from "./theme.js"

/** `running` counts the sub-agents in a turn; with any, the row ("3 sub-agents running ×") ends in an × that stops them all. */
export type SubAgentStripeItem = { text: string; needsYou: boolean; running: number; open: () => void; cancelRunning: () => void }

type InteractionStripRenderOptions = {
  renderer: ConstructorParameters<typeof BoxRenderable>[0]
  primaryBox: BoxRenderable | undefined
  auxiliaryBoxes: Array<BoxRenderable | undefined>
  visibleAgents: Array<AgentInstance | null | undefined>
  maxAgentsPerScreen: number
  focusedAgentId: string | null
  activeInteractionForAgent: (agentId: string | null | undefined) => RuntimeInteraction | null
  /** Who asks, for a sub-agent's decision shown in the room agent's panel; null when the panel's own agent asks. */
  askingAgentLabel?: (interaction: RuntimeInteraction) => string | null
  selectedChoiceIndex: (interactionId: string) => number
  setSelectedChoiceIndex: (interactionId: string, index: number) => void
  customReply: (interactionId: string) => string
  customEditing: (interactionId: string) => boolean
  queuedPromptStripItemsForAgent: (agentId: string | null | undefined) => readonly QueuedPromptStripItem[]
  /** The room agent's sub-agents stripe: first in its stack; a click opens the list card. */
  subAgentStripeForAgent?: (agentId: string | null | undefined) => SubAgentStripeItem | null
  /** Commands of the agent waiting for room, in line order. */
  queuedJobsForAgent?: (agentId: string | null | undefined) => readonly QueuedJob[]
  onQueuedJobAction?: (job: QueuedJob, action: "remote" | "stop") => void
  /** An approved machine request still reaching the service, or one that expired: its card is gone, its status stays. */
  machineApprovalLinesForAgent?: (agentId: string | null | undefined) => readonly string[]
  selectedQueuedPromptIndexForAgent: (agentId: string | null | undefined) => number
  onQueuedPromptAction: (item: QueuedPromptStripItem, action: "steer" | "cancel") => void
  agentTriggerStripItemsForAgent: (agentId: string | null | undefined) => readonly AgentTriggerStripItem[]
  unconfirmedTriggerDeliveriesForAgent?: (agentId: string | null | undefined) => readonly TriggerDelivery[]
  providerLoginState?: (interaction: RuntimeInteraction) => ProviderLoginStripState | null
  /** Focuses a login's code field the first time it is shown. */
  focusCustomChoiceOnce?: (interactionId: string, index: number, requestedAtMs: number) => void
  onProviderLoginLinkClick?: (interaction: RuntimeInteraction) => void
}

export function renderAgentInteractionStrips(options: InteractionStripRenderOptions): void {
  renderInteractionStrip(options, options.primaryBox, options.visibleAgents[0] ?? null)
  for (let slotIndex = 0; slotIndex < options.maxAgentsPerScreen - 1; slotIndex += 1) {
    renderInteractionStrip(
      options,
      options.auxiliaryBoxes[slotIndex],
      options.visibleAgents[slotIndex + 1] ?? null,
    )
  }
}

const stripViews = new WeakMap<BoxRenderable, string>()

function renderInteractionStrip(
  options: InteractionStripRenderOptions,
  box: BoxRenderable | undefined,
  agent: AgentInstance | null | undefined,
): void {
  if (!box || box.isDestroyed || (options.renderer as { isDestroyed?: boolean }).isDestroyed) {
    return
  }
  const interaction = options.activeInteractionForAgent(agent?.id ?? null)
  const queuedPrompts = options.queuedPromptStripItemsForAgent(agent?.id ?? null)
  const subAgents = options.subAgentStripeForAgent?.(agent?.id ?? null) ?? null
  const queuedJobs = options.queuedJobsForAgent?.(agent?.id ?? null) ?? []
  const machineApprovals = options.machineApprovalLinesForAgent?.(agent?.id ?? null) ?? []
  const triggers = options.agentTriggerStripItemsForAgent(agent?.id ?? null)
  const deliveries = options.unconfirmedTriggerDeliveriesForAgent?.(agent?.id ?? null) ?? []
  const visible = Boolean(interaction) || subAgents !== null || queuedPrompts.length > 0 || queuedJobs.length > 0 || machineApprovals.length > 0 || triggers.length > 0 || deliveries.length > 0
  box.visible = visible
  box.flexDirection = "column"
  box.gap = 0
  box.paddingLeft = visible ? 1 : 0
  box.paddingRight = visible ? 1 : 0
  box.paddingTop = interaction ? 0 : 0
  box.paddingBottom = interaction ? 0 : 0
  box.backgroundColor = theme.backgroundElement
  const focused = agent?.id === options.focusedAgentId
  const selectedQueuedPromptIndex = focused
    ? options.selectedQueuedPromptIndexForAgent(agent?.id ?? null)
    : -1
  const providerLogin = interaction ? options.providerLoginState?.(interaction) ?? null : null
  // Ordinary output can announce the same work stack repeatedly. Preserve its
  // native renderables; rebuilding a full queue delays the next input event.
  const view = providerLogin ? null : JSON.stringify([
    agent?.id, focused, interaction, interaction && options.askingAgentLabel?.(interaction),
    interaction && [options.selectedChoiceIndex(interaction.id), options.customReply(interaction.id), options.customEditing(interaction.id)],
    queuedPrompts, selectedQueuedPromptIndex, subAgents, queuedJobs, machineApprovals, triggers, deliveries,
  ])
  if (view !== null && stripViews.get(box) === view) return
  for (const child of [...box.getChildren()]) {
    box.remove(String(child.id))
    child.destroyRecursively?.()
  }
  if (!visible) {
    if (view !== null) stripViews.set(box, view); else stripViews.delete(box)
    box.requestRender?.()
    return
  }
  renderQueuedJobStrip(options, box, queuedJobs)
  for (const line of machineApprovals) box.add(new TextRenderable(options.renderer, { content: line, fg: theme.textMuted, wrapMode: "word" }))
  if (interaction && providerLogin) {
    if (focused && providerLogin.view.takesCode) {
      options.focusCustomChoiceOnce?.(interaction.id, interaction.choices.length, interaction.requested_at_ms)
    }
    renderProviderLoginStrip({
      renderer: options.renderer,
      container: box,
      interaction,
      state: providerLogin,
      focused,
      selectedIndex: options.selectedChoiceIndex(interaction.id),
      reply: options.customReply(interaction.id),
      editing: options.customEditing(interaction.id),
      now: Date.now(),
      onLinkClick: () => options.onProviderLoginLinkClick?.(interaction),
    })
  } else if (interaction) {
    const asking = options.askingAgentLabel?.(interaction) ?? null
    const titleLine = new TextRenderable(options.renderer, {
      wrapMode: "char",
      fg: interaction.level === "critical"
        ? theme.error
        : interaction.level === "warning"
          ? theme.warning
          : theme.info,
      attributes: TextAttributes.BOLD,
    })
    const titlePrefix = interaction.level.toUpperCase()
    titleLine.content = [titlePrefix, asking, interaction.title].filter(Boolean).join(" • ")
    const messageLine = new TextRenderable(options.renderer, {
      wrapMode: "word",
      fg: theme.text,
    })
    const timeoutSuffix = interaction.timeout_sec
      ? ` • timeout ${interaction.timeout_sec}s`
      : ""
    const commandApproval = interaction.kind === "permission" ? parseCommandApproval(interaction.message) : null
    const messageBody = commandApproval ? formatCommandApprovalLines(commandApproval) : interaction.message
    messageLine.content = `${messageBody}${interaction.provider_login ? "\n" + providerLoginLines(interaction.provider_login).join("\n") : ""}${timeoutSuffix}`
    box.add(titleLine)
    box.add(messageLine)
    renderInteractionChoices(options, box, interaction, focused)
  }
  if (subAgents) renderSubAgentStripe(options, box, subAgents)
  renderQueuedPromptStrip(options, box, queuedPrompts, focused, selectedQueuedPromptIndex)
  renderAgentTriggerStrip(options, box, triggers)
  for (const delivery of deliveries) {
    box.add(new TextRenderable(options.renderer, {
      content: [triggerPromptOriginLabel(delivery.origin) ?? delivery.origin, "Not confirmed", delivery.busy_policy, `/trigger resend ${delivery.prompt_id}`].join(" · "),
      fg: theme.warning,
      wrapMode: "word",
    }))
  }
  if (view !== null) stripViews.set(box, view); else stripViews.delete(box)
  box.requestRender?.()
}

/** One row for all of the room agent's sub-agents, in the design of the other work rows: the plain counts, needs you
 * first. A click opens the list card, never a decision; the × at its end stops every running sub-agent. */
function renderSubAgentStripe(
  options: InteractionStripRenderOptions,
  container: BoxRenderable,
  stripe: SubAgentStripeItem,
): void {
  const row = new BoxRenderable(options.renderer, {
    width: "100%",
    flexDirection: "row",
    gap: 1,
    flexShrink: 0,
  })
  const kind = new TextRenderable(options.renderer, {
    content: "Agents",
    fg: stripe.needsYou ? theme.warning : theme.info,
    attributes: TextAttributes.BOLD,
    wrapMode: "none",
  })
  kind.flexShrink = 0
  row.add(kind)
  const copy = new TextRenderable(options.renderer, {
    content: stripe.text,
    fg: theme.text,
    wrapMode: "word",
  })
  copy.flexBasis = 0
  copy.flexGrow = 1
  copy.flexShrink = 1
  row.add(copy)
  if (stripe.running > 0) {
    const cancel = new TextRenderable(options.renderer, {
      content: "×",
      fg: theme.primary,
      attributes: TextAttributes.BOLD,
      wrapMode: "none",
    })
    cancel.flexShrink = 0
    cancel.onMouseUp = (event) => {
      if (event.button !== MouseButton.LEFT) return
      event.stopPropagation()
      startTimeout(stripe.cancelRunning, 0)
    }
    row.add(cancel)
  }
  row.onMouseUp = (event) => {
    if (event.button !== MouseButton.LEFT) return
    event.stopPropagation()
    startTimeout(stripe.open, 0)
  }
  container.add(row)
}

/** One row per command waiting for room, first in the stack: the kernel's
 * state, so every client shows the same rows. */
function renderQueuedJobStrip(
  options: InteractionStripRenderOptions,
  container: BoxRenderable,
  jobs: readonly QueuedJob[],
): void {
  for (const job of jobs) {
    const row = new BoxRenderable(options.renderer, {
      width: "100%",
      flexDirection: "row",
      gap: 1,
      flexShrink: 0,
    })
    const kind = new TextRenderable(options.renderer, {
      content: "Queued",
      fg: theme.info,
      attributes: TextAttributes.BOLD,
      wrapMode: "none",
    })
    kind.flexShrink = 0
    row.add(kind)
    const copy = new TextRenderable(options.renderer, {
      content: `${job.command} · ${job.wait}`,
      fg: theme.text,
      wrapMode: "word",
    })
    copy.flexBasis = 0
    copy.flexGrow = 1
    copy.flexShrink = 1
    row.add(copy)
    if (job.remoteAvailable && job.rate) {
      const rate = new TextRenderable(options.renderer, { content: job.rate, fg: theme.textMuted, wrapMode: "none" }); rate.flexShrink = 0; row.add(rate)
    }
    if (options.onQueuedJobAction) {
      if (job.remoteAvailable) row.add(renderQueuedJobAction(options, job, "remote", "Run on a VM"))
      row.add(renderQueuedJobAction(options, job, "stop", "Stop"))
    }
    container.add(row)
  }
}

function renderQueuedJobAction(options: InteractionStripRenderOptions, job: QueuedJob, action: "remote" | "stop", label: string): TextRenderable {
  const text = new TextRenderable(options.renderer, { content: `[${label}]`, fg: theme.primary, attributes: TextAttributes.BOLD, wrapMode: "none" })
  text.flexShrink = 0
  text.onMouseUp = event => {
    if (event.button !== MouseButton.LEFT) return
    event.stopPropagation()
    startTimeout(() => options.onQueuedJobAction?.(job, action), 0)
  }
  return text
}

function renderAgentTriggerStrip(
  options: InteractionStripRenderOptions,
  container: BoxRenderable,
  triggers: readonly AgentTriggerStripItem[],
): void {
  for (const trigger of triggers) {
    const state = trigger.done ? "done" : trigger.enabled
      ? trigger.localUrl ?? (trigger.offline ? "offline" : `next ${new Date(trigger.nextRunAtMs ?? 0).toLocaleTimeString([], { hour: "2-digit", minute: "2-digit", second: "2-digit" })}`)
      : "off"
    container.add(new TextRenderable(options.renderer, {
      content: [`⏱ ${trigger.label}`, trigger.busyPolicy, state, `${trigger.fired} fired`, trigger.id]
        .join(" · ") + (trigger.lastError ? ` · ${trigger.lastError}` : ""),
      fg: trigger.lastError ? theme.warning : theme.textMuted,
      wrapMode: "word",
    }))
  }
}

function renderQueuedPromptStrip(
  options: InteractionStripRenderOptions,
  container: BoxRenderable,
  items: readonly QueuedPromptStripItem[],
  focused: boolean,
  selectedIndex: number,
): void {
  if (items.length === 0) {
    return
  }
  const title = new TextRenderable(options.renderer, {
    content: queuedPromptTitleLabel(items.length, focused),
    fg: theme.info,
    attributes: TextAttributes.BOLD,
    wrapMode: "none",
  })
  container.add(title)
  items.forEach((item, index) => {
    const selected = focused && index === selectedIndex
    const row = new BoxRenderable(options.renderer, {
      width: "100%",
      flexDirection: "row",
      gap: 1,
      flexShrink: 0,
    })
    const prompt = new TextRenderable(options.renderer, {
      content: selected ? `> ${item.prompt}` : `  ${item.prompt}`,
      fg: selected ? theme.primary : theme.text,
      wrapMode: "word",
    })
    prompt.flexBasis = 0
    prompt.flexGrow = 1
    prompt.flexShrink = 1
    row.add(prompt)
    const meta = new TextRenderable(options.renderer, {
      content: queuedPromptMetaLabel(item),
      fg: theme.textMuted,
      attributes: TextAttributes.BOLD,
      wrapMode: "none",
    })
    meta.flexShrink = 0
    row.add(meta)
    row.add(renderQueuedPromptAction(options, item, "steer", queuedPromptActionLabel("steer", selected)))
    row.add(renderQueuedPromptAction(options, item, "cancel", queuedPromptActionLabel("cancel", selected)))
    container.add(row)
  })
}

function renderQueuedPromptAction(
  options: InteractionStripRenderOptions,
  item: QueuedPromptStripItem,
  action: "steer" | "cancel",
  label: string,
): TextRenderable {
  const actionState = queuedPromptActionState(item, action)
  const text = new TextRenderable(options.renderer, {
    content: actionState.disabled ? label : `[${label}]`,
    fg: actionState.disabled ? theme.textMuted : theme.primary,
    attributes: actionState.disabled ? TextAttributes.NONE : TextAttributes.BOLD,
    wrapMode: "none",
  })
  text.flexShrink = 0
  text.onMouseUp = (event) => {
    if (actionState.disabled || event.button !== MouseButton.LEFT) {
      return
    }
    event.stopPropagation()
    startTimeout(() => {
      options.onQueuedPromptAction(item, action)
    }, 0)
  }
  return text
}

function renderInteractionChoices(
  options: InteractionStripRenderOptions,
  container: BoxRenderable,
  interaction: RuntimeInteraction,
  focused: boolean,
): void {
  const choiceCount = interaction.choices.length + (interaction.custom_choice ? 1 : 0)
  const selectedIndex = Math.min(
    options.selectedChoiceIndex(interaction.id),
    Math.max(0, choiceCount - 1),
  )
  options.setSelectedChoiceIndex(interaction.id, selectedIndex)
  const choicesBox = new BoxRenderable(options.renderer, {
    flexDirection: "row",
    gap: 1,
    flexShrink: 0,
  })
  interaction.choices.forEach((choice, index) => {
    const text = new TextRenderable(options.renderer, { wrapMode: "none" })
    const selected = focused && index === selectedIndex
    const tone = choice.style === "danger"
      ? theme.error
      : choice.style === "secondary"
        ? theme.textMuted
        : theme.primary
    text.content = `${selected ? ">" : " "} ${index + 1}.${choice.label}`
    text.fg = selected ? theme.background : tone
    text.bg = selected ? tone : undefined
    text.attributes = selected ? TextAttributes.BOLD : TextAttributes.NONE
    choicesBox.add(text)
  })
  if (interaction.custom_choice) {
    const index = interaction.choices.length
    const text = new TextRenderable(options.renderer, { wrapMode: "none" })
    const selected = focused && index === selectedIndex
    const editing = options.customEditing(interaction.id)
    const value = options.customReply(interaction.id)
    // The agent sets the label and the hint; with none the box is plain, with no text of ours.
    text.content = customChoiceLine(index, interaction.custom_choice, value, selected, editing)
    text.fg = selected ? theme.background : theme.primary
    text.bg = selected ? theme.primary : undefined
    text.attributes = selected ? TextAttributes.BOLD : TextAttributes.NONE
    choicesBox.add(text)
  }
  container.add(choicesBox)
}
