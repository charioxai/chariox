import type { ExternalProviderSessionRecord } from "./external-provider-sessions.js"
import type {
  RoomListProjectSummary,
  RoomListSessionSummary,
} from "./kernel-types-session.js"

export type RelayStatus = {
  runtime_process_identity?: { pid: number; linux_boot_id: string; start_time_ticks: string } | null
  capabilities?: string[]
  configured: boolean
  connected: boolean
  registration_refused?: {
    reason: string
    next_step: string
    since_ms: number
    next_retry_at_ms: number | null
  }
  relay_url?: string | null
  relay_token_configured: boolean
  daemon_id: string
  machine_id: string
  /** What the computer is called: the name the owner chose, else the OS's name. */
  machine_alias?: string | null
  /** The OS's own name for the computer, for "Use the computer's name". */
  os_machine_name?: string | null
  /** The owner chose `machine_alias`; false: it is the OS's name. */
  machine_name_chosen?: boolean
}

export type CloudRelayProfile = {
  api_url: string
  email: string
  account_id: string
  user_id: string
  account_slug: string
  realm_id: string
  relay_url: string
  issuer_id: string
  client_id?: string | null
  client_alias?: string | null
  machine_id?: string | null
  kernel_id?: string | null
  kernel_enrolled?: boolean
  token_expires_at_ms?: number | null
}

export type CloudRelayLoginStart = {
  api_url: string
  device_code: string
  user_code: string
  verification_url: string
  expires_at: string
  interval_seconds: number
}

export type CloudRelayLoginPoll = {
  status: "authorization_pending" | "expired_token" | "access_denied" | "approved"
  interval_seconds?: number | null
  expires_at?: string | null
  profile?: CloudRelayProfile | null
}

export type CloudRelayLoginApproval = {
  user_code: string
  machine_name?: string | null
  approved_by?: string | null
  approved_at_ms: number
}

export type CloudSessionInvite = {
  invite_id: string
  invite_token: string
  session_id: string
  account_id: string
  created_by_user_id: string
  expires_at?: string | null
  max_uses?: number | null
}

export type CloudSessionInviteDetails = {
  invite_id: string
  session_id: string
  account_id: string
  created_by_user_id: string
  display_name?: string | null
  expires_at?: string | null
  max_uses?: number | null
  used_count: number
  status: string
}

export type CloudSessionInviteAcceptance = {
  session_id: string
  account_id: string
  user_id: string
  invited_by_user_id: string
  joined_at: string
}

export type CloudSessionMember = {
  user_id: string
  email: string
  display_name?: string | null
  invited_by_user_id?: string | null
  joined_at: string
}

export type CloudCollaborator = {
  user_id: string
  email: string
  display_name?: string | null
  last_collaborated_at: string
  shared_session_count: number
}

export type CloudRelayRuntimeToken = {
  relay_url: string
  relay_token: string
  token_expires_at: string
}

export type KernelClientConnection = {
  relay_url: string
  relay_token: string
  target_daemon_id?: string | null
  target_daemon_alias?: string | null
  token_expires_at?: string | null
  machine_id?: string | null
  kernel_id?: string | null
}

export type RemoteMachineRecord = {
  machine_id: string
  machine_alias?: string | null
  /** The OS's own name for the machine, for "Use the computer's name". */
  os_machine_name?: string | null
  /** The owner chose `machine_alias`; false: it is the OS's name. */
  machine_name_chosen?: boolean
  display_name: string
  trust_status: "approved" | "pending"
  /** `reconnecting`: dropped less than 10 minutes ago. A machine gone longer is an `OfflineMachineRecord`. */
  presence: "online" | "reconnecting"
  pending: boolean
  kernel_count: number
  available_providers?: string[]
  provider_accounts?: ProviderAccountSummary[]
  /** The machine's live kernels with the protocol each registered with; `local_protocol` absent for a kernel older than the field. */
  kernels?: RemoteMachineKernel[]
  /** Protocol 1012: the Cloud directory the machine belongs to; absent for a machine of a private relay. */
  directory?: string | null
}

