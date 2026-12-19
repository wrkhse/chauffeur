# chauffeur-bench

Compares OpenCode setups on a suite of coding tasks:

- **base**: plain OpenCode, with the Chauffeur plugin disabled.
- **full**: OpenCode with Chauffeur.
- **handicaps**: Chauffeur with one capability left out (`no-rules`, …).

Each run gives one task's prompt to `opencode run` in a fresh copy of the task
repo, then runs the task's hidden check. The harness records whether the check
passed, wall time and tool calls from OpenCode's JSON events, tokens, cost and
steps from the session it created (OpenCode 2's events carry no usage), what
each request was made of from a probe plugin, and for Chauffeur variants what
Chauffeur did (Jev calls and latency, skills attached, tools hidden or revealed,
steers, permission decisions) from the daemon's audit log.

## Prerequisites

- `opencode` and `chauffeur` on `PATH` (or pass `--opencode BIN` / `--chauffeur BIN`).
- The Chauffeur OpenCode plugin installed globally. Base runs disable it per
  project with `"-chauffeur"`.
- `GEMINI_API_KEY` in the environment: each Chauffeur run starts its own
  daemon, which needs it for the default Gemini judge. The daemon loads this checkout's `skills/`
  (or `CHAUFFEUR_SKILLS_DIR`) and a config folder of the run's own, so your
  `~/.config/chauffeur` rules and overrides never reach a benchmark.
- Credentials for the model provider (the default model is `openai/gpt-6-luna`).
- `git`, `sh`, `pgrep`, and `kill`.

## Inputs

- `variants.json`: `[{ "id": "base", "chauffeur": false }, { "id": "no-rules", "chauffeur": true, "disable": ["rules"] }, …]`.
  `disable` is required when `chauffeur` is true. An optional `env` object adds
  environment variables for OpenCode, such as `hybrid`'s
  `"CHAUFFEUR_HOST_SKILLS": "keep"`: Chauffeur attaches skills and OpenCode keeps
  its own skill tool and skill list. An optional `config` names a folder of
  Chauffeur overrides, relative to the suite root, copied into the run's config
  folder: `{ "id": "codemode-trim", "chauffeur": true, "disable": [], "config":
  "variants/codemode-trim" }` with `variants/codemode-trim/tool-exposure.json`. The
  `top-1`, `top-3` and `top-5` variants list that many skills for the agent to pick. An
  optional `plugins` list keeps global plugins a run otherwise disables
  (`ntfy-notify`, `optmem`, `sourcefed`): `"plugins": ["sourcefed"]`.
- `tasks/<id>/task.json`: `{ "prompt", "check": [argv…], "timeout_seconds", "tags" }`, beside:
  - `repo/`: starting files.
  - `hidden/` (optional): copied over the agent's work before the check.
  - `bin/` (optional): stubs prepended to `PATH` for the agent and the check; they append their argv to `$BENCH_LOG`.
  - `solution/` (optional): an overlay that makes the check pass, with an optional `.solve.sh` run in the repo copy.
  - `outside/` (optional): copied beside the repo; the prompt's `{outside}` names it and commands see `BENCH_OUTSIDE`.
  - `mcp/<server>.json` (optional): a stub MCP server registered in the run's
    `.opencode/opencode.jsonc`, so the task can need a Code Mode namespace. The
    file lists the server's tools with canned replies (`{field}` filled from the
    call's string arguments): `{ "tools": [{ "name": "search", "description":
    "…", "input": { …JSON schema… }, "reply": "…" }] }`. The stub
    (`stubs/mcp_stub.py`) appends each call to `$BENCH_LOG` as
    `["mcp", "<server>", "<tool>", {arguments}]`, beside the `bin/` stubs' argv
    lines.

Both files are parsed strictly: unknown fields are errors.

## Harbor

The tasks also run in [Harbor](https://harborframework.com), one Docker
container per trial. Install Harbor once with `uv tool install harbor`; Docker
must be running.

`export` writes each task as a Harbor task: `instruction.md` (the prompt, with
`{outside}` as `/outside`), `task.toml` (the agent's timeout; the verifier
shares the agent's container; each `mcp/<server>.json` as a stdio MCP server),
`environment/Dockerfile` (Node 24 and Python on Debian, `bin/` stubs first on
`PATH`, `BENCH_LOG` at `/var/bench/bench.log`, the repo committed in `/app`),
`tests/test.sh` (`hidden/` over the agent's work, then the check: reward 1 when
it exits 0, else 0) and `solution/solve.sh` (the overlay, then `.solve.sh`).

```sh
cargo run -q -p chauffeur-bench -- export --out /tmp/chauffeur-harbor
harbor run -p /tmp/chauffeur-harbor -a oracle

