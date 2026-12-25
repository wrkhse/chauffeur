import { expect, test } from "bun:test"
import { Effect } from "effect"
import { type DaemonClient, DaemonError } from "../src/daemon.js"
import { installPermission } from "../src/permission.js"
import type { HostEffect, Signal } from "../src/protocol.js"
import { fakeHost, Hooks, install, noRulebooks, noSkills, shippedTexts } from "./support.js"

const sessionID = "ses_permission"

type Evaluation = { sessionID: string; action: string; resources: string[]; effect: string; message?: string }

function permissionHost(hooks: Hooks) {
  return fakeHost({
    location: { project: { canonical: "/projects/chauffeur" } },
    permission: { hook: hooks.register },
    tool: { hook: hooks.register },
    session: {
      context: () => Effect.succeed([
        { type: "user", text: "Fix the failing test", metadata: {} },
        { type: "user", text: "CI failed", metadata: { sourcefed: { kind: "ci" } } },
      ]),
    },
  })
}

function replying(sent: Signal[], effects: ReadonlyArray<HostEffect>): DaemonClient {
  return { skills: noSkills, rulebooks: noRulebooks, texts: shippedTexts, signal: (value) => Effect.sync(() => {
    sent.push(value)

    return effects
  }) }
}

async function evaluate(daemon: DaemonClient, event: Evaluation): Promise<Evaluation> {
  const hooks = new Hooks()
  const plugin = await install(installPermission, permissionHost(hooks), daemon)

  await hooks.emit("evaluate", event)
  await plugin.close()

  return event
}

test("the engine's decision answers the request, with resolved paths and only the user's words", async () => {
  const sent: Signal[] = []

  const event = await evaluate(
    replying(sent, [{ type: "permission", agent_id: sessionID, decision: "allow", message: "Serves the task." }]),
    { sessionID, action: "edit", resources: ["src/index.ts"], effect: "ask" },
  )

  expect(event).toMatchObject({ effect: "allow", message: "Serves the task." })
  expect(sent[0]?.kind).toMatchObject({
    type: "permission_request",
    resources: [{ requested: "src/index.ts", resolved: "/projects/chauffeur/src/index.ts" }],
    user_requests: ["Fix the failing test"],
    host_decision: "ask",
  })
})

test("the agent's reason is the host's message, else what it said just before the call", async () => {
  const hooks = new Hooks()
  const sent: Signal[] = []

  const host = fakeHost({
    location: { project: { canonical: "/projects/chauffeur" } },
    permission: { hook: hooks.register },
    tool: { hook: hooks.register },
    session: {
      context: () => Effect.succeed([
        { type: "user", text: "Compare with main", metadata: {} },
        { type: "assistant", content: [{ type: "reasoning", text: "hmm" }, { type: "text", text: "I will read the main worktree for the reference implementation." }] },
      ]),
    },
  })

  const plugin = await install(installPermission, host, replying(sent, []))

  await hooks.emit("evaluate", { sessionID, action: "external_directory", resources: ["/projects/main/*"], effect: "ask" })
  await hooks.emit("evaluate", { sessionID, action: "external_directory", resources: ["/projects/main/*"], effect: "ask", message: "Read outside the project" })
  await plugin.close()

  expect(sent.map((entry) => entry.kind)).toMatchObject([
    { request: "I will read the main worktree for the reference implementation.", workspace: "/projects/chauffeur" },
    { request: "Read outside the project" },
  ])
})

test("a shell request carries the call it comes from, matched by its ID", async () => {
  const hooks = new Hooks()
  const sent: Signal[] = []
  const plugin = await install(installPermission, permissionHost(hooks), replying(sent, []))
  const ask = (id: string, action = "shell") => hooks.emit("evaluate", { sessionID, action, resources: ["ls"], effect: "ask", source: { type: "tool", messageID: "msg", id } })

  await hooks.emit("execute.before", { tool: "shell", id: "call_1", input: { command: "H=$(mktemp -d); ls", workdir: "/tmp/run" } })
  await hooks.emit("execute.before", { tool: "shell", id: "call_2", input: { command: "ls" } })
  await hooks.emit("execute.before", { tool: "shell", id: "call_3", input: { command: "x".repeat(16_385) } })
  await hooks.emit("execute.before", { tool: "read", id: "call_4", input: { path: "a.ts" } })

  for (const id of ["call_1", "call_2", "call_3", "call_4"]) await ask(id)

  await ask("call_1", "external_directory")
  await plugin.close()

  expect(sent.map(({ kind }) => kind.type === "permission_request" ? kind.call : null)).toEqual([
    { command: "H=$(mktemp -d); ls", workdir: "/tmp/run" },
    { command: "ls", workdir: "" },
    undefined,
    undefined,
    undefined,
  ])
})

test("a host denial stands without asking the engine", async () => {
  const sent: Signal[] = []
  const denied = await evaluate(replying(sent, []), { sessionID, action: "shell", resources: ["rm -rf /"], effect: "deny" })

  expect(denied.effect).toBe("deny")
  expect(sent).toHaveLength(0)
})

test("a host allow is reported as one, and stands unless the engine vetoes it", async () => {
  const sent: Signal[] = []
  const kept = await evaluate(replying(sent, []), { sessionID, action: "edit", resources: ["src/index.ts"], effect: "allow" })

  const vetoed = await evaluate(
    replying(sent, [{ type: "permission", agent_id: sessionID, decision: "deny", message: "Irreversible." }]),
    { sessionID, action: "shell", resources: ["git push --force origin main"], effect: "allow" },
  )

  expect(kept).toEqual({ sessionID, action: "edit", resources: ["src/index.ts"], effect: "allow" })
  expect(vetoed).toMatchObject({ effect: "deny", message: "Irreversible." })
  expect(sent.map((value) => value.kind)).toEqual([
    expect.objectContaining({ host_decision: "allow" }),
    expect.objectContaining({ host_decision: "allow" }),
  ])
})