export type RemoteMachineKernel = {
  kernel_id: string
  local_protocol?: number | null
}

/** A machine gone past the reconnecting window: shown only in the Machines window's offline table. */
export type OfflineMachineRecord = {
  machine_id: string
  display_name: string
  last_seen_ms: number
  /** Protocol 1012: as `RemoteMachineRecord.directory`. */
  directory?: string | null
}

/** A kernel this kernel forwards requests to; `via` tells whether Cloud or a self-hosted relay carries it.
 * `protocol` is what the kernel last reported (null: too old to report one) and `update` is this kernel's own verdict
 * on it: update_needed when it is below what this gateway needs. The web keeps its own, lower minimum, so a kernel can be
 * update_needed here and still open there. A client shows both as they are. */
export type GatewayKernelRecord = {
  name: string
  kernel_id: string
  machine_id: string
  machine_alias: string | null
  label: string
  status: "online" | "offline" | "unpaired"
  last_seen_ms: number | null
  gateway_ready: boolean
  via: "hosted" | "self_hosted"
  protocol: number | null
  update: "current" | "update_needed"
  approved_by?: string | null
}

export type SliceRecord = {
  source_slice_ref?: string | null
  id: string
  name: string
  owner_kernel_id: string
  owner_machine_id: string
  environment_session_id?: string | null
  session_id?: string | null
  session_ids?: string[]
  agent_ids?: string[]
  backend: "local_docker" | "ssh_docker"
  os: string
  display_mode?: "headless" | "headed"
  status: "stopped" | "starting" | "stopping" | "running" | "unhealthy"
  last_operation?: string | null
  last_operation_status?: "accepted" | "in_progress" | "completed" | "failed" | "reconciled" | null
  last_error?: string | null
  last_operation_at_ms?: number | null
  workspace_id?: string | null
  worktree_id?: string | null
  workspace_mount?: string | null
  development?: SliceDevelopmentSelection | null
  development_storage_root?: string | null
  development_publication?: SliceDevelopmentPublication | null
  worker_kernel_ref: string
  worker_kernel_id?: string | null
  worker_machine_id?: string | null
  relay_endpoint?: SliceRelayEndpoint | null
  local_docker_ports?: SliceLocalDockerPorts | null
  providers?: string[]
  provider_auth?: SliceProviderAuthSummary[]
  saved_state_ref?: string | null
  saved_state_status?: "saved" | "missing" | "failed" | null
  saved_state_updated_at_ms?: number | null
  display_endpoint?: SliceDisplayEndpoint | null
  created_at_ms: number
  updated_at_ms: number
}

export type SliceDevelopmentSelection =
  | { kind: "empty" }
  | {
      kind: "source_projects"
      projects: Array<{
        project_id: string
        repositories: Array<{
          role: "primary" | "supporting"
          workspaceId: string
          worktreeId?: string | null
        }>
      }>
    }

export type SliceDevelopmentPublication = {
  publicationId: string
  destinationRoot: string
  primaryRepositoryPath: string
  repositoryPaths?: string[]
}

export type SliceSavedStateRecord = {
  id: string
  slice_name: string
  source_slice_id: string
  backend: "local_docker" | "ssh_docker"
  os: string
  image_ref: string
  home_archive_path: string
  created_at_ms: number
  updated_at_ms: number
  last_operation?: string | null
  last_operation_status?: "accepted" | "in_progress" | "completed" | "failed" | "reconciled" | null
  last_error?: string | null
}

export type SliceBackupRecord = {
  id: string
  name: string
  source_slice_id: string
  source_state_id: string
  image_ref: string
  home_archive_path: string
  created_at_ms: number
  size_bytes?: number | null
  home_archive_sha256?: string | null
  image_id?: string | null
}