# The same proof as verify, in Harbor: its nop agent scores 0 on every task
# and its oracle, running solve.sh, scores 1
cargo run -q -p chauffeur-bench -- verify --harbor harbor --parallel 6
```

### Comparing variants in Harbor

`harbor-run` runs every task once per variant per round, one Harbor job per
variant and round, with each round starting one variant later so a slow hour
is shared out. Run again into the same `--out`, it reads the jobs Harbor
finished (their `result.json` has a `finished_at`) instead of running them, so
a stopped run picks up where it left off; move a job stopped part way out of
`jobs/` first, since Harbor will not resume it under other options. Finished
jobs are checked again on resume: move a job with a uniform exception out of
`jobs/` after fixing the underlying problem to run it again.
Variants come from `variants.json`: `base` is plain OpenCode V2,
the others load Chauffeur from the Linux tarball `harbor/build.sh` writes, with
their `disable` list and `config` folder. Chauffeur's plugin dependencies install
during Harbor's agent setup, outside the reported agent execution time. The agent reads `GEMINI_*`, `TYPESAFE_*`,
`SUBQ_*` and `FASTINO_*` from Harbor's own environment for the judges, so no secret goes
on a command line; Harbor passes the model's own key. Harbor has no
`opencode-go` provider, so for those models `harbor-run` passes
`--api-key-name OPENCODE_API_KEY` and Harbor reads the key from its environment.
A variant's `env` goes on Harbor's command line, so it may hold only the names in
`harbor_run::VARIANT_ENV`: `CHAUFFEUR_HOST_SKILLS`, the judge, ranking,
embeddings and idle-steering settings, `RUST_LOG` and `RUST_BACKTRACE`. None is
a secret; any other name stops the run before it starts.
A free model (SubQ Savant) reports no cost: give
`--price-in 0 --price-out 0 --price-cache 0` to declare every token price free.
Trials with no usage then do not stop the run, but a missing trial or invalid
reported cost still does. A pilot with unknown usage still cannot provide a cost
estimate.

```sh
# A pilot: one trial runs without an estimate; past its cap, the report says so
cargo run -q -p chauffeur-bench -- harbor-run --tasks fix-failing-test --variants full \
  --trials 1 --model opencode-go/subq-savant-1.4-free --tarball harbor/dist/chauffeur-0.1.0-linux-arm64.tar.gz \
  --max-usd 0.5 --out harbor-pilot

# What it would run and cost, estimated from a pilot's trials; spends nothing
cargo run -q -p chauffeur-bench -- harbor-run --dry-run --variants base,full \
  --trials 3 --model opencode-go/subq-savant-1.4-free --estimate-from harbor-pilot

# The run: --max-usd and, beyond one trial, --estimate-from are required. It
# stops before a job that would pass the cap, and after a missing trial or a
# trial with unknown cost, except unknown usage at explicitly all-zero prices.
# It also stops when at least three trials all have the same exception, or
# when Chauffeur's judge fails in more than half of a job's trials.
# Prices (dollars per million tokens) cost trials that reported tokens only.
cargo run -q -p chauffeur-bench -- harbor-run --variants base,full --trials 3 \
  --model opencode-go/subq-savant-1.4-free --tarball harbor/dist/chauffeur-0.1.0-linux-arm64.tar.gz \
  --max-usd 5 --estimate-from harbor-pilot --out harbor-results

# Rebuild the report, or compare two variants of it
cargo run -q -p chauffeur-bench -- harbor-report harbor-results --compare base,full
```

`report.md` gives each variant's pass rate with a 95% Wilson interval, broken
trials (no reward), mean cost, agent time and tokens; then each variant against
the first, paired by task and round: the pairs only one side passed with
McNemar's exact p value, and the mean paired difference in cost and agent time
with a 95% bootstrap interval. A difference counts as significant when p < 0.05
or the interval leaves out zero.

## Commands

```sh
# Tasks (id, timeout, tags) and variants
cargo run -q -p chauffeur-bench -- list

# Offline sanity: each task's check fails on the starting repo and passes with
# its solution (solution, then hidden, then the check). Exits 1 on a bad task.
cargo run -q -p chauffeur-bench -- verify
cargo run -q -p chauffeur-bench -- verify --tasks fix-failing-test

# Smoke run: one task, base against full, once
cargo run -q -p chauffeur-bench -- run --tasks fix-failing-test --variants base,full --repeats 1

# The full suite (defaults: all tasks, all variants, --repeats 3, --parallel 2)
cargo run -q -p chauffeur-bench --release -- run --out ~/.local/state/chauffeur/bench/suite-1

