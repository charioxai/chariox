# Chariox Mail — Technical Design Note (M0)

Status: M0 design specification (area M, queue rows 856–859).
Companion documents:
- [MAIL_PARITY.md](MAIL_PARITY.md) — feature-by-feature parity inventory derived from `thunderbird/thunderbird-android` (`a58f69a1`).
- [MAIL_SITTING.md](MAIL_SITTING.md) — single-sitting checklist for Miguel's manual steps (OAuth registrations, test accounts, sign-in/2FA cards, open decisions).

## 1. Architectural Principles

1. **Built-in Chariox App, not kernel mail code.** The mail engine is a signed Apps v2 package (`com.chariox.mail`) shipped preinstalled with every kernel. Mail parsing, IMAP/SMTP synchronization, threading, and local search live inside the App; the kernel never parses MIME or speaks IMAP/SMTP.
2. **General kernel services only.** Every capability the Mail App needs that other Apps will also need is added to the kernel as a general Apps v2 service:
   - brokered outbound TCP/TLS + DNS SRV/MX with kernel-side Vault secret injection;
   - Vault-held OAuth 2.0 token refresh & owner-authorized account-scoped secret bindings;
   - account-scoped standing permissions (`StandingClass::SendMessage`);
   - preinstalled built-in App activation through the standard v2 lifecycle;
   - typed App outgoing events flowing through the existing Notification Center and agent-trigger path.
3. **One engine, shared mailboxes.** The person's UI view and subscribed Room agents read and act on the same local SQLite store inside the Mail App installation. Cloud never proxies or stores mail content, OAuth authorization codes, or mail credentials.
4. **Strict secret isolation.** OAuth refresh tokens, OAuth client secrets, and app passwords live exclusively in the Chariox Encrypted Vault (`CharioxEncryptedCredentialVaultStore`). Zero secret material is ever written to logs, App SQLite data, Room transcripts, or model context.
5. **Human gate on outbound mail.** By default an agent drafts and the person sends (`person_confirmed` action via `app_view_confirmation` with full envelope + body review). An agent can send without a new confirmation card only when (a) the owner has granted an active per-account standing send permission (`GrantAppStanding`, `StandingClass::SendMessage`), or (b) the calling agent is executing inside a live owner-approved `/sudo` task, preserving `APP-CONFIRM-01` (`docs/APPS_V2_CONTRACTS.md` §9).

## 2. System Topology

```
┌─────────────────────────────────────────────────────────────────────────┐
│ Web / Desktop / Phone Client (Cloud new shell c#923 + c#928)            │
│  ┌──────────────────────────────┐   ┌────────────────────────────────┐  │
│  │ Mail App View (iframe)       │   │ Room / Agents Panel / Inbox    │  │
│  │ via app-view-host (#1907)    │   │ Registered cards & transcripts │  │
│  └──────────────┬───────────────┘   └───────────────┬────────────────┘  │
└─────────────────┼───────────────────────────────────┼───────────────────┘
                  │ E2EE relay / local WS (existing kernel protocol)
┌─────────────────▼───────────────────────────────────▼───────────────────┐
│ Chariox Kernel (runtime authority)                                      │
│  ├─ Built-in App Loader (activates signed com.chariox.mail v2 package)  │
│  ├─ App Backend Broker                                                  │
│  │   ├─ tcp / tls / dns broker (host/port policy + write_secret)        │
│  │   ├─ Vault OAuth & Secret Service (refresh + scrub + account bind)   │
│  │   ├─ Standing Permission & Confirmation Gate (APP-CONFIRM-01)        │
│  │   └─ App Event Pump -> Notification Center & Agent Triggers          │
│  ├─ Kernel Browser (OAuth consent / app-password setup + live cards)    │
│  └─ Contained Node.js LTS Worker (PR #1906, seccomp/Landlock/Seatbelt)  │
│      └─ com.chariox.mail backend                                        │
│          ├─ Autoconfig (ISPDB + HTTPS + MX + Autodiscover + SRV)        │
│          ├─ IMAP Sync & IDLE (imapflow over brokered TLS Duplex socket) │
│          ├─ SMTP Outbox & Draft Composer (nodemailer MailComposer +     │
│          │   kernel-serialized tcp.submit_smtp submission)              │
│          ├─ MIME Parser (mailparser) & JWZ Threading                    │
│          └─ Per-account SQLite + FTS5 (node:sqlite in installation data)│
└─────────────────────────────────────────────────────────────────────────┘
```

## 3. General Kernel Services (Reusable Across Apps)

### 3.1 Brokered TCP/TLS & DNS SRV/MX (`capabilities.tcp`)

PR #1906 (`packages/app-node-worker`) enforces default-deny OS containment (seccomp + Landlock on Linux, Seatbelt on macOS): outbound `socket`/`connect` syscalls are blocked inside the worker. Rather than weakening containment, the kernel broker exposes a general stream capability for any v2 App declaring `capabilities.tcp` (`RequiredFeature::TcpTls`, broker contract `1.2.0`):

- **Manifest declaration (`capabilities.tcp`):**
  ```json
  {
    "tcp": {
      "allowedPorts": [143, 465, 587, 993],
      "allowDynamicHosts": true,
      "dnsSrvPrefixes": ["_imaps._tcp", "_imap._tcp", "_submissions._tcp", "_submission._tcp"],
      "requireTls": true,
      "allowStartTls": true
    }
  }
  ```
  `AuthoritySet` includes these atoms so installation/updates surface them cleanly and require re-approval if expanded.
- **Security policy enforced in the kernel:**
  - Blocks loopback (`127.0.0.0/8`, `::1`), link-local (`169.254.0.0/16`, `fe80::/10`), RFC 1918 private ranges, and cloud metadata IPs after DNS resolution (DNS-rebinding safe). An explicit kernel drill/dev override (`CHARIOX_APP_TCP_ALLOW_LOOPBACK=1` or test policy) permits loopback self-hosted mail servers during automated drills without changing production defaults.
  - Enforces TLS 1.2+ with system root CAs (`rustls` + `webpki-roots` / native certs). Direct TLS (993/465) connects with TLS immediately; STARTTLS (143/587) permits only plaintext greeting/capability/STARTTLS exchange before upgrading the same kernel socket via `tcp.upgrade_tls`, and refuses `tcp.write_secret` until TLS is active.
  - Bounds concurrent open streams per installation (default 32 — enough for multi-account IDLE + active fetch/SMTP) and frame sizes (1 MiB wire frame limit).
- **Broker wire calls (FD3):**
  - `tcp.connect { host, port, tls, sni?, timeoutMs? } -> { streamId, peerCertFingerprint }` — the kernel classifies whether the destination is send-gated solely from the kernel-owned `GrantAppAccount` credential binding's `smtp_endpoints` (`[(host, port)]`), never from a worker-supplied hint or hardcoded port list
  - `tcp.upgrade_tls { streamId, sni } -> { peerCertFingerprint }`
  - `tcp.write { streamId, dataBase64 }` — permitted for non-send-gated streams (e.g. IMAP); **refused on send-gated SMTP streams once authenticated** so a worker can never transmit arbitrary SMTP commands or recipients
  - `tcp.write_secret { streamId, accountLabel, protocol: "imap" | "smtp", encoding, template }` — **kernel-side secret injection** (section 3.2); verifies that the stream's active TLS peer `(host, port)` and `protocol` match an exact `(host, port)` entry in the active binding's `imap_endpoints` or `smtp_endpoints` **before retrieving or injecting any Vault secret**, binds the live stream to `(owner, installation_id, accountLabel, vault_binding_id)` in the broker's active-stream registry, and locks send-gated SMTP streams to `tcp.submit_smtp` only
  - `tcp.stage_attachment_begin { ticketId, attachmentId, sizeBytes, sha256 } -> { stageId }`, `tcp.stage_attachment_chunk { stageId, offset, dataBase64 }` (bounded `<= 256 KiB` per FD3 frame, up to 25 MiB total message size), `tcp.stage_attachment_finish { stageId } -> { verifiedSha256 }` — streams attachments larger than the 1 MiB FD3 frame limit into kernel-owned staging storage and verifies each attachment's exact byte length and SHA-256 against the `SendAuthorizationTicket` before submission
  - `tcp.submit_smtp { streamId, ticketId, stagedAttachments: [{ attachmentId, stageId }] } -> { outcome: "accepted" | "rejected_retryable" | "rejected_terminal" | "uncertain" | "authorization_revoked", smtpCode?, rfc822MessageId?, errorCode? }` — **kernel-serialized, kernel-verified SMTP submission** (section 4.4); serializes the RFC 5322/MIME message directly inside the kernel from the ticket's pinned structured representation + verified staged attachment bytes, derives `MAIL FROM` / `RCPT TO` solely from the ticket, and persists two-phase crash-safe delivery checkpoints
  - `tcp.ticket_status { ticketId } -> { state, smtpCode?, rfc822MessageId? }` — lets the worker reconcile local SQLite `outbox` state against the kernel's authoritative ticket state after any restart or crash
  - `tcp.read { streamId, maxBytes?, timeoutMs? } -> { dataBase64, eof }` — acquires the stream's exclusive operation lease; refused with `STREAM_BUSY` while `tcp.submit_smtp` owns the stream
  - `tcp.close { streamId }` — worker-origin close acquires the stream's exclusive operation lease (refused with `STREAM_BUSY` while `tcp.submit_smtp` owns the stream; distinct from kernel-internal revocation/fencing abort)
  - `dns.resolve_srv { name } -> { records: [{ priority, weight, port, target }] }`
  - `dns.resolve_mx { domain } -> { records: [{ priority, exchange }] }`

### 3.2 Vault-Held OAuth, Owner-Authorized Account Binding & Secret Injection

Building on `CharioxEncryptedCredentialVaultStore` (M26), `GrantAppAccount` (`docs/APPS_V2_CONTRACTS.md` §10), and `room_secret_observations.scrub`:

