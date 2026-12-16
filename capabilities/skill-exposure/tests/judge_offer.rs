//! With `pick: judge-offer`, Jev filters a prompt's candidates and the agent
//! decides: the accepted skills are listed with their descriptions, nothing is
//! attached, and nothing is handed over mid-turn.

use chauffeur_capability_skill_exposure::{Pick, SkillExposure, SkillExposureConfig};
use chauffeur_core::{
    Answer, AnswerValue, CatalogEntry, Delivery, Effect, Engine, Judging, Signal, SignalKind, Step,
};

const SKILLS: [&str; 5] = ["github", "jira-cli", "vitest", "slack-cli", "wrangler"];

fn skill(id: &str) -> CatalogEntry {
    CatalogEntry {
        id: id.into(),
        description: format!("{id} workflow"),
        bytes: 100,
    }
}

fn catalog() -> Vec<CatalogEntry> {
    SKILLS.into_iter().map(skill).collect()
}

fn prompt(skills: Vec<CatalogEntry>, first: bool) -> Signal {
    Signal {
        agent_id: "ses".into(),
        at: 1,
        kind: SignalKind::UserMessage {
            text: "x".into(),
            first_in_context: first,
            skills,
            tools: Vec::new(),
            model: None,
            code_mode: Vec::new(),
            workspace: String::new(),
            ranking: SKILLS.map(String::from).to_vec(),
            matched: SKILLS.len(),
        },
    }
}

fn request() -> Signal {
    Signal {
        kind: SignalKind::AgentRequest {
            need: "open a pull request".into(),
            user_request: String::new(),
            tools: Vec::new(),
            code_mode: Vec::new(),
            ranking: ["github", "jira-cli", "vitest"].map(String::from).to_vec(),
            matched: 2,
        },
        ..prompt(Vec::new(), false)
    }
}

fn tool_result() -> Signal {
    Signal {
        at: 120,
        kind: SignalKind::ToolResult {
            tool: "shell".into(),
            ok: true,
            workspace: String::new(),
            subagent: false,
            input: r#"{"command":"browser-harness open https://x.com"}"#.into(),
            error: String::new(),
            user_request: String::new(),
            evidence: String::new(),
            candidates: Vec::new(),
        },
        ..prompt(Vec::new(), false)
    }
}

fn turn_end() -> Signal {
    Signal {
        at: 240,
        kind: SignalKind::TurnEnd {
            workspace: String::new(),
            subagent: false,
            user_request: String::new(),
            summary: String::new(),
            todos: Vec::new(),
        },
        ..prompt(Vec::new(), false)
    }
}

fn engine(pick: Pick, offer: usize) -> Engine {
    let config = SkillExposureConfig {
        pick,
        offer,
        ..SkillExposureConfig::default()
    };

    Engine::hosted(vec![Box::new(Judging::new(SkillExposure::new(config)))]).unwrap()
}

fn yes(id: &str, p: f32) -> Answer {
    Answer {
        id: format!("skill-exposure/skill:{id}"),
        value: AnswerValue::Noul(p),
        confidence: None,
    }
}

/// An answer for every skill: P(yes) 0.9 for those in `accepted`, else 0.1.
fn verdicts(accepted: &[&str]) -> Vec<Answer> {
    SKILLS
        .into_iter()
        .map(|id| yes(id, if accepted.contains(&id) { 0.9 } else { 0.1 }))
        .collect()
}

fn effects(step: &Step) -> &[Effect] {
    let Step::Done(effects) = step else {
        panic!("expected effects, got {step:?}")
    };

    effects
}

/// A prompt, then Jev's answers to it.
fn judged(engine: &mut Engine, signal: &Signal, answers: Vec<Answer>) -> Step {
    let Step::Ask { questions, .. } = engine.begin(signal).unwrap() else {
        panic!("expected Jev to be asked about the candidates")
    };

    assert_eq!(questions.len(), SKILLS.len());
    engine.finish(Ok(answers), 1)
}

/// The skills a step lists, in order, whatever it attaches.
fn listed(step: &Step) -> Vec<String> {
    effects(step)
        .iter()
        .filter_map(|effect| match effect {
            Effect::Context {
                text: Some(text), ..
            } => Some(text),
            _ => None,
        })
        .flat_map(|text| text.lines())
        .filter_map(|line| line.strip_prefix("- "))
        .filter_map(|line| line.split(':').next())
        .map(String::from)
        .collect()
}

fn attached(step: &Step) -> Vec<&String> {
    effects(step)
        .iter()
        .flat_map(|effect| match effect {
            Effect::Context { skills, .. } => skills.iter().collect(),
            _ => Vec::new(),
        })
        .collect()
}

#[test]
fn jev_accepts_some_candidates_and_the_agent_is_offered_only_those() {
    let mut engine = engine(Pick::JudgeOffer, 3);
    let step = judged(
        &mut engine,
        &prompt(catalog(), true),
        verdicts(&["vitest", "github"]),
    );

    assert_eq!(listed(&step), ["github", "vitest"]);
    assert_eq!(
        effects(&step).len(),
        1,
        "one description list, nothing else"
    );
}

