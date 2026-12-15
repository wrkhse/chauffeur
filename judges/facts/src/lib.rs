//! The facts judge: plain code, no model. It answers a yes/no question from
//! the facts the question carries, by the JavaScript rule for the question's
//! ID: a module whose default export names the question and decides it.
//!
//! ```js
//! export default {
//!   id: "model-router/renew_context",
//!   answer(facts) {
//!     // Read every fact first: && would stop early and answer a certain
//!     // no for a question that lacks a later fact.
//!     const { idle_seconds, cache_seconds, context_tokens, context_budget } = facts;
//!     return idle_seconds >= cache_seconds && context_tokens >= context_budget;
//!   },
//! };
//! ```
//!
//! `true` or `false` is a certain yes or no. `null`, an error, or reading a
//! fact the question lacks leaves the question unanswered, so its capability
//! applies the same failure posture as for a model that did not answer. The
//! shipped rules are compiled in (`skills/facts/`); yours, in a folder of
//! `.js` files, replace one with the same ID or add more.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use chauffeur_core::{
    Answer, AnswerValue, Docket, Judge, Question, QuestionKind, Rulings, judge::unavailable,
    read_files,
};
use chauffeur_script::Script;

/// The name routes give this judge.
pub const NAME: &str = "facts";
/// The function a facts rule defines.
const ANSWER: &str = "answer";
/// Rules one folder holds, at most.
const MAX_RULES: usize = 64;
const MAX_FILE_BYTES: u64 = 16_384;
/// The shipped rules, by file name.
const SHIPPED: &[(&str, &str)] = &[(
    "renew-context.js",
    include_str!("../../../skills/facts/renew-context.js"),
)];

/// The facts judge over its rules, by question ID.
#[derive(Clone, Debug, Default)]
pub struct FactsJudge {
    rules: BTreeMap<String, Script>,
    /// Errors already logged, so a rule failing on every question logs once.
    logged: BTreeSet<String>,
}

/// Distinct errors logged at most; past it, failures go unlogged.
const MAX_LOGGED: usize = 64;

impl FactsJudge {
    /// The shipped rules, then each `*.js` in `directory` (none when it is
    /// missing); yours replace a shipped rule with the same ID.
    ///
    /// # Errors
    /// A file that is not a valid rule, or two of yours with one ID.
    pub fn load(directory: &Path) -> Result<Self, String> {
        let mut judge = Self::default();

        for (name, source) in SHIPPED {
            judge.add(name, source, false)?;
        }
        let mut yours = Self::default();
        for (path, bytes) in read_files(directory, &["js"], MAX_RULES, MAX_FILE_BYTES)? {
            let source =
                String::from_utf8(bytes).map_err(|error| format!("{}: {error}", path.display()))?;
            let name = path
                .file_name()
                .map_or_else(String::new, |name| name.to_string_lossy().into_owned());

            yours
                .add(&name, &source, true)
                .map_err(|error| format!("{}: {error}", path.display()))?;
        }
        judge.rules.extend(yours.rules);

        Ok(judge)
    }

    /// Add the rule in `source`; with `unique`, an ID already here is an error.
    fn add(&mut self, name: &str, source: &str, unique: bool) -> Result<(), String> {
        let script = Script::load(name, source)?;
        let id = script
            .data()
            .get("id")
            .and_then(serde_json::Value::as_str)
            .filter(|id| !id.trim().is_empty())
            .ok_or("a facts rule names its question as id")?
            .to_string();

        if !script.has(ANSWER) {
            return Err(format!("{id}: a facts rule defines {ANSWER}(facts)"));
        }
        if let Some(extra) = script
            .functions()
            .iter()
            .find(|function| *function != ANSWER)
        {
            return Err(format!(
                "{id}: only {ANSWER} may be a function, not {extra}"
            ));
        }
        if let Some(field) = script
            .data()
            .as_object()
            .and_then(|data| data.keys().find(|key| *key != "id"))
        {
            return Err(format!("{id}: unknown field {field}"));
        }
        if self.rules.insert(id.clone(), script).is_some() && unique {
            return Err(format!("two rules answer {id}"));
        }

        Ok(())
    }

    fn log(&mut self, message: String) {
        if self.logged.len() < MAX_LOGGED && !self.logged.contains(&message) {
            eprintln!("{message}");
            self.logged.insert(message);
        }
    }

    /// Whether a rule answers question `id`.
    #[must_use]
    pub fn has(&self, id: &str) -> bool {
        self.rules.contains_key(id)
    }

    /// A yes/no question's answer: certain either way. Other kinds, a
    /// question without a rule, and a rule that returns `null`, fails, or
    /// reads a fact the question lacks get none.
    fn answer(&mut self, question: &Question) -> Option<Answer> {
        if question.kind != QuestionKind::Noul {
            return None;
        }

        let rule = self.rules.get(&question.id)?;
        let facts = serde_json::to_value(&question.facts).ok()?;
        let held = match rule.call_strict(ANSWER, &facts) {
            Ok(serde_json::Value::Bool(held)) => held,
            Ok(serde_json::Value::Null) => return None,
            Ok(other) => {
                self.log(format!(
                    "chauffeur: facts rule {}: {ANSWER} returned {other}, not a boolean",
                    question.id
                ));
                return None;
            }
            Err(error) => {
                self.log(format!("chauffeur: facts rule {}: {error}", question.id));
                return None;
            }
        };

        Some(Answer {
            id: question.id.clone(),
            value: AnswerValue::Noul(if held { 1.0 } else { 0.0 }),
            confidence: Some(1.0),
        })
    }
}

