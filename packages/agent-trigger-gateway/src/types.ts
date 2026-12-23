export interface KernelClient {
 send<T = Record<string, unknown>>(request: unknown): Promise<T>
 onKernelEvent(callback: (event: {event: string; records?: Array<Record<string, unknown>>}) => void): () => void
 subscribeToKernelEvents(sessionId: string, attachmentId: string): Promise<void>
 close(): Promise<void>
}
/** Protocol 1070: one request of a visitor and the answers to it. */
export type VisitorTurn = {position: number; prompt_id: string; input: unknown; sent_at_ms: number; state: "waiting" | "working" | "done" | "stopped"; finished_at_ms: number | null
 answers: Array<{text: string; at_ms: number}>; answered_elsewhere: boolean; not_confirmed: boolean; images: string[]
 /** Protocol 1079: the agent that got this request knows nothing of the ones before it. */
 new_conversation: boolean}
/** Protocol 1070: what one visitor of a trigger's page may read. */
export type VisitorPage = {ingress_id: string; agent_id: string; agent_alias: string; enabled: boolean; online: boolean
 /** Protocol 1079: false when this agent answers no visitor. */
 takes_visitors: boolean; turns: VisitorTurn[]; next_before: number | null}