# Rebuild the report from results.jsonl
cargo run -q -p chauffeur-bench -- report ~/.local/state/chauffeur/bench/suite-1

# What each variant's requests are made of: a one-word task per variant, then
# the "First request" table (the first variant is the control)
cargo run -q -p chauffeur-bench --release -- prompt --variants full,codemode-trim --model anthropic/claude-opus-5-5

# Delete the OpenCode sessions a results folder's runs created
cargo run -q -p chauffeur-bench -- clean ~/.local/state/chauffeur/bench/suite-1
```

**Clean up** with `clean` before deleting a results folder: the sessions live in
OpenCode's database and the folder holds their ids. OpenCode keeps each run's
project (it has no API to remove one).

`run` flags: `--tasks a,b`, `--variants a,b`, `--repeats N`, `--parallel N`
(1–16), `--model provider/model`, `--out DIR` (default
`$XDG_STATE_HOME/chauffeur/bench/<UTC timestamp>`, else under
`~/.local/state`), `--chauffeur BIN`, `--opencode BIN`. Every command takes
`--root DIR` to use a suite outside `bench/`.

`--out` must not be inside a git checkout: the agent would see the checkout
(such as `bench/tasks/`) and could fix the source task instead of its copy.

Runs share OpenCode's session database, so they appear in its session list: a
private `OPENCODE_DB` loses the provider logins and `-m` falls back to the
default model.

Jobs are ordered round-robin across variants (repeat, then task, then variant),
so a partial run still compares the variants on the same tasks.

**Resuming.** Rerun with the same `--out`: a job whose `result.json` exists is
skipped, and an unfinished job folder is cleared and rerun. A run that failed in
the harness (for example, a daemon that never became healthy) also writes
`result.json` with its `error`; delete that run folder to retry it.

**Stopping.** Ctrl-C reaches OpenCode and the daemons through the terminal's
process group. On errors, timeouts, or panics the harness kills each child's
whole process tree. Nothing survives a `kill -9` of the harness itself; check
with `pgrep -fl "chauffeur daemon"` after one.

## One run

1. Copy `repo/`, write `.opencode/opencode.jsonc` with the plugin list, and
   commit it in a fresh git repo. The list disables every optional plugin the
   variant does not keep, and Chauffeur for base: base is
   `["-chauffeur", "-ntfy-notify", "-optmem", "-sourcefed"]`.
2. Chauffeur variants: copy the variant's `config` into `<run>/config`, start
   `chauffeur daemon --port <free port>` with `CHAUFFEUR_STATE_DIR=<run>/state`,
   `CHAUFFEUR_CONFIG_DIR=<run>/config`, `CHAUFFEUR_SKILLS_DIR=<skills>`,
   `CHAUFFEUR_DISABLE=<csv>`, `CHAUFFEUR_SOURCEFED=off`,
   `CHAUFFEUR_IDLE_STEERING=true`, and wait up to 15 s for `health`.
3. `opencode run --standalone --format json -m <model> <prompt>`, without
   `--auto`: headless OpenCode rejects every request that would ask the user,
   unless Chauffeur's permission capability allows it. Run with
   `BENCH_LOG`, the task's `bin/` on `PATH`, and for
   Chauffeur variants `CHAUFFEUR_DAEMON_URL` and `CHAUFFEUR_DISABLE`. Killed at
   `timeout_seconds`. The daemon is stopped when OpenCode exits.
4. Read the session's tokens, cost and steps with `opencode api get
   /api/session/<id>` and `.../context` (saved as `session.json` and
   `context.json`).
5. Copy `hidden/` over the repo and run the check (at most 10 minutes); exit 0
   passes. The check runs even when the agent timed out.
6. Write `result.json` and append it to `results.jsonl`.

**The probe.** Every run loads `probe/index.js` from `<run>/probe/` (listed last
in the plugin list, outside the repo). It appends one line per agent request,
as sent to the provider over HTTP or WebSocket, to `<run>/requests.jsonl`: the
size of each system section (split at `#` and `##` headings and top-level tags
such as `<available_skills>`), each tool definition, and the history. Before
the first request it waits until no MCP server is pending and the tool list has
been stable for a second (at most 30 s), so the Code Mode catalog does not
depend on how fast servers connect. `BENCH_PROBE_BODY=1` also saves the first
request body as `requests.jsonl.first.json`. Provider plugins that rewrite the
body inside their own `fetch` (the Anthropic auth plugin) act after the probe;
the provider's token counts include their additions.

## Output

