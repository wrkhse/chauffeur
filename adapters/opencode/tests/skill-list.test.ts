import { expect, test } from "bun:test"
import { type Plugin, Skill } from "@opencode/plugin/effect"
import { Effect, Schema } from "effect"
import { hideSkillList } from "../src/skills.js"
import { fakeHost, install, noDaemon } from "./support.js"

type Editor = Parameters<Parameters<Plugin.Context["skill"]["transform"]>[0]>[0]

test("the host's skill list leaves out every skill, which its skill tool still loads", async () => {
  const catalog = new Map(["deploy", "vitest"].map((id) => [id, Schema.decodeUnknownSync(Skill.Info)({ id, name: id, content: `Use ${id}.`, path: `/skills/${id}/SKILL.md` })]))

  const editor = {
    get: (id: string) => catalog.get(id),
    add: (skill: Skill.Info) => { catalog.set(String(skill.id), skill) },
    list: () => [...catalog.values()],
    remove: (id: string) => { catalog.delete(id) },
    update: (id: string, edit: (info: Skill.Info) => void) => {
      const skill = catalog.get(id)

      if (skill) edit(skill)
    },
  }

  const host = fakeHost({ skill: {
    transform: (transform: (editor: Editor) => void) => Effect.sync(() => {
      transform(editor)

      return { dispose: Effect.void }
    }),
  } })

  const plugin = await install(hideSkillList, host, noDaemon)

  try {
    expect([...catalog.values()].map((skill) => [String(skill.id), skill.autoinvoke])).toEqual([["deploy", false], ["vitest", false]])
  } finally {
    await plugin.close()
  }
})
