// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import {
  attachToSessionRequest, cancelActivePromptRequest, createSessionRequest, destroyAgentRequest, endSessionRequest, getSessionStateRequest,
  listProjectsRequest, listSessionsRequest, respondToInteractionRequest, runCommandRequest, searchWorkspaceDirectoriesRequest, spawnAgentRequest,
  submitPromptRequest,
} from "./ipc-requests.js"

type Flag = { name: string; value?: string; required?: true; repeat?: true }
type CommandSpec = { name: string; flags: readonly Flag[]; args?: readonly string[]; summary: string; brief?: string; note?: string }

const SOCKET: Flag = { name: "--socket", value: "PATH" }
const HOLDER: Flag = { name: "--holder-pid", value: "PID" }
const KERNEL: Flag = { name: "--kernel", value: "NAME" }
const TIMEOUT: Flag = { name: "--timeout", value: "SECONDS" }
const OVERWRITE: Flag = { name: "--overwrite" }
const SESSION: Flag = { name: "--session", value: "SESSION_ID" }
const DIRECTORY: Flag = { name: "--directory", value: "PATH" }
const TERMINAL: Flag = { name: "--terminal", value: "TERMINAL_ID" }
const HOST_AGENT: Flag = { name: "--host-agent", value: "AGENT_ID" }

