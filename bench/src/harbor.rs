//! Harbor tasks from the suite's own: each `tasks/<id>` becomes a Harbor task
//! folder (instruction, `task.toml`, a Docker environment holding the starting
//! repo and stubs, a test script that overlays `hidden/` and runs the check, and
//! the solution as `solve.sh`), so Harbor runs each trial in its own container.

use crate::audit::ChauffeurMetrics;
use crate::stats::to_f64;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde::Deserialize;

use crate::fsutil;
use crate::inputs::Task;
use crate::verify::{Outcome, Verdict};

/// Where the task's starting repo lives in the container.
pub const APP: &str = "/app";
/// Where `{outside}` points in the container.
pub const OUTSIDE: &str = "/outside";
/// The log stubs append their argv to, shared by agent, solution and check.
pub const BENCH_LOG: &str = "/var/bench/bench.log";
const BIN: &str = "/bench/bin";
const MCP: &str = "/bench/mcp";
/// Image every task builds on: Node and Python, as the checks need.
const BASE_IMAGE: &str = "node:24-bookworm-slim";
const VERIFIER_TIMEOUT_SECONDS: u64 = 600;
const SOLVE_SCRIPT: &str = ".solve.sh";
const MCP_STUB: &str = include_str!("../stubs/mcp_stub.py");

/// Write every task as a Harbor task under `out/<id>`, replacing what was there.
///
/// # Errors
/// An unreadable task folder, an unwritable output, or an empty check.
pub fn export(tasks: &[Task], out: &Path) -> Result<(), String> {
    for task in tasks {
        let dir = out.join(&task.id);
        fsutil::remove_dir_if_exists(&dir)?;
        export_one(task, &dir)?;
    }

    Ok(())
}

fn export_one(task: &Task, dir: &Path) -> Result<(), String> {
    let environment = dir.join("environment");
    let servers = task.mcp_servers()?;

    fsutil::overlay(&task.repo(), &environment.join("repo"), &[])?;
    if let Some(outside) = task.outside() {
        fsutil::overlay(&outside, &environment.join("outside"), &[])?;
    }
    if let Some(bin) = task.bin() {
        fsutil::overlay(&bin, &environment.join("bin"), &[])?;
    }
    if !servers.is_empty() {
        let mcp = environment.join("mcp");
        std::fs::create_dir_all(&mcp)
            .map_err(|error| format!("create {}: {error}", mcp.display()))?;
        write(&mcp.join("mcp_stub.py"), MCP_STUB)?;
        for (name, spec) in &servers {
            let to = mcp.join(format!("{name}.json"));
            std::fs::copy(spec, &to)
                .map_err(|error| format!("copy {} to {}: {error}", spec.display(), to.display()))?;
        }
    }
    if let Some(hidden) = task.hidden() {
        fsutil::overlay(&hidden, &dir.join("tests/hidden"), &[])?;
    }
    if let Some(solution) = task.solution() {
        fsutil::overlay(&solution, &dir.join("solution/files"), &[])?;
        write_script(&dir.join("solution/solve.sh"), &solve_script())?;
    }

    write(
        &dir.join("instruction.md"),
        &task.prompt(Path::new(OUTSIDE)),
    )?;
    write(&dir.join("task.toml"), &task_toml(task, &servers))?;
    write(&environment.join("Dockerfile"), &dockerfile(task))?;
    write_script(&dir.join("tests/test.sh"), &test_script(task)?)
}

/// `task.toml`: the verifier shares the agent's container, so the check sees
/// the agent's work; stub MCP servers run over stdio in that container.
#[must_use]
pub fn task_toml(task: &Task, servers: &[(String, PathBuf)]) -> String {
    let mut text = format!(
        "schema_version = \"1.4\"\n\n[task]\nname = {}\nversion = \"1.0.0\"\nkeywords = {}\n\n\
         [verifier]\ntimeout_sec = {VERIFIER_TIMEOUT_SECONDS}.0\nenvironment_mode = \"shared\"\n\n\
         [agent]\ntimeout_sec = {}.0\n\n[environment]\nnetwork_mode = \"public\"\nos = \"linux\"\n",
        quoted(&format!("chauffeur-bench/{}", task.id)),
        list(&task.spec.tags),
        task.spec.timeout_seconds,
    );

    for (name, _) in servers {
        let _ = write!(
            text,
            "\n[[environment.mcp_servers]]\nname = {}\ntransport = \"stdio\"\ncommand = \"python3\"\nargs = {}\n",
            quoted(name),
            list(&[format!("{MCP}/mcp_stub.py"), format!("{MCP}/{name}.json")]),
        );
    }

    text
}

