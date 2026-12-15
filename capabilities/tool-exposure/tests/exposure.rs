use chauffeur_capability_tool_exposure::{ToolExposure, ToolExposureConfig, group};
use chauffeur_core::{
    Answer, AnswerValue, Capability, CatalogEntry, CodeModeNamespace, Delivery, Effect, Engine,
    Judging, Plan, SecondOpinion, Signal, SignalKind, Situation, Step,
};

fn tool(id: &str) -> CatalogEntry {
    CatalogEntry {
        id: id.into(),
        description: format!("{id} tool"),
        bytes: 0,
    }
}

fn message(first_in_context: bool, tools: &[&str]) -> Signal {
    Signal {
        agent_id: "ses".into(),
        at: 1,
        kind: SignalKind::UserMessage {
            text: "open a PR for this fix".into(),
            first_in_context,
            skills: Vec::new(),
            tools: tools.iter().copied().map(tool).collect(),
            model: None,
            code_mode: Vec::new(),
            workspace: String::new(),
            ranking: Vec::new(),
        },
    }
}

const CATALOG: &[&str] = &[
    "read",
    "edit",
    "skill",
    "github_create_pr",
    "browser_open",
    "github_merge",
    "jira_view",
];

fn noul(id: &str, probability: f32) -> Answer {
    Answer {
        id: id.into(),
        value: AnswerValue::Noul(probability),
        confidence: None,
    }
}

fn names(tools: &[&str]) -> Vec<String> {
    tools.iter().map(|tool| (*tool).to_string()).collect()
}

fn hidden(tools: &[&str]) -> Vec<Effect> {
    vec![Effect::Tools {
        agent_id: "ses".into(),
        hide: names(tools),
        reveal: Vec::new(),
    }]
}

fn asked(plan: &Plan) -> Vec<String> {
    let Plan::Ask(questions) = plan else {
        panic!("expected questions, got {plan:?}")
    };

    questions
        .iter()
        .map(|question| question.id.clone())
        .collect()
}

fn exposure() -> Judging<ToolExposure> {
    Judging::new(ToolExposure::new(ToolExposureConfig::default()))
}

/// A fresh capability's effects for `signal` given `answers`, or `None` for
/// a failed call.
fn decided(signal: &Signal, answers: Option<&[Answer]>) -> Vec<Effect> {
    let mut exposure = exposure();

    exposure.plan(&Situation::default(), signal);
    exposure.decide(signal, answers)
}

fn recovery(candidates: &[&str]) -> Signal {
    Signal {
        agent_id: "ses".into(),
        at: 2,
        kind: SignalKind::ToolResult {
            tool: "execute".into(),
            ok: true,
            workspace: String::new(),
            subagent: false,
            input: "lookup browser".into(),
            error: String::new(),
            user_request: "open the page".into(),
            evidence: "tool browser unavailable".into(),
            candidates: candidates.iter().copied().map(tool).collect(),
        },
    }
}

#[test]
fn recovery_requires_two_valid_judgments_and_never_reveals_a_base_tool() {
    let mut engine = Engine::hosted(vec![Box::new(exposure())]).unwrap();
    let signal = recovery(&["patch", "browser_open"]);
    let Step::Ask { questions, .. } = engine.begin(&signal).unwrap() else {
        panic!("expected choice")
    };
    assert_eq!(questions.len(), 1);
    assert!(questions[0].instructions.contains("open the page"));
    assert!(
        questions[0]
            .instructions
            .contains("tool browser unavailable")
    );
    let Step::Ask { questions, .. } = engine.finish(
        Ok(vec![Answer {
            id: questions[0].id.clone(),
            value: AnswerValue::Choice("browser_open".into()),
            confidence: Some(0.7),
        }]),
        1,
    ) else {
        panic!("expected follow-up")
    };
    assert!(questions[0].instructions.contains("open the page"));
    let Step::Done(effects) = engine.finish(
        Ok(vec![Answer {
            id: questions[0].id.clone(),
            value: AnswerValue::Choice("reveal_needed".into()),
            confidence: Some(0.8),
        }]),
        1,
    ) else {
        panic!("expected reveal")
    };
    assert_eq!(
        effects,
        vec![Effect::Tools {
            agent_id: "ses".into(),
            hide: vec![],
            reveal: vec!["browser_open".into()]
        }]
    );
    assert_eq!(engine.trace().questions.len(), 2);
}

