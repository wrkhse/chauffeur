//! The agent picks: a prompt, or the agent's own request, lists the closest
//! few skills that share a word with it, with their descriptions, and asks
//! Jev nothing.

use chauffeur_capability_skill_exposure::{SkillExposure, SkillExposureConfig};
use chauffeur_core::{CatalogEntry, Delivery, Effect, Engine, Judging, Signal, SignalKind, Step};

fn skill(id: &str) -> CatalogEntry {
    CatalogEntry {
        id: id.into(),
        description: format!("{id} workflow"),
        bytes: 100,
    }
}

fn catalog() -> Vec<CatalogEntry> {
    ["slack-cli", "jira-cli", "github", "wrangler", "vitest"]
        .into_iter()
        .map(skill)
        .collect()
}

fn prompt(text: &str, skills: Vec<CatalogEntry>, matched: usize, first: bool) -> Signal {
    Signal {
        agent_id: "ses".into(),
        at: 1,
        kind: SignalKind::UserMessage {
            text: text.into(),
            first_in_context: first,
            skills,
            tools: Vec::new(),
            model: None,
            code_mode: Vec::new(),
            workspace: String::new(),
            ranking: ["github", "jira-cli", "vitest", "slack-cli", "wrangler"]
                .map(String::from)
                .to_vec(),
            matched,
        },
    }
}

fn request(matched: usize) -> Signal {
    Signal {
        kind: SignalKind::AgentRequest {
            need: "open a pull request".into(),
            user_request: String::new(),
            tools: Vec::new(),
            code_mode: Vec::new(),
            ranking: ["github", "jira-cli", "vitest"].map(String::from).to_vec(),
            matched,
        },
        ..prompt("", Vec::new(), 0, false)
    }
}

fn engine(offer: usize) -> Engine {
    let config = SkillExposureConfig {
        offer,
        ..SkillExposureConfig::default()
    };

    Engine::hosted(vec![Box::new(Judging::new(SkillExposure::new(config)))]).unwrap()
}

/// The one listing a step delivers: its delivery, text and attached skills.
fn listing(step: &Step) -> Option<(Delivery, String, Vec<String>)> {
    let Step::Done(effects) = step else {
        panic!("the agent's pick asks Jev nothing, got {step:?}")
    };

    effects.iter().find_map(|effect| match effect {
        Effect::Context {
            delivery,
            text,
            skills,
            ..
        } => Some((*delivery, text.clone().unwrap_or_default(), skills.clone())),
        _ => None,
    })
}

#[test]
fn the_label_the_person_sees_names_the_offered_skills() {
    let mut engine = engine(3);
    let Step::Done(effects) = engine
        .begin(&prompt("open a PR", catalog(), 4, true))
        .unwrap()
    else {
        panic!("the agent's pick asks Jev nothing")
    };
    let label = effects
        .iter()
        .find_map(|effect| match effect {
            Effect::Context { label, .. } => Some(label.clone()),
            _ => None,
        })
        .unwrap();

    assert!(label.starts_with("skill suggestions: github, "), "{label}");
    assert_eq!(label.matches(", ").count(), 2, "{label}");
}

#[test]
fn a_prompt_lists_the_closest_three_with_their_descriptions_and_attaches_none() {
    let mut engine = engine(3);
    let (delivery, text, skills) = listing(
        &engine
            .begin(&prompt("open a PR", catalog(), 4, true))
            .unwrap(),
    )
    .unwrap();

    assert_eq!(delivery, Delivery::Prompt);
    assert!(skills.is_empty());
    assert!(text.contains("load it with the skill tool"), "{text}");
    let lines: Vec<&str> = text.lines().filter(|line| line.starts_with("- ")).collect();
    assert_eq!(
        lines,
        [
            "- github: github workflow",
            "- jira-cli: jira-cli workflow",
            "- vitest: vitest workflow"
        ]
    );
}

#[test]
fn k_is_a_setting_and_only_skills_sharing_a_word_are_listed() {
    let one = listing(&engine(1).begin(&prompt("x", catalog(), 4, true)).unwrap()).unwrap();
    assert_eq!(
        one.1.lines().filter(|line| line.starts_with("- ")).count(),
        1
    );

    // Two skills share a word: a K of 5 still lists two.
    let two = listing(&engine(5).begin(&prompt("x", catalog(), 2, true)).unwrap()).unwrap();
    assert_eq!(
        two.1.lines().filter(|line| line.starts_with("- ")).count(),
        2
    );

    // Nothing shares a word: nothing is listed.
    assert_eq!(
        listing(
            &engine(3)
                .begin(&prompt("thanks", catalog(), 0, true))
                .unwrap()
        ),
        None
    );
}

#[test]
fn skills_in_the_context_or_already_listed_are_not_offered_again_until_a_new_context() {
    let mut engine = engine(2);
    let first = listing(&engine.begin(&prompt("x", catalog(), 5, true)).unwrap()).unwrap();
    assert!(first.1.contains("- github:") && first.1.contains("- jira-cli:"));

    // github was loaded since (the host leaves it out); jira-cli was listed.
    let without_github: Vec<CatalogEntry> = catalog()
        .into_iter()
        .filter(|skill| skill.id != "github")
        .collect();
    let next = listing(
        &engine
            .begin(&prompt("y", without_github, 5, false))
            .unwrap(),
    )
    .unwrap();
    assert!(
        next.1.contains("- vitest:") && next.1.contains("- slack-cli:"),
        "{}",
        next.1
    );
    assert!(!next.1.contains("jira-cli"), "{}", next.1);

    // A new context lists them again.
    let fresh = listing(&engine.begin(&prompt("z", catalog(), 5, true)).unwrap()).unwrap();
    assert!(fresh.1.contains("- github:") && fresh.1.contains("- jira-cli:"));
}

#[test]
fn the_agents_request_is_answered_with_the_closest_skills_even_if_listed_before() {
    let mut engine = engine(3);
    let _ = engine.begin(&prompt("x", catalog(), 5, true)).unwrap();
    let (delivery, text, skills) = listing(&engine.begin(&request(2)).unwrap()).unwrap();

    assert_eq!(delivery, Delivery::Steer);
    assert!(skills.is_empty());
    assert!(text.contains("\"open a pull request\""), "{text}");
    assert!(text.contains("- github:") && text.contains("- jira-cli:") && !text.contains("vitest"));
}