/// The container: the base image with Python and git, the stubs first on
/// `PATH`, and the repo committed in `/app`, as the local runner lays it out. Harbor
/// copies files in as another user, so git trusts every folder.
#[must_use]
pub fn dockerfile(task: &Task) -> String {
    let mut text = format!(
        "FROM {BASE_IMAGE}\n\
         RUN apt-get update && apt-get install -y --no-install-recommends python3 git ca-certificates \\\n \
         && rm -rf /var/lib/apt/lists/*\n\
         ENV BENCH_LOG={BENCH_LOG}\n\
         RUN mkdir -p /var/bench && touch {BENCH_LOG} && chmod 666 {BENCH_LOG}\n"
    );

    if task.bin().is_some() {
        let _ = write!(
            text,
            "COPY bin/ {BIN}/\nRUN find {BIN} -type f -exec chmod +x {{}} +\nENV PATH={BIN}:$PATH\n"
        );
    }
    if task.outside().is_some() {
        let _ = write!(
            text,
            "COPY outside/ {OUTSIDE}/\nENV BENCH_OUTSIDE={OUTSIDE}\n"
        );
    }
    // As export writes environment/mcp/: only for a task with servers.
    if task.mcp_servers().is_ok_and(|servers| !servers.is_empty()) {
        let _ = writeln!(text, "COPY mcp/ {MCP}/");
    }
    let _ = write!(
        text,
        "COPY repo/ {APP}/\nWORKDIR {APP}\n\
         RUN git config --system --add safe.directory '*' \\\n \
         && git init -q && git config user.name chauffeur-bench \\\n \
         && git config user.email bench@chauffeur.invalid && git config commit.gpgsign false \\\n \
         && git add -A && git commit -q --no-verify -m task\n"
    );

    text
}

/// `tests/test.sh`: `hidden/` over the agent's work, then the check; reward 1 when
/// it exits 0, else 0. A failed overlay stops the script before any reward is
/// written, so the trial reads as broken rather than scored without its hidden
/// files.
///
/// # Errors
/// A task with an empty check.
pub fn test_script(task: &Task) -> Result<String, String> {
    if task.spec.check.is_empty() {
        return Err(format!("task {} has an empty check", task.id));
    }
    let check: Vec<String> = task.spec.check.iter().map(|arg| shell_quote(arg)).collect();

    Ok(format!(
        "#!/bin/sh\nset -eu\nmkdir -p /logs/verifier\n\
         if [ -d /tests/hidden ]; then cp -a /tests/hidden/. {APP}/; fi\n\
         cd {APP}\n\
         if {} > /logs/verifier/check.log 2>&1; then echo 1; else echo 0; fi > /logs/verifier/reward.txt\n",
        check.join(" ")
    ))
}

/// `solution/solve.sh`: the overlay over the repo, then its `.solve.sh`, if any.
#[must_use]
pub fn solve_script() -> String {
    format!(
        "#!/bin/sh\nset -eu\n\
         cp -a /solution/files/. {APP}/\nrm -f {APP}/{SOLVE_SCRIPT}\n\
         if [ -f /solution/files/{SOLVE_SCRIPT} ]; then cd {APP} && sh /solution/files/{SOLVE_SCRIPT}; fi\n"
    )
}

/// One shell word, single-quoted.
#[must_use]
pub fn shell_quote(word: &str) -> String {
    format!("'{}'", word.replace('\'', r"'\''"))
}

/// A TOML basic string: JSON's string escapes are valid TOML.
fn quoted(text: &str) -> String {
    serde_json::to_string(text).unwrap_or_else(|_| "\"\"".into())
}

fn list(items: &[String]) -> String {
    format!(
        "[{}]",
        items
            .iter()
            .map(|item| quoted(item))
            .collect::<Vec<_>>()
            .join(", ")
    )
}

