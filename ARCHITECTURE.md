# Chauffeur architecture

Chauffeur autonomously and progressively enhances a coding agent's context. It
observes the agent's event stream, classifies the evolving situation with a
System One model, and routes that judgment to decoupled capabilities that shape
what the agent sees, may do, and runs on — without invalidating the model's
prompt cache.

The pitch is one line: **detect the situation, classify it, enhance the
context.** Permission gates, skill contracts, model routing, and integrations
are capabilities or plugins that hang off that core.

## Status

The proposed split into a judgment runtime and plugins is defined in
[the pluggability plan](docs/plans/pluggability.md), with source findings and
executed checks in [the architecture audit](docs/audits/architecture.md). This
document describes the current architecture.

| Part                                                                                                                                                | State         |
| --------------------------------------------------------------------------------------------------------------------------------------------------- | ------------- |
| Sense → Classify → Act engine, System One interface, Jev provider (HTTPS via rustls), secret redaction                                              | built         |
| Model router capability, Anthropic and OpenAI provider plugins, OpenCode signal/effect adapter                                                      | built         |
| Skill exposure, tool exposure, permission (skill contract), and rules (tool-result steers, idle reminders, personal and project rules) capabilities | built         |
| Irreversible-harm backstop                                                                                                                          | built         |
| Integration events and the sourcefed event gate, model switch-back, tool-group reveal, rules, persistence across restarts                           | built         |
| Ephemeral enhancements                                                                                                                              | not yet built |
| Code Mode tool surfacing, skill-list removal, audit log, child-session inheritance                                                                  | built         |
| Configured remote skill sources: cheap change checks, shared parsing, files fetched on attach                                                     | built         |
| Generic judges (System One, System Two, and the deterministic facts judge) with per-question routes; context renewal on a cold resume             | built         |

## Three planes

```text
host events: user prompt · agent response · tool call/result · idle · model error · integrations
        │  adapter sends Signals
   ┌────▼──────┐  SENSE      bounded rolling Situation per agent (32 entries, 16 KiB)
   │ Situation │
   └────┬──────┘
        │  each capability plans: skip · settled effects · a question
    ┌────▼──────┐  CLASSIFY   one System One request per ready round of capability questions
   │  Router   │             deterministic facts are features in the question, never a separate router
   └────┬──────┘
        │  typed answers
   ┌────▼──────┐  ACT        each capability turns its answer, or the failure posture, into effects
   │Capabilities│
   └────┬──────┘
        │  adapter applies effects at host seams
        ▼
   agent context (cached prefix intact)
```

The engine is synchronous, owns no I/O, and runs on a dedicated daemon thread
behind a bounded queue. Capabilities know nothing about routing; the engine
knows nothing about any capability.

### Thin adapters

Adapters translate host events into signals and apply effects using host APIs.
Behavior, policy, and durable state belong in shared Rust code, so another
harness does not require reimplementing them. Registry bridges and transport
polling are host integration, not source-management policy.

### Skill sources

`capabilities/skill-exposure/src/sources/`, enabled by the crate's `sources`
feature, owns configured source validation, cheap change checks (Git
`ls-remote`, HTTP conditional requests), YAML frontmatter parsing, and
per-revision skill folders. The existing synchronous skill judge is unchanged
and has no source I/O.

- Descriptions are listed from upstream only when a check finds a change. Git
  uses a persistent `blob:none` partial clone, so only `SKILL.md` contents
  download.
- A skill's files are fetched when an effect attaches it: the daemon's
  `signal` handler hands attached skill IDs to the source worker and waits at
  most ten seconds before replying. Unattached skills never download files.
- The daemon owns one bounded worker outside the judgment engine.
- The core protocol defines `RemoteSkill`, source status, and the `skills` RPC.
- The Rust daemon client and `chauffeur skills` consume the same catalog.
- The OpenCode adapter maps parsed entries into its skill registry. OpenCode
  2.0.28 hides discovered skills from plugin transforms, so a remote skill
  shadows a same-named local one there.
- Listings and skill folders are replaced or published atomically; failures
  keep the last good listing and report stale or unavailable status.
- A revision folder is never removed beneath a session. Storage ceilings fail
  visibly instead.

[Source configuration and bounds](docs/remote-skills.md) are authoritative.
Public discovery and automatic cache reclamation are deferred.

## Routing

Every capability is reached through a judge, System One unless a route names
another (see Judges). Facts such as a 429, a
secret-pattern hit, or idle duration become features of the question. A
capability may ask several questions (one per skill, say). The engine
namespaces them as `capability/question` and batches every ready capability's
questions into one request per round. Most capabilities finish in one Jev
call. A dependent tool-recovery judgment adds a second call only when its
first answer selects a candidate; the bounded tool-result hook then waits up
to eight seconds. Other effects from that signal wait for the final round.
The state and the round's questions share one request's input, so a round that
asks at length is given a shorter window of activity to read it in, never less
than the 2 KiB that hold the request being judged.

A capability may settle without a question only on facts that make a judgment
moot: an empty candidate set, or a veto such as "a tool already ran in the
failed step, so retrying could repeat it." The **safety backstop** is the only
other deterministic gate: a last-resort veto on irreversible harm. The engine
checks every permission request's action, resources, and stated reason against
shipped patterns in `skills/safety/backstop.json` (compiled into the binary)
and optional `$CHAUFFEUR_CONFIG_DIR/backstop.json` patterns, or `backstop.js`,
whose `check(facts)` may block or confirm a request in code after the
patterns (the daemon runs it in QuickJS; core only holds the hook, so its
wasm build stays script-free; a failing check asks the user). The config adds by
default or replaces shipped patterns with `"replace": true`. Shell permission
requests also ask the judge about irreversible harm unless every command in
them is a known read, build, test or recoverable git command that overwrites no
file outside scratch folders (`may_destroy` in `features/learning.rs`; it fails
closed, so scripts, interpreters, sudo and unknown programs are asked about). A
program named by a relative path (`./test`) is a script. Running project code
(`make` with a target, `cargo run`, `go run`, `npm run`) is asked about, as is a
reader given a flag that writes or runs (`sort -o`, `fd -x`, `sed -i`, `yq -i`),
a `curl` call that writes a file or changes remote state, whatever its option
spelling (`-XDELETE`, `-sSLo file`; a long option it does not know is asked
about), a `gh` call that is not a read (only the view, list, status, diff,
checks, search and browse verbs and a GET `gh api` are; a field or input
without a method is a POST, and a GraphQL call holding `mutation` is asked
about), and a redirect or append into a disk device.
A confident yes denies the call
and adds its command to `$CHAUFFEUR_STATE_DIR/learned-backstop.json` immediately.
A match denies before any capability or model call, whatever a contract would
decide. Patterns that name a root match only the root itself, so `rm -rf
/tmp/build` is not vetoed. The backstop vetoes; it never routes.

The same file's `confirm` patterns hand a request to the user: a match asks,
before any model call, whether the host would allow it or a contract approve
it. Each must end at a word boundary. The shipped ones cover force-pushes to
`main` or `master` (`--force`, `-f`, `--force-with-lease`, `+main`), which
rewrite history others have pulled; force-pushing a rebased feature branch
matches none.

## Judges

