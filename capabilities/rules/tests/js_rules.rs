//! JavaScript rules: the same fields as a JSON rule, with `admit(facts)` as
//! code that admits the rule and, with no steps, decides it alone.

use chauffeur_capability_rules::{Rule, Rules};
use chauffeur_core::{Answer, AnswerValue, Effect, Engine, Judging, Signal, SignalKind, Step};

fn engine(rules: &[&str]) -> Engine {
    let rules = rules
        .iter()
        .enumerate()
        .map(|(index, source)| Rule::from_js(&format!("rule{index}.js"), source).unwrap())
        .collect();

    Engine::hosted(vec![Box::new(Judging::new(Rules::new(rules)))]).unwrap()
}

fn signal(at: u64, kind: SignalKind) -> Signal {
    Signal {
        agent_id: "ses".into(),
        at,
        kind,
    }
}

fn call(at: u64, tool: &str, input: &str, subagent: bool) -> Signal {
    signal(
        at,
        SignalKind::ToolResult {
            tool: tool.into(),
            ok: true,
            workspace: "/nowhere".into(),
            subagent,
            input: input.into(),
            error: String::new(),
            user_request: String::new(),
            evidence: "3 tests failed".into(),
            candidates: Vec::new(),
        },
    )
}

fn turn_end(at: u64) -> Signal {
    signal(
        at,
        SignalKind::TurnEnd {
            workspace: "/nowhere".into(),
            subagent: false,
            user_request: "ship it".into(),
            summary: "Shipped.".into(),
            todos: Vec::new(),
        },
    )
}

fn texts(step: &Step) -> Vec<String> {
    let Step::Done(effects) = step else {
        panic!("expected effects, got {step:?}")
    };

    effects
        .iter()
        .filter_map(|effect| match effect {
            Effect::Context { text, .. } => text.clone(),
            _ => None,
        })
        .collect()
}

const STEER: &str = r#"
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
    return facts.tool === "shell"
      && facts.input.includes("cargo test")
      && /\d+ tests? failed/.test(facts.result)
      && facts.session_kind === "top_level";
  },
};
"#;

#[test]
fn code_alone_decides_a_rule_without_steps_and_asks_jev_nothing() {
    let mut engine = engine(&[STEER]);

    assert_eq!(
        texts(
            &engine
                .begin(&call(1, "shell", "cargo test -p x", false))
                .unwrap()
        ),
        ["Rerun only the failing tests."]
    );
    // Within its cooldown, and for calls the code turns away, nothing.
    for (at, input, subagent) in [
        (2, "cargo test", false),
        (100, "cargo build", false),
        (100, "cargo test", true),
    ] {
        assert!(texts(&engine.begin(&call(at, "shell", input, subagent)).unwrap()).is_empty());
    }
}

#[test]
fn admit_sees_the_sessions_tools_and_events_before_jev_is_asked() {
    let rule = r#"
export default {
  schema_version: 2,
  id: "merged-unreleased",
  name: "Release after a merge",
  on: "turn_end",
  when: { history: "session" },
  steps: [{ id: "released", question: "Has the agent left the release undone?", yes_at_or_above: 0.7, minimum_confidence: 0.4 }],
  then: { delivery: "resume", text: "Cut the release." },
  admit(facts) {
    return facts.hooks.includes("github:merged")
      && facts.status === "in_review"
      && !facts.tools_called.includes("release")
      && facts.user_request === "ship it";
  },
};
"#;
    let mut engine = engine(&[rule]);

    assert_eq!(engine.begin(&turn_end(1)).unwrap(), Step::Done(Vec::new()));
    engine
        .begin(&signal(
            2,
            SignalKind::IntegrationEvent {
                source: "github".into(),
                kind: "merged".into(),
                summary: String::new(),
                body: String::new(),
                actionable: true,
                monitor: String::new(),
            },
        ))
        .unwrap();
    let Step::Ask { questions, .. } = engine.begin(&turn_end(3)).unwrap() else {
        panic!("expected a question")
    };
    assert_eq!(questions[0].id, "rules/merged-unreleased/released");
    let done = engine.finish(
        Ok(vec![Answer {
            id: questions[0].id.clone(),
            value: AnswerValue::Noul(0.9),
            confidence: Some(0.9),
        }]),
        1,
    );
    assert_eq!(texts(&done), ["Cut the release."]);

    // Once the release tool ran, the code turns the rule away.
    engine.begin(&call(4, "release", "{}", false)).unwrap();
    assert_eq!(engine.begin(&turn_end(5)).unwrap(), Step::Done(Vec::new()));
}

#[test]
fn a_rule_whose_code_fails_is_skipped_and_others_still_run() {
    let broken = r#"
export default {
  schema_version: 2, id: "broken", name: "Broken", on: "tool_result",
  when: { tools: ["shell"] }, steps: [],
  then: { delivery: "steer", text: "never" },
  admit(facts) { return facts.missing.field; },
};
"#;
    let wrong = r#"
export default {
  schema_version: 2, id: "wrong", name: "Wrong", on: "tool_result",
  when: { tools: ["shell"] }, steps: [],
  then: { delivery: "steer", text: "never either" },
  admit() { return "yes"; },
};
"#;
    let mut engine = engine(&[broken, wrong, STEER]);

    assert_eq!(
        texts(
            &engine
                .begin(&call(1, "shell", "cargo test", false))
                .unwrap()
        ),
        ["Rerun only the failing tests."]
    );
}

#[test]
fn a_js_rule_is_checked_like_a_json_one() {
    let base = |extra: &str, steps: &str| {
        format!(
            r#"export default {{ schema_version: 2, id: "x", name: "X", on: "tool_result", when: {{ tools: ["shell"] }}, steps: {steps}, then: {{ delivery: "steer", text: "t" }}{extra} }};"#
        )
    };

    // Without admit, a rule needs a step for Jev.
    let error = Rule::from_js("x.js", &base("", "[]")).unwrap_err();
    assert!(error.contains("steps must list 1-2"), "{error}");
    let error = Rule::from_js("x.js", &base(", decide() { return true; }", "[]")).unwrap_err();
    assert!(
        error.contains("only admit may be a function, not decide"),
        "{error}"
    );
    let error = Rule::from_js(
        "x.js",
        &base(", colour: 'red', admit() { return true; }", "[]"),
    )
    .unwrap_err();
    assert!(error.contains("unknown field"), "{error}");
    // A module that never finishes loading is stopped.
    let error = Rule::from_js("x.js", "for (;;) {} export default {};").unwrap_err();
    assert!(error.contains("x.js: ran past"), "{error}");
    assert!(Rule::from_js("x.js", &base(", admit() { return true; }", "[]")).is_ok());
}