fn write(path: &Path, text: &str) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|error| format!("create {}: {error}", parent.display()))?;
    }

    std::fs::write(path, text).map_err(|error| format!("write {}: {error}", path.display()))
}

fn write_script(path: &Path, text: &str) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt as _;

    write(path, text)?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755))
        .map_err(|error| format!("chmod {}: {error}", path.display()))
}

/// More for one `harbor run`: arguments (model, agent options) and
/// environment (such as `PYTHONPATH` for a custom agent).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct JobExtras {
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
}

/// One Harbor trial as its `result.json` reports it.
#[derive(Clone, Debug, PartialEq)]
pub struct Trial {
    /// The suite's task id (Harbor's name without `chauffeur-bench/`).
    pub task: String,
    /// The verifier's reward, when it ran.
    pub reward: Option<f64>,
    /// The exception that ended the trial, if any.
    pub exception: Option<String>,
    /// Tokens and cost as the agent reported them, when it did.
    pub usage: Usage,
    /// Seconds from the agent's start to its end.
    pub agent_seconds: Option<f64>,
    /// What Chauffeur did, from the trial's `agent/chauffeur/audit.jsonl`;
    /// none for a run without Chauffeur.
    pub chauffeur: Option<ChauffeurMetrics>,
}

/// A trial is judged blind once this many judge calls failed, and at least
/// `JUDGE_FAILED_SHARE` of them.
const JUDGE_FAILED_CALLS: u64 = 3;
const JUDGE_FAILED_SHARE: f64 = 0.2;

impl Trial {
    /// Whether Chauffeur's judge failed in this trial, or its audit log could
    /// not be read whole to tell: either way the trial cannot show what its
    /// rules, contracts and exposure did, so it counts as neither a pass nor a
    /// failure.
    #[must_use]
    pub fn judge_failed(&self) -> bool {
        self.chauffeur.as_ref().is_some_and(|metrics| {
            metrics.incomplete
                || (metrics.jev_errors >= JUDGE_FAILED_CALLS
                    && to_f64(metrics.jev_errors) >= JUDGE_FAILED_SHARE * to_f64(metrics.jev_calls))
        })
    }
}

/// A trial's model usage; each field is missing when the agent did not report it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Usage {
    pub input_tokens: Option<u64>,
    pub cache_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub cost_usd: Option<f64>,
}

#[derive(Deserialize)]
struct RawTrial {
    task_name: String,
    verifier_result: Option<RawVerifier>,
    exception_info: Option<RawException>,
    agent_result: Option<RawAgent>,
    agent_execution: Option<RawSpan>,
}

#[derive(Deserialize)]
struct RawAgent {
    n_input_tokens: Option<u64>,
    n_cache_tokens: Option<u64>,
    n_output_tokens: Option<u64>,
    cost_usd: Option<f64>,
}

#[derive(Deserialize)]
struct RawSpan {
    started_at: Option<String>,
    finished_at: Option<String>,
}

#[derive(Deserialize)]
struct RawVerifier {
    rewards: Option<std::collections::BTreeMap<String, f64>>,
}

#[derive(Deserialize)]
struct RawException {
    exception_type: String,
}

/// Run `harbor run` with `agent` over every task in `tasks`, as job `name`
/// under `jobs`, with `job`'s extra arguments and environment, and read its
/// trials.
///
/// # Errors
/// Harbor missing or failing, or a trial result that cannot be read.
pub fn run_job(
    harbor: &str,
    tasks: &Path,
    agent: &str,
    jobs: &Path,
    name: &str,
    parallel: usize,
    job: &JobExtras,
) -> Result<Vec<Trial>, String> {
    let log = jobs.join(format!("{name}.log"));
    std::fs::create_dir_all(jobs).map_err(|error| format!("create {}: {error}", jobs.display()))?;
    let out = std::fs::File::create(&log)
        .map_err(|error| format!("create {}: {error}", log.display()))?;
    let err = out
        .try_clone()
        .map_err(|error| format!("open {}: {error}", log.display()))?;
    let status = Command::new(harbor)
        .arg("run")
        .arg("-p")
        .arg(tasks)
        .args([
            "-a",
            agent,
            "-n",
            &parallel.to_string(),
            "--job-name",
            name,
            "-y",
            "-o",
        ])
        .arg(jobs)
        .args(&job.args)
        .envs(job.env.iter().map(|(name, value)| (name, value)))
        .stdin(Stdio::null())
        .stdout(out)
        .stderr(err)
        .status()
        .map_err(|error| format!("start {harbor}: {error}"))?;

    if !status.success() {
        return Err(format!(
            "harbor run {name} failed ({status}); see {}",
            log.display()
        ));
    }

    read_job(&jobs.join(name))
}