export const COMMANDS: readonly CommandSpec[] = [
  { name: "privileged run", brief: "Run one command with sudo using a Vault entry", flags: [{ name: "--entry", value: "NAME", required: true }, { name: "--machine", value: "ID" }, TIMEOUT, SOCKET], summary: "run argv after -- as root on this kernel's machine, with the machine-bound Vault entry named by --entry. The kernel supplies the password on stdin and masks it in JSON stdout/stderr; --timeout is 1-240 seconds (default 120). The ordinary agent sandbox stays in force" },
  { name: "agent settings", flags: [KERNEL, SESSION, SOCKET], args: ["AGENT"], summary: "read an agent's current settings and pending profile", brief: "Read an agent's settings" },
  {
    name: "agent settings set",
    flags: [KERNEL, SESSION, SOCKET, { name: "--command-id", value: "ID" }, { name: "--provider", value: "PROVIDER" }, { name: "--account-profile", value: "PROFILE" }, { name: "--model", value: "MODEL" }, { name: "--effort", value: "EFFORT" }, { name: "--clear-effort" }, { name: "--instructions", value: "TEXT" }, { name: "--clear-instructions" }, { name: "--reason", value: "TEXT" }, { name: "--at-turn-end" }],
    args: ["AGENT"],
    summary: "change a running or idle agent's model, effort, provider or account profile, or its lasting instructions (their own command: --instructions TEXT or --clear-instructions); pass --reason to record why and --at-turn-end to wait for the current turn to finish",
    brief: "Change a running agent's model, effort or account profile",
    note: "Instructions apply from the agent's next message and stay after a restart, a compaction and a change of provider; 8192 bytes at most. The other settings apply now, at_step_boundary (mid-turn on the same provider family), or at_turn_end (with --at-turn-end or across provider families). Switching model or account re-reads the conversation with a cold prompt cache at full cost; prefer --at-turn-end when a running turn can finish first. Owner and granted external agents can change any agent in the owner's Rooms; inside a Room an agent changes itself, agents below it, or a same-owner peer within its own authority (for an agent above you, ask that agent, an agent above it or the owner).",
  },
  { name: "agent delete", brief: "Delete an agent and its sub-agents", flags: [KERNEL, SESSION, { name: "--finished" }, { name: "--dry-run" }, SOCKET], args: ["AGENT"], summary: "delete an agent of the owner's Room, as the owner's own Delete does: the agent and every agent below it, running or not. Prints the list of what goes (running ones marked) and the result; --finished deletes only finished agents under an atomic cross-Room fence and keeps active descendants and their ancestors with reasons; --dry-run previews without deleting" },
  { name: "agent deadline", brief: "Change or clear an agent deadline", flags: [KERNEL, SESSION, SOCKET], args: ["AGENT", "DURATION|none"], summary: "extend, shorten or clear an agent deadline; duration starts now (90s, 30m, 2h, 1d)" },
  { name: "agent parent", brief: "Move an agent under another parent", flags: [KERNEL, SESSION, SOCKET], args: ["AGENT", "PARENT|none"], summary: "move an agent of the owner's Room, with its sub-agents, history and context, under another agent of the Room, as the owner's own move in the agent tree; `none` makes it a Room agent. The agent keeps its id and moves from the old parent's tree to the new parent's; the owner's agents still control each other as peers, so this changes the tree, not who may steer it. A cycle and an agent of another Room are refused" },
  { name: "agent resume", brief: "Resume an agent paused by a usage limit or waiting blocked", flags: [KERNEL, SESSION, SOCKET], args: ["AGENT"], summary: "go on with an agent paused by a usage limit or waiting blocked (its row says which, and what it waits for); `agent resume cancel AGENT` instead leaves it paused or cancels its wait" },
  { name: "goal", brief: "Inspect or control a durable /goal", flags: [KERNEL, SESSION, { name: "--objective", value: "TEXT" }, SOCKET], args: ["[ACTION]", "[AGENT]", "[VALUE...]"], summary: "inspect or control a durable /goal without typing raw ids: `goal status [AGENT]`, `goal resume [AGENT]`, `goal edit [AGENT] <OBJECTIVE>` (or `--objective TEXT`), `goal cancel [AGENT]`, `goal pause [AGENT]`, `goal interval [AGENT] <1-60>`" },
  {
    name: "agent message",
    brief: "Message one agent, a list, descendants, or a Room",
    flags: [KERNEL, SESSION, { name: "--to", value: "AGENT,...", repeat: true }, { name: "--descendants", value: "AGENT" }, { name: "--all-room" }, SOCKET],
    args: ["[AGENT]", "[MESSAGE]"],
    summary: "deliver one message to a single AGENT, a comma-separated/repeated --to list, all --descendants of an agent, or --all-room agents in --session ROOM; returns one JSON report with each recipient's delivery state",
  },
  {
    name: "agent steer",
    brief: "Urgently steer one agent, a list, descendants, or a Room",
    flags: [KERNEL, SESSION, { name: "--to", value: "AGENT,...", repeat: true }, { name: "--descendants", value: "AGENT" }, { name: "--all-room" }, SOCKET],
    args: ["[AGENT]", "[MESSAGE]"],
    summary: "urgently steer each running turn (or start one if idle) for a single AGENT, a --to list, all --descendants of an agent, or --all-room agents in --session ROOM; returns one JSON report with each recipient's delivery state",
  },
  { name: "agent wait list", brief: "List active waits of an agent", flags: [KERNEL, SESSION, SOCKET], args: ["AGENT"], summary: "list the active wait events of AGENT, including each independent wake id that can be stopped alone" },
  { name: "agent wait cancel-all", brief: "Stop all active waits of an agent", flags: [KERNEL, SESSION, SOCKET], args: ["AGENT"], summary: "stop every active wait of AGENT without waking it" },
  { name: "agent wait cancel", brief: "Stop one independent wait of an agent", flags: [KERNEL, SESSION, SOCKET], args: ["AGENT", "WAKE_ID"], summary: "stop one independent wait (timer, watched process, peer follow) by its cancel_wake_id without cancelling other waits" },
  { name: "agent sub-agents hide", brief: "Hide all sub-agents of an agent", flags: [KERNEL, SESSION, SOCKET], args: ["AGENT"], summary: "hide every sub-agent below AGENT in kernel state without stopping or deleting them; they stay openable from the side panel" },
  { name: "agent sub-agents show", brief: "Show hidden sub-agents of an agent", flags: [KERNEL, SESSION, SOCKET], args: ["AGENT"], summary: "bring back hidden sub-agents below AGENT in the parent pane's sub-agents stripe" },
  { name: "exec", brief: "Run a command on this kernel, another kernel, or in a Room", flags: [KERNEL, SESSION, { name: "--workspace", value: "PATH" }, DIRECTORY, HOST_AGENT, TIMEOUT, { name: "--stdin-file", value: "KERNEL_PATH" }, { name: "--stdin" }, { name: "--detach" }, SOCKET],
    summary: "run argv after -- without a PTY, streaming binary stdin, stdout and stderr separately. With no --session or --workspace it runs directly on the kernel in no Room (--directory PATH, default the kernel user's home). --workspace PATH also runs directly on that kernel in PATH without creating a Room; --session ROOM uses its Room workspace. --timeout SECONDS is the command deadline. For a kernel command, stdin is yours up to 64 KiB when it is a regular file or a pipe with data at once; idle stdin is ignored, and --stdin streams stdin live to the command until EOF without the 64 KiB limit. --stdin-file KERNEL_PATH streams a regular file already on that kernel, without the inline limit. An argument is at most 4096 bytes. An admitted command resumes cursor reads after a brief connection loss within the remaining deadline and reader lease; an uncertain open is never repeated. Everything the command starts ends when the command exits, a `&` server or `nohup` worker included; stderr then says how many processes it ended. Returns the command exit code. --detach instead starts it on the kernel as your job (as jobs run, with --directory and --timeout): prints the job at once, the command runs on after the call, and jobs show JOB_ID reads its state, exit and output" },
  {
    name: "jobs run", brief: "Start a job that runs on after the call returns", flags: [KERNEL, DIRECTORY, TIMEOUT, SOCKET],
    summary: "start argv after -- as your job on the kernel (no Room) in --directory PATH (default the kernel user's home); prints the job at once. Unlike exec it runs on after the call returns or you disconnect, until its command exits or --timeout SECONDS (default 3600, at most 86400); what it started ends with it. The kernel keeps its record and output",
  },
  { name: "jobs list", brief: "List your jobs on a kernel", flags: [KERNEL, SOCKET], summary: "your jobs on the kernel, oldest first, each with its state and, once it ended, its exit code" },
  { name: "jobs show", brief: "Read a job's state and output", flags: [KERNEL, SOCKET], args: ["JOB_ID"], summary: "the job, the end of its output while it runs (live_output), and once it ended job_result: exit_code, outcome, output_tail and log, the kernel path of its full output" },
  {
    name: "exec place", brief: "Move a queued command to another kernel",
    flags: [SESSION, { name: "--kernel", value: "NAME", required: true }, { name: "--directory", value: "PATH" }, SOCKET],
    args: ["EXEC_ID"],
    summary: "run a command exec still holds (queued) on another of your kernels; a started command cannot move",
  },
  { name: "assistant list", brief: "List the assistants on a machine", flags: [KERNEL, SOCKET], summary: "list the machine's assistants; is_default marks its default, thread is the Room and agent of each one's conversation" },
  {
    name: "assistant new", brief: "Create an assistant",
    flags: [KERNEL, { name: "--provider", value: "PROVIDER", required: true }, { name: "--model", value: "MODEL" }, { name: "--account", value: "PROFILE" }, { name: "--effort", value: "EFFORT" }, { name: "--name", value: "NAME" }, { name: "--default" }, SOCKET],
    summary: "create an assistant with these choices (the rest are the machine's defaults); --default makes it the machine's default; prints the assistant",
  },
  { name: "assistant default", brief: "Set or clear the default assistant", flags: [KERNEL, { name: "--clear" }, SOCKET], args: ["[ASSISTANT_ID]"], summary: "make ASSISTANT_ID the machine's default assistant, or pass --clear [ASSISTANT_ID] to clear the default mark without giving it to another assistant" },
  { name: "assistant rename", brief: "Rename an assistant", flags: [KERNEL, SOCKET], args: ["ASSISTANT_ID", "NAME"], summary: "give the assistant a new name" },
  { name: "assistant delete", brief: "Delete an assistant", flags: [KERNEL, SOCKET], args: ["ASSISTANT_ID"], summary: "end the assistant's conversation and remove its folder" },
  { name: "assistant prompt", brief: "Send a prompt to an assistant", flags: [KERNEL, SOCKET], args: ["[ASSISTANT_ID]"], summary: "send the text after -- to the assistant, or to the machine's default without ASSISTANT_ID (with no default, make one with chariox assistant new --default); prints submitted once it is queued" },
  { name: "whats-new", flags: [KERNEL, SOCKET], summary: "Read this kernel’s agent release note" },
  { name: "guide", brief: "Read the full agent command guide", flags: [], summary: "print this guide" },
  {
    name: "access request", brief: "Request permission to use the kernel",
    flags: [{ name: "--reason", value: "TEXT" }, { name: "--until-exit" }, { name: "--durable" }, { name: "--minutes", value: "N" }, { name: "--no-wait" }, HOLDER, SOCKET],
    summary: "ask the owner to approve access and show --reason on the approval card; prints the grant. Pass --durable to let this agent identity re-attach after restarts and reboots until revoked. In a shell with a command timeout use --no-wait, then poll access status until granted. The kernel picks your harness as holder (--holder-pid takes a host pid); in a sandbox, make the kernel socket's directory writable",
  },
  {
    name: "access reattach", brief: "Re-attach an approved durable agent identity",
    flags: [HOLDER, SOCKET],
    summary: "re-attach to the local kernel without owner approval if this agent identity was durably approved (or print the live grant if already covered); fails fast with kernel_access_not_covered without raising a popup if not approved",
  },
  { name: "access status", brief: "Check whether your kernel access is active", flags: [HOLDER, SOCKET], summary: "granted, pending, ended (with the reason) or not_requested" },
  {
    name: "access cover", brief: "Extend your grant to a background process or scheduled job",
    flags: [{ name: "--pid", value: "PID" }, { name: "--job", value: "NAME" }, SOCKET],
    summary: "with --pid PID, keeps access for a background process you started (nohup tool &) after its parent exits (run with $! right after starting it, not for double-forked daemons). With --job NAME, covers a scheduled job you set up (launchd, cron, systemd timer) under your grant or agent run and prints a mode-0600 file path to set in CHARIOX_ACCESS_JOB_FILE; access ends automatically when the grant or run ends",
  },
  {
    name: "secret request", brief: "Ask the owner to save a secret in the Vault",
    flags: [{ name: "--label", value: "TEXT", required: true }, { name: "--host", value: "HOST", required: true, repeat: true }, OVERWRITE, { name: "--no-wait" }, TIMEOUT, SOCKET],
    args: ["CREDENTIAL_ID"],
    summary: "ask the user for a value that goes straight into their Vault under CREDENTIAL_ID; prints the link as its first line, then waits for stored, cancelled or timed_out (--no-wait: exit 6)",
    note: "Name the host(s) that will receive the key with --host (repeat it, for example api.example.com or localhost:8080); the owner sees them before typing, and the handle works for no other host. Show the link to the user verbatim and do not open it. Never ask for the value in chat and never type it yourself: you do not receive it. Use the stored value only through its credential handle.",
  },
  { name: "interaction list", brief: "List the owner’s open cards", flags: [KERNEL, SOCKET], summary: "the open cards of the person you work for, in all their Rooms; person_only says why only the person answers a card" },
  {
    name: "interaction answer", brief: "Answer a card for the owner",
    flags: [{ name: "--reply", value: "TEXT" }, KERNEL, SOCKET],
    args: ["INTERACTION_ID", "CHOICE_ID"],
    summary: "answer one of those cards for the person; --reply TEXT with the card's reply_choice_id. Secret entry, Vault unlock, passkeys, payments and App confirmations stay the person's own"
  },
  { name: "inbox list", brief: "List the person's Notification Center", flags: [KERNEL, SOCKET, { name: "--origin", value: "room_agent|assistant|app|chariox" }, { name: "--app", value: "APP_ID" }, { name: "--section", value: "needs_you|apps|information" }, { name: "--unread" }, { name: "--snoozed" }], summary: "the cards of the person's Notification Center on every machine they own (one with --kernel), as the center lists them: what needs them first, newest first; each card with its machine, group and actions, and the agents whose notices are muted. --unread keeps what waits for them; --snoozed lists only the cards snoozed now" },
  { name: "inbox show", brief: "Read one Notification Center card", flags: [KERNEL, SOCKET], args: ["CARD_ID"], summary: "one card in full, with the actions it takes" },
  { name: "inbox read", brief: "Mark a notice read", flags: [KERNEL, SOCKET], args: ["CARD_ID"], summary: "mark a notice read for every client" },
  { name: "inbox unread", brief: "Mark a notice unread", flags: [KERNEL, SOCKET], args: ["CARD_ID"], summary: "mark a notice unread for every client" },
  { name: "inbox dismiss", brief: "Dismiss a card", flags: [KERNEL, SOCKET], args: ["CARD_ID"], summary: "dismiss a card for every client" },
  { name: "inbox act", brief: "Run one of a card's actions", flags: [KERNEL, SOCKET, { name: "--reply", value: "TEXT" }], args: ["CARD_ID", "ACTION"], summary: "run one of the card's actions as listed (an answer such as Approve, or read, unread, dismiss) on the machine that holds it; --reply for a typed answer" },
  { name: "inbox clear", brief: "Clear one group of the Notification Center", flags: [KERNEL, SOCKET], args: ["GROUP"], summary: "dismiss every notice of one group, named as inbox list shows it; what needs the person is never cleared" },
  { name: "notifications list", brief: "List notification subscriptions", flags: [KERNEL, SOCKET, { name: "--kernel-url", value: "URL" }], summary: "list notifications subscribed to on this kernel, with subscription IDs and pause state" },
  { name: "notifications pause", brief: "Pause a notification subscription", flags: [KERNEL, SOCKET, { name: "--kernel-url", value: "URL" }, { name: "--command-id", value: "ID" }], args: ["SUBSCRIPTION_ID"], summary: "pause delivery for a notification subscription" },
  { name: "notifications resume", brief: "Resume a notification subscription", flags: [KERNEL, SOCKET, { name: "--kernel-url", value: "URL" }, { name: "--command-id", value: "ID" }], args: ["SUBSCRIPTION_ID"], summary: "resume delivery for a paused notification subscription" },
  { name: "machine options", brief: "List the machines you can acquire", flags: [{ name: "--query", value: "WORDS" }, { name: "--region", value: "REGION" }, { name: "--arch", value: "ARCH" }, { name: "--min-vcpu", value: "N" }, { name: "--min-ram-gb", value: "N" }, { name: "--max-rate", value: "AMOUNT" }, KERNEL, TIMEOUT, SOCKET], summary: "the machines you can acquire now: class, region, size, rate per minute, architecture and whether each is in stock; one row per class and region. To search a long list, each filter narrows it: --query (words in the class, region, architecture or note), --region, --arch (e.g. x86_64 or arm64), --min-vcpu, --min-ram-gb, --max-rate (per minute, in the account's currency)" },
  {
    name: "machine acquire", brief: "Acquire a machine",
    flags: [{ name: "--region", value: "auto|REGION" }, { name: "--request-id", value: "ID" }, { name: "--logins", value: "PROVIDER/ACCOUNT,..." }, KERNEL, TIMEOUT, SOCKET],
    args: ["CLASS"],
    summary: "acquire a machine of CLASS (and REGION when the class is offered in several); prints the allocation with its state. Reuse --request-id to retry after a lost answer or a refusal: it returns the machine the first try got and never acquires twice; use a new one only when the answer says the old one was closed. When the person asked to approve agent acquisitions, their card is raised and this waits for the answer. No login is copied to the machine unless --logins names it; the card and the answer say which",
    note: "Charges continue until the machine is deleted: run machine release when finished.",
  },
  {
    name: "machine limits", brief: "Read or change the machine limits",
    flags: [{ name: "--scope", value: "account|no-ask" }, { name: "--machines", value: "N" }, { name: "--spend", value: "AMOUNT" }, KERNEL, TIMEOUT, SOCKET],
    summary: "read the account's limits (machines at once, spend per day) and the person's daily budget for acquiring without asking, with what applies after the account's bound it. --machines and/or --spend (AMOUNT in the account's currency) change the account's; with --scope no-ask, --spend changes the person's daily budget, its one limit (any machine size and any number fit while the day's cost stays within it): a lower applies at once; a raise needs the person, by their /sudo naming it",
  },
  { name: "machine status", brief: "Read an acquired machine or local acquire request", flags: [{ name: "--request-id", value: "ID" }, KERNEL, TIMEOUT, SOCKET], args: ["[ALLOCATION_REF]"], summary: "read an allocation's state and verified kernel target by ALLOCATION_REF, check a local acquire request by --request-id without contacting the service, or pass neither to list every live allocation of the owner; release what is no longer needed to stop charges" },
  { name: "machine release", brief: "Release an acquired machine", flags: [KERNEL, TIMEOUT, SOCKET], args: ["ALLOCATION_REF"], summary: "delete an acquired machine; read machine status until its state is deleted" },
  { name: "secret list", brief: "List Vault entry metadata without secret values", flags: [KERNEL, SOCKET], summary: "list the owner's Vault entries (id, description, kind, sites and allowed uses) on this kernel or --kernel NAME; secret values and internal vault keys are never returned" },
  { name: "secret status", brief: "Check a pending secret request", flags: [SOCKET], args: ["INTERACTION_ID"], summary: "pending, stored, cancelled or timed_out for a secret request you made" },
  { name: "kernels", brief: "List reachable kernels (or all account kernels with --all)", flags: [{ name: "--all" }, TIMEOUT, SOCKET], summary: "list the kernels this kernel can reach, with protocol and update (against this gateway's minimum, not the web's). Pass --all to list every kernel linked to the account (online, offline, stale, and pending_removal with last_seen_at, removed_at, undo_until, and exact target_id)" },
  { name: "kernels list", brief: "List reachable or all account kernels", flags: [{ name: "--all" }, TIMEOUT, SOCKET], summary: "without --all, lists the kernels this kernel can reach; with --all, lists every kernel linked to the account including offline, stale, and pending_removal kernels with their exact target_id and timestamps" },
  { name: "kernels unlink", brief: "Unlink a stale or offline sibling kernel by exact target ID", flags: [TIMEOUT, SOCKET], args: ["TARGET_ID"], summary: "unlink another kernel from the account using its exact TARGET_ID from `chariox kernels list --all`. Starts the same 24-hour Undo window shown in Settings and CLI; prints target_id, removed_at, and undo_until" },
  { name: "kernels undo-unlink", brief: "Undo a pending kernel unlink within the 24-hour window", flags: [TIMEOUT, SOCKET], args: ["TARGET_ID"], summary: "restore a kernel listed as pending_removal in `chariox kernels list --all` using its exact TARGET_ID before its 24-hour undo_until deadline expires" },
  { name: "kernels restart", brief: "Restart a kernel, or only its browser", flags: [{ name: "--browser" }, KERNEL, TIMEOUT, SOCKET], summary: "restart this kernel, or --kernel NAME, as a hot reload: its terminals and running agents carry on, its Vault keeps its unlock and its deadline, clients reconnect. Answers KernelRestarting once the reload is prepared, or refuses with why and the kernel keeps running. A process needs its kernel access grant or a /sudo window for this, as for any kernel request; an agent without either restarts its own kernel with the chariox.kernels.restart tool (pass kernel for another one). With --browser it restarts only the browser: Chrome and its display start again and every Tab comes back at its URL with its opener, and it answers with the browser state once it is up" },
  {
    name: "request", brief: "Send a JSON request to a kernel, several kernels or all of them",
    flags: [{ name: "--kernel", value: "NAME|all", repeat: true }, { name: "--command-id", value: "ID" }, { name: "--no-subscribe" }, TIMEOUT, SOCKET],
    summary: "send the one JSON request on stdin; prints the JSON response. --timeout SECONDS (default 30) is how long to wait: an exec_read with wait_ms needs wait_ms/1000 + 30",
    note: "Repeat --kernel to send the request to several other kernels, or pass --kernel all for every other kernel of the owner (a kernel really named all is addressed by its kernel id); the answer is {\"GatewayFanOut\":{\"results\":[...]}}, one entry per kernel: outcome answered (with its response), not_applicable (that kernel has no such request or setting; skipped, not an error) or failed (its own error code). This kernel answers the request without --kernel.",
  },
  {
    name: "watch",
    brief: "Follow a Room’s events on another kernel",
    // watch follows another kernel's events; a local session is read with `request`.
    flags: [{ ...KERNEL, required: true }, { name: "--session", value: "SESSION_ID", required: true }, { name: "--attachment", value: "ATTACHMENT_ID", required: true }, { name: "--from", value: "EVENT_ID" }, SOCKET],
    summary: "print one JSON line per event of that machine's session until the connection is lost",
  },
  {
    name: "terminal open", brief: "Open a persistent terminal or run a command in one",
    flags: [KERNEL, SESSION, HOST_AGENT, DIRECTORY, { name: "--cols", value: "N" }, { name: "--rows", value: "N" }, { name: "--title", value: "TITLE" }, TIMEOUT, SOCKET],
    summary: "open a terminal in that Room (a login shell, or the argv after --); prints terminal.terminal_id; it keeps running when you disconnect. Without --session the terminal is the kernel's own, in no Room, starting in --directory (default the kernel user's home); only the owner and an agent the owner granted access use it",
  },
  { name: "terminal list", brief: "List terminals and their output offsets", flags: [KERNEL, SESSION, TIMEOUT, SOCKET], summary: "the Room's terminals (the kernel's own without --session) with their output offsets; a terminal that shows host_agent runs on that agent's machine: pass that id as --host-agent to send, read, wait and close" },
  {
    name: "terminal send", brief: "Type into a terminal",
    flags: [KERNEL, SESSION, TERMINAL, HOST_AGENT, { name: "--no-enter" }, { name: "--since", value: "OFFSET" }, { name: "--wait-ms", value: "MS" }, TIMEOUT, SOCKET],
    args: ["TEXT"],
    summary: "type TEXT and Enter; prints after_offset, the offset to read from. With --wait-ms it also waits for the output (as read does) in the same call; pass --since (the next_offset of your last read) to make that one round trip",
  },
  {
    name: "terminal read", brief: "Read a terminal’s output",
    flags: [KERNEL, SESSION, TERMINAL, HOST_AGENT, { name: "--since", value: "OFFSET" }, { name: "--wait-ms", value: "MS" }, SOCKET],
    summary: "the output after OFFSET as text and next_offset; gap true means it scrolled out: use list for a fresh offset",
  },
  {
    name: "terminal wait", brief: "Wait for a terminal condition",
    flags: [KERNEL, SESSION, TERMINAL, HOST_AGENT, { name: "--for", value: "finished|waiting_for_input|output_contains=TEXT" }, { name: "--since", value: "OFFSET" }, TIMEOUT, SOCKET],
    summary: "block until that happens or --timeout seconds pass (default 60); prints fired (null on timeout) and the screen. Only output after OFFSET counts: pass send's after_offset as --since",
  },
  { name: "terminal close", brief: "Close a terminal", flags: [KERNEL, SESSION, TERMINAL, HOST_AGENT, TIMEOUT, SOCKET], summary: "end the terminal and everything running in it" },
  { name: "files stat", brief: "Read file metadata", flags: [KERNEL, { name: "--sha256" }, TIMEOUT, SOCKET], args: ["PATH"], summary: "kind, size, modified time and optionally sha256 of a file; partial_size is an unfinished upload" },
  { name: "files ls", brief: "List a directory", flags: [KERNEL, TIMEOUT, SOCKET], args: ["PATH"], summary: "list a directory" },
  { name: "files get", brief: "Download a file", flags: [KERNEL, OVERWRITE, TIMEOUT, SOCKET], args: ["REMOTE_PATH", "LOCAL_PATH"], summary: "download a file, verified by sha256; prints size, bytes received and resumed_from" },
  { name: "files put", brief: "Upload a file", flags: [KERNEL, OVERWRITE, TIMEOUT, SOCKET], args: ["LOCAL_PATH", "REMOTE_PATH"], summary: "upload a file, verified by sha256; prints size, bytes sent and resumed_from" },
  { name: "files sync-create", brief: "Sync a folder with another machine", flags: [KERNEL, { name: "--name", value: "NAME" }, { name: "--peer", value: "MACHINE:PATH" }, TIMEOUT, SOCKET], args: ["PATH"], summary: "sync a plain folder on this machine with one or more peer machines (pass --peer MACHINE:PATH using machine names)" },
  { name: "files sync-list", brief: "List synced folders", flags: [KERNEL, TIMEOUT, SOCKET], summary: "list synced folders and their state (synced, syncing, offline, conflict, paused)" },
  { name: "files sync-status", brief: "Inspect one synced folder", flags: [KERNEL, TIMEOUT, SOCKET], args: ["SYNC_ID"], summary: "show sync state, machines, and any conflict copies for SYNC_ID" },
  { name: "files sync-pause", brief: "Pause folder sync", flags: [KERNEL, TIMEOUT, SOCKET], args: ["SYNC_ID"], summary: "pause syncing for SYNC_ID without touching files" },
  { name: "files sync-resume", brief: "Resume folder sync", flags: [KERNEL, TIMEOUT, SOCKET], args: ["SYNC_ID"], summary: "resume syncing for SYNC_ID" },
  { name: "files sync-remove", brief: "Stop syncing a folder", flags: [KERNEL, TIMEOUT, SOCKET], args: ["SYNC_ID"], summary: "stop syncing SYNC_ID without deleting any files on disk" },
  { name: "events subscribe", brief: "Follow a Room, agent or notification source", flags: [KERNEL, SESSION, { name: "--agent", value: "AGENT_ID" }, { name: "--source", value: "SOURCE" }, { name: "--like", value: "GRANT_ID" }, SOCKET], summary: "follow a session or one agent (--session, default local kernel), one notification source (--source ID or display name), or take over the targets an earlier live grant of yours follows (--like GRANT_ID), in the durable event inbox" },
  { name: "events unsubscribe", brief: "Stop following a target or source", flags: [KERNEL, { name: "--session", value: "SESSION_ID" }, { name: "--agent", value: "AGENT_ID" }, { name: "--source", value: "SOURCE" }, { name: "--all" }, SOCKET], summary: "remove targets or one followed source (--source ID, or all), or end the subscription with --all" },
  { name: "events subscription", brief: "Show your followed targets and their health", flags: [SOCKET], summary: "show followed targets, followed sources and per-kernel health" },
  { name: "events sources", brief: "List available notification sources", flags: [{ name: "--kernel", value: "KERNEL_ID" }, SOCKET], summary: "list the notification sources your grant can follow across the owner's kernels, optionally filtered by kernel id" },
  { name: "events list", brief: "Read pending events", flags: [{ name: "--since", value: "CURSOR" }, { name: "--limit", value: "N" }, SOCKET], summary: "read pending records, oldest first; save next_cursor" },
  { name: "events wait", brief: "Wait for pending events", flags: [{ name: "--since", value: "CURSOR" }, { name: "--limit", value: "N" }, { name: "--turn-end" }, TIMEOUT, SOCKET], summary: "wait for events (default 540 s). Use --turn-end for completed turns only. Gaps and subscription endings still appear. Exit 5 on timeout or 3 for an ended or empty subscription" },
  { name: "events watch", brief: "Stream pending events", flags: [{ name: "--since", value: "CURSOR" }, SOCKET], summary: "print one JSON line per record until interrupted or the subscription ends" },
  { name: "events ack", brief: "Acknowledge events through a cursor", flags: [SOCKET], args: ["CURSOR"], summary: "acknowledge all records through CURSOR" },
  { name: "events mcp", brief: "Answer Chariox questions from a compatible harness", flags: [SOCKET], summary: "MCP server over stdio for a harness that supports elicitation: its tool chariox_next_choice shows the next pending question in the harness's own chooser and sends the answer" },
  {
    name: "usage", brief: "Read account or per-agent usage and burn rate",
    flags: [KERNEL, SESSION, { name: "--agent", value: "AGENT" }, { name: "--accounts" }, SOCKET],
    args: ["[self|AGENT]"],
    summary: "read aggregated account usage and burn rate (default or --accounts), or one agent's context window, total usage and rate in its account's account unit plus tokens and tokens/h (`chariox usage self` or `chariox usage AGENT [--session ROOM]`)",
  },
  {
    name: "accounts list", brief: "List provider accounts on a kernel",
    flags: [{ name: "--provider", value: "PROVIDER" }, KERNEL, TIMEOUT, SOCKET],
    summary: "list configured provider account profiles on this kernel or --kernel NAME, optionally filtered by --provider",
  },
  {
    name: "accounts rename", brief: "Rename a provider account",
    flags: [{ name: "--everywhere" }, { name: "--this-machine" }, KERNEL, TIMEOUT, SOCKET],
    args: ["PROVIDER", "ACCOUNT_PROFILE", "NEW_NAME"],
    summary: "rename PROVIDER/ACCOUNT_PROFILE to NEW_NAME; updates the same account across all connected and offline machines by default (pass --this-machine to keep it local)",
  },
  {
    name: "accounts mode", brief: "Set a Claude account's mode (standard or interactive)",
    flags: [{ name: "--everywhere" }, { name: "--this-machine" }, KERNEL, TIMEOUT, SOCKET],
    args: ["ACCOUNT_PROFILE", "MODE"],
    summary: "set Claude account ACCOUNT_PROFILE to standard or interactive; takes effect from the next turn and syncs across your machines by default (pass --this-machine to keep it local)",
  },
  {
    name: "accounts set-default", brief: "Make a provider account the default",
    flags: [KERNEL, TIMEOUT, SOCKET],
    args: ["PROVIDER", "ACCOUNT_PROFILE"],
    summary: "set PROVIDER/ACCOUNT_PROFILE as the default account for that provider on this kernel or --kernel NAME",
  },
  {
    name: "accounts remove", brief: "Remove a provider account registration",
    flags: [KERNEL, TIMEOUT, SOCKET],
    args: ["PROVIDER", "ACCOUNT_PROFILE"],
    summary: "remove PROVIDER/ACCOUNT_PROFILE from this kernel or --kernel NAME",
  },
  {
    name: "accounts use-on", brief: "Use a provider account on another owner machine",
    flags: [{ name: "--to", value: "TARGET_KERNEL", required: true }, { name: "--replace" }, { name: "--operation-id", value: "ID" }, KERNEL, TIMEOUT, SOCKET],
    args: ["PROVIDER", "ACCOUNT_PROFILE"],
    summary: "set up PROVIDER/ACCOUNT_PROFILE from this kernel (or --kernel NAME) on another connected machine of the same owner (--to TARGET_KERNEL)",
  },
  {
    name: "accounts offers", brief: "List provider accounts offered by other owner kernels",
    flags: [KERNEL, TIMEOUT, SOCKET],
    summary: "list signed-in provider accounts on other connected kernels of the same owner that can be copied onto this kernel or --kernel NAME",
  },
  {
    name: "accounts copy", brief: "Copy a provider account from another owner kernel",
    flags: [{ name: "--from", value: "SOURCE_KERNEL", required: true }, { name: "--to", value: "TARGET_KERNEL" }, { name: "--replace" }, { name: "--operation-id", value: "ID" }, TIMEOUT, SOCKET],
    args: ["PROVIDER", "ACCOUNT_PROFILE"],
    summary: "copy PROVIDER/ACCOUNT_PROFILE from --from SOURCE_KERNEL (kernel ID or label) onto this kernel or --to TARGET_KERNEL using verified account transfer; pass --replace to overwrite an existing profile ID; status waiting_for_unlock (exit 6) means the target's Vault is locked: its owner unlocks it and the copy completes",
  },
  {
    name: "skills list", brief: "List installed skills, versions and file manifests",
    flags: [{ name: "--project", value: "PROJECT_ID" }, KERNEL, TIMEOUT, SOCKET],
    summary: "list installed skills on this kernel or --kernel NAME with names, declared versions, digests, file counts and bundled file manifests (no file contents); pass --project PROJECT_ID to include Project-scoped skills",
  },

]

