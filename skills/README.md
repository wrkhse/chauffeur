# Chauffeur skills

Contracts and skills for Chauffeur, kept apart from its code. The daemon loads this
directory from `CHAUFFEUR_SKILLS_DIR` (default `~/.config/chauffeur/skills`, usually a
symlink to this folder). Contracts are strict JSON: unknown fields are
rejected, and `chauffeur skill validate PATH` checks one.

| Directory | What it holds |
|---|---|
| `permission/` | Permission contracts: which edits, shell commands, and outside directories OpenCode would ask about that Jev may approve. `shell-file-write-guard` denies scripted project-file rewrites; `shell-file-read-guard` denies shell printers and scripts that display or return transformed project source instead of using `read`. Normal builds, searches and data queries remain allowed. A contract outcome may `abstain`: it is left out when outcomes combine, so a guard neither approves nor holds anything else. |
| `rules/` | Rules: steers after a tool call, with an optional skill to hand over, and idle reminders at a turn end. |
| `rulebooks/` | Rulebooks: named sets of rules the user starts in a session with a slash command, such as `/goal <objective>`. |
| `safety/` | The backstop's deny and confirm patterns, redaction shapes, and the bars for learning from them. |
| `config/` | Each capability's tunable defaults: judgment bars, budgets, timing, word lists, and the `texts` it asks and says, plus `situation.json` (the state Jev sees), `providers/` model tier tables, and `hosts/` (each host's tool descriptions and replies). |
| `handoff/` | Skills Chauffeur hands over, in OpenCode's `SKILL.md` format: `slack-cli`, `jira-cli`, and `twitter-cli`. Link them into a skills directory OpenCode reads, such as `~/.agents/skills`, or follow them as a remote source. |
| `chauffeur/` | The `chauffeur` skill: operating, configuring, and debugging Chauffeur itself. Follow it as a remote source (see [`docs/remote-skills.md`](../docs/remote-skills.md)). |

The files in `safety/` and `config/` are compiled into the daemon as its
defaults. To change one, put a file with the same name in
`CHAUFFEUR_CONFIG_DIR` (default `~/.config/chauffeur`), such as
`~/.config/chauffeur/skill-exposure.json` or
`~/.config/chauffeur/providers/anthropic.json`, holding only what you change:
objects merge field by field, and a list or value replaces the shipped one
whole. `backstop.json` and `redaction.json` add their lists to the shipped
ones instead, unless they set `"replace": true`. A misspelled field, or a bar outside `[0, 1]`, stops the daemon with
an error naming it. For example, skill exposure lists the agent the three
closest skills sharing a word with each request, with their descriptions, and
the agent loads one with OpenCode's skill tool. To list five:

```json
{ "offer": 5 }
```

To have Jev filter prompt candidates while the agent decides which skills to
load, without automatic attachment or mid-turn hand-overs:

```json
{ "pick": "judge-offer", "offer": 3 }
```

The agent's own requests still list the closest matching skills.

Or to have Jev judge each skill and attach the needed ones, and only on a
surer yes:

```json
{ "pick": "judge", "needed": { "at": 0.8 } }
```

Wording works the same way. Each file's `texts` holds its questions to Jev and
the messages it delivers, with `{placeholders}` the code fills in; a
placeholder the field does not accept stops the daemon with an error naming
it. To reword the reply to a request for a tool or skill that Chauffeur cannot
find, `~/.config/chauffeur/hosts/opencode.json`:

```json
{ "ask_chauffeur": { "nothing_found": "Nothing extra for that: use the tools you have." } }
```

Your backstop may be `backstop.js` instead (not both): its default export
holds the same fields, and may add `check(facts)` for what a substring cannot
say. It returns `"block"`, `"confirm"` or `null`, and runs after the lists on
every permission request, with the request's `action`, `resources` (each
`requested` and `resolved`), `request`, `workspace`, `user_requests`,
`host_decision`, and a shell call's `command` and `workdir`. A check that throws, runs past 50 ms or returns anything else
asks the user. For example, [`backstop-example.js`](backstop-example.js) blocks a recursive
`rm` (`-r`, `-R`, `-f -r` or `--recursive`, however spelled) naming any absolute
or home path outside the workspace, or any path through `..` (a sibling such
as `/work/app-evil`, or `../outside`); with no workspace, or `/`, every such path
is outside:

