import { DateTime, Duration, Effect, Fiber, Schema, type Scope, Stream } from "effect"
import { Daemon } from "./daemon.js"
import { currentContext, type HistoryMessage, Host, type SessionID } from "./host.js"
import { ref } from "./model-router.js"
import { type CachePrices, type HostEffect, type Signal, signal } from "./protocol.js"
import { Texts } from "./texts.js"

const MAX_SESSIONS = 256

/** How long one warming request may take before it counts as failed. */
const WARM_TIMEOUT: Duration.Input = "2 minutes"

/** A warming reply's cache usage, which OpenCode reports beside its text. */
const CacheUsage = Schema.Struct({ tokens: Schema.Struct({ cache: Schema.Struct({ read: Schema.Number, write: Schema.Number }) }) })

const reportsCache = Schema.is(CacheUsage)

type CacheReply = { readonly tokens?: { readonly cache?: { readonly read: number; readonly write: number } } }

/**
 * A warming request that wrote more of the cache than it read rebuilt it
 * instead of keeping it: its prompt differs from the session's own, so the
 * next one would pay the same again. A reply without cache usage is no miss.
 */
export function missedCache(reply: CacheReply): boolean {
  return reportsCache(reply) && reply.tokens.cache.read < reply.tokens.cache.write
}

/** One price tier of a model the host lists, in dollars per million tokens. */
type Cost = {
  readonly tier?: { readonly size: number } | undefined
  readonly input: number
  readonly cache: { readonly read: number; readonly write: number }
}

/**
 * Keeps an idle session's prompt cache warm. When a session the user drives
 * finishes its turn, the engine decides from the model's cache prices how
 * often to warm it and how many times; this sends each warming request,
 * OpenCode's transient `session.generate` on the session's context, and
 * stops at the session's next request of its own. Failed requests are logged
 * and the next one is still sent.
 */
export const installWarming: Effect.Effect<void, never, Host | Daemon | Texts | Scope.Scope> = Effect.gen(function* () {
  const host = yield* Host
  const daemon = yield* Daemon
  const texts = yield* Texts
  const scope = yield* Effect.scope
  const loops = new Map<string, Fiber.Fiber<void>>()
  /** Executions started per session, so a turn that ends after the next began is not warmed. */
  const executions = new Map<string, number>()

  const started = (sessionID: string) => {
    if (!executions.has(sessionID) && executions.size >= MAX_SESSIONS) executions.clear()

    executions.set(sessionID, (executions.get(sessionID) ?? 0) + 1)

    return stop(sessionID)
  }

  const stop = (sessionID: string) => {
    const loop = loops.get(sessionID)

    loops.delete(sessionID)

    // Interrupted in the background, so the session's own request never waits on it.
    return loop ? Fiber.interrupt(loop).pipe(Effect.forkIn(scope), Effect.asVoid) : Effect.void
  }

  /** A warming request that misses the cache, its prompt shaped differently by another plugin, stops warming. */
  const warm = (sessionID: SessionID, everySeconds: number, times: number) => Effect.gen(function* () {
    for (let sent = 0; sent < times; sent += 1) {
      yield* Effect.sleep(Duration.seconds(everySeconds))

      const missed = yield* host.session.generate({ sessionID, prompt: texts.current().warming.prompt }).pipe(
        Effect.timeout(WARM_TIMEOUT),
        Effect.map(missedCache),
        Effect.catch((error) => Effect.logWarning("chauffeur: a warming request failed", error).pipe(Effect.as(false))),
      )

      if (missed) return yield* Effect.logWarning("chauffeur: stopped warming a session whose warming request missed its prompt cache", { sessionID })
    }
  })

  const schedule = (sessionID: SessionID) => Effect.gen(function* () {
    const id = String(sessionID)
    const execution = executions.get(id)
    const idle = yield* idleSignal(sessionID)

    if (!idle) return

    const plan = warmPlan(yield* daemon.signal(idle), id)

    yield* stop(id)

    // A turn that began while the engine decided keeps its own cache warm.
    if (executions.get(id) !== execution) return

    if (!plan) return

    if (loops.size >= MAX_SESSIONS) yield* Effect.forEach([...loops.keys()], stop, { discard: true })

    loops.set(id, yield* warm(sessionID, plan.every, plan.times).pipe(Effect.forkIn(scope)))
  }).pipe(
    // Warming fails open: the cache expires as it would without Chauffeur.
    Effect.catch((error) => Effect.logError("chauffeur: warming unavailable", error)),
  )

  // Any request of the session's own ends its warming; a warming request is a `generate`, not a `context`.
  yield* host.session.hook("context", (event) => stop(String(event.sessionID)))

  yield* host.event.subscribe().pipe(
    Stream.runForEach((event) => {
      if (event.type === "session.execution.started") return started(event.data.sessionID)

      return event.type === "session.execution.succeeded" ? schedule(event.data.sessionID).pipe(Effect.forkIn(scope), Effect.asVoid) : Effect.void
    }),
    Effect.catch((error) => Effect.logError("chauffeur: warming events ended", error)),
    Effect.forkScoped,
  )
})

/**
 * What a finished turn left in the cache, for the engine: the session's model,
 * context size and prices. Undefined for a subagent's session, one in another
 * location, or a context without a measured reply.
 */