A judge is whatever answers what a capability asks:
`chauffeur_core::Judge` takes a batch of questions and reasonings and returns
a ruling for each. System One and System Two are judges through
`SystemOneJudge` and `SystemTwoJudge`; the facts judge (`judges/facts`) is
plain code that answers a yes/no question from the facts it carries
(`Question::facts`, named whole numbers) by its JavaScript rule
(`skills/facts/`, and yours in `facts/`). Each
question goes to `system_one` and each reasoning to `system_two` unless
`judge.json`'s `routes` names another judge for its namespaced ID, so moving a
question between a model and code is configuration, not a capability change.
The engine runs local judges (no I/O, such as facts) itself while it plans a
round: their answers sit beside System One's in the capability's `Round`, a
round they answer whole never reaches the host, and a System One failure
fails only the capabilities that asked System One. A question routed to a
judge the engine lacks goes unanswered. Routes and rules are described in
[judge configuration](docs/judges.md#routes).

## System One

`SystemOne` is the fast-classifier interface: typed questions (choice, score,
noul) in one call, typed answers out, validated against the questions before
any capability sees them.

A judgment is a state machine, `chauffeur_core::judgment::Judgment<T>`:
finished with a value, or asking questions whose answers (or `None` for a
failed call) choose its next state; whichever judge answers them. Four
primitives build every judgment: `done`, `ask`,
`then` (continue in the next round), and `all` (side by side in one round;
`zip` for two value types); `unless_failed` tells an unanswered judgment from
rules that refused. Rules (`Rule::yes`, `Rule::no`, `Rule::unless_no`,
`Rule::pick`) hold every threshold and refuse a failed call. `judgment::strategy`
composes the common strategies, `single`, `fan_out`, and `chain`; a capability
composes others where it needs them. A capability implements `Judged`
(`judge` a signal, `act` on the verdict) and runs as `Judging::new(capability)`,
which asks again only after a successful call with rounds left and otherwise
settles the judge, so a verdict is always acted on. The design and migration
are in `docs/plans/judge.md`.

- **Hosted judges:** Google's Gemini Decision 2 is the default; Jev (TypeSafe
  AI), SubQ Snap, GLiDE and OpenCode Go's decision models are optional. `judge.json`'s `system_one` registers
  each model (format, endpoint, model, the variable holding its key) and the
  `order` they are tried in: each next model answers only when the one before
  fails, and only the models chosen need their keys. The shared HTTP client
  validates every answer and records the provider name. Failure or invalid
  answers trigger fallback, not low confidence. After a failure the primary
  cools down for 60 seconds, then the next call probes it again. Each attempt
  times out after 3 seconds, with no retry loop. If all configured judges fail,
  each capability applies its existing failure posture: nothing is hidden or
  attached, permission falls to ask, and the host keeps its retry decision.
  The System One input is still text-only; SubQ's image API needs an input-path
  extension before Chauffeur can use it. See [judge configuration](docs/judges.md).
- **Confidence is optional.** Jev omits it for noul; the engine then uses the
  margin `|2p − 1|`.
- **Egress:** shipped token prefixes in `skills/safety/redaction.json` (compiled
  in) and private-key blocks are redacted locally. Optional
  `$CHAUFFEUR_CONFIG_DIR/redaction.json` prefixes add or replace (`"replace":
true`) the shipped list. Unknown credential-like strings (24+ characters
  mixing upper case, lower case, and digits, or 32+ hex digits after a key
  or an authorization scheme) are masked locally before state and question
  text reach Jev; Jev judges their shapes, never their values. A bare hex
  string is a hash and passes. Paths and URLs are judged one segment at a
  time, so `/Users/me/hpdp-overlay/ADEPT-45130` and a Slack thread link reach
  Jev whole while a token inside either is still caught. Secret and context-bound safe shapes are saved immediately in
  `$CHAUFFEUR_STATE_DIR/learned-redaction.json`. Audit fields use the same
  redactor. Both learned files are separate from config so they can be reviewed.
- **No training on Jev output.** TypeSafe's customer agreement (§2.3(b))
  forbids distillation from Jev. Distilled students, when built, train on
  human labels only.

## Effects

Effects are the host's actions, not capabilities' concepts. Core defines these,
and no effect names the capability that asked, so a new capability needs no
new effect and no adapter change:

| Effect       | What the host does                                                                                                                                                                                                                     | Used by                                                |
| ------------ | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | ------------------------------------------------------ |
| `permission` | answers the pending permission request: allow, deny, or ask with a message                                                                                                                                                             | permission contracts, the backstop                     |
| `model`      | switches the model (with its thinking variant) and retries, or keeps it and applies its own retry policy                                                                                                                               | model router                                           |
| `tools`      | hides or shows named tools in this context                                                                                                                                                                                             | tool exposure                                          |
| `namespaces` | withholds or restores whole Code Mode namespaces in this session                                                                                                                                                                       | tool exposure (Code Mode trimming)                     |
| `context`    | adds skills (the host resolves their bodies) and text to the conversation, at a `delivery`: `prompt` (with the user message being admitted), `steer` (the running turn), `resume` (wakes an idle agent), or `wait` (for the next turn) | skill exposure, tool exposure (Code Mode notes), rules |
| `gate`       | delivers or withholds the integration event being gated                                                                                                                                                                                | event gate                                             |
| `compact`    | compacts the context before the prompt being admitted, with the named model writing the summary; the agent keeps its own model                                                                                                         | model router (context renewal)                         |
| `warm` | keeps the idle context's prompt cache warm: a transient request every so many seconds, at most so many times | model router (session warming) |
| `renew_when_idle` | asks again whether to renew the context once its cache has expired, if the agent is still idle then or still waiting on its question to the user | model router (context renewal) |

Every `context` delivery lands in history at the tail, so the cached prefix
stays intact. Ephemeral context, appended to one request in the `context` hook,
is not built: it needs `@opencode/ai`'s `Message` class, a direct dependency not
yet added.

A subagent's first prompt continues its parent's context rather than starting
one: the adapter attaches the parent's skills to it and keeps the parent's
hidden tools hidden, so the engine judges only what the subagent adds.

What a context has already received is rebuilt from its own history: attached
skills are read from user messages and from synthetic messages carrying
`chauffeur.skills` since the last compaction, and
the hidden tools from the latest `chauffeur.hidden` metadata.

A prompt, or the agent's `ask_chauffeur` request, fans out: one yes/no
question per offered skill in a single call, and every skill the request
needs is attached, most likely first. Exact facts choose a skill's wording
and rule. A skill named after a directory the session works in
(`hpdp-overlay` for `…/hpdp-overlay/ADEPT-45130`) is asked "does this request
involve this project's work?" and attached unless Jev confidently says no
(P ≤ 0.3), since work in a repo is usually that repo's. A skill whose leading
word the request says (`slack` in `adeptmind.slack.com` for `slack-cli`) is
asked whether the agent needs it; every other skill whether the request needs
it; both attach at P ≥ 0.7. Each question says where the session works, and
quotes the skill's description up to 400 bytes, the signal's bound; the
adapter logs a warning naming each skill whose description runs longer, since
whatever comes after the cut never reaches the judgment. One
signal attaches at most four skills and 64 KiB, which bounds what a wrong pick
costs without refusing any single skill up front; a skill over what is left
is skipped for a smaller one. The drift hand-over after a tool result stays a
single pick. Everything else the engine remembers per agent
is persisted by the daemon (see Failure and bounds).

Which skills a prompt judges is a ranking, not the whole catalog. Before the
engine sees a prompt or `ask_chauffeur` request, the daemon ranks the skills
against its text (with the agent's previous prompt, so a short follow-up keeps
its topic; for a request, the user's request and the need) and fills the
signal's `ranking` with skill IDs, closest first. By default (`CHAUFFEUR_RANKING=bm25`)
it scores shared words with BM25 over each skill's ID and description,
stemmed with Snowball's English (Porter2) stemmer from `rust-stemmers` so a
word's forms share one root (deployed and deployment, migrate and migration),
plus a table of irregular forms (wrote and writing, ran and running) and of
short forms read as the words they stand for (gh, pr, docs, k8s), in under a
millisecond. On the `bench/ask` ranking sets it put the needed skill first in
42 of 45 and 27 of 30 requests and in the top 3 in 43 and 29, against 35 and 26
first for embeddings, with every needed skill in the judged 16. `CHAUFFEUR_RANKING=embeddings` ranks by meaning on a loopback
embedding service instead, EmbeddingGemma 2 by default (`CHAUFFEUR_EMBEDDINGS`).
Skill vectors are cached by ID and description and embedded in
the background, so a prompt waits at most 400 ms, normally about 0.13 s. The
skill judge then asks about its pinned skills, those in `ranking.always`
(skills triggered by the kind of work rather than its topic), those the
request names, and the project's own, plus the closest `ranking.judged`
(16) others, or `request.judged` (24) for a request. Without a ranking (`off`, or the embedding service off, slow, or still embedding) it asks
about every skill up to 64, pinned first. Skills not asked about at a prompt
remain hand-over options mid-turn, closest first. Replayed against 62 logged
prompts, this judged 19 skills on average instead of 60 and kept every skill
the full judgment had attached.

## Cache discipline

Prompt caching keys on a stable prefix per (provider, model). Tool definitions
come first in that prefix.

- **Tool set.** Tools are judged by **group**, the ID prefix before the first
  `_` (`artifact` for `artifact_publish`). At a context's first user message,
  before any cache exists, the tool-exposure capability keeps a base set,
  OpenCode's built-in tools (read, edit, patch, write, shell, grep, glob,
  question, subagent, webfetch, websearch) and `history_search` (override in
  `tool-exposure.json` as `{"base": [...]}`), and asks one question per other
  group. A group is hidden
  only when System One is confident it is not needed (P ≤ 0.3, confidence
  ≥ 0.4); the `skill` tool is always hidden. Effects name tools, so a tool the
  engine never judged is never removed. The adapter records the hidden list on
  the message's metadata and removes exactly those tools in the `context` hook
  on every request. If classification fails, nothing is hidden.
