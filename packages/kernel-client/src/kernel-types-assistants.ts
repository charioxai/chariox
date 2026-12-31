// Wire shapes of assistants (kernel `local/api/types/assistants.rs`, docs/ASSISTANTS.md).

/** The composer's choices for an assistant; everything else is the machine's default. */
export type AssistantChoices = {
  readonly provider: string
  readonly model?: string
  readonly account_profile?: string
  readonly effort?: string
}

export type AssistantsRequest =
  | { readonly action: "list" }
  | ({ readonly action: "create"; readonly name?: string; readonly make_default?: boolean; readonly after_ms?: number } & AssistantChoices)
  | ({ readonly action: "ensure_default"; readonly after_ms?: number } & AssistantChoices)
  | { readonly action: "set_default"; readonly assistant_id: string; readonly after_ms?: number }
  | { readonly action: "clear_default"; readonly assistant_id?: string; readonly after_ms?: number; readonly sync_cleared_at_ms?: number }
  | { readonly action: "rename"; readonly assistant_id: string; readonly name: string }
  | { readonly action: "delete"; readonly assistant_id: string }

/** The hidden Room and agent of an assistant's thread: prompt and read it with the Room requests. */
export type AssistantThread = { readonly session_id: string; readonly agent_id: string }

export type AssistantActivity = "idle" | "working" | "waiting"

/** What a client shows of an assistant without opening its thread. */
export type AssistantView = {
  readonly assistant_id: string
  readonly name: string
  readonly provider: string
  readonly model: string | null
  readonly account_profile: string | null
  readonly effort: string | null
  readonly is_default: boolean
  readonly default_since_ms: number | null
  readonly thread: AssistantThread
  readonly machine_alias: string
  readonly activity: AssistantActivity
  readonly created_at_ms: number
}

export type AssistantsResult =
  | { readonly kind: "listed"; readonly assistants: readonly AssistantView[]; readonly default_cleared_at_ms?: number | null }
  | { readonly kind: "created"; readonly assistant: AssistantView }
  | { readonly kind: "ensured"; readonly assistant: AssistantView; readonly created: boolean }
  | { readonly kind: "updated"; readonly assistant: AssistantView }
  | { readonly kind: "default_cleared"; readonly assistant?: AssistantView | null; readonly default_cleared_at_ms: number }
  | { readonly kind: "deleted"; readonly assistant_id: string }