#[test]
fn the_list_is_delivered_with_the_prompt_and_attaches_nothing() {
    let mut engine = engine(Pick::JudgeOffer, 3);
    let step = judged(
        &mut engine,
        &prompt(catalog(), true),
        verdicts(&["github", "jira-cli"]),
    );
    let Effect::Context {
        delivery,
        label,
        skills,
        text,
        ..
    } = &effects(&step)[0]
    else {
        panic!("expected the description list")
    };

    assert_eq!(*delivery, Delivery::Prompt);
    assert!(skills.is_empty());
    assert!(attached(&step).is_empty());
    assert_eq!(label, "skill suggestions: github, jira-cli");
    assert!(
        text.as_deref()
            .unwrap()
            .contains("load it with the skill tool")
    );
}

#[test]
fn when_jev_rejects_every_candidate_nothing_is_offered() {
    let mut engine = engine(Pick::JudgeOffer, 3);
    let step = judged(&mut engine, &prompt(catalog(), true), verdicts(&[]));

    assert!(effects(&step).is_empty());
}

#[test]
fn a_failed_judge_offers_nothing() {
    let mut engine = engine(Pick::JudgeOffer, 3);

    engine.begin(&prompt(catalog(), true)).unwrap();
    assert!(effects(&engine.finish(Err("down".into()), 1)).is_empty());
}

#[test]
fn the_offer_cap_keeps_the_best_ranked_accepted_skills_not_the_likeliest() {
    let mut engine = engine(Pick::JudgeOffer, 2);
    let answers = vec![
        yes("github", 0.75),
        yes("jira-cli", 0.8),
        yes("vitest", 0.95),
        yes("slack-cli", 0.99),
        yes("wrangler", 0.9),
    ];
    let step = judged(&mut engine, &prompt(catalog(), true), answers);

    assert_eq!(listed(&step), ["github", "jira-cli"]);
}

#[test]
fn a_repeated_prompt_lists_only_skills_not_yet_offered_until_a_new_context() {
    let mut engine = engine(Pick::JudgeOffer, 2);
    let all = || verdicts(&SKILLS);
    let first = judged(&mut engine, &prompt(catalog(), true), all());
    let second = judged(&mut engine, &prompt(catalog(), false), all());
    let third = judged(&mut engine, &prompt(catalog(), false), all());
    let fresh = judged(&mut engine, &prompt(catalog(), true), all());

    assert_eq!(listed(&first), ["github", "jira-cli"]);
    assert_eq!(listed(&second), ["vitest", "slack-cli"]);
    assert_eq!(listed(&third), ["wrangler"]);
    assert_eq!(listed(&fresh), ["github", "jira-cli"]);
}

#[test]
fn a_skill_already_offered_is_not_offered_again_even_when_accepted() {
    let mut engine = engine(Pick::JudgeOffer, 3);

    judged(&mut engine, &prompt(catalog(), true), verdicts(&["github"]));

    let again = judged(
        &mut engine,
        &prompt(catalog(), false),
        verdicts(&["github"]),
    );

    assert!(effects(&again).is_empty());
}

#[test]
fn tool_results_and_turn_end_ask_and_hand_over_nothing() {
    let mut engine = engine(Pick::JudgeOffer, 3);

    judged(&mut engine, &prompt(catalog(), true), verdicts(&["github"]));

    let tool = engine.begin(&tool_result()).unwrap();
    let end = engine.begin(&turn_end()).unwrap();

    assert!(effects(&tool).is_empty(), "{tool:?}");
    assert!(effects(&end).is_empty(), "{end:?}");
}

#[test]
fn the_agents_request_still_lists_the_closest_skills_without_asking_jev() {
    let mut engine = engine(Pick::JudgeOffer, 3);

    judged(&mut engine, &prompt(catalog(), true), verdicts(&[]));

    let step = engine.begin(&request()).unwrap();

    assert_eq!(listed(&step), ["github", "jira-cli"]);
    assert!(attached(&step).is_empty());
    assert!(matches!(
        &effects(&step)[0],
        Effect::Context {
            delivery: Delivery::Steer,
            ..
        }
    ));
}

#[test]
fn the_default_and_judge_modes_keep_their_behavior() {
    // pick: agent lists without asking Jev.
    let listing = engine(Pick::Agent, 3)
        .begin(&prompt(catalog(), true))
        .unwrap();

    assert_eq!(listed(&listing), ["github", "jira-cli", "vitest"]);

    // pick: judge asks Jev and attaches what it needs, listing nothing.
    let mut judge = engine(Pick::Judge, 3);
    let step = judged(
        &mut judge,
        &prompt(catalog(), true),
        verdicts(&["jira-cli"]),
    );

    assert_eq!(attached(&step), ["jira-cli"]);
    assert!(listed(&step).is_empty());
}
