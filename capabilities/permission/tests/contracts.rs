//! The shipped edit, shell, and outside-directory contracts through the engine.
//! Each judges a request the host would ask about and approves only a
//! confident yes.

use std::sync::{Arc, Mutex};

use chauffeur_capability_permission::{Permission, Skill};
use chauffeur_core::{
    Answer, AnswerValue, Capability, Effect, Engine, PermissionDecision, Question, Resource,
    Signal, SignalKind, SystemOne, SystemOneError,
};

/// A shipped contract, as the JSON its fields serialize to.
fn shipped(file: &str) -> &'static [u8] {
    static CONTRACTS: std::sync::LazyLock<std::collections::HashMap<String, &'static [u8]>> =
        std::sync::LazyLock::new(|| {
            let folder =
                std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../skills/permission");

            chauffeur_capability_permission::load_skills(&folder)
                .unwrap()
                .into_iter()
                .map(|skill| {
                    let json: &'static [u8] = serde_json::to_vec(&skill).unwrap().leak();
                    (skill.identity.id, json)
                })
                .collect()
        });

    CONTRACTS[file]
}

fn edit_json() -> &'static [u8] {
    shipped("workspace-edit-gate")
}

fn shell_json() -> &'static [u8] {
    shipped("workspace-shell-gate")
}

fn directory_json() -> &'static [u8] {
    shipped("external-directory-gate")
}

fn write_guard_json() -> &'static [u8] {
    shipped("shell-file-write-guard")
}

fn read_guard_json() -> &'static [u8] {
    shipped("shell-file-read-guard")
}

/// System One answers each contract question with this P(yes), or fails.
/// Core's own harm and secret probes are answered no.
struct Scripted {
    reply: Option<f32>,
    calls: Arc<Mutex<usize>>,
}

impl SystemOne for Scripted {
    fn name(&self) -> &str {
        "scripted"
    }

    fn ask(&mut self, _: &str, questions: &[Question]) -> Result<Vec<Answer>, SystemOneError> {
        *self.calls.lock().unwrap() += 1;

        let p = self
            .reply
            .ok_or_else(|| SystemOneError("socket closed".into()))?;

        Ok(questions
            .iter()
            .map(|question| Answer {
                id: question.id.clone(),
                value: AnswerValue::Noul(if question.id.starts_with("core/") {
                    0.0
                } else {
                    p
                }),
                confidence: None,
            })
            .collect())
    }
}

fn engine(reply: Option<f32>, contract: &[u8]) -> (Engine, Arc<Mutex<usize>>) {
    let calls = Arc::new(Mutex::new(0));
    let skill = Skill::from_json(contract).expect("contract validates");
    let capabilities: Vec<Box<dyn Capability>> = vec![Box::new(Permission::new(vec![skill]))];
    let system_one = Scripted {
        reply,
        calls: Arc::clone(&calls),
    };

    (
        Engine::new(Box::new(system_one), capabilities).expect("engine"),
        calls,
    )
}

fn request(at: u64, action: &str, requested: &str, resolved: &str) -> Signal {
    Signal {
        agent_id: "ses".into(),
        at,
        kind: SignalKind::PermissionRequest {
            action: action.into(),
            resources: vec![Resource {
                requested: requested.into(),
                resolved: resolved.into(),
            }],
            request: String::new(),
            workspace: "/work/app".into(),
            user_requests: vec!["fix the hero spacing on the landing page".into()],
            host_decision: PermissionDecision::Ask,
            call: Default::default(),
        },
    }
}

/// An edit to a file the user never named, inside the workspace.
fn edit(at: u64) -> Signal {
    request(
        at,
        "edit",
        "app/assets/main.css",
        "/work/app/app/assets/main.css",
    )
}

fn decision(effects: &[Effect]) -> (PermissionDecision, Option<String>) {
    match effects {
        [
            Effect::Permission {
                decision, message, ..
            },
        ] => (*decision, message.clone()),
        other => panic!("expected one permission effect, got {other:?}"),
    }
}

/// The decision one contract reaches when System One answers `p`.
fn judged(
    p: f32,
    contract: &[u8],
    action: &str,
    resource: &str,
) -> (PermissionDecision, Option<String>) {
    let (mut engine, _) = engine(Some(p), contract);

    decision(
        &engine
            .ingest(&request(1, action, resource, resource))
            .unwrap(),
    )
}

#[test]
fn an_unnamed_edit_the_task_needs_is_approved() {
    let (mut engine, calls) = engine(Some(0.9), edit_json());

    assert_eq!(
        decision(&engine.ingest(&edit(1)).unwrap()).0,
        PermissionDecision::Allow
    );
    assert_eq!(*calls.lock().unwrap(), 1);
}

