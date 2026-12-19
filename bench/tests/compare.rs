//! Harbor comparisons: the statistics, the pairing, the schedule, the cost
//! estimate and the report.

use std::path::{Path, PathBuf};

use chauffeur_bench::compare::{self, Prices, Sample};
use chauffeur_bench::harbor::{self, Trial, Usage};
use chauffeur_bench::harbor_run::{self, Job, Plan};

fn close(a: f64, b: f64) -> bool {
    (a - b).abs() < 1e-3
}

fn trial(task: &str, reward: Option<f64>, cost: f64, seconds: f64) -> Trial {
    Trial {
        task: task.into(),
        reward,
        exception: None,
        usage: Usage {
            input_tokens: Some(1000),
            cache_tokens: None,
            output_tokens: Some(100),
            cost_usd: Some(cost),
        },
        agent_seconds: Some(seconds),
        chauffeur: None,
    }
}

fn sample(variant: &str, round: usize, trial: Trial) -> Sample {
    Sample {
        variant: variant.into(),
        round,
        trial,
    }
}

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("chauffeur-bench-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn wilson_matches_the_textbook_interval() {
    let ci = compare::wilson(8, 10).unwrap();
    assert!(close(ci.low, 0.490) && close(ci.high, 0.943), "{ci:?}");

    let all = compare::wilson(10, 10).unwrap();
    assert!(close(all.high, 1.0) && close(all.low, 0.722), "{all:?}");
    assert_eq!(compare::wilson(0, 0), None);
}

#[test]
fn mcnemar_is_the_exact_binomial_test_on_discordant_pairs() {
    assert!(close(compare::mcnemar(0, 6), 0.03125));
    assert!(close(compare::mcnemar(1, 5), 0.21875));
    assert!(close(compare::mcnemar(5, 1), 0.21875));
    assert!(close(compare::mcnemar(3, 3), 1.0));
    assert!(close(compare::mcnemar(0, 0), 1.0));
}

#[test]
fn the_bootstrap_brackets_the_mean_and_repeats() {
    let values: Vec<f64> = (0..40).map(|i| f64::from(i % 5) + 1.0).collect();
    let ci = compare::bootstrap_mean(&values).unwrap();

    assert!(ci.low < 3.0 && 3.0 < ci.high, "{ci:?}");
    assert!(ci.excludes_zero());
    assert_eq!(compare::bootstrap_mean(&values), Some(ci));
    assert_eq!(compare::bootstrap_mean(&[1.0]), None);
}

#[test]
fn trials_pair_by_task_and_round_and_broken_ones_drop_out() {
    let mut samples = Vec::new();
    for round in 0..3 {
        for task in ["a", "b", "c"] {
            samples.push(sample("base", round, trial(task, Some(0.0), 0.02, 30.0)));
            samples.push(sample("full", round, trial(task, Some(1.0), 0.01, 20.0)));
        }
    }
    // A broken trial has no reward, so its pair is left out.
    samples.push(sample("base", 3, trial("a", None, 0.0, 1.0)));
    samples.push(sample("full", 3, trial("a", Some(1.0), 0.01, 20.0)));

    let c = compare::compare(&samples, "base", "full", Prices::default());

    assert_eq!(
        (c.pairs, c.both, c.only_a, c.only_b, c.neither),
        (9, 0, 0, 9, 0)
    );
    assert!(close(c.pass_difference(), 1.0));
    assert!(c.p < 0.01);
    let cost = c.cost.unwrap();
    assert!(close(cost.mean, -0.01) && cost.interval.unwrap().excludes_zero());
    assert!(close(c.seconds.unwrap().mean, -10.0));

    let summaries =
        compare::summarize(&samples, &["base".into(), "full".into()], Prices::default());
    assert_eq!(
        (
            summaries[0].trials,
            summaries[0].passed,
            summaries[0].broken
        ),
        (10, 0, 1)
    );
    assert_eq!((summaries[1].trials, summaries[1].passed), (10, 10));
}

#[test]
fn prices_cost_tokens_only_when_the_agent_gave_no_cost() {
    let prices = Prices {
        input: Some(1.0),
        cache: Some(0.1),
        output: Some(10.0),
    };
    let usage = Usage {
        input_tokens: Some(1_000_000),
        cache_tokens: Some(500_000),
        output_tokens: Some(100_000),
        cost_usd: None,
    };

    assert!(close(prices.cost(&usage).unwrap(), 0.5 + 0.05 + 1.0));
    assert_eq!(Prices::default().cost(&usage), None);
    let reported = Usage {
        cost_usd: Some(0.2),
        ..usage
    };
    assert_eq!(Prices::default().cost(&reported), Some(0.2));
}

#[test]
fn rounds_rotate_which_variant_goes_first() {
    let jobs = harbor_run::schedule(&["a".into(), "b".into(), "c".into()], 2);
    let names: Vec<&str> = jobs.iter().map(|job| job.name.as_str()).collect();

    assert_eq!(names, ["a-r0", "b-r0", "c-r0", "b-r1", "c-r1", "a-r1"]);
}

