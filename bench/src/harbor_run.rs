//! Variants compared in Harbor: every task once per variant per round, rounds
//! interleaving the variants, with a cost estimate before anything runs and a
//! spending cap checked before each job; then the paired report.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::compare::{self, Prices, Sample};
use crate::harbor::{self, JobExtras, Trial};
use crate::inputs::{self, Setup, Task, Variant};
use crate::stats::{mean_f64, to_f64};

/// The Harbor agent: OpenCode V2 with Chauffeur, from `harbor/`.
const AGENT: &str = "chauffeur_agent:ChauffeurOpenCode";

/// What `harbor-run` compares, and how.
#[derive(Clone, Debug, PartialEq)]
pub struct Options {
    pub tasks: Option<Vec<String>>,
    pub variants: Option<Vec<String>>,
    /// Rounds: each task runs this many times per variant.
    pub trials: usize,
    pub model: String,
    pub parallel: usize,
    pub out: PathBuf,
    pub harbor: String,
    /// The Linux release tarball from `harbor/build.sh`.
    pub tarball: Option<PathBuf>,
    /// Stop before a job that would take spending past this.
    pub max_usd: Option<f64>,
    pub dry_run: bool,
    /// A finished Harbor job or `harbor-run` folder to estimate from.
    pub estimate_from: Option<PathBuf>,
    pub prices: Prices,
}

/// `plan.json`: what was asked and the jobs that finished.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Plan {
    pub model: String,
    pub tasks: Vec<String>,
    pub variants: Vec<String>,
    pub trials: usize,
    pub jobs: Vec<Job>,
    /// Why the run stopped early, if it did.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stopped: Option<String>,
    /// What each Chauffeur variant leaves out, by variant: capabilities
    /// (`rules`), or single rules and contracts (`rules/<id>`, `permission/<id>`).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub left_out: BTreeMap<String, Vec<String>>,
}

/// One finished Harbor job: one variant, one round, every task.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Job {
    pub variant: String,
    pub round: usize,
    pub name: String,
}

/// The order jobs run in: round by round, each round starting one variant
/// later, so a slow hour or a provider's bad minute is shared out.
#[must_use]
pub fn schedule(variants: &[String], trials: usize) -> Vec<Job> {
    (0..trials)
        .flat_map(|round| {
            (0..variants.len()).map(move |at| {
                let variant = &variants[(at + round) % variants.len()];

                Job {
                    variant: variant.clone(),
                    round,
                    name: format!("{variant}-r{round}"),
                }
            })
        })
        .collect()
}

/// A per-trial estimate from earlier trials.
#[derive(Clone, Debug, PartialEq)]
pub struct Estimate {
    pub trials: usize,
    pub cost: Option<f64>,
    pub seconds: Option<f64>,
}

/// Mean cost and agent time per trial over every trial `result.json` under
/// `dir`.
///
/// # Errors
/// An unreadable folder, or one with no trials.
pub fn estimate(dir: &Path, prices: Prices) -> Result<Estimate, String> {
    let mut budget = MAX_ENTRIES;
    let trials = trials_under(dir, 3, &mut budget)?;
    if trials.is_empty() {
        return Err(format!("no Harbor trials under {}", dir.display()));
    }
    // One trial of unknown cost leaves the cost unknown: a mean of the rest
    // would understate it.
    let costs: Option<Vec<f64>> = trials.iter().map(|t| prices.cost(&t.usage)).collect();
    let seconds: Vec<f64> = trials.iter().filter_map(|t| t.agent_seconds).collect();

    Ok(Estimate {
        trials: trials.len(),
        cost: costs.map(|costs| mean_f64(&costs)),
        seconds: (!seconds.is_empty()).then(|| mean_f64(&seconds)),
    })
}

/// Folder entries an estimate reads at most, so a wrong `--estimate-from`
/// (a home folder) fails rather than walking it.
const MAX_ENTRIES: usize = 100_000;

