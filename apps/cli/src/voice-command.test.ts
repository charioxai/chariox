import assert from "node:assert/strict"
import test from "node:test"
import { CommandFailure } from "./agent-command-table.js"
import { parseVoiceArguments, runVoice, voiceCommandOf } from "./voice-command.js"

const command = (...argv: string[]) => voiceCommandOf(parseVoiceArguments(argv))

test("voice actions are the kernel's VoiceConversation commands", () => {
  assert.deepEqual(command("conversations"), { op: "list" })
  assert.deepEqual(command("end", "voice-1"), { op: "end", conversation_id: "voice-1" })
  assert.deepEqual(command("speaker", "voice-1", "off"), { op: "set_speaker", conversation_id: "voice-1", speaker: false })
  assert.deepEqual(command("speaker", "voice-1", "on", "--kernel", "home"), { op: "set_speaker", conversation_id: "voice-1", speaker: true })
})

test("voice refuses missing ids, bad states and unknown actions before sending", () => {
  for (const argv of [[], ["end"], ["end", "a", "b"], ["speaker", "voice-1"], ["speaker", "voice-1", "loud"], ["conversations", "x"], ["talk"], ["end", "voice-1", "--bogus"], ["end", "voice-1", "--kernel"]]) {
    assert.throws(() => command(...argv), CommandFailure, argv.join(" "))
  }
})

test("voice sends one VoiceConversation request and returns its result", async () => {
  const sent: unknown[] = []
  const result = await runVoice(parseVoiceArguments(["end", "voice-1"]), async request => {
    sent.push(request)
    return { VoiceConversation: { result: { event: "ended", conversation_id: "voice-1" } } }
  })
  assert.deepEqual(sent, [{ VoiceConversation: { command: { op: "end", conversation_id: "voice-1" } } }])
  assert.deepEqual(result, { event: "ended", conversation_id: "voice-1" })
})
