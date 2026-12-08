#!/usr/bin/env node
// MP-08 / MP-09 / MP-10 / MP-11 A6/A7 (TUI): drives the built CLI in a private tmux server against the fixture kernel feed
// and records text and ANSI frames. Fixture-driven: a PASS here is PASS-fixture, not a live PASS.
// Usage: node sub-agents-tui-drill.mjs <evidence-dir> [cols...]   (needs apps/cli/dist built, tmux, bun)
import assert from "node:assert/strict"
import { execFileSync, spawn } from "node:child_process"
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs"
import os from "node:os"
import path from "node:path"
import { fileURLToPath } from "node:url"

const here = path.dirname(fileURLToPath(import.meta.url))
const sleep = ms => new Promise(done => setTimeout(done, ms))
const tmux = (...args) => execFileSync("tmux", ["-L", "subtui-drill", ...args], { encoding: "utf8" })

const node = (id, parent, state, n, needs_user = false) => ({ agent_id: id, parent_agent_id: parent, kernel_id: null, alias: id, provider: "claude", model: null, depth: 1, state, outcome: null, deadline_ms: null, created_at_ms: n, needs_user })
const tree = (rev, nodes) => ({ root: "room-agent", rev, totals: { live: nodes.filter(x => ["starting", "running", "waiting", "unreachable"].includes(x.state)).length, running: nodes.filter(x => x.state === "running").length, needs_user: nodes.filter(x => x.needs_user).length }, nodes })
const R = "room-agent"
// Row 524 W1-W7: what each node waits on, as the kernel's liveness says it.
const T0 = Date.now()
const wait = (kind, label, ageMin, due) => ({ waiting_on: { kind, detail: label, since_ms: T0 - ageMin * 60_000, ...(due ? { due_at_ms: due } : {}) }, waiting_events: [{ id: label, kind, label, since_ms: T0 - ageMin * 60_000, ...(due ? { due_at_ms: due } : {}), work_id: "t", wait_started_at_ms: T0 - ageMin * 60_000 }] })
const withLiveness = (n, liveness) => ({ ...n, liveness })
export const STRIPE_EXPECTATIONS = {
  one: "1 sub-agent running",
  six: "6 sub-agents running",
  mixed: "1 sub-agent needs you · 2 running · 1 waiting · 1 idle · 1 done",
  lastLive: "1 sub-agent running · 2 idle · 3 done",
  allDone: "2 sub-agents idle · 4 done",
}
export const trees = {
  none: tree(1, []),
  one: tree(2, [node("researcher", R, "running", 1)]),
  six: tree(3, [node("researcher", R, "running", 1), node("reader", "researcher", "running", 2), node("parser", "reader", "running", 3), node("writer", R, "running", 4), node("reviewer", "writer", "starting", 5), node("tester", R, "running", 6)]),
  mixed: tree(4, [node("researcher", R, "running", 1), node("reader", "researcher", "waiting", 2, true), node("parser", "reader", "waiting", 3), node("writer", R, "running", 4), node("reviewer", "writer", "ended", 5), node("tester", R, "idle", 6)]),
  readerDone: tree(5, [node("researcher", R, "running", 1), node("reader", "researcher", "ended", 2), node("parser", "reader", "waiting", 3), node("writer", R, "running", 4), node("reviewer", "writer", "ended", 5), node("tester", R, "idle", 6)]),
  lastLive: tree(6, [node("researcher", R, "ended", 1), node("reader", "researcher", "ended", 2), node("parser", "reader", "idle", 3), node("writer", R, "running", 4), node("reviewer", "writer", "ended", 5), node("tester", R, "idle", 6)]),
  allDone: tree(7, [node("researcher", R, "ended", 1), node("reader", "researcher", "ended", 2), node("parser", "reader", "idle", 3), node("writer", R, "ended", 4), node("reviewer", "writer", "ended", 5), node("tester", R, "idle", 6)]),
  waits: tree(9, [
    withLiveness(node("builder", R, "waiting", 1), wait("background_command", "command cargo test -p chariox-kernel", 12)),
    withLiveness(node("timerer", R, "waiting", 2), wait("timer", "timer check review", 1, T0 + 30 * 60_000)),
    withLiveness(node("lead", R, "waiting", 3), wait("source", "sub-agent builder", 7)),
    withLiveness(node("asker", R, "waiting", 4, true), wait("card", "your answer on 'Value for the Vault'", 5)),
    withLiveness(node("replier", R, "waiting", 5), wait("source", "agent orch15", 2)),
    withLiveness(node("hung", R, "running", 6), { stalled: true, last_activity_at_ms: T0 - 90 * 60_000 }),
    node("rester", R, "idle", 7),
  ]),
  dropped: tree(10, []),
}