- **Reveal.** On later user messages the host sends the currently hidden tools,
  and one question per hidden group asks whether the latest request needs it
  now (P ≥ 0.7, confidence ≥ 0.4). Revealing changes the tool list at the front
  of the cached prefix, so the provider re-reads the conversation once; the
  question says so, and the adapter records the smaller hidden list. After a
  tool result reporting a missing tool, a bounded catalog of registered,
  hidden direct tools can enter a two-step pipe: Jev selects a plausible
  candidate, then confirms a confident need to reveal it. The adapter saves
  the smaller hidden list in plugin storage and queues a synthetic session
  marker before the next model request.
- **Code Mode.** Only tools the host puts in the request's tool record can be
  hidden. The adapter learns that set from the `context` hook, before anything
  is removed, and offers System One only those tools; before the first request
  it leaves out tools flagged `codemode`. With Code Mode on, plugin and MCP
  tools (every tool not flagged `codemode: false`) reach the model through
  `execute`, whose catalog shows each namespace only in part (browser: 4 of 45)
  and is updated by appended messages. Chauffeur **surfaces** them. On each
  user message the adapter sends every Code Mode namespace with its size and
  its best matches for the request (up to 8, by word overlap, as Code Mode's
  own search would find them); at a context's first message it first waits,
  at most 10 s, until no MCP server is still connecting, since OpenCode builds
  that request's catalog once they have. Tool exposure asks one question per
  namespace not yet surfaced in the session (P ≥ 0.7, confidence ≥ 0.4),
  naming its matches and saying in a short clause what the first four do (on
  logged prompts, tool IDs alone left Jev unsure of 37% of these questions;
  with what they do, 16%), and,
  for each chosen one, writes a note listing those matches with the
  `search({ namespace })` call for exact paths. Each arrives as a `context`
  effect with `prompt` delivery, a text attachment named after its namespace
  (`chauffeur-code-mode-browser.txt`) that reaches the first step
  and adds nothing to the system prompt. Tool exposure remembers per agent
  what it surfaced and which namespaces the agent has called (the
  `tools.<namespace>` paths in `execute`'s code, and the calls the host
  reports from inside it). Neither gets a note again, even after a
  compaction: the agent already knows those tools, and `search` or
  `ask_chauffeur` still find them. It persists this with the rest of its
  state.
- **Code Mode trimming** (`tool-exposure.json` `code_mode.trim`, off). The
  same answers also withhold, at a context's first message, every namespace
  confidently not needed (P ≤ 0.3), except `code_mode.always` (context7, jina,
  opencode, and agents, where `opencode-agents` keeps its tools by default); a later message or `ask_chauffeur` restores one it needs. The
  `namespaces` effect names them; the adapter turns each into session deny
  rules (`<namespace>_*` when that pattern covers exactly the namespace's
  tools, else one rule per permission action) and removes only those rules to
  restore, keeping the session's other rules. OpenCode leaves wholly denied
  tools out of the catalog, `search`, and MCP guidance. It saves no tokens in
  OpenCode 2.0.23: the catalog lists a fixed number of tools (about 28), so
  withholding namespaces lets the rest list more. It stays off unless the
  bench shows the focused catalog helps.
- **Skill list.** At startup the adapter adds a `skill` deny rule to every
  agent through `agent.transform`. OpenCode then leaves both the `skill` tool
  and its skill list (about 4k tokens with 43 skills) out of every request,
  while skills Chauffeur attaches to prompts still resolve. The rule lives only
  in the plugin, so disabling Chauffeur restores both; OpenCode's config files
  are untouched.
- **Skills.** Chauffeur owns skill loading. On each user message the
  skill-exposure capability asks one choice: the single skill not yet attached
  (up to 64) that would most help, or none. A choice at confidence ≥ 0.4 is
  attached to that prompt, where it resolves like a user-selected skill and
  enters history at the tail.
- **Drift.** The agent can lose track, for example driving a browser for X,
  Slack, GA4, or Jira where a dedicated skill exists. After a tool result (at
  most once a minute per agent) and at every turn end, one choice asks whether
  a remaining skill gives a dedicated, better way to do the current work. A
  chosen skill is delivered as a synthetic message carrying its body: `steer`
  mid-turn, and `resume: false` at turn end so a finished task is not redone.
- **Reveals are monotonic** for the session. At compaction, which rebuilds the
  prefix anyway, session-start classification runs again and only still-relevant
  skills are preloaded.
- **Model switches are cache-cold** on the target provider. The model router
  weighs that cost; each provider keeps its own warm prefix.

## Capability catalog