const CLI_COMMANDS = [
  { name: "help", summary: "List commands (also --help or -h)" },
  { name: "--version", summary: "Print the installed version (also -V)" },
  { name: "context", summary: "Read the current agent and Room context" },
  { name: "sudo", summary: "Ask the owner to approve privileged work" },
  { name: "terminal", summary: "Attach to a terminal" },
  { name: "logs", summary: "Read Chariox logs" },
  { name: "app", summary: "Manage apps and app development" },
  { name: "claude", summary: "Open a native Claude session" },
  { name: "codex", summary: "Open a native Codex session" },
  { name: "opencode", summary: "Open a native OpenCode session" },
  { name: "publication", summary: "Deploy a publication or manage its deployment" },
  { name: "deployments", summary: "Manage deployed workflows (also deployed)" },
  { name: "cloud login", summary: "Sign in to Chariox Cloud (also login)" },
  { name: "cloud logout", summary: "Sign out of Chariox Cloud" },
  { name: "cloud status", summary: "Show the Cloud sign-in status" },
  { name: "cloud kernels", summary: "List kernels on your Cloud account" },
  { name: "cloud setup", summary: "Set up this computer (also setup)" },
]

const COMMAND_GROUPS: readonly [string, readonly string[]][] = [
  ["Run commands", ["exec", "jobs", "terminal"]],
  ["Files", ["files"]],
  ["Assistants", ["assistant"]],
  ["Agent events", ["agent", "events", "interaction", "usage", "watch"]],
  ["Access and secrets", ["access", "secret", "sudo"]],
  ["Cloud and apps", ["app", "cloud", "deployments", "publication"]],
  ["Notification Center", ["inbox"]],
  ["Terminal client", ["claude", "codex", "logs", "opencode"]],
]