#[test]
fn recovery_none_uncertain_and_failure_keep_tools_hidden() {
    let mut engine = Engine::hosted(vec![Box::new(exposure())]).unwrap();
    let signal = recovery(&["browser_open"]);
    for first in ["none", "browser_open"] {
        let Step::Ask { questions, .. } = engine.begin(&signal).unwrap() else {
            panic!("expected choice")
        };
        let next = engine.finish(
            Ok(vec![Answer {
                id: questions[0].id.clone(),
                value: AnswerValue::Choice(first.into()),
                confidence: Some(0.8),
            }]),
            1,
        );
        if first == "none" {
            assert_eq!(next, Step::Done(vec![]));
            continue;
        }
        let Step::Ask { questions, .. } = next else {
            panic!("expected follow-up")
        };
        assert_eq!(
            engine.finish(
                Ok(vec![Answer {
                    id: questions[0].id.clone(),
                    value: AnswerValue::Choice("keep_uncertain".into()),
                    confidence: Some(0.8),
                }]),
                1
            ),
            Step::Done(vec![])
        );
    }
    let Step::Ask { .. } = engine.begin(&signal).unwrap() else {
        panic!("expected choice")
    };
    assert_eq!(engine.finish(Err("down".into()), 1), Step::Done(vec![]));
    assert_eq!(
        engine.begin(&recovery(&["patch"])).unwrap(),
        Step::Done(vec![])
    );
}

#[test]
fn a_group_is_the_prefix_before_the_first_underscore() {
    assert_eq!(group("browser_tabs_list"), "browser");
    assert_eq!(group("webfetch"), "webfetch");
}

#[test]
fn the_first_message_asks_once_per_group_of_non_base_tools() {
    let plan = exposure().plan(&Situation::default(), &message(true, CATALOG));

    assert_eq!(asked(&plan), vec!["github", "browser", "jira"]);
}

#[test]
fn history_search_and_sql_are_always_available_even_when_other_history_tools_are_not_needed() {
    let signal = message(
        true,
        &[
            "read",
            "history_search",
            "history_sql",
            "history_other",
            "skill",
        ],
    );

    assert_eq!(
        asked(&exposure().plan(&Situation::default(), &signal)),
        vec!["history"]
    );
    assert_eq!(
        decided(&signal, Some(&[noul("history", 0.05)])),
        hidden(&["history_other", "skill"])
    );
    assert_eq!(
        exposure().plan(
            &Situation::default(),
            &message(true, &["read", "history_search", "history_sql"])
        ),
        Plan::Skip
    );
}

#[test]
fn hides_every_tool_of_a_confidently_unneeded_group_and_the_skill_tool() {
    let answers = [
        noul("github", 0.9),
        noul("browser", 0.1), // margin 0.8: hidden
        noul("jira", 0.4),    // uncertain: kept
    ];

    assert_eq!(
        decided(&message(true, CATALOG), Some(&answers)),
        hidden(&["skill", "browser_open"])
    );
}

