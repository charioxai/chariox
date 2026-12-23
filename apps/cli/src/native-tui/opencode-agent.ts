import type { AgentInstance, ProviderAccountProfile, RuntimeProviderRun } from "../cli-types.js"
import type { LocalIpcClient } from "../ipc.js"
import { listAgentsRequest, listProviderAccountProfilesRequest, updateAgentProfileRequest } from "../ipc-requests.js"
import { type NativeProviderSelection, sameSelection } from "./opencode-prompt.js"

/** While events arrive, the window learns of another model at most this late. */
const READ_EVERY_MS = 2_000

type OpenCodeModel = { providerID: string; id: string; variant?: string }

/**
 * The agent of the window, as the kernel has it now. Chariox can give it another model, account
 * or provider while the window is open, so nothing here is kept from the start.
 *
 * With each message the window sends the model it shows. It is told when Chariox changes the
 * model; a model that differs from what it was told is therefore one the person chose there.
 */
export class WindowAgent {
  /** The agent's model in the kernel. */
  model: NativeProviderSelection = {}
  /** The agent's account; "default" as long as the kernel has no name for it. */
  accountProfile = "default"
  /** The agent left OpenCode or its account, and with it the conversation of this window. */
  moved = false

  /** What the window's event stream told it last. */
  private shown: NativeProviderSelection = {}
  /** What a view of the conversation said since; it can reach the window before or after an event. */
  private viewed: NativeProviderSelection | null = null
  private choice: NativeProviderSelection | null = null
  private untold = false
  /** The account of the window's conversation, by its own id. */
  private accountOfConversation = "default"
  private readAt = 0
  private choices = 0

  constructor(
    private readonly client: LocalIpcClient,
    private readonly sessionId: string,
    private readonly agentId: string,
  ) {}

  bind(run: RuntimeProviderRun, account: string): void {
    this.accountOfConversation = account
    this.model = selectionOf(run.model, run.variant)
    this.shown = this.model
  }

  async read(): Promise<void> {
    const choices = this.choices
    this.readAt = Date.now()
    const agent = await readAgent(this.client, this.sessionId, this.agentId)
    // The kernel names the default account only once the agent's profile changes; it is no move.
    this.accountProfile = agent.account_profile ?? "default"
    this.moved = agent.provider !== "opencode"
      || (this.accountProfile !== "default" && this.accountProfile !== this.accountOfConversation)
    // An answer from before a choice in the window is older than that choice.
    if (this.moved || !agent.model || choices !== this.choices) return
    this.model = selectionOf(agent.model, agent.effort)
  }

  /** The window sent the model it shows. */
  posted(selection: NativeProviderSelection): void {
    const known = [this.shown, this.viewed].some((model) => model && sameSelection(selection, model))
    this.choice = known ? null : selection
  }

  /** A model the person chose in the window becomes the agent's, on another machine and after a restart as well. */
  async applyChoice(): Promise<NativeProviderSelection | null> {
    const { choice } = this
    if (!choice) return null
    if (!sameSelection(choice, this.model)) {
      await this.client.send<Record<string, unknown>>(updateAgentProfileRequest({
        sessionId: this.sessionId,
        agentId: this.agentId,
        model: choice.model ?? null,
        effort: choice.variant ?? null,
        clearEffort: !choice.variant,
      }))
    }
    this.choices += 1
    this.model = choice
    this.shown = choice
    this.viewed = null
    this.choice = null
    // The window keeps a choice as its own until it hears that the conversation has it.
    this.untold = true
    return choice
  }

  /** The model for the window's view of its conversation, whatever OpenCode's server last used. */
  modelForView(): OpenCodeModel | null {
    const model = openCodeModel(this.model)
    if (model) this.viewed = this.model
    return model
  }

  /** The event that tells the window of a model it does not show yet. */
  async follow(conversation: string | null): Promise<string | null> {
    if (Date.now() - this.readAt >= READ_EVERY_MS) await this.read()
    if (this.moved || (!this.untold && sameSelection(this.model, this.shown))) return null
    const model = openCodeModel(this.model)
    if (!model) return null
    this.shown = this.model
    this.viewed = null
    this.untold = false
    const created = Date.now()
    return `data: ${JSON.stringify({
      id: `evt_chariox_model_${created}`,
      created,
      type: "session.model.selected",
      data: { sessionID: conversation, model },
    })}`
  }

  /** OpenCode's server names the model with the next message; the window need not hear it twice. */
  alreadyTold(frame: string, conversation: string | null): boolean {
    if (!frame.includes('"session.model.selected"')) return false
    const event = parseModelEvent(frame)
    if (event?.type !== "session.model.selected" || event.data?.sessionID !== conversation || !event.data?.model) return false
    const { providerID, id, variant } = event.data.model
    const selected = selectionOf(`${providerID}/${id}`, variant)
    const told = !this.untold && sameSelection(selected, this.shown)
    this.shown = selected
    this.untold = false
    return told
  }
}

/**
 * The id of the account an agent starts its conversation on, as this kernel names it. The run is
 * no answer for an agent on another machine, where a copy of the account has an id of its own.
 */
export async function accountOfAgent(client: LocalIpcClient, sessionId: string, agentId: string, run: RuntimeProviderRun): Promise<string> {
  const agent = await readAgent(client, sessionId, agentId)
  if (agent.account_profile && agent.account_profile !== "default") return agent.account_profile
  const response = await client.send<{ ProviderAccountProfilesListed?: { profiles: ProviderAccountProfile[] } }>(
    listProviderAccountProfilesRequest("opencode"),
  )
  const account = response.ProviderAccountProfilesListed?.profiles
    .find((profile) => profile.provider === "opencode" && profile.is_default)
  return account?.profile_id ?? run.account_profile
}

async function readAgent(client: LocalIpcClient, sessionId: string, agentId: string): Promise<AgentInstance> {
  const response = await client.send<{ AgentsListed?: { agents: AgentInstance[] } }>(listAgentsRequest(sessionId))
  const agent = response.AgentsListed?.agents.find(({ id }) => id === agentId)
  if (!agent) throw new Error("This agent is no longer in the room.")
  return agent
}

function selectionOf(model: string, variant: string | null | undefined): NativeProviderSelection {
  return { model, ...(variant?.trim() ? { variant: variant.trim() } : {}) }
}

function openCodeModel({ model, variant }: NativeProviderSelection): OpenCodeModel | null {
  const name = model?.trim() ?? ""
  const slash = name.indexOf("/")
  if (slash < 1 || slash === name.length - 1) return null
  return { providerID: name.slice(0, slash), id: name.slice(slash + 1), ...(variant ? { variant } : {}) }
}

function parseModelEvent(frame: string): { type?: string; data?: { sessionID?: string; model?: OpenCodeModel } } | null {
  try {
    return JSON.parse(frame.replace(/^data: ?/, "")) as ReturnType<typeof parseModelEvent>
  } catch {
    return null
  }
}