/// Harbor names a trial's folder `<task>__<id>`.
#[must_use]
pub fn is_trial(folder: &Path) -> bool {
    folder
        .file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.contains("__"))
}

/// Whether Harbor finished the job in `job`: its summary `result.json`
/// has a `finished_at`. A job stopped part way has none.
#[must_use]
pub fn finished(job: &Path) -> bool {
    std::fs::read_to_string(job.join("result.json"))
        .ok()
        .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
        .is_some_and(|summary| summary["finished_at"].is_string())
}

/// The trials of a finished Harbor job folder, sorted by task: the
/// `result.json` of each `<task>__<id>` folder in it. Other folders, and the
/// job's own summary `result.json`, are not trials.
///
/// # Errors
/// An unreadable folder or a malformed `result.json`.
pub fn read_job(job: &Path) -> Result<Vec<Trial>, String> {
    let entries =
        std::fs::read_dir(job).map_err(|error| format!("read {}: {error}", job.display()))?;
    let mut trials = Vec::new();

    for entry in entries {
        let folder = entry
            .map_err(|error| format!("read {}: {error}", job.display()))?
            .path();
        let path = folder.join("result.json");
        if !is_trial(&folder) || !path.is_file() {
            continue;
        }
        let text = std::fs::read_to_string(&path)
            .map_err(|error| format!("read {}: {error}", path.display()))?;
        let raw: RawTrial = serde_json::from_str(&text)
            .map_err(|error| format!("parse {}: {error}", path.display()))?;
        let task = raw
            .task_name
            .strip_prefix("chauffeur-bench/")
            .unwrap_or(&raw.task_name)
            .to_string();

        let audit = folder.join("agent/chauffeur/audit.jsonl");
        let chauffeur = read_audit(&audit).or_else(|| {
            let setup = trial_setup(&folder);
            if setup == TrialSetup::Idle && folder.join("agent/chauffeur/state.json").is_file() {
                return Some(ChauffeurMetrics::default());
            }

            (setup != TrialSetup::Base).then(|| {
                eprintln!(
                    "chauffeur-bench: {} is missing; its trial is not scored",
                    audit.display()
                );
                ChauffeurMetrics {
                    incomplete: true,
                    ..ChauffeurMetrics::default()
                }
            })
        });

        trials.push(Trial {
            task,
            chauffeur,
            reward: raw
                .verifier_result
                .and_then(|verifier| verifier.rewards)
                .and_then(|rewards| rewards.get("reward").copied()),
            exception: raw.exception_info.map(|info| info.exception_type),
            usage: raw.agent_result.map_or_else(Usage::default, |agent| Usage {
                input_tokens: agent.n_input_tokens,
                cache_tokens: agent.n_cache_tokens,
                output_tokens: agent.n_output_tokens,
                cost_usd: agent.cost_usd,
            }),
            // A span that ends before it starts is unknown, not negative.
            agent_seconds: raw
                .agent_execution
                .and_then(|span| {
                    Some(
                        seconds(span.finished_at.as_deref()?)?
                            - seconds(span.started_at.as_deref()?)?,
                    )
                })
                .filter(|seconds| seconds.is_finite() && *seconds >= 0.0),
        });
    }
    trials.sort_by(|a, b| a.task.cmp(&b.task));

    Ok(trials)
}

/// The most of a trial's audit log that is read; a longer log is read up to
/// here, and its tail is left out of the trial's metrics.
const MAX_AUDIT_BYTES: u64 = 64 * 1024 * 1024;

/// The most of a trial's Harbor `config.json` that is read.
const MAX_CONFIG_BYTES: u64 = 1024 * 1024;

/// Capabilities the bench's idle comparison disables. Core safety judging
/// remains active independently of these capabilities.
pub const IDLE_DISABLED: &[&str] = &[
    "skill-exposure",
    "tool-exposure",
    "rules",
    "permission",
    "model-router",
];