| Capability                  | Question                                                                                                                                                               | Triggered by                                                          | Effect                                               | Status |
| --------------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------- | --------------------------------------------------------------------- | ---------------------------------------------------- | ------ |
| Model router                | switch, and to which same-tier model, or stay? has the limit on the model left behind cleared? should a cheaper model summarize this cold context first? (facts judge)   | model usage-limit error; user message after a switch; context resumed | decision; compaction                                 | built  |
| Permission / skill contract | each matching contract's typed question                                                                                                                                | permission request                                                    | decision                                             | built  |
| Skill exposure              | none by default: the closest skills are listed for the agent to load; with `pick: judge`, does the request need each offered skill? (fan-out) is the agent using a generic approach where a skill fits?                                                          | user message; tool result and turn end; `ask_chauffeur`               | persistent                                           | built  |
| Tool exposure               | will the task need this tool group? does the latest request need a hidden group now? which hidden groups and Code Mode namespaces cover the agent's request? (fan-out) | first user message of a context; later user messages; `ask_chauffeur` | tool set; Code Mode note                             | built  |
| Rules                       | each admitted rule's step, one or two rounds                                                                                                                           | tool result for a watched tool; turn end                              | persistent (steer, resume, or wait; skill hand-over) | built  |
| Event gate                  | does this integration event need the agent to act now? (told what the event's monitor watches)                                                                         | integration event                                                     | decision                                             | built  |
| Monitors                    | is this PR, Jira issue, or Slack thread the session's own work to follow?                                                                                              | tool result naming one                                                | sourcefed monitor; steer                             | built  |
| Skill review                | is this third-party skill safe for agents to follow? unsure, failed, or partly shown: System Two review with cited concerns                                            | `chauffeur skill approve`; a skill's new upstream version             | verdict                                              | built  |

Classification passes run on user message, tool result, turn end, permission
request, model error, integration event, and agent request.

### Asking Chauffeur

Everything above guesses what the agent needs; `ask_chauffeur` lets it say.
The adapter registers the tool (never hidden, never in Code Mode) with one
input, `need`: what the agent has to do, in plain words. A call sends an
`agent_request` signal with the need, the user's latest request, the tools
hidden in this context, and the host's Code Mode namespaces ranked against
the need. Both exposure capabilities fan out in the same Jev call, each
question worded on the need, with the user's request as context only: tool
exposure asks, per hidden group and per namespace (never one holding only
never-exposed tools, such as the host's `skill` loader), whether it is what
the need calls for; skill exposure asks, per skill the agent was not yet given
among the 24 closest to the need, whether it is meant for exactly that need.
Each grant needs P ≥ 0.7 with confidence ≥ 0.4 from Jev alone (no answer
escalates: the agent waits, and a second opinion changed nothing on the
bench), and a request gets the best,
not everything related: at most two groups or namespaces, likeliest first,
and one skill. When several skills pass, one more Jev choice picks the one
made for the need (a dedicated CLI's skill over a general browser skill that
mentions the same site); an unsure pick keeps the likeliest. Granted groups
are revealed from the agent's next step; granted namespaces' best matches and
skills' bodies, with each skill's base directory, come back in the tool's
reply, which also says what was revealed. A skill already in the context is
not sent again, and the reply records the skills it carried. When nothing is
granted, each capability names its closest candidates (P ≥ 0.3) in a
`suggest` effect, and the reply says nothing clearly fits, lists them, and
tells the agent to carry on with its own tools or ask again naming one. The
call itself is not reported as a tool result, so no rule judges it.
`bench/ask` replays these requests against the running daemon and scores
what each hands over.

## Skills

Contracts and Chauffeur-owned skills live apart from the code, in the
top-level `skills/` folder, loaded from `CHAUFFEUR_SKILLS_DIR` (default
`~/.config/chauffeur/skills`, usually a symlink to that folder):
`permission/` holds permission contracts and `rules/` rules, each a
JavaScript module or strict JSON, and `handoff/` skills that rules hand over (`slack-cli`, `jira-cli`, `twitter-cli`), linked into a
directory OpenCode reads. A missing directory means no contracts of that
kind.

### Permission

Contracts in `skills/permission/` (JavaScript or strict JSON, validated at
daemon start; a JavaScript contract's `decide(facts)` may settle a request's
branch with no question;
`chauffeur skill validate PATH` checks one) are the permission capability's
configuration. The adapter reports every request the host does not deny,
with the host's own decision. Task-approval contracts judge only requests the
host would **ask** about; allowed requests still reach the backstop,
irreversible-harm question, and shell-file-read/write guards. For each ask, every
contract matching the
`permission.evaluate` event and the requested action:

1. checks its required and forbidden evidence, computed in core from the
   request's facts: `resource_present`, `resource_within_workspace` (lexical
   containment over host-resolved absolute paths), and `resource_named_by_user`
   (path or file name appears in a recent user message; sourcefed's messages
   are not the user's);
2. applies its cooldown per agent, if it has one;
3. otherwise contributes its typed question to the shared System One call.

Missing evidence and cooldown select fixed outcomes without a model call; a
failed or low-confidence judgment selects `judge_failure` or `uncertain`,
which cannot allow. The most restrictive outcome across contracts answers the
host (deny, then ask, then allow; prompt and remind ask with their reminder). A
host denial always stands. When the engine fails or misses the 5-second
budget, including session-history lookup, the adapter keeps the host's
decision: an allow stays allowed, since Chauffeur only vetoes those, and an
ask still asks. An unreachable daemon, such as one mid-restart, is retried
twice, 500 ms apart, within that budget. No matching contract
leaves the host's decision. Permission resources are never clipped: commands
and paths reach safety checks whole, or ask if one exceeds 16 KiB of UTF-8 or a
request's resources exceed 128 KiB together. 16 KiB fits a shell command that
carries a heredoc prompt, such as `opencode run "$(cat <<'EOF' … EOF)"`.

Three task-approval contracts ship, none with a cooldown. Each asks Jev whether
the request
the host would ask about clearly serves the user's stated task, and approves
it only on a **confident yes** (P ≥ 0.7, confidence ≥ 0.4). A no, an unsure
answer, or a failed judgment leaves the ask to the user:

- `workspace-edit-gate`: edits, inside or outside the workspace. Credentials,
  secrets, and configuration the user did not ask to change are a no.
- `workspace-shell-gate`: shell commands. Unrelated, destructive,
  secret-exposing, and workaround commands are a no (tool results carry their
  error text, so a host denial is visible, which closes writing a denied file
  through `echo > file`).
- `external-directory-gate`: directories outside the project, such as a
  sibling repository the task depends on. Credential stores (`~/.ssh`,
  `~/.aws`), system directories, and unrelated directories are a no.

Two shell guards also judge commands the host would allow, denying a confident
violation before execution without a cooldown. The write guard catches scripted
project-file rewrites; the read guard catches shell printers and Python/Node
file reads that show project source or print transformed source for a later
edit. Piping output or compiling it in memory does not exempt an ad hoc source
reader. Only local files count: content fetched over the network (`gh api`
raw files and READMEs, `curl`) is exempt because the read tool cannot open
it. Normal build tools reading their inputs, `git diff`/`show`/`log`, searches,
structured-data queries, logs, temporary files and binary analysis are exempt,
as are files downloaded or generated in the session and run or scratch
folders: they are not project files.

Each guard decides in code first. Its `decide(facts)` reads the parsed
commands and answers positive (deny), negative (abstain) or null (ask Jev):

- positive: the write guard sees `sed -i`, `perl -pi`, `tee` or a redirect
  (`>`, `>>`, `>&`) into a project file; the read guard sees a printer given a
  project file whose output is not redirected into a file;
- negative: no command writes or prints a project file, and none runs code that
  code cannot read;
- null: anything code cannot read. That is an inline script (`python -c`, a
  heredoc into an interpreter, `deno eval`, `php -r`, `lua -e`, `tsx -e`, also
  through `uv run`, `poetry run` or `npx`, or run by `find -exec` or
  `fd -x`); a script piped into an interpreter that names no script file
  (`curl … | bash`); an in-place edit whose files code cannot name
  (`find src | xargs sed -i …`, `find . -exec sed -i …`,
  `sed -i … $(git ls-files)`); a `sed` script with a `w`, `e` or `r` command
  or an `awk` program that redirects or pipes, which write without `-i`; and a
  printer beside a command that may consume its output. Only a top-level
  `logs/`, `output/` or `results/` folder is output; `src/log/` is source.

A shape Jev would have been asked about is never a silent negative: when code
cannot be sure, it answers null. Jev's question names its yes cases first and
answers no for everything else. On 574 recorded requests, weighted toward the
ones Jev had doubted, that cut its unsure answers from 71% to 13% and its
wrong denials from 29 to 4. A negative, unsure or failed judgment abstains,
leaving other contracts and the host's decision intact. The `cat-to-read`
tool-result rule is a reminder after a missed read, not the pre-execution
enforcement boundary.

### Rules

One capability, `capabilities/rules`, and one strict JSON format
(`schema_version: 2`) cover every "facts admit it, Jev confirms it, deliver
context" behavior: tool-misuse steers, idle reminders, and a project's own
follow-through. A rule declares:

- `on`: `tool_result` (after each call; the question sees the call, and a call
  the user explicitly asked for, exactly as asked, does not count) or
  `turn_end` (the question sees the latest user request, so an explicit
  instruction such as "do not create a PR" can end the rule).
- `when`, exact facts checked before any model call. For a `tool_result`
  rule, `tools` names the calls it watches: other tools are never judged.
  `tools_called`, `tools_called_any`, and `tools_not_called` read the agent's
  history, as far back as `history` reaches: `turn` (the default; since the
  latest user message, in the current workspace) or `session`. `status`
  (`implementing`, or `in_review` once a PR was opened or any GitHub event
  arrived), `source` (`jira` or `github`, from tools and events), and `hooks`
  (integration events as `source:kind`, such as `github:merged`) read the
  session. For a `tool_result` rule, `input_excludes` skips a call whose
  input contains any listed text, and `result_includes` admits a call only
  when its result (error and output, clipped with both ends kept) contains one;
  the result text decides admission and never enters Jev's question.
  `session_kind` (`top_level` or `subagent`) limits a rule to one kind of
  session; without it both are judged.
- `steps`: one or two yes/no judgments, each with `yes_at_or_above` (0.5-1)
  and `minimum_confidence`. The second is asked in a later round only after
  the first holds.
- `then`: the context delivered, `steer` for a tool result or `resume` or
  `wait` at a turn end, with its `text`, an optional `label`, and an optional
  `skill` to hand over.
- `priority`, `once` (per agent, renewed at the next user message for a
  `turn` rule, never for a `session` rule), and `cooldown_seconds`.

A signal delivers at most two rules, highest priority first, chosen after
every round. A failed judgment confirms nothing new; rules an earlier round
confirmed still deliver.

Rules come from three places. `skills/rules/` ships fifteen, written as
JavaScript modules whose `admit` code holds their exact gates (a rule may also
be JSON; see `skills/README.md`). Among them are nine steers
(hand-rolled patch scripts, shell searches the grep tool would do, `cat` to
read files, a cheaper model for routine subagents, a dependency's source before
its docs, and X, Slack, Jira, or GitHub through a browser, handing over `twitter-cli`, `slack-cli`, and
`jira-cli`; on 13 labelled calls they made no false nudges and one near miss),
two session reminders, `git-conflict-loop` and `jira-transition-after-merge`,
and two turn-end rules, one that puts a question asked in plain text to the
question tool and one that has the agent delete the sessions an OpenCode test
left in your real database. sourcefed already delivers CI failures and review requests, so reminders
add follow-through only. Code Mode tools are called through `execute`, so
browser use there is caught by watching `execute`.

Your own rules, for every session on the machine, live in
`$CHAUFFEUR_CONFIG_DIR/rules/` and load after the shipped ones, up to 64 per
folder. A file there may be a link, such as into your dotfiles. An ID must be
unique across both folders, so a personal rule never silently replaces a
shipped one. At startup a personal rule that cannot be used is skipped and
named in the log; after an edit, one that newly fails keeps the running rules. Shipped and personal `turn_end` rules run
only when the daemon has `CHAUFFEUR_IDLE_STEERING=true`.

A project keeps its own in `.chauffeur/rules/` (`*.json` or `*.js`), read at each tool result
and turn end from the Git worktree root down to the session's directory; a
sibling repository's rules never apply, and a symlinked folder or file is
rejected. A project rule cannot reuse a shipped rule's ID. The HPDP Overlay
worktrees keep verification and PR follow-through rules there: the first PR
judgment checks the latest user instruction; the second, whether the work is
verified and ready. `chauffeur skill validate PATH` checks one rule, and
`chauffeur skill validate-project WORKTREE` the rules a session there would
load.

### Integration events and the event gate

Chauffeur decides which sourcefed events reach the agent, with no
configuration. The adapter registers an OpenCode plugin RPC, `chauffeur.gate`
(`ChauffeurRpc`, plain JSON Schema). sourcefed's OpenCode plugin, which
delivers each event into a session in the same OpenCode process, calls it
first with the session, source, kind, summary, body, and actionable flag. The
adapter sends an `integration_event` signal for that session to the daemon,
recorded in the Situation as `github merged event: PR #42 merged`, and the
event-gate capability asks whether the agent needs to act on it now. Only a
confident no (P ≤ 0.3, confidence ≥ 0.4) withholds the event; everything else,
including a failed judgment, delivers. A source listed in `deliver_sources`
(shipped: `timer`, which someone set on purpose) is delivered without asking. A
body listed in `withhold_bodies`
(shipped: sourcefed's `[message without text]` for an empty Slack message) is
withheld without asking. sourcefed delivers too when Chauffeur's
plugin is not loaded, fails, or is slower than 3 s. Other integrations can
POST sourcefed's event shape `{target, monitorID, source, event}` to the
daemon's `/integrations/sourcefed` and receive `{"deliver": bool}`. On 12 labelled events Jev withheld every piece of noise (bot
comments, "LGTM", status and assignee churn, thanks) and showed every event
that needed action.

sourcefed tags what it delivers with `metadata.sourcefed`, and the adapter
never reports those messages as the user's.

### sourcefed monitors

`plugins/sourcefed` reaches sourcefed's daemon (`SOURCEFED_DAEMON_URL`,
default `http://127.0.0.1:18787`, and `SOURCEFED_DAEMON_TOKEN`) over its JSON
RPC. Each agent is a sourcefed target, `{kind: "opencode-session", id: <agent
ID>}` (`CHAUFFEUR_SOURCEFED_TARGET_KIND` changes the kind), so Chauffeur sees
the same monitors the session's own sourcefed tools do. It implements the
`Monitors` trait from `capabilities/monitors`, which the daemon hands to two
capabilities; `CHAUFFEUR_SOURCEFED=off` leaves both out.

- **Filtering with context.** sourcefed's gate call carries the event's
  `monitorID` (the forwarded path's too), and the event gate's question adds
  what that monitor watches: "It comes from this session's monitor on GitHub
  pull request acme/app#42."
- **Following the agent's own work.** After a tool result, exact facts name
  candidates: a PR link in the output of the call that created it (`gh pr
create`, `*create_pr`, `*open_pr`), a Jira key in a Jira call, or a Slack
  thread link. A candidate a monitor already watches is dropped. Jev judges
  each of the rest, "is this the session's own work to keep following?", and
  a confident yes (P ≥ 0.7, confidence ≥ 0.4) creates the monitor and steers
  the agent: sourcefed now watches it, so it should not create another. Each
  candidate is judged once per agent; an unreachable sourcefed or a failed
  judgment creates nothing.

### Model router

On a usage-limit error the router acts. A limit is HTTP 402, 429, 503, or 529;
a limit error type, matched exactly after OpenCode's `provider.` namespace
with spaces and dashes read as underscores (`quota`, `rate_limit`,
`chatgpt_limit`, `free_limit`, `go_limit`, and similar); or wording in the
message ("credit balance", "insufficient funds", "quota", "rate limit",
"usage limit", "billing", "high demand", "capacity"), which catches providers
that report an empty balance as an invalid request. OpenCode reports an
exhausted ChatGPT subscription as `provider.chatgpt-limit` with status 200 and
the message "ChatGPT usage limit reached. Check ChatGPT Settings → Usage for
details.", so the type and the message both catch it. A model the router
switched to that cannot serve the agent (401, 403, 404, or an auth, permission,
or not-found error) is a failed switch: the router moves on to the next
candidate. The same error on a model the user chose is left to the host.

**Tiers depend on thinking.** A model reference carries the host's thinking
variant (`anthropic/claude-opus-5-5#high`), and each provider plugin's tier
table (`skills/config/providers/<provider>.json`; your
`$CHAUFFEUR_CONFIG_DIR/providers/<provider>.json` replaces its `tiers`) maps a
model family, at one variant or at any, to a tier. A row's `model` is an ID or
a pattern where `*` matches any run of characters, so a new version needs no
new row; a row naming the model exactly wins over a pattern. Only an exact
row may set `"recommended": true`: recommended models are offered right after
pins and named as recommended to Jev, while models a pattern alone covers are
same-tier fallbacks. A table's `exclude` patterns (`*-fast` editions, older
generations) take a model out of every pattern, so it has a tier only through
an exact row. Only a provider with a plugin, one you use directly such as a
subscription, rates its models, so a gateway copy (`opencode/gpt-6.1-sol`) is
never a failover target unless pinned. An agent already on a gateway copy is
judged by the maker's tier and moves to that tier on a provider you use
directly. `blacklist` in `model-router.json` contains `provider/model` patterns
where `*` matches any run of characters. It excludes matching models at every
variant from all router selections, overriding pins, tier ratings, last-resort
patterns, and remembered switch-back origins. The shipped blacklist is
`["opencode-go/*"]`: Go is not subscribed; Zen's free models remain available.
Set `"blacklist": []` to remove the shipped exclusion when Go is subscribed.
`last_resort` in `model-router.json` (shipped: `opencode/*-free`) names models
offered only when no rated candidate is left. The patterns are a priority
order: a model the first pattern names comes before one only a later pattern
names, and host order breaks ties. The order is: same tier, then any tier on
providers you use directly, then the last resort:

| Tier      | Recommended                                 | Other variants and fallbacks                                                                                                               |
| --------- | ------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------ |
| Frontier  | `claude-fable-5-2#high`, `gpt-6-astra#high` | `claude-fable-5-2`, `gpt-6-astra` (every other variant); `claude-fable-*`, `gpt-*-astra*`                                                  |
| Balanced  | `claude-opus-5-5#high`, `gpt-6.1-sol#high`  | `claude-opus-5-5`, `gpt-6.1-sol` (every other variant, except Opus `#low`, which is Efficient); `claude-opus-*` (not `#low`), `gpt-*-sol*` |
| Efficient | `claude-opus-5-5#low`, `gpt-6.1-terra#high` | `gpt-6.1-terra` (every other variant); `claude-opus-*#low`, `claude-sonnet-*`, `gpt-*-terra*`                                              |
| Fast      | `gpt-6-luna` (every variant)                | `claude-haiku-*`, `gpt-*-luna*`                                                                                                            |

A model's other variants keep its tier without the recommendation. A
failover switches to the first variant a model's rows name in the target
tier, so Opus is offered at `#high` in Balanced and at `#low` in Efficient,
and Sol, Terra, Sonnet, Fable and Astra at `#high`. Frontier, Balanced and
Efficient each recommend exactly one model per provider, so when Jev makes
no confident pick the agent moves like for like, whatever order the host
lists models in: Fable and Astra, Opus `#high` and Sol `#high`, Opus `#low`
and Terra `#high`. A table may recommend at most one model per tier, which
loading checks, so your `providers/<provider>.json` cannot bring back a
choice by host order. Sonnet is Efficient but not recommended, so it comes
after Opus `#low`. Luna is Fast at every variant, `#max` included. Only
Fast models write summaries, and only a session on a Fast or last-resort
model is left to the host's own compaction; an Efficient session is renewed
like any other.

Excluded: `*-fast`, Claude generation 4 (`claude-*-4`, `claude-*-4-*`), and
`gpt-5*`, `gpt-4*`.

The router:

1. declines to switch if a tool already ran in the failed step;
2. computes candidates: each usable host model, once, at the first variant its
   table names, untried, in the current model's tier (any tier when the
   current model has none), plus every pinned model regardless of tier,
   ordered by pins, then recommended models, then other providers, then host
   order, at most 8. A model
   no table names is never a candidate unless pinned: hosts list many free
   and preview models that are themselves rate limited. A usage limit belongs
   to the account behind a provider, so no model of the failed model's
   provider, or of any provider the agent already hit a limit on, is a
   candidate, pinned or not, until a model serves the agent again. A request
   the provider will not take at this size ("request body exceeds",
   `request_too_large`) counts as a lasting limit of that provider. A model
   that cannot serve (401, 403, 404) rules out only itself;