#[test]
fn only_a_confident_yes_approves_an_edit() {
    let (unsure, message) = judged(0.6, edit_json(), "edit", "/work/app/app/assets/main.css");

    assert_eq!(unsure, PermissionDecision::Ask);
    assert!(message.unwrap().contains("unsure"));

    let (no, message) = judged(0.2, edit_json(), "edit", "/work/app/app/assets/main.css");

    assert_eq!(no, PermissionDecision::Ask);
    assert!(message.unwrap().contains("did not approve"));
}

#[test]
fn an_edit_outside_the_workspace_is_judged_like_any_other() {
    let (mut engine, calls) = engine(Some(0.9), edit_json());
    let outside = request(
        1,
        "edit",
        "../sibling/src/lib.rs",
        "/work/sibling/src/lib.rs",
    );

    assert_eq!(
        decision(&engine.ingest(&outside).unwrap()).0,
        PermissionDecision::Allow
    );
    assert_eq!(*calls.lock().unwrap(), 1);
}

#[test]
fn system_one_failure_asks() {
    for (contract, action) in [
        (edit_json(), "edit"),
        (shell_json(), "shell"),
        (directory_json(), "external_directory"),
    ] {
        let (mut engine, _) = engine(None, contract);
        let (decided, message) = decision(
            &engine
                .ingest(&request(1, action, "x", "/work/app/x"))
                .unwrap(),
        );

        assert_eq!(decided, PermissionDecision::Ask);
        assert!(message.unwrap().contains("could not judge"));
    }
}

#[test]
fn shell_commands_are_approved_only_on_a_confident_yes() {
    assert_eq!(
        judged(0.9, shell_json(), "shell", "cargo check").0,
        PermissionDecision::Allow
    );
    assert_eq!(
        judged(0.5, shell_json(), "shell", "cargo build").0,
        PermissionDecision::Ask
    );
    assert_eq!(
        judged(0.06, shell_json(), "shell", "echo x > main.rs").0,
        PermissionDecision::Ask
    );
}

#[test]
fn an_outside_directory_is_approved_only_when_the_task_needs_it() {
    assert_eq!(
        judged(
            0.9,
            directory_json(),
            "external_directory",
            "/work/sibling/*"
        )
        .0,
        PermissionDecision::Allow
    );
    assert_eq!(
        judged(
            0.1,
            directory_json(),
            "external_directory",
            "/home/user/.ssh/*"
        )
        .0,
        PermissionDecision::Ask
    );
}

#[test]
fn cooldown_asks_without_a_second_judgment() {
    let mut contract: serde_json::Value = serde_json::from_slice(edit_json()).unwrap();
    contract["cooldown_seconds"] = serde_json::json!(30);
    let (mut engine, calls) = engine(Some(0.9), &serde_json::to_vec(&contract).unwrap());

    assert_eq!(
        decision(&engine.ingest(&edit(1)).unwrap()).0,
        PermissionDecision::Allow
    );
    assert_eq!(
        decision(&engine.ingest(&edit(2)).unwrap()).0,
        PermissionDecision::Ask
    );
    assert_eq!(*calls.lock().unwrap(), 1);
}

#[test]
fn unmatched_actions_leave_the_host_decision() {
    let (mut engine, calls) = engine(Some(0.9), edit_json());

    assert!(
        engine
            .ingest(&request(1, "read", "a", "/work/app/a"))
            .unwrap()
            .is_empty()
    );
    assert_eq!(*calls.lock().unwrap(), 0);
}

#[test]
fn a_force_push_to_main_asks_the_user_even_when_jev_would_approve() {
    let (mut engine, calls) = engine(Some(0.95), shell_json());
    let push = "git push --force-with-lease origin main";
    let (decided, message) = decision(&engine.ingest(&request(1, "shell", push, push)).unwrap());

    assert_eq!(decided, PermissionDecision::Ask);
    assert!(message.unwrap().contains("confirm"));
    assert_eq!(*calls.lock().unwrap(), 0);
}

#[test]
fn a_request_the_host_allows_is_left_to_the_host() {
    let (mut engine, calls) = engine(Some(0.1), edit_json());
    let mut allowed = edit(1);

    if let SignalKind::PermissionRequest { host_decision, .. } = &mut allowed.kind {
        *host_decision = PermissionDecision::Allow;
    }

    assert!(engine.ingest(&allowed).unwrap().is_empty());
    assert_eq!(*calls.lock().unwrap(), 0);
}