fn write_job(dir: &Path, name: &str, trials: &[(&str, f64, f64)]) {
    // Harbor writes the job's own summary beside its trial folders; it is no
    // trial, and has no task_name.
    let job = dir.join("jobs").join(name);
    std::fs::create_dir_all(&job).unwrap();
    std::fs::write(
        job.join("result.json"),
        r#"{"id":"job","n_total_trials":1}"#,
    )
    .unwrap();
    for (task, reward, cost) in trials {
        let trial = dir.join("jobs").join(name).join(format!("{task}__x"));
        std::fs::create_dir_all(&trial).unwrap();
        std::fs::write(
            trial.join("result.json"),
            format!(
                r#"{{"task_name":"chauffeur-bench/{task}","verifier_result":{{"rewards":{{"reward":{reward}}}}},"exception_info":null,"agent_result":{{"n_input_tokens":5000,"n_cache_tokens":0,"n_output_tokens":300,"cost_usd":{cost}}},"agent_execution":{{"started_at":"2026-12-15T08:00:00Z","finished_at":"2026-12-15T08:01:00Z"}}}}"#
            ),
        )
        .unwrap();
    }
}

#[test]
fn a_finished_run_reports_each_variant_and_the_paired_comparison() {
    let dir = scratch("harbor-report");
    let plan = Plan {
        model: "opencode-go/muse-ember-1.1-free".into(),
        tasks: vec!["a".into(), "b".into()],
        variants: vec!["base".into(), "full".into()],
        trials: 2,
        jobs: harbor_run::schedule(&["base".into(), "full".into()], 2),
        stopped: None,
        left_out: Default::default(),
    };
    std::fs::write(dir.join("plan.json"), serde_json::to_string(&plan).unwrap()).unwrap();
    for Job { variant, name, .. } in &plan.jobs {
        let reward = if variant == "full" { 1.0 } else { 0.0 };
        write_job(&dir, name, &[("a", reward, 0.01), ("b", 1.0, 0.02)]);
    }

    let report =
        std::fs::read_to_string(harbor_run::report(&dir, None, Prices::default()).unwrap())
            .unwrap();

    assert!(report.contains("| base | 4 | 2 | 50% ("), "{report}");
    assert!(report.contains("| full | 4 | 4 | 100% ("), "{report}");
    assert!(report.contains("## full vs base"), "{report}");
    assert!(report.contains("4 task-and-round pairs both scored: both passed 2, only base 0, only full 2, neither 0."), "{report}");
    assert!(report.contains("McNemar p = 0.500"), "{report}");

    let estimate = harbor_run::estimate(&dir, Prices::default()).unwrap();
    assert_eq!(estimate.trials, 8);
    assert!(close(estimate.cost.unwrap(), 0.015));
    assert!(close(estimate.seconds.unwrap(), 60.0));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_dry_run_states_the_trials_and_the_cost_and_a_run_needs_a_cap() {
    let options = harbor_run::Options {
        tasks: None,
        variants: None,
        trials: 3,
        model: "m".into(),
        parallel: 4,
        out: scratch("harbor-dry"),
        harbor: "harbor".into(),
        tarball: None,
        max_usd: None,
        dry_run: false,
        estimate_from: None,
        prices: Prices::default(),
    };
    let plan = Plan {
        model: "m".into(),
        tasks: (0..15).map(|i| format!("t{i}")).collect(),
        variants: vec!["base".into(), "full".into()],
        trials: 3,
        ..Plan::default()
    };
    let estimate = harbor_run::Estimate {
        trials: 5,
        cost: Some(0.02),
        seconds: Some(90.0),
    };

    let text = harbor_run::describe(&plan, &options, Some(&estimate));
    assert!(
        text.starts_with(
            "15 tasks x 2 variants (base, full) x 3 rounds = 90 trials in 6 Harbor jobs"
        ),
        "{text}"
    );
    assert!(
        text.contains("$0.0200 per trial, about $1.80 in all"),
        "{text}"
    );
    assert!(
        text.contains("no cap: a real run needs --max-usd"),
        "{text}"
    );
    assert!(harbor_run::describe(&plan, &options, None).contains("no estimate"));

    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let error = harbor_run::run(root, &options).unwrap_err();
    assert!(error.contains("--max-usd"), "{error}");
    let capped = harbor_run::Options {
        max_usd: Some(1.0),
        variants: Some(vec!["base".into(), "full".into()]),
        ..options.clone()
    };
    let error = harbor_run::run(root, &capped).unwrap_err();
    assert!(error.contains("--estimate-from"), "{error}");
    // One trial is its own pilot.
    let pilot = harbor_run::Options {
        tasks: Some(vec!["fix-failing-test".into()]),
        variants: Some(vec!["full".into()]),
        trials: 1,
        ..capped
    };
    let error = harbor_run::run(root, &pilot).unwrap_err();
    assert!(error.contains("--tarball"), "{error}");
}

/// A stand-in for `harbor run`: one trial per job, reporting `$FAKE_AGENT`
/// as its agent result.
fn fake_harbor(dir: &Path) -> String {
    let path = dir.join("harbor");
    std::fs::write(
        &path,
        r#"#!/bin/sh
while [ $# -gt 0 ]; do
  case "$1" in
    -o) out=$2; shift ;;
    --job-name) name=$2; shift ;;
  esac
  shift
done
mkdir -p "$out/$name/fix-failing-test__1"
printf '{"task_name":"chauffeur-bench/fix-failing-test","verifier_result":{"rewards":{"reward":1.0}},"exception_info":null,"agent_result":%s}' "$FAKE_AGENT" > "$out/$name/fix-failing-test__1/result.json"
"#,
    )
    .unwrap();
    std::process::Command::new("chmod")
        .arg("+x")
        .arg(&path)
        .status()
        .unwrap();
    path.display().to_string()
}