```js
export default {
  check(facts) {
    // Every resource, with ${IFS} as a space and backslashes dropped, as the
    // shell reads them.
    const command = facts.resources
      .map((resource) => resource.requested)
      .join(" ; ")
      .replace(/\$\{?IFS\}?/g, " ")
      .replace(/\\/g, "");
    const words = command
      .split(/[\s;&|()]+/)
      // The shell drops every quote, so r''m and -""rf read as rm and -rf.
      .map((word) => word.replace(/["']/g, ""))
      .filter(Boolean);
    const rm = words.some((word) => /(^|\/)rm$/.test(word));
    // -r, -R, -fr, or --recursive shortened as far as --r.
    const recursive = words.some(
      (word) => /^-[a-zA-Z]*[rR]/.test(word) || (word.length > 2 && "--recursive".startsWith(word)),
    );
    if (!rm || !recursive) return null;
    // A workspace of "" or "/" holds nothing: every absolute path is outside.
    const workspace = facts.workspace.replace(/\/+$/, "");
    const inside = (path) =>
      workspace !== "" && (path === workspace || path.startsWith(workspace + "/"));
    // A .. anywhere may leave the workspace, relative or not.
    if (words.some((word) => word.split("/").includes(".."))) return "block";
    const paths = words.filter((word) => /^[\/~$]/.test(word));
    return paths.every(inside) ? null : "block";
  },
};
```

Edits to your files reload within a second, and the OpenCode plugin picks up
new host wording within five seconds, without a restart.

Personal rules live in `$CHAUFFEUR_CONFIG_DIR/rules/` (normally
`~/.config/chauffeur/rules/`). They load after shipped rules, with unique IDs
across both folders and at most 64 rules per folder. Edits reload without a
restart; an invalid or duplicate rule leaves the previous engine running.

A project keeps its own rules, in the same format, under each Git worktree's
`.chauffeur/rules/`, with optional deeper `.chauffeur/rules/` directories for
sessions opened there. The current workspace and tool-call history scope them
to their project. Use `chauffeur skill validate-project WORKSPACE` to check
every rule a session there would load.

## Rules

```json
{
  "schema_version": 2,
  "id": "slack-via-browser",
  "name": "Slack through a browser",
  "on": "tool_result",
  "when": { "tools": ["shell", "webfetch", "execute"] },
  "steps": [
    {
      "id": "misuse",
      "question": "Does this call use a browser … to read or send Slack messages, where slackcli does it directly?",
      "yes_at_or_above": 0.7,
      "minimum_confidence": 0.4
    }
  ],
  "then": {
    "delivery": "steer",
    "text": "Chauffeur: Use slackcli for Slack instead of the browser; the skill below shows how.",
    "skill": "slack-cli"
  },
  "cooldown_seconds": 120
}
```

- **`on`**: `tool_result` or `turn_end`. After a call to a tool in `when.tools`,
  Jev sees the call's input and is told that a call the user explicitly asked
  for does not count; phrase the question as "Does this call …?". At a turn
  end, Jev sees the user's latest request, the agent's closing message, and
  the tools it called since that request.
- **`when`**: exact facts checked before Jev is asked. `tools_called`,
  `tools_called_any`, and `tools_not_called` read the tools the agent ran
  since the latest user message (`"history": "turn"`, the default) or this
  session (`"history": "session"`); `status`, `source`, and `hooks`
  (`github:merged`) read the session. `input_excludes` skips a call whose
  input contains any listed text, and `result_includes` admits a call only
  whose result contains one; the result text itself never goes into Jev's
  question. `session_kind` limits a rule to `top_level` or `subagent`
  sessions; without it both are judged. At a turn end, `todos` admits the
  rule only when the agent's todo list (the last `todowrite` call in the
  session, from whichever plugin provides that tool) is in one of the listed
  states: `none` (no list), `open` (any todo pending or in progress), or
  `done` (all completed or cancelled).
