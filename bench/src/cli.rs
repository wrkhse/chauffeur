//! Command-line parsing.

use std::collections::BTreeMap;
use std::path::PathBuf;

use crate::compare::Prices;
use crate::harbor_run;
use crate::judges::JudgeOptions;
use crate::runner::RunOptions;

/// The default model: the "base" setting, without a thinking variant.
pub const DEFAULT_MODEL: &str = "openai/gpt-6-luna";
const MAX_PARALLEL: usize = 16;

/// Usage text.
pub const USAGE: &str = "usage: chauffeur-bench [--root DIR] <command>

commands:
  list                                   tasks (id, tags) and variants
  verify [--tasks a,b] [--harbor BIN] [--parallel 4]
                                         check fails unsolved, passes solved;
                                         with --harbor (such as `harbor`), in
                                         Harbor: nop scores 0, oracle 1
  export --out DIR [--tasks a,b]         write the tasks as Harbor tasks under DIR
  harbor-run [--tasks a,b] [--variants a,b] [--trials 3] [--model M]
      [--parallel 4] [--out DIR] [--harbor BIN] [--tarball FILE]
      [--max-usd 5] [--dry-run] [--estimate-from DIR]
      [--price-in USD --price-cache USD --price-out USD]
                                         every task once per variant per round
                                         in Harbor, paired by task and round;
                                         --dry-run prints the trials and the
                                         estimated cost, a run needs --max-usd;
                                         prices are per million tokens
  harbor-report DIR [--compare a,b] [--price-in USD ...]
                                         rebuild DIR/report.md: pass rates with
                                         95% intervals, McNemar's test, paired
                                         cost and time differences
  run [--tasks a,b] [--variants a,b] [--repeats 3] [--parallel 2]
      [--model openai/gpt-6-luna] [--out DIR] [--chauffeur BIN] [--opencode BIN]
  prompt [--variants a,b] [--repeats 1] [--model M] [--out DIR] [--parallel 2]
                                         what each variant's requests are made of:
                                         one-word task, per-section sizes and tokens
  report DIR                             rebuild DIR/report.md from DIR/results.jsonl
  clean DIR [--opencode BIN]             delete the OpenCode sessions DIR's runs created
  judges CORPUS [--judges FILE] [--only a,b] [--out DIR] [--limit N]
                                         replay judgments recorded with
                                         CHAUFFEUR_RECORD_JUDGMENTS against each judge
  judges-report DIR [--labels FILE]      rebuild a judges report, scoring disputes

--root defaults to the bench/ folder of this checkout; --judges to ROOT/judges.json.";

/// A parsed invocation.
#[derive(Clone, Debug, PartialEq)]
pub struct Cli {
    /// The folder holding `variants.json` and `tasks/`.
    pub root: PathBuf,
    pub command: Command,
}

/// What to do.
#[derive(Clone, Debug, PartialEq)]
pub enum Command {
    List,
    Verify {
        tasks: Option<Vec<String>>,
        /// The Harbor program, to verify in Harbor instead of locally.
        harbor: Option<String>,
        /// Harbor trials at once.
        parallel: usize,
    },
    /// Write the tasks as Harbor tasks.
    Export {
        tasks: Option<Vec<String>>,
        out: PathBuf,
    },
    Run(RunOptions),
    /// Compare variants in Harbor.
    HarborRun(harbor_run::Options),
    /// Rebuild a Harbor comparison's report.
    HarborReport {
        dir: PathBuf,
        compare: Option<(String, String)>,
        prices: Prices,
    },
    /// A `run` of the built-in `prompt/` task; `tasks` is unused.
    Prompt(RunOptions),
    Report {
        dir: PathBuf,
    },
    /// Delete the OpenCode sessions a results folder's runs created.
    Clean {
        dir: PathBuf,
        opencode: String,
    },
    Judges(JudgeOptions),
    JudgesReport {
        dir: PathBuf,
        labels: Option<PathBuf>,
    },
    Help,
}

