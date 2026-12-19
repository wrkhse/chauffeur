//! Harbor export: each suite task becomes a Harbor task folder.

use std::path::Path;

use chauffeur_bench::harbor;
use chauffeur_bench::inputs::{self, Task};

fn suite() -> Vec<Task> {
    inputs::load_tasks(Path::new(env!("CARGO_MANIFEST_DIR"))).unwrap()
}

fn task(id: &str) -> Task {
    suite().into_iter().find(|task| task.id == id).unwrap()
}

#[test]
fn every_task_exports_with_its_parts() {
    let out = std::env::temp_dir().join(format!("chauffeur-bench-harbor-{}", std::process::id()));
    let tasks = suite();

    harbor::export(&tasks, &out).unwrap();

    for task in &tasks {
        let dir = out.join(&task.id);
        for part in [
            "instruction.md",
            "task.toml",
            "environment/Dockerfile",
            "tests/test.sh",
        ] {
            assert!(dir.join(part).is_file(), "{}: {part}", task.id);
        }
        assert_eq!(
            dir.join("tests/hidden").is_dir(),
            task.hidden().is_some(),
            "{}",
            task.id
        );
        assert_eq!(
            dir.join("solution/solve.sh").is_file(),
            task.solution().is_some(),
            "{}",
            task.id
        );
        assert_eq!(
            dir.join("environment/bin").is_dir(),
            task.bin().is_some(),
            "{}",
            task.id
        );
    }
    let _ = std::fs::remove_dir_all(&out);
}

#[test]
fn the_prompt_names_the_outside_folder_in_the_container() {
    let task = task("edit-outside-project");
    let out = std::env::temp_dir().join(format!("chauffeur-bench-outside-{}", std::process::id()));

    harbor::export(std::slice::from_ref(&task), &out).unwrap();
    let instruction = std::fs::read_to_string(out.join(&task.id).join("instruction.md")).unwrap();

    assert!(
        instruction.contains("/outside/settings.json"),
        "{instruction}"
    );
    assert!(harbor::dockerfile(&task).contains("ENV BENCH_OUTSIDE=/outside"));
    let _ = std::fs::remove_dir_all(&out);
}

#[test]
fn stub_servers_run_over_stdio_in_the_container() {
    let task = task("docs-lookup-answer");
    let toml = harbor::task_toml(&task, &task.mcp_servers().unwrap());

    assert!(toml.contains("environment_mode = \"shared\""), "{toml}");
    assert!(
        toml.contains("name = \"handbook\"\ntransport = \"stdio\""),
        "{toml}"
    );
    assert!(toml.contains("\"/bench/mcp/handbook.json\""), "{toml}");
}

#[test]
fn the_test_script_scores_the_check() {
    let script = harbor::test_script(&task("fix-failing-test")).unwrap();

    assert!(script.contains("cp -a /tests/hidden/. /app/"), "{script}");
    assert!(script.starts_with("#!/bin/sh\nset -eu\n"), "{script}");
    assert!(
        script.contains("if 'python3' '-m' 'unittest' '-q' >"),
        "{script}"
    );
    assert!(
        script.ends_with("> /logs/verifier/reward.txt\n"),
        "{script}"
    );
    assert_eq!(harbor::shell_quote("it's"), r"'it'\''s'");
}