/// Trials in `dir` and its folders, a few levels down (a `harbor-run` folder's
/// trials sit at `jobs/<job>/<trial>`); links are not followed. An entry that
/// cannot be read fails the estimate, as a partial one would be too low.
fn trials_under(dir: &Path, depth: usize, budget: &mut usize) -> Result<Vec<Trial>, String> {
    // A malformed trial fails the estimate rather than leaving it out.
    let mut found = harbor::read_job(dir)?;
    if depth == 0 {
        return Ok(found);
    }
    let entries =
        std::fs::read_dir(dir).map_err(|error| format!("read {}: {error}", dir.display()))?;

    for entry in entries {
        let entry = entry.map_err(|error| format!("read {}: {error}", dir.display()))?;
        *budget = budget.checked_sub(1).ok_or_else(|| {
            format!(
                "{}: more than {MAX_ENTRIES} entries; is it a pilot's folder?",
                dir.display()
            )
        })?;
        let path = entry.path();
        let kind = entry
            .file_type()
            .map_err(|error| format!("read {}: {error}", path.display()))?;
        // Trial folders were read above; descend into the others.
        if kind.is_dir() && !harbor::is_trial(&path) {
            found.extend(trials_under(&path, depth - 1, budget)?);
        }
    }

    Ok(found)
}

/// What a run would do and cost, as `--dry-run` prints it.
#[must_use]
pub fn describe(plan: &Plan, options: &Options, estimate: Option<&Estimate>) -> String {
    let trials = plan.tasks.len() * plan.variants.len() * plan.trials;
    let mut out = format!(
        "{} tasks x {} variants ({}) x {} rounds = {trials} trials in {} Harbor jobs, model {}, {} at once\n",
        plan.tasks.len(),
        plan.variants.len(),
        plan.variants.join(", "),
        plan.trials,
        plan.variants.len() * plan.trials,
        plan.model,
        options.parallel,
    );
    let total = to_f64(trials as u64);

    match estimate {
        None => out.push_str(
            "no estimate: run a pilot (--trials 1 --tasks one-task) and pass its folder as --estimate-from\n",
        ),
        Some(estimate) => {
            let _ = write!(out, "estimate from {} earlier trials: ", estimate.trials);
            match estimate.cost {
                Some(cost) => {
                    let _ = write!(out, "${cost:.4} per trial, about ${:.2} in all", cost * total);
                }
                None => out.push_str("cost unknown (a trial reported no cost; give --price-in and --price-out)"),
            }
            if let Some(seconds) = estimate.seconds {
                let hours = seconds * total / to_f64(options.parallel.max(1) as u64) / 3600.0;
                let _ = write!(out, "; {seconds:.0} s of agent time per trial, about {hours:.1} h of agent time at {} at once", options.parallel);
            }
            out.push('\n');
        }
    }
    match options.max_usd {
        Some(cap) => {
            let _ = writeln!(
                out,
                "cap: ${cap:.2}; the run stops before a job that would pass it"
            );
        }
        None => out.push_str("no cap: a real run needs --max-usd\n"),
    }

    out
}