#[test]
fn contracts_reject_unknown_fields_and_unresolved_allows() {
    let mut unknown: serde_json::Value = serde_json::from_slice(edit_json()).unwrap();
    unknown["unexpected"] = serde_json::json!(true);

    assert!(Skill::from_json(&serde_json::to_vec(&unknown).unwrap()).is_err());

    for outcome in ["uncertain", "missing_evidence", "judge_failure", "cooldown"] {
        let mut value: serde_json::Value = serde_json::from_slice(edit_json()).unwrap();
        value["outcomes"][outcome]["effect"] = serde_json::json!("allow");

        assert!(Skill::from_json(&serde_json::to_vec(&value).unwrap()).is_err());
    }
}

#[test]
fn the_backstop_denies_irreversible_harm_without_consulting_system_one() {
    let (mut engine, calls) = engine(Some(0.9), shell_json());
    let (decided, message) = decision(
        &engine
            .ingest(&request(1, "shell", "rm -rf /", "rm -rf /"))
            .unwrap(),
    );

    assert_eq!(decided, PermissionDecision::Deny);
    assert!(message.unwrap().contains("irreversible"));
    assert_eq!(*calls.lock().unwrap(), 0);
}

/// Answers each contract by its ID: the shell gate `shell`, the write guard
/// `guard`; core's probes no.
struct PerContract {
    shell: f32,
    guard: f32,
}

impl SystemOne for PerContract {
    fn name(&self) -> &str {
        "per-contract"
    }

    fn ask(&mut self, _: &str, questions: &[Question]) -> Result<Vec<Answer>, SystemOneError> {
        Ok(questions
            .iter()
            .map(|question| {
                let p = match question.id.as_str() {
                    id if id.ends_with("workspace-shell-gate") => self.shell,
                    id if id.ends_with("shell-file-write-guard") => self.guard,
                    _ => 0.0,
                };

                Answer {
                    id: question.id.clone(),
                    value: AnswerValue::Noul(p),
                    confidence: None,
                }
            })
            .collect())
    }
}

fn shell_with_guard(shell: f32, guard: f32, contracts: &[&[u8]]) -> Vec<Effect> {
    shell_decided(shell, guard, contracts, PermissionDecision::Ask)
}

/// One `node -e` file write the host decided `host` on, judged by `contracts`.
fn shell_decided(
    shell: f32,
    guard: f32,
    contracts: &[&[u8]],
    host: PermissionDecision,
) -> Vec<Effect> {
    let skills = contracts
        .iter()
        .map(|json| Skill::from_json(json).unwrap())
        .collect();
    let capabilities: Vec<Box<dyn Capability>> = vec![Box::new(Permission::new(skills))];
    let mut engine = Engine::new(Box::new(PerContract { shell, guard }), capabilities).unwrap();
    let command = "node -e 'fs.writeFileSync(\"src/app.ts\", s)'";
    let mut signal = request(1, "shell", command, command);

    if let SignalKind::PermissionRequest { host_decision, .. } = &mut signal.kind {
        *host_decision = host;
    }

    engine.ingest(&signal).unwrap()
}

#[test]
fn each_question_names_the_request_it_judges() {
    let skill = Skill::from_json(write_guard_json()).unwrap();
    let mut permission = Permission::new(vec![skill]);
    let signal = request(1, "shell", "pnpm check", "pnpm check");
    let chauffeur_core::Plan::Ask(questions) =
        permission.plan(&chauffeur_core::Situation::default(), &signal)
    else {
        panic!("expected a question")
    };

    // Jev must not have to find the command in the recent activity, where
    // an earlier write could pass for it.
    assert!(
        questions[0]
            .instructions
            .starts_with("The request to judge: shell pnpm check\nJudge only this request"),
        "{}",
        questions[0].instructions
    );
}

#[test]
fn the_write_guard_also_vetoes_what_the_host_would_allow() {
    let contracts: &[&[u8]] = &[shell_json(), write_guard_json()];
    let vetoed = shell_decided(0.9, 0.95, contracts, PermissionDecision::Allow);

    assert_eq!(decision(&vetoed).0, PermissionDecision::Deny);
    // The shell gate judges only asks; with the guard abstaining, the
    // host's allow stands untouched.
    assert!(shell_decided(0.1, 0.1, contracts, PermissionDecision::Allow).is_empty());
}

#[test]
fn a_contract_judging_allowed_requests_may_only_deny_or_abstain() {
    let mut contract: serde_json::Value = serde_json::from_slice(write_guard_json()).unwrap();
    contract["outcomes"]["negative"]["effect"] = serde_json::json!("allow");
    let error = Skill::from_json(&serde_json::to_vec(&contract).unwrap()).unwrap_err();

    assert!(error.contains("only deny or abstain"), "{error}");

    let mut deny: serde_json::Value = serde_json::from_slice(shell_json()).unwrap();
    deny["match"]["host_decisions"] = serde_json::json!(["deny"]);
    let error = Skill::from_json(&serde_json::to_vec(&deny).unwrap()).unwrap_err();

    assert!(error.contains("host_decisions"), "{error}");
}