export const ONE_OFF_COMMAND_HINT = "For a one-off command, use chariox exec --kernel NAME -- argv... (omit --kernel for this kernel)."

export function topLevelHelpText(): string {
  const groups = new Map(COMMAND_GROUPS.map(([group]) => [group, [] as string[]]))
  const general: string[] = []
  for (const { name, summary } of [...COMMANDS.map(spec => ({ name: spec.name, summary: spec.brief ?? spec.summary })), ...CLI_COMMANDS]) {
    const verb = name.split(" ", 1)[0]!
    const group = COMMAND_GROUPS.find(([, verbs]) => verbs.includes(verb))?.[0]
    const row = `  ${name.padEnd(22)}  ${summary}`
    ;(group ? groups.get(group)! : general).push(row)
  }
  return [
    "Usage: chariox <command> [arguments]",
    "Run chariox without a command for the address of the web app.",
    "Run chariox guide for agent command details and examples.",
    "General", ...general,
    ...Array.from(groups, ([title, rows]) => ["", title, ...rows]).flat(),
  ].join("\n")
}

export const REQUEST_EXAMPLES: readonly { body: object; note: string }[] = [
  { body: listSessionsRequest(), note: "SessionsListed.sessions" },
  { body: listProjectsRequest(), note: "ProjectsListed.projects" },
  { body: searchWorkspaceDirectoriesRequest("NAME", 20), note: "WorkspaceDirectoriesSearched.directories: absolute directory paths on that machine" },
  { body: createSessionRequest("/PATH", "/PATH"), note: "workspace_id and worktree_id are one such directory path. Pass no_default_agent: true to omit the initial idle agent when you will spawn a specific agent. The Room id is SessionCreated.session_id through the gateway and SessionCreated.session.id on this kernel." },
  { body: attachToSessionRequest("SESSION_ID", "CLIENT_NAME"), note: "SessionAttached.attachment.id; client_id is any name you pick" },
  { body: getSessionStateRequest("SESSION_ID"), note: "SessionState: agents, prompts, output" },
  { body: { SpawnAgent: { ...spawnAgentRequest("SESSION_ID", "codex").SpawnAgent, account_profile: "PROFILE_ID" } }, note: "provider is the id of one of the kernel's providers (an account in ListProviderAccountProfiles names its provider); use the chosen profile_id from ListProviderAccountProfiles, and set model and effort; AgentSpawned.agent.id" },
  { body: submitPromptRequest("SESSION_ID", "ATTACHMENT_ID", null, "PROMPT", []), note: "target_agent_id is an agent id, or null for the default agent" },
  { body: cancelActivePromptRequest("SESSION_ID", "ATTACHMENT_ID", null), note: "stops the running prompt" },
  { body: destroyAgentRequest("SESSION_ID", "AGENT_ID"), note: "removes that agent and EVERY agent below it, running or not (the owner's Delete); AgentDestroyed. `chariox agent delete` lists the subtree first and sends it" },
  {
    body: runCommandRequest({ kind: "room_workspace", session_id: "SESSION_ID" }, { operation: "exec_open", command: ["ls", "-la"], timeout_ms: 60000 }),
    note: "starts it in that Room's workspace; RunCommand.result.exec_id. Read its output and exit with exec_read (exec_id, after_cursor), then exec_close; `chariox exec` does all of this",
  },
  { body: endSessionRequest("SESSION_ID"), note: "SessionEnded" },
  {
    body: { RequestKernelSudo: { agent_id: "AGENT_ID", prompt: "TASK" } },
    note: "elevates that agent's current work on the kernel; waits while the user answers its popup there, so pass --timeout 660; KernelSudoRequested",
  },
  { body: respondToInteractionRequest("SESSION_ID", "INTERACTION_ID", "CHOICE_ID"), note: "InteractionResponded; set custom_reply to the person's text when question.text_reply is present" },
]