/// Run the plan's jobs under `options.out`, writing `plan.json` after each,
/// then the report. Returns the report's path.
///
/// # Errors
/// No cap, a Chauffeur variant without a tarball, a failing export or Harbor
/// job, or trials whose cost cannot be known while a cap is set.
pub fn run(root: &Path, options: &Options) -> Result<PathBuf, String> {
    let (tasks, variants) = select(root, options)?;
    let mut plan = Plan {
        model: options.model.clone(),
        tasks: tasks.iter().map(|task| task.id.clone()).collect(),
        variants: variants.iter().map(|variant| variant.id.clone()).collect(),
        trials: options.trials,
        jobs: Vec::new(),
        stopped: None,
        left_out: variants
            .iter()
            .filter_map(|variant| match &variant.setup {
                Setup::Chauffeur { disable } => {
                    (!disable.is_empty()).then(|| (variant.id.clone(), disable.clone()))
                }
                Setup::Base => None,
            })
            .collect(),
    };
    let estimate = options
        .estimate_from
        .as_deref()
        .map(|dir| estimate(dir, options.prices))
        .transpose()?;

    if options.dry_run {
        print!("{}", describe(&plan, options, estimate.as_ref()));
        return Ok(options.out.clone());
    }
    let cap = options
        .max_usd
        .ok_or("a run spends money: give --max-usd (see --dry-run for an estimate)")?;
    if let Some((variant, name)) = unlisted_env(&variants) {
        return Err(format!(
            "variant {variant}: env {name} is not one a variant may set ({}); variant env goes on Harbor's command line, so a credential belongs in Harbor's own environment",
            VARIANT_ENV.join(", ")
        ));
    }
    let single = tasks.len() * variants.len() * options.trials == 1;
    // An estimate of $0 would let every job past the check before it, unless
    // the model is declared free: --price-in 0 and --price-out 0.
    let free = options.prices.input == Some(0.0) && options.prices.output == Some(0.0);
    if estimate
        .as_ref()
        .and_then(|estimate| estimate.cost)
        .is_none_or(|cost| cost < 0.0 || (cost == 0.0 && !free))
        && !single
    {
        return Err("without a cost estimate the first job could pass the cap: run a one-trial pilot (one task, one variant, --trials 1) and pass its folder as --estimate-from".into());
    }
    if variants
        .iter()
        .any(|v| matches!(v.setup, Setup::Chauffeur { .. }))
        && options.tarball.is_none()
    {
        return Err("Chauffeur variants need --tarball (bench/harbor/build.sh)".into());
    }

    let dir = &options.out;
    harbor::export(&tasks, &dir.join("tasks"))?;
    // Written before the first job, so a run stopped in it leaves this run's
    // plan rather than an earlier one's.
    write_plan(dir, &plan)?;
    let mut spent = 0.0;
    let mut per_job = estimate
        .as_ref()
        .and_then(|estimate| estimate.cost)
        .map(|cost| cost * to_f64(tasks.len() as u64));

    for job in schedule(&plan.variants, plan.trials) {
        if let Some(next) = per_job.filter(|next| spent + next > cap) {
            plan.stopped = Some(format!(
                "spent ${spent:.2}; the next job, about ${next:.2}, would pass the ${cap:.2} cap"
            ));
            break;
        }
        let variant = variants
            .iter()
            .find(|v| v.id == job.variant)
            .ok_or("unknown variant")?;
        let extras = extras(root, variant, options);
        // A job an earlier run finished is read, not run again, so a stopped
        // run picks up where it left off.
        let folder = dir.join("jobs").join(&job.name);
        let ran = if harbor::finished(&folder) {
            eprintln!("chauffeur-bench: {} already finished", job.name);
            harbor::read_job(&folder)
        } else {
            harbor::run_job(
                &options.harbor,
                &dir.join("tasks"),
                AGENT,
                &dir.join("jobs"),
                &job.name,
                options.parallel,
                &extras,
            )
        };
        let name = job.name.clone();
        plan.jobs.push(job);
        // A failed job may still have spent: it stays in the plan, and the run
        // stops with what it knows.
        let trials = match ran {
            Ok(trials) => trials,
            Err(error) => {
                plan.stopped = Some(format!(
                    "{name}: Harbor failed ({error}); its spend is unknown; ${spent:.2} known spent"
                ));
                write_plan(dir, &plan)?;
                return Err(error);
            }
        };
        // Unknown usage costs zero only when all prices are explicitly free.
        // Invalid reported costs still stop the run, even for free models.
        // A task with no trial is a cost unknown too: Harbor may have run it.
        let unknown: Vec<&str> = trials
            .iter()
            .filter(|trial| {
                options.prices.cost(&trial.usage).is_none()
                    && (!options.prices.is_free() || trial.usage.cost_usd.is_some())
            })
            .map(|trial| trial.task.as_str())
            .chain(
                plan.tasks
                    .iter()
                    .filter(|task| !trials.iter().any(|trial| &trial.task == *task))
                    .map(String::as_str),
            )
            .collect();
        let cost: f64 = trials
            .iter()
            .filter_map(|trial| options.prices.cost(&trial.usage))
            .sum();
        spent += cost;
        if let Some(exception) = common_exception(&trials) {
            let message = last_agent_message(&folder)
                .map(|message| format!("; last agent message: {message}"))
                .unwrap_or_default();
            let reason = format!(
                "{name}: all {} trials failed with {exception}{message}; ${spent:.2} known spent",
                trials.len()
            );
            eprintln!("chauffeur-bench: {reason}");
            plan.stopped = Some(reason);
            break;
        }
        if !unknown.is_empty() {
            plan.stopped = Some(format!(
                "{name}: no cost for {} (no trial, no cost or tokens reported, or a --price-* missing), so the ${cap:.2} cap cannot be held; ${spent:.2} known spent",
                unknown.join(", ")
            ));
            break;
        }
        // A judge that fails leaves Chauffeur blind: every trial after it
        // would spend and measure nothing.
        let blind = trials.iter().filter(|trial| trial.judge_failed()).count();
        if blind * 2 > trials.len() {
            plan.stopped = Some(format!(
                "{name}: Chauffeur's judge failed in {blind} of {} trials (see each trial's agent/chauffeur/audit.jsonl); ${spent:.2} spent",
                trials.len()
            ));
            break;
        }
        // A pilot runs without an estimate, so its cap is checked once it is spent.
        if spent > cap {
            plan.stopped = Some(format!("spent ${spent:.2}, past the ${cap:.2} cap"));
            break;
        }
        // The next job is taken to cost as much as the costliest yet, so a
        // cheap variant does not dilute an expensive one's estimate.
        per_job = Some(per_job.map_or(cost, |before| before.max(cost)));
        write_plan(dir, &plan)?;
        eprintln!("{name}: ${cost:.4}, ${spent:.2} spent of ${cap:.2}");
    }
    write_plan(dir, &plan)?;

    report(dir, None, options.prices)
}