- **`steps`**: one or two yes/no questions. A step holds at P(yes) ≥
  `yes_at_or_above` (0.5–1) with at least `minimum_confidence`; the second is
  asked only after the first holds.
- **`then`**: `steer` for a tool result, `resume` or `wait` at a turn end;
  `text`, an optional `label` (the name by default), and an optional `skill`.
  At a turn end, `{todos}` in a delivered text becomes the open todos, one
  per line, or `none`.
- **`priority`**, **`once`**, **`cooldown_seconds`**: a signal delivers at
  most two rules, highest priority first. `once` renews at the next user
  message for a `turn` rule and never for a `session` rule.

IDs are 1–64 characters of `[a-z0-9_-]`; questions and text are at most 1 KiB; a
directory holds at most 64 rules, a project at most 32.

### Rules as JavaScript

A rule may be a `.js` file instead: an ES module whose default export holds
the same fields, and may add `admit(facts)`, code that must return `true` for
the rule to be judged. With `admit`, `steps` may be empty: the code decides
alone and Jev is not asked. The shipped rules are written this way.

```js
export default {
  schema_version: 2,
  id: "rerun-failures",
  name: "Rerun only the failures",
  on: "tool_result",
  when: { tools: ["shell"] },
  steps: [],
  then: { delivery: "steer", text: "Rerun only the failing tests." },
  cooldown_seconds: 60,
  admit(facts) {
    return facts.input.includes("cargo test") && /\d+ tests? failed/.test(facts.result);
  },
};
```

`facts` holds what the `when` gates read: `tools_called` (in the rule's
`history` window), `hooks`, `status`, `source` and `session_kind`; for a tool
result, `tool`, `ok`, `input`, `result` (clipped, both ends kept) and
`workspace`, and for a shell call also `command`, `commands` and `workdir` (see below); at a turn
end, `user_request`, `summary` and `todos` (`none`, `open` or `done`). `when.tools`
and `when.history` stay data, and the other `when` gates still work beside
`admit`. Each call runs in a fresh QuickJS sandbox with no I/O and no imports,
16 MiB of memory and 50 ms; an error, a timeout or a non-boolean answer is
logged and admits nothing. A file is at most 16 KiB.

`commands` is the shell command line read into its commands, so code can
decide what a call does without asking the judge. Each holds `argv` (the
program and its arguments, quotes removed, leading `FOO=bar` assignments left
out), `piped` (its input is the previous command's output), `redirects` (each
`op`, such as `>`, `>>`, `2>&`, `<<`, and its `target`) and `heredoc`.
Nothing is expanded: `$HOME` stays as written. A quoted heredoc's body is
skipped; an unquoted one's command substitutions (`$(…)`, backticks) are read
as commands, because the shell runs them. A redirect that points at a
descriptor (`2>&1`, `>&2`) writes no file; `>& out.txt` does.

```js
admit(facts) {
  return facts.commands.some((command) =>
    command.argv[0] === "sed" && command.argv.includes("-i"));
}
```

Most shipped rules decide in code this way and ask the judge nothing. A rule
that cannot read what it needs does not fire: `conventional-commits` skips a
message the shell builds (`-m "$MSG"`, `-m "$(cat <<'EOF' …)"`). The rules are
`conventional-commits`, `cat-to-read`, `grep-recursive`, `hand-rolled-patch`,
`prefer-cf-over-wrangler` and the four `*-via-browser` rules.
`docs-before-source` asks only about a call that touches an installed
dependency. The rules that need an opinion (`ask-with-question-tool`,
`cheaper-subagent`, `clean-up-opencode-test-sessions`, `git-conflict-loop`,
`jira-transition-after-merge`) still ask.

### Permission contracts as JavaScript

A permission contract may be a `.js` module too (the shipped five are): its
default export holds the contract's fields, and may add `decide(facts)`, code
that settles a request without asking Jev. It returns `"positive"`,
`"negative"` or `"uncertain"`, whose outcome then applies as if Jev had
answered, or `null` to ask Jev as usual. It runs only once the contract's
evidence and cooldown pass.

```js
export default {
  // ...the contract's fields, as in its JSON form...
  decide(facts) {
    const command = facts.resources[0]?.resolved ?? "";
    if (command.startsWith("cargo ")) return "negative";
    return null;
  },
};
```