const REFUSED = ["exec_access_denied", "events_refused", "acquisition_denied", "approval_required", "secret_link_unavailable", "kernel_sudo_refused", "kernel_sudo_room_owner_local", "kernel_access_human_only", "kernel_access_ended", "kernel_access_not_covered", "kernel_access_already_granted", "kernel_access_cover_gone", "kernel_access_cover_identity_changed", "kernel_access_cover_kernel_process", "kernel_access_cover_outside", "kernel_access_cover_limit", "kernel_access_cover_invalid_job", "kernel_access_holder_unavailable", "kernel_access_agent_unavailable", "kernel_access_local_only", "kernel_access_request_denied", "command_id_required", "duplicate_command_conflict"]
const KERNEL_UNAVAILABLE = ["kernel_unknown", "kernel_ambiguous", "kernel_offline", "kernel_unreachable", "kernel_unpaired", "kernel_incompatible", "kernel_update_needed", "kernel_not_available"]
const TIMEOUT_OR_UNKNOWN = ["exec_timed_out", "kernel_sudo_expired", "kernel_access_request_expired", "kernel_request_timeout", "kernel_connection_lost", "kernel_outcome_unknown", "kernel_access_unconfirmed", "steer_unconfirmed"]

export const EXIT_CODES: readonly { exit: number; meaning: string; codes: readonly string[] }[] = [
  { exit: 0, meaning: "ok", codes: [] },
  { exit: 1, meaning: "request failed: the kernel answered with its own error code (session_not_found, file_not_found, ledger_unavailable, ...); read code and message", codes: [] },
  { exit: 2, meaning: "usage error", codes: ["usage", "file_path_invalid"] },
  { exit: 3, meaning: "refused: the user, the grant or the file permissions do not allow it", codes: [...REFUSED, "file_permission_denied", "subscription_ended"] },
  { exit: 4, meaning: "kernel unavailable", codes: KERNEL_UNAVAILABLE },
  { exit: 5, meaning: "timeout or unknown outcome", codes: TIMEOUT_OR_UNKNOWN },
  { exit: 6, meaning: "waiting for a person: approval pending (access request --no-wait, secret request --no-wait), or accounts copy waiting for the target's Vault to be unlocked", codes: [] },
  { exit: 7, meaning: "event cursor expired: resync followed targets", codes: ["cursor_expired"] },
]