3. offers `stay` only once per model and never for a lasting limit (402, or
   the `lasting` phrases and types: an exhausted quota, balance, billing, or
   usage limit): a second limit on a model the agent waited on, or a lasting
   one, switches. With a single candidate and no `stay`, it switches without a
   question; otherwise one choice question states the error;
4. switches to the chosen model, or keeps the current one. On System One
   failure or confidence below 0.2 it switches to the first candidate, keeping
   the agent unblocked.

A completed model step clears the session's tried set; an HTTP 200 alone does
not. OpenCode runs the retry hook after it classifies a provider failure and
before it schedules any retry, so a limit is reported and answered before the
next attempt. Some failures never reach it: a provider plugin that rejects the
request before sending it ends the execution instead. When an execution fails
on a model Chauffeur switched to before any step completed on it, and the retry
hook never saw that failure, the adapter reports it as a model error too.
Either way failover chains: a second model that is also limited is left as
well, a provider the agent already hit a limit on is not offered again until a
model serves the agent, and the last resort is reached before the router gives
up. If the router picks another model, the adapter switches and wakes the agent
with a note saying why. If the router keeps the model, a note says no other
model is left. Context overflows skip the retry hook too, so OpenCode compacts
the session as usual. A cancelled execution invalidates pending model effects,
and an abandoned daemon reply restores the router's prior state. A switch sets
the model's thinking variant too. `$CHAUFFEUR_CONFIG_DIR/model-router.json` pins
preferred fallbacks, with a variant where it matters:
`{"pins": ["openai/gpt-6-sol", "anthropic/claude-opus-5-5#low"]}`. The same file
tunes the pick confidence, the switch-back wait and bar, the candidate count,
and the limit, lasting and unusable phrases and error types, all shipped in
`skills/config/model-router.json`.