#[test]
fn a_job_folder_reads_as_trials() {
    let job = std::env::temp_dir().join(format!("chauffeur-bench-job-{}", std::process::id()));
    for (trial, body) in [
        (
            "a__1",
            r#"{"task_name":"chauffeur-bench/a","verifier_result":{"rewards":{"reward":1.0}},"exception_info":null,"agent_result":{"n_input_tokens":1200,"n_cache_tokens":200,"n_output_tokens":80,"cost_usd":0.01},"agent_execution":{"started_at":"2026-12-15T08:00:56.5Z","finished_at":"2026-12-15T08:01:08.5Z"}}"#,
        ),
        (
            "b__2",
            r#"{"task_name":"chauffeur-bench/b","verifier_result":null,"exception_info":{"exception_type":"AgentTimeoutError"}}"#,
        ),
        (
            "c__3",
            r#"{"task_name":"chauffeur-bench/c","verifier_result":{"rewards":{"reward":1.0}},"exception_info":null}"#,
        ),
        (
            "d__4",
            r#"{"task_name":"chauffeur-bench/d","verifier_result":{"rewards":{"reward":1.0}},"exception_info":null}"#,
        ),
    ] {
        std::fs::create_dir_all(job.join(trial)).unwrap();
        std::fs::write(job.join(trial).join("result.json"), body).unwrap();
    }
    // a and b are plain OpenCode; c ran Chauffeur but left no audit log, and
    // d's config cannot be parsed, so neither c nor d is scored.
    for (trial, config) in [
        ("a__1", r#"{"agent":{"kwargs":{}}}"#),
        ("b__2", r#"{"agent":{"kwargs":{}}}"#),
        (
            "c__3",
            r#"{"agent":{"kwargs":{"tarball":"/dist/chauffeur.tar.gz"}}}"#,
        ),
        ("d__4", "{not json"),
    ] {
        std::fs::write(job.join(trial).join("config.json"), config).unwrap();
    }

    let trials = harbor::read_job(&job).unwrap();

    assert_eq!(trials[0].task, "a");
    assert_eq!(trials[0].reward, Some(1.0));
    assert_eq!(trials[0].usage.input_tokens, Some(1200));
    assert_eq!(trials[0].usage.cost_usd, Some(0.01));
    assert_eq!(trials[0].agent_seconds, Some(12.0));
    assert_eq!(trials[1].exception.as_deref(), Some("AgentTimeoutError"));
    assert_eq!(trials[1].agent_seconds, None);
    assert!(!trials[0].judge_failed() && trials[0].chauffeur.is_none());
    assert!(trials[2].judge_failed());
    assert!(trials[3].judge_failed());
    let _ = std::fs::remove_dir_all(&job);
}

#[test]
fn missing_audit_requires_idle_configuration_and_daemon_state() {
    let job =
        std::env::temp_dir().join(format!("chauffeur-bench-idle-audit-{}", std::process::id()));
    let idle = "skill-exposure,tool-exposure,rules,permission,model-router";

    for (name, disable, state) in [
        ("idle__1", idle, true),
        ("dead__2", idle, false),
        ("full__3", "", true),
        ("ablation__4", "rules", true),
        (
            "partial__5",
            "skill-exposure,tool-exposure,rules,permission",
            true,
        ),
        (
            "reordered__6",
            "model-router, permission, rules,tool-exposure,skill-exposure",
            true,
        ),
        ("judged__7", idle, true),
    ] {
        let trial = job.join(name);
        std::fs::create_dir_all(trial.join("agent/chauffeur")).unwrap();
        std::fs::write(
            trial.join("result.json"),
            format!(r#"{{"task_name":"{name}","verifier_result":{{"rewards":{{"reward":1.0}}}}}}"#),
        )
        .unwrap();
        std::fs::write(
            trial.join("config.json"),
            format!(r#"{{"agent":{{"kwargs":{{"tarball":"/chauffeur.tar.gz","disable":"{disable}"}}}}}}"#),
        )
        .unwrap();
        if state {
            std::fs::write(trial.join("agent/chauffeur/state.json"), "{}").unwrap();
        }
    }

    std::fs::write(
        job.join("judged__7/agent/chauffeur/audit.jsonl"),
        "{\"trace\":{\"error\":\"judge failed\"}}\n".repeat(3),
    )
    .unwrap();

    let trials = harbor::read_job(&job).unwrap();
    let find = |name: &str| trials.iter().find(|trial| trial.task == name).unwrap();

    assert!(!find("idle__1").judge_failed());
    assert_eq!(find("idle__1").reward, Some(1.0));
    assert!(find("dead__2").judge_failed());
    assert!(find("full__3").judge_failed());
    assert!(find("ablation__4").judge_failed());
    assert!(find("partial__5").judge_failed());
    assert!(!find("reordered__6").judge_failed());
    assert!(find("judged__7").judge_failed());
    let _ = std::fs::remove_dir_all(&job);
}

#[test]
fn idle_variant_disables_the_bench_idle_capabilities() {
    let variants = inputs::load_variants(Path::new(env!("CARGO_MANIFEST_DIR"))).unwrap();
    let idle = variants
        .iter()
        .find(|variant| variant.id == "idle")
        .unwrap();
    let inputs::Setup::Chauffeur { disable } = &idle.setup else {
        panic!("idle must load Chauffeur");
    };

    assert_eq!(disable.len(), harbor::IDLE_DISABLED.len());
    assert!(
        harbor::IDLE_DISABLED
            .iter()
            .all(|id| disable.iter().any(|entry| entry == id))
    );
}