export function exitCodeFor(code: string): number {
  return EXIT_CODES.find(entry => entry.codes.includes(code))?.exit ?? 1
}

export class CommandFailure extends Error {
  constructor(readonly code: string, message: string, readonly details?: Record<string, unknown>) {
    super(message)
    this.name = "CommandFailure"
  }
}

/** `--help` before any `--` (what follows is a program's argv). */
export function wantsHelp(argv: readonly string[]): boolean {
  const end = argv.indexOf("--")
  return (end < 0 ? argv : argv.slice(0, end)).includes("--help")
}

export function familyUsageOf(family: string, verbs: readonly string[]): string {
  return `Usage: chariox ${family} ${verbs.join("|")} (chariox guide lists the arguments)`
}

// The guide already walks through file transfers and event subscriptions; these families keep one line each in the
// guide (its line budget) and their full summaries in per-command help.
function hasBriefGuideEntry(spec: CommandSpec): boolean {
  return ["files ", "events ", "assistant ", "inbox ", "notifications ", "skills "].some(family => spec.name.startsWith(family))
    || spec.name === "goal"
    || spec.name.startsWith("agent wait ")
    || spec.name.startsWith("agent sub-agents ")
    || spec.name.startsWith("skills ")
}

export function usageOf(command: string): string {
  const spec = commandSpec(command)
  return hasBriefGuideEntry(spec) ? `${usage(spec)}\n  ${spec.summary}` : usage(spec)
}