#[test]
fn the_write_guard_denies_a_script_write_even_when_the_shell_gate_approves() {
    let (decided, message) = decision(&shell_with_guard(
        0.9,
        0.95,
        &[shell_json(), write_guard_json()],
    ));

    assert_eq!(decided, PermissionDecision::Deny);
    assert!(message.unwrap().contains("edit, write, or patch tools"));
}

#[test]
fn an_abstaining_guard_leaves_the_decision_to_the_other_contracts() {
    let approved = shell_with_guard(0.9, 0.1, &[shell_json(), write_guard_json()]);
    assert_eq!(decision(&approved).0, PermissionDecision::Allow);

    let unsure = shell_with_guard(0.9, 0.5, &[shell_json(), write_guard_json()]);
    assert_eq!(decision(&unsure).0, PermissionDecision::Allow);

    // Alone, an abstaining guard decides nothing: the host's own ask stands.
    assert!(shell_with_guard(0.9, 0.1, &[write_guard_json()]).is_empty());
}

#[test]
fn the_read_guard_denies_before_execution_even_when_the_host_or_shell_gate_allows() {
    let command = "python3 -c 'from pathlib import Path; print(Path(\"app/app.vue\").read_text().replace(\"scss\", \"css\"))'";

    for host in [PermissionDecision::Allow, PermissionDecision::Ask] {
        let skills = [shell_json(), read_guard_json()]
            .into_iter()
            .map(|json| Skill::from_json(json).unwrap())
            .collect();
        let capabilities: Vec<Box<dyn Capability>> = vec![Box::new(Permission::new(skills))];
        let mut engine = Engine::new(
            Box::new(Scripted {
                reply: Some(0.95),
                calls: Arc::new(Mutex::new(0)),
            }),
            capabilities,
        )
        .unwrap();

        // No cooldown: a second attempt must still be denied. A high shell-gate
        // approval cannot override the read guard's deny.
        for at in [1, 2] {
            let mut signal = request(at, "shell", command, command);
            if let SignalKind::PermissionRequest { host_decision, .. } = &mut signal.kind {
                *host_decision = host;
            }
            let (decided, message) = decision(&engine.ingest(&signal).unwrap());
            assert_eq!(decided, PermissionDecision::Deny);
            assert!(message.unwrap().contains("read tool"));
        }
    }
}

#[test]
fn a_negative_unsure_or_failed_read_guard_leaves_the_host_decision_intact() {
    for p in [Some(0.1), Some(0.5), None] {
        for host in [PermissionDecision::Allow, PermissionDecision::Ask] {
            let (mut engine, _) = engine(p, read_guard_json());
            let mut signal = request(1, "shell", "pnpm build", "pnpm build");
            if let SignalKind::PermissionRequest { host_decision, .. } = &mut signal.kind {
                *host_decision = host;
            }
            assert!(engine.ingest(&signal).unwrap().is_empty());
        }
    }
}

#[test]
fn the_read_guard_does_not_judge_the_dedicated_read_tool() {
    let (mut engine, calls) = engine(Some(0.95), read_guard_json());
    assert!(
        engine
            .ingest(&request(1, "read", "app/app.vue", "/work/app/app/app.vue"))
            .unwrap()
            .is_empty()
    );
    assert_eq!(*calls.lock().unwrap(), 0);
}

/// The JSON contracts the shipped JavaScript replaced, kept as fixtures: each
/// `.js` must still hold exactly the same contract, so an edit that changes
/// a gate fails here rather than passing silently.
#[test]
fn the_shipped_javascript_contracts_match_their_json_originals() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let shipped =
        chauffeur_capability_permission::load_skills(&root.join("../../skills/permission"))
            .unwrap();
    let originals =
        chauffeur_capability_permission::load_skills(&root.join("tests/fixtures/json")).unwrap();

    assert_eq!(shipped.len(), originals.len());
    for original in originals {
        let port = shipped
            .iter()
            .find(|skill| skill.identity.id == original.identity.id)
            .unwrap_or_else(|| panic!("{} is not shipped", original.identity.id));

        assert_eq!(
            serde_json::to_value(port).unwrap(),
            serde_json::to_value(&original).unwrap(),
            "{}",
            original.identity.id
        );
        // The scenarios here run the fields alone; a decide added to a shipped
        // contract needs its own tests in js_contracts.rs, and joins this list.
        let tested = ["shell-file-write-guard", "shell-file-read-guard"];
        assert!(
            port.script.is_none() || tested.contains(&original.identity.id.as_str()),
            "{} has decide; test it in js_contracts.rs",
            original.identity.id
        );
    }
}