- **Credential kinds stored in Vault** (never in App SQLite or config):
  1. `app_password` — username + password bound to an App installation account label and allowed IMAP/SMTP hostnames.
  2. `oauth2` — provider id, client id, token endpoint, scopes, refresh token, and cached short-lived access token + expiry.
- **Owner authority for account binding (`GrantAppAccount`):**
  - Preserves Apps v2 §10 strictly: **only the owner may bind an account to an App installation (`GrantAppAccount`); there is no agent tool that binds silently.**
  - Each Mail account binding in `DurableKernelStateStore` explicitly declares its allowed `imap_endpoints: [(host, port)]` and `smtp_endpoints: [(host, port)]` (covering any configured SMTP port, whether 465, 587, 2525, or custom). The TCP broker derives send-gating solely from `smtp_endpoints` on the kernel-owned binding, never from worker hints.
  - **Direct UI setup (human actor):** When the owner completes Add Account inside the Mail App view, the owner's client invokes `GrantAppAccount` directly after Vault secret storage / OAuth token capture.
  - **Agent-driven setup:** An agent may run autoconfig discovery and drive the kernel browser up to sign-in/2FA/consent (`popup_browser_region` / `owner_handoff_click` / `owner_handoff_input`) or request an app password (`vault_secret_request` / `credential_secret_capture`). Binding the resulting Vault entry to `com.chariox.mail` ALWAYS requires an explicit owner decision through the existing registered `app_binding_permission` card (naming the App, account label, IMAP/SMTP endpoints, and Vault entry ID); only the owner's approval executes `GrantAppAccount` in the kernel.
  - Each binding carries an immutable `vault_binding_id` (generation + `vault_credential_id`) so rebinding or revoking an account invalidates prior standing grants and pending agent-authorized outbox items (section 4.4).
- **Zero-secret worker authentication (`tcp.write_secret`):**
  - Requires an active TLS stream (`tls == true` or post-`upgrade_tls`) AND verifies that `(protocol, peer_host, peer_port)` matches an exact `(host, port)` entry in the active binding's `imap_endpoints` (for `protocol == "imap"`) or `smtp_endpoints` (for `protocol == "smtp"`) **before reading or injecting any Vault secret**. Connecting to a different port on an approved host (or using the wrong protocol role) is refused immediately with `ENDPOINT_NOT_BOUND` without touching the Vault.
  - For `app_password`: the worker sends a structured auth template (e.g. IMAP `LOGIN` / `AUTHENTICATE PLAIN`, SMTP `AUTH PLAIN` / `AUTH LOGIN`) with `${username}` and `${secret}` placeholders; the kernel resolves the Vault secret, encodes it (`plain`, `base64_sasl_plain`, or `imap_quoted`), writes directly to the TLS socket, and registers the secret with the scrubber so no echoed bytes or errors leak it back to the worker.
  - For `oauth2`: the kernel checks the cached access token; if missing or within 120 s of expiry, the kernel performs the HTTPS `grant_type=refresh_token` exchange directly, updates the Vault if the refresh token rotated, and injects the fresh SASL `XOAUTH2` payload (`base64("user=" + user + "\x01auth=Bearer " + accessToken + "\x01\x01")`) directly onto the TLS stream via `tcp.write_secret`.
  - Refresh tokens never leave the kernel process. Even access tokens and app passwords stay outside the Node worker heap, logs, and SQLite.
  - If the Vault is locked when a sync/send runs, the kernel raises the existing registered `vault_unlock` card and resumes once unlocked.
  - If an OAuth refresh returns `invalid_grant` (revoked/expired) or an M365 tenant blocks IMAP, the kernel returns a typed error code (`reauth_required`, `imap_disabled_by_tenant`, `cert_untrusted`) to the Mail App without raising an unregistered runtime card type (section 3.6).

### 3.3 Account-Scoped Standing Permissions (`StandingClass::SendMessage`)

`docs/APPS_V2_CONTRACTS.md` §1 and §9 implement owner-only standing permissions (`GrantAppStanding`, `RevokeAppStanding`, `ListAppStanding`, `/app standing grant|list|revoke`) with expiry and usage counting, currently scoped to GitHub repositories (`repo: owner/name`, `StandingClass::{Merge, Close, DeleteBranch, Review}`).

We generalize this for account-scoped Apps:
- Add `StandingClass::SendMessage` (`"send_message"`).
- Allow `standing.repo` in `UiActionDeclaration` and `GrantAppStandingRequest.repo` to be optional when `standing.account` is present; an account-scoped standing permission covers `(owner, installation_id, account, vault_binding_id, class)`.
- Existing repo-scoped classes (`merge`, `close`, `delete_branch`, `review`) continue to require `repo`.
- Revoking or rebinding the account's Vault entry (`vault_binding_id` change) automatically invalidates its standing send permission (matching §9's invariant).

### 3.4 Preinstalled Built-in App Lifecycle