export type SliceLocalDockerPorts = {
  codex: number
  opencode: number
  kernel: number
  mcp: number
  relay: number
  novnc: number
  codex_range_start: number
  opencode_range_start: number
}

export type SliceLogEntry = {
  source: string
  path?: string | null
  text: string
  truncated?: boolean
}

export type SliceProviderAuthSummary = {
  provider: string
  account_profile: string
  state: "unknown" | "not_configured" | "configured" | "authenticated"
  auth_type?: string | null
  account_id?: string | null
  email?: string | null
  organization_id?: string | null
  organization_name?: string | null
  subscription_type?: string | null
  source: string
}

export type SliceRelayEndpoint = {
  url: string
  private?: boolean
}

export type SliceDisplayBackend = "novnc" | "selkies"

export type SliceDisplayEndpoint = {
  slice_id: string
  kind: SliceDisplayBackend | "chariox_viewer" | "external" | "shared"
  url: string
  access: "local" | "tunnel" | "public"
  expires_at_ms?: number | null
  capabilities?: string[]
  stream_protocol?: string | null
  stream_id?: string | null
  peer_public_key?: string | null
  shared_display?: RoomDisplayBinding | null
}

export type PairedClientRecord = {
  client_id: string
  alias?: string | null
  terminal_type?: TerminalType | null
  public_key_thumbprint: string
  paired_at_ms: number
  revoked: boolean
  approved_by?: string | null
}

export type PairingInviteIntent = "client" | "machine"
export type TerminalType = "cli" | "web" | "ios" | "android"

export type PairingInviteRecord = {
  intent: PairingInviteIntent
  invite_id: string
  invite_token: string
  relay_url: string
  target_daemon_id: string
  target_daemon_alias?: string | null
  issued_at_ms: number
  expires_at_ms: number
}

export type PairingJoinRecord = {
  intent: PairingInviteIntent
  subject_id: string
  relay_url: string
  target_daemon_id: string
  alias?: string | null
  public_key_thumbprint: string
  paired_at_ms: number
}

export type TerminalRecord = {
  terminal_id: string
  terminal_type: TerminalType
  alias?: string | null
  paired_at_ms: number
  revoked: boolean
  approved_by?: string | null
}

export type TerminalPairingLinkRecord = {
  terminal_id: string
  pairing_link: string
  pairing_code: string
  invite_id: string
  relay_url: string
  target_daemon_id: string
  target_daemon_alias?: string | null
  terminal_type: TerminalType
  issued_at_ms: number
  expires_at_ms: number
}

export type TerminalPairingLinkJoined = {
  terminal: TerminalRecord
  pairing: PairingJoinRecord
  relay_token?: string | null
  kernel_pairing?: boolean
}

export type RelayKernelPresence = {
  kernel_id: string
  machine_id: string
  machine_alias?: string | null
  relay_alias?: string | null
  kernel_alias?: string | null
  available_providers?: string[]
  provider_accounts?: ProviderAccountSummary[]
  capabilities?: string[]
  accepting_remote_leases?: boolean
  leased_agent_count?: number
  local_session_count?: number
  /** The kernel's local protocol version; null when the kernel predates the field. */
  local_protocol?: number | null
  /** When the kernel's process started; absent when its relay did not say. */
  kernel_started_at_ms?: number
}

export type ProviderAccountSummary = {
  copyable?: boolean
  provider: string
  state: string
  auth_type?: string | null
  account_id?: string | null
  email?: string | null
  organization_id?: string | null
  organization_name?: string | null
  subscription_type?: string | null
  alias?: string | null
}

export type RoomListGitCredentialSummary = {
  credentialId: string
  hostname: string
  label: string
}

export type RoomListSessionPage = {
  sessions: RoomListSessionSummary[]
  total: number
  next_cursor: string | null
}