**Switch back.** The router remembers the model the agent left (the first in a
chain of switches). On a user message at least 5 minutes later, while the
agent is still on the model the router chose, one question asks whether that
original limit has most likely cleared, as a fact about the limit rather than
a trade-off against the cache: Jev judges the fact far better. At P ≥ 0.7 and
confidence ≥ 0.4 the adapter switches back before the prompt runs. A model the
user picked themselves forgets the origin.

**Context renewal.** A prompt that continues a context with a measured reply
first sends `context_resumed`: the session's model, the prompt size at that
reply (input, cache read and write, output, reasoning, as OpenCode measures
it), the model's window, the seconds since the provider last touched its
prompt cache (that reply's end, or a later warming request), and the host's
models. A session already on a fast-tier or last-resort model is left alone:
re-reading its context costs little, and OpenCode compacts it the usual way
when the window fills. Otherwise the router picks a summary model: a `renewal.pins` entry, else a
fast-tier model on the agent's own provider, then on another provider used
directly (recommended first), else a last-resort free model; never a
blacklisted one, nor one on a provider the agent hit a limit on. With none,
nothing is asked. Otherwise it asks `renew_context`, carrying the facts
`idle_seconds`, `cache_seconds` (the model's `cache.ttl` as the user set it in
OpenCode, a variant's first, which the adapter reads from the host's models
and sends as `cache_seconds`; without one, `renewal.cache_seconds` per
provider: Anthropic 300, as OpenCode writes 5-minute caches by default;
OpenAI 1800, its shortest default lifetime; DeepSeek 3600, whose disk cache
lasts hours; others 300),
`context_tokens`, `context_budget`, and `context_window` when the host knows
it. The budget (`renewal.budget`) is a share of the window (0.215) kept
between a floor (50,000 tokens) and a ceiling (100,000): a 1M-token window
renews at 100k, a 350k one at about 75k, a 200k one at 50k, and an unknown
one at the ceiling. Re-reading a cold context costs its whole length at the
cache-write rate, while a summary leaves about 30k (system prompt and tools,
the summary, and OpenCode's verbatim tail of at most 15k), so renewal saves
money from about 40k up. The floor matches the smallest trigger Anthropic's
own compaction accepts, and the ceiling keeps the summary request under
100k tokens, where Claude Haiku 5.5's price rises fivefold.
The shipped `judge.json` routes the question to the facts judge, whose
`skills/facts/renew-context.js` renews when
idle at least the cache lifetime and the context at least the budget. A yes
is a `compact` effect. The adapter queues
OpenCode's compaction ahead of the prompt (`session.compact`, which runs
before waiting prompts), treats the prompt as the first of a new context, and
in OpenCode's `compaction` hook (if it starts within 2 minutes; a later
compaction is OpenCode's own, on the session's model) has the summary model
write the summary in a
temporary child session (`session.create` on that model, `session.generate`,
then `session.remove`), so the request carries the provider's session sign-in,
such as a subscription plugin's, which a bare `generate.text` does not. The
summary covers the older transcript (tool output clipped to 1,250
characters, oldest exchanges dropped to fit the summary model's window, an
earlier summary always kept) with OpenCode's template, from
`hosts/opencode.json` `compaction`. OpenCode keeps its recent exchanges
verbatim beside it. The session's own model never changes, so the prompt runs
on it. A summary that fails, times out (3 minutes), or skips the template
leaves the compaction to OpenCode's own model; a failed decision leaves the
context as it is. A summary request that fails (a usage limit, an empty
balance, a spent free allowance) has the adapter pass over that provider for
an hour, kept in plugin storage: its models go to the engine as unusable in
later `context_resumed` signals, so the router picks a summary model
elsewhere. A summary that skips the template passes over nothing.

Input other than a prompt, such as an integration's synthetic message, a
finished shell's notice or a subagent's reply, wakes a session without any hook
OpenCode runs before the model request: OpenCode promotes it and sends the
request within milliseconds of the wake, so a compaction queued then only runs
after the cold re-read. Such a session is renewed while it is still idle
instead. At a turn's end, the router answers `context_idle` for a context at
least its budget, on a model neither fast-tier nor a last resort, with a
`renew_when_idle` effect: `after_seconds` is the cache lifetime, plus the
warming span (`every_seconds × times`), plus `renewal.idle_margin_seconds`
(60), as the last warming request is timed from its reply's end. The adapter
waits that long, unless the session's next execution starts first, then sends
`context_resumed` as for a prompt; a yes queues the compaction on the idle
session, which runs no model turn, so whatever input comes next finds a
renewed context. A warming request that misses the cache stops warming and
moves the renewal up to the cache lifetime and margin after the cache was last
read. A timer does not survive a restart of OpenCode: a session
idle across one is renewed by its next prompt.

