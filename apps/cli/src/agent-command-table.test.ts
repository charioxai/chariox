import assert from "node:assert/strict"
import test from "node:test"
import { readdirSync, readFileSync } from "node:fs"
import { COMMANDS, EXIT_CODES, REQUEST_EXAMPLES, CommandFailure, exitCodeFor, guideText, parseArguments, usageOf } from "./agent-command-table.js"
import {
  attachToSessionRequest, cancelActivePromptRequest, createSessionRequest, destroyAgentRequest, endSessionRequest, getSessionStateRequest,
  listProjectsRequest, listSessionsRequest, respondToInteractionRequest, searchWorkspaceDirectoriesRequest, spawnAgentRequest, submitPromptRequest,
} from "./ipc-requests.js"

const knownFlags = new Set(COMMANDS.flatMap(spec => spec.flags.map(flag => flag.name)))

test("sudo refusal and expiry have separate typed CLI outcomes", () => {
  assert.equal(exitCodeFor("kernel_sudo_refused"), 3)
  assert.equal(exitCodeFor("kernel_sudo_expired"), 5)
  assert.match(guideText(), /kernel_sudo_refused/)
  assert.match(guideText(), /kernel_sudo_expired/)
  assert.equal(exitCodeFor("kernel_sudo_room_owner_local"), 3)
  assert.match(guideText(), /re-create the Room after enrollment/)
})