Every kernel ships `com.chariox.mail` preinstalled:
- The signed v2 `.chariox-app` bundle (built from `apps/mail/` in this repo) is packaged alongside the kernel binary (embedded or installed in the kernel's `builtin-apps/` share dir and verified against the pinned Chariox first-party publisher key).
- On kernel boot (and on new owner profile initialization), `BuiltInAppBootstrapper` checks if `com.chariox.mail` is already installed for the owner:
  - If absent, activates it through the normal v2 release-store + installation path with pre-approved first-party built-in capabilities (no install wizard needed on first run).
  - If an older built-in version is installed on the `release` channel, runs forward migrations and activates the newer built-in release without losing local SQLite data or Vault bindings.
  - A `dev` channel push in a Room still overrides it in that Room for development, per `docs/APPS_V2_CONTRACTS.md` §3.

### 3.5 Incoming Mail Events -> Notification Center & Agent Triggers

Mail uses the single existing notification path (`docs/NOTIFICATION_CENTER_PLAN.md` §2, §6.1a, §6.2; `docs/EVENT_TRIGGER_PROTOCOL.md`):
- `com.chariox.mail` declares outgoing event `mail.received` (version 1) in `schemas/events.json`, with 4 source-declared options (`x-chariox-options`, matching §6.2's maximum of 4):
  1. `account` (`text`) — account email/id
  2. `folder` (`text`) — canonical folder role or path (e.g. `INBOX`)
  3. `from_domain` (`text`) — normalized sender domain
  4. `is_important` (`boolean`) — server importance/VIP flag
- **Unambiguous occurrence identity & retrievable message reference (aligned with `app_event.rs`):**
  - Because IMAP `UID` and `UIDVALIDITY` are mailbox-scoped (two folders in one account can share both), the worker computes `occurrenceId = sha256(accountId + "\0" + folderId + "\0" + folderUidValidity + "\0" + uid)`, where `folderId` is the folder's stable canonical identifier (immutable per mailbox path within the account). Two folders with identical `UIDVALIDITY` and `UID` therefore always produce distinct occurrence IDs and never suppress each other.
  - Because the existing kernel App-event adapter (`apps/kernel/src/durable_state/workflow_notifications/app_event.rs`) delivers only the occurrence envelope (`occurrence_id`), `WorkflowOutputPayload.data` (strictly the 4 declared `x-chariox-options`: `account`, `folder`, `from_domain`, `is_important`), and `output.message` (the event's `text`, up to 32 KiB):
    1. `messages` in Mail SQLite stores a unique index on `occurrence_id`, and `mail.read` accepts `{ occurrenceId }` (as well as `{ messageId }` or `{ threadId }`), so any woken agent can ALWAYS open the exact triggering message directly from the envelope's `occurrence_id` with zero reliance on extra structured fields.
    2. In addition, the event's `text` (`output.message`) carries the one-line summary (`"<Sender>: <Subject>"`) followed by a compact locator line `message_id=<id> account=<account> folder=<folder>`, so both `mail.read { occurrenceId }` and `mail.read { messageId }` resolve unambiguously to the single exact message.
  - Full message bodies stay in Mail SQLite and are fetched on demand via `mail.read`.
- When IDLE or polling detects a newly synced message (not during initial historical backfill), the worker emits `events.emit`. Agents subscribe via `chariox.notification.subscribe` (`prompt`, optional `options`, `mode: queue|steer`); people subscribe via Notification Center (`SubscribePerson`). Both survive kernel restarts.

### 3.6 Registered Runtime Cards & Non-Card Surfaces (`docs/RUNTIME_CARD_RULES.md`)

Per `docs/RUNTIME_CARD_RULES.md`, only individually registered types in `docs/runtime-card-types.json` (with matching approval in `docs/card-decisions.json`) may be raised as kernel runtime cards. Chariox Mail introduces **zero unregistered card types** for M1–M5 and maps every flow strictly onto existing registered types or in-app UI surfaces:

| Mail flow | Surface | Registered card type (from `docs/runtime-card-types.json`) or non-card surface |
|---|---|---|
| OAuth login, 2FA, passkey, CAPTCHA, consent, or app-password web page in kernel browser | Live browser card | `popup_browser_region`, `owner_handoff_click`, `owner_handoff_input` |
| Vault locked during sync / send / setup | Vault card | `vault_unlock` |
| Redacted app-password entry / browser secret capture | Vault card | `vault_secret_request`, `credential_secret_capture`, `credential_enrollment` |
| Owner approval to bind a newly authenticated mail account to `com.chariox.mail` during agent setup | App binding card | `app_binding_permission` |
| Agent invoking `mail.send` (when no standing grant or `/sudo`) or `mail.delete_permanent` | Confirmation card (`APP-CONFIRM-01`) | `app_view_confirmation` (M1 registers static action copy `copy.inspect_full_input = "Inspect full input"` on `app_view_confirmation` in `docs/runtime-card-types.json` and regenerates `packages/kernel-client/src/runtime-card-types.ts`; clients consume `runtimeCardCopy.app_view_confirmation.inspect_full_input` directly with zero hardcoded fallback) |
| Agent invoking `mail.unsubscribe` | Action approval card | `app_view_action` |
| Agent asking owner to decide next step during setup (e.g. M365 tenant blocks IMAP -> ask admin vs switch account; untrusted server certificate) | Agent question card | `Question` |
| Agent notifying owner of mail triage result when asked | Notice | `notify_person_notice_origin_agent` |
| Account re-sign-in needed, M365 IMAP disabled, missing Sent folder, sync error | **In-app Mail status banner / dialog** (non-card) | Rendered inside the Mail App view with clear human guidance and a one-click Reconnect / Fix action; zero raw IMAP/OAuth error text. No unregistered runtime card is emitted. |
| Mail notification actions on phone (Archive, Delete, Mark Read, Reply) | Mail App notification surface / OS notification action | Invokes Mail App view/backend actions directly; does not create an unregistered runtime card type. |

If Miguel later chooses to add dedicated Mail card types to `docs/runtime-card-types.json`, that approval is tracked separately in `docs/MAIL_SITTING.md` and is not a prerequisite for M1–M5.

## 4. Mail Engine Design (`apps/mail/`)

### 4.1 Runtime & Libraries

- **Runtime:** `runtime.engine: "node"`, Node.js 24 LTS contained worker (PR #1906), `packages/app-sdk-js`.
- **Dependencies (per plan §3, permissive OSS licenses):**
  - `imapflow` (MIT) — IMAP4rev1/rev2 client supporting IDLE, CONDSTORE, QRESYNC, `SPECIAL-USE`, `X-GM-EXT-1`. Connected via a thin `BrokerDuplexSocket` wrapping `broker.tcp.*` and custom auth hook calling `broker.tcp.write_secret`.
  - `nodemailer` (MIT-0) — `MailComposer` for local draft MIME serialization (IMAP `APPEND` to Drafts/Sent) and SMTP protocol helpers for pre-auth `EHLO`/STARTTLS capability discovery; authenticated message submission uses kernel-serialized `broker.tcp.submit_smtp` (section 4.4) so outbound envelope and MIME structure remain kernel-pinned.
  - `mailparser` (MIT) — streaming RFC 5322 / MIME parser with HTML/text/attachment/CID extraction.
  - `node:sqlite` (`DatabaseSync`, built into Node 24 LTS) — zero native addons; stores per-account cache under the installation's writable `data/` directory.

### 4.2 Local SQLite Schema (`data/mail.db`)

WAL mode, single SQLite database per installation with strict `account_id` partitioning and schema migrations (`PRAGMA user_version`):
- `accounts` — `id`, `email`, `display_name`, `color`, `avatar_json`, `imap_config_json`, `smtp_config_json`, `auth_kind` (`app_password` | `oauth2`), `vault_account_label`, `vault_binding_id`, `provider_id`, `sync_settings_json`, `delete_policy_json`, `status`, `last_error_code`, `created_at_ms`. (Zero secrets stored here.)
- `identities` — `id`, `account_id`, `name`, `email`, `reply_to`, `signature_text`, `signature_html`, `signature_position`, `is_default`.
- `folders` — `id`, `account_id`, `path`, `delimiter`, `special_use` (`inbox|archive|drafts|sent|spam|trash|all`), `uid_validity`, `uid_next`, `highest_modseq`, `sync_enabled`, `push_enabled`, `notify_enabled`, `in_top_group`, `visible`, `unread_count`, `total_count`.
- `messages` — `id` (stable unique primary key), `occurrence_id` (unique indexed `sha256(accountId\0folderId\0uidValidity\0uid)`), `account_id`, `folder_id`, `uid`, `modseq`, `message_id` (RFC 5322), `in_reply_to`, `references_json`, `thread_id`, `gm_msgid`, `gm_thrid`, `subject`, `from_json`, `to_json`, `cc_json`, `bcc_json`, `date_ms`, `arrival_ms`, `snippet`, `flags_json` (`\Seen`, `\Flagged`, `\Answered`, `\Draft`, `\Deleted`), `labels_json`, `has_attachments`, `size_bytes`, `body_fetched`, `list_unsubscribe_json`.
- `message_bodies` — `message_id`, `text_body`, `html_body`, `raw_headers`, `fetched_at_ms` (populated on demand; evicted LRU if cache exceeds configured cap).
- `attachments` — `id`, `message_id`, `part_id`, `filename`, `content_type`, `size_bytes`, `sha256`, `content_id`, `is_inline`, `local_blob_path` (downloaded on open into `data/blobs/`).
- `drafts` — `id`, `account_id`, `identity_id`, `version` (monotonically incremented on every edit), `remote_uid`, `envelope_json` (`from`, `reply_to`, `to`, `cc`, `bcc`, `subject`, `in_reply_to`, `references`, `disposition_notification_to`), `hide_user_agent` (`INTEGER NOT NULL`), `hide_timezone` (`INTEGER NOT NULL`), `text_body`, `html_body`, `parts_json` (`[{ id, filename, content_type, disposition, content_id, size_bytes, sha256 }]`), `message_digest`, `updated_at_ms`. Persisting the resolved `hide_user_agent` and `hide_timezone` flags per draft version ensures reopening a draft after changing global defaults reconstructs the identical canonical object and `message_digest`.
- `messages_fts` — SQLite FTS5 virtual table indexing `subject`, `from_text`, `to_text`, `snippet`, `text_body`, `attachment_names`, synchronized atomically whenever messages are inserted, updated, or purged.
- `outbox` — `id`, `account_id`, `identity_id`, `snapshot_json` (immutable confirmed envelope + body + attachment refs), `message_digest`, `kernel_ticket_id` (opaque kernel-issued send authorization ticket ID; authority and retry state live in kernel `DurableKernelStateStore`, never trusted from SQLite alone), `send_after_ms`, `status` (`queued|sending|sent|failed|uncertain|authorization_revoked`), `attempts`, `last_error_code`, `created_at_ms`.
- `pending_ops` — offline mutation journal (`mark_read`, `flag`, `move`, `copy`, `delete`, `label`, `expunge`) replayed on reconnect; also stores inverse metadata for Undo.
- `remote_image_allowlist` — `(account_id, sender_address, allowed_at_ms)` for per-sender remote image approval.
- `preferences` — general display/interaction/notification/privacy settings JSON.

### 4.3 Sync, IDLE, Offline Expunge Reconciliation & Reconnect Semantics

1. **Initial sync per folder:** `SELECT` folder -> record `uidValidity`, `uidNext`, `highestModseq` -> fetch last `local_folder_size` (default 250) headers + `BODYSTRUCTURE` + snippet (`BODY.PEEK[TEXT]<0.512>`). Initial backfill suppresses `mail.received` notifications.
2. **Incremental sync, offline expunge reconciliation & restart recovery:**
   - **UIDVALIDITY changed:** invalidate that folder's cached rows (including `message_bodies` and `messages_fts` entries) and resync cleanly.
   - **QRESYNC (RFC 7162) supported:** open folder with `QRESYNC (uidValidity highestModseq knownUidSet)`. Apply `VANISHED (EARLIER)` responses to purge messages expunged while disconnected (deleting from `messages`, `message_bodies`, `attachments`, and `messages_fts`), apply flag deltas from `FETCH`, and fetch new UIDs `uidNext:*`.
   - **CONDSTORE only or plain IMAP4rev1 (no QRESYNC):**
     1. Fetch new messages `UID uidNext:*`.
     2. Fetch flag deltas (`CHANGEDSINCE highestModseq` when `CONDSTORE` is supported, else `UID FETCH <cachedUidSet> (FLAGS)`).
     3. **Expunge reconciliation (strict UID matching):** run `UID SEARCH UID <minCachedUid>:<maxCachedUid>` (using the explicit RFC 3501 `UID` search-key — never bare `<min>:<max>`, which matches message sequence numbers!) or an unfiltered `UID FETCH <cachedUidSet> (FLAGS)` over the cached window; compute `expunged = localCachedUids \ serverUids` and delete all `expunged` rows from `messages`, `message_bodies`, `attachments`, and `messages_fts`.
   - A kernel restart reopens SQLite, reads saved `uidValidity`/`uidNext`/`highestModseq`, reconnects IDLE, and reconciles only deltas and expunges — never a full body/header resync (`mail/M1-SYNC-PUSH`).
3. **Real-time push:** Maintain `imapflow` IDLE on up to `max_push_folders` (default 5: INBOX first, then user-enabled push folders). Re-issue IDLE every 24 minutes (before RFC 2177's 29-minute timeout). Handle live `EXISTS`, `EXPUNGE`/`VANISHED`, and `FLAGS` updates immediately. Exponential backoff (2s -> 5s -> 15s -> 60s) on transient disconnects.
4. **Polling fallback:** Register kernel `schedule.set` wakes for folders configured with polling or servers lacking IDLE.
5. **Two-way flag & folder sync:** Local actions update SQLite optimistically, append to `pending_ops`, push to IMAP immediately when online, and reconcile server-side changes via IDLE/reconnect.

### 4.4 Kernel-Enforced Outbox Authorization, MIME Serialization, Crash-Safe Recovery & Live Fencing

The kernel — never the worker's SQLite database and never worker-serialized SMTP bytes — is the sole authority for send consent, outgoing MIME structure, envelope routing, and crash-safe delivery state:

1. **Kernel-issued send authorization tickets (`DurableKernelStateStore`):**
   - Whenever `mail.send` passes the kernel gate (human actor via Mail UI, owner Confirm on `app_view_confirmation`, active `GrantAppStanding(send_message, account)`, or live `/sudo` task), the **kernel** mints and persists an unforgeable `SendAuthorizationTicket` in `DurableKernelStateStore` containing:
     - identity & authority: `{ ticket_id, owner, installation_id, account_label, vault_binding_id, origin: Human | OneTimeConfirmed | Standing { standing_id } | Sudo { sudo_task_id }, created_at_ms }`;
     - **pinned complete structured message representation** (copied directly from the confirmed `mail.send` input inside the kernel; uses the exact same canonical schema as `mail.draft`'s `sendSnapshot` and `mail.send` input):
       `{ accountId, identityId, from, replyTo?, to, cc, bcc, subject, inReplyTo?, references?, dispositionNotificationTo?, hideUserAgent, hideTimezone, textBody, htmlBody?, parts: [{ id, filename, contentType, disposition: "attachment" | "inline", contentId?, sizeBytes, sha256 }] }`, with `messageDigest = sha256(RFC 8785 canonical JSON of that object)` (excluding `draftId`, `draftVersion`, and `messageDigest` itself, so `mail.draft`, `mail.send` validation, and the persisted `SendAuthorizationTicket` compute the exact same digest);
     - **durable two-phase delivery state:**
       `Approved | InFlightPreTerminator { attempt_id, started_at_ms } | InFlightTerminatorCommitted { attempt_id, checkpointed_at_ms } | Accepted { smtp_code, accepted_at_ms, rfc822_message_id } | RejectedTerminal { smtp_code, rejected_at_ms } | Uncertain { attempt_id, checkpointed_at_ms } | Revoked`.
   - The kernel passes `ticket_id` into the `mail.send` invocation context. The worker stores only the opaque `kernel_ticket_id` in its `outbox` row; it cannot mint, forge, or alter ticket provenance, pinned headers/MIME structure, or state.
2. **Send-gating, chunked attachment staging & kernel MIME serialization (`tcp.submit_smtp`):**
   - Which TCP endpoints are send-gated is derived exclusively from the kernel-owned `GrantAppAccount` binding's `smtp_endpoints` (`[(host, port)]`), covering every configured SMTP port (465, 587, 2525, or custom).
   - Once a stream to any bound `smtp_endpoint` authenticates via `tcp.write_secret` (which enforces exact `(protocol, host, port)` match before reading Vault), generic `tcp.write` is **refused** on that stream. Message transmission is possible ONLY through `tcp.submit_smtp`.
   - Attachments (including files larger than the 1 MiB FD3 frame limit, up to 25 MiB total per message) are streamed to kernel-owned temporary staging via bounded `<= 256 KiB` chunks (`tcp.stage_attachment_begin` / `_chunk` / `_finish`). The kernel hashes every staged part incrementally and verifies that the complete set of staged parts matches `ticket.parts` (`id`, `size_bytes`, `sha256`) with zero missing, extra, or altered bytes (`DISPATCH_SNAPSHOT_MISMATCH` if anything differs, before touching the SMTP socket).
   - Inside `tcp.submit_smtp`, **before transmitting a single `MAIL FROM`, `RCPT TO`, or `DATA` byte**, the kernel:
     1. **Acquires the stream's single exclusive operation lease (`StreamLease`):** Every worker operation on a stream (`tcp.read`, `tcp.write`, `tcp.upgrade_tls`, `tcp.write_secret`, worker-origin `tcp.close`, and `tcp.submit_smtp`) shares one exclusive per-stream lease (`Idle | WorkerOp | SmtpAttempt(AttemptId)`). If a `tcp.read` or any other worker op is already in progress, or another `tcp.submit_smtp` holds the stream, `tcp.submit_smtp` returns `STREAM_BUSY` immediately before reserving any ticket. Conversely, while `SmtpAttempt(AttemptId)` holds the lease (from `MAIL FROM` through the final SMTP reply), ANY worker-origin `tcp.read`, `tcp.write`, `tcp.upgrade_tls`, `tcp.write_secret`, `tcp.close`, or competing `tcp.submit_smtp` on `streamId` is immediately refused with `STREAM_BUSY` so no concurrent read can steal the final SMTP reply and no worker-origin close can disrupt an active settlement. Kernel-internal revocation/fencing uses a separate internal abort handle outside the worker lease. Any interrupted or non-cleanly-reset transaction closes the stream before releasing the lease so no subsequent ticket can inherit an unsynchronized SMTP protocol state.
     2. Executes **one atomic conditional ticket reservation transaction** in `DurableKernelStateStore`: verifies that the authenticated SMTP stream's `(owner, installation_id, account_label, vault_binding_id)` matches the ticket's `(owner, installation_id, account_label, vault_binding_id)` (refusing `STREAM_ACCOUNT_MISMATCH` with zero SMTP commands if mismatched), revalidates live authority (`vault_binding_id` still matches the active `GrantAppAccount` binding; for `Standing`, `standing_id` is still active and bound to `vault_binding_id`; for `Sudo`, `sudo_task_id` is still active), AND conditionally transitions `Approved -> InFlightPreTerminator { attempt_id }` in the same atomic transaction (`WHERE ticket_id = ? AND owner = ? AND installation_id = ? AND account_label = ? AND vault_binding_id = ? AND state = 'Approved'`). If zero rows transition (because another concurrent stream already reserved the ticket, or it is `Accepted`/`RejectedTerminal`/`Uncertain`/`Revoked`), the kernel releases the stream lease and refuses immediately (`TICKET_IN_FLIGHT`, `TICKET_ALREADY_ACCEPTED`, `TICKET_REJECTED_TERMINAL`, `TICKET_UNCERTAIN`, or `AUTHORIZATION_REVOKED`) with zero SMTP commands.
     3. **Kernel-side deterministic RFC 5322 / MIME serialization:**
        - The kernel itself builds the exact MIME tree (`multipart/mixed` -> `multipart/related` for `disposition == "inline"` with exact `Content-ID` -> `multipart/alternative` for `text_body` + `html_body`, plus `disposition == "attachment"` parts) and headers (`From`, optional `Reply-To`, `To`, `Cc`, `Subject`, `Date`, `Message-ID`, optional `In-Reply-To`/`References`, optional `Disposition-Notification-To`; never emitting `Bcc` in headers) directly from the ticket's confirmed representation and verified staged attachment bytes.
        - **Privacy headers derived strictly from the pinned flags:** `hideUserAgent == true` omits `User-Agent` and `X-Mailer` completely (`false` emits `User-Agent: Chariox Mail/<version>`); `hideTimezone == true` emits `Date:` in UTC `+0000` (`false` emits the local/configured timezone offset).
        - The kernel constructs SMTP `MAIL FROM:<ticket.from>` and `RCPT TO:<addr>` strictly from `ticket.to ∪ ticket.cc ∪ ticket.bcc`.
        - Neither `Reply-To`, privacy headers, recipient lists, inline `Content-ID` mappings, nor body variants can diverge from what the owner confirmed.
3. **Kernel-owned settlement, bounded deadlines, two-phase durable checkpointing, RFC 5321 dot-transparency & crash/timeout recovery:**
   - **Kernel-owned settlement across worker teardown vs live-worker broker timeout:** Once step 2 reserves the ticket, SMTP transmission and durable settlement execute inside a **kernel-owned supervisor task** decoupled from `worker_peer/actor.rs` request cancellation and its 30 s broker-request deadline (`DEADLINE_EXCEEDED`), governed by three explicit kernel deadlines covering every sub-phase (60 s Phase 1 pre-terminator deadline; **30 s Phase 2 `Writing` terminator-handoff deadline**; 60 s Phase 2 `HandedOff` final-reply deadline) and one per-attempt in-memory handoff state guarded by `account_fence_mutex`: `terminator_handoff_state = PreHandoff | Writing { bytes_handed_off: usize } | HandedOff`.
     - **Worker disconnect / teardown (serialized under `account_fence_mutex`):**
       - In `PreHandoff` (covering BOTH `InFlightPreTerminator` AND the window after `fsync(InFlightTerminatorCommitted)` before any terminator bytes are handed to the OS transport): immediately aborts the attempt, closes the SMTP socket (zero terminator bytes handed off), releases `StreamLease`, durably settles to `Revoked` if `fenced_revoked` / authority invalid else `Approved`, and publishes `ticket.settled`.
       - In `Writing { bytes_handed_off }`: cancels any remaining application-controlled terminator writes, closes the SMTP socket, and releases `StreamLease`; if `bytes_handed_off == 0`, durably settles to `Revoked` (if fenced/invalid) else `Approved`; if `bytes_handed_off > 0`, durably settles to `Uncertain`; publishes `ticket.settled`.
       - In `HandedOff` (complete terminator TLS record already handed to the OS transport): keeps the socket open up to the 60 s final-reply deadline strictly for reply-only settlement and publishes `ticket.settled`.
     - **Live-worker broker timeout (`DEADLINE_EXCEEDED` at 30 s while worker stays connected):** Regardless of whether the attempt is in Phase 1, Phase 2 `Writing`, or Phase 2 `HandedOff`, the kernel supervisor continues up to its bounded 60 s / 30 s / 60 s deadlines, durably settles the outcome, releases/closes the stream, and publishes `ticket.settled` for the live worker to reconcile without restarting.
     - **Full kernel crash/restart:** Startup recovery deterministically settles every `InFlightPreTerminator` (`Revoked` if fenced/authority invalid, else `Approved`) and every `InFlightTerminatorCommitted -> Uncertain`.
   - **Phase 1 (pre-terminator, 60 s deadline, `PreHandoff`, after exclusive `StreamLease` + atomic `Approved -> InFlightPreTerminator` reservation):** The kernel writes `MAIL FROM`, `RCPT TO`, `DATA`, and all serialized MIME body lines **except** the final `<CRLF>.<CRLF>`. Every transmitted `DATA` line is strictly `<CRLF>`-normalized (no bare `\r` or `\n` that could smuggle a terminator) and **RFC 5321 §4.5.2 dot-stuffed** (any line beginning with `.` is transmitted as `..`) so message content (such as a plain-text line consisting of a single `.`) can never prematurely terminate `DATA` before the Phase 2 checkpoint.
     - Any connection drop, TLS error, Phase 1 60 s timeout, or `4xx` transient rejection before the Phase 2 checkpoint closes/resets the SMTP stream and runs the serialized settlement transaction: transitions `InFlightPreTerminator -> Revoked` (`outcome: "authorization_revoked"`) if authority was revoked/rebound/expired (`fenced_revoked`), otherwise rolls back `InFlightPreTerminator -> Approved` (`outcome: "rejected_retryable"`).
     - Any `5xx` permanent rejection at `MAIL FROM` / `RCPT TO` / `DATA` commits `InFlightPreTerminator -> RejectedTerminal` (`outcome: "rejected_terminal"`).
   - **Phase 2 (durable pre-terminator checkpoint, 30 s terminator-handoff deadline & 60 s final-reply deadline):**
     1. First, while still in `PreHandoff`, the kernel executes an atomic conditional checkpoint (`fsync`) in `DurableKernelStateStore` verifying `state == 'InFlightPreTerminator'` AND `fenced_revoked == false`, committing `InFlightTerminatorCommitted { attempt_id, checkpointed_at_ms }`. (If fenced before checkpoint, aborts without writing `<CRLF>.<CRLF>`, closes the stream, releases `StreamLease`, and returns `outcome: "authorization_revoked"`.)
     2. Before handing any terminator byte to the TLS/OS transport, the supervisor acquires `account_fence_mutex` and checks BOTH `fenced_revoked` AND `worker_disconnected`:
        - If `fenced_revoked == true` (revocation won between `fsync` and handoff): writes **zero** terminator bytes, closes the SMTP socket, releases `StreamLease`, durably transitions `InFlightTerminatorCommitted -> Revoked`, releases `account_fence_mutex`, and returns `outcome: "authorization_revoked"`.
        - If `worker_disconnected == true` (worker teardown won between `fsync` and handoff): writes **zero** terminator bytes, closes the SMTP socket, releases `StreamLease`, durably transitions `InFlightTerminatorCommitted -> Approved` (or `Revoked` if authority invalid), releases `account_fence_mutex`, and publishes `ticket.settled`.
        - Otherwise, transitions `terminator_handoff_state = Writing { bytes_handed_off: 0 }`, encodes the TLS record carrying `<CRLF>.<CRLF>`, and flushes it to the OS socket in a **deadline-bounded (30 s) and cancellation-checked write/readiness loop**:
          - Before starting each nonblocking write, acquires `account_fence_mutex` and checks `fenced_revoked`, `worker_disconnected`, and whether the 30 s `Writing` deadline has expired. If any of those fired while the handoff is still incomplete (`bytes_handed_off < record_len`), stops issuing writes immediately, closes the SMTP socket, releases `StreamLease`, durably settles based on `bytes_handed_off` and current authority (`bytes_handed_off == 0` -> `Revoked` / `outcome: "authorization_revoked"` when fenced/invalid else `Approved` / `outcome: "rejected_retryable"`; `bytes_handed_off > 0` -> `Uncertain` / `outcome: "uncertain"`), and publishes `ticket.settled`.
          - When an allowed nonblocking write completes the remaining bytes of the TLS terminator record (`bytes_handed_off == record_len`) — even if wall-clock time crossed the 30 s deadline during that write — commits `terminator_handoff_state = HandedOff` inside the same `account_fence_mutex` critical section and proceeds directly to step 3 (reply-only settlement) without closing the socket.
     3. Once `HandedOff`, the supervisor awaits the SMTP final reply (bounded 60 s deadline):
        - **Final `2xx` (`250 OK`):** durably commits `InFlightTerminatorCommitted -> Accepted { smtp_code, accepted_at_ms, rfc822_message_id }` (`outcome: "accepted"`, terminal — preserved as truth even if authority was revoked while waiting for the final reply).
        - **Final `4xx` transient rejection:** SMTP explicitly rejected the message as retryable (RFC 5321 §4.2.1); if authority was revoked/rebound/expired (`fenced_revoked`), durably commits `InFlightTerminatorCommitted -> Revoked` and returns `outcome: "authorization_revoked"` (never `"rejected_retryable"`), otherwise commits `Approved` and returns `outcome: "rejected_retryable"`.
        - **Final `5xx` permanent rejection:** durably commits `InFlightTerminatorCommitted -> RejectedTerminal { smtp_code }` (`outcome: "rejected_terminal"`, non-retryable).
        - **Disconnect, 60 s read timeout, or kernel crash while in `InFlightTerminatorCommitted` without a persisted final reply:** durably commits (or recovers on startup as) `Uncertain { attempt_id, checkpointed_at_ms }` (`outcome: "uncertain"`, preserved even if authority was revoked). Reconnect **never auto-retries** an `Uncertain` ticket (preventing silent duplicate mail); the Mail UI prompts explicit owner resolution (**Mark as sent** or **Send again**, requiring a fresh ticket).
   - **Worker outbox state handling & reconciliation (live outcomes, `DEADLINE_EXCEEDED`, and startup/reconnect):**
     - On a live `tcp.submit_smtp` reply, the worker maps `outcome` directly: `"accepted" -> sent`, `"rejected_retryable" -> queued`, `"rejected_terminal" -> failed`, `"uncertain" -> uncertain`, `"authorization_revoked" -> authorization_revoked`.
     - Whenever the worker starts/reconnects — **before scheduling any sends** — OR whenever a live `tcp.submit_smtp` call returns `DEADLINE_EXCEEDED` (broker 30 s timeout while the kernel supervisor is still running) or a transport error without a settled outcome, the worker keeps the outbox row in `sending` (never issuing a duplicate attempt) and reconciles **every non-terminal row in SQLite `outbox` (`status IN ('queued', 'sending')`)** against `tcp.ticket_status { ticketId }`:
       - `InFlightPreTerminator` or `InFlightTerminatorCommitted` -> stay attached in `sending`, subscribe to `ticket.settled` (with bounded polling fallback `1s -> 2s -> 5s` via `tcp.ticket_status`) until the kernel supervisor publishes a settled state, then apply that state's rule below;
       - `Accepted` -> mark `sent` (and append to Sent if missing; never re-sends);
       - `Approved` -> set `queued` (eligible for retry);
       - `RejectedTerminal` -> mark `failed`;
       - `Uncertain` -> mark `uncertain`;
       - `Revoked` -> mark `authorization_revoked`.
4. **Serialized active SMTP session fencing on authority change:**
   - The kernel TCP broker indexes all live authenticated streams by `(owner, installation_id, account_label, vault_binding_id, is_smtp)`.
   - On `RevokeAppAccount` or account rebind (`GrantAppAccount` changing `vault_binding_id`): acquiring `account_fence_mutex` and executing one serialized `DurableKernelStateStore` transaction, the kernel records the revocation/rebind, transitions all `Approved` tickets for the old `vault_binding_id` to `Revoked`, and sets `fenced_revoked = true` on all `InFlightPreTerminator` and `InFlightTerminatorCommitted` tickets for that binding. It then immediately closes all live IMAP streams and every SMTP stream whose `terminator_handoff_state` is NOT `HandedOff` (covering idle streams, `PreHandoff` before or after `fsync`, AND `Writing` under backpressure, cancelling all remaining application-controlled writes so `bytes_handed_off == 0` settles `Revoked` and `bytes_handed_off > 0` settles `Uncertain`). Only an SMTP stream already in `HandedOff` before revocation stays open strictly to read its single final SMTP reply (preserving actual `Accepted`/`RejectedTerminal`/`Uncertain` truth, settling `4xx` as `Revoked` -> `outcome: "authorization_revoked"`), and is closed immediately upon settlement.
   - On `RevokeAppStanding`, standing grant expiry, or `/sudo` task end: acquires `account_fence_mutex` and performs the identical serialized fencing transaction (`Approved -> Revoked`, `fenced_revoked = true` on in-flight tickets tied to that standing grant / `/sudo` task, closing every SMTP stream not yet `HandedOff` immediately, and closing `HandedOff` streams immediately after their single final reply settles).

### 4.5 Autoconfig Pipeline (`mail/M1-AUTOCONFIG`)

Follows Thunderbird for Android's `PriorityParallelRunner` order (matching `feature/autodiscovery`):
1. **Bundled Thunderbird ISPDB** (JSON snapshot built from Mozilla ISPDB XMLs, refreshed at release time) — instant, zero network latency, covers Gmail, Outlook/Hotmail/Live/Office365, Yahoo, AOL, iCloud, Fastmail, GMX, WEB.DE, mail.com, Zoho, and ~1,000+ global providers.
2. **Provider HTTPS Autoconfig** (via brokered `http.fetch`):
   - `https://autoconfig.<domain>/mail/config-v1.1.xml?emailaddress=<email>`
   - `https://<domain>/.well-known/autoconfig/mail/config-v1.1.xml`
3. **MX-domain ISPDB + Autoconfig:** resolve `MX` for `<domain>` via `broker.dns.resolve_mx`, extract base domain (e.g. `aspmx.l.google.com` -> `google.com`/`gmail.com`, `*.mail.protection.outlook.com` -> `outlook.com`), and look up ISPDB/autoconfig for the MX host domain. Auto-detects custom-domain Google Workspace, M365, Fastmail, and Zoho accounts with zero typing.
4. **Microsoft Autodiscover** (`https://autodiscover.<domain>/autodiscover/autodiscover.xml` / `https://<domain>/autodiscover/autodiscover.xml` when MX or domain hints Exchange/M365).
5. **DNS SRV (RFC 6186)** via `broker.dns.resolve_srv`:
   - `_imaps._tcp.<domain>` (preferred) -> fallback `_imap._tcp.<domain>`
   - `_submissions._tcp.<domain>` (preferred) -> fallback `_submission._tcp.<domain>`
6. **Manual entry:** shown only if steps 1–5 fail or user explicitly chooses manual edit.

### 4.6 Provider Sign-in Matrix & Kernel-Owned OAuth Redirect Contract

OAuth endpoints and scopes verified against `thunderbird-android`'s `TbOAuthConfigurationFactory.kt`.
**Invariant:** Chariox Cloud NEVER hosts an OAuth callback endpoint and NEVER receives an authorization code, refresh token, or access token. Every provider uses a verified kernel-local return path captured directly by the user's kernel:

| Provider | IMAP / SMTP | Auth route | OAuth endpoints / scopes | Verified kernel-owned redirect contract | Notes |
|---|---|---|---|---|---|
| **Gmail / Google Workspace** | `imap.gmail.com:993` / `smtp.gmail.com:465` (TLS) | OAuth 2.0 (XOAUTH2) or App Password | Auth: `https://accounts.google.com/o/oauth2/v2/auth`<br>Token: `https://oauth2.googleapis.com/token`<br>Scope: `https://mail.google.com/` | **RFC 8252 ephemeral loopback:** `http://127.0.0.1:<ephemeral>/oauth/callback` (officially supported by Google Desktop OAuth clients without pre-registering ports). PKCE (`S256`). | Unverified Google app at M2 (warning screen, <=100 test users); restricted-scope verification started at sitting. App password bridges everyone until verification passes. `X-GM-EXT-1` enabled. |
| **Outlook.com / Hotmail / Live / Microsoft 365** | `outlook.office365.com:993` / `smtp.office365.com:587` (STARTTLS) | OAuth 2.0 (XOAUTH2) only | Auth: `https://login.microsoftonline.com/common/oauth2/v2.0/authorize`<br>Token: `https://login.microsoftonline.com/common/oauth2/v2.0/token`<br>Scopes: `openid profile email offline_access https://outlook.office.com/IMAP.AccessAsUser.All https://outlook.office.com/SMTP.Send` | **RFC 8252 loopback (matching path):** registered `http://localhost/oauth/callback` on Entra ID Mobile & Desktop public client; kernel binds `127.0.0.1:<ephemeral>` and requests `http://localhost:<ephemeral>/oauth/callback` (Entra ignores the ephemeral port while requiring an exact path match). PKCE (`S256`), public client (no client secret). | Basic auth off at Microsoft. Detect M365 IMAP-disabled / admin consent -> in-app guidance panel + `Question` card during agent setup; zero raw error text (`mail/M2-BLOCKED`). |
| **Yahoo Mail** | `imap.mail.yahoo.com:993` / `smtp.mail.yahoo.com:465` (TLS) | OAuth 2.0 (XOAUTH2) or App Password | Auth: `https://api.login.yahoo.com/oauth2/request_auth`<br>Token: `https://api.login.yahoo.com/oauth2/get_token`<br>Scope: `mail-w` | **Kernel-browser intercepted custom scheme** `com.chariox.mail://oauth2redirect` (matching Thunderbird's `${APPLICATION_ID}://oauth2redirect` pattern; intercepted inside the kernel browser's navigation handler before any external OS launch so the code never leaves the kernel), or fixed loopback `http://127.0.0.1:43188/oauth/callback` if Yahoo Portal permits it. **Fallback gate:** if Yahoo registration rejects both kernel-owned redirect URIs and mandates a public HTTPS callback, Yahoo OAuth stays `BLOCKED` (do not route codes through Cloud) and Yahoo uses App Password. | Verified during Yahoo registration in `MAIL_SITTING.md`. |
| **AOL Mail** | `imap.aol.com:993` / `smtp.aol.com:465` (TLS) | OAuth 2.0 (XOAUTH2) or App Password | Auth: `https://api.login.aol.com/oauth2/request_auth`<br>Token: `https://api.login.aol.com/oauth2/get_token`<br>Scope: `mail-w` | Same verified kernel-browser custom-scheme (`com.chariox.mail://oauth2redirect`) or fixed-loopback contract and `BLOCKED` fallback gate as Yahoo. | Shares Yahoo developer platform. |
| **iCloud Mail** | `imap.mail.me.com:993` / `smtp.mail.me.com:587` (STARTTLS) | App-specific password | — | — | Apple offers no third-party OAuth; agent navigates `account.apple.com` in kernel browser, person confirms Apple ID 2FA on `popup_browser_region`, generated password stored in Vault + owner confirms `app_binding_permission`. |
| **Fastmail** | `imap.fastmail.com:993` / `smtp.fastmail.com:465` (TLS) | App password in v1 (OAuth & JMAP deferred to Post-v1) | *(Post-v1: `https://api.fastmail.com/oauth/authorize`, scopes `protocol-imap`/`protocol-smtp`)* | — | Fastmail third-party OAuth requires partner client registration (`TbOAuthConfigurationFactory.kt` uses Mozilla's registered client); explicitly deferred to Post-v1 in `MAIL_PARITY.md` (`ACC-09b`). App password provides full scoped IMAP/SMTP in M1. |
| **GMX / WEB.DE / mail.com** | `imap.gmx.net:993` / `mail.gmx.net:587` (via ISPDB) | Password / App password | — | — | Agent enables "POP3/IMAP Abruf" in webmail settings when IMAP returns disabled, raising live browser cards only for login/2FA/CAPTCHA. |
| **Zoho Mail** | `imap.zoho.com` (`.eu`/`.in`) `:993` / `smtp.zoho.com:465` | App password (OAuth Post-v1) | — | — | Region detected from MX/domain. |
| **Generic IMAP/SMTP** | Autoconfig / SRV / Manual | Password / App password | — | — | Includes self-hosted Dovecot+Postfix drill server. |
| **Proton Mail** | Out of v1 scope | — | — | — | See §9 "Decisions taken for Miguel". |

## 5. Agent Surface & Signed Declarations (`schemas/ui-actions.json`)

All actions follow `docs/APPS_V2_CONTRACTS.md` §8 and §9:

| Action | Effect | Input summary | Output summary | Transcript / Undo / Gate |
|---|---|---|---|---|
| `mail.accounts` | `read` | `{}` | `{ accounts: [{ id, email, displayName, provider, status, unreadCount, sendPermitted }] }` | No secrets returned |
| `mail.search` | `read` | `{ query?, accountId?, folder?, from?, to?, unreadOnly?, starredOnly?, hasAttachment?, sinceMs?, beforeMs?, includeServer?, limit? }` | `{ messages: [{ id, threadId, accountId, folder, subject, from, dateMs, snippet, unread, starred, labels, hasAttachments }] }` | Scrubbed via `room_secret_observations` |
| `mail.read` | `read` | `{ occurrenceId? \| messageId? \| threadId?, markRead?, includeRawHeaders? }` | `{ threadId, messages: [{ id, occurrenceId, subject, from, to, cc, dateMs, textBody, sanitizedHtmlExcerpt, attachments: [{ id, filename, contentType, sizeBytes }] }] }` | Resolves directly from notification `occurrenceId` or `messageId`; marks read only when `markRead: true` |
| `mail.draft` | `write` | `{ accountId, identityId?, replyTo?, to, cc?, bcc?, subject, inReplyTo?, references?, dispositionNotificationTo?, hideUserAgent?, hideTimezone?, textBody?, htmlBody?, replyToMessageId?, replyAll?, parts?: [{ id?, filename, contentType, disposition: "attachment" \| "inline", contentId?, filePath }] }` | `{ draftId, draftVersion, sendSnapshot }` | Saved to SQLite + IMAP Drafts; `sendSnapshot` uses the **exact same canonical RFC 8785 schema and `messageDigest`** as `mail.send` input and `SendAuthorizationTicket` (`{ accountId, identityId, from, replyTo?, to, cc, bcc, subject, inReplyTo?, references?, dispositionNotificationTo?, hideUserAgent, hideTimezone, textBody, htmlBody?, parts: [{ id, filename, contentType, disposition, contentId?, sizeBytes, sha256 }] }` hashed with SHA-256, plus `draftId`, `draftVersion`, `messageDigest` alongside) so it passes directly to `mail.send` intact; Undo deletes draft |
| `mail.send` | `person_confirmed` | **Complete immutable structured snapshot required (never a bare `draftId`):** `{ accountId, identityId, from, replyTo?, to, cc, bcc, subject, inReplyTo?, references?, dispositionNotificationTo?, hideUserAgent, hideTimezone, textBody, htmlBody?, parts: [{ id, filename, contentType, disposition: "attachment" \| "inline", contentId?, sizeBytes, sha256 }], draftId?, draftVersion?, messageDigest }` | `{ outboxId, sent, queuedOffline, messageId }` | `confirmationView: "mail_send_preview"` renders summary within the 480×320 inert protected region (`From`, `Reply-To`, `To`, `Cc`, `Bcc` counts/addresses, `Subject`, attachment/inline parts, body preview). **Full-message inspection (general Apps v2 enhancement for oversized payloads):** because the inert 480×320 region cannot scroll and `AppConfirmationFrame`'s inline JSON summary truncates at 4,096 bytes (`confirmation.rs`), M1 adds a read-only paginated inspection request (`InspectAppConfirmationInput { interaction_id, offset, limit }`) backed by the exact kernel-held confirmed `input` bytes AND registers the static action label `"inspect_full_input": "Inspect full input"` under `app_view_confirmation.copy` in `docs/runtime-card-types.json` (regenerating `packages/kernel-client/src/runtime-card-types.ts` so clients consume `runtimeCardCopy.app_view_confirmation.inspect_full_input` directly with no hardcoded fallback). Tapping that registered action opens a scrollable modal reading 100% of `From`, `Reply-To`, `To`, `Cc`, `Bcc`, all attachment/inline part mappings (`disposition`, `contentId`, `sha256`), `textBody`, and `htmlBody` before Confirm. `standing: { class: "send_message", account: "accountId" }`. Backend verifies `messageDigest` (over the canonical RFC 8785 message object above) + `draftVersion` + `accountId`, and the kernel itself serializes the RFC 5322/MIME wire message and SMTP envelope strictly from the persisted `SendAuthorizationTicket` + chunk-staged verified attachment bytes in `tcp.submit_smtp` (section 4.4). Runs without a new card only under an active owner `GrantAppStanding(send_message, accountId)` or a live `/sudo` task (`APP-CONFIRM-01`). |
| `mail.move` | `write` | `{ messageIds, targetFolder }` | `{ moved, undoToken }` | Logged in Room transcript; Undo restores prior folder |
| `mail.flag` | `write` | `{ messageIds, seen?, flagged? }` | `{ updated, undoToken }` | Logged in Room transcript; Undo restores prior flags |
| `mail.label` | `write` | `{ messageIds, add?, remove? }` | `{ updated, undoToken }` | Gmail `X-GM-LABELS` or IMAP keywords; Undo reverses |
| `mail.archive` | `write` | `{ messageIds }` | `{ archived, undoToken }` | Moves to Archive folder; Undo restores prior folder |
| `mail.delete` | `write` | `{ messageIds }` | `{ deleted, undoToken }` | **Strictly recoverable:** moves to Trash only (no `permanent` parameter); Undo restores from Trash |
| `mail.delete_permanent` | `person_confirmed` | `{ accountId, messageIds, summaryDigest }` | `{ expungedCount }` | Separate gated action for permanent deletion / expunge (`confirmationView: "mail_delete_permanent_preview"`, no standing bypass). Prompts via `app_view_confirmation` by default; preserves Apps v2 §9 live `/sudo` owner consent (and full-input inspection via `InspectAppConfirmationInput` when the list is large). |
| `mail.unsubscribe` | `approval` | `{ messageId }` | `{ method, status }` | Uses RFC 8058 one-click POST or mailto unsubscribe. Prompts via `app_view_action` (`approvalReason`) by default; preserves Apps v2 §9 session approval and live `/sudo` owner consent. |

**Agent-driven account onboarding:**
When a person says "add my Gmail / iCloud / Fastmail / Outlook":
1. Agent invokes Mail setup discovery (`mail.setup_discover { email }`, `effect: "read"`) to determine provider, IMAP/SMTP settings, and auth method (`oauth2` vs `app_password`).
2. For `oauth2`: kernel starts the provider's kernel-owned OAuth PKCE flow in the kernel browser; login/2FA/consent renders via registered live browser cards (`popup_browser_region` / `owner_handoff_*`). Once consent completes, the kernel captures the authorization code locally, exchanges it directly, stores the refresh token in Vault, and raises an `app_binding_permission` card for the owner to authorize `GrantAppAccount` before initial sync starts.
3. For `app_password`: either (a) the agent navigates the provider's security settings in the kernel browser, raising live browser cards only for sign-in/2FA/CAPTCHA, and captures the generated password via `credential_secret_capture`, OR (b) asks the person via `vault_secret_request`. The owner approves `app_binding_permission` to execute `GrantAppAccount`, binding the Vault entry to `com.chariox.mail`. Secrets never enter model context.

## 6. UI Architecture (Desktop, Web & Phone)

- **Host:** One client-rendered App view hosted via `app-view-host` (PR #1907) inside the new Cloud shell (c#923 dock tile with unread badge + c#928 agents panel).
- **Visual language:** Reuses Chariox design tokens (`apps/web/src/styles/tokens/*`: `--page`, `--surface`, `--surface-raised`, `--text`, `--muted`, `--line`, `--space-*`, `--radius-*`, `--text-*`, `--actor-*`, `--color-*`) and follows `apps/web/src/design-system/*` geometry (`--control-height`, `--radius-md`, crisp hairline borders, monochrome foundation with semantic status hues). Light and dark skins both work at DPR 1 and DPR 2.
- **Responsive layout:**
  - **Desktop (`>= 1024px`):** 3-pane layout — Account & Folder rail | Message/Thread list | Reader / Composer pane (plus collapsible Triage / Agent activity drawer in M5).
  - **Medium (`768px–1023px`):** 2-pane layout (collapsible folder drawer + list + reader split or slide-over).
  - **Phone (`< 768px`, M4):** Single-pane navigation stack aligned with the `uimobile` phone plan — Drawer (accounts + folders) -> Thread list (with configurable swipe actions & pull-to-refresh & compose FAB) -> Thread reader -> Full-screen composer. Touch targets `>= 44px`.
- **HTML rendering safety:** Every HTML email renders inside `<iframe sandbox="" referrerpolicy="no-referrer" srcdoc="...">` with strict CSP (`default-src 'none'; style-src 'unsafe-inline'; img-src data: cid:; font-src data:`). External links open via `chariox.host.openLink` (`app_open_link`) with confirmation if deceptive. Remote images are stripped/blocked until the user clicks "Load once" or "Always allow for <sender>".
- **State preservation across App updates:** Composer registers `chariox.view.beforeUpdate` (Apps v2 §8) to flush unsaved draft changes to SQLite/web storage before reload.

## 7. Protocol Change Plan (AGENTS.md Protocol Change Rule)

- **M0 (this PR):** Docs only. Zero protocol changes.
- **M1:** Bump `LOCAL_DAEMON_PROTOCOL_VERSION` (+1) and rehash snapshots for:
  - `RequiredFeature::TcpTls` and `Capabilities.tcp` in `chariox-app-package`;
  - generalized account credential binding (`GrantAppAccount` carrying explicit `imap_endpoints` / `smtp_endpoints`, Vault `app_password` / `oauth2` kinds, and immutable `vault_binding_id`);
  - `InspectAppConfirmationInput` (paginated full-input inspection for `app_view_confirmation` cards exceeding 4,096 bytes), together with registering `copy.inspect_full_input = "Inspect full input"` on `app_view_confirmation` in `docs/runtime-card-types.json` and regenerating `packages/kernel-client/src/runtime-card-types.ts` (not edited in M0 so M0 remains strictly docs-only and passes `runtime-card-registry` projection sync);
  - built-in App metadata on `AppInstallationSummary` if needed.
- **M2:** Bump `LOCAL_DAEMON_PROTOCOL_VERSION` (+1) only if OAuth account-auth start/status requests add new `LocalDaemonRequest` variants.
- **M5:** Bump `LOCAL_DAEMON_PROTOCOL_VERSION` (+1) and rehash snapshots for `StandingClass::SendMessage` and optional `repo` on `GrantAppStandingRequest`.

## 8. Phases & Live Validation Matrix (`mail/*`)

Every code PR runs its phase's cells live on that exact PR head on a rented `boat.dev` machine (kernel built from PR head with `--source-commit` check + Cloud web app dev server + enrolled kernel). Until Miguel's final sitting, provider-independent cells run against a self-hosted Dovecot + Postfix + local autoconfig/SRV stack on the drill boat, and agent cells run with a scripted stand-in agent (`PASS (stand-in)`) exercising the exact `chariox.app_view_*` and `chariox.notification.*` paths.

| Cell | Phase | Pre-sitting live drill target | Sitting live drill target | Pass criteria |
|---|---|---|---|---|
| `mail/M0-DOC` | M0 | Docs review clean + source-ref & card-registry verification | Miguel reviews M0 in sitting | `docs/MAIL.md`, `docs/MAIL_PARITY.md`, `docs/MAIL_SITTING.md` review-clean; `chariox/live-drill` recorded |
| `mail/M1-ADD-APPPW` | M1 | Self-hosted IMAP/SMTP + Vault app-password + `app_binding_permission` (`PASS (stand-in)` local; iCloud/Fastmail `BLOCKED (sitting)`) | iCloud / Fastmail end-to-end with real agent + 2FA card + owner binding approval | Account added with no manual server typing; owner approves binding; secret only in Vault |
| `mail/M1-AUTOCONFIG` | M1 | 5 providers covering bundled ISPDB (Gmail, Fastmail, GMX), HTTPS autoconfig (local), DNS SRV (local) | Same | All 5 resolve IMAP+SMTP host/port/TLS with zero manual typing |
| `mail/M1-SYNC-PUSH` | M1 | Self-hosted Dovecot + Postfix | Real provider + self-hosted | New mail appears <= 10 s via IDLE; read/star flags sync both ways; restart resumes incrementally (`UIDVALIDITY`/`MODSEQ`); sparse-UID reconnect case (UIDs strictly above mailbox message count) where a second IMAP client deletes/expunges one message during disconnect verifies ONLY the expunged message is removed from local cache & FTS5 while live messages survive |
| `mail/M1-SEND` | M1 | Self-hosted Dovecot + Postfix | Real provider | Compose with attachment (including an attachment > 1 MiB FD3 frame limit, e.g. 1.5 MiB, streamed via `tcp.stage_attachment_*`) -> send -> appears intact in server Sent; covers `mail.draft -> mail.send` round trip with an attachment, inline `cid:` part, and explicit non-default `hideUserAgent`/`hideTimezone` flags saved, restarted, global defaults changed, reopened, and sent — verifying identical RFC 8785 `messageDigest` across `mail.draft`, `mail.send`, and `SendAuthorizationTicket` AND verifying the emitted `User-Agent`/`Date` headers; reply sets `In-Reply-To`/`References` and threads cleanly; `mail.send` confirmation rejects modified draft (`DRAFT_MODIFIED`), exercises an oversized preview (> 8 KiB body, > 20 recipients incl. Bcc, `Reply-To`, inline `cid:` part, both `textBody` and `htmlBody`) inspected via `runtimeCardCopy.app_view_confirmation.inspect_full_input` + `InspectAppConfirmationInput` before Confirm, verifies kernel MIME serialization & pinning (altered `Reply-To`, inline `contentId` mapping, recipient, body, or staged attachment bytes -> `DISPATCH_SNAPSHOT_MISMATCH`), and verifies submitting a ticket over an SMTP stream authenticated for a different account is refused (`STREAM_ACCOUNT_MISMATCH`) with zero SMTP commands |
| `mail/M1-EVENT-AGENT` | M1 | Self-hosted + scripted stand-in agent (`PASS (stand-in)`) | Real Codex (`ma.gutierrez`) agent | Incoming mail emits `mail.received`, wakes subscribed agent, agent labels + drafts reply, both visible in Room transcript with Undo. Includes dual-folder collision check: two folders with identical `UIDVALIDITY` and `UID` emit two distinct `occurrence_id`s and both wakes open their exact respective messages via `mail.read { occurrenceId }` (and locator `messageId`). |
| `mail/M1-OFFLINE` | M1 | Self-hosted (network paused/dropped) | Same | Compose offline -> persisted in Outbox -> survives kernel restart -> auto-sends on reconnect with zero loss. Covers: (1) pre-checkpoint drop, worker teardown before DATA completes, Phase 1 60 s timeout, or kernel crash in `InFlightPreTerminator` (including a plain-text body containing a standalone `.` line, verifying RFC 5321 dot-stuffing prevents early DATA termination) settles to `Approved` and finishes cleanly on reconnect without duplicate or re-prompt; (2) worker-only disconnect **at the pause-after-fsync point (`PreHandoff`)** settles cleanly to `Approved` (zero terminator transmitted), AND worker-only restart after `HandedOff` both WITH a delayed `250 OK` reply arriving after the first `tcp.ticket_status` lookup (kernel supervisor settles `Accepted`, worker reconciles `sending -> sent` with zero duplicate) AND WITHOUT a reply / post-checkpoint kernel crash (settles `Uncertain`, suppresses silent auto-retry, surfaces explicit owner resolution in UI); (3) **live-worker broker timeout (`DEADLINE_EXCEEDED` at 30 s) without restarting the worker** when SMTP sends `250 OK` at ~35 s -> live worker reconciles via `ticket.settled`/`tcp.ticket_status` to `sent` with zero duplicate, **plus sustained socket backpressure in `Writing` without revocation or worker teardown** (both `bytes_handed_off == 0` -> settles `Approved` and `bytes_handed_off > 0` -> settles `Uncertain` within the 30 s handoff deadline, closing the stream and releasing `StreamLease`, PLUS an allowed final write straddling the 30 s deadline that completes `bytes_handed_off == record_len` -> commits `HandedOff` and settles `Accepted` on `250 OK`); (4) worker crash with a persisted `sending` outbox row reconciles via `tcp.ticket_status` for kernel `Approved` (resumes retry) and kernel `Accepted` (marks `sent` with zero duplicate); (5) concurrent submission of the same `ticketId` on two SMTP streams (`TICKET_IN_FLIGHT`), concurrent submission of two distinct approved tickets on the SAME SMTP stream (`STREAM_BUSY`), AND a competing `tcp.read` issued while SMTP is about to send its final `250 OK` reply (`tcp.read` refused with `STREAM_BUSY`, send settles cleanly to `Accepted`); (6) final `4xx` rejection after `DATA` rolls back to `Approved` (retryable) while final `5xx` commits `RejectedTerminal` (non-retryable); (7) **revocation/rebinding serialized across every handoff boundary:** while offline, while an idle SMTP connection is already authenticated, during `InFlightPreTerminator` (fenced -> `Revoked`), pausing immediately after `fsync(InFlightTerminatorCommitted)` in `PreHandoff` (zero terminator reaches SMTP, settles `Revoked`), **under socket backpressure in `Writing` with `bytes_handed_off == 0`** (cancels write, closes socket, zero terminator transmitted, settles `Revoked` / `outcome: "authorization_revoked"`; partial `bytes_handed_off > 0` cancels remaining writes and settles `Uncertain`), and after `HandedOff` (preserving `Accepted`/`Uncertain` truth, AND a revocation followed by a final `4xx` arriving before the 30 s broker deadline returning `outcome: "authorization_revoked"` so the live outbox marks `authorization_revoked` directly rather than re-queuing). |
| `mail/M1-SECRETS` | M1 | Self-hosted + full kernel home grep + dual-port TLS probe | Real provider + OAuth | Recursive grep of kernel home (excluding encrypted `vault.db`), logs, SQLite, transcripts, and agent context finds zero plaintext passwords/tokens. Also runs two TLS services on the same host on different ports (one bound IMAP/SMTP port, one unbound TLS port on the same host) and verifies `tcp.write_secret` refuses the unbound port (`ENDPOINT_NOT_BOUND`) without retrieving or transmitting any Vault secret. |
| `mail/M2-MS-OAUTH` | M2 | `BLOCKED (sitting)` (mock OAuth token-refresh test passes on boat) | Outlook.com + M365 tenant | Agent-driven OAuth (`http://localhost` loopback PKCE) with consent card + owner binding approval; IMAP/SMTP XOAUTH2 works; refresh token renews access token cleanly |
| `mail/M2-YAHOO-OAUTH` | M2 | `BLOCKED (sitting)` | Yahoo + AOL | Kernel-owned redirect contract verified during registration; IMAP/SMTP XOAUTH2 works (or explicitly marked `BLOCKED` -> app password if portal rejects kernel-local redirects) |
| `mail/M2-GMAIL-OAUTH` | M2 | `BLOCKED (sitting)` | `arroba.fortytwo@gmail.com` via unverified Chariox Google app | Loopback PKCE + warning screen accepted on card + owner binding approval; IMAP/SMTP XOAUTH2 + `X-GM-*` labels work |
| `mail/M2-GMAIL-APPPW` | M2 | `BLOCKED (sitting)` | `arroba.fortytwo@gmail.com` | Agent-created app password with 2FA card + owner binding approval; password only in Vault |
| `mail/M2-BLOCKED` | M2 | Simulated M365 IMAP-blocked response on boat + `BLOCKED (sitting)` for live M365 tenant | Real M365 tenant with IMAP disabled | Clear in-app guidance panel (and registered `Question` card during agent setup); zero raw IMAP/OAuth error text; zero unregistered card types |
| `mail/M3-PARITY` | M3 | Self-hosted + Playwright visual audit | Same | Every M3 row in `MAIL_PARITY.md` verified on web, Light & Dark, DPR 1 & 2 with screenshots |
| `mail/M3-SEARCH` | M3 | Self-hosted (multi-account) | Same + real accounts | Local FTS5 + IMAP server-side search across multiple accounts with structured filters |
| `mail/M3-REMOTE-IMG` | M3 | Self-hosted + local tracking-pixel HTTP trap | Same | Zero requests hit pixel server by default; "Always allow for sender" loads images for that sender only and persists |
| `mail/M4-PHONE` | M4 | Self-hosted + mobile viewport (`390x844`, `uimobile` plan) | Same + real device/mobile check | Phone flows, swipe actions, notification actions, offline compose/sync verified with screenshots |
| `mail/M5-RULES` | M5 | Self-hosted + scripted stand-in agent (`PASS (stand-in)`) | Real Codex agent | Standing rule ("file receipts" / "draft replies to X") fires on new mail and survives kernel restart |
| `mail/M5-SEND-PERM` | M5 | Self-hosted + scripted stand-in agent (`PASS (stand-in)`) | Real Codex agent | Without permission: `mail.send` blocked on `app_view_confirmation` card (full envelope incl. Bcc + both body variants inspectable via `InspectAppConfirmationInput`); with owner `GrantAppStanding(send_message, account)`: sends autonomously and logs audit trail; under live `/sudo` task: preserves `APP-CONFIRM-01` owner consent without extra card; revoking/expiring standing grant or rebinding account (both while offline AND on an already-authenticated live SMTP connection) fences the stream and blocks dispatch (`authorization_revoked`) |

## 9. Decisions Taken for Miguel

Per `MAIL_PLAN.md` §7 and §8, implementation does not stop for open product decisions. The recommended options below are adopted and recorded here for Miguel to confirm or reverse in the final sitting:

1. **Proton Mail -> Out of v1 scope.**
   - *Rationale:* Proton Mail requires Proton Mail Bridge running locally on the host with its own login/keychain lifecycle; it cannot work on phones or managed kernels without sidecar Bridge management. Users who already run Bridge locally can still add it as a generic IMAP/SMTP account if local loopback is explicitly permitted, but Chariox does not bundle or market Proton Bridge in v1.
   - *Reversibility:* Adding a Bridge preset later requires only an autoconfig profile + explicit localhost allowance.
2. **OpenPGP -> Deferred to post-v1 (after M5).**
   - *Rationale:* Thunderbird for Android delegates OpenPGP to an external Android app (OpenKeychain) over Android IPC, which does not exist on web/desktop/kernel. Building key management, WKD/Autocrypt, and MIME PGP verification cleanly inside Vault + Mail App is a standalone milestone and should not delay core mail + OAuth + phone + agent parity.
   - *Reversibility:* MIME pipeline and message headers preserve `multipart/encrypted` / `multipart/signed` parts cleanly so OpenPGP can plug in later without schema migration.
3. **Fastmail OAuth -> Deferred to post-v1 (app password in M1).**
   - *Rationale:* Fastmail requires partner registration for third-party OAuth client IDs (`TbOAuthConfigurationFactory.kt` uses Mozilla's partner client ID), whereas Fastmail app passwords already support scoped IMAP+SMTP immediately with zero registration blocker.
   - *Reversibility:* Fastmail OAuth + JMAP can be added cleanly once Chariox registers as a Fastmail partner.
4. **Local database in Node worker -> Node 24 built-in `node:sqlite` (`DatabaseSync`).**
   - *Rationale:* Runs natively inside the PR #1906 contained Node.js 24 LTS worker with zero native C++ addon builds, full FTS5 support, and identical behavior on Linux and macOS.
5. **Secret handling for IMAP/SMTP -> Kernel-side `tcp.write_secret` injection.**
   - *Rationale:* Stronger than handing plaintext passwords or tokens into the Node worker: neither app passwords nor OAuth refresh/access tokens ever enter the worker's JS heap, SQLite, or logs, making `mail/M1-SECRETS` structurally enforced by the kernel boundary.
6. **Pre-sitting drill mail server -> Dovecot + Postfix + local DNS/autoconfig on each boat.dev drill sandbox.**
   - *Rationale:* Exercises real IMAP4rev1 IDLE, CONDSTORE, QRESYNC, `SPECIAL-USE`, MIME attachments, SMTP submission with STARTTLS/TLS, and RFC 6186 SRV + HTTP autoconfig without depending on external providers or Miguel's sitting.
