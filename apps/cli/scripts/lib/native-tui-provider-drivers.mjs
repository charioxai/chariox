import { setTimeout as sleep } from "node:timers/promises"

import WebSocket from "ws"

import { sendTerminalInputRequest } from "../../dist/ipc-requests.js"

export async function codexRpc(proxyUrl, messages, timeoutMs = 30_000) {
  return await new Promise((resolve, reject) => {
    const ws = new WebSocket(proxyUrl)
    const responses = []
    const timer = setTimeout(() => {
      ws.close()
      reject(new Error(`codex rpc timed out; responses=${JSON.stringify(responses)}`))
    }, timeoutMs)
    ws.once("open", () => {
      for (const message of messages) ws.send(JSON.stringify(message))
    })
    ws.on("message", (raw) => {
      let message = null
      try {
        message = JSON.parse(raw.toString())
      } catch {
        return
      }
      responses.push(message)
      const wanted = new Set(messages.filter((entry) => entry.id !== undefined).map((entry) => entry.id))
      const received = new Set(responses.filter((entry) => entry.id !== undefined).map((entry) => entry.id))
      if ([...wanted].every((id) => received.has(id))) {
        clearTimeout(timer)
        ws.close()
        resolve(responses)
      }
    })
    ws.once("error", (error) => {
      clearTimeout(timer)
      reject(error)
    })
  })
}

export async function runNativeCodexPrompt(proxyUrl, threadId, prompt, extraInput = []) {
  const responses = await codexRpc(proxyUrl, [
    {
      id: 2,
      method: "turn/start",
      params: {
        threadId,
        input: [{ type: "text", text: prompt, text_elements: [] }, ...extraInput],
      },
    },
  ])
  const turnResponse = responses.find((response) => response.id === 2)
  if (!turnResponse || turnResponse.error) {
    throw new Error(`codex native turn failed: ${JSON.stringify(turnResponse)}`)
  }
}

export async function sendClaudeRenderedPromptViaKernelInput(client, sessionId, attachmentId, providerRunId, prompt) {
  await client.send(sendTerminalInputRequest(sessionId, attachmentId, prompt, providerRunId))
  await sleep(250)
  await client.send(sendTerminalInputRequest(sessionId, attachmentId, "\r", providerRunId))
}