/** `--help` of one command: its usage, then what it does. */
export function helpOf(command: string): string {
  const spec = commandSpec(command)
  return `${usage(spec)}\n  ${spec.summary}${spec.note ? ` ${spec.note}` : ""}`
}

function commandSpec(command: string): CommandSpec {
  const spec = COMMANDS.find(entry => entry.name === command)
  if (!spec) throw new Error(`unknown command ${command}`)
  return spec
}

function usage(spec: CommandSpec): string {
  const flags = spec.flags.map(flag => {
    const text = `${flag.name}${flag.value ? ` ${flag.value}` : ""}`
    return flag.required ? (flag.repeat ? `${text} [${text} ...]` : text) : `[${text}]`
  })
  return `Usage: chariox ${[spec.name, ...flags, ...spec.args ?? []].join(" ")}`
}

export function parseFlags(command: string, argv: readonly string[]): Map<string, string | true> {
  return parseArguments(command, argv).flags
}

export function parseArguments(command: string, argv: readonly string[]): { flags: Map<string, string | true>; repeated: Map<string, string[]>; positionals: string[] } {
  const spec = commandSpec(command)
  const values = new Map<string, string | true>()
  const repeated = new Map<string, string[]>()
  const positionals: string[] = []
  for (let i = 0; i < argv.length; i++) {
    if (!argv[i]!.startsWith("--")) { positionals.push(argv[i]!); continue }
    const flag = spec.flags.find(entry => entry.name === argv[i])
    const value = flag?.value ? argv[++i] : true
    if (!flag || !value) throw new CommandFailure("usage", usage(spec))
    if (flag.repeat) { repeated.set(flag.name, [...repeated.get(flag.name) ?? [], String(value)]); continue }
    if (values.has(flag.name)) throw new CommandFailure("usage", usage(spec))
    values.set(flag.name, value)
  }
  const required = spec.args?.filter(arg => !arg.startsWith("[")).length ?? 0
  const variadic = spec.args?.some(arg => arg.includes("...")) ?? false
  if (positionals.length < required || (!variadic && positionals.length > (spec.args?.length ?? 0))) throw new CommandFailure("usage", usage(spec))
  return { flags: values, repeated, positionals }
}

