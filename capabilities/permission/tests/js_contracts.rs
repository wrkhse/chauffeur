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
    run_contract(skill, "shell-file-write-guard", command)
}

/// A shipped contract, as it is loaded.
fn shipped(id: &str) -> Skill {
    let folder = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../skills/permission");
    load_skills(&folder)
        .unwrap()
        .into_iter()
        .find(|skill| skill.identity.id == id)
        .unwrap()
}

/// The host's answer, and whether contract `id`'s question was asked.
fn run_contract(skill: Skill, id: &str, command: &str) -> (Option<PermissionDecision>, bool) {
    let asked = Arc::new(Mutex::new(Vec::new()));
    let capabilities: Vec<Box<dyn Capability>> = vec![Box::new(Permission::new(vec![skill]))];
    let mut engine = Engine::new(Box::new(Recording(Arc::clone(&asked))), capabilities).unwrap();
    let effects = engine.ingest(&shell(command)).unwrap();
    let decision = effects.iter().find_map(|effect| match effect {
        Effect::Permission { decision, .. } => Some(*decision),
        _ => None,
    });
    let asked = asked.lock().unwrap().iter().any(|asked| asked.contains(id));

    (decision, asked)
}

const DENIED: (Option<PermissionDecision>, bool) = (Some(PermissionDecision::Deny), false);
const LEFT: (Option<PermissionDecision>, bool) = (None, false);
/// Asked, and the recording judge says yes.
const JUDGED: (Option<PermissionDecision>, bool) = (Some(PermissionDecision::Deny), true);

#[test]
fn the_shipped_write_guard_settles_plain_commands_in_code() {
    for (command, wanted) in [
        ("sed -i s/a/b/ src/lib.rs", DENIED),
        ("/usr/bin/sed -i s/a/b/ src/lib.rs", DENIED),
        (
            "/usr/bin/env FOO=1 /usr/bin/sed -i s/a/b/ src/lib.rs",
            DENIED,
        ),
        ("sed -i '' 's/a/b/' src/lib.rs", DENIED),
        ("perl -pi -e 's/a/b/' Cargo.toml", DENIED),
        ("echo x >> .gitignore", DENIED),
        ("cat > src/new.rs <<'EOF'\nfn main() {}\nEOF", DENIED),
        ("rg TODO src | tee docs/todo.md", DENIED),
        ("cargo build", LEFT),
        ("cargo test 2>&1 > /tmp/out.txt", LEFT),
        ("git diff > fix.patch", LEFT),
        ("curl -o /tmp/x.json https://example.com", LEFT),
        ("echo hi > /dev/null", LEFT),
        ("sed -n 1,20p src/lib.rs", LEFT),
        ("echo x > /work/app/src/a.rs", DENIED),
        ("echo x > /Users/me/elsewhere/a.rs", LEFT),
        (
            "python3 - <<'EOF'\nopen('src/a.rs','w').write('x')\nEOF",
            JUDGED,
        ),
        (
            "node -e \"require('fs').writeFileSync('a.json', '{}')\"",
            JUDGED,
        ),
        ("python3 scripts/generate.py", LEFT),
    ] {
        assert_eq!(
            run_contract(
                shipped("shell-file-write-guard"),
                "shell-file-write-guard",
                command
            ),
            wanted,
            "{command}"
        );
    }
}

#[test]
fn the_shipped_read_guard_settles_plain_commands_in_code() {
    for (command, wanted) in [
        ("cat src/lib.rs", DENIED),
        ("/bin/cat src/lib.rs", DENIED),
        ("timeout 5 /bin/cat src/lib.rs", DENIED),
        ("head -n 40 docs/guide.md", DENIED),
        ("sed -n 1,80p src/cards/bluf.ts", DENIED),
        ("cat /work/app/bench/ask/ranking.json", DENIED),
        ("cat /tmp/out.json", LEFT),
        ("tail -f server.log", LEFT),
        ("cargo test | head -20", LEFT),
        ("rg -n parse src", LEFT),
        ("ls src && wc -l src/lib.rs", LEFT),
        ("cat ~/.config/chauffeur/judge.json", LEFT),
        ("cat src/lib.rs | wc -l", JUDGED),
        ("python3 -c \"print(open('src/a.rs').read())\"", JUDGED),
    ] {
        assert_eq!(
            run_contract(
                shipped("shell-file-read-guard"),
                "shell-file-read-guard",
                command
            ),
            wanted,
            "{command}"
        );
    }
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