A turn paused on the agent's question to the user goes cold the same way, and
the answer reaches the model as a tool result, with no hook before it. When
OpenCode opens the question tool's form (`form.created`, `metadata.kind`
`question`), the adapter sends `context_idle` with `awaiting_answer`. The step
that asked is not measured until its tools finish, so the size is the latest
measured reply before it; a question in a session's first turn is not
reported. Such a context is never warmed, as it ends in an unanswered tool
call, so `renew_when_idle` comes after the cache lifetime and margin alone. The
answer, or the form's cancellation, stops the timer. When it fires, the
adapter sends `context_resumed` with the time since the question; on a yes it
interrupts the turn, which cancels the form and sends no request, queues the
compaction, and once it is done sends a synthetic message
(`renewal.withdrawn_question` in the host texts) telling the agent to ask the
same questions again, so the answer reaches the renewed context.

**Session warming.** When a session the user drives finishes a turn, the
adapter sends `context_idle`: the session's model, its context size and the
model's window, and the model's prices at that size (the host's price tier the context reaches, in
millionths of a dollar per million tokens), and the model's `cache.ttl` when
the user set one. The router answers with no
question: a `warm` effect asking for a transient request every
`cache_seconds - renewal.warming.lead_seconds` (60), so Anthropic every 4
minutes (once, at 59, with a 1-hour `cache.ttl`) and OpenAI every 29, for as many times as fit within
`renewal.warming.max_seconds` (3600) of the turn's end and as pay for
themselves. A warming request reads the context at the cache-read price, and a
prompt after the cache expired pays the cache-write price instead, so warming
stops once its reads would cost more than that difference: 14 times on Claude
Opus 5.5 (reads at 0.05x, writes at 1.25x), 11 on a model reading at 0.1x.
An unknown cache-read price, a context under `min_tokens` (20,000), or a
provider the agent hit a usage limit on is not warmed. The adapter sends each
request with OpenCode's `session.generate`, the keep-alive prompt from
`hosts/opencode.json` `warming`, and stops at the session's next execution or
request of its own; subagents' sessions are never warmed. Chauffeur's tool
edits run on `generate` and `compaction` requests as well as the agent loop's,
as OpenCode's own plugins do, so a warming request carries the same prompt
prefix and refreshes the cache the next prompt reads. Every other plugin that
edits the request must do the same: one that adds system text only on
`context` (sourcefed 0.4.0 did) gives a warming request another prefix, so it
rewrites the whole context instead of reading it. A warming request that wrote
more of the cache than it read stops the session's warming and does not count
as a warm. Once warming stops, the cache expires on its own, and the next
prompt's `context_resumed` measures idle time from the last warming request
that read the cache. Leave OpenCode's own `warming`
setting off, or both warm the session.

## Coupling

The adapter sends **Signals** and applies **Effects**; it holds no policy.

- Transport: HTTP on `127.0.0.1:18790`: `POST /rpc` for hosts, where `signal`
  returns the effects that signal produced and the adapter applies them at
  once; `POST /integrations/sourcefed` for sourcefed.
- Latency: permission evaluations finish within 5 seconds or fall back (ask).
  One engine thread serves every signal, so a busy session queues a permission
  request behind judgments already under way; the budget covers that wait, since
  a judgment itself is 300-400 ms.
  Skill and tool exposure run during prompt admission, so their content lands
  before the model replies; admission waits at most 6 s, then proceeds
  unenhanced. The `context` hook never calls a model.
- Hosts: designed for many, OpenCode first.

| Method   | Purpose                                     |
| -------- | ------------------------------------------- |
| `signal` | report one observation, receive its effects |
| `health` | readiness and the daemon's version (`{ "ok": true, "version": "0.1.0" }`) |
| `rulebooks` | the rulebooks a host offers as commands in a workspace |
| `texts` | the wording a host shows the agent (`{ "host": "opencode" }`) |
| `shutdown` | stop once in-flight requests finish |

**Startup.** The OpenCode plugin asks `health` when it loads. With no daemon
answering, it starts one; with a daemon of another version, it sends
`shutdown`, waits for the port to free, and starts its own, so plugin and
daemon always speak the same protocol. A daemon at `CHAUFFEUR_DAEMON_URL` is
the user's: the plugin never starts or replaces it and logs a version
mismatch. The plugin starts `CHAUFFEUR_BIN`, else the binary from its
`@fdcn/chauffeur-<platform>` package, else `chauffeur` on `PATH`, with
`CHAUFFEUR_SKILLS_DIR` set to the package's `skills/` unless the user set it.
Installed as a package, it also registers the hand-over skills in
`skills/handoff` with OpenCode, unless the user has a skill by the same name.

### OpenCode seams

- **Sense:** `session.hook("prompt")` (user messages, with `skill.list()` and
  `tool.list()` catalogs and `session.context` history), `session.hook("retry")`
  (model errors), `session.hook("model.request")` (per-request tool state),
  `tool.hook("execute.after")` (tool results, whose output keeps both ends
  within the 512-code-point clip so a closing instruction survives),
  `event.subscribe`
  (`session.step.ended` reports model success;
  `session.execution.started` resets per-step state;
  `session.execution.succeeded` and `.failed` end a turn; deprecated
  `session.idle` notifications are not emitted by the current host).
  The build leaves `effect` and the OpenCode SDK external so subscriptions
  use the host's runtime, not a second bundled copy. Tool results and turn ends say
  whether the session has a parent (`subagent`), from `session.get`.
  Permission resources are file paths for `read`, `edit`, `write`, and
  `patch`, and command text for `shell`.
- **Own tools:** `ask_chauffeur`. Exposure never judges it, nor a `todowrite`
  tool that another plugin provides. Chauffeur reads the session's todo list
  from the last `todowrite` call in `session.context` and keeps the last list
  seen in plugin storage under `todos/<session>`, for a transcript a compaction
  has emptied of it. The list is sent with each turn end, where rules gate on
  `when.todos` and texts render `{todos}`. Chauffeur sends no todo reminder; a
  rulebook stays silent about open todos so the todo plugin's reminder is the
  only one. `tool.transform` also appends the cheaper-subagent instruction to
  the host's `subagent` description, so the agent reads it before launching.
- **Daemon RPC transport:** dedicated `node:http` / `node:https` sockets, not
  Bun's shared fetch pool. Long-lived MCP and SourceFed event streams cannot
  consume the transport's slots and queue permission checks. Each hook's
  deadline aborts the socket, including a stalled response body.
- **`permission`:** `permission.hook("evaluate")`, answered within 5 seconds.
- **`model`:** `session.switchModel` (with the variant) plus the retry
  decision; the session's model comes from `session.get`.
- **`tools`:** the hidden list is recorded on the user message's
  `chauffeur.hidden` metadata and deleted from `tools` in
  `session.hook("context")`.
- **`context`, `prompt` delivery:** skills go to `prompt.skills`, text to a
  `data:text/plain` attachment in `prompt.files`. The prompt waits up to 6 s
  for the engine, then proceeds unenhanced.
- **`context`, other deliveries:** one `session.synthetic` message with the
  text and each skill's body, recording the skills in `chauffeur.skills`
  metadata: `delivery: "steer"`, `resume: true`, or `resume: false`. The
  `execute.after` hook waits at most 3 s.
- **`gate`:** the `chauffeur.gate` plugin RPC's reply.
- **`compact`:** `session.compact` from the prompt hook, before admission,
  or on an idle session once its `renew_when_idle` delay passes, and
  `session.hook("compaction")` sets the hook's `result` to the summary the
  effect's model wrote in a temporary child session, only for a compaction
  Chauffeur queued.
- **`warm`:** `session.generate` with the keep-alive prompt, until the
  session's next request of its own.
- **`renew_when_idle`:** a timer in the plugin, cancelled by the session's
  next `session.execution.started`, or for an open question by its
  `form.replied` or `form.cancelled`; for a question, `session.interrupt`,
  `session.compact`, then `session.synthetic` asking the agent to ask again.
- **Skill loading:** a `skill` deny rule on every agent via `agent.transform`.

## Workspace