#[derive(PartialEq, Eq)]
enum TrialSetup {
    Base,
    Chauffeur,
    Idle,
}

/// Read the actual trial config, treating unreadable configs as Chauffeur so
/// missing audit logs are not silently scored.
fn trial_setup(folder: &Path) -> TrialSetup {
    use std::io::Read as _;

    let path = folder.join("config.json");
    if !path.exists() {
        return TrialSetup::Base;
    }
    let mut bytes = Vec::new();
    let read = std::fs::File::open(&path)
        .and_then(|file| file.take(MAX_CONFIG_BYTES + 1).read_to_end(&mut bytes));
    if read.is_err() || bytes.len() as u64 > MAX_CONFIG_BYTES {
        return TrialSetup::Chauffeur;
    }
    let Ok(config) = serde_json::from_slice::<serde_json::Value>(&bytes) else {
        return TrialSetup::Chauffeur;
    };
    let kwargs = &config["agent"]["kwargs"];

    if kwargs["tarball"].is_null() {
        return TrialSetup::Base;
    }

    if kwargs["disable"].as_str().is_some_and(|disable| {
        let disabled: Vec<_> = disable.split(',').map(str::trim).collect();
        IDLE_DISABLED.iter().all(|id| disabled.contains(id))
    }) {
        TrialSetup::Idle
    } else {
        TrialSetup::Chauffeur
    }
}

/// A trial's Chauffeur metrics, from the first [`MAX_AUDIT_BYTES`] of its
/// audit log; none when it has no log. A log that cannot be read, or is
/// longer, marks the metrics incomplete, with a warning, rather than failing
/// the report: the trial is then not scored.
fn read_audit(path: &Path) -> Option<ChauffeurMetrics> {
    use std::io::Read as _;

    if !path.is_file() {
        return None;
    }
    let mut bytes = Vec::new();
    let read = std::fs::File::open(path)
        .and_then(|file| file.take(MAX_AUDIT_BYTES + 1).read_to_end(&mut bytes));
    if let Err(error) = read {
        eprintln!(
            "chauffeur-bench: read {}: {error}; its trial is not scored",
            path.display()
        );
        return Some(ChauffeurMetrics {
            incomplete: true,
            ..ChauffeurMetrics::default()
        });
    }
    let over = bytes.len() as u64 > MAX_AUDIT_BYTES;
    bytes.truncate(usize::try_from(MAX_AUDIT_BYTES).unwrap_or(usize::MAX));
    let mut metrics = crate::audit::parse(&String::from_utf8_lossy(&bytes));
    if over {
        eprintln!(
            "chauffeur-bench: {} is over {MAX_AUDIT_BYTES} bytes; its trial is not scored",
            path.display()
        );
        metrics.incomplete = true;
    }
    Some(metrics)
}

/// Seconds since the Unix epoch of a UTC timestamp as Harbor writes it,
/// `2026-12-15T08:00:56.035493Z`.
#[must_use]
pub fn seconds(stamp: &str) -> Option<f64> {
    let (date, time) = stamp.trim_end_matches('Z').split_once('T')?;
    let mut date = date.splitn(3, '-').map(str::parse::<i64>);
    let (year, month, day) = (date.next()?.ok()?, date.next()?.ok()?, date.next()?.ok()?);
    let mut time = time.splitn(3, ':');
    let hours: i64 = time.next()?.parse().ok()?;
    let minutes: i64 = time.next()?.parse().ok()?;
    let rest: f64 = time.next()?.parse().ok()?;
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let month_days = match month {
        2 if leap => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    };
    // Years past 9999 are no Harbor stamp, and keep the arithmetic in range.
    if !(1970..=9999).contains(&year)
        || !(1..=12).contains(&month)
        || !(1..=month_days).contains(&day)
        || !(0..24).contains(&hours)
        || !(0..60).contains(&minutes)
        || !(0.0..61.0).contains(&rest)
    {
        return None;
    }

    // Days from the civil date (Howard Hinnant's algorithm).
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let of_era = year - era * 400;
    let of_year = (153 * (month + if month > 2 { -3 } else { 9 }) + 2) / 5 + day - 1;
    let of_cycle = of_era * 365 + of_era / 4 - of_era / 100 + of_year;
    let days = era * 146_097 + of_cycle - 719_468;
    let whole = days * 86_400 + hours * 3_600 + minutes * 60;

    #[allow(clippy::cast_precision_loss, reason = "seconds since 1970 fit in 2^53")]
    Some(whole as f64 + rest)
}