async function run(cols, port, evidence) {
  const dir = mkdtempSync(path.join(os.tmpdir(), "subtui-drill-"))
  const home = mkdtempSync(path.join(os.tmpdir(), "subtui-home-"))
  const out = path.join(evidence, `cols${cols}`)
  mkdirSync(out, { recursive: true })
  const kernel = spawn("node", [path.join(here, "sub-agents-fixture-kernel.mjs"), String(port), dir], { stdio: "ignore" })
  const session = `subtui-${cols}`
  const setTree = name => writeFileSync(path.join(dir, "tree.json"), JSON.stringify(trees[name]))
  const screen = () => tmux("capture-pane", "-p", "-t", session).split("\n").map(line => line.trimEnd())
  const waitFor = async (test, label) => {
    for (let attempt = 0; attempt < 60; attempt += 1) {
      const lines = screen()
      if (test(lines.join("\n"), area(lines.join("\n")))) return lines.join("\n")
      await sleep(250)
    }
    throw new Error(`timed out: ${label}\n${screen().join("\n")}`)
  }
  // The agents' side of the screen on one line: at narrow widths the stripe copy wraps, and the view sits on the right.
  const area = text => text.split("\n").map(line => line.slice(0, cols - (cols >= 110 ? 36 : 32))).join(" ").replace(/\s+/g, " ")
  // The focused panel is the one drawn with the active border colour (the theme's primary), read from the ANSI frame.
  const focusedPanel = () => {
    const rows = tmux("capture-pane", "-p", "-e", "-t", session).split("\n")
    for (const row of rows) {
      const plain = row.replace(/\x1b\[[0-9;]*m/g, "")
      const name = plain.match(/││\s*(\w+)\s+(?:running|waiting|ended|idle)\s*││/)?.[1]
      if (name && /\x1b\[38;2;250;178;131m[│┌└]/.test(row)) return name
    }
    return null
  }
  const waitFocus = async (name) => { for (let attempt = 0; attempt < 40; attempt += 1) { if (focusedPanel() === name) return true; await sleep(250) } return false }
  let step = 0
  const shot = async (name, test) => {
    const text = await waitFor(test, name)
    step += 1
    const file = `${String(step).padStart(2, "0")}-${name}`
    writeFileSync(path.join(out, `${file}.txt`), `${text}\n`)
    writeFileSync(path.join(out, `${file}.ansi`), tmux("capture-pane", "-p", "-e", "-t", session))
    return text
  }
  const keys = (...names) => tmux("send-keys", "-t", session, ...names)
  const results = []
  const check = (name, ok, detail = "") => { results.push({ name, ok, detail }); assert.ok(ok, `${name} ${detail}`) }
  try {
    await sleep(500)
    tmux("new-session", "-d", "-s", session, "-x", String(cols), "-y", "34", `env CHARIOX_HOME=${home} bun ${path.join(here, "..", "dist", "index.js")} --kernel-url ws://127.0.0.1:${port} --session room1`)
    await shot("attached-no-sub-agents", text => /Write your next prompt here/.test(text))
    check("no stripe without sub-agents", !/Agents \d/.test(screen().join("\n")))

    setTree("one")
    const one = await shot("one-agent", (text, flat) => flat.includes(STRIPE_EXPECTATIONS.one))
    check("one agent reads singular", area(one).includes(`Agents ${STRIPE_EXPECTATIONS.one}`))

    setTree("six")
    const six = await shot("six-agents-three-depths", (text, flat) => flat.includes(STRIPE_EXPECTATIONS.six))
    check("six agents plain count", area(six).includes(`Agents ${STRIPE_EXPECTATIONS.six}`))

    keys("F7")
    const card = await shot("card-six", text => /researcher/.test(text) && /parser/.test(text))
    const rows = card.split("\n")
    const col = name => rows.find(line => line.includes(name))?.indexOf(name) ?? -1
    check("card nests sub-sub-agents at every depth", col("researcher") < col("reader") && col("reader") < col("parser") && col("writer") < col("reviewer"), `${col("researcher")} ${col("reader")} ${col("parser")}`)
    check("card words", rows.filter(line => /\brunning\b/.test(line)).length >= 6)
    check("card has no title, hint or error text", !/Esc|error|failed|Sub-agents/i.test(card.split("\n").slice(-34).filter(line => line.includes("researcher") || line.includes("reader")).join("\n")))

    keys("Left")
    const collapsed = await shot("card-collapsed-researcher", text => !/\breader\b/.test(text.replace("researcher", "")))
    check("Left collapses the row's descendants", !/\bparser\b/.test(collapsed))
    keys("Right")
    await waitFor(text => /parser/.test(text), "expanded again")

    keys("Down")
    keys("Enter")
    const view = await shot("view-opened-focus-reader", text => /Sub-agents 6/.test(text))
    check("a row opens the closed view", /Sub-agents 6/.test(view) && !/\bparser\s+running\s*\n.*\n.*Esc/.test(view))
    check("the prompt stays on the room agent", /Write your next prompt here/.test(view))

    check("the row's panel is focused", await waitFocus("reader"), `focus ${focusedPanel()}`)
    keys("C-Down")
    check("Ctrl+Down moves the focus to the next panel", await waitFocus("parser"), `focus ${focusedPanel()}`)
    await shot("view-focus-moved-parser", () => true)
    keys("hello")
    const typed = await shot("prompt-still-types", text => /hello/.test(text))
    check("typing still reaches the room agent's prompt", /hello/.test(typed))
    keys("C-u")
    keys("C-Up")
    check("Ctrl+Up moves it back to reader", await waitFocus("reader"), `focus ${focusedPanel()}`)

    setTree("mixed")
    const mixed = await shot("mixed-needs-you-waiting-done", (text, flat) => flat.includes(STRIPE_EXPECTATIONS.mixed))
    check("needs you leads", area(mixed).includes(`Agents ${STRIPE_EXPECTATIONS.mixed}`))
    check("panels say waiting while a decision is held", /reader\s+waiting/.test(mixed) && !/reader\s+needs you/.test(mixed))
    check("no decision card in the view", !/\[|Approve|Deny|Allow/.test(mixed.split("\n").filter(line => /reader|parser|writer/.test(line)).join("\n")))

    keys("F7")
    const card2 = await shot("card-mixed", text => /reader\s+needs you/.test(text))
    check("card: per-row needs you from the node flag only", /reader\s+needs you/.test(card2) && /parser\s+waiting/.test(card2), "")
    keys("Escape")
    await waitFor(text => !/reader\s+needs you/.test(text), "card closed")

    setTree("readerDone")
    const done = await shot("node-finished-while-focused", text => /reader\s+ended/.test(text))
    check("a finished node keeps its panel, the view and the focus on it", /Sub-agents 6/.test(done) && /reader\s+ended/.test(done) && focusedPanel() === "reader", `focus ${focusedPanel()}`)

    setTree("lastLive")
    await shot("last-live-writer", (text, flat) => flat.includes(STRIPE_EXPECTATIONS.lastLive))
    setTree("allDone")
    const ended = await shot("last-sub-agent-ended-view-closed", (text, flat) => flat.includes(STRIPE_EXPECTATIONS.allDone) && !/Sub-agents 6/.test(text))
    check("the view closes with the last live sub-agent; the room stays on its agents, no blank view", /Write your next prompt here/.test(ended) && !/Sub-agents \d/.test(ended))
    keys("F7")
    await shot("card-all-done", text => /researcher/.test(text))
    keys("Enter")
    const afterRow = await shot("row-with-none-live-only-closes-card", (text, flat) => !/researcher\s+ended/.test(text) && flat.includes(STRIPE_EXPECTATIONS.allDone))
    check("a row with none live opens no view", !/Sub-agents \d/.test(afterRow))

    setTree("waits")
    await waitFor(text => /Agents/.test(text), "waits tree")
    keys("F7")
    const waits = await shot("card-waits", text => /builder/.test(text) && /rester/.test(text))
    const rowOf = name => waits.split("\n").find(line => line.includes(name)) ?? ""
    check("W1 a command names itself and its age", /builder.*waiting: cargo test -p chariox-kernel \(12 min\)/.test(rowOf("builder")), rowOf("builder"))
    check("W2 a timer names its label and due time", /timerer.*waiting: timer 'check review' \(due \d\d:\d\d\)/.test(rowOf("timerer")), rowOf("timerer"))
    check("W3 a sub-agent", /lead.*waiting: sub-agent builder \(7 min\)/.test(rowOf("lead")), rowOf("lead"))
    check("W4 a card names its title", /asker.*waiting: your answer on '\S.*(?:5 min|…)/.test(rowOf("asker")), rowOf("asker"))
    check("W5 a reply from an agent", /replier.*waiting: reply from orch15 \(2 min\)/.test(rowOf("replier")), rowOf("replier"))
    check("W6 a stalled turn", /hung.*stalled: no provider activity for 1 h 30 min/.test(rowOf("hung")), rowOf("hung"))
    check("W7 idle reads idle", /rester\s+idle\s*$/.test(rowOf("rester").trimEnd().replace(/[│ ]+$/, "")), rowOf("rester"))
    keys("Escape")
    await waitFor(text => !/rester\s+idle/.test(text.split("\n").slice(0, 28).join("\n")) || true, "card closed")

    setTree("dropped")
    const gone = await shot("parent-task-ended-stripe-gone", (text, flat) => !/Agents \d/.test(flat))
    check("no sub-agents, no stripe", !/Agents \d/.test(gone))
    writeFileSync(path.join(out, "results.json"), JSON.stringify({ cols, checks: results }, null, 2))
    return results
  } finally {
    writeFileSync(path.join(out, "results.json"), JSON.stringify({ cols, checks: results }, null, 2))
    try { tmux("kill-session", "-t", session) } catch {}
    kernel.kill("SIGTERM")
    rmSync(dir, { recursive: true, force: true }); rmSync(home, { recursive: true, force: true })
  }
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const evidence = path.resolve(process.argv[2] ?? "")
  const widths = process.argv.slice(3).map(Number)
  assert.ok(process.argv[2], "usage: sub-agents-tui-drill.mjs <evidence-dir> [cols...]")
  mkdirSync(evidence, { recursive: true })
  let port = 47400 + Math.floor(Math.random() * 400)
  try {
    for (const cols of widths) {
      const results = await run(cols, port++, evidence)
      console.log(JSON.stringify({ cols, passed: results.length, checks: results.map(r => r.name) }))
    }
  } finally {
    try { tmux("kill-server") } catch {}
  }
}