test("a judgment that arrives late still answers, rather than asking", async () => {
  // One engine thread serves every signal, so a permission request waits
  // behind the judgments already under way. A queued answer is still an
  // answer: only a call that exceeds the budget becomes an ask.
  const approval: ReadonlyArray<HostEffect> = [
    { type: "permission", agent_id: sessionID, decision: "allow", message: "Serves the task." },
  ]

  const queued: DaemonClient = { ...replying([], []), signal: () => Effect.as(Effect.sleep("2500 millis"), approval) }

  const event = await evaluate(queued, {
    sessionID, action: "shell", resources: ["cargo test"], effect: "ask",
  })

  expect(event).toMatchObject({ effect: "allow", message: "Serves the task." })
})

test("an engine failure or an oversized request keeps asking", async () => {
  const failed = await evaluate(
    { skills: noSkills, rulebooks: noRulebooks, texts: shippedTexts, signal: () => Effect.fail(new DaemonError({ message: "daemon down" })) },
    { sessionID, action: "shell", resources: ["ls"], effect: "ask" },
  )

  const oversized = await evaluate(replying([], []), {
    sessionID, action: "edit", resources: Array.from({ length: 33 }, (_, index) => `file-${index}.ts`), effect: "ask",
  })

  expect(failed).toMatchObject({ effect: "ask", message: expect.stringContaining("daemon down") })
  expect(oversized).toMatchObject({ effect: "ask", message: "Chauffeur could not evaluate this request: more than 32 resources" })
})

test("a failure keeps a host allow rather than asking the user", async () => {
  const event = await evaluate(
    { skills: noSkills, rulebooks: noRulebooks, texts: shippedTexts, signal: () => Effect.fail(new DaemonError({ message: "daemon down" })) },
    { sessionID, action: "question", resources: ["*"], effect: "allow" },
  )

  expect(event.effect).toBe("allow")
})

test("a daemon mid-restart is retried before the request falls back", async () => {
  let attempts = 0

  const approval: ReadonlyArray<HostEffect> = [
    { type: "permission", agent_id: sessionID, decision: "allow", message: "Serves the task." },
  ]

  const restarting: DaemonClient = {
    ...replying([], []),
    signal: () => Effect.suspend(() => {
      attempts += 1

      return attempts < 3
        ? Effect.fail(new DaemonError({ message: "chauffeur daemon unreachable: Error: connect ECONNREFUSED" }))
        : Effect.succeed(approval)
    }),
  }

  const event = await evaluate(restarting, { sessionID, action: "shell", resources: ["cargo test"], effect: "ask" })

  expect(attempts).toBe(3)
  expect(event).toMatchObject({ effect: "allow", message: "Serves the task." })
})

test("another session's permission decision cannot approve this request", async () => {
  const event = await evaluate(
    replying([], [{ type: "permission", agent_id: "ses_other", decision: "allow", message: null }]),
    { sessionID, action: "edit", resources: ["src/index.ts"], effect: "ask" },
  )

  expect(event.effect).toBe("ask")
})

test("a long command reaches the backstop whole, including a dangerous suffix", async () => {
  const sent: Signal[] = []
  const command = `printf '%s' '${"x".repeat(600)}'; rm -rf /`

  await evaluate(replying(sent, []), { sessionID, action: "shell", resources: [command], effect: "allow" })

  expect(sent[0]?.kind).toMatchObject({ resources: [{ requested: command, resolved: command }] })
})

test("a shell command carrying a heredoc prompt is judged whole", async () => {
  const sent: Signal[] = []
  const command = `opencode run --auto "$(cat <<'EOF'\n${"Deep dive. ".repeat(450)}\nEOF\n)"`
  const event = await evaluate(replying(sent, []), { sessionID, action: "shell", resources: [command], effect: "allow" })

  expect(event.effect).toBe("allow")
  expect(sent[0]?.kind).toMatchObject({ resources: [{ requested: command, resolved: command }] })
})

test("a resource larger than the engine's byte bound is never clipped and leaves the host's decision", async () => {
  const sent: Signal[] = []
  const command = `echo '${"é".repeat(8_200)}'`
  const asked = await evaluate(replying(sent, []), { sessionID, action: "shell", resources: [command], effect: "ask" })
  const allowed = await evaluate(replying(sent, []), { sessionID, action: "shell", resources: [command], effect: "allow" })

  expect(sent).toHaveLength(0)
  expect(asked.effect).toBe("ask")
  expect(asked.message).toContain("exceeds 16384 bytes")
  expect(allowed.effect).toBe("allow")
})

test("a stalled history lookup cannot hang permission evaluation forever", async () => {
  const hooks = new Hooks()

  const host = fakeHost({
    location: { project: { canonical: "/projects/chauffeur" } },
    permission: { hook: hooks.register },
    tool: { hook: hooks.register },
    session: { context: () => Effect.never },
  })

  const plugin = await install(installPermission, host, replying([], []))
  const event = { sessionID, action: "edit", resources: ["src/index.ts"], effect: "ask" }

  try {
    await hooks.emit("evaluate", event)
    expect(event.effect).toBe("ask")
  } finally {
    await plugin.close()
  }
}, 8_000)