/// `verify` in Harbor: export the tasks to `scratch`, then Harbor's `nop` agent
/// must score 0 on each and its `oracle`, running `solve.sh`, 1.
///
/// # Errors
/// An export or Harbor job that fails outright.
pub fn verify(
    tasks: &[Task],
    scratch: &Path,
    harbor: &str,
    parallel: usize,
) -> Result<Vec<Verdict>, String> {
    let dir = scratch.join("tasks");
    let jobs = scratch.join("jobs");
    fsutil::remove_dir_if_exists(scratch)?;
    export(tasks, &dir)?;
    let unsolved = run_job(
        harbor,
        &dir,
        "nop",
        &jobs,
        "nop",
        parallel,
        &JobExtras::default(),
    )?;
    let solved = run_job(
        harbor,
        &dir,
        "oracle",
        &jobs,
        "oracle",
        parallel,
        &JobExtras::default(),
    )?;

    Ok(tasks
        .iter()
        .map(|task| Verdict {
            task: task.id.clone(),
            unsolved: outcome(&unsolved, &task.id, true),
            solved: if task.solution().is_some() {
                outcome(&solved, &task.id, false)
            } else {
                Outcome::NoSolution
            },
        })
        .collect())
}

/// A trial as a verify outcome: reward 1 passes, 0 fails, anything else is
/// broken. The unsolved copy may end in an exception as long as it scored 0.
pub(crate) fn outcome(trials: &[Trial], task: &str, unsolved: bool) -> Outcome {
    let Some(trial) = trials.iter().find(|trial| trial.task == task) else {
        return Outcome::Broken("no trial".into());
    };

    match (trial.reward, &trial.exception) {
        (Some(reward), None) if reward >= 1.0 => Outcome::Passed,
        (Some(reward), exception) if reward <= 0.0 && (unsolved || exception.is_none()) => {
            Outcome::Failed(crate::process::Exit::Code(Some(1)))
        }
        (reward, exception) => Outcome::Broken(format!(
            "reward {reward:?}, exception {}",
            exception.as_deref().unwrap_or("none")
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn trial(reward: Option<f64>, exception: Option<&str>) -> Vec<Trial> {
        vec![Trial {
            task: "t".into(),
            reward,
            exception: exception.map(str::to_string),
            usage: Usage::default(),
            agent_seconds: None,
            chauffeur: None,
        }]
    }

    #[test]
    fn only_a_job_with_a_finish_time_is_finished() {
        let dir =
            std::env::temp_dir().join(format!("chauffeur-bench-finished-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();

        assert!(!finished(&dir));
        std::fs::write(dir.join("result.json"), r#"{"finished_at": null}"#).unwrap();
        assert!(!finished(&dir));
        std::fs::write(
            dir.join("result.json"),
            r#"{"finished_at": "2026-12-16T12:31:01"}"#,
        )
        .unwrap();
        assert!(finished(&dir));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_trial_passes_fails_or_is_broken() {
        let failed = Outcome::Failed(crate::process::Exit::Code(Some(1)));

        assert_eq!(
            outcome(&trial(Some(1.0), None), "t", false),
            Outcome::Passed
        );
        assert_eq!(outcome(&trial(Some(0.0), None), "t", false), failed);
        // Only the unsolved copy may score 0 through an exception.
        assert_eq!(
            outcome(&trial(Some(0.0), Some("AgentError")), "t", true),
            failed
        );
        assert!(matches!(
            outcome(&trial(Some(0.0), Some("AgentError")), "t", false),
            Outcome::Broken(_)
        ));
        // A pass that also raised, or no reward at all, is broken.
        assert!(matches!(
            outcome(&trial(Some(1.0), Some("AgentError")), "t", false),
            Outcome::Broken(_)
        ));
        assert!(matches!(
            outcome(&trial(None, None), "t", true),
            Outcome::Broken(_)
        ));
        assert!(matches!(
            outcome(&trial(Some(1.0), None), "other", false),
            Outcome::Broken(_)
        ));
    }
}