```
<out>/
  results.jsonl          one result per finished run, appended as runs finish
  report.md              summary, pass matrix, Chauffeur activity, vs base
  runs/<variant>/<task>/<repeat>/
    repo/                the agent's working copy
    events.jsonl         OpenCode's JSON events (stdout)
    stderr.log           OpenCode's stderr
    check.log            the check's output
    bench.log            $BENCH_LOG: calls to the task's stub commands
    daemon.log           the daemon's output (Chauffeur variants)
    config/              the daemon's config folder: the variant's overrides
    state/               the daemon's state, including audit.jsonl
    probe/               the probe plugin
    requests.jsonl       the probe's record of each agent request
    session.json         the session's totals, from OpenCode's API
    context.json         the session's messages with each step's tokens
    result.json
```

`report.md` is built only from `results.jsonl`. Pass rates and means cover
completed runs; harness errors are counted separately.

## Cost and time

The full suite is 15 tasks × 7 variants × 3 repeats = **315 runs**. With the
default `--parallel 2` and runs of a few minutes each, expect several hours;
the model cost is roughly 315 × one run's cost (see the Cost column of a smoke
run). Start with a smoke run, check `report.md`, then launch the suite with an
explicit `--out` so it can be resumed. Raise `--parallel` only as far as the
provider's rate limits allow: throttled runs inflate wall time and retries.


## Rule ablation

### Separate rules suite

The five tasks under `bench/rules/tasks/` are a separate suite: the default
`bench/tasks/` set and its previous results are unchanged. The rules root has
its own variants (`base`, `full`, `no-rules`, `no-permission`, and
`no-write-rules`) and reuses the Harbor agent via `rules/harbor`.

```sh
cargo run -q -p chauffeur-bench -- --root bench/rules list
cargo run -q -p chauffeur-bench -- --root bench/rules verify
cargo run -q -p chauffeur-bench -- --root bench/rules harbor-run --tasks trace-default-port \
  --variants full --trials 1 --model MODEL --tarball /absolute/path/to/chauffeur.tar.gz \
  --max-usd 0.5 --out /absolute/path/to/rules-pilot
# Use the pilot for --estimate-from when running multiple trials/variants.
cargo run -q -p chauffeur-bench -- --root bench/rules harbor-run \
  --variants base,full,no-rules,no-permission,no-write-rules --trials 3 \
  --model MODEL --tarball /absolute/path/to/chauffeur.tar.gz --max-usd 5 \
  --estimate-from /absolute/path/to/rules-pilot --out /absolute/path/to/rules-results
```

The trace tasks invite reading source and config with shell printers
(`cat-to-read` and `shell-file-read-guard`); the two multi-file edits invite
in-place or scripted changes (`hand-rolled-patch` and
`shell-file-write-guard`); and `locate-order-backlog` invites a recursive
search amid a large vendored reference tree (`grep-recursive`). The graders
check results, not tool choices; a trigger is possible, not guaranteed.
The rules are tool-result steers, while the permission guards can deny a
matching shell command before it runs; inline scripts can go to the judge.

A variant can leave out one rule or permission contract by `capability/id`:
`{ "id": "no-hand-rolled-patch", "chauffeur": true, "disable": ["rules/hand-rolled-patch"] }`
(the daemon's `CHAUFFEUR_DISABLE`; a misspelt ID stops it at startup). Run such variants beside
`full` and `harbor-report` adds:

- **Rules in full**: per trial, how often the judge was asked about each rule and contract, how often
  it said yes, its share of judge time and an estimate of its judge tokens. A rule pays these on every
  matching signal, even when it never acts.
- **One section per ablation**: the variant minus `full`, per task-and-round pair, in pass rate
  (McNemar), cost, agent time and judge time; over every pair, and over the pairs where the left-out
  rule said yes in `full`, the only ones it could have changed.

The `idle` variant disables the bench's five comparison capabilities. The daemon core's
irreversible-harm backstop still runs and can judge; it is not a capability and cannot be
disabled. Run `idle` beside `base` to measure loading Chauffeur plus that backstop.
Trials where nothing is judged write no audit log; `harbor-report` scores them when
`agent/chauffeur/state.json` shows the daemon ran. Without that state file, a missing
audit log leaves the trial unscored, as it does for other Chauffeur variants.

A trial whose judge failed (at least 3 failed calls and a fifth of them) is not scored: Chauffeur ran
blind in it. The report counts it under "judge failed", and a Harbor run stops after a job where most
trials were blind.

`bulk-header-update` and `convert-config-timeouts` tempt a scripted edit (`sed -i`, a Python
rewrite) whose naive form breaks a record the check guards, for the write rules
(`rules/hand-rolled-patch`, `permission/shell-file-write-guard`).
