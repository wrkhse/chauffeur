import { expect, test } from "bun:test"
import { Effect } from "effect"
import { installSkillAccess } from "../src/load-skill.js"
import { fakeHost, install, noDaemon } from "./support.js"

type Agent = { id: string; permissions: Array<{ action: string; resource: string; effect: string }> }

type Editor = { list: () => Agent[]; update: (id: string, edit: (agent: Agent) => void) => void }

test("skill access registers the direct tool and ordered rules for existing agents", async () => {
  const agents: Agent[] = [{ id: "one", permissions: [] }, { id: "two", permissions: [] }]
  const names: string[] = []

  const host = fakeHost({
    agent: { transform: (transform: (editor: Editor) => void) => Effect.sync(() => {
      transform({ list: () => agents, update: (id, edit) => {
        const agent = agents.find((item) => item.id === id)

        if (agent) edit(agent)
      } })

      return { dispose: Effect.void }
    }) },
    tool: { transform: (transform: (editor: { add: (tool: { name: string }) => void }) => void) => Effect.sync(() => {
      transform({ add: (tool) => { names.push(tool.name) } })

      return { dispose: Effect.void }
    }) },
  })

  const plugin = await install(installSkillAccess({}), host, noDaemon)

  try {
    expect(names).toEqual(["load_skill"])
    expect(agents.map((agent) => agent.permissions)).toEqual(agents.map(() => [
      { action: "skill", resource: "*", effect: "deny" },
      { action: "skill", resource: "*:*", effect: "allow" },
    ]))
  } finally {
    await plugin.close()
  }
})

test("keeping host skills skips the loader and permission transforms", async () => {
  const host = fakeHost({})

  for (const env of [{ CHAUFFEUR_HOST_SKILLS: "keep" }, { CHAUFFEUR_DISABLE: "skill-exposure" }]) {
    const plugin = await install(installSkillAccess(env), host, noDaemon)

    await plugin.close()
  }
})