fn common_exception(trials: &[Trial]) -> Option<&str> {
    if trials.len() < 3 {
        return None;
    }
    let exception = trials.first()?.exception.as_deref()?;

    trials
        .iter()
        .all(|trial| trial.exception.as_deref() == Some(exception))
        .then_some(exception)
}

fn last_agent_message(job: &Path) -> Option<String> {
    let mut folders: Vec<_> = std::fs::read_dir(job)
        .ok()?
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| harbor::is_trial(path))
        .collect();
    folders.sort();

    folders.into_iter().find_map(|folder| {
        let text = std::fs::read_to_string(folder.join("agent/opencode-v2.txt")).ok()?;
        text.lines()
            .filter_map(|line| {
                let (_, rest) = line.rsplit_once("\"message\"")?;
                let (_, value) = rest.split_once(':')?;
                serde_json::Deserializer::from_str(value.trim())
                    .into_iter::<String>()
                    .next()?
                    .ok()
            })
            .next_back()
    })
}

/// The plugin's settings a variant may set; OpenCode reads them, the daemon
/// does not.
pub const PLUGIN_ENV: [&str; 1] = ["CHAUFFEUR_HOST_SKILLS"];

/// The environment a variant may set: the plugin's settings, the daemon's
/// that pick a judge, a ranking or a switch, and Rust's logging. None holds a
/// secret, so passing them on Harbor's command line (`--ae`) shows nothing
/// that should stay hidden. `harbor/agent_env.py` lists the daemon's.
pub const VARIANT_ENV: [&str; 11] = [
    "CHAUFFEUR_HOST_SKILLS",
    "CHAUFFEUR_JUDGE",
    "CHAUFFEUR_JUDGE_FALLBACK",
    "CHAUFFEUR_JUDGE_ESCALATE",
    "CHAUFFEUR_JUDGE_ESCALATE_BELOW",
    "CHAUFFEUR_JUDGE_REVIEW",
    "CHAUFFEUR_RANKING",
    "CHAUFFEUR_EMBEDDINGS",
    "CHAUFFEUR_IDLE_STEERING",
    "RUST_LOG",
    "RUST_BACKTRACE",
];

/// The first variant env name not in [`VARIANT_ENV`], with its variant.
#[must_use]
pub fn unlisted_env(variants: &[Variant]) -> Option<(String, String)> {
    variants.iter().find_map(|variant| {
        variant
            .env
            .keys()
            .find(|name| !VARIANT_ENV.contains(&name.as_str()))
            .map(|name| (variant.id.clone(), name.clone()))
    })
}

fn select(root: &Path, options: &Options) -> Result<(Vec<Task>, Vec<Variant>), String> {
    let tasks = inputs::select(
        &inputs::load_tasks(root)?,
        options.tasks.as_deref(),
        |task: &Task| &task.id,
        "task",
    )?;
    let variants = inputs::select(
        &inputs::load_variants(root)?,
        options.variants.as_deref(),
        |variant: &Variant| &variant.id,
        "variant",
    )?;

    Ok((tasks, variants))
}