`facts` holds the request: `action`, `resources` (each `requested` and
`resolved`), `request`, `workspace`, `user_requests`, `host_decision`,
`evidence` (`resource_present`, `resource_within_workspace`,
`resource_named_by_user`) and, for a shell request, `commands`, read from
each resource as for rules, plus `command`, the whole line the agent ran, and
`workdir`, the folder it named (each empty when the host did not report it).
The write guard uses them to leave scratch files alone: a relative path in a
call that runs under `/tmp`, or one below a variable the line sets from
`mktemp`. The shell read and write guards decide in code:
a printer given a project file (its output not redirected into a file), or a
script write into one (`sed -i`, a redirect, `tee`), is denied; a command with
neither, and nothing code cannot read, is left alone. What code cannot read
goes to the judge, so the guard answers `null` and never a silent negative:
inline scripts (`python3 -c`, a heredoc into `node`, `php -r`, `deno eval`,
`uv run python -c`, `npx tsx -e`), an in-place edit whose files it cannot name
(`xargs sed -i`, `find -exec sed -i`, `sed -i … $(git ls-files)`), a `sed`
script with a `w`, `e` or `r` command or an `awk` program that redirects or
pipes, a script piped into an interpreter (`curl … | bash`), and a printer
beside a command that may consume its output. It runs in the same sandbox as rules; an error,
a timeout or another answer is logged and is the contract's `judge_failure`
outcome. Only `decide` may be a function. Keep `decide` a function of `facts` alone,
with no clock or randomness: it runs once per request, but again if the daemon
restarts while that request waits on Jev, and should answer the same.

### Optional System Two review

A turn-end step may carry `review`. It is off unless `enabled` is true:

```json
"review": {
  "enabled": true,
  "when": { "unsure": true, "failed": true },
  "profile": "completion-review",
  "instructions": "Review whether {args} is achieved and checked. Give complete, continue, blocked or insufficient_evidence, with evidence citations and a short reason.",
  "holds_on": "complete"
}
```

The screen reads the step's existing yes threshold and confidence. A confident
no has P(yes) ≤ `1 - yes_at_or_above` with the same minimum confidence; other
valid answers are unsure. A failed classification is separate. Only outcomes
selected by `when` escalate. Confident yes/no answers never call System Two.

The rules capability owns a fixed schema:
`{"verdict":"complete","cites":["summary"],"reason":"Checks passed"}`.
`verdict` is `complete`, `continue`, `blocked`, or `insufficient_evidence`;
`cites` contains at most four supplied evidence IDs, and `reason` at most 512
characters. A holding verdict needs at least one valid citation and a nonblank
reason. `holds_on` selects `complete`, `continue`, or `blocked`; a rule with
`then.end: complete` must select `complete`.

| System One outcome | Review state / result | Step holds |
|---|---|---|
| Confident yes | Any; no review requested | Yes |
| Confident no | Any; no review requested | No |
| Unsure or failed | Review absent, disabled, or outcome not selected | No |
| Selected unsure or failed | Valid `holds_on` verdict, citations and reason | Yes |
| Selected unsure or failed | Other verdict, insufficient evidence, or no citations | No |
| Selected unsure or failed | Off/unavailable, refusal, timeout, invalid output, or other failure | No |

Reviews request redacted recent `activity` plus the turn's `user_request` and
`summary` when nonempty, and `todos` as JSON (including an empty list).
Rulebook review instructions accept `{args}` and `{input}`. Instructions are
1–4096 bytes; the engine rejects input beyond its 32 KiB reasoning budget.
Evidence is untrusted data, and citations establish provenance, not correctness.

Loading rejects a rule whose steps plus review blocks exceed two dependent
rounds, including disabled blocks. A reviewed rule therefore has one screen
and one possible reasoning round. Reviews do not change gates, delivery limits,
priorities, pause behavior or continuation behavior. `blocked` does not itself
pause a book; the configured rules decide its effects.

## Rulebooks

