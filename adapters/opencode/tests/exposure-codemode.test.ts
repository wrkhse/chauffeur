import { expect, test } from "bun:test"
import { Effect } from "effect"
import type { DaemonClient } from "../src/daemon.js"
import { installExposure } from "../src/exposure.js"
import type { Signal } from "../src/protocol.js"
import { fakeHost, Hooks, install, noRulebooks, noSkills, sessionID, shippedTexts } from "./support.js"

test("both hints use the session's agent and session permissions, not the registry", async () => {
  const hooks = new Hooks()
  const sent: Signal[] = []

  const tools = [
    { id: "browser_open", description: "Open" },
    { id: "browser_type", description: "Type", options: { permission: "browser_write" } },
    { id: "skill_get", description: "Skill" },
    { id: "websearch", description: "Web" },
  ]

  const host = fakeHost({
    session: {
      hook: hooks.register,
      context: () => Effect.succeed([]),
      get: () => Effect.succeed({ agent: "plan", permissions: [{ action: "browser_write", resource: "*", effect: "deny" }], location: { directory: "/" } }),
    },
    agent: { list: () => Effect.succeed({ data: [{ id: "plan", permissions: [{ action: "skill_*", resource: "*", effect: "deny" }] }] }) },
    storage: { get: () => Effect.succeed([]), set: () => Effect.void },
    skill: { list: () => Effect.succeed({ data: [] }) },
    tool: { list: () => Effect.succeed(tools) },
  })

  const daemon: DaemonClient = { skills: noSkills, rulebooks: noRulebooks, texts: shippedTexts, signal: (value) => Effect.sync(() => {
    sent.push(value)

    return []
  }) }

  const plugin = await install(installExposure(), host, daemon)
  const prompt = () => hooks.emit("prompt", { sessionID: "ses_a", prompt: { text: "browser" } })

  await prompt()
  expect(sent.at(-1)?.kind).toMatchObject({ code_mode: [] })
  await hooks.emit("context", { sessionID: "ses_a", agent: "plan", tools: { execute: {} } })
  await prompt()

  const hint = [{ name: "browser", size: 1, tools: [{ id: "browser_open", description: "Open", bytes: 0 }] }]

  expect(sent.at(-1)?.kind).toMatchObject({ code_mode: hint })
  expect(await Effect.runPromise(plugin.value.codeMode(sessionID("ses_a"), "browser"))).toEqual(hint)
  expect(await Effect.runPromise(plugin.value.codeMode(sessionID("ses_other"), "browser"))).toEqual([])
  await hooks.emit("context", { sessionID: "ses_a", agent: "build", tools: { execute: {} } })
  expect(await Effect.runPromise(plugin.value.codeMode(sessionID("ses_a"), "browser"))).toEqual([])
  await hooks.emit("context", { sessionID: "ses_a", agent: "plan", tools: { read: {} } })
  expect(await Effect.runPromise(plugin.value.codeMode(sessionID("ses_a"), "browser"))).toEqual([])
  await plugin.close()
})