fn capped_run(name: &str, estimate_cost: f64, cap: f64, agent: &str) -> Plan {
    let dir = scratch(name);
    let pilot = dir.join("pilot");
    write_job(&pilot, "p", &[("fix-failing-test", 1.0, estimate_cost)]);
    let options = harbor_run::Options {
        tasks: Some(vec!["fix-failing-test".into()]),
        variants: Some(vec!["base".into()]),
        trials: 5,
        model: "m".into(),
        parallel: 1,
        out: dir.join("out"),
        harbor: fake_harbor(&dir),
        tarball: None,
        max_usd: Some(cap),
        dry_run: false,
        estimate_from: Some(pilot),
        prices: Prices::default(),
    };
    // SAFETY: tests in this binary that run Harbor read FAKE_AGENT only here, one at a time.
    let _guard = HARBOR.lock().unwrap();
    unsafe { std::env::set_var("FAKE_AGENT", agent) };
    harbor_run::run(Path::new(env!("CARGO_MANIFEST_DIR")), &options).unwrap();

    serde_json::from_str(&std::fs::read_to_string(dir.join("out/plan.json")).unwrap()).unwrap()
}

static HARBOR: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn resumed_unknown_run(name: &str, prices: Prices, agent: &str, missing: bool) -> Plan {
    let dir = scratch(name);
    let pilot = dir.join("pilot");
    write_job(&pilot, "p", &[("fix-failing-test", 1.0, 0.01)]);
    let out = dir.join("out");
    for round in 0..2 {
        let job = out.join(format!("jobs/base-r{round}"));
        let trial = job.join("fix-failing-test__1");
        std::fs::create_dir_all(&trial).unwrap();
        std::fs::write(job.join("result.json"), r#"{"finished_at":"done"}"#).unwrap();
        std::fs::write(
            trial.join("result.json"),
            format!(r#"{{"task_name":"chauffeur-bench/fix-failing-test","verifier_result":null,"exception_info":{{"exception_type":"AgentTimeoutError"}},"agent_result":{agent}}}"#),
        )
        .unwrap();
    }
    let mut tasks = vec!["fix-failing-test".into()];
    if missing {
        tasks.push("answer-from-repo".into());
    }
    let options = harbor_run::Options {
        tasks: Some(tasks),
        variants: Some(vec!["base".into()]),
        trials: 2,
        model: "m".into(),
        parallel: 1,
        out: out.clone(),
        harbor: "must-not-run".into(),
        tarball: None,
        max_usd: Some(1.0),
        dry_run: false,
        estimate_from: Some(pilot),
        prices,
    };
    harbor_run::run(Path::new(env!("CARGO_MANIFEST_DIR")), &options).unwrap();
    let plan =
        serde_json::from_str(&std::fs::read_to_string(out.join("plan.json")).unwrap()).unwrap();
    let _ = std::fs::remove_dir_all(dir);
    plan
}

fn free_prices() -> Prices {
    Prices {
        input: Some(0.0),
        output: Some(0.0),
        cache: Some(0.0),
    }
}

fn exception_run(name: &str, exceptions: &[Option<&str>]) -> (PathBuf, harbor_run::Options) {
    let dir = scratch(name);
    let out = dir.join("out");
    let tasks = ["answer-from-repo", "fix-failing-test", "todo-inventory"];

    for round in 0..2 {
        let job = out.join(format!("jobs/base-r{round}"));
        std::fs::create_dir_all(&job).unwrap();
        std::fs::write(job.join("result.json"), r#"{"finished_at":"done"}"#).unwrap();
        for (task, exception) in tasks.iter().zip(exceptions) {
            let trial = job.join(format!("{task}__1"));
            std::fs::create_dir_all(trial.join("agent")).unwrap();
            let exception = exception.map_or_else(
                || "null".to_string(),
                |kind| format!(r#"{{"exception_type":"{kind}"}}"#),
            );
            std::fs::write(
                trial.join("result.json"),
                format!(r#"{{"task_name":"chauffeur-bench/{task}","verifier_result":null,"exception_info":{exception},"agent_result":{{"cost_usd":0.01}}}}"#),
            )
            .unwrap();
            if name != "no-agent-message" {
                std::fs::write(
                    trial.join("agent/opencode-v2.txt"),
                    "{\"type\":\"error\",\"error\":{\"data\":{\"message\":\"old error\"}}}\n{\"type\":\"error\",\"error\":{\"data\":{\"message\":\"Invalid credential\"}}}\n",
                )
                .unwrap();
            }
        }
    }
    let options = harbor_run::Options {
        tasks: Some(
            tasks
                .iter()
                .take(exceptions.len())
                .map(|task| (*task).into())
                .collect(),
        ),
        variants: Some(vec!["base".into()]),
        trials: 2,
        model: "m".into(),
        parallel: 1,
        out: out.clone(),
        harbor: "must-not-run".into(),
        tarball: None,
        max_usd: Some(1.0),
        dry_run: false,
        estimate_from: Some(out.join("jobs/base-r0")),
        prices: free_prices(),
    };
    (dir, options)
}

#[test]
fn uniform_exceptions_stop_a_job_and_stop_again_on_resume() {
    let (_, options) = exception_run("same-exceptions", &[Some("NonZeroAgentExitCodeError"); 3]);
    for _ in 0..2 {
        harbor_run::run(Path::new(env!("CARGO_MANIFEST_DIR")), &options).unwrap();
        let plan: Plan =
            serde_json::from_str(&std::fs::read_to_string(options.out.join("plan.json")).unwrap())
                .unwrap();
        assert_eq!(plan.jobs.len(), 1, "{plan:?}");
        let reason = plan.stopped.unwrap();
        assert!(reason.contains("base-r0"), "{reason}");
        assert!(reason.contains("NonZeroAgentExitCodeError"), "{reason}");
        assert!(reason.contains("Invalid credential"), "{reason}");
        assert!(!reason.contains("old error"), "{reason}");
    }
}

#[test]
fn mixed_exceptions_or_success_do_not_stop_a_job() {
    for (name, exceptions) in [
        ("mixed-success", [Some("Error"), Some("Error"), None]),
        (
            "mixed-exceptions",
            [Some("Error"), Some("Error"), Some("Other")],
        ),
    ] {
        let (_, options) = exception_run(name, &exceptions);
        harbor_run::run(Path::new(env!("CARGO_MANIFEST_DIR")), &options).unwrap();
        let plan: Plan =
            serde_json::from_str(&std::fs::read_to_string(options.out.join("plan.json")).unwrap())
                .unwrap();
        assert_eq!(plan.jobs.len(), 2, "{plan:?}");
        assert_eq!(plan.stopped, None);
    }
}

#[test]
fn two_matching_exceptions_do_not_stop_a_job() {
    let (_, options) = exception_run("two-exceptions", &[Some("Error"); 2]);
    harbor_run::run(Path::new(env!("CARGO_MANIFEST_DIR")), &options).unwrap();
    let plan: Plan =
        serde_json::from_str(&std::fs::read_to_string(options.out.join("plan.json")).unwrap())
            .unwrap();
    assert_eq!(plan.jobs.len(), 2, "{plan:?}");
    assert_eq!(plan.stopped, None);
}

#[test]
fn uniform_exceptions_stop_even_without_agent_message() {
    let (_, options) = exception_run("no-agent-message", &[Some("Error"); 3]);
    harbor_run::run(Path::new(env!("CARGO_MANIFEST_DIR")), &options).unwrap();
    let plan: Plan =
        serde_json::from_str(&std::fs::read_to_string(options.out.join("plan.json")).unwrap())
            .unwrap();
    assert_eq!(plan.jobs.len(), 1, "{plan:?}");
    let reason = plan.stopped.unwrap();
    assert!(reason.contains("Error"), "{reason}");
    assert!(!reason.contains("last agent message"), "{reason}");
}

#[test]
fn free_timed_out_trials_without_usage_do_not_stop_a_resumed_run() {
    let plan = resumed_unknown_run("free-timeout", free_prices(), "null", false);
    assert_eq!(plan.jobs.len(), 2, "{plan:?}");
    assert_eq!(plan.stopped, None);
}

#[test]
fn free_model_still_stops_for_a_missing_trial() {
    let plan = resumed_unknown_run("free-missing", free_prices(), "null", true);
    assert_eq!(plan.jobs.len(), 1, "{plan:?}");
    assert!(
        plan.stopped
            .unwrap()
            .contains("no cost for answer-from-repo")
    );
}

#[test]
fn paid_and_partially_priced_models_stop_for_unknown_usage() {
    for (name, prices) in [
        (
            "paid-timeout",
            Prices {
                input: Some(1.0),
                ..free_prices()
            },
        ),
        (
            "partial-timeout",
            Prices {
                cache: None,
                ..free_prices()
            },
        ),
    ] {
        let plan = resumed_unknown_run(name, prices, "null", false);
        assert_eq!(plan.jobs.len(), 1, "{plan:?}");
        assert!(
            plan.stopped
                .unwrap()
                .contains("no cost for fix-failing-test")
        );
    }
}

#[test]
fn free_model_still_stops_for_invalid_reported_cost() {
    let plan = resumed_unknown_run("free-invalid", free_prices(), r#"{"cost_usd":-1.0}"#, false);
    assert_eq!(plan.jobs.len(), 1, "{plan:?}");
    assert!(
        plan.stopped
            .unwrap()
            .contains("no cost for fix-failing-test")
    );
}

#[test]
fn the_cap_stops_before_a_job_that_would_pass_it() {
    let plan = capped_run("harbor-cap", 0.3, 1.0, r#"{"cost_usd":0.3}"#);

    // 0.3 a job: three fit under 1.00, a fourth would not.
    assert_eq!(plan.jobs.len(), 3, "{plan:?}");
    assert!(plan.stopped.unwrap().contains("would pass the $1.00 cap"));
}

#[test]
fn a_trial_with_no_known_cost_stops_the_run_after_its_job() {
    let plan = capped_run(
        "harbor-unknown",
        0.01,
        1.0,
        r#"{"n_input_tokens":null,"cost_usd":null}"#,
    );

    assert_eq!(plan.jobs.len(), 1, "{plan:?}");
    assert!(
        plan.stopped
            .unwrap()
            .contains("no cost for fix-failing-test")
    );
}

#[test]
fn a_missing_price_leaves_the_cost_unknown() {
    let usage = Usage {
        input_tokens: Some(1000),
        cache_tokens: Some(0),
        output_tokens: Some(100),
        cost_usd: None,
    };
    let input_only = Prices {
        input: Some(1.0),
        ..Prices::default()
    };

    assert_eq!(input_only.cost(&usage), None);
    let both = Prices {
        output: Some(10.0),
        ..input_only
    };
    assert!(close(both.cost(&usage).unwrap(), 0.002));
    let cached = Usage {
        cache_tokens: Some(500),
        ..usage
    };
    assert_eq!(both.cost(&cached), None);
    let _ = harbor::read_job;
}

#[test]
fn a_pilot_with_any_unknown_cost_gives_no_cost_estimate() {
    let dir = scratch("harbor-partial");
    write_job(&dir, "p", &[("a", 1.0, 0.01)]);
    let unknown = dir.join("jobs/p/b__x");
    std::fs::create_dir_all(&unknown).unwrap();
    std::fs::write(
        unknown.join("result.json"),
        r#"{"task_name":"chauffeur-bench/b","verifier_result":{"rewards":{"reward":1.0}},"exception_info":null,"agent_result":{"n_input_tokens":null,"cost_usd":null}}"#,
    )
    .unwrap();

    let estimate = harbor_run::estimate(&dir, Prices::default()).unwrap();
    assert_eq!((estimate.trials, estimate.cost), (2, None));

    // The report counts the trial whose cost it cannot know.
    let summary = compare::summarize(
        &harbor::read_job(&dir.join("jobs/p"))
            .unwrap()
            .into_iter()
            .map(|trial| sample("full", 0, trial))
            .collect::<Vec<_>>(),
        &["full".into()],
        Prices::default(),
    );
    assert_eq!(summary[0].unknown_cost, 1);
    assert!(
        compare::render(&summary, &[]).contains("| $0.0100 (1 unknown) |"),
        "{}",
        compare::render(&summary, &[])
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_one_trial_pilot_past_its_cap_says_so() {
    let dir = scratch("harbor-pilot-cap");
    let options = harbor_run::Options {
        tasks: Some(vec!["fix-failing-test".into()]),
        variants: Some(vec!["base".into()]),
        trials: 1,
        model: "m".into(),
        parallel: 1,
        out: dir.join("out"),
        harbor: fake_harbor(&dir),
        tarball: None,
        max_usd: Some(0.1),
        dry_run: false,
        estimate_from: None,
        prices: Prices::default(),
    };
    let _guard = HARBOR.lock().unwrap();
    // SAFETY: tests in this binary that run Harbor read FAKE_AGENT only here, one at a time.
    unsafe { std::env::set_var("FAKE_AGENT", r#"{"cost_usd":0.3}"#) };
    harbor_run::run(Path::new(env!("CARGO_MANIFEST_DIR")), &options).unwrap();
    let plan: Plan =
        serde_json::from_str(&std::fs::read_to_string(dir.join("out/plan.json")).unwrap()).unwrap();

    assert!(
        plan.stopped
            .as_deref()
            .is_some_and(|stopped| stopped.contains("spent $0.30, past the $0.10 cap")),
        "{plan:?}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_round_stopped_partway_is_not_counted_as_run() {
    let dir = scratch("harbor-partial-round");
    let mut jobs = harbor_run::schedule(&["base".into(), "full".into()], 2);
    jobs.pop();
    let plan = Plan {
        model: "m".into(),
        tasks: vec!["a".into()],
        variants: vec!["base".into(), "full".into()],
        trials: 2,
        jobs,
        stopped: Some("cap".into()),
        left_out: Default::default(),
    };
    std::fs::write(dir.join("plan.json"), serde_json::to_string(&plan).unwrap()).unwrap();
    for Job { name, .. } in &plan.jobs {
        write_job(&dir, name, &[("a", 1.0, 0.01)]);
    }

    let report =
        std::fs::read_to_string(harbor_run::report(&dir, None, Prices::default()).unwrap())
            .unwrap();
    assert!(report.contains("1 of 2 rounds run in full"), "{report}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_variant_may_set_only_the_listed_env() {
    let variant = |name: &str| chauffeur_bench::inputs::Variant {
        env: [(name.to_string(), "x".to_string())].into(),
        ..chauffeur_bench::inputs::Variant::base("v")
    };

    for name in [
        "TYPESAFE_API_KEY",
        "OPENAI_API_KEY",
        "GH_TOKEN",
        "FOO",
        "MY_API",
        "CHAUFFEUR_STATE_DIR",
        "CHAUFFEUR_DAEMON_TOKEN",
        "chauffeur_judge",
    ] {
        assert_eq!(
            harbor_run::unlisted_env(&[variant(name)]),
            Some(("v".into(), name.into())),
            "{name}"
        );
    }
    for name in harbor_run::VARIANT_ENV {
        assert_eq!(harbor_run::unlisted_env(&[variant(name)]), None, "{name}");
    }
}

#[test]
fn the_variant_env_list_matches_the_harbor_agents() {
    let harbor = Path::new(env!("CARGO_MANIFEST_DIR")).join("harbor");
    let output = std::process::Command::new("python3")
        .args([
            "-c",
            "import agent_env; print(chr(10).join(agent_env.SETTINGS + agent_env.RUST_ENV))",
        ])
        .current_dir(&harbor)
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .output()
        .expect("python3 runs");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let mut python: Vec<String> = String::from_utf8(output.stdout)
        .unwrap()
        .lines()
        .map(str::to_string)
        .chain(harbor_run::PLUGIN_ENV.map(str::to_string))
        .collect();
    let mut rust: Vec<String> = harbor_run::VARIANT_ENV
        .iter()
        .map(|name| (*name).to_string())
        .collect();
    python.sort();
    rust.sort();
    assert_eq!(rust, python);
}

#[test]
fn a_second_trial_of_one_task_in_a_round_fails_the_report() {
    let dir = scratch("harbor-duplicate");
    let plan = Plan {
        model: "m".into(),
        tasks: vec!["a".into()],
        variants: vec!["base".into()],
        trials: 1,
        jobs: harbor_run::schedule(&["base".into()], 1),
        stopped: None,
        left_out: Default::default(),
    };
    std::fs::write(dir.join("plan.json"), serde_json::to_string(&plan).unwrap()).unwrap();
    let name = &plan.jobs[0].name;
    write_job(&dir, name, &[("a", 1.0, 0.01)]);
    let job = dir.join("jobs").join(name);
    std::fs::create_dir_all(job.join("a__y")).unwrap();
    std::fs::copy(job.join("a__x/result.json"), job.join("a__y/result.json")).unwrap();

    let error = harbor_run::report(&dir, None, Prices::default()).unwrap_err();
    assert!(
        error.contains("two trials of a for base round 0"),
        "{error}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_task_harbor_left_without_a_trial_stops_the_run_as_an_unknown_cost() {
    let dir = scratch("harbor-missing");
    let options = harbor_run::Options {
        // The fake Harbor writes a trial for fix-failing-test only.
        tasks: Some(vec!["fix-failing-test".into(), "answer-from-repo".into()]),
        variants: Some(vec!["base".into()]),
        trials: 1,
        model: "m".into(),
        parallel: 1,
        out: dir.join("out"),
        harbor: fake_harbor(&dir),
        tarball: None,
        max_usd: Some(1.0),
        dry_run: false,
        estimate_from: None,
        prices: Prices::default(),
    };
    let pilot = dir.join("pilot");
    write_job(&pilot, "p", &[("fix-failing-test", 1.0, 0.01)]);
    let options = harbor_run::Options {
        estimate_from: Some(pilot),
        ..options
    };
    let _guard = HARBOR.lock().unwrap();
    // SAFETY: tests in this binary that run Harbor read FAKE_AGENT only here, one at a time.
    unsafe { std::env::set_var("FAKE_AGENT", r#"{"cost_usd":0.01}"#) };
    harbor_run::run(Path::new(env!("CARGO_MANIFEST_DIR")), &options).unwrap();
    let plan: Plan =
        serde_json::from_str(&std::fs::read_to_string(dir.join("out/plan.json")).unwrap()).unwrap();

    assert!(
        plan.stopped
            .as_deref()
            .is_some_and(|stopped| stopped.contains("no cost for answer-from-repo")),
        "{plan:?}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_malformed_pilot_trial_fails_the_estimate() {
    let dir = scratch("harbor-malformed");
    write_job(&dir, "p", &[("a", 1.0, 0.01)]);
    let bad = dir.join("jobs/p/b__x");
    std::fs::create_dir_all(&bad).unwrap();
    std::fs::write(bad.join("result.json"), "{ not json").unwrap();

    let error = harbor_run::estimate(&dir, Prices::default()).unwrap_err();
    assert!(error.contains("b__x/result.json"), "{error}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_negative_or_endless_cost_is_unknown_and_a_backwards_span_has_no_time() {
    let reported = |cost: f64| Usage {
        input_tokens: None,
        cache_tokens: None,
        output_tokens: None,
        cost_usd: Some(cost),
    };
    for cost in [-0.5, f64::INFINITY, f64::NAN] {
        assert_eq!(Prices::default().cost(&reported(cost)), None, "{cost}");
    }
    assert_eq!(Prices::default().cost(&reported(0.0)), Some(0.0));

    let dir = scratch("harbor-backwards");
    let trial = dir.join("jobs/p/a__x");
    std::fs::create_dir_all(&trial).unwrap();
    std::fs::write(
        trial.join("result.json"),
        r#"{"task_name":"chauffeur-bench/a","verifier_result":null,"exception_info":null,"agent_result":null,"agent_execution":{"started_at":"2026-12-15T08:01:00Z","finished_at":"2026-12-15T08:00:00Z"}}"#,
    )
    .unwrap();
    assert_eq!(
        harbor::read_job(&dir.join("jobs/p")).unwrap()[0].agent_seconds,
        None
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_plan_with_no_variants_is_an_error_not_a_panic() {
    let dir = scratch("harbor-novariants");
    std::fs::write(
        dir.join("plan.json"),
        serde_json::to_string(&Plan {
            model: "m".into(),
            ..Plan::default()
        })
        .unwrap(),
    )
    .unwrap();

    let error = harbor_run::report(&dir, None, Prices::default()).unwrap_err();
    assert!(error.contains("no variants"), "{error}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_failed_harbor_job_stays_in_the_plan_and_stops_the_run() {
    let dir = scratch("harbor-failed");
    let pilot = dir.join("pilot");
    write_job(&pilot, "p", &[("fix-failing-test", 1.0, 0.1)]);
    let harbor = dir.join("harbor");
    std::fs::write(&harbor, "#!/bin/sh\nexit 3\n").unwrap();
    std::process::Command::new("chmod")
        .arg("+x")
        .arg(&harbor)
        .status()
        .unwrap();
    let options = harbor_run::Options {
        tasks: Some(vec!["fix-failing-test".into()]),
        variants: Some(vec!["base".into()]),
        trials: 3,
        model: "m".into(),
        parallel: 1,
        out: dir.join("out"),
        harbor: harbor.display().to_string(),
        tarball: None,
        max_usd: Some(1.0),
        dry_run: false,
        estimate_from: Some(pilot),
        prices: Prices::default(),
    };

    assert!(harbor_run::run(Path::new(env!("CARGO_MANIFEST_DIR")), &options).is_err());
    let plan: Plan =
        serde_json::from_str(&std::fs::read_to_string(dir.join("out/plan.json")).unwrap()).unwrap();
    assert_eq!(plan.jobs.len(), 1, "{plan:?}");
    assert!(plan.stopped.unwrap().contains("Harbor failed"));
    assert!(!dir.join("out/plan.json.partial").exists());
    // The failed job left no folder; the report still builds.
    harbor_run::report(&dir.join("out"), None, Prices::default()).unwrap();

    // A pilot that cost $0 is no estimate: it would let every job past the cap.
    write_job(&dir.join("free"), "p", &[("fix-failing-test", 1.0, 0.0)]);
    let free = harbor_run::Options {
        estimate_from: Some(dir.join("free")),
        ..options
    };
    let error = harbor_run::run(Path::new(env!("CARGO_MANIFEST_DIR")), &free).unwrap_err();
    assert!(error.contains("--estimate-from"), "{error}");
    // Unless the model is declared free: then the run starts (and here meets
    // the failing Harbor).
    let declared = harbor_run::Options {
        out: dir.join("out-free"),
        prices: Prices {
            input: Some(0.0),
            cache: None,
            output: Some(0.0),
        },
        ..free
    };
    let error = harbor_run::run(Path::new(env!("CARGO_MANIFEST_DIR")), &declared).unwrap_err();
    assert!(!error.contains("--estimate-from"), "{error}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn an_opencode_go_model_names_its_key_variable_for_harbor() {
    let variant = chauffeur_bench::inputs::Variant {
        id: "base".into(),
        setup: chauffeur_bench::inputs::Setup::Base,
        env: std::collections::BTreeMap::new(),
        config: None,
        plugins: Vec::new(),
    };
    let options = |model: &str| harbor_run::Options {
        tasks: None,
        variants: None,
        trials: 1,
        model: model.into(),
        parallel: 1,
        out: PathBuf::from("out"),
        harbor: "harbor".into(),
        tarball: None,
        max_usd: None,
        dry_run: true,
        estimate_from: None,
        prices: Prices::default(),
    };
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));

    let go = harbor_run::extras(root, &variant, &options("opencode-go/muse-ember-1.1-free")).args;
    assert!(
        go.windows(2)
            .any(|pair| pair == ["--api-key-name", "OPENCODE_API_KEY"]),
        "{go:?}"
    );
    // Only the variable's name: no key on the command line.
    assert!(go.iter().all(|arg| !arg.starts_with("oc_")), "{go:?}");
    let other = harbor_run::extras(root, &variant, &options("openai/gpt-6")).args;
    assert!(!other.contains(&"--api-key-name".to_string()), "{other:?}");
}

#[test]
fn a_timestamp_out_of_range_has_no_seconds() {
    assert_eq!(
        harbor::seconds("2026-12-15T08:00:01Z").unwrap()
            - harbor::seconds("2026-12-15T08:00:00Z").unwrap(),
        1.0
    );
    assert!(harbor::seconds("2024-02-29T08:00:00Z").is_some());
    for stamp in [
        "2026-13-15T08:00:00Z",
        "2026-12-32T08:00:00Z",
        "2026-12-15T24:00:00Z",
        "2026-12-15T08:60:00Z",
        "2026-12-15T08:00:-1Z",
        "2026-02-31T08:00:00Z",
        "2025-02-29T08:00:00Z",
        "2026-04-31T08:00:00Z",
        "99999999999999-01-01T00:00:00Z",
    ] {
        assert_eq!(harbor::seconds(stamp), None, "{stamp}");
    }
}

#[test]
fn a_trial_whose_judge_failed_is_not_scored() {
    use chauffeur_bench::audit::ChauffeurMetrics;

    let blind = |errors: u64, calls: u64| Trial {
        chauffeur: Some(ChauffeurMetrics {
            jev_calls: calls,
            jev_errors: errors,
            ..ChauffeurMetrics::default()
        }),
        ..trial("t", Some(1.0), 0.01, 10.0)
    };
    assert!(blind(40, 40).judge_failed());
    assert!(blind(3, 15).judge_failed());
    // A couple of timeouts in a long trial are noise, not a dead judge.
    assert!(!blind(2, 2).judge_failed());
    assert!(!blind(3, 100).judge_failed());
    assert!(!trial("t", Some(1.0), 0.01, 10.0).judge_failed());

    let samples = vec![
        sample("a", 0, trial("t", Some(1.0), 0.01, 10.0)),
        sample("b", 0, blind(40, 40)),
    ];
    let names = ["a".to_string(), "b".to_string()];
    let summaries = compare::summarize(&samples, &names, Prices::default());
    assert_eq!(
        (
            summaries[1].judge_failed,
            summaries[1].broken,
            summaries[1].passed
        ),
        (1, 0, 0)
    );
    assert_eq!(
        compare::compare(&samples, "a", "b", Prices::default()).pairs,
        0
    );
}

#[test]
fn the_audit_counts_each_rules_questions_yeses_and_judge_time() {
    let audit = r#"{"signal":"tool_result","trace":{"elapsed_ms":300,"questions":[{"id":"rules/hand-rolled-patch/misuse","instructions":"Did this call write a file by script?","kind":"noul","round":1},{"id":"permission/shell-file-write-guard","instructions":"Does it write?","kind":"noul","round":1},{"id":"tool-exposure/x","instructions":"Need x?","kind":"noul","round":1}],"answers":[{"id":"rules/hand-rolled-patch/misuse","round":1,"value":0.9},{"id":"permission/shell-file-write-guard","round":1,"value":0.2}]},"effects":[]}"#;
    let metrics = chauffeur_bench::audit::parse(audit);
    let rule = &metrics.rules["rules/hand-rolled-patch"];
    assert_eq!((rule.asked, rule.yes, rule.judge_ms), (1, 1, 100));
    assert_eq!(rule.question_chars, 37);
    assert_eq!(metrics.rules["permission/shell-file-write-guard"].yes, 0);
    assert!(!metrics.rules.contains_key("tool-exposure/x"));
}

#[test]
fn an_ablation_is_compared_over_all_pairs_and_where_its_rule_said_yes() {
    use chauffeur_bench::audit::{ChauffeurMetrics, RuleMetrics};

    let with_rule = |task: &str, reward: f64, cost: f64, yes: u64, judge_ms: u64| Trial {
        chauffeur: Some(ChauffeurMetrics {
            jev_calls: 10,
            jev_elapsed_ms_total: judge_ms,
            rules: [(
                "rules/hand-rolled-patch".to_string(),
                RuleMetrics {
                    asked: 4,
                    yes,
                    question_chars: 400,
                    judge_ms: 200,
                },
            )]
            .into(),
            ..ChauffeurMetrics::default()
        }),
        ..trial(task, Some(reward), cost, 60.0)
    };
    let without = |task: &str, reward: f64, cost: f64| Trial {
        chauffeur: Some(ChauffeurMetrics {
            jev_calls: 6,
            jev_elapsed_ms_total: 600,
            ..ChauffeurMetrics::default()
        }),
        ..trial(task, Some(reward), cost, 50.0)
    };
    let broken = Trial {
        reward: None,
        ..with_rule("crashed", 1.0, 0.5, 3, 9000)
    };
    let samples = vec![
        // Leaves a whole capability out: never the reference, and no ablation
        // section of its own.
        sample("no-tools", 0, without("bait", 1.0, 0.01)),
        sample("full", 0, with_rule("bait", 1.0, 0.02, 2, 1400)),
        sample("full", 0, with_rule("plain", 1.0, 0.01, 0, 1000)),
        // Broken: in no average and no pair.
        sample("full", 0, broken),
        sample("no-patch", 0, without("bait", 0.0, 0.03)),
        sample("no-patch", 0, without("plain", 1.0, 0.01)),
        sample("no-patch", 0, without("crashed", 1.0, 0.01)),
    ];
    let plan = Plan {
        model: "m".into(),
        tasks: vec!["bait".into(), "plain".into(), "crashed".into()],
        variants: vec!["no-tools".into(), "full".into(), "no-patch".into()],
        trials: 1,
        jobs: Vec::new(),
        stopped: None,
        left_out: [
            ("no-tools".to_string(), vec!["tool-exposure".to_string()]),
            (
                "no-patch".to_string(),
                vec!["rules/hand-rolled-patch".to_string()],
            ),
        ]
        .into(),
    };
    let text = chauffeur_bench::rules_report::render(&samples, &plan, Prices::default());

    assert!(text.contains("## Rules in full"), "{text}");
    assert!(
        text.contains("| rules/hand-rolled-patch | 4.0 | 1.00 | 1 | 200 ms | 100 |"),
        "{text}"
    );
    assert!(
        text.contains("## no-patch: without rules/hand-rolled-patch"),
        "{text}"
    );
    assert!(text.contains("| all | 2 | -50.0 pts"), "{text}");
    assert!(
        text.contains("| where it said yes | 1 | -100.0 pts"),
        "{text}"
    );
    assert!(text.contains("over 2 scored trials"), "{text}");
    assert!(!text.contains("no-tools"), "{text}");
}
