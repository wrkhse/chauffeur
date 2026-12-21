import { constants } from "node:fs"
import { open, opendir, realpath } from "node:fs/promises"
import path from "node:path"
import { Effect, Schema, type Scope } from "effect"
import { Host } from "./host.js"
import { hostLoadsSkills, LOAD_SKILL_TOOL, renderSkill } from "./skills.js"
import type { ToolEditor } from "@opencode/plugin/effect/tool"

type Skill = { readonly id: string; readonly name: string; readonly description?: string | undefined; readonly path: string; readonly content: string }

type Input = { readonly id?: string | undefined; readonly query?: string | undefined; readonly file?: string | undefined }

type CallContext = Parameters<Parameters<ToolEditor["add"]>[0]["execute"]>[1]

const MAX_BYTES = 65_536

const MAX_FILES = 10

const MAX_ENTRIES = 500

const MAX_MATCHES = 8

class LoadSkillError extends Schema.TaggedError<LoadSkillError>()("Tool.Error", { message: Schema.String }) {}

/** Keep MCP skills reachable while hiding local skills from the host catalog. */
export const installSkillAccess = (env: Record<string, string | undefined> = process.env): Effect.Effect<void, never, Host | Scope.Scope> => Effect.gen(function* () {
  if (hostLoadsSkills(env)) return

  const host = yield* Host

  yield* host.agent.transform((editor) => {
    for (const agent of editor.list()) {
      editor.update(agent.id, (info) => {
        info.permissions.push(
          { action: "skill", resource: "*", effect: "deny" },
          { action: "skill", resource: "*:*", effect: "allow" },
        )
      })
    }
  })
  yield* installLoadSkill
})

/** Search the host catalog or read a listed skill and its files. */
export function loadSkill(skills: ReadonlyArray<Skill>, input: Input): Effect.Effect<string, Error> {
  return Effect.tryPromise({
    try: () => answer(skills, input),
    catch: (error) => error instanceof Error ? error : new Error(String(error)),
  })
}

async function answer(skills: ReadonlyArray<Skill>, input: Input): Promise<string> {
  if ((!input.id === !input.query) || (input.file !== undefined && !input.id)) {
    throw new Error("Provide exactly one of id or query; file requires id.")
  }

  if (input.query) return matches(skills, input.query)

  const skill = skills.find((item) => item.id === input.id)

  if (!skill) {
    throw new Error(`Unknown skill ${input.id}. Similar IDs: ${matches(skills, input.id ?? "")}.`)
  }

  if (skill.path.startsWith("skill://")) {
    if (input.file !== undefined || !skill.content) throw new Error("This virtual skill requires the host skill resolver.")

    return renderSkill(skill.id, skill.path, skill.content)
  }

  const directory = path.dirname(skill.path)

  if (input.file !== undefined) return readText(directory, input.file)

  const content = skill.content || await readText(directory, path.basename(skill.path))
  const files = await listFiles(directory)

  return `${renderSkill(skill.id, skill.path, content)}\n\n<skill_files>\n${files.map((file) => `<file>${file}</file>`).join("\n")}\n</skill_files>`
}

function matches(skills: ReadonlyArray<Skill>, query: string): string {
  const words = new Set(query.toLowerCase().match(/[a-z0-9]+/g) ?? [])

  const score = (skill: Skill) => {
    const text = `${skill.id} ${skill.name} ${skill.description ?? ""}`.toLowerCase()

    return [...words].filter((word) => text.includes(word)).length
  }

  return skills.map((skill, index) => ({ skill, index, score: score(skill) }))
    .sort((a, b) => b.score - a.score || a.index - b.index)
    .slice(0, MAX_MATCHES)
    .map(({ skill }) => `${skill.id}: ${(skill.description ?? "").replace(/\s+/g, " ").slice(0, 240)}`)
    .join("\n") || "(none)"
}

