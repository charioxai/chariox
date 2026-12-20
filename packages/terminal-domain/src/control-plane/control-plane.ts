// SPDX-License-Identifier: AGPL-3.0-only
// Everything Chariox Cloud provides sits behind these ports. The Cloud adapter
// (packages/control-plane-cloud) and the no-Cloud adapter
// (packages/control-plane-none) implement them; the terminal layers above
// never know which one they run on.
import type { KernelId, RelayTokenIssuer } from "../platform/kernel-link.js"

export type ControlPlaneKind = "cloud" | "selfhosted"

/** Who the person is to the control plane, and when that changed. */
export interface Identity {
  /** Resolves once the control plane accepts this client; Cloud signs in, a self-hosted client has nothing to sign in to. */
  ensureSession(): Promise<void>
  /** Changes whenever the signed-in person changes; work started under an older generation is stale. */
  generation(): number
  /**
   * The control plane's stable id for the signed-in person, once the session is
   * established. Client-private state (Desks, windows) is saved under it, and
   * state saved under another id is never restored. Cloud: the account, user and
   * realm; self-hosted: one fixed id, because nobody signs in.
   */
  principal(): Promise<string>
  /**
   * The principal this browser last held a session for, read without the network,
   * or null. Only a hint for drawing saved state while the session is checked;
   * nothing is saved or sent under it until `principal()` confirms it.
   */
  lastPrincipal(): string | null
  /**
   * The id a kernel knows the signed-in person by (a Room's owner is named by it), or null while
   * it is not known: self-hosted nobody signs in, and Cloud has no session until it is established.
   */
  userId(): string | null
}

/**
 * Whether the control plane says the kernel is reachable right now. Cloud knows
 * from the kernel's heartbeat; a self-hosted directory has no presence, so the
 * connection itself is the only evidence.
 */
export type KernelPresence = "online" | "offline" | "unknown"

/** One kernel this client may reach. Kernels are independent; nothing syncs them. */
export interface KernelEntry {
  readonly kernelId: KernelId
  readonly displayName: string
  /** The person can enter a shared Room, but this is not their linked kernel. */
  readonly shared?: true
  /** Cloud's last heartbeat was too old to count as online. */
  readonly stale?: true
  /** The machine the kernel runs on, when the control plane names it. */
  readonly machineId?: string | null
  readonly machineName?: string | null
  readonly issuer: RelayTokenIssuer
  readonly presence: KernelPresence
  readonly lastSeenAt?: number | null
}

export interface PendingKernelRemoval {
  readonly targetId: string
  readonly kernelName: string
  readonly removedAt: string
  readonly undoUntil: string
}

/** The kernels this client may reach. */
export interface KernelDirectory {
  list(): Promise<readonly KernelEntry[]>
  /** Forget an enrolled kernel through the control plane; never deletes its local state. */
  forget?(kernelId: KernelId): Promise<void>
  listPendingRemovals?(): Promise<readonly PendingKernelRemoval[]>
  undoRemoval?(removal: PendingKernelRemoval): Promise<void>
  /** Called when the list or a kernel's reachability may have changed; read `list()` again. */
  onChanged(listener: () => void): () => void
}

/**
 * Which kernel a relay grant is for: `targetDaemonId` names it and `publicKeyThumbprint` binds this client's relay key. A control
 * plane may take further target fields (Cloud: shared-session ids).
 */
export type RelayGrantRequest = Readonly<Record<string, string>>

/** What the transport needs to reach one kernel through a relay. */
export interface RelayGrant {
  readonly relayUrl: string
  readonly relayToken: string
  readonly relayTokenExpiresAt: string
  readonly target: { readonly kernelRef: string; readonly daemonId?: string; readonly status: string }
}

/** The issuer confirmed that its owning session ended, rather than a relay grant expiring. */
export class RelayAccessEndedError extends Error {}

export interface RelayAccess<TGrant extends RelayGrant = RelayGrant> {
  readonly issuer: RelayTokenIssuer
  /** A fresh grant for one kernel; renewal asks again before the token expires. */
  grant(request: RelayGrantRequest): Promise<TGrant>
  /** A token for the same-machine connection to a kernel, bound to this client's relay key. */
  localLease(target: { readonly daemonId?: string }, publicKeyThumbprint: string): Promise<{ readonly relayToken: string }>
}

/** What this person may do in hosted terms. Without Cloud nothing is hosted and every local capability is allowed. */
export type Entitlements = { readonly hosted: false } | { readonly hosted: true }

export type CollaborationLevel = "private" | "transparent" | "full"
export interface Collaborator { readonly userId: string; readonly name: string }
export interface RoomCollaborationInvite { readonly sessionId: string; readonly kernelId: string; readonly displayName: string; readonly userId: string; readonly level: CollaborationLevel; readonly localInviteToken: string }
/** An invite for whoever opens its link, not for a person chosen here. */
export interface RoomLinkInvite { readonly sessionId: string; readonly kernelId: string; readonly displayName: string; readonly level: CollaborationLevel; readonly localInviteToken: string; readonly expiresInMs: number }
export interface PendingRoomInvite { readonly inviteId: string; readonly inviteToken: string; readonly sessionId: string; readonly title: string; readonly invitedByUserId: string; readonly level: CollaborationLevel }
export interface AcceptedRoomInvite { readonly kernelId: KernelId; readonly sessionId: string; readonly userId: string; readonly localInviteToken: string }
export type Collaboration = { readonly crossAccountInvites: false } | {
  readonly crossAccountInvites: true
  people(): Promise<readonly Collaborator[]>
  invite(invite: RoomCollaborationInvite): Promise<void>
  /** Resolves with the complete invitation address. */
  inviteByLink(invite: RoomLinkInvite, origin: string): Promise<string>
  pendingInvites(): Promise<readonly PendingRoomInvite[]>
  /** Accepts a listed invite; the caller joins its kernel invite before opening the Room. */
  acceptInvite(inviteToken: string): Promise<AcceptedRoomInvite>
}

/** Programs that exist only with Cloud (Deployments, managed environments). Filled in by P3-7. */
export type HostedPrograms = { readonly programs: readonly string[] }

/** The hosted first-paint snapshot cache. Filled in by P1-1. */
export type FirstPaintCache = { readonly available: boolean }

export interface ControlPlane<TGrant extends RelayGrant = RelayGrant> {
  readonly kind: ControlPlaneKind
  readonly identity: Identity
  readonly kernelDirectory: KernelDirectory
  readonly relayAccess: RelayAccess<TGrant>
  readonly entitlements: Entitlements
  readonly collaboration: Collaboration
  readonly hostedPrograms: HostedPrograms
  readonly firstPaintCache: FirstPaintCache
}
