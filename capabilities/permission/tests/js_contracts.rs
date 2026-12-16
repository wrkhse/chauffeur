//! JavaScript contracts: the same fields as a JSON contract, with
//! `decide(facts)` settling a request's branch without asking the judge.

use std::sync::{Arc, Mutex};

use chauffeur_capability_permission::{Permission, Skill, load_skills};
use chauffeur_core::{
    Answer, AnswerValue, Capability, Effect, Engine, PermissionDecision, Question, Resource,
    Signal, SignalKind, SystemOne, SystemOneError,
};

/// Answers every contract question yes, and records which were asked.
struct Recording(Arc<Mutex<Vec<String>>>);

impl SystemOne for Recording {
    fn name(&self) -> &str {
        "recording"
    }

    fn ask(&mut self, _: &str, questions: &[Question]) -> Result<Vec<Answer>, SystemOneError> {
        let mut asked = self.0.lock().unwrap();

        Ok(questions
            .iter()
            .map(|question| {
                asked.push(question.id.clone());
                Answer {
                    id: question.id.clone(),
                    value: AnswerValue::Noul(if question.id.starts_with("core/") {
                        0.0
                    } else {
                        0.95
                    }),
                    confidence: Some(0.9),
                }
            })
            .collect())
    }
}

/// The shipped write guard, as JavaScript with `decide` added.
fn guard(decide: &str) -> Skill {
    let folder = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../skills/permission");
    let shipped = load_skills(&folder)
        .unwrap()
        .into_iter()
        .find(|skill| skill.identity.id == "shell-file-write-guard")
        .unwrap();
    let fields = serde_json::to_string(&shipped).unwrap();
    let source = format!("const contract = {fields}; contract.{decide}; export default contract;");

    Skill::from_js("guard.js", &source).unwrap()
}

const DECIDE: &str = r#"decide = (facts) => {
  const command = facts.resources[0].resolved;
  if (/^sed -i /.test(command) && facts.evidence.resource_present) return "positive";
  if (command.startsWith("cargo ")) return "negative";
  if (command === "boom") throw new Error("boom");
  return null;
}"#;

fn shell(command: &str) -> Signal {
    Signal {
        agent_id: "ses".into(),
        at: 1,
        kind: SignalKind::PermissionRequest {
            action: "shell".into(),
            resources: vec![Resource {
                requested: command.into(),
                resolved: command.into(),
            }],
            request: String::new(),
            workspace: "/work/app".into(),
            user_requests: vec!["fix the parser".into()],
            host_decision: PermissionDecision::Ask,
        },
    }
}

/// The host's answer, and whether the guard's question was asked.
fn run(skill: Skill, command: &str) -> (Option<PermissionDecision>, bool) {
    let asked = Arc::new(Mutex::new(Vec::new()));
    let capabilities: Vec<Box<dyn Capability>> = vec![Box::new(Permission::new(vec![skill]))];
    let mut engine = Engine::new(Box::new(Recording(Arc::clone(&asked))), capabilities).unwrap();
    let effects = engine.ingest(&shell(command)).unwrap();
    let decision = effects.iter().find_map(|effect| match effect {
        Effect::Permission { decision, .. } => Some(*decision),
        _ => None,
    });
    let asked = asked
        .lock()
        .unwrap()
        .iter()
        .any(|id| id.contains("shell-file-write-guard"));

    (decision, asked)
}

#[test]
fn code_settles_what_it_knows_and_leaves_the_rest_to_the_judge() {
    // A plain in-place edit by script: denied with no question.
    assert_eq!(
        run(guard(DECIDE), "sed -i s/a/b/ src/lib.rs"),
        (Some(PermissionDecision::Deny), false)
    );
    // A build: the guard abstains, so the host decides, again with no question.
    assert_eq!(run(guard(DECIDE), "cargo build"), (None, false));
    // Anything else goes to the judge, which says yes here.
    assert_eq!(
        run(guard(DECIDE), "python3 rewrite.py"),
        (Some(PermissionDecision::Deny), true)
    );
}

#[test]
fn code_that_fails_is_a_judge_failure_and_asks_nothing() {
    // The write guard abstains on a judge failure.
    assert_eq!(run(guard(DECIDE), "boom"), (None, false));
    // Code that runs past its 50 ms is stopped, and fails the same way.
    let started = std::time::Instant::now();
    assert_eq!(
        run(
            guard("decide = () => { for (;;) {} }"),
            "python3 rewrite.py"
        ),
        (None, false)
    );
    assert!(started.elapsed() < std::time::Duration::from_secs(2));
}

#[test]
fn a_js_contract_is_checked_like_a_json_one() {
    let error = Skill::from_js("x.js", "export default { schema_version: 1 };").unwrap_err();
    assert!(error.contains("invalid skill"), "{error}");
    let folder = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../skills/permission");
    let fields = serde_json::to_string(&load_skills(&folder).unwrap()[0]).unwrap();
    let error = Skill::from_js(
        "x.js",
        &format!("const c = {fields}; c.judge = () => 1; export default c;"),
    )
    .unwrap_err();
    assert!(
        error.contains("only decide may be a function, not judge"),
        "{error}"
    );
    let wrong = Skill::from_js(
        "x.js",
        &format!("const c = {fields}; c.decide = () => 'yes'; export default c;"),
    )
    .unwrap();
    let error = wrong.decide(&serde_json::json!({})).unwrap_err();
    assert!(
        error.contains("not positive, negative, uncertain or null"),
        "{error}"
    );
}