test("Row 764: exit 6 and the accounts copy summary say that a copy can wait for the target's Vault", () => {
  assert.match(EXIT_CODES.find(entry => entry.exit === 6)!.meaning, /accounts copy waiting for the target's Vault/)
  assert.match(COMMANDS.find(spec => spec.name === "accounts copy")!.summary, /waiting_for_unlock \(exit 6\)/)
  assert.match(guideText(), /6 waiting for a person/)
})

test("the guide mentions exactly the commands and flags the parser knows", () => {
  const guide = guideText()
  // A command is named by one to three words (`agent settings set`): the longest prefix the table knows.
  const names = [...guide.matchAll(/chariox ([a-z-]+)(?: ([a-z][a-z-]*))?(?: ([a-z][a-z-]*))?/g)]
    .map(([, first, second, third]) => [`${first} ${second} ${third}`, `${first} ${second}`].find(name => COMMANDS.some(spec => spec.name === name)) ?? first!)
  for (const name of names) assert.ok(COMMANDS.some(spec => spec.name === name), `guide mentions unknown command ${name}`)
  for (const spec of COMMANDS) assert.ok(names.includes(spec.name), `guide omits command ${spec.name}`)
  const flags = new Set(guide.match(/--[a-z0-9-]+/g))
  for (const flag of flags) assert.ok(knownFlags.has(flag), `guide mentions unknown flag ${flag}`)
  for (const flag of knownFlags) assert.ok(flags.has(flag), `guide omits flag ${flag}`)
  assert.ok(guide.split("\n").length <= 176)
  assert.match(guide, /show it to the user verbatim and wait/)
  assert.match(guide, /exit 0 and a printed grant mean approved: go on to step 2/, "an agent must not mistake the waiting note for a pending approval")
})

test("file and event commands keep their details in per-command help", () => {
  const guide = guideText()
  for (const spec of COMMANDS.filter(entry => /^(files|events) /.test(entry.name))) {
    assert.ok(spec.brief && guide.includes(spec.brief), spec.name)
    assert.ok(usageOf(spec.name).includes(spec.summary), spec.name)
  }
})

test("the guide tells an agent what to do with a secret link, from the command table", () => {
  const guide = guideText()
  const request = COMMANDS.find(spec => spec.name === "secret request")!
  assert.ok(request.note, "the paragraph lives in the table")
  assert.ok(guide.includes(request.note), "the guide prints the table's paragraph")
  assert.match(guide, /Show the link to the user verbatim and do not open it/)
  assert.match(guide, /Never ask for the value in chat/)
  assert.equal(exitCodeFor("secret_link_unavailable"), 3)
  assert.match(usageOf("secret request"), /--label TEXT/)
  assert.match(usageOf("secret request"), /--host HOST \[--host HOST \.\.\.\]/)
  assert.match(guide, /the owner sees them before typing/)
})

test("the parser accepts every flag the table lists and refuses anything else", () => {
  for (const spec of COMMANDS) {
    const positionals = (spec.args ?? []).map(name => name.toLowerCase())
    for (const flag of spec.flags) {
      const parsed = parseArguments(spec.name, [...positionals, ...flag.value ? [flag.name, "x"] : [flag.name]])
      assert.equal(flag.repeat ? parsed.repeated.get(flag.name)?.[0] : parsed.flags.get(flag.name), flag.value ? "x" : true)
      assert.deepEqual(parsed.positionals, positionals)
      if (flag.repeat) assert.deepEqual(parseArguments(spec.name, [...positionals, flag.name, "x", flag.name, "y"]).repeated.get(flag.name), ["x", "y"])
      else assert.throws(() => parseArguments(spec.name, [...positionals, ...flag.value ? [flag.name, "x", flag.name, "y"] : [flag.name, flag.name]]), CommandFailure)
      if (flag.value) assert.throws(() => parseArguments(spec.name, [...positionals, flag.name]), CommandFailure)
    }
    assert.throws(() => parseArguments(spec.name, [...positionals, "--passkey", "never"]), (error: unknown) => error instanceof CommandFailure && error.code === "usage")
    if ((spec.args ?? []).some(name => name.includes("..."))) {
      assert.deepEqual(parseArguments(spec.name, [...positionals, "stray"]).positionals, [...positionals, "stray"])
    } else {
      assert.throws(() => parseArguments(spec.name, [...positionals, "stray"]), CommandFailure)
    }
    if ((spec.args ?? []).some(name => !name.startsWith("["))) assert.throws(() => parseArguments(spec.name, positionals.slice(1)), CommandFailure, "a missing argument is a usage error")
  }
})

test("one table maps every kernel error code to its exit code", () => {
  const expected: Record<number, string[]> = {
    2: ["usage", "file_path_invalid"],
    3: ["kernel_access_human_only", "kernel_access_ended", "kernel_access_not_covered", "kernel_access_already_granted", "command_id_required", "duplicate_command_conflict", "file_permission_denied", "acquisition_denied", "approval_required"],
    4: ["kernel_unknown", "kernel_ambiguous", "kernel_offline", "kernel_unreachable", "kernel_unpaired", "kernel_incompatible", "kernel_update_needed", "kernel_not_available"],
    5: ["kernel_request_timeout", "kernel_connection_lost", "kernel_outcome_unknown", "kernel_access_unconfirmed", "steer_unconfirmed"],
  }
  for (const [exit, codes] of Object.entries(expected)) for (const code of codes) assert.equal(exitCodeFor(code), Number(exit), code)
  for (const code of ["session_not_found", "kernel_request_overloaded", "ledger_unavailable", "anything_else", "file_not_found", "file_exists", "file_hash_mismatch", "file_offset_mismatch", "file_io_failed"]) assert.equal(exitCodeFor(code), 1)
  assert.deepEqual(EXIT_CODES.map(entry => entry.exit), [0, 1, 2, 3, 4, 5, 6, 7])
})

test("the exit-code table of the access guide is the table the CLI uses", () => {
  const rows = new Map([...readFileSync(new URL("../../../docs/KERNEL_ACCESS.md", import.meta.url), "utf8").matchAll(/^\| (\d) \| .*? \|(.*)\|$/gm)].map(match => [Number(match[1]), match[2]!]))
  assert.deepEqual([...rows.keys()], EXIT_CODES.map(entry => entry.exit))
  for (const entry of EXIT_CODES) for (const code of entry.codes) assert.ok(rows.get(entry.exit)!.includes(`\`${code}\``), `exit ${entry.exit} lists ${code}`)
  assert.match(guideText(), /\n  1 request failed/)
})

const kernelSource = new URL("../../kernel/base/src/", import.meta.url)
const typesDirectory = new URL("local/api/types/", kernelSource)
const rust = [...readdirSync(typesDirectory).filter(name => name.endsWith(".rs")).map(name => readFileSync(new URL(name, typesDirectory), "utf8")),
  readFileSync(new URL("session/session_identity.rs", kernelSource), "utf8")].join("\n")
const requestVariants = new Map([...readFileSync(new URL("local/api/types/request.rs", kernelSource), "utf8").matchAll(/^    (\w+)\((\w+)\),$/gm)].map(match => [match[1]!, match[2]!]))

function requestFields(struct: string): { name: string; required: boolean }[] | null {
  const body = rust.match(new RegExp(`pub struct ${struct}(?:;|\\s*\\{([\\s\\S]*?)\\n\\})`))
  assert.ok(body, `${struct} not found in the kernel sources`)
  if (body[1] === undefined) return null
  const fields: { name: string; required: boolean }[] = []
  let optional = false
  let skipped = false
  for (const line of body[1].split("\n").map(text => text.trim())) {
    if (line.startsWith("#[serde(")) { optional ||= /\bdefault\b/.test(line); skipped ||= /\bskip\b/.test(line) }
    const field = line.match(/^pub (\w+): (.+),$/)
    if (!field) continue
    if (!skipped) fields.push({ name: field[1]!, required: !optional && !field[2]!.startsWith("Option<") })
    optional = skipped = false
  }
  return fields
}

test("every request example is one kernel request variant with the kernel's field names", () => {
  assert.deepEqual(REQUEST_EXAMPLES.map(entry => Object.keys(entry.body)[0]), [
    "ListSessions", "ListProjects", "SearchWorkspaceDirectories", "CreateSession", "AttachToSession", "GetSessionState",
    "SpawnAgent", "SubmitPrompt", "CancelActivePrompt", "DestroyAgent", "RunCommand", "EndSession", "RequestKernelSudo", "RespondToInteraction",
  ])
  const guide = guideText()
  for (const { body } of REQUEST_EXAMPLES) {
    const parsed = JSON.parse(JSON.stringify(body)) as Record<string, unknown>
    const [variant, ...extra] = Object.keys(parsed)
    assert.deepEqual(extra, [])
    const struct = requestVariants.get(variant!)
    assert.ok(struct, `${variant} is not a request variant in request.rs`)
    assert.ok(guide.includes(JSON.stringify(body)), `the guide omits the ${variant} example`)
    const fields = requestFields(struct)
    const given = parsed[variant!]
    if (fields === null) { assert.equal(given, null); continue }
    const names = Object.keys(given as object)
    for (const name of names) assert.ok(fields.some(field => field.name === name), `${variant} has no field ${name}`)
    for (const field of fields.filter(entry => entry.required)) assert.ok(names.includes(field.name), `${variant} example omits required ${field.name}`)
  }
})

test("request examples equal what the kernel-client builders produce", () => {
  const byName = new Map(REQUEST_EXAMPLES.map(entry => [Object.keys(entry.body)[0]!, entry.body]))
  const built = [
    listSessionsRequest(), listProjectsRequest(), searchWorkspaceDirectoriesRequest("NAME", 20), createSessionRequest("/PATH", "/PATH"),
    attachToSessionRequest("SESSION_ID", "CLIENT_NAME"), getSessionStateRequest("SESSION_ID"),
    spawnAgentRequest("SESSION_ID", "codex", undefined, undefined, undefined, undefined, undefined, undefined, undefined, undefined, undefined, "PROFILE_ID"),
    submitPromptRequest("SESSION_ID", "ATTACHMENT_ID", null, "PROMPT", []), cancelActivePromptRequest("SESSION_ID", "ATTACHMENT_ID", null),
    destroyAgentRequest("SESSION_ID", "AGENT_ID"), endSessionRequest("SESSION_ID"), respondToInteractionRequest("SESSION_ID", "INTERACTION_ID", "CHOICE_ID"),
  ]
  for (const request of built) assert.deepEqual(byName.get(Object.keys(request)[0]!), request)
})

test("the guide tells the agent to read parse errors and to give state-changing requests a command id", () => {
  const guide = guideText()
  assert.match(guide, /cannot parse[^\n]*read/)
  assert.match(guide, /changes state[^\n]*--command-id/)
})

test("the guide names the terminal ID returned by terminal open", () => {
  assert.match(guideText(), /terminal\.terminal_id/)
})

test("the guide shows how to destroy an agent after spawning it", () => {
  assert.match(guideText(), /"DestroyAgent":\{"session_id":"SESSION_ID","agent_id":"AGENT_ID"\}/)
  assert.match(guideText(), /"account_profile":"PROFILE_ID"/)
})

test("the guide steps cover watching a kernel and an attachment that is kept alive", () => {
  const guide = guideText()
  assert.match(guide, /4\. Watch events on a kernel: chariox watch --kernel NAME --session ID --attachment ID/)
  assert.match(guide, /An AttachToSession you make on another kernel is kept alive for you while your access lasts; send DetachFromSession when you are done with it\./)
  assert.doesNotMatch(guide, /lapses/)
  assert.deepEqual(COMMANDS.find(spec => spec.name === "watch")?.flags.map(flag => flag.name), ["--kernel", "--session", "--attachment", "--from", "--socket"])
})

test("watch's usage line shows the flags it cannot run without as required", () => {
  assert.equal(usageOf("watch"), "Usage: chariox watch --kernel NAME --session SESSION_ID --attachment ATTACHMENT_ID [--from EVENT_ID] [--socket PATH]")
})

test("the guide teaches moving files and resuming a transfer", () => {
  const guide = guideText()
  assert.match(guide, /5\. Move files: chariox files put\|get\|stat\|ls --kernel NAME/)
  assert.match(guide, /put and get resume after an interruption: run the same command again/)
  for (const verb of ["stat", "ls", "get", "put"]) assert.ok(COMMANDS.some(spec => spec.name === `files ${verb}`))
})

test("the guide teaches long-running commands in a terminal that outlives the agent", () => {
  const guide = guideText()
  assert.match(guide, /6\. Run long commands: chariox terminal open\|send\|read\|wait\|close/)
  assert.match(guide, /keep running if you disconnect; read them later with --since/)
})

test("the guide teaches showing a pending question with the harness's own chooser and answering it", () => {
  const guide = guideText()
  assert.match(guide, /record with value\.question[^\n]*ask the person[^\n]*your own question tool/)
  assert.match(guide, /options are question\.choices[^\n]*text_reply/)
  assert.match(guide, /RespondToInteraction with the chosen id and refs\.interaction_id/)
  assert.match(guide, /interaction_closed[^\n]*someone else answered or it expired[^\n]*drop the question/)
  assert.match(guide, /no question but a pointer[^\n]*show pointer\.one_line[^\n]*verbatim[^\n]*do not answer/)
  assert.ok(guide.includes(JSON.stringify(respondToInteractionRequest("SESSION_ID", "INTERACTION_ID", "CHOICE_ID"))))
  assert.ok(guide.split("\n").length <= 176)
})

test("row 816: command help names agent states, never the kernel's task ledger", () => {
  const texts = [...COMMANDS.flatMap(spec => [spec.summary, spec.brief ?? "", spec.note ?? ""]), ...REQUEST_EXAMPLES.map(example => example.note)]
  for (const text of texts) assert.doesNotMatch(text, /\btasks?\b/i, text)
})

test("row 603: guide explains changing a running agent's model, effort or account with apply times, cold-cache cost, and authority", () => {
  const guide = guideText()
  const settingsSet = COMMANDS.find(spec => spec.name === "agent settings set")!
  assert.ok(settingsSet.note, "the guidance lives in the command table")
  assert.ok(guide.includes(settingsSet.note), "the guide prints the agent settings set guidance")
  assert.match(guide, /now, at_step_boundary[^\n]*at_turn_end/)
  assert.match(guide, /cold prompt cache[^\n]*full cost/i)
  assert.match(guide, /--at-turn-end/)
  assert.match(guide, /--reason/)
  assert.match(guide, /agent above it or the owner/i)
  assert.ok(guide.split("\n").length <= 176)
})