async function readText(directory: string, file: string): Promise<string> {
  if (path.isAbsolute(file) || file.split(/[\\/]/).includes("..")) throw new Error("File must be a relative path inside the skill directory.")

  const root = await realpath(directory)
  const target = await realpath(path.join(root, file))
  const relative = path.relative(root, target)

  if (!relative || relative.startsWith(`..${path.sep}`) || relative === ".." || path.isAbsolute(relative)) {
    throw new Error("File escapes the skill directory.")
  }

  const handle = await open(target, constants.O_RDONLY | constants.O_NOFOLLOW)

  try {
    const info = await handle.stat()

    if (!info.isFile() || info.size > MAX_BYTES) throw new Error("File must be a regular text file within the size limit.")

    const bytes = Buffer.alloc(MAX_BYTES + 1)
    const { bytesRead } = await handle.read(bytes, 0, bytes.length, 0)

    if (bytesRead > MAX_BYTES || bytes.subarray(0, bytesRead).includes(0)) throw new Error("File must be text within the size limit.")

    return new TextDecoder("utf-8", { fatal: true }).decode(bytes.subarray(0, bytesRead))
  } finally {
    await handle.close()
  }
}

async function listFiles(root: string): Promise<string[]> {
  const pending = [""]
  const files: string[] = []
  let visited = 0

  while (pending.length && files.length < MAX_FILES && visited < MAX_ENTRIES) {
    const directory = pending.shift()

    if (directory === undefined) break

    const entries = await opendir(path.join(root, directory))

    for await (const entry of entries) {
      visited += 1
      const relative = path.join(directory, entry.name)

      if (entry.isDirectory()) pending.push(relative)
      else if (entry.isFile() && entry.name !== "SKILL.md") files.push(relative)

      if (files.length >= MAX_FILES || visited >= MAX_ENTRIES) break
    }
  }

  return files.sort()
}

/** Install the direct tool; the caller owns the host-skills gate. */
export const installLoadSkill: Effect.Effect<void, never, Host | Scope.Scope> = Effect.gen(function* () {
  const host = yield* Host

  yield* host.tool.transform((editor) => {
    editor.add({
      name: LOAD_SKILL_TOOL,
      description: "Load any skill by id, including MCP skills using server:name ids. Search with query, or open a relative skill file with id and file.",
      input: Schema.Struct({ id: Schema.optional(Schema.String), query: Schema.optional(Schema.String), file: Schema.optional(Schema.String) }),
      options: { codemode: false },
      execute: (input, context) => Effect.gen(function* () {
        const { data } = yield* host.skill.list().pipe(
          Effect.mapError((error) => new LoadSkillError({ message: `Unable to list skills: ${String(error)}` })),
        )

        const skill = data.find((item) => item.id === input.id)

        if (input.id && !input.query && (!skill || skill.path.startsWith("skill://"))) {
          return yield* delegated(input, context).pipe(
            Effect.mapError((error) => new LoadSkillError({ message: `${error.message}. Similar IDs: ${matches(data, input.id ?? "")}` })),
          )
        }

        const content = yield* loadSkill(data, input).pipe(Effect.mapError((error) => new LoadSkillError({ message: error.message })))

        return { content }
      }),
    })
  })
})

const DelegatedOutput = Schema.Struct({ directory: Schema.String, content: Schema.String })

function delegated(input: Input, context: CallContext) {
  return Effect.gen(function* () {
    const result = yield* context.tool.call("skill", { id: input.id })

    const output = yield* Schema.decodeUnknownEffect(DelegatedOutput)(result.output).pipe(
      Effect.mapError(() => new LoadSkillError({ message: "The host skill tool returned an invalid result." })),
    )

    if (input.file === undefined) return { content: output.content }

    if (path.isAbsolute(input.file) || input.file.split(/[\\/]/).includes("..")) return yield* new LoadSkillError({ message: "File must be a relative path inside the skill directory." })

    if (!output.directory.startsWith("skill://")) {
      const content = yield* Effect.tryPromise({
        try: () => readText(output.directory, input.file ?? ""),
        catch: (error) => new LoadSkillError({ message: String(error) }),
      })

      return { content }
    }

    const read = yield* context.tool.call("read", { path: `${output.directory}/${input.file}` })

    const text = yield* Schema.decodeUnknownEffect(Schema.Struct({ type: Schema.Literal("text"), content: Schema.String }))(read.output).pipe(
      Effect.mapError(() => new LoadSkillError({ message: "Skill file must be text." })),
    )

    return { content: text.content }
  })
}