#[test]
fn a_stricter_hide_bar_keeps_a_group_the_shipped_bar_hides() {
    let path = std::env::temp_dir().join(format!(
        "chauffeur-tool-exposure-strict-{}.json",
        std::process::id()
    ));
    std::fs::write(&path, r#"{ "hide": { "at": 0.05, "confidence": 0.4 } }"#).unwrap();
    let strict = ToolExposureConfig::load(&path).unwrap();
    std::fs::remove_file(&path).unwrap();
    let signal = message(true, CATALOG);
    let answers = [noul("github", 0.9), noul("browser", 0.1), noul("jira", 0.4)];
    let mut exposure = Judging::new(ToolExposure::new(strict));

    exposure.plan(&Situation::default(), &signal);

    assert_eq!(
        decided(&signal, Some(&answers)),
        hidden(&["skill", "browser_open"])
    );
    assert_eq!(exposure.decide(&signal, Some(&answers)), hidden(&["skill"]));
}

#[test]
fn classifier_failure_changes_nothing() {
    assert!(decided(&message(true, CATALOG), None).is_empty());
    assert!(decided(&message(false, &["browser_open"]), None).is_empty());
}

#[test]
fn a_failed_call_at_a_first_message_hides_nothing_through_the_engine() {
    let mut engine = Engine::hosted(vec![Box::new(exposure())]).unwrap();
    let Step::Ask { .. } = engine.begin(&message(true, CATALOG)).unwrap() else {
        panic!("expected questions")
    };

    assert_eq!(engine.finish(Err("down".into()), 1), Step::Done(vec![]));
}

#[test]
fn a_catalog_inside_the_base_set_settles_without_asking() {
    assert_eq!(
        exposure().plan(
            &Situation::default(),
            &message(true, &["read", "patch", "skill"])
        ),
        Plan::Settled(hidden(&["skill"]))
    );
}

#[test]
fn only_judged_tools_can_be_hidden_so_a_truncated_catalog_keeps_the_rest() {
    // The host truncated its catalog: no base tools were sent at all.
    let signal = message(true, &["browser_open", "jira_view"]);
    let answers = [noul("browser", 0.05), noul("jira", 0.05)];

    assert_eq!(
        decided(&signal, Some(&answers)),
        hidden(&["browser_open", "jira_view"])
    );
}

#[test]
fn a_later_message_may_bring_a_hidden_group_back() {
    // After the first message the host sends only the currently hidden tools.
    let signal = message(
        false,
        &["skill", "browser_open", "browser_click", "jira_view"],
    );

    assert_eq!(
        asked(&exposure().plan(&Situation::default(), &signal)),
        vec!["browser", "jira"]
    );
    assert_eq!(
        decided(&signal, Some(&[noul("browser", 0.9), noul("jira", 0.5)])),
        vec![Effect::Tools {
            agent_id: "ses".into(),
            hide: Vec::new(),
            reveal: names(&["browser_open", "browser_click"])
        }]
    );
    assert_eq!(
        exposure().plan(&Situation::default(), &message(false, &["skill"])),
        Plan::Skip
    );
}

fn with_code_mode(first_in_context: bool) -> Signal {
    let mut signal = message(first_in_context, &[]);

    if let SignalKind::UserMessage { code_mode, .. } = &mut signal.kind {
        *code_mode = vec![
            CodeModeNamespace {
                name: "browser".into(),
                size: 45,
                tools: vec![tool("browser_tabs_open")],
            },
            CodeModeNamespace {
                name: "cloudflare".into(),
                size: 3389,
                tools: vec![tool("cloudflare_get_live")],
            },
        ];
    }

    signal
}

#[test]
fn a_code_mode_namespace_the_request_needs_gets_a_note_once_per_session() {
    let mut exposure = exposure();
    let signal = with_code_mode(false);
    let answers = [
        noul("code-mode:browser", 0.9),
        noul("code-mode:cloudflare", 0.1),
    ];

    assert_eq!(
        asked(&exposure.plan(&Situation::default(), &signal)),
        vec!["code-mode:browser", "code-mode:cloudflare"]
    );

    let effects = exposure.decide(&signal, Some(&answers));
    let [
        Effect::Context {
            delivery: Delivery::Prompt,
            text: Some(note),
            ..
        },
    ] = effects.as_slice()
    else {
        panic!("expected a note on the prompt, got {effects:?}")
    };
    assert!(note.contains("## browser (45 tools)\n- browser_tabs_open: browser_tabs_open tool"));
    assert!(note.contains("search({ namespace: \"browser\""));
    assert!(!note.contains("cloudflare"));

    // Surfaced once: the next message asks only about the rest.
    assert_eq!(
        asked(&exposure.plan(&Situation::default(), &signal)),
        vec!["code-mode:cloudflare"]
    );
    // A compaction keeps it: the note is not sent again.
    assert_eq!(
        asked(&exposure.plan(&Situation::default(), &with_code_mode(true))),
        vec!["code-mode:cloudflare"]
    );
}

#[test]
fn a_namespace_the_agent_already_called_gets_no_note_even_after_a_compaction() {
    let mut exposure = exposure();
    let mut called = recovery(&[]);

    if let SignalKind::ToolResult { input, .. } = &mut called.kind {
        *input = r#"{"code":"return await tools.browser.browser_tabs_open({})"}"#.into();
    }

    exposure.plan(&Situation::default(), &called);

    assert_eq!(
        asked(&exposure.plan(&Situation::default(), &with_code_mode(true))),
        vec!["code-mode:cloudflare"]
    );
}

#[test]
fn each_needed_namespace_is_its_own_note_named_after_it() {
    let mut exposure = exposure();
    let signal = with_code_mode(false);

    exposure.plan(&Situation::default(), &signal);
    let effects = exposure.decide(
        &signal,
        Some(&[
            noul("code-mode:browser", 0.9),
            noul("code-mode:cloudflare", 0.9),
        ]),
    );
    let notes: Vec<(&str, &str)> = effects
        .iter()
        .filter_map(|effect| match effect {
            Effect::Context {
                delivery: Delivery::Prompt,
                label,
                text: Some(text),
                ..
            } => Some((label.as_str(), text.as_str())),
            _ => None,
        })
        .collect();

    assert_eq!(
        notes.iter().map(|(label, _)| *label).collect::<Vec<_>>(),
        ["Code Mode browser", "Code Mode cloudflare"]
    );
    assert!(notes[0].1.contains("- browser_tabs_open:") && !notes[0].1.contains("cloudflare"));
    assert!(notes[1].1.contains("- cloudflare_get_live:") && !notes[1].1.contains("browser"));
}

#[test]
fn only_a_namespace_question_that_can_withhold_asks_for_a_second_opinion() {
    let opinions = |exposure: &mut Judging<ToolExposure>| {
        let Plan::Ask(questions) = exposure.plan(&Situation::default(), &with_code_mode(true))
        else {
            panic!("expected questions")
        };

        questions
            .iter()
            .map(|question| question.second_opinion.clone())
            .collect::<Vec<_>>()
    };

    assert!(
        opinions(&mut exposure())
            .iter()
            .all(|opinion| *opinion == SecondOpinion::Never)
    );
    assert!(
        opinions(&mut trimming(&[]))
            .iter()
            .all(|opinion| matches!(opinion, SecondOpinion::Near(bars) if bars.len() == 2))
    );
}

fn trimming(always: &[&str]) -> Judging<ToolExposure> {
    let mut config = ToolExposureConfig::default();
    config.code_mode.trim = true;
    config.code_mode.always = names(always);

    Judging::new(ToolExposure::new(config))
}

fn namespaces(hide: &[&str], reveal: &[&str]) -> Effect {
    Effect::Namespaces {
        agent_id: "ses".into(),
        hide: names(hide),
        reveal: names(reveal),
    }
}

/// `signal` with a third, unsure namespace and `docs`, kept by `always`.
fn with_more_code_mode(first_in_context: bool) -> Signal {
    let mut signal = with_code_mode(first_in_context);

    if let SignalKind::UserMessage { code_mode, .. } = &mut signal.kind {
        for name in ["slack", "docs"] {
            code_mode.push(CodeModeNamespace {
                name: name.into(),
                size: 4,
                tools: vec![tool(&format!("{name}_search"))],
            });
        }
    }

    signal
}

#[test]
fn trimming_off_never_withholds_a_namespace() {
    let effects = decided(
        &with_code_mode(true),
        Some(&[
            noul("code-mode:browser", 0.9),
            noul("code-mode:cloudflare", 0.05),
        ]),
    );

    assert!(
        !effects
            .iter()
            .any(|effect| matches!(effect, Effect::Namespaces { .. })),
        "{effects:?}"
    );
}

#[test]
fn a_first_message_withholds_confident_noes_and_a_later_one_restores_what_it_needs() {
    let mut exposure = trimming(&["docs"]);
    let first = with_more_code_mode(true);
    let answers = [
        noul("code-mode:browser", 0.9),
        noul("code-mode:cloudflare", 0.05),
        // Unsure: neither surfaced nor withheld.
        noul("code-mode:slack", 0.5),
        noul("code-mode:docs", 0.02),
    ];

    exposure.plan(&Situation::default(), &first);
    let effects = exposure.decide(&first, Some(&answers));

    assert!(
        effects.contains(&namespaces(&["cloudflare"], &["browser", "docs"])),
        "{effects:?}"
    );

    // Later, a needed withheld namespace is restored; nothing is withheld.
    let later = with_more_code_mode(false);
    exposure.plan(&Situation::default(), &later);
    let effects = exposure.decide(
        &later,
        Some(&[
            noul("code-mode:cloudflare", 0.9),
            noul("code-mode:slack", 0.1),
            noul("code-mode:docs", 0.1),
        ]),
    );

    assert!(
        effects.contains(&namespaces(&[], &["cloudflare"])),
        "{effects:?}"
    );
}

#[test]
fn a_failed_first_judgment_withholds_nothing() {
    let mut exposure = trimming(&[]);
    let first = with_code_mode(true);

    exposure.plan(&Situation::default(), &first);

    assert_eq!(exposure.decide(&first, None), Vec::new());
}