impl Judge for FactsJudge {
    fn name(&self) -> &str {
        NAME
    }

    fn local(&self) -> bool {
        true
    }

    fn judge(&mut self, docket: &Docket<'_>) -> Rulings {
        Rulings {
            answers: Ok(docket
                .questions
                .iter()
                .filter_map(|question| self.answer(question))
                .collect()),
            reasoned: unavailable(docket.reasonings, "the facts judge does not reason"),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::time::Duration;

    use super::*;

    fn folder(name: &str, files: &[(&str, &str)]) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("chauffeur-facts-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        for (file, source) in files {
            std::fs::write(dir.join(file), source).unwrap();
        }
        dir
    }

    fn question(id: &str, facts: &[(&str, i64)]) -> Question {
        Question {
            id: id.into(),
            instructions: String::new(),
            kind: QuestionKind::Noul,
            facts: facts
                .iter()
                .map(|(name, value)| ((*name).to_string(), *value))
                .collect(),
            second_opinion: Default::default(),
        }
    }

    fn rule(judge: &mut FactsJudge, questions: &[Question]) -> Vec<Answer> {
        judge
            .judge(&Docket {
                state: "",
                questions,
                reasonings: &[],
                timeout: Duration::from_secs(1),
            })
            .answers
            .unwrap()
    }

    const RENEW: &str = "model-router/renew_context";

    fn renewal(idle: i64, tokens: i64) -> Question {
        question(
            RENEW,
            &[
                ("idle_seconds", idle),
                ("cache_seconds", 300),
                ("context_tokens", tokens),
                ("context_budget", 100_000),
            ],
        )
    }

    #[test]
    fn the_shipped_rule_answers_a_certain_yes_or_no_from_the_question_s_facts() {
        let mut judge = FactsJudge::load(&folder("none", &[])).unwrap();

        let answers = rule(&mut judge, &[renewal(900, 600_000)]);
        assert_eq!(answers[0].value, AnswerValue::Noul(1.0));
        assert_eq!(answers[0].confidence, Some(1.0));
        for (idle, tokens) in [(60, 600_000), (900, 90_000)] {
            assert_eq!(
                rule(&mut judge, &[renewal(idle, tokens)])[0].value,
                AnswerValue::Noul(0.0)
            );
        }
        assert!(judge.local() && judge.has(RENEW));
    }

    #[test]
    fn a_question_without_a_rule_a_fact_it_reads_or_an_answer_goes_unanswered() {
        let unsure = "export default { id: 'unsure', answer(facts) { return facts.tokens > 10 ? true : null; } };";
        let mut judge = FactsJudge::load(&folder("unsure", &[("unsure.js", unsure)])).unwrap();

        assert!(rule(&mut judge, &[question("unknown", &[("tokens", 4)])]).is_empty());
        assert!(rule(&mut judge, &[question(RENEW, &[("idle_seconds", 900)])]).is_empty());
        // A warm cache with no context facts is still unanswered, not a no.
        assert!(
            rule(
                &mut judge,
                &[question(
                    RENEW,
                    &[("idle_seconds", 60), ("cache_seconds", 300)]
                )]
            )
            .is_empty()
        );
        assert!(rule(&mut judge, &[question("unsure", &[("tokens", 4)])]).is_empty());
        assert_eq!(
            rule(&mut judge, &[question("unsure", &[("tokens", 40)])])[0].value,
            AnswerValue::Noul(1.0)
        );
    }

    #[test]
    fn your_rule_replaces_the_shipped_one_with_its_id() {
        let never =
            "export default { id: 'model-router/renew_context', answer() { return false; } };";
        let mut judge = FactsJudge::load(&folder("never", &[("renew.js", never)])).unwrap();

        assert_eq!(
            rule(&mut judge, &[renewal(900, 600_000)])[0].value,
            AnswerValue::Noul(0.0)
        );
    }

    #[test]
    fn a_malformed_rule_is_refused() {
        for (source, error) in [
            (
                "export default { answer() { return true; } };",
                "names its question",
            ),
            ("export default { id: 'x' };", "defines answer"),
            (
                "export default { id: 'x', answer() {}, other() {} };",
                "not other",
            ),
            (
                "export default { id: 'x', at: 3, answer() {} };",
                "unknown field at",
            ),
            ("export default {", "x.js"),
        ] {
            let found = FactsJudge::load(&folder("bad", &[("x.js", source)])).unwrap_err();
            assert!(found.contains(error), "{source}: {found}");
        }
        let twice = "export default { id: 'x', answer() { return true; } };";
        let found =
            FactsJudge::load(&folder("twice", &[("a.js", twice), ("b.js", twice)])).unwrap_err();
        assert!(found.contains("two rules answer x"), "{found}");
    }
}