export type RoomListSnapshot = {
  schema_version: number
  generated_at_ms: number
  inventory_version: string
  structural_version: string
  activity_revision: string
  sessions: RoomListSessionSummary[]
  sessions_total?: number
  sessions_next_cursor?: string | null
  projects: RoomListProjectSummary[]
  relay_status: RelayStatus
  remote_machines?: RemoteMachineRecord[]
  remote_kernels?: RelayKernelPresence[]
  terminals?: TerminalRecord[]
  launch_target?: {
    repository_state?: "ready" | "not-repository" | "unborn" | null
    // Whether a `git` executable runs on the kernel's machine.
    git_available?: boolean
    workspace_id: string
    worktree_id: string
    workspace_label?: string | null
    directory?: string | null
    worktree_label?: string | null
  } | null
  provider_accounts?: import("./kernel-types-provider.js").ProviderAccountProfile[]
  git_credentials?: RoomListGitCredentialSummary[]
  external_provider_sessions?: ExternalProviderSessionRecord[]
  external_provider_sessions_has_more?: boolean
  external_provider_sessions_next_cursor?: string | null
  assistants?: readonly import("./kernel-types-assistants.js").AssistantView[]
}

export type WorkspaceWorktreeRecord = {
  path: string
  branch?: string | null
  label?: string | null
  current: boolean
}

export type WorkspaceGitCompareRef = {
  name: string
  detail?: string | null
  selected: boolean
}

export type WorkspaceGitFileChange = {
  path: string
  status: string
  additions: number
  deletions: number
}

export type WorkspaceGitChangeTotals = {
  files: number
  additions: number
  deletions: number
}

export type WorkspaceGitOverview = {
  workspace_id: string
  worktree_id: string
  repo_root?: string | null
  repo_label?: string | null
  branch?: string | null
  compare_ref: string
  compare_refs: WorkspaceGitCompareRef[]
  totals: WorkspaceGitChangeTotals
  files: WorkspaceGitFileChange[]
  generated_at_ms: number
}

export type WorkspaceRepoFileEntry = {
  path: string
  name: string
  kind: "directory" | "file" | string
  changed: boolean
  status?: string | null
  additions: number
  deletions: number
}

export type WorkspaceRepoFileListing = {
  workspace_id: string
  worktree_id: string
  path_prefix: string
  compare_ref: string
  total_entries: number
  truncated: boolean
  entries: WorkspaceRepoFileEntry[]
  generated_at_ms: number
}

export type WorkspaceFileContent = {
  workspace_id: string
  worktree_id: string
  path: string
  name: string
  language: string
  mime: string
  encoding: "utf-8" | "base64" | string
  content_text?: string | null
  content_base64?: string | null
  size_bytes: number
  mtime_ms: number
  fingerprint: string
  sha256?: string | null
  truncated: boolean
  status?: string | null
  additions: number
  deletions: number
  compare_ref: string
  generated_at_ms: number
}

export type WorkspaceGitActionResult = {
  workspace_id: string
  worktree_id: string
  action: string
  message: string
  commit_sha?: string | null
  branch?: string | null
  generated_at_ms: number
}

// MP-08/MP-10/MP-11: protocol 525 Room viewer, no input authority.
export type RoomDisplayBinding={generation:number;subscription_id:string;codec:string;bitrate:number;device_scale_factor:1|2;source:{kind:"desktop";surface_id:string;generation:string;width:number;height:number};resumed?:boolean}
export type RoomDisplayOffer={codecs:readonly string[];bitrate:number;device_scale_factor:1|2;resume_hint?:string}

export type RelayIssuerKeyRecord = {
  key_id: string
  public_key: string
}

export type RelayIssuerRecord = {
  issuer_id: string
  realm_id: string
  active_key: RelayIssuerKeyRecord
  next_key?: RelayIssuerKeyRecord
  /** Exact value for the relay's CHARIOX_RELAY_KERNEL_ISSUER_KEYS. */
  relay_issuer_keys: string
}

export type RelayClientToken = {
  relay_url: string
  relay_token: string
  target_daemon_id: string
  token_id: string
  expires_at_ms: number
}
