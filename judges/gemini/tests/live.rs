//! Live: asks Google's Decisions API once (needs GEMINI_API_KEY).
//! `cargo test -p chauffeur-judge-gemini -- --ignored`

use chauffeur_core::{AnswerValue, Facts, Question, QuestionKind, SystemOne};
use chauffeur_judge_gemini::{GeminiClient, GeminiConfig};

#[test]
#[ignore = "calls Google's Decisions API"]
fn gemini_answers_chauffeur_question_ids() {
    let config = GeminiConfig::from_env().expect("set GEMINI_API_KEY");
    let mut judge = GeminiClient::new(config).unwrap();
    let questions = [Question {
        id: "skill-exposure/twitter-cli".into(),
        instructions:
            "Does the user's latest request need the twitter-cli skill (read and post on X)?".into(),
        kind: QuestionKind::Noul,
        facts: Facts::new(),
        second_opinion: Default::default(),
    }];
    let answers = judge
        .ask(
            "User: Read https://x.com/alex/status/123 and summarize it.",
            &questions,
        )
        .unwrap();

    assert_eq!(answers[0].id, "skill-exposure/twitter-cli");
    assert!(
        matches!(answers[0].value, AnswerValue::Noul(p) if p > 0.5),
        "{:?}",
        answers[0].value
    );
}