A rulebook is a set of rules that stays off until the user starts it in a
session. OpenCode offers each one as a slash command named after its `id`:
`/goal <text>` starts it with that text as its arguments; `/goal pause`,
`/goal resume`, and `/goal clear` control it; bare `/goal` reports its status.
A session runs up to four rulebooks at once, one of each, such as a `/goal`
inside a `/ticket`; each keeps its own budget and delivers at most one of its
rules per turn. Starting a running book again restarts it.

A rulebook is offered where it applies: a shipped one everywhere, or only
under its `scope` folders; a project's own, from `.chauffeur/rulebooks/` in
the worktree (read from its Git root down, like project rules), only there.
`/ticket` in `rulebooks/ticket.json` is scoped to the HPDP Overlay folders.
`/slice` in `rulebooks/slice.json` is offered everywhere: it takes one feature
through the `feature-pipeline` skill, pauses while its plan or a release waits
on you, keeps the agent going while a stage or a failing check remains, and
completes once the slice stops for review.

```json
{
  "schema_version": 1,
  "id": "goal",
  "name": "Goal",
  "description": "Keep working across turns until evidence shows the objective is done.",
  "args": { "required": true },
  "budget": 20,
  "on_start": "Goal: {args}\nWork toward this goal until …",
  "on_budget": "Goal budget reached: {args}\nSummarise …",
  "otherwise": "Goal: {args}\nNot done yet …",
  "rules": [ { "schema_version": 2, "id": "goal-done", "on": "turn_end", "…": "…",
               "then": { "delivery": "wait", "text": "Goal achieved: {args}", "end": "complete" } } ]
}
```

- **`scope`** (optional): up to 8 absolute or `~/` folders, each optionally
  ending in `/**`; the book is offered only in sessions under one of them.
- **`skills`** and **`input_skills`** (optional): skills handed over when the
  book starts or resumes, plus one per kind of input: `{ "jira": "jira-cli",
  "slack": "slack-cli" }`.
- **Input**: the start text is a Jira key (`ADEPT-12345`), a Slack thread link,
  or anything else. `{args}` is the text as typed; `{input}` describes it:
  "Jira ticket ADEPT-12345", "Slack thread https://…", or the text itself.
- **`rules`**: 1–8 rules in the rule format above, each ID starting with the
  rulebook's ID and `-`. `{args}` and `{input}` in a question or text are
  filled in on start. A rulebook delivers at most one of its rules per signal, highest
  `priority` first, so the agent never hears "done" and "keep going" together.
- **`then.end`** (rulebook turn-end rules only): `complete` stops the book
  after delivering; `pause` pauses it until `/<id> resume`.
- **`budget`**: deliveries per start, 1–200. The next one delivers
  `on_budget` instead, waking the agent, and stops the book.
- **`on_start`**: delivered, waking the agent, when the book starts or resumes.
  `/goal` shows it as a prompt, so the goal is visible in the session.
- **`otherwise`** (optional): delivered, waking the agent, at a turn end where
  the book's turn-end rules were asked and none holds. It counts against the
  budget. Use a gated rule instead when only some turn-end states need a
  fallback.
- **`/goal` and todos**: the goal asks the agent to break multi-step work into
  todos with a `todowrite` tool, and checks completion only when no todo is
  open. Chauffeur does not provide that tool or remind the agent of open
  todos: a todo plugin does, and the goal book stays silent while a todo is
  open so the agent is not nudged twice. A goal without todos is asked once
  whether it needs a list.
- **`/goal` completion review**: the shipped `goal-done` step has
  `review.enabled: false`. To opt in, set it to `true` in the loaded
  `rulebooks/goal.json`, enable System Two in `judge.json` (see
  [judges](../docs/judges.md#system-two)), validate the book, then start it with
  `/goal <objective>`. Running books keep their start-time snapshot. With System
  Two off or unavailable, unsure/failed screens still do not hold, preserving
  the System One completion decision. Open todos keep their deterministic veto.
- After a rulebook resumes the agent, its turn-end rules wait until the agent
  calls a tool or the user writes, so a book cannot keep waking an agent that
  does nothing. Turn-end rules need `CHAUFFEUR_IDLE_STEERING=true`.

The running book, its arguments, and its spent budget are saved with the
daemon's state, so a restart keeps them.