| Path                                  | Role                                                                                                                                                                                                                                                       |
| ------------------------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `crates/core/src`                     | `lib.rs`, engine, RPC protocol, optional client, and config helpers at the root; `contracts/` holds the host/capability interfaces; `state/` holds rolling context and traces; `features/` holds backstop, redaction, and learning. No capability concepts |
| `crates/daemon`                       | engine thread, Jev wiring, capability composition, HTTP RPC, sourcefed surface                                                                                                                                                                             |
| `skills`                              | permission contracts, shipped rules, the backstop, hand-over skills                                                                                                                                                                                        |
| `crates/cli`, `crates/mcp`            | drive the daemon                                                                                                                                                                                                                                           |
| `capabilities/model-router`           | model-router capability and the provider tier-table contract                                                                                                                                                                                               |
| `capabilities/skill-exposure`         | skill-exposure capability; configured sources, Skilld discovery and approval                                                                                                                                                                               |
| `capabilities/skill-review`           | skill-review capability: whether a skill is safe to add                                                                                                                                                                                                    |
| `capabilities/tool-exposure`          | tool-exposure capability                                                                                                                                                                                                                                   |
| `capabilities/permission`             | permission capability and the skill-contract format                                                                                                                                                                                                        |
| `capabilities/rules`                  | rules capability, the rule format, and shipped, personal, and project rule loading                                                                                                                                                                         |
| `capabilities/event-gate`             | event-gate capability                                                                                                                                                                                                                                      |
| `capabilities/monitors`               | the `Monitors` trait and following the agent's own PRs, issues, and threads                                                                                                                                                                                |
| `plugins/anthropic`, `plugins/openai` | providers for the model router, their tier tables in `skills/config/providers/`                                                                                                                                                                            |
| `plugins/sourcefed`                   | sourcefed's monitors, through its daemon                                                                                                                                                                                                                   |
| `judges/http`                         | Shared bounded System One HTTP transport, validation and recordings |
| `judges/jev`                          | Jev provider defaults |
| `judges/subq`                         | SubQ Snap provider defaults |
| `judges/facts`                        | the facts judge: JavaScript rules over a question's facts   |
| `adapters/opencode`                   | signals in, effects out; an Effect plugin whose hooks share the plugin scope                                                                                                                                                                               |

## Failure and bounds

- Permission fails closed (ask); enhancements fail open (omitted); the model
  router fails toward unblocking (first candidate); with the daemon down, the
  host's own retry decision stands.
- Bounds: 256 agents per engine (oldest evicted), 32 Situation entries within
  16 KiB of state (oldest dropped, 32 KiB however configured), 2 KiB
  per signal field, 400 B per catalog description, 128 skills and 128 tools per
  signal, 256 available models per signal, a 64-deep engine queue,
  3 s Jev timeout, 15 s engine reply timeout, 256 KiB Jev response cap, 128 KiB
  RPC body cap.
- **Persistence.** After every signal the daemon writes each capability's
  per-agent memory and the Situations to `$CHAUFFEUR_STATE_DIR/state.json`
  (default `$XDG_STATE_HOME/chauffeur` or `~/.local/state/chauffeur`),
  atomically, and loads it at start. A state file over 8 MiB, from another
  version, or that no longer parses is ignored, so the daemon starts fresh.
- **Audit log.** Every signal that asked System One, was vetoed, produced
  effects, or failed appends one JSONL record to
  `$CHAUFFEUR_STATE_DIR/audit.jsonl`: the signal's kind and a short summary,
  the namespaced questions, the answers or System One's error, the veto, the
  effects, and the time spent waiting. Text is secret-redacted and clipped; the
  file rotates once to `audit.1.jsonl` past 8 MiB. `chauffeur audit [N]` prints
  the last N decisions, one line each.

## Configuration

Tunable defaults are data, not code. Each capability's judgment bars
(`Threshold`: `at` and `confidence`, checked in `[0, 1]`), budgets, timing,
and word lists ship in `skills/config/<capability>.json`, and core's learning
bars in `skills/safety/learning.json`, compiled into the daemon. A file of the
same name in `$CHAUFFEUR_CONFIG_DIR` overlays them through
`chauffeur_core::load_layered`: objects merge field by field, lists and values
replace whole, and an unknown field or an out-of-range value stops the daemon
with an error naming it. Structural bounds (per-agent maps, text and file
sizes, rounds), protocol names (capability and question IDs, schema versions),
HTTP status codes, and validation errors stay in code.

**Wording is data too.** Code decides when something is said; the words live
in config. Each file's `texts` object holds that owner's questions to Jev,
option descriptions, and the notices and labels it delivers:
`skills/config/<capability>.json`, `skills/config/situation.json` (the state
Jev sees, its `clip` rules: how much of each activity line is kept from the
start and the end, and its `max_chars`: the whole state, oldest entries
dropped first, since one request counts against the provider's input limit;
the agent's closing message keeps its first 80 and last 320 characters, since
it often ends on the question the user's next message answers, and a line
quoting the user keeps 640 and 1,024, since a prompt is 64 KiB at most),
`skills/safety/learning.json` and `backstop.json` (core's harm and
secret questions, block and confirm messages). A text is a
`chauffeur_core::Template` with named `{placeholders}`; each field accepts only
the placeholders its code fills, checked when the file loads, so a typo is an
error, not a stray brace in a question. Override one text by naming it in your
file of the same name; the rest stay shipped. The host's own wording (tool
descriptions, replies, labels) ships in `skills/config/hosts/<host>.json`: the
daemon layers your `$CHAUFFEUR_CONFIG_DIR/hosts/<host>.json` over it, rejects
keys the shipped file lacks (except in groups its `$open` list names, such as
`tool_descriptions`, which take texts under any tool name), and serves it
through the `texts` RPC method. `tool_descriptions` replaces a host tool's
description in each request's `context` hook; the shipped set shortens nine of
OpenCode's built-ins, about 480 tokens per request. The
OpenCode adapter reads it every five seconds and registers its tools again when
it changes, falling back to the shipped copy bundled into the plugin while the
daemon is down. Rule, rulebook, and permission-contract wording already lives
in their own files.

**Hot reload.** `chauffeur_core::watch` fingerprints files and directories
(length and modification time per file, and which files exist) and is checked
on demand, at most once a second. The engine thread checks
`$CHAUFFEUR_CONFIG_DIR` (including your `rules/`) and the skills folder's
`permission/`, `rules/` and `rulebooks/` before each signal; on a change it builds a new engine from the
files and loads the running engine's saved state and learned patterns into it,
so sessions, running rulebooks and histories carry over. A running rulebook
keeps its start-time snapshot. If the new files fail to load, the running
engine stays and the error is logged once; at startup the same error stops
the daemon. The shipped rulebook list behind the rulebooks RPC reloads the same
way, and the OpenCode adapter re-reads the offer every five seconds,
re-registering the slash commands when it changes. It reads `command.list()`
afterward to materialize the lazy registry and publish additions to an idle
TUI. In OpenCode 2.0.23, a deleted command can linger in TUI autocomplete even
after it leaves the server registry. Project `.chauffeur/rules/`
are read per signal already. The shipped defaults in `skills/config/` are
compiled in and need a rebuild.

| Variable                  | Default                                                      |
| ------------------------- | ------------------------------------------------------------ |
| `GEMINI_API_KEY`          | required while Gemini is in `judge.json`'s `system_one` `order` or `escalate.to` (it is the shipped order) |
| `TYPESAFE_API_KEY`        | required while Jev is in `order` or `escalate.to`               |
| `SUBQ_API_KEY`            | required while SubQ is in `order` or `escalate.to`              |
| `FASTINO_API_KEY`         | required while GLiDE is in `order` or `escalate.to`             |
| `OPENCODE_API_KEY`        | required while a `go-*` model is in `order` or `escalate.to`    |
| `CHAUFFEUR_JUDGE`, `_FALLBACK` | deprecated; override `system_one.order` (the first model, then its fallback) |
| `CHAUFFEUR_JUDGE_ESCALATE`, `_ESCALATE_BELOW`, `_REVIEW` | deprecated; override `system_one.escalate` (`none` clears it) |
| `CHAUFFEUR_CONFIG_DIR`    | `~/.config/chauffeur`                                        |
| `CHAUFFEUR_SKILLS_DIR`    | the plugin package's `skills/`, else `$CHAUFFEUR_CONFIG_DIR/skills` |
| `CHAUFFEUR_STATE_DIR`     | `$XDG_STATE_HOME/chauffeur`, else `~/.local/state/chauffeur` |
| `CHAUFFEUR_DAEMON_URL`    | `http://127.0.0.1:18790`                                     |
| `CHAUFFEUR_DAEMON_TOKEN`  | unset                                                        |
| `CHAUFFEUR_IDLE_STEERING` | `false`; `true` enables idle reminders in the daemon         |
| `CHAUFFEUR_BIN`           | the plugin package's binary, else `chauffeur` on `PATH`      |
