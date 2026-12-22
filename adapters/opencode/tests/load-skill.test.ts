import { expect, test } from "bun:test"
import { mkdtemp, mkdir, rm, symlink, writeFile } from "node:fs/promises"
import path from "node:path"
import { Effect } from "effect"
import { installLoadSkill, loadSkill } from "../src/load-skill.js"
import { fakeHost, install, noDaemon } from "./support.js"

type Registered = {
  readonly name: string
  readonly options?: { readonly codemode?: boolean }
  readonly execute: (input: { readonly query?: string; readonly id?: string; readonly file?: string }, context: { readonly tool: { readonly call: (name: string, input: { readonly id?: string; readonly path?: string }) => Effect.Effect<{ readonly output?: unknown; readonly content?: string }, Error> } }) => Effect.Effect<{ readonly content: string }, unknown>
}

test("registers a direct tool which searches the host catalog", async () => {
  const tools: Registered[] = []

  const host = fakeHost({
    skill: { list: () => Effect.succeed({ data: [{ id: "review", name: "review", description: "Review code", path: "/skills/review/SKILL.md", content: "Review carefully." }] }) },
    tool: { transform: (callback: (editor: { add: (tool: Registered) => void }) => void) => Effect.sync(() => {
      callback({ add: (tool) => { tools.push(tool) } })

      return { dispose: Effect.void }
    }) },
  })

  const plugin = await install(installLoadSkill, host, noDaemon)

  try {
    const tool = tools[0]

    expect(tool).toMatchObject({ name: "load_skill", options: { codemode: false } })

    if (!tool) throw new Error("Tool was not registered")

    expect((await Effect.runPromise(tool.execute({ query: "review" }, { tool: { call: () => Effect.fail(new Error("unexpected nested call")) } }))).content).toContain("review: Review code")
  } finally {
    await plugin.close()
  }
})

test("unlisted and lazy skills use the host's nested skill call", async () => {
  const tools: Registered[] = []

  const calls: Array<{ name: string; input: unknown }> = []

  const host = fakeHost({
    skill: { list: () => Effect.succeed({ data: [
      { id: "docs:remote", name: "remote", path: "skill://docs:remote/SKILL.md", content: "" },
      { id: "docs:cached", name: "cached", path: "skill://docs:cached/SKILL.md", content: "cached" },
      { id: "opencode", name: "opencode", path: "skill://opencode/SKILL.md", content: "Built-in instructions." },
    ] }) },
    tool: { transform: (callback: (editor: { add: (tool: Registered) => void }) => void) => Effect.sync(() => {
      callback({ add: (tool) => { tools.push(tool) } })

      return { dispose: Effect.void }
    }) },
  })

  const plugin = await install(installLoadSkill, host, noDaemon)

  const tool = tools[0]

  if (!tool) throw new Error("Tool was not registered")

  const context = { tool: { call: (name: string, input: { readonly id?: string; readonly path?: string }) => Effect.sync(() => {
    calls.push({ name, input })

    return name === "read"
      ? { output: { type: "text", content: "Remote reference." } }
      : { output: { directory: "skill://docs:remote", content: "Remote instructions." }, content: "Remote instructions." }
  }) } }

  try {
    expect((await Effect.runPromise(tool.execute({ id: "docs:remote" }, context))).content).toBe("Remote instructions.")
    expect((await Effect.runPromise(tool.execute({ id: "docs:cached" }, context))).content).toBe("Remote instructions.")
    expect((await Effect.runPromise(tool.execute({ id: "docs:not-listed" }, context))).content).toBe("Remote instructions.")
    expect((await Effect.runPromise(tool.execute({ id: "opencode" }, context))).content).toContain("Built-in instructions.")
    await expect(Effect.runPromise(tool.execute({ id: "opencod" }, context))).rejects.toThrow("Unknown skill opencod. Similar IDs:")
    expect((await Effect.runPromise(tool.execute({ id: "docs:remote", file: "reference/guide.md" }, context))).content).toBe("Remote reference.")
    expect(calls).toEqual([
      { name: "skill", input: { id: "docs:remote" } },
      { name: "skill", input: { id: "docs:cached" } },
      { name: "skill", input: { id: "docs:not-listed" } },
      { name: "skill", input: { id: "docs:remote" } },
      { name: "read", input: { path: "skill://docs:remote/reference/guide.md" } },
    ])

    const denied = { tool: { call: () => Effect.fail(new Error("permission denied")) } }

    await expect(Effect.runPromise(tool.execute({ id: "docs:remot" }, denied))).rejects.toThrow("Similar IDs: docs:remote")
  } finally {
    await plugin.close()
  }
})

test("searches and loads listed skills and their bounded files", async () => {
  const root = await mkdtemp(path.join(process.cwd(), ".skill-test-"))

  try {
    await mkdir(path.join(root, "references"))
    await writeFile(path.join(root, "SKILL.md"), "Read the instructions.")
    await writeFile(path.join(root, "references", "guide.md"), "A useful guide.")
    const skills = [{ id: "review", name: "Code review", description: "Review changes", path: path.join(root, "SKILL.md"), content: "" }]

    expect(await Effect.runPromise(loadSkill(skills, { query: "review changes" }))).toContain("review: Review changes")
    const body = await Effect.runPromise(loadSkill(skills, { id: "review" }))
    expect(body).toContain("Read the instructions.")
    expect(body).toContain(`Base directory for this skill: ${root}`)
    expect(body).toContain("references/guide.md")
    expect(await Effect.runPromise(loadSkill(skills, { id: "review", file: "references/guide.md" }))).toContain("A useful guide.")
    await expect(Effect.runPromise(loadSkill(skills, { id: "revie" }))).rejects.toThrow("review")
    await expect(Effect.runPromise(loadSkill(skills, { id: "review", query: "review" }))).rejects.toThrow()
    await expect(Effect.runPromise(loadSkill(skills, { file: "guide.md" }))).rejects.toThrow()
    await expect(Effect.runPromise(loadSkill(skills, { id: "review", file: "../outside" }))).rejects.toThrow()
    await expect(Effect.runPromise(loadSkill(skills, { id: "review", file: "/etc/passwd" }))).rejects.toThrow()
    await symlink("/etc/passwd", path.join(root, "escape"))
    await expect(Effect.runPromise(loadSkill(skills, { id: "review", file: "escape" }))).rejects.toThrow()
    await writeFile(path.join(root, "binary"), Buffer.from([0, 255]))
    await expect(Effect.runPromise(loadSkill(skills, { id: "review", file: "binary" }))).rejects.toThrow()
    await writeFile(path.join(root, "large"), Buffer.alloc(70_000, 65))
    await expect(Effect.runPromise(loadSkill(skills, { id: "review", file: "large" }))).rejects.toThrow()
  } finally {
    await rm(root, { recursive: true, force: true })
  }
})

test("the local loader rejects unlisted and virtual lazy skills", async () => {
  await expect(Effect.runPromise(loadSkill([], { id: "missing" }))).rejects.toThrow("Unknown skill")
  await expect(Effect.runPromise(loadSkill([{ id: "remote", name: "remote", path: "skill://remote/SKILL.md", content: "" }], { id: "remote" }))).rejects.toThrow("resolver")
})
