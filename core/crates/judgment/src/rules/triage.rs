//! A rule for triaging a body and its author.
//!
//! `Triage` reads `body` and `author` from a subject and gives an opinion
//! in this order:
//!
//! - **Deny:** an empty or whitespace-only body, or a known bot author
//!   compared without regard to ASCII case.
//! - **Ask:** a missing author, or an author whose lowercase name ends with
//!   `[bot]`.
//! - **Allow:** any other author with a non-empty body.
//!
//! It abstains when `body` is absent or is not a string, leaving those
//! requests to other rules.

use serde_json::Value;

use crate::{Outcome, Request, Rule, Trace, TraceEvent, Verdict};

/// The reason for allowing a person author with a body.
const ALLOW: &str = "person author with a body";
/// The reason for asking about a missing or unlisted bot author.
const ASK: &str = "missing or unlisted [bot] author";
/// The reason for denying a body with no text.
const DENY_EMPTY: &str = "empty body";
/// The reason for denying an author known to be a bot.
const DENY_KNOWN_BOT: &str = "known bot author";

/// Gives an opinion on a subject with a body and an author.
pub struct Triage;

impl Rule for Triage {
    fn name(&self) -> &'static str {
        "triage"
    }

    fn judge(&self, request: &Request, trace: &mut Trace) -> Option<Verdict> {
        let body = request.field("body")?.as_str()?;
        let author = request.field("author").and_then(Value::as_str);

        let (outcome, reason) = if body.trim().is_empty() {
            (Outcome::Deny, DENY_EMPTY)
        } else if author.is_some_and(is_known_bot) {
            (Outcome::Deny, DENY_KNOWN_BOT)
        } else if author.is_none_or(|name| looks_like_bot(name)) {
            (Outcome::Ask, ASK)
        } else {
            (Outcome::Allow, ALLOW)
        };

        let name = self.name();
        let verdict = Verdict::new(outcome, name, reason).ok()?;
        let event = TraceEvent::rule_opinion(name, outcome, reason).ok()?;
        trace.push(event);

        Some(verdict)
    }
}

/// Whether the author is one of the bots this rule knows by name.
fn is_known_bot(author: &str) -> bool {
    author.eq_ignore_ascii_case("github-actions[bot]")
        || author.eq_ignore_ascii_case("dependabot[bot]")
}

/// Whether the author's lowercase name ends in the bot suffix.
fn looks_like_bot(author: &str) -> bool {
    author.to_lowercase().ends_with("[bot]")
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use crate::{Outcome, Request, Rule, Trace, TraceEvent, Verdict};

    use super::{ALLOW, ASK, DENY_EMPTY, DENY_KNOWN_BOT, Triage};

    #[test]
    fn denies_an_empty_body() {
        let subject = subject("", Some("alice"));

        assert_opinion(&subject, Outcome::Deny, DENY_EMPTY);
    }

    #[test]
    fn denies_a_whitespace_only_body() {
        let subject = subject(" \n\t", Some("alice"));

        assert_opinion(&subject, Outcome::Deny, DENY_EMPTY);
    }

    #[test]
    fn denies_known_bot_authors() {
        for author in [
            "github-actions[bot]",
            "dependabot[bot]",
            "Dependabot[bot]",
            "GITHUB-ACTIONS[BOT]",
        ] {
            let subject = subject("release is ready", Some(author));

            assert_opinion(&subject, Outcome::Deny, DENY_KNOWN_BOT);
        }
    }

    #[test]
    fn asks_when_the_author_is_missing() {
        let subject = subject("release is ready", None);

        assert_opinion(&subject, Outcome::Ask, ASK);
    }

    #[test]
    fn asks_when_the_author_is_an_unlisted_bot() {
        for author in ["renovate[bot]", "Release[BOT]", "ci[bot]"] {
            let subject = subject("release is ready", Some(author));

            assert_opinion(&subject, Outcome::Ask, ASK);
        }
    }

    #[test]
    fn allows_a_person_author() {
        for author in ["alice", "abbott", "robot"] {
            let subject = subject("release is ready", Some(author));

            assert_opinion(&subject, Outcome::Allow, ALLOW);
        }
    }

    #[test]
    fn abstains_without_a_body() {
        assert_no_opinion(&json!({ "author": "alice" }));
        assert_no_opinion(&json!({ "body": 7, "author": "alice" }));
    }

    fn subject(body: &str, author: Option<&str>) -> Value {
        match author {
            Some(author) => json!({ "body": body, "author": author }),
            None => json!({ "body": body }),
        }
    }

    fn assert_opinion(subject: &Value, outcome: Outcome, reason: &str) {
        let (verdict, trace) = judge(subject);

        let expected =
            Verdict::new(outcome, "triage", reason).expect("test verdict is valid");
        let event = TraceEvent::rule_opinion("triage", outcome, reason)
            .expect("test event is valid");

        assert_eq!(verdict, Some(expected));
        assert_eq!(trace.events(), &[event]);
    }

    fn assert_no_opinion(subject: &Value) {
        let (verdict, trace) = judge(subject);

        assert_eq!(verdict, None);
        assert_eq!(trace.events(), &[]);
    }

    fn judge(subject: &Value) -> (Option<Verdict>, Trace) {
        let json =
            json!({ "session": "s1", "hook": "tool_after", "subject": subject });
        let request = Request::parse(&json.to_string()).unwrap();
        let mut trace = Trace::new();
        let verdict = Triage.judge(&request, &mut trace);

        (verdict, trace)
    }
}