/// Parse arguments (without the program name).
///
/// # Errors
/// An unknown command or flag, a missing value, or an invalid number.
pub fn parse(args: &[String]) -> Result<Cli, String> {
    let (mut flags, positional) = split(args)?;
    let root = flags
        .remove("root")
        .map_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")), PathBuf::from);
    let (name, rest) = positional
        .split_first()
        .map_or(("help", &[][..]), |(name, rest)| (name.as_str(), rest));

    let (command, allowed): (Command, &[&str]) = match (name, rest) {
        ("help" | "-h" | "--help", _) => (Command::Help, &[]),
        ("list", []) => (Command::List, &[]),
        ("verify", []) => (
            Command::Verify {
                tasks: flags.get("tasks").map(|value| csv(value)),
                harbor: flags.get("harbor").cloned(),
                parallel: number(&flags, "parallel", 4)?,
            },
            &["tasks", "harbor", "parallel"],
        ),
        ("export", []) => (
            Command::Export {
                tasks: flags.get("tasks").map(|value| csv(value)),
                out: flags.get("out").map(PathBuf::from).ok_or_else(|| {
                    format!(
                        "export needs --out DIR
{USAGE}"
                    )
                })?,
            },
            &["tasks", "out"],
        ),
        ("run", []) => (Command::Run(run_options(&flags, 3)?), RUN_FLAGS),
        ("harbor-run", []) => (Command::HarborRun(harbor_options(&flags)?), HARBOR_FLAGS),
        ("harbor-report", [dir]) => (
            Command::HarborReport {
                dir: PathBuf::from(dir),
                compare: flags
                    .get("compare")
                    .map(|value| match csv(value).as_slice() {
                        [a, b] => Ok((a.clone(), b.clone())),
                        _ => Err(format!("--compare takes two variants, a,b, not {value}")),
                    })
                    .transpose()?,
                prices: prices(&flags)?,
            },
            &["compare", "price-in", "price-cache", "price-out"],
        ),
        ("prompt", []) => (Command::Prompt(run_options(&flags, 1)?), &RUN_FLAGS[1..]),
        ("report", [dir]) => (
            Command::Report {
                dir: PathBuf::from(dir),
            },
            &[],
        ),
        ("clean", [dir]) => (
            Command::Clean {
                dir: PathBuf::from(dir),
                opencode: flags
                    .get("opencode")
                    .cloned()
                    .unwrap_or_else(|| "opencode".into()),
            },
            &["opencode"],
        ),
        ("judges", [corpus]) => (
            Command::Judges(judge_options(&root, corpus, &flags)?),
            &["judges", "only", "out", "limit"],
        ),
        ("judges-report", [dir]) => (
            Command::JudgesReport {
                dir: PathBuf::from(dir),
                labels: flags.get("labels").map(PathBuf::from),
            },
            &["labels"],
        ),
        (name, _) => return Err(format!("unexpected arguments for {name}\n{USAGE}")),
    };

    if let Some(unknown) = flags.keys().find(|flag| !allowed.contains(&flag.as_str())) {
        return Err(format!("{name} does not take --{unknown}\n{USAGE}"));
    }

    Ok(Cli { root, command })
}

const RUN_FLAGS: &[&str] = &[
    "tasks",
    "variants",
    "repeats",
    "parallel",
    "model",
    "out",
    "chauffeur",
    "opencode",
];

const HARBOR_FLAGS: &[&str] = &[
    "tasks",
    "variants",
    "trials",
    "model",
    "parallel",
    "out",
    "harbor",
    "tarball",
    "max-usd",
    "dry-run",
    "estimate-from",
    "price-in",
    "price-cache",
    "price-out",
];

fn harbor_options(flags: &BTreeMap<String, String>) -> Result<harbor_run::Options, String> {
    let trials = number(flags, "trials", 3)?;
    let parallel = number(flags, "parallel", 4)?;

    if trials == 0 {
        return Err("--trials must be at least 1".into());
    }
    if parallel == 0 || parallel > MAX_PARALLEL {
        return Err(format!("--parallel must be between 1 and {MAX_PARALLEL}"));
    }

    Ok(harbor_run::Options {
        tasks: flags.get("tasks").map(|value| csv(value)),
        variants: flags.get("variants").map(|value| csv(value)),
        trials,
        model: flags
            .get("model")
            .cloned()
            .unwrap_or_else(|| DEFAULT_MODEL.into()),
        parallel,
        out: flags
            .get("out")
            .map_or_else(|| PathBuf::from("harbor-results"), PathBuf::from),
        harbor: flags
            .get("harbor")
            .cloned()
            .unwrap_or_else(|| "harbor".into()),
        tarball: flags.get("tarball").map(PathBuf::from),
        max_usd: flags
            .get("max-usd")
            .map(|_| dollars(flags, "max-usd"))
            .transpose()?,
        dry_run: flags.get("dry-run").is_some_and(|value| value == "true"),
        estimate_from: flags.get("estimate-from").map(PathBuf::from),
        prices: prices(flags)?,
    })
}