function idleSignal(sessionID: SessionID): Effect.Effect<Signal | undefined, unknown, Host> {
  return Effect.gen(function* () {
    const host = yield* Host
    const session = yield* host.session.get({ sessionID })

    // Only the session's own location reports it.
    if (session.parentID !== undefined || String(session.location.directory) !== String(host.location.directory)) return undefined

    const facts = contextFacts(yield* host.session.context({ sessionID }), Date.now())

    if (!facts) return undefined

    const model = session.model ?? facts.model
    const models = (yield* host.model.list()).data
    const listed = models.find((entry) => entry.providerID === model.providerID && entry.id === model.id)

    return signal(String(sessionID), {
      type: "context_idle",
      model: ref(model),
      context_tokens: facts.tokens,
      context_window: windowOf(models, ref(model)) ?? 0,
      prices: pricesAt(listed?.cost ?? [], facts.tokens),
      cache_seconds: cacheSeconds(listed, model.variant),
    })
  })
}

/** The engine's warming for session `id`, if it asked for any. */
function warmPlan(effects: ReadonlyArray<HostEffect>, id: string) {
  const warm = effects.find((effect) => effect.type === "warm" && effect.agent_id === id)

  return warm?.type === "warm" && warm.times > 0 && warm.every_seconds > 0 ? { every: warm.every_seconds, times: warm.times } : undefined
}

/**
 * The model's prices for a `tokens`-token prompt: the tier for the largest
 * context size the prompt reaches, in millionths of a dollar per million
 * tokens. All 0 for a model the host lists no prices for.
 */
export function pricesAt(cost: ReadonlyArray<Cost>, tokens: number): CachePrices {
  const tier = cost
    .filter((entry) => (entry.tier?.size ?? 0) <= tokens)
    .reduce<Cost | undefined>((best, entry) => (!best || (entry.tier?.size ?? 0) > (best.tier?.size ?? 0) ? entry : best), undefined)

  if (!tier) return { input: 0, cache_read: 0, cache_write: 0 }

  const micros = (dollars: number) => Math.max(0, Math.round(dollars * 1_000_000))

  return { input: micros(tier.input), cache_read: micros(tier.cache.read), cache_write: micros(tier.cache.write) }
}

/** Where a listed model carries the user's prompt-cache settings. */
export type CacheSettings = { readonly settings?: unknown; readonly variants?: ReadonlyArray<{ readonly id: string; readonly settings?: unknown }> }

type HostModel = { readonly providerID: string; readonly id: string; readonly variant?: string | undefined }

type ListedModel = HostModel & CacheSettings & { readonly enabled: boolean; readonly status: string; readonly limit: { readonly context: number; readonly input?: number | undefined } }

/** The context's size and idle time, from its latest reply the provider measured. */
export type ContextFacts = { readonly model: HostModel; readonly tokens: number; readonly idleSeconds: number }

/**
 * The context's size at its latest measured reply, as OpenCode measures it, and
 * the seconds since the provider last read or wrote its prompt cache. Undefined
 * for a context without a measured reply.
 */
export function contextFacts(messages: ReadonlyArray<HistoryMessage>, now: number): ContextFacts | undefined {
  const reply = currentContext(messages).findLast((message) =>
    message.type === "assistant" && !message.error && message.tokens !== undefined
    && message.tokens.input + message.tokens.cache.read + message.tokens.cache.write > 0)

  if (reply?.type !== "assistant" || !reply.tokens) return undefined

  const { tokens } = reply
  const ended = DateTime.toEpochMillis(reply.time.completed ?? reply.time.created)

  return {
    model: reply.model,
    tokens: tokens.input + tokens.cache.read + tokens.cache.write + tokens.output + tokens.reasoning,
    idleSeconds: Math.max(0, Math.floor((now - ended) / 1_000)),
  }
}

/** A prompt-cache lifetime as OpenCode's `cache.ttl` writes it, such as "5m" or "1h". */
const TTL = /^(\d+)(ms|s|m|h|d)$/

const UNIT_SECONDS = new Map([["ms", 0.001], ["s", 1], ["m", 60], ["h", 3_600], ["d", 86_400]])

/** Settings that set a prompt-cache lifetime. */
const CacheTTL = Schema.Struct({ cache: Schema.Struct({ ttl: Schema.String }) })

const setsTTL = Schema.is(CacheTTL)

/**
 * The prompt-cache lifetime the user set for a listed model, in whole
 * seconds: its `variant`'s `cache.ttl`, else the model's, which OpenCode
 * resolves from the provider's. Undefined when neither is set.
 */
export function cacheSeconds(listed: CacheSettings | undefined, variant?: string | undefined): number | undefined {
  const own = listed?.variants?.find((entry) => entry.id === variant)?.settings
  const settings = [own, listed?.settings].find(setsTTL)
  const match = settings ? TTL.exec(settings.cache.ttl) : null
  const seconds = match ? Math.floor(Number(match[1]) * (UNIT_SECONDS.get(match[2] ?? "") ?? 0)) : 0

  return seconds > 0 ? seconds : undefined
}

/** The input window the host reports for `model`, if it does. */
function windowOf(models: ReadonlyArray<ListedModel>, model: { readonly provider: string; readonly model: string }): number | undefined {
  const listed = models.find((entry) => entry.providerID === model.provider && entry.id === model.model)
  const window = listed ? listed.limit.input || listed.limit.context : 0

  return window > 0 ? window : undefined
}