export function guideText(): string {
  const commands: string[] = []
  // Brief neighbours of one family that take the same flags and arguments share a line, so the flags are not repeated.
  let shared: { names: string; tail: string; briefs: string } | null = null
  for (const spec of COMMANDS) {
    const syntax = usage(spec).replace("Usage: ", "")
    if (!hasBriefGuideEntry(spec) || !spec.brief) {
      shared = null
      commands.push(`  ${syntax}\n      ${spec.summary}${spec.note ? ` ${spec.note}` : ""}`)
      continue
    }
    const name = `chariox ${spec.name}`, family = name.slice(0, name.lastIndexOf(" ") + 1), tail = syntax.slice(name.length)
    if (shared && shared.tail === tail && shared.names.startsWith(family)) {
      shared = { names: `${shared.names}, ${name}`, tail, briefs: `${shared.briefs}; ${spec.brief}` }
      commands.pop()
    } else shared = { names: name, tail, briefs: spec.brief }
    commands.push(`  ${shared.names}${tail}  | ${shared.briefs}`)
  }
  const exits = EXIT_CODES.map(entry => `  ${entry.exit} ${entry.meaning}`)
  return [
    "Chariox guide for agents. You talk only to your local kernel; nothing is installed in your harness.",
    "1. Ask once: chariox access request --until-exit (or --durable to re-attach after restarts/reboots with chariox access reattach); exit 0 and a printed grant mean approved: go on to step 2. With --no-wait (exit 6), poll chariox access status until granted.",
    "   If a command prints a pointer or says the user must approve, show it to the user verbatim and wait.",
    "2. List kernels: chariox kernels (a name is the machine name, or <machine>/<label> when the machine runs several of your kernels)",
    "3. Send a request (one JSON object on stdin): chariox request --kernel NAME < request.json (always pass --kernel for another kernel; without it the request runs on this one)",
    "4. Watch events on a kernel: chariox watch --kernel NAME --session ID --attachment ID (after kernel_connection_lost run it again with --from N, the N in the message)",
    "5. Move files: chariox files put|get|stat|ls --kernel NAME ... (put and get resume after an interruption: run the same command again)",
    "6. Run long commands: chariox terminal open|send|read|wait|close --kernel NAME --session ID ...",
    "   Terminals keep running if you disconnect; read them later with --since. For one-off commands, run chariox exec --kernel NAME -- argv...",
    "Follow sessions or single agents with chariox events subscribe. Use chariox events wait --turn-end --timeout 900 for completed turns or omit --turn-end for all events. Resume with --since NEXT_CURSOR. Filtering does not acknowledge skipped events. A new grant follows nothing, and a wait on it is refused at once. To continue an earlier grant's follows, run chariox events subscribe --like OLD_GRANT_ID.",
    "On exit 7, reread the followed targets and resume from oldest_cursor - 1; ack after handling records.",
    "To be woken instead of polling when a workflow finishes or an agent needs the person: chariox events sources, then chariox events subscribe --source ID; each occurrence is one record of type notification (value.source_id, display_name, occurrence_id, output.message, deadline_ms); a gap record means unread ones were dropped.",
    "A record with value.question is a decision the person may answer through you: ask the person with your own question tool (options are question.choices, a free reply is question.text_reply when present), then send RespondToInteraction with the chosen id and refs.interaction_id (omit --kernel for the kernel you are on).",
    "interaction_closed means someone else answered or it expired: drop the question. Do not choose for the person.",
    "A record with no question but a pointer is the person's alone: show pointer.one_line verbatim and do not answer it.",
    "Or add chariox events mcp as an MCP server: its tool chariox_next_choice waits, asks and answers. A subscription lasts until its grant ends or you cancel it.",
    ...commands,
    "Requests for chariox request (replace the UPPERCASE values; ids come from earlier answers):",
    ...REQUEST_EXAMPLES.map(({ body, note }) => `  ${JSON.stringify(body)}  | ${note}`),
    "If the kernel cannot parse a request, read its message naming the expected variants and fields.",
    "Give every request that changes state (CreateSession, AttachToSession, SpawnAgent, DestroyAgent, SubmitPrompt, RunCommand, EndSession, RequestKernelSudo) its own --command-id ID; reuse one only to retry.",
    "An AttachToSession you make on another kernel is kept alive for you while your access lasts; send DetachFromSession when you are done with it.",
    "Exec streams raw binary stdout and stderr and returns the remote command's exit code (128 + signal). Requests print one JSON document on stdout. Errors are JSON on stderr: {\"error\":{\"code\",\"message\",\"kernel\"}}.",
    "Exit codes:",
    ...exits,
    "Sudo outcomes: kernel_sudo_refused means the person refused; kernel_sudo_expired means the approval deadline passed; kernel_sudo_room_owner_local means the Room predates enrollment (re-create the Room after enrollment). None starts elevation or retries automatically. Submit a new request only when needed and approve it in a Chariox client.",
    "Retry rule: on kernel_request_timeout, kernel_connection_lost or steer_unconfirmed retry ONCE with the same --command-id. On kernel_outcome_unknown read the state first; never retry blindly.",
    "Human-only, never attempted by you: passkey approvals, grants, sudo approvals, App confirmations, secrets and credentials, relay and pairing configuration. You answer the person's other cards for them with interaction list and interaction answer.",
  ].join("\n")
}