fn prices(flags: &BTreeMap<String, String>) -> Result<Prices, String> {
    let price = |name: &str| flags.get(name).map(|_| dollars(flags, name)).transpose();

    Ok(Prices {
        input: price("price-in")?,
        cache: price("price-cache")?,
        output: price("price-out")?,
    })
}

fn dollars(flags: &BTreeMap<String, String>, name: &str) -> Result<f64, String> {
    let value = &flags[name];

    value
        .parse::<f64>()
        .ok()
        .filter(|amount| amount.is_finite() && *amount >= 0.0)
        .ok_or_else(|| format!("--{name} must be an amount in dollars, not {value}"))
}

fn run_options(flags: &BTreeMap<String, String>, repeats: usize) -> Result<RunOptions, String> {
    let repeats = number(flags, "repeats", repeats)?;
    let parallel = number(flags, "parallel", 2)?;

    if repeats == 0 {
        return Err("--repeats must be at least 1".into());
    }
    if parallel == 0 || parallel > MAX_PARALLEL {
        return Err(format!("--parallel must be between 1 and {MAX_PARALLEL}"));
    }

    Ok(RunOptions {
        tasks: flags.get("tasks").map(|value| csv(value)),
        variants: flags.get("variants").map(|value| csv(value)),
        repeats: u32::try_from(repeats).map_err(|_| "--repeats is too large".to_string())?,
        parallel,
        model: flags
            .get("model")
            .cloned()
            .unwrap_or_else(|| DEFAULT_MODEL.into()),
        out: flags.get("out").map(PathBuf::from),
        chauffeur: flags
            .get("chauffeur")
            .cloned()
            .unwrap_or_else(|| "chauffeur".into()),
        opencode: flags
            .get("opencode")
            .cloned()
            .unwrap_or_else(|| "opencode".into()),
    })
}

fn judge_options(
    root: &std::path::Path,
    corpus: &str,
    flags: &BTreeMap<String, String>,
) -> Result<JudgeOptions, String> {
    let limit = flags
        .get("limit")
        .map(|_| number(flags, "limit", 0))
        .transpose()?;

    Ok(JudgeOptions {
        corpus: PathBuf::from(corpus),
        judges: flags
            .get("judges")
            .map_or_else(|| root.join("judges.json"), PathBuf::from),
        only: flags.get("only").map(|value| csv(value)),
        out: flags
            .get("out")
            .map_or_else(|| PathBuf::from("judges-results"), PathBuf::from),
        limit,
    })
}

/// Flags that take no value.
const SWITCHES: &[&str] = &["dry-run"];

/// Split `--flag value` / `--flag=value` pairs from positional arguments.
fn split(args: &[String]) -> Result<(BTreeMap<String, String>, Vec<String>), String> {
    let mut flags = BTreeMap::new();
    let mut positional = Vec::new();
    let mut iter = args.iter();

    while let Some(arg) = iter.next() {
        let Some(flag) = arg.strip_prefix("--").filter(|flag| *flag != "help") else {
            positional.push(arg.clone());
            continue;
        };

        let (name, value) = match flag.split_once('=') {
            // A switch given a value takes only true or false.
            Some((name, value))
                if SWITCHES.contains(&name) && !matches!(value, "true" | "false") =>
            {
                return Err(format!("--{name} is true or false, not {value}"));
            }
            Some((name, value)) => (name.to_string(), value.to_string()),
            None if SWITCHES.contains(&flag) => (flag.to_string(), "true".to_string()),
            None => (
                flag.to_string(),
                iter.next()
                    .ok_or_else(|| format!("--{flag} needs a value"))?
                    .clone(),
            ),
        };
        if flags.insert(name.clone(), value).is_some() {
            return Err(format!("--{name} is given twice"));
        }
    }

    Ok((flags, positional))
}

fn number(flags: &BTreeMap<String, String>, name: &str, default: usize) -> Result<usize, String> {
    flags.get(name).map_or(Ok(default), |value| {
        value
            .parse()
            .map_err(|_| format!("--{name} must be a whole number, not {value}"))
    })
}

fn csv(value: &str) -> Vec<String> {
    value
        .split(',')
        .map(str::trim)
        .filter(|item| !item.is_empty())
        .map(str::to_string)
        .collect()
}