/// Harbor's model and agent options for one variant.
#[must_use]
pub fn extras(root: &Path, variant: &Variant, options: &Options) -> JobExtras {
    let mut args = vec!["-m".to_string(), options.model.clone()];
    // Harbor has no opencode-go provider: name the variable holding its key,
    // which Harbor reads from its own environment, so the key stays off argv.
    if options.model.starts_with("opencode-go/") {
        args.extend(["--api-key-name".into(), "OPENCODE_API_KEY".into()]);
    }
    let mut option = |text: String| {
        args.push("--ak".into());
        args.push(text);
    };

    if let (Setup::Chauffeur { disable }, Some(tarball)) = (&variant.setup, &options.tarball) {
        option(format!("tarball={}", tarball.display()));
        if !disable.is_empty() {
            option(format!("disable={}", disable.join(",")));
        }
        if let Some(config) = &variant.config {
            option(format!("chauffeur_config={}", root.join(config).display()));
        }
    }
    // Judge credentials stay in Harbor's environment, which the agent reads,
    // rather than on its command line; `run` passes only `VARIANT_ENV`.
    for (name, value) in variant.env.clone() {
        args.push("--ae".into());
        args.push(format!("{name}={value}"));
    }

    JobExtras {
        args,
        env: vec![(
            "PYTHONPATH".into(),
            root.join("harbor").display().to_string(),
        )],
    }
}

fn write_plan(dir: &Path, plan: &Plan) -> Result<(), String> {
    let path = dir.join("plan.json");
    let text = serde_json::to_string_pretty(plan).map_err(|error| error.to_string())?;
    // Written aside and renamed, so a run killed mid-write keeps the last plan.
    let partial = dir.join("plan.json.partial");

    std::fs::write(&partial, text)
        .and_then(|()| std::fs::rename(&partial, &path))
        .map_err(|error| format!("write {}: {error}", path.display()))
}

/// Rebuild `dir/report.md` from `plan.json` and the jobs' trials: each variant,
/// then `compare`'s pair, or every variant against the first.
///
/// # Errors
/// A missing or malformed plan or job.
pub fn report(
    dir: &Path,
    compare: Option<(&str, &str)>,
    prices: Prices,
) -> Result<PathBuf, String> {
    let path = dir.join("plan.json");
    let plan: Plan = serde_json::from_str(
        &std::fs::read_to_string(&path)
            .map_err(|error| format!("read {}: {error}", path.display()))?,
    )
    .map_err(|error| format!("parse {}: {error}", path.display()))?;
    if plan.variants.is_empty() {
        return Err(format!("{}: no variants", path.display()));
    }
    let mut samples = Vec::new();

    for job in &plan.jobs {
        let folder = dir.join("jobs").join(&job.name);
        // A job Harbor failed before writing anything has no trials; the
        // plan's stop reason says why.
        if !folder.exists() {
            continue;
        }
        for trial in harbor::read_job(&folder)? {
            // Harbor runs each task once per job; a second would pair one way
            // and count both ways, so the report refuses it.
            if samples.iter().any(|sample: &Sample| {
                sample.variant == job.variant
                    && sample.round == job.round
                    && sample.trial.task == trial.task
            }) {
                return Err(format!(
                    "{}: two trials of {} for {} round {}",
                    folder.display(),
                    trial.task,
                    job.variant,
                    job.round
                ));
            }
            samples.push(Sample {
                variant: job.variant.clone(),
                round: job.round,
                trial,
            });
        }
    }
    let pairs: Vec<(String, String)> = match compare {
        Some((a, b)) => vec![(a.into(), b.into())],
        None => plan
            .variants
            .iter()
            .skip(1)
            .map(|b| (plan.variants[0].clone(), b.clone()))
            .collect(),
    };
    let comparisons: Vec<_> = pairs
        .iter()
        .map(|(a, b)| compare::compare(&samples, a, b, prices))
        .collect();
    // A round counts once every variant ran in it.
    let rounds = (0..plan.trials)
        .filter(|round| {
            plan.jobs.iter().filter(|job| job.round == *round).count() == plan.variants.len()
        })
        .count();
    let mut text = format!(
        "# Harbor comparison\n\nModel {}; {} tasks; {rounds} of {} rounds run in full.\n",
        plan.model,
        plan.tasks.len(),
        plan.trials
    );
    if let Some(stopped) = &plan.stopped {
        let _ = writeln!(text, "\nStopped early: {stopped}.");
    }
    text.push('\n');
    text.push_str(&compare::render(
        &compare::summarize(&samples, &plan.variants, prices),
        &comparisons,
    ));
    text.push_str(&crate::rules_report::render(&samples, &plan, prices));
    let out = dir.join("report.md");
    std::fs::write(&out, text).map_err(|error| format!("write {}: {error}", out.display()))?;

    Ok(out)
}
